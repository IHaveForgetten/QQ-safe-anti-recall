//! Shared application state, and the bridge from core events to Tauri events.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{channel, Receiver},
    Arc, Mutex,
};

use qq_safe_anti_recall_core::{
    archive::Archive,
    error::CoreResult,
    model::{AppStatus, Settings},
    monitor::{Command, Event, Monitor},
    paths::AppPaths,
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
    pub paths: AppPaths,
    monitor: Mutex<Monitor>,
    pub settings: Arc<Mutex<Settings>>,
    pub stats: Arc<Mutex<RuntimeStats>>,
    /// Set when the user cancels a running key scan.
    pub scan_cancel: Arc<AtomicBool>,
    pub scanning: Arc<AtomicBool>,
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
            paths,
            monitor: Mutex::new(monitor),
            settings: Arc::new(Mutex::new(settings)),
            stats: Arc::new(Mutex::new(RuntimeStats::default())),
            scan_cancel: Arc::new(AtomicBool::new(false)),
            scanning: Arc::new(AtomicBool::new(false)),
            silent_start,
            _log_guard: Mutex::new(guard),
        };
        Ok((state, events_rx))
    }

    pub fn status(&self) -> AppStatus {
        self.monitor
            .lock()
            .map(|m| m.status())
            .unwrap_or_else(|p| p.into_inner().status())
    }

    pub fn send(&self, command: Command) {
        if let Ok(monitor) = self.monitor.lock() {
            monitor.send(command);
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
        Archive::open_with_store(&self.paths.archive_db(), &self.paths.secrets())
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
