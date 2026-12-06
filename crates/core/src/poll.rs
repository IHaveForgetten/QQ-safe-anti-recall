//! One account's polling step: read what is new from a snapshot and detect revokes.
//!
//! Work only happens when QQ's database files changed since the last look.
//!
//! **Reading new rows.** Message ids (the table's `rowid`) are *not* ordered by
//! time in NTQQ: different conversations live in different id ranges, and even
//! inside one conversation ids can be non-monotonic. Ordering by rowid would
//! miss most new messages. Instead the column `40058` is a per-conversation
//! counter that grows with every new row, and is indexed as
//! `(40027, 40058)`. Each conversation therefore keeps its own cursor and each
//! poll reads only the rows past it: a handful of index seeks, a few ms.
//!
//! **Detecting revokes.** QQ deletes the row of a revoked message. So the
//! reliable signal is an archived message whose row has disappeared or lost
//! its body; revoke notices add who revoked and the original wording, but their
//! layout varies between senders and QQ builds. Both are checked on every poll,
//! and a disappearance is confirmed against a fresh full snapshot before it
//! becomes a record.
//!
//! On the very first poll only the newest few rows per conversation are kept as
//! context: history is not replayed.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::archive::{content_text, Archive, ArchivedMessage, NewRecall};
use crate::cipher::DbCredential;
use crate::error::{CoreError, CoreResult};
use crate::media::MediaStore;
use crate::model::{RecallEvent, RecalledContent, RecordTypes};
use crate::parser::{self, ParsedMessage, Segment};
use crate::schema::{self, RawRow, TableInfo};
use crate::snapshot::{self, NtDbPaths, SnapshotPaths, SnapshotState};

/// Rows read per table on the legacy (no cursor columns) path.
pub const DEFAULT_WINDOW: usize = 600;
pub const MAX_WINDOW: usize = 4_800;
/// Rows archived on first sight per conversation, so a revoke right after
/// start-up still resolves.
pub const INITIAL_CONTEXT: usize = 50;
/// Maximum new rows read for one conversation in one poll.
const MAX_NEW_ROWS: usize = 800;
/// Only messages this recent can be the target of a revoke we detect by
/// disappearance. Older ones are handled by their notice row.
const RECALL_WINDOW: i64 = 2 * 3600;
/// Maximum archived rows considered per table per poll.
const RECALL_SCAN: usize = 5_000;
/// `40003` is almost always increasing, but a busy conversation can have a
/// row slightly out of order. Rewind the cursor by this much and rely on the
/// seen-row set to deduplicate.
const CURSOR_BACKTRACK: i64 = 8;
/// Cap on remembered row keys per conversation.
const SEEN_LIMIT: usize = 500;
/// Outer row types QQ uses for system notices. A message row that becomes one
/// of these was rewritten in place by a revoke (same rowid, same cursor).
const SYSTEM_ROW_TYPES: [i64; 2] = [5, 17];

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Cheap fingerprint of QQ's database files: sizes and modification times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceStamp {
    pub db_len: u64,
    pub db_mtime_ns: u128,
    pub wal_len: u64,
    pub wal_mtime_ns: u128,
}

/// Read the fingerprint; uses attribute reads only, never file content.
pub fn source_stamp(db: &Path) -> SourceStamp {
    fn stat(p: &Path) -> (u64, u128) {
        std::fs::metadata(p)
            .map(|m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                (m.len(), mtime)
            })
            .unwrap_or_default()
    }
    let (db_len, db_mtime_ns) = stat(db);
    let (wal_len, wal_mtime_ns) = stat(&snapshot::wal_path(db));
    SourceStamp { db_len, db_mtime_ns, wal_len, wal_mtime_ns }
}

#[derive(Default)]
struct ConversationState {
    cursor: i64,
    primed: bool,
    /// Row keys already handled, so a rewound cursor cannot replay them.
    seen: HashSet<i64>,
}

/// Fallback for a table without the cursor columns: a time-ordered window.
#[derive(Default)]
struct LegacyState {
    seen: HashSet<i64>,
    primed: bool,
}

#[derive(Default)]
struct TableState {
    conversations: HashMap<i64, ConversationState>,
    legacy: LegacyState,
}

/// Everything kept in memory about one monitored account.
pub struct AccountRuntime {
    pub info: crate::paths::AccountDb,
    pub snapshot: SnapshotPaths,
    pub credential: Option<DbCredential>,
    pub last_verified_at: Option<i64>,
    snap_state: SnapshotState,
    tables: HashMap<String, TableState>,
    last_stamp: Option<SourceStamp>,
    /// Copies of image / video / file bytes, kept before QQ can drop them.
    media: MediaStore,
    /// Which message kinds this account is allowed to archive and record.
    pub record_types: RecordTypes,
    /// Which conversations this account may record; `None` means all of them.
    pub record_sessions: Option<Vec<String>>,
}

impl AccountRuntime {
    pub fn new(
        info: crate::paths::AccountDb,
        snapshot: SnapshotPaths,
        credential: Option<DbCredential>,
        app_root: &Path,
    ) -> Self {
        let media = MediaStore::new(app_root, &info.db);
        Self {
            info,
            snapshot,
            credential,
            last_verified_at: None,
            snap_state: SnapshotState::default(),
            tables: HashMap::new(),
            last_stamp: None,
            media,
            record_types: RecordTypes::default(),
            record_sessions: None,
        }
    }

    pub fn account(&self) -> &str {
        &self.info.account
    }
}

#[derive(Debug, Default)]
pub struct PollReport {
    /// QQ's files changed since the previous poll.
    pub changed: bool,
    pub full_copy: bool,
    pub new_messages: usize,
    pub recalls: Vec<RecallEvent>,
    /// `(table, row key)` of rows that went away. They become recalls only
    /// after [`poll_account`] confirms them with `force_full`.
    pub gone: Vec<(String, i64)>,
    /// Image bytes copied into the app's own media folder this round.
    pub media_saved: usize,
    pub elapsed_ms: u64,
    // Stage timings, kept separate so a slow check can be attributed instead
    // of guessed at. They are milliseconds within this poll.
    pub snapshot_ms: u64,
    pub open_ms: u64,
    pub rows_ms: u64,
    pub archive_ms: u64,
    pub gone_ms: u64,
    pub tables_ms: u64,
}

/// Rows to archive. `context` is history kept on first sight: it is archived
/// but must not fire notices or reminders. `fresh` arrived after our cursor.
#[derive(Default)]
struct NewRows {
    context: Vec<RawRow>,
    fresh: Vec<RawRow>,
    /// True when this poll is the first sight of at least one conversation.
    primed_now: bool,
}

/// New rows of every conversation, oldest first. Also advances each
/// conversation's cursor.
fn cursor_rows(conn: &rusqlite::Connection, table: &TableInfo, state: &mut TableState) -> CoreResult<NewRows> {
    let mut keys = schema::conversation_keys(conn, table)?;
    keys.sort_unstable();
    keys.dedup();
    let mut out = NewRows::default();
    let mut wanted = Vec::new();
    let mut null_key_after = None;
    for key in keys {
        let entry = state.conversations.entry(key).or_default();
        if !entry.primed {
            // First sight: keep the newest few rows as context, and start the
            // cursor at the current maximum so history is never replayed.
            let tail = schema::conversation_tail(conn, table, key, INITIAL_CONTEXT)?;
            entry.cursor = tail.iter().filter_map(schema::cursor_of).max().unwrap_or(0);
            entry.seen = tail.iter().map(|r| r.key).collect();
            entry.primed = true;
            out.primed_now = true;
            out.context.extend(tail.into_iter().rev());
            tracing::debug!(table = %table.name, context = out.context.len(), "primed conversation");
            continue;
        }
        let after = entry.cursor.saturating_sub(CURSOR_BACKTRACK);
        if key == 0 {
            // COALESCE(40027, 0) cannot use the ordinary composite index.
            null_key_after = Some(after);
        } else {
            wanted.push((key, after));
        }
    }

    // One indexed join for all normal conversations instead of one prepared
    // statement and random page seek per conversation on every poll.
    let mut candidates = schema::conversations_since(conn, table, &wanted, MAX_NEW_ROWS)?;
    if let Some(after) = null_key_after {
        candidates.extend(schema::conversation_since(conn, table, 0, after, MAX_NEW_ROWS)?);
    }
    for row in candidates {
        let key = row
            .cells
            .get(schema::CONVERSATION_COLUMN)
            .and_then(|cell| cell.as_i64())
            .unwrap_or(0);
        let entry = state.conversations.entry(key).or_default();
        entry.cursor = entry.cursor.max(schema::cursor_of(&row).unwrap_or(0));
        if entry.seen.insert(row.key) {
            out.fresh.push(row);
        }
    }
    for (key, entry) in &mut state.conversations {
        if entry.primed && entry.seen.len() > SEEN_LIMIT {
            entry.seen = schema::conversation_tail(conn, table, *key, SEEN_LIMIT)?
                .iter()
                .map(|r| r.key)
                .collect();
        }
    }
    Ok(out)
}

/// Fallback for tables lacking `40027` / `40058`: newest rows by timestamp.
fn legacy_rows(conn: &rusqlite::Connection, table: &TableInfo, state: &mut TableState) -> CoreResult<NewRows> {
    let rows = schema::time_window(conn, table, DEFAULT_WINDOW)?;
    let ordered: Vec<RawRow> = rows.iter().rev().cloned().collect();
    let mut out = NewRows::default();
    if state.legacy.primed {
        out.fresh = ordered.iter().filter(|r| !state.legacy.seen.contains(&r.key)).cloned().collect();
    } else {
        state.legacy.primed = true;
        out.primed_now = true;
        out.context = ordered.iter().skip(ordered.len().saturating_sub(INITIAL_CONTEXT)).cloned().collect();
    }
    state.legacy.seen = rows.iter().map(|r| r.key).collect();
    Ok(out)
}

/// Every attachment segment of one row. QQ packs a multi-image (or mixed
/// image + file) send into a single row, but `messages.content` holds only one
/// value, so the rest are persisted separately until a revoke needs them.
fn media_contents(m: &ParsedMessage) -> Vec<RecalledContent> {
    m.segments
        .iter()
        .filter_map(|s| match s {
            Segment::Image { .. } | Segment::Video { .. } | Segment::File { .. } => Some(s.to_content()),
            _ => None,
        })
        .collect()
}

/// Whether two segments describe the same attachment (the one already stored
/// as the row's primary content).
fn same_media(a: &RecalledContent, b: &RecalledContent) -> bool {
    match (a, b) {
        (RecalledContent::Image { file_name: x, .. }, RecalledContent::Image { file_name: y, .. })
        | (RecalledContent::Video { file_name: x, .. }, RecalledContent::Video { file_name: y, .. })
        | (RecalledContent::File { file_name: x, .. }, RecalledContent::File { file_name: y, .. }) => x == y,
        _ => false,
    }
}

/// A stable negative notice key, far from both real notice row keys and the
/// `-row_key` keys used for vanished rows.
fn extra_notice_key(row_key: i64, index: usize) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("{row_key}#{index}").bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    i64::MIN + (hash % 1_000_000_000_000) as i64
}

/// One extra recall per additional attachment stored for this row. The extras
/// live in the archive, so they survive a restart between send and revoke.
/// Preservation is retried here: QQ often writes the cache file a moment after
/// the message row appears.
fn extra_recalls(
    base: &NewRecall,
    account: &str,
    table: &str,
    row_key: i64,
    archive: &Archive,
    media: &mut MediaStore,
    types: &RecordTypes,
    report: &mut PollReport,
) -> CoreResult<Vec<NewRecall>> {
    let contents = archive.extra_media(account, table, row_key)?;
    let mut out = Vec::new();
    for (index, mut content) in contents.into_iter().enumerate() {
        if !types.allows(&content) {
            continue;
        }
        if media.preserve(&mut content) {
            report.media_saved += 1;
        }
        let mut record = base.clone();
        if let Some(m) = record.message.as_mut() {
            m.content = content.clone();
            m.text = content_text(&content);
        }
        record.notice_key = extra_notice_key(row_key, index);
        out.push(record);
    }
    Ok(out)
}

/// Archived messages of this table whose row has disappeared or lost its body.
///
/// A row that merely fell out of a window is still present in the table, so it
/// is not reported: presence is checked by rowid, independent of any ordering.
fn disappeared(
    conn: &rusqlite::Connection,
    archive: &Archive,
    account: &str,
    table: &TableInfo,
    now: i64,
) -> CoreResult<Vec<ArchivedMessage>> {
    // Filters live in SQL: a poll used to load and deserialise thousands of
    // unrelated rows for every table.
    let candidates: Vec<ArchivedMessage> = archive
        .recent_candidates(account, &table.name, now - RECALL_WINDOW, RECALL_SCAN)?
        .into_iter()
        .filter(|m| m.is_usable())
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<i64> = candidates.iter().map(|m| m.row_key).collect();
    let present = schema::row_state_by_keys(conn, table, &keys)?;
    Ok(candidates
        .into_iter()
        .filter(|m| match present.get(&m.row_key) {
            // Deleted outright.
            None => true,
            // Body cleared, or the row was rewritten in place into a notice.
            Some((has_body, kind)) => {
                !has_body || kind.is_some_and(|k| SYSTEM_ROW_TYPES.contains(&k))
            }
        })
        .collect())
}

/// Whether a conversation is on the user's list. Rows without a session id are
/// QQ's own system rows and never match an explicit list.
fn session_allowed(sessions: &Option<Vec<String>>, kind: crate::model::SessionKind, session_id: &str) -> bool {
    match sessions {
        None => true,
        Some(list) => !session_id.is_empty() && list.iter().any(|s| s == &crate::model::session_key(kind, session_id)),
    }
}

/// Handle one message table: archive new rows, act on notices, and report
/// (or, on a forced pass, confirm) rows that went away.
fn process_table(
    conn: &rusqlite::Connection,
    account: &str,
    table: &TableInfo,
    state: &mut TableState,
    archive: &Archive,
    media: &mut MediaStore,
    types: &RecordTypes,
    sessions: &Option<Vec<String>>,
    force_full: bool,
    now: i64,
    report: &mut PollReport,
) -> CoreResult<()> {
    let rows_started = Instant::now();
    let rows = if table.has_cursor() {
        cursor_rows(conn, table, state)?
    } else {
        legacy_rows(conn, table, state)?
    };
    report.rows_ms += rows_started.elapsed().as_millis() as u64;
    // Context rows are history: archive them so a revoke right after start-up
    // can still be resolved, but never treat their notices as new events.
    // Conversations outside the user's list are dropped here, before any file
    // copy or database write, so nothing about them is ever stored.
    let context: Vec<ParsedMessage> = rows
        .context
        .iter()
        .map(|r| parser::parse_row(account, table, r))
        .filter(|m| session_allowed(sessions, m.kind, m.session_id.as_deref().unwrap_or_default()))
        .collect();
    let fresh: Vec<ParsedMessage> = rows
        .fresh
        .iter()
        .map(|r| parser::parse_row(account, table, r))
        .filter(|m| session_allowed(sessions, m.kind, m.session_id.as_deref().unwrap_or_default()))
        .collect();
    let parsed_all: Vec<&ParsedMessage> = context.iter().chain(fresh.iter()).collect();

    // Drop disabled message kinds before any file copy or database write.
    let mut pairs: Vec<(&ParsedMessage, ArchivedMessage)> = parsed_all
        .into_iter()
        .map(|parsed| (parsed, ArchivedMessage::from_parsed(account, parsed, now)))
        .filter(|(_, message)| message.is_notice || types.allows(&message.content))
        .collect();

    for (parsed, message) in pairs.iter_mut() {
        if message.is_notice {
            continue;
        }
        let parsed: &ParsedMessage = *parsed;
        // This is the only moment before a revoke where the bytes still exist.
        // Preserve every segment once; the one matching the row's primary
        // content replaces it so the main record also carries the saved path.
        let mut extras = media_contents(parsed);
        for item in &mut extras {
            if media.preserve(item) {
                report.media_saved += 1;
            }
        }
        if let Some(at) = extras.iter().position(|c| same_media(c, &message.content)) {
            let primary = extras.remove(at);
            message.content = primary.clone();
            message.text = content_text(&primary);
        }
        // A row's segments never change, so rows without extras need no write
        // at all — otherwise every re-read context row would hit the database.
        if !extras.is_empty() {
            archive.store_extra_media(account, &table.name, message.row_key, &extras, now)?;
        }
    }
    let messages: Vec<ArchivedMessage> = pairs.into_iter().map(|(_, message)| message).collect();
    let archive_started = Instant::now();
    archive.upsert_messages(&messages, now)?;
    report.archive_ms += archive_started.elapsed().as_millis() as u64;
    report.new_messages += fresh.len();

    // QQ removes the original row on revoke, so a just-archived row that is
    // gone is the strongest signal we have — it works even when the notice has
    // an unfamiliar layout or no notice row is written at all.
    // On the priming poll, rows that vanished before the tool ever ran are
    // history, not new revokes.
    let gone_started = Instant::now();
    let gone: Vec<ArchivedMessage> = if rows.primed_now {
        Vec::new()
    } else {
        disappeared(conn, archive, account, table, now)?
    }
    .into_iter()
    .filter(|m| session_allowed(sessions, m.kind, &m.session_id))
    .collect();
    report.gone_ms += gone_started.elapsed().as_millis() as u64;

    let mut filed: Vec<i64> = Vec::new();
    for msg in &fresh {
        let Some(tip) = crate::revoke::analyze(msg) else { continue };
        let resolution = crate::recall::resolve_tip(msg, &tip, archive, &gone)?;
        let target = resolution.message.as_ref().filter(|m| m.row_key > 0).map(|m| m.row_key);
        let mut record = crate::recall::recall_from_notice(msg, &tip, resolution, now);
        // A notice can carry the revoked picture even when the original row was
        // never archived; try to keep those bytes too.
        let mut allowed = true;
        if let Some(message) = record.message.as_mut() {
            if media.preserve(&mut message.content) {
                report.media_saved += 1;
            }
            allowed = types.allows(&message.content);
        }
        if let Some(key) = target {
            filed.push(key);
        }
        if !allowed {
            continue;
        }
        if let Some(event) = archive.insert_recall(&record, now)? {
            report.recalls.push(event);
        }
        let row_key = record.message.as_ref().map(|m| m.row_key).filter(|k| *k > 0).or(target).unwrap_or(0);
        if row_key > 0 {
            for extra in extra_recalls(&record, account, &table.name, row_key, archive, media, types, report)? {
                if let Some(event) = archive.insert_recall(&extra, now)? {
                    report.recalls.push(event);
                }
            }
        }
    }

    for m in &gone {
        if !types.allows(&m.content) {
            continue;
        }
        if force_full {
            let already = filed.contains(&m.row_key) || archive.recall_exists_for_message(account, &table.name, m.row_key)?;
            if !already {
                let mut record = crate::recall::recall_from_vanished(m, now);
                if let Some(message) = record.message.as_mut() {
                    if media.preserve(&mut message.content) {
                        report.media_saved += 1;
                    }
                }
                if let Some(event) = archive.insert_recall(&record, now)? {
                    report.recalls.push(event);
                }
                for extra in extra_recalls(&record, account, &table.name, m.row_key, archive, media, types, report)? {
                    if let Some(event) = archive.insert_recall(&extra, now)? {
                        report.recalls.push(event);
                    }
                }
            }
        } else {
            report.gone.push((table.name.clone(), m.row_key));
        }
    }
    Ok(())
}

/// Errors that mean our own copy of the database is no longer usable.
fn snapshot_unreadable(e: &CoreError) -> bool {
    match e {
        CoreError::KeyRejected(_) | CoreError::Cipher(_) => true,
        CoreError::Schema(message) => {
            let lower = message.to_ascii_lowercase();
            lower.contains("malformed") || lower.contains("not a database") || lower.contains("disk image")
        }
        _ => false,
    }
}

/// Poll one account once.
///
/// With `force_full` the "unchanged" shortcut is skipped, the main file is
/// copied again, and rows that went away are *confirmed* instead of merely reported.
///
/// A snapshot that turns out to be unreadable is thrown away and rebuilt once:
/// the incremental copy compares page fingerprints it keeps in memory, so a file
/// damaged behind our back would otherwise fail every poll from then on.
pub fn poll_account(rt: &mut AccountRuntime, archive: &Archive, force_full: bool, now: i64) -> CoreResult<PollReport> {
    match poll_once(rt, archive, force_full, now) {
        Err(e) if !force_full && snapshot_unreadable(&e) => {
            snapshot::invalidate(&rt.snapshot, &mut rt.snap_state);
            tracing::warn!(account = %crate::model::mask_id(rt.account()), error = %e, "快照已不可读，正在重建");
            poll_once(rt, archive, true, now)
        }
        other => other,
    }
}

fn poll_once(rt: &mut AccountRuntime, archive: &Archive, force_full: bool, now: i64) -> CoreResult<PollReport> {
    let started = Instant::now();
    let mut report = PollReport::default();

    let stamp = source_stamp(&rt.info.db);
    report.changed = Some(stamp) != rt.last_stamp;
    if !report.changed && !force_full {
        return Ok(report);
    }

    let refresh_started = Instant::now();
    let refresh = snapshot::refresh(
        &NtDbPaths { db: rt.info.db.clone() },
        &rt.snapshot,
        force_full,
        &mut rt.snap_state,
    )?;
    report.snapshot_ms = refresh_started.elapsed().as_millis() as u64;
    report.full_copy = refresh.full_copy;

    let Some(credential) = rt.credential.clone() else {
        return Err(CoreError::KeyNotFound);
    };
    let open_started = Instant::now();
    let (conn, verified) = crate::cipher::open(&rt.snapshot.db, &credential)?;
    report.open_ms = open_started.elapsed().as_millis() as u64;
    rt.credential = Some(verified);
    rt.last_verified_at = Some(now);

    let account = rt.info.account.clone();
    let tables_started = Instant::now();
    let tables = schema::discover(&conn)?;
    report.tables_ms += tables_started.elapsed().as_millis() as u64;
    for table in tables {
        let state = rt.tables.entry(table.name.clone()).or_default();
        let table_started = Instant::now();
        process_table(
            &conn,
            &account,
            &table,
            state,
            archive,
            &mut rt.media,
            &rt.record_types,
            &rt.record_sessions,
            force_full,
            now,
            &mut report,
        )?;
        report.tables_ms += table_started.elapsed().as_millis() as u64;
    }

    rt.last_stamp = Some(if force_full { source_stamp(&rt.info.db) } else { stamp });
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::RecallFilter;
    use crate::cipher::KeyForm;
    use crate::model::{Confidence, RecalledContent, SessionKind};
    use crate::paths::AccountDb;
    use crate::testutil::{self, Fixture, GROUP_TABLE};

    const ACCOUNT: &str = "10001";
    const SESSION: &str = "20002";

    fn runtime(dir: &Path, fx: &Fixture, credential: Option<DbCredential>) -> AccountRuntime {
        AccountRuntime::new(
            AccountDb { account: ACCOUNT.into(), db: fx.db.clone(), db_bytes: 0, modified: None },
            SnapshotPaths { db: dir.join("snap").join("nt_msg.db") },
            credential,
            dir,
        )
    }

    fn revoke_json(new_msg_id: i64) -> String {
        format!(
            r#"{{"appID":"com.tencent.qq.notify.revokedmsg","newMsgId":{new_msg_id},"operatorNick":"群主","replace":"\"zhang\" 撤回了一条消息"}}"#
        )
    }

    fn recalls_of(archive: &Archive) -> Vec<RecallEvent> {
        let mut all = archive.list_recalls(&RecallFilter { limit: 10, ..Default::default() }).unwrap();
        all.sort_by_key(|r| r.id);
        all
    }

    #[test]
    fn unreadable_snapshot_errors_are_recognised() {
        assert!(snapshot_unreadable(&CoreError::KeyRejected("x".into())));
        assert!(snapshot_unreadable(&CoreError::Cipher("x".into())));
        assert!(snapshot_unreadable(&CoreError::Schema("database disk image is malformed".into())));
        assert!(!snapshot_unreadable(&CoreError::KeyNotFound));
        assert!(!snapshot_unreadable(&CoreError::SnapshotUnstable));
    }

    /// A snapshot damaged behind our back must be rebuilt instead of failing
    /// every poll from then on: the incremental copy only compares page
    /// fingerprints it keeps in memory, so it would happily skip the bad page.
    #[test]
    fn a_damaged_snapshot_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 9501, SESSION, "zhang", 1000, Some(&testutil::text_body("第一条")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(DbCredential { form: None, ..fx.credential.clone() }));
        poll_account(&mut rt, &archive, false, 2000).unwrap();

        // Ruin the copy's SQLCipher header in place, keeping its length.
        let snapshot = dir.path().join("snap").join("nt_msg.db");
        let mut bytes = std::fs::read(&snapshot).unwrap();
        assert!(bytes.len() > 64);
        for b in bytes[..64].iter_mut() {
            *b = 0xAA;
        }
        std::fs::write(&snapshot, &bytes).unwrap();

        // Republishing changes the source stamp, so a poll really runs.
        fx.publish();
        let report = poll_account(&mut rt, &archive, false, 2100).unwrap();
        assert!(report.full_copy, "a damaged snapshot must be replaced by a clean full copy");
        assert!(archive.message_by_key(ACCOUNT, "group_msg_table", 9501).unwrap().is_some());
    }

    /// Only the conversations on the user's list may be recorded; everything
    /// else must leave no message, no attachment and no revoke record behind.
    #[test]
    fn conversations_outside_the_list_are_never_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 9001, SESSION, "zhang", 1000, Some(&testutil::text_body("该记录的一句话")));
            testutil::insert_message(&c, 9002, "30003", "li", 1001, Some(&testutil::text_body("不该记录的一句话")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(DbCredential { form: None, ..fx.credential.clone() }));
        rt.record_sessions = Some(vec![crate::model::session_key(SessionKind::Group, SESSION)]);
        poll_account(&mut rt, &archive, false, 2000).unwrap();

        assert!(archive.message_by_key(ACCOUNT, "group_msg_table", 9001).unwrap().is_some());
        assert!(
            archive.message_by_key(ACCOUNT, "group_msg_table", 9002).unwrap().is_none(),
            "a conversation outside the list must not be archived"
        );

        // A revoke in the excluded conversation must not produce a record either.
        {
            let c = fx.open();
            c.execute("DELETE FROM group_msg_table WHERE \"40001\" = 9002", []).unwrap();
        }
        fx.publish();
        let pending = poll_account(&mut rt, &archive, false, 2100).unwrap();
        assert!(pending.gone.is_empty(), "rows that were never archived cannot go away");
        let confirmed = poll_account(&mut rt, &archive, true, 2200).unwrap();
        assert!(confirmed.recalls.is_empty());
        assert!(recalls_of(&archive).is_empty());
    }

    /// Several pictures from one person, revoked almost at once, must each
    /// produce their own record instead of being collapsed into one.
    #[test]
    fn several_pictures_revoked_at_once_each_get_a_record() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 8001, SESSION, "zhang", 1000, Some(&testutil::image_message_body("A.png", 9101)));
            testutil::insert_message(&c, 8002, SESSION, "zhang", 1001, Some(&testutil::image_message_body("B.png", 9102)));
            testutil::insert_message(&c, 8003, SESSION, "zhang", 1002, Some(&testutil::image_message_body("C.png", 9103)));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(DbCredential { form: None, ..fx.credential.clone() }));
        poll_account(&mut rt, &archive, false, 2000).unwrap();

        {
            let c = fx.open();
            c.execute("DELETE FROM group_msg_table WHERE \"40001\" IN (8001, 8002, 8003)", []).unwrap();
        }
        fx.publish();
        let pending = poll_account(&mut rt, &archive, false, 2100).unwrap();
        assert_eq!(pending.gone.len(), 3, "all three rows should be reported as gone");

        let confirmed = poll_account(&mut rt, &archive, true, 2200).unwrap();
        assert_eq!(confirmed.recalls.len(), 3, "each picture needs its own record");
        let names: Vec<String> = confirmed
            .recalls
            .iter()
            .filter_map(|r| match &r.content {
                RecalledContent::Image { file_name: Some(name), .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names.len(), 3, "all three pictures must survive with their file names");
        assert!(names.contains(&"A.png".into()));
        assert!(names.contains(&"B.png".into()));
        assert!(names.contains(&"C.png".into()));
    }

    /// QQ packs a multi-image send into one row. Revoking that single row must
    /// still produce one record per picture.
    #[test]
    fn one_row_with_several_pictures_keeps_every_picture() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(
                &c,
                8101,
                SESSION,
                "zhang",
                1000,
                Some(&testutil::multi_image_body(&["A.png", "B.png", "C.png"], 9201)),
            );
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(DbCredential { form: None, ..fx.credential.clone() }));
        poll_account(&mut rt, &archive, false, 2000).unwrap();

        {
            let c = fx.open();
            c.execute("DELETE FROM group_msg_table WHERE \"40001\" = 8101", []).unwrap();
        }
        fx.publish();
        let pending = poll_account(&mut rt, &archive, false, 2100).unwrap();
        assert_eq!(pending.gone.len(), 1, "one QQ row disappeared");

        let confirmed = poll_account(&mut rt, &archive, true, 2200).unwrap();
        assert_eq!(confirmed.recalls.len(), 3, "one record per picture in that row");
        let mut names: Vec<String> = confirmed
            .recalls
            .iter()
            .filter_map(|r| match &r.content {
                RecalledContent::Image { file_name: Some(name), .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        names.sort();
        assert_eq!(names, vec!["A.png".to_string(), "B.png".to_string(), "C.png".to_string()]);

        // A second confirming pass must not duplicate the records.
        let again = poll_account(&mut rt, &archive, true, 2300).unwrap();
        assert!(again.recalls.is_empty(), "notice keys must stay unique");
    }

    /// A restart between sending and revoking used to lose the extra segments
    /// (they lived only in memory). They are persisted now, and every picture
    /// must also have its own preserved byte file.
    #[test]
    fn multi_image_revoke_keeps_every_file_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        let pic = fx.db.parent().unwrap().parent().unwrap().join("nt_data/Pic/2026-12/Ori");
        std::fs::create_dir_all(&pic).unwrap();
        let md5s = [
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "cccccccccccccccccccccccccccccccc",
        ];
        for (index, md5) in md5s.iter().enumerate() {
            std::fs::write(pic.join(format!("{md5}.png")), format!("IMAGE-{index}")).unwrap();
        }
        let names: Vec<String> = md5s.iter().map(|m| format!("{m}.png")).collect();
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(
                &c,
                8201,
                SESSION,
                "zhang",
                1000,
                Some(&testutil::multi_image_body(&refs, 9301)),
            );
        }
        fx.publish();
        let credential = DbCredential { form: None, ..fx.credential.clone() };
        let mut rt = runtime(dir.path(), &fx, Some(credential.clone()));
        poll_account(&mut rt, &archive, false, 2000).unwrap();

        // Fresh runtime = process restarted; the archive is the only state left.
        let mut restarted = runtime(dir.path(), &fx, Some(credential));
        {
            let c = fx.open();
            c.execute("DELETE FROM group_msg_table WHERE \"40001\" = 8201", []).unwrap();
        }
        fx.publish();
        poll_account(&mut restarted, &archive, false, 2100).unwrap();
        let confirmed = poll_account(&mut restarted, &archive, true, 2200).unwrap();
        assert_eq!(confirmed.recalls.len(), 3, "one record per picture after a restart");

        let mut paths: Vec<String> = confirmed
            .recalls
            .iter()
            .filter_map(|event| match &event.content {
                RecalledContent::Image { local_path: Some(path), .. } => {
                    assert!(std::path::Path::new(path).is_file(), "preserved bytes missing: {path}");
                    Some(path.clone())
                }
                other => panic!("expected a preserved image, got {other:?}"),
            })
            .collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 3, "each picture needs its own file, not one shared copy");
    }

    /// A disabled message kind is never archived and never produces a record.
    #[test]
    fn disabled_record_types_are_not_archived_or_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 8301, SESSION, "zhang", 1000, Some(&testutil::text_body("保留这条文字")));
            testutil::insert_message(&c, 8302, SESSION, "zhang", 1001, Some(&testutil::image_message_body("A.png", 9401)));
        }
        fx.publish();
        let credential = DbCredential { form: None, ..fx.credential.clone() };
        let mut rt = runtime(dir.path(), &fx, Some(credential));
        let mut types = RecordTypes::default();
        types.image = false;
        rt.record_types = types;

        poll_account(&mut rt, &archive, false, 2000).unwrap();
        let archived = archive.recent_messages(20).unwrap();
        assert!(archived.iter().any(|m| m.row_key == 8301), "text must still be archived");
        assert!(!archived.iter().any(|m| m.row_key == 8302), "disabled image must not be archived");

        {
            let c = fx.open();
            c.execute("DELETE FROM group_msg_table WHERE \"40001\" IN (8301, 8302)", []).unwrap();
        }
        fx.publish();
        poll_account(&mut rt, &archive, false, 2100).unwrap();
        let confirmed = poll_account(&mut rt, &archive, true, 2200).unwrap();
        assert_eq!(confirmed.recalls.len(), 1, "only the enabled type becomes a record");
        assert!(matches!(confirmed.recalls[0].content, RecalledContent::Text { .. }));
    }

    #[test]
    fn detects_notice_revoke_and_confirms_a_blanked_row() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 7001, SESSION, "zhang", 1000, Some(&testutil::text_body("第一条")));
            testutil::insert_message(&c, 7002, SESSION, "li", 1001, Some(&testutil::text_body("第二条")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(DbCredential { form: None, ..fx.credential.clone() }));

        let first = poll_account(&mut rt, &archive, false, 2000).unwrap();
        assert!(first.changed && first.full_copy);
        assert!(first.recalls.is_empty() && first.gone.is_empty());
        assert_eq!(rt.credential.as_ref().unwrap().form, Some(KeyForm::RawKeySaltSha1));
        assert_eq!(rt.last_verified_at, Some(2000));

        let idle = poll_account(&mut rt, &archive, false, 2500).unwrap();
        assert!(!idle.changed && !idle.full_copy && idle.new_messages == 0);

        {
            let c = fx.open();
            testutil::insert_message(&c, 7003, SESSION, "wang", 2600, Some(&testutil::text_body("马上撤回的预算表")));
            testutil::insert_notice(&c, 7004, SESSION, 2660, &testutil::tip_body(&revoke_json(7003)));
        }
        fx.publish();
        let second = poll_account(&mut rt, &archive, false, 2700).unwrap();
        assert_eq!(second.new_messages, 2);
        assert_eq!(second.recalls.len(), 1);
        let event = &second.recalls[0];
        assert_eq!(event.confidence, Confidence::Exact);
        assert_eq!(event.content, RecalledContent::Text { text: "马上撤回的预算表".into() });
        assert_eq!(event.sender_name.as_deref(), Some("wang"));
        assert_eq!(event.recaller_name.as_deref(), Some("群主"));
        assert_eq!(event.recalled_at, 2660);
        assert_eq!(event.session_kind, SessionKind::Group);

        {
            let c = fx.open();
            c.execute("UPDATE group_msg_table SET \"40800\" = NULL WHERE \"40001\" = 7002", []).unwrap();
        }
        fx.publish();
        let third = poll_account(&mut rt, &archive, false, 3000).unwrap();
        assert_eq!(third.gone.len(), 1, "not reported as a recall yet");
        assert!(third.recalls.is_empty());

        let confirmed = poll_account(&mut rt, &archive, true, 3100).unwrap();
        assert!(confirmed.full_copy);
        assert!(confirmed.gone.is_empty());
        assert_eq!(confirmed.recalls.len(), 1);
        let event = &confirmed.recalls[0];
        assert_eq!(event.confidence, Confidence::Inferred);
        assert_eq!(event.content, RecalledContent::Text { text: "第二条".into() });

        let again = poll_account(&mut rt, &archive, true, 3200).unwrap();
        assert!(again.recalls.is_empty() && again.gone.is_empty());
        assert_eq!(recalls_of(&archive).len(), 2);
    }

    #[test]
    fn a_deleted_row_becomes_one_recall_not_two() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 7101, SESSION, "zhang", 1000, Some(&testutil::text_body("在的")));
            testutil::insert_message(&c, 7102, SESSION, "li", 1001, Some(&testutil::text_body_with_id("报价发你", 55_000_001)));
            testutil::insert_message(&c, 7103, SESSION, "wang", 1002, Some(&testutil::text_body("好的")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(fx.credential.clone()));
        poll_account(&mut rt, &archive, false, 1100).unwrap();

        {
            let c = fx.open();
            c.execute("DELETE FROM group_msg_table WHERE \"40001\" = 7102", []).unwrap();
            let body = testutil::revoke_body(55_000_001, "u_li", "李四", "u_zhang", "张三", 1000, "李四 撤回了一条消息", None);
            testutil::insert_gray_tip(&c, 7104, SESSION, 1200, &body);
        }
        fx.publish();
        let report = poll_account(&mut rt, &archive, false, 1300).unwrap();
        assert_eq!(report.new_messages, 1);
        assert_eq!(report.recalls.len(), 1, "the notice resolves to the deleted row");
        assert_eq!(report.recalls[0].confidence, Confidence::Exact);
        assert_eq!(report.recalls[0].content, RecalledContent::Text { text: "报价发你".into() });
        assert_eq!(report.recalls[0].recaller_name.as_deref(), Some("李四"));
        assert_eq!(report.gone.len(), 1, "the deleted row still awaits confirmation");

        let confirmed = poll_account(&mut rt, &archive, true, 1400).unwrap();
        assert!(confirmed.recalls.is_empty(), "already filed through the notice");
        assert!(confirmed.gone.is_empty());
        assert_eq!(recalls_of(&archive).len(), 1);
    }

    #[test]
    fn a_notice_that_carries_the_message_needs_no_archive() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 7201, SESSION, "zhang", 1000, Some(&testutil::text_body("在的")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(fx.credential.clone()));
        poll_account(&mut rt, &archive, false, 1100).unwrap();

        {
            let c = fx.open();
            let image = testutil::image_body("聊天截图.png", 770_001);
            let body = testutil::revoke_body(770_001, "u_wang", "王五", "u_zhao", "赵六", 1150, "王五 撤回了一条消息", Some(&image));
            testutil::insert_gray_tip(&c, 7202, SESSION, 1160, &body);
        }
        fx.publish();
        let report = poll_account(&mut rt, &archive, false, 1200).unwrap();
        assert_eq!(report.recalls.len(), 1);
        let event = &report.recalls[0];
        assert_eq!(event.confidence, Confidence::Exact);
        assert!(matches!(&event.content, RecalledContent::Image { file_name, .. } if file_name.as_deref() == Some("聊天截图.png")));
        assert_eq!(event.sender_name.as_deref(), Some("赵六"));
        assert_eq!(event.sent_at, 1150);
        assert_eq!(event.tip_text.as_deref(), Some("王五 撤回了一条消息"));
        assert!(report.gone.is_empty());
    }

    /// Regression: message ids are not time-ordered. A later message with a
    /// *smaller* rowid must still be seen, even when hundreds of unrelated rows
    /// have larger ids. This is what the old rowid window missed.
    #[test]
    fn a_later_message_with_a_smaller_rowid_is_still_seen() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_row(&c, 9001, 2, SESSION, "zhang", 1000, 100, Some(&testutil::text_body("第一条")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(fx.credential.clone()));
        poll_account(&mut rt, &archive, false, 1100).unwrap();

        {
            let c = fx.open();
            c.execute_batch("BEGIN").unwrap();
            // Older sequence, larger rowid: noise that a rowid window would show.
            for i in 0..(MAX_WINDOW as i64 + 100) {
                testutil::insert_row(&c, 10_000 + i, 2, SESSION, "li", 1000, 50 + i % 40, Some(&testutil::text_body("刷屏")));
            }
            // Newer cursor, smaller rowid than everything else.
            testutil::insert_row(&c, 1001, 2, SESSION, "wang", 1200, 101, Some(&testutil::text_body("真正的新消息")));
            c.execute_batch("COMMIT").unwrap();
        }
        fx.publish();
        let report = poll_account(&mut rt, &archive, false, 1300).unwrap();
        assert_eq!(report.new_messages, 1, "only the row past the cursor is new");
        let kept = archive.message_by_key(ACCOUNT, "group_msg_table", 1001).unwrap().unwrap();
        assert_eq!(kept.content, RecalledContent::Text { text: "真正的新消息".into() });
    }

    /// QQ can rewrite the message row into a revoke notice in place: same
    /// rowid, same cursor, so it never appears as a "new row".
    #[test]
    fn an_in_place_rewrite_into_a_system_row_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 7401, SESSION, "zhang", 1000, Some(&testutil::text_body("在的")));
            testutil::insert_message(&c, 7402, SESSION, "li", 1001, Some(&testutil::text_body("要撤回的内容")));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(fx.credential.clone()));
        poll_account(&mut rt, &archive, false, 1100).unwrap();

        {
            let c = fx.open();
            let body = testutil::tip_body("系统提示");
            c.execute(
                "UPDATE group_msg_table SET \"40011\" = 5, \"40800\" = ?1 WHERE \"40001\" = 7402",
                rusqlite::params![body],
            )
            .unwrap();
        }
        fx.publish();
        let report = poll_account(&mut rt, &archive, false, 1200).unwrap();
        assert_eq!(report.new_messages, 0, "rowid and cursor did not change");
        assert_eq!(report.gone.len(), 1);

        let confirmed = poll_account(&mut rt, &archive, true, 1300).unwrap();
        assert_eq!(confirmed.recalls.len(), 1);
        assert_eq!(confirmed.recalls[0].content, RecalledContent::Text { text: "要撤回的内容".into() });
    }

    #[test]
    fn historical_notices_on_first_sight_do_not_fire() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 7301, SESSION, "zhang", 1000, Some(&testutil::text_body("旧消息")));
            // A notice that was written long before the tool started.
            testutil::insert_notice(&c, 7302, SESSION, 1010, &testutil::tip_body(&revoke_json(7301)));
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(fx.credential.clone()));
        let first = poll_account(&mut rt, &archive, false, 2000).unwrap();
        assert!(first.recalls.is_empty(), "history must not raise a reminder");
        assert!(first.gone.is_empty());
        assert_eq!(archive.counts().unwrap().1, 0);

        // A real, new recall still fires on the next poll.
        {
            let c = fx.open();
            testutil::insert_message(&c, 7303, SESSION, "li", 2100, Some(&testutil::text_body("刚发的")));
            testutil::insert_notice(&c, 7304, SESSION, 2150, &testutil::tip_body(&revoke_json(7303)));
        }
        fx.publish();
        let second = poll_account(&mut rt, &archive, false, 2200).unwrap();
        assert_eq!(second.new_messages, 2);
        assert_eq!(second.recalls.len(), 1);
        assert_eq!(archive.counts().unwrap().1, 1);
    }

    #[test]
    fn first_poll_keeps_only_recent_context() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            for i in 0..120 {
                testutil::insert_message(&c, 8000 + i, SESSION, "zhang", i, Some(&testutil::text_body("旧消息")));
            }
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, Some(fx.credential.clone()));
        poll_account(&mut rt, &archive, false, 1000).unwrap();
        assert_eq!(archive.counts().unwrap().0 as usize, INITIAL_CONTEXT);
    }

    #[test]
    fn missing_key_is_reported_as_such() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open(&dir.path().join("archive.db"), &[5u8; 32]).unwrap();
        let fx = Fixture::new(dir.path(), ACCOUNT);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
        }
        fx.publish();
        let mut rt = runtime(dir.path(), &fx, None);
        let missing = poll_account(&mut rt, &archive, false, 1).unwrap_err();
        assert!(matches!(missing, CoreError::KeyNotFound), "{missing:?}");
        let mut rt = runtime(dir.path(), &fx, Some(DbCredential::new("00".repeat(32), "11".repeat(16))));
        assert!(matches!(poll_account(&mut rt, &archive, false, 1), Err(CoreError::KeyRejected(_))));
    }

    #[test]
    fn stamp_reflects_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("nt_msg.db");
        let before = source_stamp(&db);
        assert_eq!(before, SourceStamp { db_len: 0, db_mtime_ns: 0, wal_len: 0, wal_mtime_ns: 0 });
        std::fs::write(&db, b"abc").unwrap();
        let after = source_stamp(&db);
        assert_eq!(after.db_len, 3);
        assert_ne!(before, after);
    }
}
