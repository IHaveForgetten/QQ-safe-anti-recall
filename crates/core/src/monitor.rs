//! The background loop that ties everything together.
//!
//! Every half second the thread compares QQ's database files against the last
//! look (sizes and modification times only). When something moved, and the
//! configured interval has elapsed, the account is polled: snapshot refreshed,
//! new rows archived, revokes detected. Errors back off exponentially so a
//! persistent problem never turns into a busy loop.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::archive::Archive;
use crate::error::{CoreError, CoreResult};
use crate::model::{mask_id, AccountStatus, AppStatus, ErrorEntry, MonitorState, RecallEvent, Settings};
use crate::paths::AppPaths;
use crate::poll::{now_secs, poll_account, AccountRuntime, PollReport};
use crate::setup;

/// How often QQ's files are fingerprinted.
pub const TICK: Duration = Duration::from_millis(500);
const MIN_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
const KEEP_ERRORS: usize = 20;
/// Archive counts feed the status bar only, so they need not be exact to the millisecond.
const COUNTS_EVERY: Duration = Duration::from_secs(5);
const PURGE_EVERY: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone)]
pub enum Command {
    Pause,
    Resume,
    ApplySettings(Settings),
    /// Re-read the account folders and stored keys.
    Reload,
    Shutdown,
}

/// What one poll did; the shell turns these into the diagnostics counters.
#[derive(Debug, Clone, Copy)]
pub struct PollStats {
    pub full_copy: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone)]
pub enum Event {
    Recall(RecallEvent),
    Status(AppStatus),
    Poll(PollStats),
}

/// Handle to the background thread. Dropping it stops the thread.
pub struct Monitor {
    tx: Sender<Command>,
    status: Arc<Mutex<AppStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub fn start(paths: AppPaths, settings: Settings, events: Sender<Event>) -> CoreResult<Self> {
        paths.ensure_dirs()?;
        let archive = Archive::open_with_store(&paths.archive_db(), &paths.secrets())?;
        let (tx, rx) = channel();
        let status = Arc::new(Mutex::new(AppStatus::minimal(MonitorState::Idle, "正在启动…")));
        let shared = Arc::clone(&status);
        let thread = std::thread::Builder::new()
            .name("qq-safe-anti-recall-monitor".into())
            .spawn(move || run(paths, settings, archive, rx, events, shared))
            .map_err(|e| CoreError::Config(format!("无法启动监控线程：{e}")))?;
        Ok(Monitor { tx, status, thread: Some(thread) })
    }

    /// Latest status; never blocks on the worker.
    pub fn status(&self) -> AppStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_else(|p| p.into_inner().clone())
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }

    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Everything the loop mutates between ticks.
struct Engine {
    paths: AppPaths,
    settings: Settings,
    /// All discovered accounts (including disabled ones) paired with whether a key is stored,
    /// ordered most recently active first.
    discovered: Vec<(crate::paths::AccountDb, bool)>,
    /// Enabled accounts only, most recently active first.
    accounts: Vec<AccountRuntime>,
    paused: bool,
    /// Consecutive failures per account; drives the retry delay.
    failures: HashMap<String, u32>,
    retry_at: HashMap<String, Instant>,
    /// When each account was last polled; enforces the configured interval.
    last_poll: HashMap<String, Instant>,
    errors: VecDeque<ErrorEntry>,
    last_check_at: Option<i64>,
    last_check_ms: Option<u64>,
}

impl Engine {
    fn new(paths: AppPaths, settings: Settings) -> Self {
        Self {
            paths,
            settings,
            discovered: Vec::new(),
            accounts: Vec::new(),
            paused: false,
            failures: HashMap::new(),
            retry_at: HashMap::new(),
            last_poll: HashMap::new(),
            errors: VecDeque::new(),
            last_check_at: None,
            last_check_ms: None,
        }
    }

    fn interval(&self) -> Duration {
        Duration::from_millis(self.settings.poll_interval_ms)
    }

    /// Match the account list to what is on disk and in the key store, keeping
    /// what was already learned about accounts that stay enabled.
    fn sync_accounts(&mut self) {
        let stored = setup::load_credentials(&self.paths);
        let all = setup::all_accounts(&self.settings);
        self.discovered = all
            .iter()
            .map(|info| (info.clone(), stored.contains_key(&info.account)))
            .collect();
        let mut old = std::mem::take(&mut self.accounts);
        let mut next = Vec::new();
        for info in all {
            if !setup::is_enabled(&self.settings, &info.account) {
                continue;
            }
            let account = info.account.clone();
            let credential = stored.get(&account).cloned();
            match old.iter().position(|r| r.account() == account) {
                Some(i) => {
                    let mut kept = old.swap_remove(i);
                    kept.info = info;
                    kept.credential = credential;
                    kept.record_types = self.settings.record_types.clone();
                    kept.record_sessions = self.settings.record_sessions.clone();
                    next.push(kept);
                }
                None => {
                    let snapshot = self.paths.snapshot_db(&account);
                    let mut rt = AccountRuntime::new(info, snapshot, credential, &self.paths.root);
                    rt.record_types = self.settings.record_types.clone();
                    rt.record_sessions = self.settings.record_sessions.clone();
                    next.push(rt);
                }
            }
        }
        self.accounts = next;
        let active: Vec<String> = self.accounts.iter().map(|r| r.account().to_string()).collect();
        self.failures.retain(|k, _| active.contains(k));
        self.retry_at.retain(|k, _| active.contains(k));
        self.last_poll.retain(|k, _| active.contains(k));
    }

    fn apply_settings(&mut self, settings: Settings) {
        self.settings = settings.normalized();
        self.sync_accounts();
    }

    fn record_error(&mut self, account: &str, e: &CoreError) -> Duration {
        let n = self.failures.entry(account.to_string()).or_insert(0);
        *n = (*n + 1).min(16);
        let delay = backoff(*n);
        self.retry_at.insert(account.to_string(), Instant::now() + delay);
        self.errors.push_front(ErrorEntry {
            at: now_secs(),
            message: format!("{}：{e}", mask_id(account)),
            advice: e.advice().into(),
        });
        self.errors.truncate(KEEP_ERRORS);
        delay
    }

    fn is_due(&self, rt: &AccountRuntime, now: Instant) -> bool {
        let account = rt.account();
        setup::is_enabled(&self.settings, account)
            && rt.credential.is_some()
            && self.retry_at.get(account).is_none_or(|t| *t <= now)
            && self.last_poll.get(account).is_none_or(|t| now.duration_since(*t) >= self.interval())
    }

    /// Poll every account that is due; returns the revokes found.
    fn tick(&mut self, archive: &Archive, now: i64, events: &Sender<Event>) -> Vec<RecallEvent> {
        let now_instant = Instant::now();
        let due: Vec<String> = self
            .accounts
            .iter()
            .filter(|r| self.is_due(r, now_instant))
            .map(|r| r.account().to_string())
            .collect();
        let mut recalls = Vec::new();
        for account in due {
            let Some(rt) = self.accounts.iter_mut().find(|r| r.account() == account) else { continue };
            let outcome = run_poll(rt, archive, now);
            self.last_poll.insert(account.clone(), Instant::now());
            match outcome {
                Ok(report) => {
                    self.failures.remove(&account);
                    self.retry_at.remove(&account);
                    self.note_report(&report, events);
                    recalls.extend(report.recalls);
                }
                Err(e) => {
                    let delay = self.record_error(&account, &e);
                    tracing::warn!(account = %mask_id(&account), error = %e, retry_in = ?delay, "poll failed");
                }
            }
        }
        recalls
    }

    fn note_report(&mut self, report: &PollReport, events: &Sender<Event>) {
        if !report.changed && !report.full_copy {
            return;
        }
        self.last_check_at = Some(now_secs());
        self.last_check_ms = Some(report.elapsed_ms);
        let _ = events.send(Event::Poll(PollStats {
            full_copy: report.full_copy,
            elapsed_ms: report.elapsed_ms,
        }));
    }

    fn purge_if_due(&self, archive: &Archive, last: &mut Instant) {
        if last.elapsed() < PURGE_EVERY {
            return;
        }
        *last = Instant::now();
        let cutoff = now_secs() - i64::from(self.settings.retain_days) * 86_400;
        match archive.purge_messages_before(cutoff) {
            Ok(n) if n > 0 => tracing::info!(removed = n, "archive purged"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "archive purge failed"),
        }
    }

    /// `(state, headline)` derived from the accounts' situation.
    fn state(&self, now: Instant) -> (MonitorState, Option<String>) {
        let total = self.accounts.len();
        if self.paused {
            return (MonitorState::Paused, Some("监控已暂停".into()));
        }
        if total == 0 {
            return (MonitorState::Idle, Some("未发现 QQ 消息库，请先登录 QQ".into()));
        }
        let pending = |r: &AccountRuntime| self.retry_at.get(r.account()).is_some_and(|t| *t > now);
        let ready = self.accounts.iter().filter(|r| r.credential.is_some() && !pending(r)).count();
        let locked = self.accounts.iter().filter(|r| r.credential.is_none()).count();
        if ready == total {
            let headline = match self.last_check_at {
                None if total == 1 => Some("已就绪，等待 QQ 产生新消息".into()),
                _ => Some(format!("{total} 个账号监控中")),
            };
            return (MonitorState::Monitoring, headline);
        }
        if ready > 0 {
            return (MonitorState::Monitoring, Some(format!("{ready} 个账号监控中，{} 个待就绪", total - ready)));
        }
        if let Some(e) = self.errors.front() {
            return (MonitorState::Error, Some(e.message.clone()));
        }
        if locked > 0 {
            return (MonitorState::NeedKey, Some("需要提取消息库密钥".into()));
        }
        (MonitorState::Ready, Some("等待 QQ 产生新消息".into()))
    }

    fn status(&self, counts: (i64, i64)) -> AppStatus {
        let (state, message) = self.state(Instant::now());
        let accounts = if !self.discovered.is_empty() {
            self.discovered
                .iter()
                .map(|(info, has_stored_key)| {
                    if let Some(r) = self.accounts.iter().find(|r| r.account() == info.account) {
                        AccountStatus {
                            account: r.account().to_string(),
                            masked: mask_id(r.account()),
                            db_path: r.info.db.display().to_string(),
                            db_bytes: live_db_bytes(&r.info.db),
                            has_key: r.credential.is_some(),
                            enabled: true,
                            last_verified_at: r.last_verified_at,
                        }
                    } else {
                        AccountStatus {
                            account: info.account.clone(),
                            masked: mask_id(&info.account),
                            db_path: info.db.display().to_string(),
                            db_bytes: live_db_bytes(&info.db),
                            has_key: *has_stored_key,
                            enabled: false,
                            last_verified_at: None,
                        }
                    }
                })
                .collect()
        } else {
            self.accounts
                .iter()
                .map(|r| AccountStatus {
                    account: r.account().to_string(),
                    masked: mask_id(r.account()),
                    db_path: r.info.db.display().to_string(),
                    db_bytes: live_db_bytes(&r.info.db),
                    has_key: r.credential.is_some(),
                    enabled: true,
                    last_verified_at: r.last_verified_at,
                })
                .collect()
        };
        AppStatus {
            state,
            message,
            accounts,
            last_check_at: self.last_check_at,
            last_check_ms: self.last_check_ms,
            archived_messages: counts.0,
            unread_recalls: counts.1,
            paused: self.paused,
            recent_errors: self.errors.iter().cloned().collect(),
            scanning: None,
        }
    }
}

/// Live size of QQ's message database: the main file plus its WAL. The size
/// seen when the account was discovered goes stale as soon as QQ writes, and
/// the main file alone only grows at a checkpoint, so the status bar would look
/// frozen. Reading the files each time keeps it honest.
fn live_db_bytes(db: &std::path::Path) -> u64 {
    let main = std::fs::metadata(db).map(|m| m.len()).unwrap_or(0);
    let wal = std::fs::metadata(crate::snapshot::wal_path(db)).map(|m| m.len()).unwrap_or(0);
    main + wal
}

/// 2s, 4s, 8s … capped at one minute.
fn backoff(failures: u32) -> Duration {
    MIN_BACKOFF.saturating_mul(1u32 << failures.saturating_sub(1).min(6)).min(MAX_BACKOFF)
}

/// One poll plus, when needed, a confirming second pass on a fresh full copy.
fn run_poll(rt: &mut AccountRuntime, archive: &Archive, now: i64) -> CoreResult<PollReport> {
    let mut report = poll_account(rt, archive, false, now)?;
    if !report.gone.is_empty() {
        tracing::debug!(account = %mask_id(rt.account()), rows = report.gone.len(), "confirming rows that went away");
        let confirmed = poll_account(rt, archive, true, now)?;
        report.recalls.extend(confirmed.recalls);
        report.full_copy |= confirmed.full_copy;
        report.elapsed_ms += confirmed.elapsed_ms;
    }
    Ok(report)
}

fn run(
    paths: AppPaths,
    settings: Settings,
    archive: Archive,
    rx: Receiver<Command>,
    events: Sender<Event>,
    shared: Arc<Mutex<AppStatus>>,
) {
    lower_thread_priority();
    let mut engine = Engine::new(paths, settings.normalized());
    engine.sync_accounts();
    let mut last_purge = Instant::now() - PURGE_EVERY;
    engine.purge_if_due(&archive, &mut last_purge);

    let mut counts = archive.counts().unwrap_or((0, 0));
    let mut counts_at = Instant::now() - COUNTS_EVERY;
    let mut last_status: Option<AppStatus> = None;
    loop {
        match rx.recv_timeout(TICK) {
            Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Command::Pause) => engine.paused = true,
            Ok(Command::Resume) => engine.paused = false,
            Ok(Command::ApplySettings(s)) => engine.apply_settings(s),
            Ok(Command::Reload) => engine.sync_accounts(),
            Err(RecvTimeoutError::Timeout) => {}
        }
        let mut recalls = Vec::new();
        if !engine.paused {
            recalls = engine.tick(&archive, now_secs(), &events);
            engine.purge_if_due(&archive, &mut last_purge);
        }
        if !recalls.is_empty() || counts_at.elapsed() >= COUNTS_EVERY {
            if let Ok(fresh) = archive.counts() {
                counts = fresh;
            }
            counts_at = Instant::now();
        }
        for r in &recalls {
            let _ = events.send(Event::Recall(r.clone()));
        }
        let status = engine.status(counts);
        if last_status.as_ref() != Some(&status) {
            last_status = Some(status.clone());
            if let Ok(mut slot) = shared.lock() {
                *slot = status.clone();
            }
            let _ = events.send(Event::Status(status));
        }
    }
}

#[cfg(windows)]
fn lower_thread_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
fn lower_thread_priority() {}

/// Rolling file logging. Call once at start-up and keep the returned guard
/// alive for the rest of the process; dropping it would cut logging short.
///
/// Messages only ever carry states, counts and timings, never chat text or keys.
pub fn init_logging(logs_dir: &std::path::Path) -> CoreResult<tracing_appender::non_blocking::WorkerGuard> {
    std::fs::create_dir_all(logs_dir).map_err(|e| CoreError::Config(format!("无法创建日志目录：{e}")))?;
    let appender = tracing_appender::rolling::Builder::new()
        .filename_prefix("qq-safe-anti-recall")
        .filename_suffix("log")
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .max_log_files(7)
        .build(logs_dir)
        .map_err(|e| CoreError::Config(format!("无法初始化日志：{e}")))?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let built = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(false)
        .with_target(false)
        .finish();
    if tracing::subscriber::set_global_default(built).is_err() {
        tracing::debug!("a global tracing subscriber is already installed; file logging skipped");
    }
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cipher::DbCredential, paths, secret};

    fn wait_until(mut done: impl FnMut() -> bool, limit: Duration) -> bool {
        let start = Instant::now();
        while !done() {
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(1), Duration::from_secs(2));
        assert_eq!(backoff(3), Duration::from_secs(8));
        assert_eq!(backoff(6), MAX_BACKOFF);
        assert_eq!(backoff(60), MAX_BACKOFF);
    }

    #[test]
    fn state_reflects_accounts_pause_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::new(AppPaths::new(dir.path().join("app")), Settings::default());
        let state = |e: &Engine| e.state(Instant::now()).0;
        assert_eq!(state(&e), MonitorState::Idle);
        e.paused = true;
        assert_eq!(state(&e), MonitorState::Paused);
        e.paused = false;

        let info = paths::AccountDb { account: "123456".into(), db: dir.path().join("nt_msg.db"), db_bytes: 0, modified: None };
        let snapshot = crate::snapshot::SnapshotPaths { db: dir.path().join("s.db") };
        e.accounts.push(AccountRuntime::new(info, snapshot, None, &e.paths.root));
        assert_eq!(state(&e), MonitorState::NeedKey);

        e.accounts[0].credential = Some(DbCredential::new("00".repeat(32), "00".repeat(16)));
        assert_eq!(state(&e), MonitorState::Monitoring);
        let status = e.status((3, 1));
        assert_eq!(status.message.as_deref(), Some("已就绪，等待 QQ 产生新消息"));
        assert_eq!(status.accounts[0].masked, "123***");

        e.retry_at.insert("123456".into(), Instant::now() + Duration::from_secs(5));
        assert_eq!(state(&e), MonitorState::Ready);
        e.errors.push_front(ErrorEntry { at: 0, message: "boom".into(), advice: String::new() });
        assert_eq!(state(&e), MonitorState::Error);
    }

    #[test]
    fn partial_keys_still_monitor_and_report_per_account_has_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::new(AppPaths::new(dir.path().join("app")), Settings::default());
        let cred = Some(DbCredential::new("00".repeat(32), "00".repeat(16)));
        for (id, c) in [("100001", cred), ("200002", None), ("300003", None)] {
            let info = paths::AccountDb {
                account: id.into(),
                db: dir.path().join(format!("{id}.db")),
                db_bytes: 0,
                modified: None,
            };
            let snapshot = crate::snapshot::SnapshotPaths { db: dir.path().join(format!("{id}-s.db")) };
            e.accounts.push(AccountRuntime::new(info, snapshot, c, &e.paths.root));
        }

        let status = e.status((0, 0));
        assert_eq!(status.state, MonitorState::Monitoring);
        assert_eq!(status.message.as_deref(), Some("1 个账号监控中，2 个待就绪"));
        let flags: Vec<bool> = status.accounts.iter().map(|a| a.has_key).collect();
        assert_eq!(flags, vec![true, false, false]);
    }

    #[test]
    fn sync_accounts_keeps_disabled_accounts_in_status_with_enabled_flag() {
        use crate::testutil::{self, Fixture, GROUP_TABLE};

        let dir = tempfile::tempdir().unwrap();
        let tencent = dir.path().join("Tencent Files");
        for (id, delay) in [("100001", false), ("200002", true)] {
            if delay {
                std::thread::sleep(Duration::from_millis(30));
            }
            let fx = Fixture::new(&tencent, id);
            {
                let c = fx.open();
                c.execute_batch(GROUP_TABLE).unwrap();
                testutil::insert_message(&c, 1, "9", "zhang", 10, Some(&testutil::text_body("hi")));
            }
            fx.publish();
        }

        let paths = AppPaths::new(dir.path().join("app"));
        paths.ensure_dirs().unwrap();
        let cred = crate::cipher::DbCredential::new("00".repeat(32), "00".repeat(16));
        paths
            .secrets()
            .save(&secret::key_file_name("100001"), &serde_json::to_vec(&cred).unwrap())
            .unwrap();

        let settings = Settings {
            tencent_files_dir: Some(tencent.to_string_lossy().into_owned()),
            enabled_accounts: vec!["100001".into()],
            ..Settings::default()
        };
        let mut e = Engine::new(paths, settings);
        e.sync_accounts();

        // Only enabled accounts get a runtime and affect monitor state.
        assert_eq!(e.accounts.len(), 1);
        assert_eq!(e.accounts[0].account(), "100001");
        assert_eq!(e.state(Instant::now()).0, MonitorState::Monitoring);

        // Status still reports all discovered accounts so the user can re-enable disabled ones.
        let status = e.status((0, 0));
        assert_eq!(status.accounts.len(), 2);
        let a1 = status.accounts.iter().find(|a| a.account == "100001").unwrap();
        let a2 = status.accounts.iter().find(|a| a.account == "200002").unwrap();
        assert!(a1.enabled && a1.has_key);
        assert!(!a2.enabled && !a2.has_key);

        // Re-enabling updates the runtime list accordingly.
        e.apply_settings(Settings {
            tencent_files_dir: Some(tencent.to_string_lossy().into_owned()),
            enabled_accounts: Vec::new(),
            ..Settings::default()
        });
        assert_eq!(e.accounts.len(), 2);
        assert!(e.status((0, 0)).accounts.iter().all(|a| a.enabled));
    }

    #[test]
    fn errors_back_off_mask_the_account_and_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::new(AppPaths::new(dir.path().join("app")), Settings::default());
        assert_eq!(e.record_error("123456", &CoreError::KeyNotFound), Duration::from_secs(2));
        assert_eq!(e.record_error("123456", &CoreError::KeyNotFound), Duration::from_secs(4));
        for _ in 0..40 {
            e.record_error("123456", &CoreError::KeyNotFound);
        }
        assert_eq!(e.errors.len(), KEEP_ERRORS);
        let first = e.errors.front().unwrap();
        assert!(first.message.starts_with("123***"), "{}", first.message);
        assert!(!first.advice.is_empty());
    }

    #[test]
    fn status_reports_the_live_database_size() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("nt_msg.db");
        std::fs::write(&db, vec![0u8; 4096]).unwrap();
        std::fs::write(crate::snapshot::wal_path(&db), vec![0u8; 1024]).unwrap();

        let mut e = Engine::new(AppPaths::new(dir.path().join("app")), Settings::default());
        let info = paths::AccountDb { account: "123456".into(), db: db.clone(), db_bytes: 0, modified: None };
        let snapshot = crate::snapshot::SnapshotPaths { db: dir.path().join("s.db") };
        e.accounts.push(AccountRuntime::new(info, snapshot, None, &e.paths.root));

        // The size recorded when the account was discovered is deliberately 0 here.
        assert_eq!(e.status((0, 0)).accounts[0].db_bytes, 4096 + 1024);

        // QQ keeps writing into the WAL, and the next status has to follow it.
        std::fs::write(crate::snapshot::wal_path(&db), vec![0u8; 8192]).unwrap();
        assert_eq!(e.status((0, 0)).accounts[0].db_bytes, 4096 + 8192);
    }

    #[cfg(windows)]
    #[test]
    fn thread_reports_status_and_revokes_end_to_end() {
        use crate::cipher::KeyForm;
        use crate::paths::AppPaths;
        use crate::testutil::{self, Fixture, GROUP_TABLE};

        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path().join("app"));
        let fx = Fixture::new(dir.path(), "10001");
        {
            let c = fx.open();
            c.execute_batch(GROUP_TABLE).unwrap();
            testutil::insert_message(&c, 5001, "9", "zhang", 10, Some(&testutil::text_body("起点")));
        }
        fx.publish();
        let stored = DbCredential { form: Some(KeyForm::RawKeySaltSha1), ..fx.credential.clone() };
        paths
            .secrets()
            .save(&secret::key_file_name("10001"), &serde_json::to_vec(&stored).unwrap())
            .unwrap();
        let settings = Settings {
            tencent_files_dir: Some(dir.path().to_string_lossy().into_owned()),
            poll_interval_ms: 1000,
            ..Settings::default()
        };
        let (events_tx, events_rx) = channel();
        let monitor = Monitor::start(paths, settings, events_tx).unwrap();
        let ready = wait_until(|| monitor.status().state == MonitorState::Monitoring, Duration::from_secs(5));
        assert!(ready, "{:?}", monitor.status());
        assert!(monitor.status().accounts[0].has_key);
        assert_eq!(monitor.status().archived_messages, 1);

        // QQ receives a message, and it is revoked right away
        let tip = r#"{"appID":"com.tencent.qq.notify.revokedmsg","newMsgId":5002,"replace":"li 撤回了一条消息"}"#;
        {
            let c = fx.open();
            testutil::insert_message(&c, 5002, "9", "li", 20, Some(&testutil::text_body("会被撤回的一句话")));
            testutil::insert_notice(&c, 5003, "9", 30, &testutil::tip_body(tip));
        }
        fx.publish();

        let mut got: Option<RecallEvent> = None;
        let received = wait_until(
            || {
                while let Ok(ev) = events_rx.try_recv() {
                    if let Event::Recall(r) = ev {
                        got = Some(r);
                    }
                }
                got.is_some()
            },
            Duration::from_secs(8),
        );
        assert!(received);
        assert!(matches!(got.unwrap().content, crate::model::RecalledContent::Text { ref text } if text == "会被撤回的一句话"));

        monitor.send(Command::Pause);
        assert!(wait_until(|| monitor.status().paused, Duration::from_secs(3)));
        drop(monitor);
    }
}
