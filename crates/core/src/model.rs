//! Data contracts shared by the core, the Tauri shell and the frontend.
//! Field names here are the wire format, so keep them stable and camelCase
//! via serde.

use serde::{Deserialize, Serialize};

/// The key a conversation is stored under in [`Settings::record_sessions`].
pub fn session_key(kind: SessionKind, session_id: &str) -> String {
    match kind {
        SessionKind::Group => format!("g:{session_id}"),
        SessionKind::Private => format!("p:{session_id}"),
    }
}

pub fn mask_id(id: &str) -> String {
    let n = id.chars().count();
    if n <= 3 {
        return "*".repeat(n.max(1));
    }
    let head: String = id.chars().take(3).collect();
    format!("{head}{}", "*".repeat((n - 3).min(6)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorState {
    Idle,
    NeedKey,
    Ready,
    Monitoring,
    Paused,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Group,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Exact,
    Inferred,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum RecalledContent {
    Text {
        text: String,
    },
    Image {
        file_name: Option<String>,
        local_path: Option<String>,
    },
    Video {
        file_name: Option<String>,
        /// Durable copy inside our own `media/` folder. Archives written before
        /// this field existed simply deserialize as `None`.
        #[serde(default)]
        local_path: Option<String>,
    },
    File {
        file_name: Option<String>,
        size: Option<i64>,
        #[serde(default)]
        local_path: Option<String>,
    },
    Sticker {
        label: Option<String>,
    },
    Other {
        label: String,
    },
    NotArchived {
        tip_text: Option<String>,
    },
}

/// Which message kinds are archived and may become a revoke record.
/// All on by default so an existing installation keeps its behaviour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordTypes {
    pub text: bool,
    pub image: bool,
    pub video: bool,
    pub pptx: bool,
    pub markdown: bool,
    pub other_file: bool,
    pub sticker: bool,
    pub voice: bool,
    pub other: bool,
}

impl Default for RecordTypes {
    fn default() -> Self {
        Self {
            text: true,
            image: true,
            video: true,
            pptx: true,
            markdown: true,
            other_file: true,
            sticker: true,
            voice: true,
            other: true,
        }
    }
}

impl RecordTypes {
    pub fn allows(&self, content: &RecalledContent) -> bool {
        match content {
            RecalledContent::Text { .. } => self.text,
            RecalledContent::Image { .. } => self.image,
            RecalledContent::Video { .. } => self.video,
            RecalledContent::File { file_name, .. } => match file_extension(file_name.as_deref()).as_str() {
                "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" => self.pptx,
                "md" | "markdown" | "mdown" | "mkd" => self.markdown,
                _ => self.other_file,
            },
            RecalledContent::Sticker { .. } => self.sticker,
            RecalledContent::Other { label } => {
                if label.contains("语音") { self.voice } else { self.other }
            }
            RecalledContent::NotArchived { .. } => self.other,
        }
    }
}

/// Lower-case extension without the dot; empty when the name has none.
pub fn file_extension(name: Option<&str>) -> String {
    name.and_then(|n| n.rsplit_once('.'))
        .map(|(_, ext)| ext.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallEvent {
    pub id: i64,
    pub account: String,
    pub session_kind: SessionKind,
    pub session_id: String,
    pub session_name: Option<String>,
    pub sender_id: String,
    pub sender_name: Option<String>,
    pub sender_is_self: bool,
    pub content: RecalledContent,
    pub sent_at: i64,
    pub recalled_at: i64,
    pub recaller_id: Option<String>,
    pub recaller_name: Option<String>,
    pub confidence: Confidence,
    pub tip_text: Option<String>,
    pub read: bool,
}

/// A failure worth showing to the user, with when it happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorEntry {
    pub at: i64,
    pub message: String,
    pub advice: String,
}

/// Progress of the one-shot key scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgressView {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub process_index: usize,
    pub process_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStatus {
    pub state: MonitorState,
    pub message: Option<String>,
    pub accounts: Vec<AccountStatus>,
    pub last_check_at: Option<i64>,
    pub last_check_ms: Option<u64>,
    pub archived_messages: i64,
    pub unread_recalls: i64,
    pub paused: bool,
    #[serde(default)]
    pub recent_errors: Vec<ErrorEntry>,
    #[serde(default)]
    pub scanning: Option<ScanProgressView>,
}

impl AppStatus {
    pub fn minimal(state: MonitorState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: Some(message.into()),
            accounts: Vec::new(),
            last_check_at: None,
            last_check_ms: None,
            archived_messages: 0,
            unread_recalls: 0,
            paused: false,
            recent_errors: Vec::new(),
            scanning: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub account: String,
    pub masked: String,
    pub db_path: String,
    pub db_bytes: u64,
    pub has_key: bool,
    pub enabled: bool,
    pub last_verified_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub poll_interval_ms: u64,
    pub retain_days: u32,
    pub notify: bool,
    pub notify_show_text: bool,
    pub quiet_start: Option<String>,
    pub quiet_end: Option<String>,
    pub autostart: bool,
    pub minimize_to_tray: bool,
    pub auto_start_monitor: bool,
    /// Close QQ-safe-anti-recall when QQ exits. Always on in launcher mode (`--launch-qq`),
    /// optional for a normal launch.
    pub exit_with_qq: bool,
    /// Per-type switches: a disabled kind is neither archived nor recorded.
    pub record_types: RecordTypes,
    pub enabled_accounts: Vec<String>,
    /// Conversations to record, as `g:<group>` / `p:<qq>`. `None` records every
    /// conversation — what an install that never opened the picker keeps doing;
    /// `Some(list)` records only the listed ones, and `Some([])` records nothing.
    pub record_sessions: Option<Vec<String>>,
    /// Optional override of the `Tencent Files` folder (it is normally under Documents).
    pub tencent_files_dir: Option<String>,
}

/// Out-of-the-box behaviour: notify, hide to tray on close, start monitoring
/// automatically. Nothing that changes the system (autostart) is on by default.
impl Default for Settings {
    fn default() -> Self {
        Self {
            poll_interval_ms: Self::DEFAULT_POLL_MS,
            retain_days: Self::DEFAULT_RETAIN_DAYS,
            notify: true,
            notify_show_text: true,
            quiet_start: None,
            quiet_end: None,
            autostart: false,
            minimize_to_tray: true,
            auto_start_monitor: true,
            exit_with_qq: false,
            record_types: RecordTypes::default(),
            enabled_accounts: Vec::new(),
            record_sessions: None,
            tencent_files_dir: None,
        }
    }
}

impl Settings {
    pub const DEFAULT_POLL_MS: u64 = 2000;
    pub const DEFAULT_RETAIN_DAYS: u32 = 30;

    /// Whether this conversation may be archived and recorded at all. `None`
    /// means "every conversation"; an explicit list records only what it names,
    /// and rows without a session (QQ's own system rows) never match one.
    pub fn records_session(&self, kind: SessionKind, session_id: &str) -> bool {
        match &self.record_sessions {
            None => true,
            Some(list) => !session_id.is_empty() && list.iter().any(|s| s == &session_key(kind, session_id)),
        }
    }

    pub fn normalized(mut self) -> Self {
        if self.poll_interval_ms == 0 {
            self.poll_interval_ms = Self::DEFAULT_POLL_MS;
        }
        self.poll_interval_ms = self.poll_interval_ms.clamp(1000, 10_000);
        if self.retain_days == 0 {
            self.retain_days = Self::DEFAULT_RETAIN_DAYS;
        }
        self.retain_days = self.retain_days.clamp(1, 365);
        if self.quiet_minutes().is_none() {
            self.quiet_start = None;
            self.quiet_end = None;
        }
        self
    }

    /// `(start, end)` in minutes of day; `None` when the window is absent or malformed.
    pub fn quiet_minutes(&self) -> Option<(u32, u32)> {
        let parse = |v: &Option<String>| -> Option<u32> {
            let (h, m) = v.as_deref()?.split_once(':')?;
            let h: u32 = h.parse().ok()?;
            let m: u32 = m.parse().ok()?;
            (h < 24 && m < 60).then_some(h * 60 + m)
        };
        Some((parse(&self.quiet_start)?, parse(&self.quiet_end)?))
    }

    pub fn is_quiet_now(&self, minute_of_day: u32) -> bool {
        match self.quiet_minutes() {
            Some((a, b)) if a < b => minute_of_day >= a && minute_of_day < b,
            Some((a, b)) if a > b => minute_of_day >= a || minute_of_day < b,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_keeps_first_three() {
        assert_eq!(mask_id("123456789"), "123******");
        assert_eq!(mask_id("u_abc"), "u_a**");
        assert_eq!(mask_id("ab"), "**");
    }

    #[test]
    fn record_sessions_default_to_everything_and_narrow_to_a_list() {
        let all = Settings::default();
        assert!(all.record_sessions.is_none());
        assert!(all.records_session(SessionKind::Group, "1"));
        assert!(all.records_session(SessionKind::Private, "2"));

        let one = Settings { record_sessions: Some(vec![session_key(SessionKind::Group, "1")]), ..Settings::default() };
        assert!(one.records_session(SessionKind::Group, "1"));
        assert!(!one.records_session(SessionKind::Group, "2"));
        assert!(!one.records_session(SessionKind::Private, "1"), "the kind is part of the key");
        assert!(!one.records_session(SessionKind::Group, ""), "system rows without a session never match");

        let none = Settings { record_sessions: Some(Vec::new()), ..Settings::default() };
        assert!(!none.records_session(SessionKind::Group, "1"));
        assert_eq!(session_key(SessionKind::Group, "42"), "g:42");
        assert_eq!(session_key(SessionKind::Private, "42"), "p:42");
    }

    #[test]
    fn settings_are_normalized() {
        let s = Settings {
            poll_interval_ms: 99,
            retain_days: 900,
            quiet_start: Some("25:00".into()),
            quiet_end: Some("08:00".into()),
            ..Default::default()
        }
        .normalized();
        assert_eq!(s.poll_interval_ms, 1000);
        assert_eq!(s.retain_days, 365);
        assert!(s.quiet_start.is_none() && s.quiet_end.is_none());
    }

    #[test]
    fn quiet_window_wraps_midnight() {
        let s = Settings {
            quiet_start: Some("23:00".into()),
            quiet_end: Some("07:30".into()),
            ..Default::default()
        };
        assert!(s.is_quiet_now(23 * 60 + 5));
        assert!(s.is_quiet_now(3 * 60));
        assert!(!s.is_quiet_now(12 * 60));
        assert!(!s.is_quiet_now(7 * 60 + 30));
    }
}
