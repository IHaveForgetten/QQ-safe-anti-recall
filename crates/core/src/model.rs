//! Data contracts shared by the core, the Tauri shell and the frontend.
//! Field names here are the wire format, so keep them stable and camelCase
//! via serde.

use serde::{Deserialize, Serialize};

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
    },
    File {
        file_name: Option<String>,
        size: Option<i64>,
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
    pub enabled_accounts: Vec<String>,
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
            enabled_accounts: Vec::new(),
            tencent_files_dir: None,
        }
    }
}

impl Settings {
    pub const DEFAULT_POLL_MS: u64 = 2000;
    pub const DEFAULT_RETAIN_DAYS: u32 = 30;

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
