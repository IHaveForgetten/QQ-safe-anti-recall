//! User settings persisted as JSON next to the archive.

use std::path::Path;

use crate::error::{CoreError, CoreResult};
use crate::model::Settings;

/// Current settings, or defaults when the file is missing or unreadable.
///
/// A corrupt file must never keep the app from starting, so it is renamed to
/// `.broken` and replaced by defaults.
pub fn load(path: &Path) -> Settings {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Settings>(&text)
            .map(Settings::normalized)
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "settings file is not valid; using defaults");
                let _ = std::fs::rename(path, format!("{}.broken", path.display()));
                Settings::default().normalized()
            }),
        Err(_) => Settings::default().normalized(),
    }
}

/// Write settings atomically (temp file + rename).
pub fn save(path: &Path, settings: &Settings) -> CoreResult<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| CoreError::Config(format!("无法创建配置目录：{e}")))?;
    }
    let text = serde_json::to_string_pretty(settings)
        .map_err(|e| CoreError::Config(format!("无法序列化设置：{e}")))?;
    let tmp_name = format!("{}.tmp", path.display());
    let tmp = Path::new(&tmp_name);
    std::fs::write(tmp, text)
        .and_then(|()| std::fs::rename(tmp, path))
        .map_err(|e| CoreError::Config(format!("无法保存设置：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_that_make_sense() {
        let dir = tempfile::tempdir().unwrap();
        let s = load(&dir.path().join("none.json"));
        assert_eq!(s, Settings::default().normalized());
        assert!(s.notify);
        assert!(s.notify_show_text);
        assert!(s.minimize_to_tray);
        assert!(s.auto_start_monitor);
        assert!(!s.autostart);
    }

    #[test]
    fn roundtrip_preserves_fields_and_tolerates_unknown_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let s = Settings {
            poll_interval_ms: 3000,
            retain_days: 7,
            enabled_accounts: vec!["123".into()],
            quiet_start: Some("22:00".into()),
            quiet_end: Some("08:00".into()),
            ..Settings::default()
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path), s);

        let mut text = std::fs::read_to_string(&path).unwrap();
        text.insert_str(1, "\"from_the_future\":true,");
        std::fs::write(&path, &text).unwrap();
        assert_eq!(load(&path), s);
    }

    #[test]
    fn invalid_values_are_clamped_and_corrupt_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"pollIntervalMs":1,"quietStart":"x"}"#).unwrap();
        let s = load(&path);
        assert_eq!(s.poll_interval_ms, 1000);
        assert!(s.quiet_start.is_none() && s.quiet_end.is_none());

        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(load(&path), Settings::default().normalized());
        assert!(dir.path().join("settings.json.broken").exists());
        assert!(!path.exists());
    }
}
