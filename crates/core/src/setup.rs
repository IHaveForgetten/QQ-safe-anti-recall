//! One-time initialisation: find QQ's database keys and verify them.
//!
//! This is the only place that asks [`keyfind`] to read QQ's memory, and it
//! only runs when the user clicks the button. A candidate key is never trusted
//! just because it was found: it must decrypt a fresh snapshot of the real
//! database before it is stored.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use crate::cipher::{self, DbCredential, KeyForm};
use crate::error::{CoreError, CoreResult};
use crate::keyfind::{self, ScanProgress};
use crate::model::{mask_id, Settings};
use crate::paths::{discover_accounts_in, tencent_files_root, AccountDb, AppPaths};
use crate::secret::{key_file_name, SecretStore};
use crate::snapshot::{self, NtDbPaths, SnapshotState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanOutcome {
    /// Key found and proven to decrypt the database.
    Verified,
    /// The account is logged in, but no key was found for it.
    NotFound,
    /// The account is not logged in, so there is no key in memory to find.
    NotLoggedIn,
}

/// How recently QQ must have written to an account's database for it to count
/// as logged in.
const LOGGED_IN_WINDOW: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountScan {
    pub account: String,
    pub masked: String,
    pub outcome: ScanOutcome,
    pub form: Option<KeyForm>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub accounts: Vec<AccountScan>,
    pub processes_scanned: u32,
    pub bytes_scanned: u64,
    pub elapsed_ms: u64,
    pub cancelled: bool,
    pub scan_errors: Vec<String>,
}

impl ScanReport {
    pub fn verified(&self) -> usize {
        self.accounts.iter().filter(|a| a.outcome == ScanOutcome::Verified).count()
    }

    /// Accounts that are logged in, i.e. every outcome except `NotLoggedIn`.
    pub fn logged_in(&self) -> usize {
        self.accounts.iter().filter(|a| a.outcome != ScanOutcome::NotLoggedIn).count()
    }

    /// Every logged-in account got its key, and at least one did. This is
    /// what counts as success: accounts that are not logged in are simply
    /// picked up the next time the user extracts keys.
    pub fn all_verified(&self) -> bool {
        self.verified() > 0 && self.verified() == self.logged_in()
    }

    /// What to tell the user next, when things did not fully work out.
    pub fn advice(&self) -> Option<String> {
        if self.accounts.is_empty() {
            return Some("没有可处理的账号。".into());
        }
        if self.cancelled {
            return Some("扫描已取消，未完成密钥提取。".into());
        }
        if self.all_verified() {
            return None;
        }
        if !self.scan_errors.is_empty() {
            return Some("无法读取 QQ 进程内存。请以管理员身份运行本工具一次，再重新提取密钥。".into());
        }
        if self.verified() == 0 {
            return Some(
                "未找到密钥。请确认 QQ 已登录并处于运行状态；QQ 刚更新过的话，请重启 QQ 后重试。".into(),
            );
        }
        Some("部分账号未能提取密钥，可稍后重试；这些账号暂不监控。".into())
    }
}

pub fn is_enabled(settings: &Settings, account: &str) -> bool {
    settings.enabled_accounts.is_empty() || settings.enabled_accounts.iter().any(|a| a == account)
}

/// Every account discovered under `Tencent Files`, most recently active first.
pub fn all_accounts(settings: &Settings) -> Vec<AccountDb> {
    let root = tencent_files_root(settings.tencent_files_dir.as_deref().map(Path::new));
    discover_accounts_in(&root)
}

/// Accounts that should be monitored, most recently active first.
pub fn enabled_accounts(settings: &Settings) -> Vec<AccountDb> {
    all_accounts(settings)
        .into_iter()
        .filter(|a| is_enabled(settings, &a.account))
        .collect()
}

/// Scan QQ's memory for keys, prove each against its database, store the good ones.
pub fn scan_and_store(
    paths: &AppPaths,
    settings: &Settings,
    cancel: &AtomicBool,
    progress: impl FnMut(ScanProgress),
) -> CoreResult<ScanReport> {
    let root = tencent_files_root(settings.tencent_files_dir.as_deref().map(Path::new));
    let accounts = enabled_accounts(settings);
    if accounts.is_empty() {
        return Err(CoreError::DbNotFound(format!(
            "{} 下没有找到已登录账号的消息库",
            root.display()
        )));
    }

    // An account counts as logged in when QQ wrote to its database recently.
    // If nothing looks active, treat everything as active rather than give up early.
    let any_active = accounts.iter().any(|a| a.is_recent(LOGGED_IN_WINDOW));
    let mut active: HashMap<String, bool> = HashMap::new();
    let mut targets = Vec::new();
    let mut unreadable: Vec<String> = Vec::new();
    for a in &accounts {
        let is_active = !any_active || a.is_recent(LOGGED_IN_WINDOW);
        active.insert(a.account.clone(), is_active);
        match keyfind::target_for(&a.account, &a.db) {
            Ok(t) => targets.push(keyfind::ScanTarget { active: is_active, ..t }),
            Err(e) => unreadable.push(format!("{}：{e}", mask_id(&a.account))),
        }
    }
    let mut scan = if targets.is_empty() {
        keyfind::ScanOutcome::default()
    } else {
        keyfind::scan(&targets, cancel, progress)?
    };
    if cancel.load(Ordering::Relaxed) {
        scan.cancelled = true;
    }

    let secrets = paths.secrets();
    let key_only: Vec<DbCredential> = scan
        .key_only
        .iter()
        .map(|k| DbCredential::new(k.clone(), String::new()))
        .collect();

    let mut report = ScanReport {
        processes_scanned: scan.processes_scanned,
        bytes_scanned: scan.bytes_scanned,
        elapsed_ms: scan.elapsed_ms,
        cancelled: scan.cancelled,
        scan_errors: scan.errors.clone(),
        ..Default::default()
    };
    for a in accounts {
        let mut item = AccountScan {
            account: a.account.clone(),
            masked: mask_id(&a.account),
            outcome: ScanOutcome::NotFound,
            form: None,
            detail: None,
        };
        if let Some(detail) = unreadable.iter().find(|d| d.starts_with(&item.masked)) {
            item.detail = Some(format!("消息库无法读取（{detail}）"));
        } else if report.cancelled {
            item.detail = Some("扫描已取消".into());
        } else if scan.found.contains_key(&a.account) || active.get(&a.account) == Some(&true) {
            let mut candidates: Vec<DbCredential> = scan
                .found
                .get(&a.account)
                .map(|c| DbCredential::new(c.key_hex.clone(), c.salt_hex.clone()))
                .into_iter()
                .collect();
            candidates.extend(key_only.iter().cloned());
            match verify_and_store(paths, &secrets, &a, &candidates) {
                Ok(cred) => {
                    item.outcome = ScanOutcome::Verified;
                    item.form = cred.form;
                }
                Err(e) => item.detail = Some(format!("{e}")),
            }
        } else {
            // Not written to recently and no credential in memory: not logged in.
            item.outcome = ScanOutcome::NotLoggedIn;
            item.detail = Some("该账号当前未登录，登录后可在向导里重新提取".into());
        }
        report.accounts.push(item);
    }
    Ok(report)
}

fn verify_and_store(
    paths: &AppPaths,
    secrets: &SecretStore,
    account: &AccountDb,
    candidates: &[DbCredential],
) -> CoreResult<DbCredential> {
    let snapshot = paths.snapshot_db(&account.account);
    snapshot::refresh(
        &NtDbPaths { db: account.db.clone() },
        &snapshot,
        false,
        &mut SnapshotState::default(),
    )?;
    let (_, credential) = cipher::probe(&snapshot.db, candidates)?;
    let json = serde_json::to_vec(&credential)
        .map_err(|e| CoreError::Config(format!("无法序列化密钥：{e}")))?;
    secrets.save(&key_file_name(&account.account), &json)?;
    Ok(credential)
}

/// Stored credentials per account; unreadable or damaged entries are skipped.
pub fn load_credentials(paths: &AppPaths) -> HashMap<String, DbCredential> {
    let secrets = paths.secrets();
    let mut out = HashMap::new();
    for entry in std::fs::read_dir(paths.root.join("secrets")).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(account) = name.strip_prefix("db-key-").and_then(|s| s.strip_suffix(".dpapi")) else {
            continue;
        };
        let Ok(Some(blob)) = secrets.load(&key_file_name(account)) else {
            continue;
        };
        if let Ok(cred) = serde_json::from_slice::<DbCredential>(&blob) {
            if cred.key_hex.len() == 64 {
                out.insert(account.to_string(), cred);
            }
        }
    }
    out
}

/// Forget the stored key of one account (or of all accounts with `None`).
pub fn forget_credentials(paths: &AppPaths, account: Option<&str>) -> usize {
    let mut n = 0;
    for name in load_credentials(paths).keys().cloned().collect::<Vec<_>>() {
        if account.is_none_or(|a| a == name) {
            if paths.secrets().remove(&key_file_name(&name)) {
                n += 1;
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cipher::KeyForm;
    use crate::testutil::{Fixture, GROUP_TABLE};

    fn settings_in(dir: &Path) -> Settings {
        Settings {
            tencent_files_dir: Some(dir.to_string_lossy().into_owned()),
            poll_interval_ms: 1000,
            ..Settings::default()
        }
    }

    fn seeded(account: &str, dir: &Path) -> Fixture {
        let fx = Fixture::new(dir, account);
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            crate::testutil::insert_message(&c, 1, "9", "zhang", 1, Some(&crate::testutil::text_body("x")));
        }
        fx.publish();
        fx
    }

    #[test]
    fn enabled_accounts_follow_settings() {
        let dir = tempfile::tempdir().unwrap();
        seeded("111", dir.path());
        seeded("222", dir.path());
        let s = settings_in(dir.path());
        assert_eq!(all_accounts(&s).len(), 2);
        let all = enabled_accounts(&s);
        assert_eq!(all.len(), 2);
        let one = Settings { enabled_accounts: vec!["222".into()], ..settings_in(dir.path()) };
        assert_eq!(all_accounts(&one).len(), 2);
        let names: Vec<String> = enabled_accounts(&one).into_iter().map(|a| a.account).collect();
        assert_eq!(names, vec!["222"]);
    }

    #[test]
    fn stored_credentials_roundtrip_and_can_be_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"));
        paths.ensure_dirs().unwrap();
        assert!(load_credentials(&paths).is_empty());

        let cred = DbCredential {
            key_hex: crate::testutil::KEY_HEX.into(),
            salt_hex: crate::testutil::SALT_HEX.into(),
            form: Some(KeyForm::RawKeySaltSha1),
        };
        paths.secrets().save(&key_file_name("111"), &serde_json::to_vec(&cred).unwrap()).unwrap();
        let loaded = load_credentials(&paths);
        assert_eq!(loaded.get("111"), Some(&cred));

        paths.secrets().save("unrelated", b"blob").unwrap();
        assert_eq!(load_credentials(&paths).len(), 1);
        assert_eq!(forget_credentials(&paths, Some("111")), 1);
        assert!(load_credentials(&paths).is_empty());
        assert_eq!(forget_credentials(&paths, None), 0);
    }

    #[test]
    fn no_accounts_is_reported_clearly() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"));
        let err = scan_and_store(&paths, &settings_in(&dir.path().join("empty")), &AtomicBool::new(false), |_| {}).unwrap_err();
        assert!(matches!(err, CoreError::DbNotFound(_)));
    }

    #[test]
    fn report_advice_matches_the_failure() {
        let account = |outcome| AccountScan {
            account: "1".into(),
            masked: "1".into(),
            outcome,
            form: None,
            detail: None,
        };
        let ok = ScanReport { accounts: vec![account(ScanOutcome::Verified)], ..Default::default() };
        assert!(ok.all_verified());
        assert_eq!(ok.advice(), None);

        // accounts that are not logged in do not spoil the result
        let mixed = ScanReport {
            accounts: vec![account(ScanOutcome::Verified), account(ScanOutcome::NotLoggedIn)],
            ..Default::default()
        };
        assert!(mixed.all_verified());
        assert_eq!(mixed.advice(), None);

        let denied = ScanReport {
            accounts: vec![account(ScanOutcome::NotFound)],
            scan_errors: vec!["进程 1 无法打开（代码 5）".into()],
            ..Default::default()
        };
        assert!(denied.advice().unwrap().contains("管理员"));
        let denied = ScanReport { scan_errors: Vec::new(), ..denied };
        assert!(denied.advice().unwrap().contains("登录"));

        // nothing verified at all is not a success, even without a failure
        let logged_out = ScanReport { accounts: vec![account(ScanOutcome::NotLoggedIn)], ..Default::default() };
        assert!(!logged_out.all_verified());
        assert_eq!(logged_out.logged_in(), 0);

        let mut cancelled = denied;
        cancelled.cancelled = true;
        assert!(cancelled.advice().unwrap().contains("取消"));
        assert!(ScanReport::default().advice().is_some());
    }
}
