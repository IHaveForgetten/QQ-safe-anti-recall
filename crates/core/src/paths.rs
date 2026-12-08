//! Where everything lives: our own data directory, QQ's account folders and
//! (for diagnostics only) QQ's installation.
//!
//! Reading QQ's installation info goes through the registry's uninstall entry
//! and the file system; QQ's processes are never touched for it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::{CoreError, CoreResult};
use crate::model::SessionKind;
use crate::secret::SecretStore;
use crate::snapshot::SnapshotPaths;

pub const APP_DIR_NAME: &str = "QQ-safe-anti-recall";
pub const DATA_DIR_POINTER: &str = "data-dir.json";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataDirPointer {
    data_dir: String,
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
}

impl AppPaths {
    /// Default `%LOCALAPPDATA%\QQ-safe-anti-recall`.
    pub fn default_root() -> CoreResult<PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| CoreError::Config("无法确定 LocalAppData 目录".into()))?;
        Ok(base.join(APP_DIR_NAME))
    }

    /// Resolve effective paths from `default_root`, following `data-dir.json`
    /// when a valid custom absolute directory is configured.
    pub fn resolve_from(default_root: PathBuf) -> Self {
        let pointer_path = default_root.join(DATA_DIR_POINTER);
        if let Ok(text) = std::fs::read_to_string(&pointer_path) {
            if let Ok(pointer) = serde_json::from_str::<DataDirPointer>(&text) {
                let trimmed = pointer.data_dir.trim();
                if !trimmed.is_empty() {
                    let custom = PathBuf::from(trimmed);
                    if custom.is_absolute() && !custom.is_file() {
                        return Self { root: custom };
                    }
                }
            }
        }
        Self { root: default_root }
    }

    /// Active data directory (default `%LOCALAPPDATA%\QQ-safe-anti-recall` or
    /// the custom location pointed to by `data-dir.json`).
    pub fn system() -> CoreResult<Self> {
        Ok(Self::resolve_from(Self::default_root()?))
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn snapshot_dir(&self) -> PathBuf {
        self.root.join("snapshot")
    }

    /// Each account gets its own folder so `-wal` / `-shm` sidecars never mix.
    pub fn snapshot_db(&self, account: &str) -> SnapshotPaths {
        SnapshotPaths {
            db: self.snapshot_dir().join(safe_name(account)).join("nt_msg.db"),
        }
    }

    pub fn archive_db(&self) -> PathBuf {
        self.root.join("archive.db")
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn secrets(&self) -> SecretStore {
        SecretStore::new(self.root.join("secrets"))
    }

    pub fn ensure_dirs(&self) -> CoreResult<()> {
        for dir in [self.root.clone(), self.snapshot_dir(), self.logs_dir()] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| CoreError::Config(format!("无法创建目录 {}：{e}", dir.display())))?;
        }
        Ok(())
    }
}

/// Persist or clear the custom data-directory pointer in `default_root`.
pub fn save_data_dir_pointer(default_root: &Path, target: Option<&Path>) -> CoreResult<()> {
    let pointer_path = default_root.join(DATA_DIR_POINTER);
    match target {
        None => match std::fs::remove_file(&pointer_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CoreError::Config(format!("无法移除存储位置配置：{e}"))),
        },
        Some(custom) => {
            std::fs::create_dir_all(default_root)
                .map_err(|e| CoreError::Config(format!("无法创建配置目录：{e}")))?;
            let payload = DataDirPointer {
                data_dir: custom.to_string_lossy().into_owned(),
            };
            let text = serde_json::to_string_pretty(&payload)
                .map_err(|e| CoreError::Config(format!("无法序列化存储位置配置：{e}")))?;
            let tmp = PathBuf::from(format!("{}.tmp", pointer_path.display()));
            std::fs::write(&tmp, text)
                .and_then(|()| std::fs::rename(&tmp, &pointer_path))
                .map_err(|e| CoreError::Config(format!("无法保存存储位置配置：{e}")))
        }
    }
}

/// Folder-name-safe form of an account label.
pub fn safe_name(account: &str) -> String {
    let cleaned: String = account
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "_".to_string()
    } else {
        cleaned
    }
}

#[derive(Debug, Clone)]
pub struct QqInstall {
    /// Directory holding `QQ.exe`.
    pub dir: PathBuf,
    /// Launcher version from the uninstall entry, e.g. `9.9.33`.
    pub launcher_version: Option<String>,
    /// Versioned kernel folders found under `<dir>\versions`, newest last.
    pub kernel_versions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AccountDb {
    /// Folder name under `Tencent Files` (normally the QQ number).
    pub account: String,
    pub db: PathBuf,
    pub db_bytes: u64,
    /// Latest write seen on the database or its WAL.
    pub modified: Option<SystemTime>,
}

impl AccountDb {
    pub fn is_recent(&self, within: Duration) -> bool {
        self.modified
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age <= within)
    }
}

fn file_stamp(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// Accounts found under a `Tencent Files` root, most recently active first.
pub fn discover_accounts_in(tencent_files: &Path) -> Vec<AccountDb> {
    let Ok(entries) = std::fs::read_dir(tencent_files) else {
        return Vec::new();
    };
    let mut accounts: Vec<AccountDb> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|entry| {
            let dir = entry.path();
            let db = [dir.join("nt_qq").join("nt_db"), dir.join("nt_db")]
                .into_iter()
                .map(|d| d.join("nt_msg.db"))
                .find(|p| p.is_file())?;
            let (db_bytes, modified) = file_stamp(&db)?;
            let wal = crate::snapshot::wal_path(&db);
            let modified = match (file_stamp(&wal).and_then(|s| s.1), modified) {
                (Some(w), Some(d)) => Some(w.max(d)),
                (Some(w), None) => Some(w),
                (None, d) => d,
            };
            Some(AccountDb {
                account: entry.file_name().to_string_lossy().into_owned(),
                db,
                db_bytes,
                modified,
            })
        })
        .collect();
    accounts.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.account.cmp(&b.account)));
    accounts
}

/// `Documents\Tencent Files`, honouring a relocated Documents folder.
pub fn default_tencent_files() -> CoreResult<PathBuf> {
    Ok(documents_dir()?.join("Tencent Files"))
}

/// Effective `Tencent Files` root: the configured override, or the default.
pub fn tencent_files_root(override_dir: Option<&Path>) -> PathBuf {
    override_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_tencent_files().unwrap_or_else(|_| PathBuf::from("Tencent Files")))
}

#[cfg(windows)]
pub fn documents_dir() -> CoreResult<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath, FOLDERID_Documents};

    let raw = unsafe {
        crate::error::win_err(SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None))
            .map_err(|e| CoreError::Win(format!("无法定位“文档”文件夹：{e}")))?
    };
    let path = unsafe { raw.to_string() }
        .map(PathBuf::from)
        .map_err(|e| CoreError::Win(format!("“文档”路径无效：{e}")));
    unsafe {
        CoTaskMemFree(Some(raw.0.cast()));
    }
    path
}

#[cfg(not(windows))]
pub fn documents_dir() -> CoreResult<PathBuf> {
    Err(CoreError::Config("仅支持 Windows".into()))
}

/// Version folder names under `<install>\versions`, sorted oldest → newest.
pub fn kernel_versions(install_dir: &Path) -> Vec<String> {
    let mut versions: Vec<(Vec<u64>, String)> = std::fs::read_dir(install_dir.join("versions"))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let (ver, _build) = name.split_once('-')?;
                    let nums: Option<Vec<u64>> = ver.split('.').map(|p| p.parse().ok()).collect();
                    Some((nums?, name))
                })
                .collect()
        })
        .unwrap_or_default();
    versions.sort();
    versions.into_iter().map(|(_, name)| name).collect()
}

#[cfg(windows)]
fn registry_string(root: windows::Win32::System::Registry::HKEY, subkey: &str, value: &str) -> Option<String> {
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
    let subkey: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let value: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // `len` counts UTF-16 units *including* the terminator on the way in and out.
    // Unlike most functions here this one reports failure through its return value.
    let status = unsafe {
        RegGetValueW(
            root,
            windows::core::PCWSTR(subkey.as_ptr()),
            windows::core::PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if status != windows::Win32::Foundation::ERROR_SUCCESS {
        return None;
    }
    // `pcbdata` counts bytes, terminator included; convert to UTF-16 units.
    buf.truncate((len as usize / 2).saturating_sub(1));
    while buf.last() == Some(&0) {
        buf.pop();
    }
    Some(String::from_utf16_lossy(&buf).trim().trim_matches('"').to_string())
}

/// QQ's install location from the uninstall entry; `None` when not registered.
#[cfg(windows)]
pub fn find_qq_install() -> Option<QqInstall> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    const SUBKEYS: &[&str] = &[
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\QQ",
    ];
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for subkey in SUBKEYS {
            let version = registry_string(root, subkey, "DisplayVersion");
            let location = ["InstallLocation", "DisplayIcon", "UninstallString"]
                .iter()
                .find_map(|v| registry_string(root, subkey, v))
                .map(PathBuf::from);
            let Some(path) = location else { continue };
            let dir = if path.is_dir() {
                path
            } else {
                path.parent()?.to_path_buf()
            };
            if !dir.is_dir() {
                continue;
            }
            return Some(QqInstall {
                kernel_versions: kernel_versions(&dir),
                dir,
                launcher_version: version,
            });
        }
    }
    None
}

#[cfg(not(windows))]
pub fn find_qq_install() -> Option<QqInstall> {
    None
}

/// Human-facing label for a session: group numbers and private peer ids are stored alike.
pub fn session_title(kind: SessionKind, id: &str, name: Option<&str>) -> String {
    name.map(str::to_string).unwrap_or_else(|| match kind {
        SessionKind::Group => format!("群 {id}"),
        SessionKind::Private => format!("好友 {id}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, bytes: usize) {
        std::fs::write(path, vec![0u8; bytes]).unwrap();
    }

    #[test]
    fn discovers_accounts_in_both_layouts_and_orders_by_activity() {
        let root = tempfile::tempdir().unwrap();
        let t = root.path();
        std::fs::create_dir_all(t.join("111").join("nt_qq").join("nt_db")).unwrap();
        std::fs::create_dir_all(t.join("222").join("nt_db")).unwrap();
        std::fs::create_dir_all(t.join("333").join("nt_qq").join("nt_data")).unwrap();
        // a stray file at the root must be ignored
        touch(&t.join("desktop.ini"), 4);
        // Windows timestamps advance in ~15 ms steps, so wait between writes
        // when the order itself is what is being tested.
        let settle = Duration::from_millis(40);
        touch(&t.join("111").join("nt_qq").join("nt_db").join("nt_msg.db"), 4096);
        std::thread::sleep(settle);
        touch(&t.join("222").join("nt_db").join("nt_msg.db"), 8192);

        let accounts = discover_accounts_in(t);
        let names: Vec<&str> = accounts.iter().map(|a| a.account.as_str()).collect();
        assert_eq!(names, vec!["222", "111"], "most recently written account comes first");
        assert_eq!(accounts[0].db_bytes, 8192);
        assert!(accounts.iter().all(|a| a.is_recent(Duration::from_secs(60))));

        // a newer WAL makes an older database count as the active one
        std::thread::sleep(settle);
        touch(&t.join("111").join("nt_qq").join("nt_db").join("nt_msg.db-wal"), 10);
        let accounts = discover_accounts_in(t);
        assert_eq!(accounts[0].account, "111");
    }

    #[test]
    fn missing_root_yields_no_accounts() {
        assert!(discover_accounts_in(Path::new("definitely-not-here")).is_empty());
    }

    #[test]
    fn app_paths_are_nested_under_root() {
        let p = AppPaths::new(Path::new("/data"));
        assert_eq!(p.snapshot_db("12 34").db, Path::new("/data").join("snapshot").join("12_34").join("nt_msg.db"));
        assert_eq!(p.archive_db(), Path::new("/data").join("archive.db"));
        assert!(p.config_file().ends_with("settings.json"));
        let root = tempfile::tempdir().unwrap();
        AppPaths::new(root.path()).ensure_dirs().unwrap();
        assert!(root.path().join("snapshot").is_dir());
        assert!(root.path().join("logs").is_dir());
    }

    #[test]
    fn system_paths_use_local_app_data_or_pointer() {
        let p = AppPaths::system().unwrap();
        let default = AppPaths::default_root().unwrap();
        let base = std::env::var_os("LOCALAPPDATA").unwrap();
        assert_eq!(default, PathBuf::from(base).join(APP_DIR_NAME));
        assert!(!p.root.as_os_str().is_empty());
    }

    #[test]
    fn resolve_from_follows_pointer_and_falls_back_safely() {
        let dir = tempfile::tempdir().unwrap();
        let default_root = dir.path().join("default");
        let custom_root = dir.path().join("custom");
        std::fs::create_dir_all(&default_root).unwrap();
        std::fs::create_dir_all(&custom_root).unwrap();

        // No pointer: defaults to `default_root`.
        assert_eq!(AppPaths::resolve_from(default_root.clone()).root, default_root);

        // Save custom pointer -> resolves to `custom_root`.
        save_data_dir_pointer(&default_root, Some(&custom_root)).unwrap();
        assert_eq!(AppPaths::resolve_from(default_root.clone()).root, custom_root);

        // Clear pointer -> reverts to `default_root`.
        save_data_dir_pointer(&default_root, None).unwrap();
        assert!(!default_root.join(DATA_DIR_POINTER).exists());
        assert_eq!(AppPaths::resolve_from(default_root.clone()).root, default_root);

        // Corrupt or relative pointer -> falls back cleanly to `default_root`.
        std::fs::write(default_root.join(DATA_DIR_POINTER), b"{not json").unwrap();
        assert_eq!(AppPaths::resolve_from(default_root.clone()).root, default_root);
        std::fs::write(default_root.join(DATA_DIR_POINTER), br#"{"dataDir":"relative/path"}"#).unwrap();
        assert_eq!(AppPaths::resolve_from(default_root.clone()).root, default_root);
    }

    #[test]
    fn kernel_versions_sort_numerically() {
        let root = tempfile::tempdir().unwrap();
        let v = root.path().join("versions");
        for name in ["9.9.9-1", "9.9.36-53644", "9.10.0-7", "notes"] {
            std::fs::create_dir_all(v.join(name)).unwrap();
        }
        assert_eq!(kernel_versions(root.path()), vec!["9.9.9-1", "9.9.36-53644", "9.10.0-7"]);
        assert!(kernel_versions(tempfile::tempdir().unwrap().path()).is_empty());
    }

    #[test]
    fn safe_names_replace_path_separators() {
        assert_eq!(safe_name("123_45-6"), "123_45-6");
        assert_eq!(safe_name("..\\x/.."), "___x___");
        assert_eq!(safe_name(""), "_");
    }

    #[test]
    fn session_titles_fall_back_to_ids() {
        assert_eq!(session_title(SessionKind::Group, "100", None), "群 100");
        assert_eq!(session_title(SessionKind::Group, "100", Some("摸鱼群")), "摸鱼群");
        assert_eq!(session_title(SessionKind::Private, "u_1", None), "好友 u_1");
    }

    #[cfg(windows)]
    #[test]
    fn documents_dir_exists() {
        let d = documents_dir().unwrap();
        assert!(d.is_dir());
    }
}
