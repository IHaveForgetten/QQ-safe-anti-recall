//! Safe data-directory inspection and relocation.
//!
//! Only whitelisted application data folders and files are copied, verified and
//! cleaned up, so executables placed in `%LOCALAPPDATA%\QQ-safe-anti-recall\`
//! by the installer (`qq-safe-anti-recall.exe`, `uninstall.exe`, `data-dir.json`,
//! or any unrelated files) are never touched.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::archive::Archive;
use crate::error::{CoreError, CoreResult};
use crate::paths::{self, AppPaths};
use crate::secret::ARCHIVE_KEY;

const CRITICAL_DIRS: &[&str] = &["secrets", "media", "snapshot", "exports", "diagnostics"];
const CRITICAL_FILES: &[&str] = &["archive.db", "archive.db-wal", "archive.db-shm", "settings.json", "launcher.json"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DataDirInfo {
    pub current: String,
    pub default_dir: String,
    pub is_custom: bool,
}

impl DataDirInfo {
    pub fn from_roots(default_root: &Path, current_root: &Path) -> Self {
        let default_norm = normalize_path(default_root);
        let current_norm = normalize_path(current_root);
        Self {
            current: current_norm.to_string_lossy().into_owned(),
            default_dir: default_norm.to_string_lossy().into_owned(),
            is_custom: !paths_equal_norm(&default_norm, &current_norm),
        }
    }
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path
}

/// Canonicalize as much of `path` as already exists on disk, preserving any
/// not-yet-created tail components and stripping Windows `\\?\` prefixes.
pub fn normalize_path(path: &Path) -> PathBuf {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            break;
        };
        missing.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    let mut base = if cursor.exists() {
        cursor
            .canonicalize()
            .map(strip_verbatim)
            .unwrap_or_else(|_| cursor.to_path_buf())
    } else {
        cursor.to_path_buf()
    };
    for part in missing.into_iter().rev() {
        base.push(part);
    }
    // Collapse `.` and `..` cleanly even when the tail does not exist yet.
    let mut collapsed = PathBuf::new();
    for comp in base.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                collapsed.pop();
            }
            other => collapsed.push(other.as_os_str()),
        }
    }
    collapsed
}

fn comparable_components(norm: &Path) -> Vec<String> {
    norm.components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy();
            #[cfg(windows)]
            {
                s.to_ascii_lowercase()
            }
            #[cfg(not(windows))]
            {
                s.into_owned()
            }
        })
        .collect()
}

fn paths_equal_norm(a: &Path, b: &Path) -> bool {
    comparable_components(a) == comparable_components(b)
}

fn is_nested_norm(a: &Path, b: &Path) -> bool {
    let ca = comparable_components(a);
    let cb = comparable_components(b);
    ca.len() != cb.len() && (ca.starts_with(&cb) || cb.starts_with(&ca))
}

pub fn paths_equal(a: &Path, b: &Path) -> bool {
    paths_equal_norm(&normalize_path(a), &normalize_path(b))
}

fn dir_has_entries(dir: &Path) -> bool {
    dir.is_dir() && fs::read_dir(dir).ok().and_then(|mut rd| rd.next()).is_some()
}

fn is_root_diagnostic_file(name: &str) -> bool {
    name.starts_with("diagnostics-") && name.ends_with(".json")
}

/// Validate a relocation target before touching the monitor or filesystem.
pub fn validate_relocation(current_root: &Path, target_root: &Path) -> CoreResult<PathBuf> {
    if target_root.as_os_str().is_empty() || !target_root.is_absolute() {
        return Err(CoreError::Config("请输入完整的绝对路径".into()));
    }
    let current_norm = normalize_path(current_root);
    let target_norm = normalize_path(target_root);
    if paths_equal_norm(&current_norm, &target_norm) {
        return Err(CoreError::Config("目标位置与当前数据目录相同".into()));
    }
    if is_nested_norm(&current_norm, &target_norm) {
        return Err(CoreError::Config("不能迁移到当前目录的子目录或父目录".into()));
    }
    if target_norm.exists() && !target_norm.is_dir() {
        return Err(CoreError::Config("目标路径不是一个文件夹".into()));
    }
    if target_norm.join("archive.db").exists() || dir_has_entries(&target_norm.join("secrets")) {
        return Err(CoreError::Config(
            "目标目录中已存在归档数据或密钥，请选择一个空文件夹以避免覆盖".into(),
        ));
    }
    Ok(target_norm)
}

struct RollbackLog {
    target_existed: bool,
    target_root: PathBuf,
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
}

impl RollbackLog {
    fn new(target_root: PathBuf, target_existed: bool) -> Self {
        Self {
            target_existed,
            target_root,
            created_files: Vec::new(),
            created_dirs: Vec::new(),
        }
    }

    fn rollback(self) {
        for file in self.created_files.into_iter().rev() {
            let _ = fs::remove_file(file);
        }
        for dir in self.created_dirs.into_iter().rev() {
            let _ = fs::remove_dir(dir);
        }
        if !self.target_existed {
            let _ = fs::remove_dir(&self.target_root);
        }
    }
}

fn ensure_dir_tracked(dir: &Path, log: &mut RollbackLog) -> CoreResult<()> {
    if dir.is_dir() {
        return Ok(());
    }
    // Walk up so every newly created parent directory is recorded in creation order.
    let mut to_create = Vec::new();
    let mut cursor = Some(dir);
    while let Some(cur) = cursor {
        if cur.exists() {
            break;
        }
        to_create.push(cur.to_path_buf());
        cursor = cur.parent();
    }
    for part in to_create.into_iter().rev() {
        fs::create_dir(&part).map_err(|e| CoreError::Config(format!("无法创建目录 {}：{e}", part.display())))?;
        log.created_dirs.push(part);
    }
    Ok(())
}

fn copy_file_tracked(src: &Path, dst: &Path, log: &mut RollbackLog) -> CoreResult<()> {
    if let Some(parent) = dst.parent() {
        ensure_dir_tracked(parent, log)?;
    }
    let existed = dst.exists();
    fs::copy(src, dst).map_err(|e| {
        CoreError::Config(format!("无法复制文件 {} 到 {}：{e}", src.display(), dst.display()))
    })?;
    if !existed {
        log.created_files.push(dst.to_path_buf());
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path, log: &mut RollbackLog, best_effort: bool) -> CoreResult<()> {
    if !src.is_dir() {
        return Ok(());
    }
    ensure_dir_tracked(dst, log)?;
    let entries = match fs::read_dir(src) {
        Ok(rd) => rd,
        Err(e) if best_effort => {
            tracing::warn!(dir = %src.display(), error = %e, "skipping unreadable directory during migration");
            return Ok(());
        }
        Err(e) => return Err(CoreError::Config(format!("无法读取目录 {}：{e}", src.display()))),
    };
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to, log, best_effort)?;
        } else if from.is_file() {
            if let Err(e) = copy_file_tracked(&from, &to, log) {
                if best_effort {
                    tracing::warn!(file = %from.display(), error = %e, "skipping locked file during migration");
                } else {
                    return Err(e);
                }
            }
        }
    }
    Ok(())
}

fn probe_writable(target: &Path) -> CoreResult<()> {
    let probe = target.join(".qqsafe-write-test.tmp");
    fs::write(&probe, b"ok").map_err(|e| CoreError::Config(format!("目标目录不可写入：{e}")))?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn verify_migration(current_root: &Path, target_root: &Path) -> CoreResult<()> {
    let src_secrets = current_root.join("secrets");
    if src_secrets.is_dir() {
        for entry in fs::read_dir(&src_secrets).into_iter().flatten().flatten() {
            let from = entry.path();
            if !from.is_file() {
                continue;
            }
            let to = target_root.join("secrets").join(entry.file_name());
            let src_len = fs::metadata(&from).map(|m| m.len()).unwrap_or(0);
            let dst_len = fs::metadata(&to)
                .map(|m| m.len())
                .map_err(|e| CoreError::Config(format!("迁移校验失败，密钥文件缺失 {}：{e}", to.display())))?;
            if src_len != dst_len {
                return Err(CoreError::Config(format!(
                    "迁移校验失败，密钥文件大小不一致：{}",
                    to.display()
                )));
            }
        }
    }
    let target_paths = AppPaths::new(target_root);
    let src_paths = AppPaths::new(current_root);
    if target_paths.archive_db().is_file() && src_paths.secrets().exists(ARCHIVE_KEY) {
        let archive = Archive::open_with_store(&target_paths.archive_db(), &target_paths.secrets())?;
        let _ = archive.counts()?;
    }
    Ok(())
}

fn cleanup_old_data(current_root: &Path) {
    for dir_name in CRITICAL_DIRS {
        let dir = current_root.join(dir_name);
        if dir.is_dir() {
            if let Err(e) = fs::remove_dir_all(&dir) {
                tracing::warn!(dir = %dir.display(), error = %e, "failed to remove old data directory");
            }
        }
    }
    for file_name in CRITICAL_FILES {
        let file = current_root.join(file_name);
        if file.is_file() {
            if let Err(e) = fs::remove_file(&file) {
                tracing::warn!(file = %file.display(), error = %e, "failed to remove old data file");
            }
        }
    }
    if let Ok(entries) = fs::read_dir(current_root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_file() && is_root_diagnostic_file(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let old_logs = current_root.join("logs");
    if old_logs.is_dir() {
        if let Ok(entries) = fs::read_dir(&old_logs) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let _ = fs::remove_file(path);
                }
            }
        }
        let _ = fs::remove_dir(&old_logs);
    }
}

/// Migrate whitelisted application data from `current_root` to `target_root`,
/// verify archive & DPAPI integrity, update the `data-dir.json` pointer, and
/// remove old whitelisted data while keeping any binaries/installers untouched.
///
/// The caller must stop the background monitor before calling this function so
/// `archive.db` has no active writers.
pub fn relocate_data_dir(default_root: &Path, current_root: &Path, target_root: &Path) -> CoreResult<DataDirInfo> {
    let target_norm = validate_relocation(current_root, target_root)?;
    let target_existed = target_norm.exists();
    if !target_existed {
        fs::create_dir_all(&target_norm)
            .map_err(|e| CoreError::Config(format!("无法创建目标目录 {}：{e}", target_norm.display())))?;
    }
    probe_writable(&target_norm)?;

    let current_paths = AppPaths::new(current_root);
    if current_paths.archive_db().is_file() && current_paths.secrets().exists(ARCHIVE_KEY) {
        let archive = Archive::open_with_store(&current_paths.archive_db(), &current_paths.secrets())?;
        archive.checkpoint_truncate()?;
    }

    let mut rollback = RollbackLog::new(target_norm.clone(), target_existed);
    let copy_and_verify = (|| -> CoreResult<()> {
        for dir_name in CRITICAL_DIRS {
            copy_dir_recursive(&current_root.join(dir_name), &target_norm.join(dir_name), &mut rollback, false)?;
        }
        for file_name in CRITICAL_FILES {
            let src = current_root.join(file_name);
            if src.is_file() {
                copy_file_tracked(&src, &target_norm.join(file_name), &mut rollback)?;
            }
        }
        if let Ok(entries) = fs::read_dir(current_root) {
            for entry in entries.flatten() {
                let from = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if from.is_file() && is_root_diagnostic_file(&name) {
                    copy_file_tracked(&from, &target_norm.join(&name), &mut rollback)?;
                }
            }
        }
        copy_dir_recursive(&current_root.join("logs"), &target_norm.join("logs"), &mut rollback, true)?;

        for sub in ["snapshot", "logs"] {
            ensure_dir_tracked(&target_norm.join(sub), &mut rollback)?;
        }
        verify_migration(current_root, &target_norm)?;
        let default_norm = normalize_path(default_root);
        let pointer = (!paths_equal_norm(&target_norm, &default_norm)).then_some(target_norm.as_path());
        paths::save_data_dir_pointer(default_root, pointer)?;
        Ok(())
    })();

    if let Err(err) = copy_and_verify {
        rollback.rollback();
        return Err(err);
    }

    cleanup_old_data(current_root);
    Ok(DataDirInfo::from_roots(default_root, &target_norm))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::NewRecall;
    use crate::model::{Confidence, RecalledContent, SessionKind};
    use crate::secret::{key_file_name, SecretStore};

    #[cfg(windows)]
    #[test]
    fn relocate_moves_encrypted_data_and_preserves_installer_files() {
        let dir = tempfile::tempdir().unwrap();
        let default_root = dir.path().join("DefaultApp");
        let custom_root = dir.path().join("CustomDisk").join("QQSafeData");

        let paths = AppPaths::new(&default_root);
        paths.ensure_dirs().unwrap();
        fs::write(default_root.join("qq-safe-anti-recall.exe"), b"MZ-EXE").unwrap();
        fs::write(default_root.join("uninstall.exe"), b"MZ-UNINST").unwrap();
        fs::write(default_root.join("settings.json"), br#"{"retainDays":14}"#).unwrap();
        fs::write(default_root.join("diagnostics-123.json"), b"{}").unwrap();

        // Populate DPAPI secret, media file, and SQLCipher archive.
        SecretStore::new(default_root.join("secrets"))
            .save(&key_file_name("10001"), b"secret-key-json")
            .unwrap();
        fs::create_dir_all(default_root.join("media")).unwrap();
        fs::write(default_root.join("media").join("pic.png"), b"PNGDATA").unwrap();
        {
            let archive = Archive::open_with_store(&paths.archive_db(), &paths.secrets()).unwrap();
            archive
                .insert_recall(&NewRecall {
                    account: "10001".into(),
                    src_table: "group_msg_table".into(),
                    notice_key: 99,
                    message: None,
                    kind: SessionKind::Group,
                    session_id: "888".into(),
                    session_name: Some("测试群".into()),
                    sender_id: Some("20002".into()),
                    sender_name: Some("张三".into()),
                    recaller_id: None,
                    recaller_name: None,
                    recalled_at: 1_700_000_000,
                    confidence: Confidence::Exact,
                    tip_text: Some("撤回了一条消息".into()),
                }, 1_700_000_000)
                .unwrap();
        }

        // Relocate default -> custom.
        let info = relocate_data_dir(&default_root, &default_root, &custom_root).unwrap();
        assert!(info.is_custom);
        assert!(paths_equal(Path::new(&info.current), &custom_root));
        assert!(default_root.join(paths::DATA_DIR_POINTER).is_file());
        assert_eq!(AppPaths::resolve_from(default_root.clone()).root, normalize_path(&custom_root));

        // Binaries and pointer remain in default_root; old data items are cleaned up.
        assert_eq!(fs::read(default_root.join("qq-safe-anti-recall.exe")).unwrap(), b"MZ-EXE");
        assert_eq!(fs::read(default_root.join("uninstall.exe")).unwrap(), b"MZ-UNINST");
        assert!(!default_root.join("archive.db").exists());
        assert!(!default_root.join("secrets").exists());
        assert!(!default_root.join("media").exists());
        assert!(!default_root.join("settings.json").exists());
        assert!(!default_root.join("diagnostics-123.json").exists());

        // New directory contains intact encrypted archive, secrets, and media.
        let moved = AppPaths::new(&custom_root);
        let moved_archive = Archive::open_with_store(&moved.archive_db(), &moved.secrets()).unwrap();
        assert_eq!(moved_archive.counts().unwrap().1, 1);
        assert_eq!(
            moved.secrets().load(&key_file_name("10001")).unwrap().as_deref(),
            Some(b"secret-key-json".as_slice())
        );
        assert_eq!(fs::read(custom_root.join("media").join("pic.png")).unwrap(), b"PNGDATA");
        drop(moved_archive);

        // Relocate back custom -> default.
        let restored = relocate_data_dir(&default_root, &custom_root, &default_root).unwrap();
        assert!(!restored.is_custom);
        assert!(!default_root.join(paths::DATA_DIR_POINTER).exists());
        assert!(!custom_root.join("archive.db").exists());
        assert_eq!(fs::read(default_root.join("qq-safe-anti-recall.exe")).unwrap(), b"MZ-EXE");
        let reopened = Archive::open_with_store(&paths.archive_db(), &paths.secrets()).unwrap();
        let events = reopened.list_recalls(&Default::default()).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].content, RecalledContent::NotArchived { tip_text: Some("撤回了一条消息".into()) });
    }

    #[test]
    fn relocate_rejects_same_nested_relative_and_nonempty_targets() {
        let dir = tempfile::tempdir().unwrap();
        let default_root = dir.path().join("DefaultApp");
        let current = dir.path().join("Current");
        fs::create_dir_all(&current).unwrap();
        fs::write(current.join("settings.json"), b"{}").unwrap();

        // Same directory.
        assert!(relocate_data_dir(&default_root, &current, &current).is_err());
        // Nested child or parent.
        assert!(relocate_data_dir(&default_root, &current, &current.join("sub")).is_err());
        assert!(relocate_data_dir(&default_root, &current, dir.path()).is_err());
        // Relative path.
        assert!(relocate_data_dir(&default_root, &current, Path::new("relative-dir")).is_err());

        // Existing archive/secrets in target must not be overwritten.
        let occupied = dir.path().join("Occupied");
        fs::create_dir_all(&occupied).unwrap();
        fs::write(occupied.join("archive.db"), b"existing").unwrap();
        assert!(relocate_data_dir(&default_root, &current, &occupied).is_err());
        assert_eq!(fs::read(occupied.join("archive.db")).unwrap(), b"existing");
        assert!(current.join("settings.json").is_file());
    }
}
