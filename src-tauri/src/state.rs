//! Shared application state, and the bridge from core events to Tauri events.

use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{channel, Receiver},
    Arc, Mutex, RwLock,
};

use qq_safe_anti_recall_core::{
    archive::Archive,
    error::CoreResult,
    model::{AppStatus, MonitorState, Settings},
    monitor::{Command, Event, Monitor},
    paths::AppPaths,
    storage::{self, DataDirInfo},
};
use tauri::{AppHandle, Emitter, Wry};

use crate::{toast_window, tray};

/// IPC commands report errors as strings so the UI can show them directly.
pub type CmdResult<T> = std::result::Result<T, String>;

pub fn cmd_err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStats {
    pub polls: u64,
    pub full_copies: u64,
}

pub struct AppState {
    paths: RwLock<AppPaths>,
    monitor: Mutex<Option<Monitor>>,
    pub settings: Arc<Mutex<Settings>>,
    pub stats: Arc<Mutex<RuntimeStats>>,
    /// Set when the user cancels a running key scan.
    pub scan_cancel: Arc<AtomicBool>,
    pub scanning: Arc<AtomicBool>,
    /// Serializes data-directory relocations.
    migrate_lock: Mutex<()>,
    /// Started silently (login item or QQ launcher): stay in the tray.
    pub silent_start: bool,
    /// Kept for the process lifetime; dropping it would stop file logging.
    _log_guard: Mutex<tracing_appender::non_blocking::WorkerGuard>,
}

impl AppState {
    pub fn new(paths: AppPaths, settings: Settings, silent_start: bool) -> CoreResult<(Self, Receiver<Event>)> {
        paths.ensure_dirs()?;
        let guard = qq_safe_anti_recall_core::monitor::init_logging(&paths.logs_dir())?;
        let (events_tx, events_rx) = channel();
        let monitor = Monitor::start(paths.clone(), settings.clone(), events_tx)?;
        let state = Self {
            paths: RwLock::new(paths),
            monitor: Mutex::new(Some(monitor)),
            settings: Arc::new(Mutex::new(settings)),
            stats: Arc::new(Mutex::new(RuntimeStats::default())),
            scan_cancel: Arc::new(AtomicBool::new(false)),
            scanning: Arc::new(AtomicBool::new(false)),
            migrate_lock: Mutex::new(()),
            silent_start,
            _log_guard: Mutex::new(guard),
        };
        Ok((state, events_rx))
    }

    pub fn paths_snapshot(&self) -> AppPaths {
        self.paths
            .read()
            .map(|p| p.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub fn status(&self) -> AppStatus {
        self.monitor
            .lock()
            .map(|m| m.as_ref().map(Monitor::status))
            .unwrap_or_else(|p| p.into_inner().as_ref().map(Monitor::status))
            .unwrap_or_else(|| AppStatus::minimal(MonitorState::Idle, "正在迁移数据目录…"))
    }

    pub fn send(&self, command: Command) {
        if let Ok(monitor) = self.monitor.lock() {
            if let Some(m) = monitor.as_ref() {
                m.send(command);
            }
        }
    }

    pub fn settings_snapshot(&self) -> Settings {
        self.settings
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    pub fn stats_snapshot(&self) -> RuntimeStats {
        self.stats
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    /// A separate connection for UI reads and writes; the monitor owns one too,
    /// and the archive is in WAL mode, so they can work at the same time.
    pub fn archive(&self) -> CoreResult<Archive> {
        let paths = self.paths_snapshot();
        Archive::open_with_store(&paths.archive_db(), &paths.secrets())
    }

    pub fn data_dir_info(&self) -> CmdResult<DataDirInfo> {
        let default_root = AppPaths::default_root().map_err(cmd_err)?;
        let current = self.paths_snapshot();
        Ok(DataDirInfo::from_roots(&default_root, &current.root))
    }

    /// Stop the monitor, migrate all whitelisted data into `target` (or back to
    /// the default AppData folder when `None`), switch `AppPaths`, and restart.
    pub fn relocate_data_dir(&self, app: &AppHandle<Wry>, target: Option<PathBuf>) -> CmdResult<DataDirInfo> {
        let _migrate_guard = self.migrate_lock.lock().map_err(|_| "存储位置迁移锁定失败".to_string())?;
        if self.scanning.load(Ordering::SeqCst) {
            return Err("请等待密钥扫描结束后再修改存储位置".into());
        }

        let default_root = AppPaths::default_root().map_err(cmd_err)?;
        let current_paths = self.paths_snapshot();
        let target_root = target.unwrap_or_else(|| default_root.clone());
        let target_norm = storage::validate_relocation(&current_paths.root, &target_root).map_err(cmd_err)?;
        let was_paused = self.status().paused;

        // Join and drop the current monitor before moving `archive.db` so no handle
        // or background writer remains active. Dropping its `events_tx` also lets
        // the old bridge thread exit cleanly.
        let old_monitor = self.monitor.lock().map_err(|_| "监控状态锁异常".to_string())?.take();
        drop(old_monitor);

        let result = storage::relocate_data_dir(&default_root, &current_paths.root, &target_norm);
        let settings = self.settings_snapshot();
        let restart = |paths_to_use: AppPaths| -> CmdResult<()> {
            let (tx, rx) = channel();
            let next = Monitor::start(paths_to_use, settings.clone(), tx).map_err(cmd_err)?;
            if was_paused {
                next.send(Command::Pause);
            }
            let status = next.status();
            *self.monitor.lock().map_err(|_| "监控状态锁异常".to_string())? = Some(next);
            self.start_bridge(app.clone(), rx);
            tray::set_tooltip(app, &status);
            let _ = app.emit("status:changed", &status);
            Ok(())
        };

        match result {
            Ok(info) => {
                let next_paths = AppPaths::new(&target_norm);
                *self.paths.write().map_err(|_| "路径配置锁异常".to_string())? = next_paths.clone();
                restart(next_paths)?;
                Ok(info)
            }
            Err(err) => {
                if let Err(restart_err) = restart(current_paths) {
                    tracing::error!(error = %restart_err, "failed to restart monitor after migration failure");
                }
                Err(cmd_err(err))
            }
        }
    }

    /// Install the core-event listener. Called once, after the state is managed
    /// by Tauri, so the bridge thread can reach it from the app handle.
    pub fn start_bridge(&self, app: AppHandle<Wry>, rx: Receiver<Event>) {
        let settings = Arc::clone(&self.settings);
        let stats = Arc::clone(&self.stats);
        let handle = std::thread::Builder::new().name("qq-safe-anti-recall-events".into()).spawn(move || {
            for event in rx {
                match event {
                    Event::Status(status) => {
                        tray::set_tooltip(&app, &status);
                        let _ = app.emit("status:changed", &status);
                    }
                    Event::Poll(poll) => {
                        if let Ok(mut s) = stats.lock() {
                            s.polls += 1;
                            if poll.full_copy {
                                s.full_copies += 1;
                            }
                        }
                        tracing::debug!(elapsed_ms = poll.elapsed_ms, full_copy = poll.full_copy, "poll finished");
                    }
                    Event::Recall(recall) => {
                        let _ = app.emit("recall:new", &recall);
                        let settings = settings.lock().map(|s| s.clone()).unwrap_or_default();
                        let quiet = settings.is_quiet_now(minute_of_day());
                        if settings.notify && !quiet {
                            toast_window::show(&app, &recall, settings.notify_show_text);
                        }
                    }
                }
            }
        });
        if let Err(e) = handle {
            tracing::error!(error = %e, "failed to start the event bridge");
        }
    }

    pub fn begin_scan(&self) -> bool {
        self.scanning
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn end_scan(&self) {
        self.scanning.store(false, Ordering::SeqCst);
    }
}

fn minute_of_day() -> u32 {
    use chrono::Timelike;
    let now = chrono::Local::now().time();
    now.hour() * 60 + now.minute()
}
