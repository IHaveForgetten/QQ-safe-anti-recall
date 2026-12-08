//! Unified chat-record reader for exports.
//!
//! The monitor's archive only keeps a small window for revoke detection. A
//! full chat export therefore reads the QQ snapshot itself, so it includes
//! ordinary (never revoked) messages and history from before the tool ran.
//! Revoke records are merged back as flags, and records whose original row QQ
//! already deleted are appended so nothing is silently lost.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use qq_safe_anti_recall_core::archive::{Archive, ArchivedMessage};
use qq_safe_anti_recall_core::cipher::{self, DbCredential};
use qq_safe_anti_recall_core::error::CoreResult;
use qq_safe_anti_recall_core::media::MediaStore;
use qq_safe_anti_recall_core::model::{Confidence, RecalledContent, RecallEvent, SessionKind};
use qq_safe_anti_recall_core::parser;
use qq_safe_anti_recall_core::schema;

/// Rows per page when walking the snapshot tables.
const PAGE: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportScope {
    /// Only the revoke records (the original export behaviour).
    #[default]
    Recalls,
    /// Every message in the QQ database, revoked ones flagged.
    All,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatFilter {
    pub scope: ExportScope,
    pub kind: Option<SessionKind>,
    pub session_id: Option<String>,
    pub query: Option<String>,
    /// Only messages at or after this Unix timestamp.
    pub since: Option<i64>,
    /// Hard cap, `0` means no cap.
    pub limit: usize,
}

/// One line of chat, whether revoked or not.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub account: String,
    pub src_table: String,
    pub row_key: i64,
    pub session_kind: SessionKind,
    pub session_id: String,
    pub session_name: Option<String>,
    pub sender_id: String,
    pub sender_name: Option<String>,
    pub sender_is_self: bool,
    pub sent_at: i64,
    pub content: RecalledContent,
    /// True for a message that someone revoked.
    pub recalled: bool,
    pub recalled_at: Option<i64>,
    pub recaller_name: Option<String>,
    pub confidence: Confidence,
    pub tip_text: Option<String>,
    /// Cached bytes we can copy next to the export (picture, video, file
    /// thumbnail or voice clip). `None` when QQ never stored them locally.
    pub media_path: Option<String>,
    /// File name the exporter uses under `exports/media/`.
    pub media_name: Option<String>,
}

fn from_recall(event: &RecallEvent) -> ChatMessage {
    ChatMessage {
        account: event.account.clone(),
        src_table: String::new(),
        row_key: -event.id,
        session_kind: event.session_kind,
        session_id: event.session_id.clone(),
        session_name: event.session_name.clone(),
        sender_id: event.sender_id.clone(),
        sender_name: event.sender_name.clone(),
        sender_is_self: event.sender_is_self,
        sent_at: event.sent_at,
        content: event.content.clone(),
        recalled: true,
        recalled_at: Some(event.recalled_at),
        recaller_name: event.recaller_name.clone(),
        confidence: event.confidence,
        tip_text: event.tip_text.clone(),
        media_path: None,
        media_name: None,
    }
}

fn from_archived(message: &ArchivedMessage, recall: Option<&RecallEvent>) -> ChatMessage {
    ChatMessage {
        account: message.account.clone(),
        src_table: message.src_table.clone(),
        row_key: message.row_key,
        session_kind: message.kind,
        session_id: message.session_id.clone(),
        session_name: None,
        sender_id: message.display_sender_id(),
        sender_name: message.sender_name.clone(),
        sender_is_self: message.is_outgoing,
        sent_at: message.sent_at,
        // A preserved picture in the recall record wins over the raw row.
        content: recall.map(|r| r.content.clone()).unwrap_or_else(|| message.content.clone()),
        recalled: recall.is_some(),
        recalled_at: recall.map(|r| r.recalled_at),
        recaller_name: recall.and_then(|r| r.recaller_name.clone()),
        confidence: recall.map(|r| r.confidence).unwrap_or(Confidence::Exact),
        tip_text: recall.and_then(|r| r.tip_text.clone()),
        media_path: None,
        media_name: None,
    }
}

fn find_media(content: &RecalledContent, store: &MediaStore, app_root: &Path) -> Option<String> {
    let (name, size, existing): (&str, Option<i64>, Option<&str>) = match content {
        RecalledContent::Image { file_name, local_path } => (
            file_name.as_deref().unwrap_or(""),
            None,
            local_path.as_deref(),
        ),
        RecalledContent::Video { file_name, local_path } => (
            file_name.as_deref().unwrap_or(""),
            None,
            local_path.as_deref(),
        ),
        RecalledContent::File { file_name, size, local_path } => (
            file_name.as_deref().unwrap_or(""),
            *size,
            local_path.as_deref(),
        ),
        _ => return None,
    };
    if let Some(path) = existing {
        if let Some(resolved) = qq_safe_anti_recall_core::media::resolve_preserved(app_root, path) {
            return Some(resolved.to_string_lossy().into_owned());
        }
        if Path::new(path).is_file() {
            return Some(path.to_string());
        }
    }
    if name.is_empty() {
        return None;
    }
    store.find_asset(name, size).map(|p| p.to_string_lossy().into_owned())
}

fn matches(filter: &ChatFilter, kind: SessionKind, session: &str, text: &str, sent_at: i64) -> bool {
    if let Some(want) = filter.kind {
        if kind != want {
            return false;
        }
    }
    if let Some(want) = filter.session_id.as_deref().filter(|s| !s.is_empty()) {
        if session != want {
            return false;
        }
    }
    if let Some(since) = filter.since {
        if sent_at < since {
            return false;
        }
    }
    if let Some(query) = filter.query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let lower = query.to_lowercase();
        if !text.to_lowercase().contains(&lower) {
            return false;
        }
    }
    true
}

/// Read the export set. `snapshot_db` is the app's private copy of QQ's DB;
/// `qq_db` is the original path, used only to locate QQ's media caches.
pub fn read_chat(
    account: &str,
    snapshot_db: &Path,
    qq_db: &Path,
    credential: &DbCredential,
    archive: &Archive,
    filter: &ChatFilter,
    app_root: &Path,
) -> CoreResult<Vec<ChatMessage>> {
    let recall_rows: Vec<_> = archive
        .recall_rows()?
        .into_iter()
        .filter(|(event, _, _)| event.account == account)
        .collect();
    let store = MediaStore::new(app_root, qq_db);
    let now = qq_safe_anti_recall_core::poll::now_secs();
    let mut out: Vec<ChatMessage> = Vec::new();

    if filter.scope == ExportScope::All {
        let (conn, _) = cipher::open(snapshot_db, credential)?;
        let marker_key = |table: &str, key: i64| format!("{account}/{table}/{key}");
        let mut markers: HashMap<String, RecallEvent> = HashMap::new();
        for (event, table, key) in &recall_rows {
            markers.insert(marker_key(table, *key), event.clone());
        }
        let mut seen: HashSet<String> = HashSet::new();

        for table in schema::discover(&conn)? {
            let mut offset = 0usize;
            loop {
                let rows = schema::all_rows(&conn, &table, PAGE, offset)?;
                if rows.is_empty() {
                    break;
                }
                let count = rows.len();
                for row in &rows {
                    let parsed = parser::parse_row(account, &table, row);
                    let archived = ArchivedMessage::from_parsed(account, &parsed, now);
                    if archived.is_notice {
                        continue;
                    }
                    if !matches(filter, archived.kind, &archived.session_id, &archived.text, archived.sent_at) {
                        continue;
                    }
                    let key = marker_key(&table.name, row.key);
                    seen.insert(key.clone());
                    let mut message = from_archived(&archived, markers.get(&key));
                    message.media_path = find_media(&message.content, &store, app_root);
                    out.push(message);
                }
                offset += count;
                if count < PAGE {
                    break;
                }
            }
        }

        // Revoke records whose original row QQ already removed (or rewrote).
        for (event, table, key) in &recall_rows {
            if seen.contains(&marker_key(table, *key)) {
                continue;
            }
            let text = archive_text(event);
            if !matches(filter, event.session_kind, &event.session_id, &text, event.sent_at) {
                continue;
            }
            let mut message = from_recall(event);
            message.src_table = table.clone();
            message.row_key = *key;
            message.media_path = find_media(&message.content, &store, app_root);
            out.push(message);
        }
    } else {
        for (event, table, key) in &recall_rows {
            let text = archive_text(event);
            if !matches(filter, event.session_kind, &event.session_id, &text, event.sent_at) {
                continue;
            }
            let mut message = from_recall(event);
            message.src_table = table.clone();
            message.row_key = *key;
            message.media_path = find_media(&message.content, &store, app_root);
            out.push(message);
        }
    }

    out.sort_by(|a, b| a.sent_at.cmp(&b.sent_at).then(a.row_key.cmp(&b.row_key)));
    if filter.limit > 0 && out.len() > filter.limit {
        // Keep the most recent `limit` lines, still in chronological order.
        out = out.split_off(out.len() - filter.limit);
    }
    Ok(out)
}

fn archive_text(event: &RecallEvent) -> String {
    match &event.content {
        RecalledContent::Text { text } => text.clone(),
        RecalledContent::Image { file_name, .. } => file_name.clone().unwrap_or_default(),
        RecalledContent::Video { file_name, .. } => file_name.clone().unwrap_or_default(),
        RecalledContent::File { file_name, .. } => file_name.clone().unwrap_or_default(),
        RecalledContent::Sticker { label } => label.clone().unwrap_or_default(),
        RecalledContent::Other { label } => label.clone(),
        RecalledContent::NotArchived { tip_text } => tip_text.clone().unwrap_or_default(),
    }
}
