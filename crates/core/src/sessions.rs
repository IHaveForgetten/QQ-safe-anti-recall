//! Listing the conversations a user can restrict recording to.
//!
//! QQ's message tables identify a conversation only by its `40021` session id
//! (a peer uid in a private chat, the group number in a group) and carry no
//! names at all. The recent-contact list does keep them — the name QQ shows in
//! the chat list plus the nickname and an alias — so it is used to make the
//! picker recognisable and searchable by QQ name.

use std::collections::HashMap;
use std::path::Path;

use crate::cipher::DbCredential;
use crate::error::CoreResult;
use crate::model::{session_key, SessionKind};
use crate::schema;

/// One conversation as the settings picker shows it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub kind: SessionKind,
    pub session_id: String,
    /// `g:<group>` / `p:<qq>` — what `Settings::record_sessions` stores.
    pub key: String,
    /// QQ number of the other party in a private chat; empty for a group.
    pub number: String,
    /// The name QQ shows for this conversation: the peer's name, or the group's
    /// name. `None` when QQ keeps none for it.
    pub name: Option<String>,
    /// Every other name this conversation is known by (nickname, alias, and for
    /// a group the most recent speaker), so a search matches any of them.
    pub aliases: Vec<String>,
    pub last_at: Option<i64>,
    pub rows: i64,
}

/// How far a listing has got, so a long read can show a bar instead of freezing.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionProgress {
    /// What is being read right now, e.g. "读取群聊的会话".
    pub stage: String,
    pub done: usize,
    pub total: usize,
}

/// Every conversation of an already refreshed snapshot, most recent first.
pub fn list_sessions(db: &Path, credential: &DbCredential) -> CoreResult<Vec<SessionInfo>> {
    list_sessions_with(db, credential, |_| {})
}

/// One conversation while its rows are being collected. `conversation_activity`
/// groups by cursor, session id and session number, and QQ leaves the number
/// empty on some rows of the same chat, so one conversation can come back as
/// several groups — and the picker must still show it once.
struct Merged {
    kind: SessionKind,
    session_id: String,
    number: String,
    rows: i64,
    last_at: Option<i64>,
    /// Names the recent-contact list knows for this conversation.
    known: Vec<String>,
    /// Cards carried by the newest incoming messages of each group.
    cards: Vec<String>,
}

/// Same as [`list_sessions`], reporting each step so the caller can show
/// progress: the snapshot is large and the per-conversation name lookup walks
/// the message tables.
pub fn list_sessions_with(
    db: &Path,
    credential: &DbCredential,
    mut on_progress: impl FnMut(SessionProgress),
) -> CoreResult<Vec<SessionInfo>> {
    let stage = |stage: &str, done: usize, total: usize| SessionProgress { stage: stage.to_string(), done, total };
    on_progress(stage("打开消息库", 0, 1));
    let (conn, _) = crate::cipher::open(db, credential)?;
    let tables = schema::discover(&conn)?;
    let contacts = schema::recent_contact_names(&conn).unwrap_or_default();
    let total = tables.len() * 2 + 1;
    let mut done = 1usize;
    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, Merged> = HashMap::new();
    for table in tables {
        let kind = match table.kind {
            SessionKind::Group => "群聊",
            SessionKind::Private => "好友",
        };
        on_progress(stage(&format!("读取{kind}的会话"), done, total));
        let activities = schema::conversation_activity(&conn, &table)?;
        done += 1;
        on_progress(stage(&format!("读取{kind}的昵称"), done, total));
        let cards = schema::conversation_names(&conn, &table).unwrap_or_default();
        done += 1;
        for activity in activities {
            if activity.session_id.is_empty() {
                continue;
            }
            let key = session_key(table.kind, &activity.session_id);
            let known = contacts.get(&activity.session_id).cloned().unwrap_or_default();
            let card = cards.get(&activity.key).cloned();
            let entry = merged.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                Merged {
                    kind: table.kind,
                    session_id: activity.session_id.clone(),
                    number: String::new(),
                    rows: 0,
                    last_at: None,
                    known: Vec::new(),
                    cards: Vec::new(),
                }
            });
            entry.rows += activity.rows;
            if activity.last_at.unwrap_or(0) > entry.last_at.unwrap_or(0) {
                entry.last_at = activity.last_at;
            }
            if entry.number.is_empty() && !activity.number.is_empty() {
                entry.number = activity.number.clone();
            }
            for name in known {
                if !entry.known.contains(&name) {
                    entry.known.push(name);
                }
            }
            if let Some(card) = card {
                if !entry.cards.contains(&card) {
                    entry.cards.push(card);
                }
            }
        }
    }
    on_progress(stage("整理列表", total, total));
    let mut out: Vec<SessionInfo> = Vec::with_capacity(order.len());
    for key in order {
        let Some(merged) = merged.remove(&key) else { continue };
        let mut names = merged.known.clone();
        for card in &merged.cards {
            if !names.iter().any(|n| n == card) {
                names.push(card.clone());
            }
        }
        // A group has no name in the message tables; only the recent-contact
        // list knows it, so a member's card must never stand in for it.
        let name = match merged.kind {
            SessionKind::Private => names.first().cloned(),
            SessionKind::Group => merged.known.first().cloned(),
        };
        let aliases = names.into_iter().filter(|n| Some(n) != name.as_ref()).collect();
        out.push(SessionInfo {
            kind: merged.kind,
            key,
            session_id: merged.session_id,
            number: merged.number,
            name,
            aliases,
            last_at: merged.last_at,
            rows: merged.rows,
        });
    }
    out.sort_by(|a, b| {
        b.last_at
            .unwrap_or(0)
            .cmp(&a.last_at.unwrap_or(0))
            .then_with(|| b.rows.cmp(&a.rows))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, Fixture, GROUP_TABLE};

    const CONTACTS: &str = r#"
        CREATE TABLE recent_contact_v3_table ("40021" TEXT, "40094" TEXT, "40093" TEXT, "40095" TEXT);"#;

    #[test]
    fn listing_reports_progress() {
        let dir = tempfile::tempdir().unwrap();
        let fx = Fixture::new(dir.path(), "10001");
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 101, "20002", "zhang", 1000, Some(&testutil::text_body("在吗")));
        }
        fx.publish();

        let mut stages: Vec<String> = Vec::new();
        let sessions = list_sessions_with(&fx.raw, &fx.credential, |p| stages.push(p.stage)).unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(stages.iter().any(|s| s.contains("打开消息库")), "{stages:?}");
        assert!(stages.iter().any(|s| s.contains("会话")), "{stages:?}");
        assert!(stages.iter().any(|s| s.contains("整理列表")), "{stages:?}");
    }

    #[test]
    fn lists_conversations_with_keys_names_and_activity() {
        let dir = tempfile::tempdir().unwrap();
        let fx = Fixture::new(dir.path(), "10001");
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            c.execute_batch(CONTACTS).unwrap();
            c.execute("INSERT INTO recent_contact_v3_table VALUES ('20002','产品评审群','张三','')", [])
                .unwrap();
            testutil::insert_message(&c, 101, "20002", "zhang", 1000, Some(&testutil::text_body("在吗")));
            testutil::insert_message(&c, 102, "20002", "zhang", 1100, Some(&testutil::text_body("在的")));
            testutil::insert_message(&c, 103, "30003", "li", 900, Some(&testutil::text_body("你好")));
        }
        fx.publish();

        // `fx.db` carries QQ's file header, which only a snapshot may strip, so
        // the query runs against the plain encrypted original instead.
        let sessions = list_sessions(&fx.raw, &fx.credential).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, "20002", "the most recent conversation comes first");
        assert_eq!(sessions[0].key, "g:20002");
        assert_eq!(sessions[0].rows, 2);
        assert_eq!(sessions[0].last_at, Some(1100));
        assert_eq!(sessions[0].name.as_deref(), Some("产品评审群"), "the group name comes from the recent-contact list");
        assert!(sessions[0].aliases.iter().any(|a| a == "张三"), "the nickname stays searchable");
        assert!(sessions[0].aliases.iter().any(|a| a == "zhang"), "so does the newest speaker's card");

        assert_eq!(sessions[1].session_id, "30003");
        assert_eq!(sessions[1].key, "g:30003");
        assert_eq!(sessions[1].rows, 1);
        assert_eq!(sessions[1].name, None, "a group without a known name must not borrow a member's name");
        assert_eq!(sessions[1].aliases, vec!["li".to_string()]);
    }

    #[test]
    fn a_conversation_split_over_several_row_groups_is_listed_once() {
        let dir = tempfile::tempdir().unwrap();
        let fx = Fixture::new(dir.path(), "10001");
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            // QQ leaves the session number empty on some rows of the same chat,
            // and the activity query groups by it, so one chat comes back twice.
            for (rowid, number, sent_at, cursor) in [(101i64, "20002", 1000i64, 1i64), (102, "", 1100, 2)] {
                c.execute(
                    "INSERT INTO group_msg_table
                     (rowid, \"40001\", \"40003\", \"40011\", \"40013\", \"40020\", \"40021\", \"40030\", \"40033\", \"40050\", \"40093\", \"40800\", \"40027\", \"40058\")
                     VALUES (?1, ?1, ?2, 2, 0, 'u_zhang', '20002', ?3, 'zhang', ?4, 'zhang', NULL, 20002, ?2)",
                    rusqlite::params![rowid, cursor, number, sent_at],
                )
                .unwrap();
            }
        }
        fx.publish();

        let sessions = list_sessions(&fx.raw, &fx.credential).unwrap();
        assert_eq!(sessions.len(), 1, "the same conversation must be listed once: {sessions:?}");
        assert_eq!(sessions[0].key, "g:20002");
        assert_eq!(sessions[0].rows, 2, "the rows of every group are counted");
        assert_eq!(sessions[0].last_at, Some(1100));
        assert_eq!(sessions[0].number, "20002", "the known number wins over the empty one");
    }
}
