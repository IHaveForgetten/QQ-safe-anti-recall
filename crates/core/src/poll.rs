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

use crate::archive::{Archive, ArchivedMessage};
use crate::cipher::DbCredential;
use crate::error::{CoreError, CoreResult};
use crate::model::RecallEvent;
use crate::parser::{self, ParsedMessage};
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
}

impl AccountRuntime {
    pub fn new(info: crate::paths::AccountDb, snapshot: SnapshotPaths, credential: Option<DbCredential>) -> Self {
        Self {
            info,
            snapshot,
            credential,
            last_verified_at: None,
            snap_state: SnapshotState::default(),
            tables: HashMap::new(),
            last_stamp: None,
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
    pub elapsed_ms: u64,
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
    let keys = schema::conversation_keys(conn, table)?;
    let mut out = NewRows::default();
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
        let candidates = schema::conversation_since(conn, table, key, after, MAX_NEW_ROWS)?;
        for row in candidates {
            entry.cursor = entry.cursor.max(schema::cursor_of(&row).unwrap_or(0));
            if entry.seen.insert(row.key) {
                out.fresh.push(row);
            }
        }
        if entry.seen.len() > SEEN_LIMIT {
            entry.seen = schema::conversation_tail(conn, table, key, SEEN_LIMIT)?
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

/// Archived messages of this table whose row has disappeared or lost its body.
///
/// A row that merely fell out of a window is still present in the table, so it
/// is not reported: presence is checked by rowid, independent of any ordering.
fn disappeared(
    conn: &rusqlite::Connection,
    archive: &Archive,
    table: &TableInfo,
    now: i64,
) -> CoreResult<Vec<ArchivedMessage>> {
    let candidates: Vec<ArchivedMessage> = archive
        .recent_messages(RECALL_SCAN)?
        .into_iter()
        .filter(|m| {
            m.src_table == table.name
                && m.sent_at >= now - RECALL_WINDOW
                && m.is_usable()
        })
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

/// Handle one message table: archive new rows, act on notices, and report
/// (or, on a forced pass, confirm) rows that went away.
fn process_table(
    conn: &rusqlite::Connection,
    account: &str,
    table: &TableInfo,
    state: &mut TableState,
    archive: &Archive,
    force_full: bool,
    now: i64,
    report: &mut PollReport,
) -> CoreResult<()> {
    let rows = if table.has_cursor() {
        cursor_rows(conn, table, state)?
    } else {
        legacy_rows(conn, table, state)?
    };
    // Context rows are history: archive them so a revoke right after start-up
    // can still be resolved, but never treat their notices as new events.
    let context: Vec<ParsedMessage> = rows.context.iter().map(|r| parser::parse_row(account, table, r)).collect();
    let fresh: Vec<ParsedMessage> = rows.fresh.iter().map(|r| parser::parse_row(account, table, r)).collect();
    let messages: Vec<ArchivedMessage> = context
        .iter()
        .chain(fresh.iter())
        .map(|m| ArchivedMessage::from_parsed(account, m, now))
        .collect();
    archive.upsert_messages(&messages, now)?;
    report.new_messages += fresh.len();

    // QQ removes the original row on revoke, so a just-archived row that is
    // gone is the strongest signal we have — it works even when the notice has
    // an unfamiliar layout or no notice row is written at all.
    // On the priming poll, rows that vanished before the tool ever ran are
    // history, not new revokes.
    let gone = if rows.primed_now {
        Vec::new()
    } else {
        disappeared(conn, archive, table, now)?
    };

    let mut filed: Vec<i64> = Vec::new();
    for msg in &fresh {
        let Some(tip) = crate::revoke::analyze(msg) else { continue };
        let resolution = crate::recall::resolve_tip(msg, &tip, archive, &gone)?;
        let target = resolution.message.as_ref().filter(|m| m.row_key > 0).map(|m| m.row_key);
        let record = crate::recall::recall_from_notice(msg, &tip, resolution, now);
        if let Some(key) = target {
            filed.push(key);
        }
        if let Some(event) = archive.insert_recall(&record, now)? {
            report.recalls.push(event);
        }
    }

    for m in &gone {
        if force_full {
            let already = filed.contains(&m.row_key) || archive.recall_exists_for_message(account, &table.name, m.row_key)?;
            if !already {
                if let Some(event) = archive.insert_recall(&crate::recall::recall_from_vanished(m, now), now)? {
                    report.recalls.push(event);
                }
            }
        } else {
            report.gone.push((table.name.clone(), m.row_key));
        }
    }
    Ok(())
}

/// Poll one account once.
///
/// With `force_full` the "unchanged" shortcut is skipped, the main file is
/// copied again, and rows that went away are *confirmed* instead of merely reported.
pub fn poll_account(rt: &mut AccountRuntime, archive: &Archive, force_full: bool, now: i64) -> CoreResult<PollReport> {
    let started = Instant::now();
    let mut report = PollReport::default();

    let stamp = source_stamp(&rt.info.db);
    report.changed = Some(stamp) != rt.last_stamp;
    if !report.changed && !force_full {
        return Ok(report);
    }

    let refresh = snapshot::refresh(
        &NtDbPaths { db: rt.info.db.clone() },
        &rt.snapshot,
        force_full,
        &mut rt.snap_state,
    )?;
    report.full_copy = refresh.full_copy;

    let Some(credential) = rt.credential.clone() else {
        return Err(CoreError::KeyNotFound);
    };
    let (conn, verified) = crate::cipher::open(&rt.snapshot.db, &credential)?;
    rt.credential = Some(verified);
    rt.last_verified_at = Some(now);

    let account = rt.info.account.clone();
    for table in schema::discover(&conn)? {
        let state = rt.tables.entry(table.name.clone()).or_default();
        process_table(&conn, &account, &table, state, archive, force_full, now, &mut report)?;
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
