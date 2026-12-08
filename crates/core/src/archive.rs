//! The encrypted local archive: what has been seen, and what was revoked.
//!
//! Everything the monitor observes goes here first, because by the time a
//! revoke notice arrives QQ may already have blanked the original row. The
//! archive is a SQLCipher database whose key is wrapped with DPAPI.
//!
//! One rule deserves emphasis: a message row is never overwritten with an
//! empty body. Rows can legitimately be updated in place (a picture finishing
//! its download), and they are blanked on revoke, so "now empty" must always
//! lose against "we saw the text".

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::keyfind::hex;
use crate::model::{Confidence, RecallEvent, RecalledContent, SessionKind};
use crate::parser::ParsedMessage;
use crate::secret::{generate_archive_key, SecretStore, ARCHIVE_KEY};

const SCHEMA_VERSION: i32 = 2;

/// Column order of every message read; `row_to_message` relies on it.
const MESSAGE_COLUMNS: &str = "account, src_table, row_key, msg_id, is_outgoing, session_kind, session_id, sender_uid, \
     sender_number, sender_name, sent_at, content, numbers, content_ids, is_notice";

/// A message as kept in the archive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchivedMessage {
    pub account: String,
    pub src_table: String,
    pub row_key: i64,
    pub msg_id: Option<i64>,
    pub is_outgoing: bool,
    pub kind: SessionKind,
    pub session_id: String,
    pub sender_uid: Option<String>,
    pub sender_number: Option<String>,
    pub sender_name: Option<String>,
    pub sent_at: i64,
    pub content: RecalledContent,
    pub text: String,
    pub numbers: BTreeMap<String, i64>,
    /// The 45001 identifiers carried by the message's own content. A revoke
    /// notice refers to the message it revoked through one of these.
    pub content_ids: Vec<i64>,
    /// System/gray-tip rows; never treated as the target of a revoke.
    pub is_notice: bool,
}

/// Text used for search and for media placeholders.
pub fn content_text(content: &RecalledContent) -> String {
    match content {
        RecalledContent::Text { text } => text.clone(),
        RecalledContent::Image { file_name, .. } => {
            format!("[图片]{}", file_name.as_deref().unwrap_or(""))
        }
        RecalledContent::Video { file_name, .. } => format!("[视频]{}", file_name.as_deref().unwrap_or("")),
        RecalledContent::File { file_name, size, .. } => format!(
            "[文件]{}{}",
            file_name.as_deref().unwrap_or(""),
            size.map(|s| format!(" ({s} 字节)")).unwrap_or_default()
        ),
        RecalledContent::Sticker { label } => format!("[表情]{}", label.as_deref().unwrap_or("")),
        RecalledContent::Other { label } => label.clone(),
        RecalledContent::NotArchived { .. } => String::new(),
    }
}

impl ArchivedMessage {
    pub fn from_parsed(account: &str, m: &ParsedMessage, now: i64) -> Self {
        let content = m.to_content();
        ArchivedMessage {
            account: account.to_string(),
            src_table: m.table.clone(),
            row_key: m.row_key,
            msg_id: m.msg_id,
            is_outgoing: m.is_outgoing,
            kind: m.kind,
            session_id: m.session_id.clone().unwrap_or_default(),
            sender_uid: m.sender_uid.clone(),
            sender_number: m.sender_number.clone(),
            sender_name: m
                .sender_card
                .clone()
                .or_else(|| m.sender_number.clone())
                .or_else(|| m.sender_uid.clone()),
            sent_at: m.timestamp.unwrap_or(now),
            text: content_text(&content),
            content,
            numbers: m.numbers.clone(),
            content_ids: m.content_ids.clone(),
            is_notice: m.looks_like_system_notice(),
        }
    }

    /// The message a revoke notice describes, rebuilt from the notice alone.
    ///
    /// Some notices carry the revoked message inside them. That is as good as
    /// having archived it, except the row is gone from QQ's table by then, so
    /// `row_key` is 0 and the message is never written to the archive.
    pub fn from_notice(notice: &ParsedMessage, tip: &crate::revoke::RevokeTip, revoked: &crate::parser::Segment) -> Self {
        let content = revoked.to_content();
        ArchivedMessage {
            account: notice.account.clone(),
            src_table: notice.table.clone(),
            row_key: 0,
            msg_id: None,
            is_outgoing: false,
            kind: notice.kind,
            session_id: notice.session_id.clone().unwrap_or_default(),
            sender_uid: tip.target_uid.clone(),
            sender_number: None,
            sender_name: tip.target_name.clone(),
            sent_at: tip.target_time.unwrap_or(0),
            text: content_text(&content),
            content,
            numbers: BTreeMap::new(),
            content_ids: tip.references.iter().map(|(_, v)| *v).collect(),
            is_notice: false,
        }
    }

    /// Could this stand in for a revoked message?
    pub fn is_usable(&self) -> bool {
        !self.is_notice && !self.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        matches!(self.content, RecalledContent::Other { ref label } if label == EMPTY_LABEL)
    }

    pub fn display_sender(&self) -> String {
        self.sender_name.clone().unwrap_or_else(|| "未知发送者".into())
    }

    pub fn display_sender_id(&self) -> String {
        self.sender_number
            .clone()
            .or_else(|| self.sender_uid.clone())
            .unwrap_or_else(|| "unknown".into())
    }
}

/// Marker stored for rows whose body could not be read at all.
pub const EMPTY_LABEL: &str = crate::parser::UNREADABLE_LABEL;

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecallFilter {
    pub kind: Option<SessionKind>,
    pub unread_only: bool,
    pub session_id: Option<String>,
    pub query: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

/// A revoke to record.
#[derive(Debug, Clone)]
pub struct NewRecall {
    pub account: String,
    pub src_table: String,
    /// Row key of the notice; negative values encode "vanished without a notice".
    pub notice_key: i64,
    pub message: Option<ArchivedMessage>,
    pub kind: SessionKind,
    pub session_id: String,
    pub session_name: Option<String>,
    /// Who sent the revoked message, as far as the notice tells; used when the
    /// message itself could not be recovered.
    pub sender_id: Option<String>,
    pub sender_name: Option<String>,
    pub recaller_id: Option<String>,
    pub recaller_name: Option<String>,
    pub recalled_at: i64,
    pub confidence: Confidence,
    pub tip_text: Option<String>,
}

#[derive(Debug)]
pub struct Archive {
    conn: Connection,
}

const RECALL_COLUMNS: &str = "id, account, session_kind, session_id, session_name, sender_id, sender_name, \
     sender_is_self, content, sent_at, recalled_at, recaller_id, recaller_name, confidence, tip_text, is_read";

fn kind_str(k: SessionKind) -> &'static str {
    match k {
        SessionKind::Group => "group",
        SessionKind::Private => "private",
    }
}

fn kind_of(s: &str) -> SessionKind {
    if s == "group" { SessionKind::Group } else { SessionKind::Private }
}

impl Archive {
    fn apply_key(conn: &Connection, key: &[u8]) -> CoreResult<()> {
        conn.execute_batch(&format!(
            "PRAGMA cipher_page_size = 4096; PRAGMA key = \"x'{}'\";",
            hex(key)
        ))
        .map_err(|e| CoreError::Archive(format!("归档库无法解锁：{e}")))?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
            .map_err(|_| CoreError::Archive("归档库无法解密：密钥与归档文件不匹配".into()))?;
        Ok(())
    }

    /// Create or open the archive, loading (or creating) its key via DPAPI.
    pub fn open_with_store(path: &Path, secrets: &SecretStore) -> CoreResult<Archive> {
        let key = match secrets.load(ARCHIVE_KEY)? {
            Some(k) => {
                // Never "repair" a damaged key silently: that would orphan the archive.
                if k.len() != 32 {
                    return Err(CoreError::Archive("保存的归档密钥已损坏，请在设置中清空归档后重建".into()));
                }
                k
            }
            None => {
                let fresh = generate_archive_key()?;
                secrets.save(ARCHIVE_KEY, &fresh)?;
                fresh
            }
        };
        Archive::open(path, &key)
    }

    /// Flush the WAL back into the main database file so the archive can be
    /// moved or copied cleanly across directories or drives.
    pub fn checkpoint_truncate(&self) -> CoreResult<()> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| CoreError::Archive(format!("无法刷新归档写入缓冲区：{e}")))
    }

    /// Create or open the archive with an explicit 32-byte key.
    pub fn open(path: &Path, key: &[u8]) -> CoreResult<Archive> {
        if key.len() != 32 {
            return Err(CoreError::Config("归档密钥长度应为 32 字节".into()));
        }
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| CoreError::Archive(format!("无法创建归档目录：{e}")))?;
        }
        let conn = Connection::open(path).map_err(|e| CoreError::Archive(format!("无法打开归档库：{e}")))?;
        Self::apply_key(&conn, key)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(|e| CoreError::Archive(format!("无法配置归档库：{e}")))?;
        Self::migrate(&conn)?;
        Ok(Archive { conn })
    }

    fn migrate(conn: &Connection) -> CoreResult<()> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS messages (
                account      TEXT    NOT NULL,
                src_table    TEXT    NOT NULL,
                row_key      INTEGER NOT NULL,
                msg_id       INTEGER,
                is_outgoing  INTEGER NOT NULL,
                session_kind TEXT    NOT NULL,
                session_id   TEXT    NOT NULL,
                sender_uid   TEXT,
                sender_number TEXT,
                sender_name  TEXT,
                sent_at      INTEGER NOT NULL,
                content      TEXT    NOT NULL,
                text         TEXT    NOT NULL,
                numbers      TEXT    NOT NULL,
                content_ids  TEXT    NOT NULL DEFAULT '[]',
                is_notice    INTEGER NOT NULL,
                is_empty     INTEGER NOT NULL,
                seen_at      INTEGER NOT NULL,
                PRIMARY KEY (account, src_table, row_key)
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session
                ON messages (account, src_table, session_id, sent_at);
            CREATE INDEX IF NOT EXISTS idx_messages_seen ON messages (seen_at);

            CREATE TABLE IF NOT EXISTS recalls (
                id              INTEGER PRIMARY KEY,
                account         TEXT    NOT NULL,
                src_table       TEXT    NOT NULL,
                row_key         INTEGER NOT NULL,
                notice_key      INTEGER NOT NULL,
                session_kind    TEXT    NOT NULL,
                session_id      TEXT    NOT NULL,
                session_name    TEXT,
                sender_id       TEXT,
                sender_name     TEXT,
                sender_is_self  INTEGER NOT NULL,
                content         TEXT    NOT NULL,
                text            TEXT    NOT NULL,
                sent_at         INTEGER,
                recalled_at     INTEGER    NOT NULL,
                recaller_id     TEXT,
                recaller_name   TEXT,
                confidence      TEXT    NOT NULL,
                tip_text        TEXT,
                is_read         INTEGER NOT NULL DEFAULT 0,
                created_at      INTEGER NOT NULL,
                UNIQUE (account, src_table, notice_key)
            );
            CREATE INDEX IF NOT EXISTS idx_recalls_time ON recalls (recalled_at DESC);

            CREATE TABLE IF NOT EXISTS sessions (
                account      TEXT    NOT NULL,
                src_table    TEXT    NOT NULL,
                session_id   TEXT    NOT NULL,
                session_kind TEXT    NOT NULL,
                name         TEXT,
                PRIMARY KEY (account, src_table, session_id)
            );
            CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);

            -- QQ packs a multi-image / mixed-attachment send into one row, but
            -- `messages.content` holds a single value. The remaining segments
            -- live here so a revoke can rebuild every record even after a
            -- restart, when no in-memory state is left.
            CREATE TABLE IF NOT EXISTS message_media (
                account      TEXT    NOT NULL,
                src_table    TEXT    NOT NULL,
                row_key      INTEGER NOT NULL,
                position     INTEGER NOT NULL,
                content      TEXT    NOT NULL,
                seen_at      INTEGER NOT NULL,
                PRIMARY KEY (account, src_table, row_key, position)
            );
            CREATE INDEX IF NOT EXISTS idx_message_media_time ON message_media (seen_at);
            "#,
        )
        .map_err(|e| CoreError::Archive(format!("无法初始化归档表结构：{e}")))?;
        // Archives created before content ids were kept get the column added in place.
        let columns: Vec<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(messages)").map_err(archive_err)?;
            let names = stmt.query_map([], |r| r.get::<_, String>(1)).map_err(archive_err)?;
            names.collect::<Result<Vec<_>, _>>().map_err(archive_err)?
        };
        if !columns.iter().any(|c| c == "content_ids") {
            conn.execute_batch("ALTER TABLE messages ADD COLUMN content_ids TEXT NOT NULL DEFAULT '[]'")
                .map_err(archive_err)?;
        }
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(|e| CoreError::Archive(format!("无法写入归档版本：{e}")))?;
        Ok(())
    }

    /// Store or refresh messages; an empty body never replaces known content.
    pub fn upsert_messages(&self, msgs: &[ArchivedMessage], now: i64) -> CoreResult<usize> {
        let tx = self.conn.unchecked_transaction().map_err(archive_err)?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO messages (account, src_table, row_key, msg_id, is_outgoing, session_kind, session_id,
                    sender_uid, sender_number, sender_name, sent_at, content, text, numbers, content_ids, is_notice, is_empty, seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                 ON CONFLICT (account, src_table, row_key) DO UPDATE SET
                    msg_id        = COALESCE(excluded.msg_id, messages.msg_id),
                    sender_name   = COALESCE(messages.sender_name, excluded.sender_name),
                    content       = CASE WHEN excluded.is_empty = 1 THEN messages.content ELSE excluded.content END,
                    text          = CASE WHEN excluded.is_empty = 1 THEN messages.text ELSE excluded.text END,
                    numbers       = CASE WHEN excluded.is_empty = 1 THEN messages.numbers ELSE excluded.numbers END,
                    content_ids   = CASE WHEN excluded.content_ids = '[]' THEN messages.content_ids ELSE excluded.content_ids END,
                    is_notice     = excluded.is_notice,
                    is_empty      = excluded.is_empty,
                    seen_at       = excluded.seen_at",
            ).map_err(archive_err)?;
            for m in msgs {
                let empty = m.is_empty();
                stmt.execute(params![
                    m.account, m.src_table, m.row_key, m.msg_id, m.is_outgoing as i64, kind_str(m.kind),
                    m.session_id, m.sender_uid, m.sender_number, m.sender_name, m.sent_at,
                    json(&m.content)?, m.text, json(&m.numbers)?, json(&m.content_ids)?, m.is_notice as i64, empty as i64, now,
                ]).map_err(archive_err)?;
            }
        }
        tx.commit().map_err(archive_err)?;
        Ok(msgs.len())
    }

    pub fn message_by_key(&self, account: &str, table: &str, row_key: i64) -> CoreResult<Option<ArchivedMessage>> {
        self.load_one(
            &format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE account = ?1 AND src_table = ?2 AND row_key = ?3"),
            params![account, table, row_key],
        )
    }

    /// Recent, non-notice messages of one session, newest first.
    pub fn recent_in_session(&self, account: &str, table: &str, session_id: &str, limit: usize) -> CoreResult<Vec<ArchivedMessage>> {
        self.load_all(
            &format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages
                 WHERE account = ?1 AND src_table = ?2 AND session_id = ?3 AND is_notice = 0 AND is_empty = 0
                 ORDER BY sent_at DESC, row_key DESC LIMIT ?4"
            ),
            params![account, table, session_id, limit as i64],
        )
    }

    /// Is there already a revoke record for this message, whichever notice produced it?
    pub fn recall_exists_for_message(&self, account: &str, table: &str, row_key: i64) -> CoreResult<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM recalls WHERE account = ?1 AND src_table = ?2 AND row_key = ?3",
            params![account, table, row_key],
            |r| r.get(0),
        ).map_err(archive_err)?;
        Ok(n > 0)
    }

    /// The most recently archived messages across all conversations; diagnostics only.
    pub fn recent_messages(&self, limit: usize) -> CoreResult<Vec<ArchivedMessage>> {
        self.load_all(
            &format!("SELECT {MESSAGE_COLUMNS} FROM messages ORDER BY seen_at DESC, row_key DESC LIMIT ?1"),
            params![limit as i64],
        )
    }

    /// Candidates for disappearance detection. Pushing account, table, age and
    /// usability into SQL avoids deserialising thousands of unrelated rows on
    /// every poll of every table.
    pub fn recent_candidates(&self, account: &str, table: &str, since: i64, limit: usize) -> CoreResult<Vec<ArchivedMessage>> {
        self.load_all(
            &format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages
                 WHERE account = ?1 AND src_table = ?2 AND sent_at >= ?3
                   AND is_notice = 0 AND is_empty = 0
                 ORDER BY sent_at DESC, row_key DESC LIMIT ?4"
            ),
            params![account, table, since, limit as i64],
        )
    }

    /// Replace the extra media segments of one message row.
    pub fn store_extra_media(
        &self,
        account: &str,
        table: &str,
        row_key: i64,
        contents: &[RecalledContent],
        now: i64,
    ) -> CoreResult<()> {
        let tx = self.conn.unchecked_transaction().map_err(archive_err)?;
        tx.execute(
            "DELETE FROM message_media WHERE account = ?1 AND src_table = ?2 AND row_key = ?3",
            params![account, table, row_key],
        )
        .map_err(archive_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO message_media (account, src_table, row_key, position, content, seen_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(archive_err)?;
            for (position, content) in contents.iter().enumerate() {
                stmt.execute(params![account, table, row_key, position as i64, json(content)?, now])
                    .map_err(archive_err)?;
            }
        }
        tx.commit().map_err(archive_err)?;
        Ok(())
    }

    pub fn extra_media(&self, account: &str, table: &str, row_key: i64) -> CoreResult<Vec<RecalledContent>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT content FROM message_media
                 WHERE account = ?1 AND src_table = ?2 AND row_key = ?3 ORDER BY position",
            )
            .map_err(archive_err)?;
        let rows = stmt
            .query_map(params![account, table, row_key], |r| r.get::<_, String>(0))
            .map_err(archive_err)?;
        let mut out = Vec::new();
        for row in rows {
            let text = row.map_err(archive_err)?;
            if let Ok(content) = serde_json::from_str::<RecalledContent>(&text) {
                out.push(content);
            }
        }
        Ok(out)
    }

    /// Row keys in one conversation that already belong to a recall record.
    pub fn recalled_keys(&self, account: &str, table: &str, session_id: &str) -> CoreResult<std::collections::HashSet<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT row_key FROM recalls WHERE account = ?1 AND src_table = ?2 AND session_id = ?3 AND row_key > 0",
        ).map_err(archive_err)?;
        let keys = stmt
            .query_map(params![account, table, session_id], |r| r.get::<_, i64>(0))
            .map_err(archive_err)?
            .collect::<Result<std::collections::HashSet<i64>, _>>()
            .map_err(archive_err)?;
        Ok(keys)
    }

    pub fn session_name(&self, account: &str, table: &str, session_id: &str) -> CoreResult<Option<String>> {
        let name = self.conn.query_row(
            "SELECT name FROM sessions WHERE account = ?1 AND src_table = ?2 AND session_id = ?3",
            params![account, table, session_id],
            |r| r.get::<_, Option<String>>(0),
        ).optional().map_err(archive_err)?.flatten();
        Ok(name)
    }

    pub fn set_session_name(&self, account: &str, table: &str, session_id: &str, kind: SessionKind, name: &str) -> CoreResult<()> {
        self.conn.execute(
            "INSERT INTO sessions (account, src_table, session_id, session_kind, name) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (account, src_table, session_id) DO UPDATE SET name = excluded.name, session_kind = excluded.session_kind",
            params![account, table, session_id, kind_str(kind), name],
        ).map_err(archive_err)?;
        Ok(())
    }

    /// Record a revoke; `Ok(None)` when this notice was already recorded.
    pub fn insert_recall(&self, r: &NewRecall, now: i64) -> CoreResult<Option<RecallEvent>> {
        let content = match (&r.message, r.confidence) {
            (Some(m), _) => m.content.clone(),
            (None, _) => RecalledContent::NotArchived { tip_text: r.tip_text.clone() },
        };
        let text = match &r.message {
            Some(m) => m.text.clone(),
            None => r.tip_text.clone().unwrap_or_default(),
        };
        let (sender_id, sender_name, sender_is_self, sent_at, row_key) = match &r.message {
            Some(m) => (Some(m.display_sender_id()), Some(m.display_sender()), m.is_outgoing, Some(m.sent_at), m.row_key),
            None => (r.sender_id.clone(), r.sender_name.clone(), false, None, 0),
        };
        let session_name = match &r.session_name {
            Some(n) => Some(n.clone()),
            None => self.session_name(&r.account, &r.src_table, &r.session_id)?,
        };
        let mut stmt = self.conn.prepare(
            "INSERT OR IGNORE INTO recalls (account, src_table, row_key, notice_key, session_kind, session_id, session_name,
                sender_id, sender_name, sender_is_self, content, text, sent_at, recalled_at, recaller_id, recaller_name,
                confidence, tip_text, is_read, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, 0, ?19)",
        ).map_err(archive_err)?;
        let inserted = stmt.execute(params![
            r.account, r.src_table, row_key, r.notice_key, kind_str(r.kind), r.session_id, session_name,
            sender_id, sender_name, sender_is_self as i64, json(&content)?, text, sent_at, r.recalled_at,
            r.recaller_id, r.recaller_name, conf_str(r.confidence), r.tip_text, now,
        ]).map_err(archive_err)?;
        if inserted == 0 {
            return Ok(None);
        }
        let id = self.conn.last_insert_rowid();
        self.recall_by_id(id)
    }

    fn recall_by_id(&self, id: i64) -> CoreResult<Option<RecallEvent>> {
        let sql = format!("SELECT {RECALL_COLUMNS} FROM recalls WHERE id = ?1");
        self.conn.query_row(&sql, params![id], row_to_event).optional().map_err(archive_err)
    }

    pub fn list_recalls(&self, f: &RecallFilter) -> CoreResult<Vec<RecallEvent>> {
        let kind = f.kind.map(kind_str);
        let unread = f.unread_only as i64;
        let session = f.session_id.as_deref().filter(|s| !s.is_empty());
        let query = f.query.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let like = query.map(|q| format!("%{}%", escape_like(q)));
        let sql = format!(
            "SELECT {RECALL_COLUMNS} FROM recalls
             WHERE (?1 IS NULL OR session_kind = ?1)
               AND (?2 = 0 OR is_read = 0)
               AND (?3 IS NULL OR session_id = ?3)
               AND (?4 IS NULL OR text LIKE ?4 ESCAPE '\\')
             ORDER BY recalled_at DESC, id DESC LIMIT ?5 OFFSET ?6"
        );
        let limit = if f.limit == 0 { 200 } else { f.limit.min(5000) };
        let mut stmt = self.conn.prepare(&sql).map_err(archive_err)?;
        let rows = stmt
            .query_map(params![kind, unread, session, like, limit as i64, f.offset as i64], row_to_event)
            .map_err(archive_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(archive_err)
    }

    /// Recall records together with the message row they refer to. A full chat
    /// export needs this to mark revoked messages and to keep records whose
    /// original row QQ already deleted.
    pub fn recall_rows(&self) -> CoreResult<Vec<(RecallEvent, String, i64)>> {
        let sql = format!("SELECT {RECALL_COLUMNS}, src_table, row_key FROM recalls");
        let mut stmt = self.conn.prepare(&sql).map_err(archive_err)?;
        let rows = stmt
            .query_map([], |r| {
                let event = row_to_event(r)?;
                Ok((event, r.get::<_, String>(16)?, r.get::<_, i64>(17)?))
            })
            .map_err(archive_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(archive_err)
    }

    pub fn mark_read(&self, ids: &[i64], read: bool) -> CoreResult<usize> {
        let mut n = 0;
        for id in ids {
            n += self.conn.execute("UPDATE recalls SET is_read = ?1 WHERE id = ?2", params![read as i64, id]).map_err(archive_err)?;
        }
        Ok(n)
    }

    pub fn mark_all_read(&self) -> CoreResult<usize> {
        self.conn.execute("UPDATE recalls SET is_read = 1", []).map_err(archive_err)
    }

    pub fn delete_recall(&self, id: i64) -> CoreResult<bool> {
        Ok(self.conn.execute("DELETE FROM recalls WHERE id = ?1", params![id]).map_err(archive_err)? > 0)
    }

    pub fn counts(&self) -> CoreResult<(i64, i64)> {
        let archived: i64 = self.conn.query_row("SELECT count(*) FROM messages", [], |r| r.get(0)).map_err(archive_err)?;
        let unread: i64 = self.conn.query_row("SELECT count(*) FROM recalls WHERE is_read = 0", [], |r| r.get(0)).map_err(archive_err)?;
        Ok((archived, unread))
    }

    /// Delete plain (non-revoked) messages older than `cutoff`; returns rows removed.
    pub fn purge_messages_before(&self, cutoff: i64) -> CoreResult<usize> {
        let removed = self.conn.execute(
            "DELETE FROM messages WHERE seen_at < ?1
             AND NOT EXISTS (SELECT 1 FROM recalls r WHERE r.account = messages.account
                             AND r.src_table = messages.src_table AND r.row_key = messages.row_key)",
            params![cutoff],
        ).map_err(archive_err)?;
        self.conn
            .execute("DELETE FROM message_media WHERE seen_at < ?1", params![cutoff])
            .map_err(archive_err)?;
        Ok(removed)
    }

    /// Remove every stored message and revoke record.
    pub fn clear(&self) -> CoreResult<()> {
        let tx = self.conn.unchecked_transaction().map_err(archive_err)?;
        tx.execute_batch("DELETE FROM messages; DELETE FROM recalls; DELETE FROM sessions; DELETE FROM message_media;")
            .map_err(archive_err)?;
        tx.commit().map_err(archive_err)?;
        Ok(())
    }

    pub fn meta(&self, key: &str) -> CoreResult<Option<String>> {
        Ok(self.conn.query_row("SELECT v FROM kv WHERE k = ?1", params![key], |r| r.get(0)).optional().map_err(archive_err)?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> CoreResult<()> {
        self.conn.execute("INSERT INTO kv (k, v) VALUES (?1, ?2) ON CONFLICT (k) DO UPDATE SET v = excluded.v", params![key, value]).map_err(archive_err)?;
        Ok(())
    }

    fn load_one(&self, sql: &str, p: impl rusqlite::Params) -> CoreResult<Option<ArchivedMessage>> {
        self.conn.query_row(sql, p, row_to_message).optional().map_err(archive_err)
    }

    fn load_all(&self, sql: &str, p: impl rusqlite::Params) -> CoreResult<Vec<ArchivedMessage>> {
        let mut stmt = self.conn.prepare(sql).map_err(archive_err)?;
        let rows = stmt.query_map(p, row_to_message).map_err(archive_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(archive_err)
    }
}

fn archive_err(e: rusqlite::Error) -> CoreError {
    CoreError::Archive(e.to_string())
}

fn conf_str(c: Confidence) -> &'static str {
    match c {
        Confidence::Exact => "exact",
        Confidence::Inferred => "inferred",
        Confidence::Unknown => "unknown",
    }
}

fn conf_of(s: &str) -> Confidence {
    match s {
        "exact" => Confidence::Exact,
        "inferred" => Confidence::Inferred,
        _ => Confidence::Unknown,
    }
}

fn json<T: Serialize>(v: &T) -> CoreResult<String> {
    serde_json::to_string(v).map_err(|e| CoreError::Archive(format!("无法序列化：{e}")))
}

fn escape_like(q: &str) -> String {
    q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

fn row_to_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArchivedMessage> {
    let content: String = r.get(11)?;
    let numbers: String = r.get(12)?;
    Ok(ArchivedMessage {
        account: r.get(0)?,
        src_table: r.get(1)?,
        row_key: r.get(2)?,
        msg_id: r.get(3)?,
        is_outgoing: r.get::<_, i64>(4)? != 0,
        kind: kind_of(&r.get::<_, String>(5)?),
        session_id: r.get(6)?,
        sender_uid: r.get(7)?,
        sender_number: r.get(8)?,
        sender_name: r.get(9)?,
        sent_at: r.get(10)?,
        content: serde_json::from_str(&content).unwrap_or(RecalledContent::Other { label: "[内容解析失败]".into() }),
        text: String::new(),
        numbers: serde_json::from_str(&numbers).unwrap_or_default(),
        content_ids: serde_json::from_str(&r.get::<_, String>(13)?).unwrap_or_default(),
        is_notice: r.get::<_, i64>(14)? != 0,
    })
    .map(|mut m| {
        m.text = content_text(&m.content);
        m
    })
}

fn row_to_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<RecallEvent> {
    let content: String = r.get(8)?;
    Ok(RecallEvent {
        id: r.get(0)?,
        account: r.get(1)?,
        session_kind: kind_of(&r.get::<_, String>(2)?),
        session_id: r.get(3)?,
        session_name: r.get(4)?,
        sender_id: r.get::<_, Option<String>>(5)?.unwrap_or_else(|| "unknown".into()),
        sender_name: r.get(6)?,
        sender_is_self: r.get::<_, i64>(7)? != 0,
        content: serde_json::from_str(&content).unwrap_or(RecalledContent::Other { label: "[内容解析失败]".into() }),
        sent_at: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
        recalled_at: r.get(10)?,
        recaller_id: r.get(11)?,
        recaller_name: r.get(12)?,
        confidence: conf_of(&r.get::<_, String>(13)?),
        tip_text: r.get(14)?,
        read: r.get::<_, i64>(15)? != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7u8; 32];

    fn open(dir: &Path) -> Archive {
        Archive::open(&dir.join("archive.db"), &KEY).unwrap()
    }

    fn msg(table: &str, key: i64, session: &str, sender: &str, text: &str, sent_at: i64) -> ArchivedMessage {
        ArchivedMessage {
            account: "10001".into(),
            src_table: table.into(),
            row_key: key,
            msg_id: Some(1000 + key),
            is_outgoing: false,
            kind: if table.starts_with("group") { SessionKind::Group } else { SessionKind::Private },
            session_id: session.into(),
            sender_uid: Some(format!("u_{sender}")),
            sender_number: Some(sender.into()),
            sender_name: Some(sender.into()),
            sent_at,
            text: text.to_string(),
            content: RecalledContent::Text { text: text.to_string() },
            numbers: BTreeMap::from([("40001".to_string(), 1000 + key), ("40012".to_string(), 77)]),
            content_ids: Vec::new(),
            is_notice: false,
        }
    }

    fn blank(m: &ArchivedMessage) -> ArchivedMessage {
        ArchivedMessage {
            content: RecalledContent::Other { label: EMPTY_LABEL.into() },
            text: String::new(),
            ..m.clone()
        }
    }

    fn new_recall(m: &ArchivedMessage, notice_key: i64) -> NewRecall {
        NewRecall {
            account: m.account.clone(),
            src_table: m.src_table.clone(),
            notice_key,
            message: Some(m.clone()),
            kind: m.kind,
            session_id: m.session_id.clone(),
            session_name: None,
            sender_id: None,
            sender_name: None,
            recaller_id: Some("u_boss".into()),
            recaller_name: Some("群主".into()),
            recalled_at: 5000,
            confidence: Confidence::Exact,
            tip_text: Some("群主 撤回了一条消息".into()),
        }
    }

    #[test]
    fn empty_refresh_never_erases_known_text() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let original = msg("group_msg_table", 10, "200", "zhang", "明天三点开会", 1000);
        a.upsert_messages(&[original.clone()], 1100).unwrap();

        a.upsert_messages(&[blank(&original)], 1200).unwrap();
        let kept = a.message_by_key("10001", "group_msg_table", 10).unwrap().unwrap();
        assert_eq!(kept.content, original.content);
        assert_eq!(kept.sent_at, 1000);

        let edited = msg("group_msg_table", 10, "200", "zhang", "改为四点", 1000);
        a.upsert_messages(&[edited.clone()], 1300).unwrap();
        assert_eq!(a.message_by_key("10001", "group_msg_table", 10).unwrap().unwrap().content, edited.content);

        assert!(a.message_by_key("10001", "group_msg_table", 99).unwrap().is_none());
    }

    #[test]
    fn recalls_are_recorded_once_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let m = msg("c2c_msg_table", 5, "300", "li", "secret plan", 900);
        a.upsert_messages(&[m.clone()], 950).unwrap();

        let event = a.insert_recall(&new_recall(&m, 6), 1000).unwrap().expect("first insert records");
        assert_eq!(event.sender_name.as_deref(), Some("li"));
        assert_eq!(event.recaller_name.as_deref(), Some("群主"));
        assert_eq!(event.confidence, Confidence::Exact);
        assert!(!event.read);
        assert!(a.insert_recall(&new_recall(&m, 6), 1001).unwrap().is_none(), "same notice is ignored");

        assert_eq!(a.mark_read(&[event.id], true).unwrap(), 1);
        assert!(a.recall_by_id(event.id).unwrap().unwrap().read);
        assert!(a.delete_recall(event.id).unwrap());
        assert!(!a.delete_recall(event.id).unwrap());
    }

    #[test]
    fn content_ids_survive_empty_refreshes_and_find_recalls_by_message() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let mut m = msg("group_msg_table", 10, "200", "zhang", "周五之前交", 1000);
        m.content_ids = vec![7_001_000_000_000_000_001];
        a.upsert_messages(&[m.clone()], 1100).unwrap();
        a.upsert_messages(&[blank(&m)], 1200).unwrap();
        let kept = a.message_by_key("10001", "group_msg_table", 10).unwrap().unwrap();
        assert_eq!(kept.content_ids, vec![7_001_000_000_000_000_001]);

        assert!(!a.recall_exists_for_message("10001", "group_msg_table", 10).unwrap());
        a.insert_recall(&new_recall(&m, 6), 1000).unwrap().unwrap();
        assert!(a.recall_exists_for_message("10001", "group_msg_table", 10).unwrap());
        assert!(!a.recall_exists_for_message("10001", "group_msg_table", 11).unwrap());
    }

    #[test]
    fn a_recall_without_the_message_keeps_what_the_notice_said() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let r = NewRecall {
            account: "10001".into(),
            src_table: "group_msg_table".into(),
            notice_key: 9,
            message: None,
            kind: SessionKind::Group,
            session_id: "200".into(),
            session_name: None,
            sender_id: Some("u_zhang".into()),
            sender_name: Some("张三".into()),
            recaller_id: Some("u_op".into()),
            recaller_name: Some("群主".into()),
            recalled_at: 5000,
            confidence: Confidence::Unknown,
            tip_text: Some("群主 撤回了一条消息".into()),
        };
        let event = a.insert_recall(&r, 6000).unwrap().unwrap();
        assert_eq!(event.sender_name.as_deref(), Some("张三"));
        assert!(matches!(event.content, RecalledContent::NotArchived { .. }));
    }

    #[test]
    fn list_applies_kind_unread_session_and_search_filters() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let group = msg("group_msg_table", 1, "200", "zhang", "预算表 100% 完成", 10);
        let private = msg("c2c_msg_table", 2, "300", "li", "晚餐吃什么", 20);
        let other = msg("group_msg_table", 3, "201", "wang", "预算表在群里", 30);
        a.upsert_messages(&[group.clone(), private.clone(), other.clone()], 40).unwrap();
        let ids: Vec<i64> = [(&group, 11), (&private, 12), (&other, 13)]
            .iter()
            .map(|(m, k)| a.insert_recall(&new_recall(m, *k), 100).unwrap().unwrap().id)
            .collect();
        a.mark_read(&[ids[2]], true).unwrap();

        let all = a.list_recalls(&RecallFilter { limit: 50, ..Default::default() }).unwrap();
        assert_eq!(all.len(), 3, "newest first regardless of read state");
        let groups = a.list_recalls(&RecallFilter { kind: Some(SessionKind::Group), limit: 50, ..Default::default() }).unwrap();
        assert_eq!(groups.len(), 2);
        let unread = a.list_recalls(&RecallFilter { unread_only: true, limit: 50, ..Default::default() }).unwrap();
        assert_eq!(unread.len(), 2);
        let session = a.list_recalls(&RecallFilter { session_id: Some("300".into()), limit: 50, ..Default::default() }).unwrap();
        assert_eq!(session[0].session_name.as_deref(), None);
        assert_eq!(session[0].sender_id, "li");

        let found = a.list_recalls(&RecallFilter { query: Some("预算".into()), limit: 50, ..Default::default() }).unwrap();
        assert_eq!(found.len(), 2);
        // `%` and `_` are literal in the search box
        assert_eq!(a.list_recalls(&RecallFilter { query: Some("100%".into()), limit: 50, ..Default::default() }).unwrap().len(), 1);
        assert!(a.list_recalls(&RecallFilter { query: Some("___".into()), limit: 50, ..Default::default() }).unwrap().is_empty());

        assert_eq!(a.counts().unwrap(), (3, 2));
    }

    #[test]
    fn purge_drops_old_plain_messages_but_keeps_revoked_ones() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let keep = msg("group_msg_table", 1, "200", "zhang", "kept", 10);
        let drop_me = msg("group_msg_table", 2, "200", "li", "dropped", 10);
        let fresh = msg("group_msg_table", 3, "200", "wang", "fresh", 10);
        a.upsert_messages(&[keep.clone(), drop_me], 100).unwrap();
        a.upsert_messages(&[fresh], 900).unwrap();
        a.insert_recall(&new_recall(&keep, 50), 500).unwrap().unwrap();

        assert_eq!(a.purge_messages_before(800).unwrap(), 1);
        assert!(a.message_by_key("10001", "group_msg_table", 1).unwrap().is_some());
        assert!(a.message_by_key("10001", "group_msg_table", 2).unwrap().is_none());
        assert!(a.message_by_key("10001", "group_msg_table", 3).unwrap().is_some());

        a.clear().unwrap();
        assert_eq!(a.counts().unwrap(), (0, 0));
        assert!(a.list_recalls(&RecallFilter::default()).unwrap().is_empty());
    }

    #[test]
    fn wrong_or_short_key_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        drop(open(dir.path()));
        assert!(matches!(Archive::open(&dir.path().join("archive.db"), &[8u8; 32]), Err(CoreError::Archive(_))));
        assert!(matches!(Archive::open(&dir.path().join("other.db"), &[1u8; 16]), Err(CoreError::Config(_))));
    }

    #[test]
    #[cfg(windows)]
    fn key_from_secret_store_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::new(dir.path().join("secrets"));
        let path = dir.path().join("archive.db");
        drop(Archive::open_with_store(&path, &store).unwrap());
        let again = Archive::open_with_store(&path, &store).unwrap();
        assert!(again.meta("anything").unwrap().is_none());
        again.set_meta("anything", "value").unwrap();
        assert_eq!(again.meta("anything").unwrap().as_deref(), Some("value"));
    }

    #[test]
    fn content_text_covers_every_shape() {
        assert_eq!(content_text(&RecalledContent::Text { text: "hi".into() }), "hi");
        assert!(content_text(&RecalledContent::Image { file_name: Some("a.png".into()), local_path: None }).contains("a.png"));
        assert!(content_text(&RecalledContent::File { file_name: None, size: Some(12), local_path: None }).contains("12"));
        assert_eq!(content_text(&RecalledContent::NotArchived { tip_text: None }), "");
    }

    #[test]
    fn messages_from_notices_are_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(dir.path());
        let mut notice = msg("group_msg_table", 9, "200", "sys", "", 10);
        notice.is_notice = true;
        notice.content = RecalledContent::Other { label: "[系统提示]".into() };
        let normal = msg("group_msg_table", 10, "200", "zhang", "hello", 11);
        a.upsert_messages(&[notice, normal.clone()], 20).unwrap();
        let recent = a.recent_in_session("10001", "group_msg_table", "200", 10).unwrap();
        assert_eq!(recent, vec![normal]);
    }
}
