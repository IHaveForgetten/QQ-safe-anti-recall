//! IPC commands exposed to the React front end.

use std::sync::{atomic::Ordering, Arc};

use qqplus_core::{
    archive::RecallFilter,
    config,
    model::{AppStatus, RecallEvent, Settings},
    monitor::Command,
    setup::{self, ScanReport},
};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, Size, State, WebviewWindow, Wry};

use crate::state::{cmd_err, AppState, CmdResult};

/// Progress of the one-shot key scan, in the shape the UI expects.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanProgressEvent {
    bytes_done: u64,
    bytes_total: u64,
    process_index: usize,
    process_count: usize,
}

#[tauri::command]
pub fn get_status(state: State<'_, AppState>) -> AppStatus {
    state.status()
}

#[tauri::command]
pub fn start_monitor(state: State<'_, AppState>) {
    state.send(Command::Resume);
}

#[tauri::command]
pub fn pause_monitor(state: State<'_, AppState>) {
    state.send(Command::Pause);
}

#[tauri::command]
pub fn resume_monitor(state: State<'_, AppState>) {
    state.send(Command::Resume);
}

/// Extract keys from QQ's memory once. Runs off the UI thread; progress is
/// emitted as `scan:progress` while it works.
#[tauri::command]
pub async fn scan_key(app: AppHandle<Wry>, state: State<'_, AppState>) -> CmdResult<ScanReport> {
    if !state.begin_scan() {
        return Err("已经有一个密钥提取任务在运行".into());
    }
    state.scan_cancel.store(false, Ordering::SeqCst);
    let paths = state.paths.clone();
    let settings = state.settings_snapshot();
    let cancel = Arc::clone(&state.scan_cancel);
    let report = tauri::async_runtime::spawn_blocking(move || {
        setup::scan_and_store(&paths, &settings, &cancel, |p| {
            let _ = app.emit(
                "scan:progress",
                ScanProgressEvent {
                    bytes_done: p.bytes_done,
                    bytes_total: p.bytes_total,
                    process_index: p.process_index,
                    process_count: p.process_count,
                },
            );
        })
    })
    .await;
    state.end_scan();
    let report = report.map_err(cmd_err)?.map_err(cmd_err)?;
    // The monitor keeps its account list and credentials in memory; tell it to
    // pick up the keys that were just stored.
    state.send(Command::Reload);
    Ok(report)
}

#[tauri::command]
pub fn cancel_scan(state: State<'_, AppState>) {
    state.scan_cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub fn list_recalls(state: State<'_, AppState>, filter: RecallFilter) -> CmdResult<Vec<RecallEvent>> {
    let archive = state.archive().map_err(cmd_err)?;
    archive.list_recalls(&filter).map_err(cmd_err)
}

#[tauri::command]
pub fn mark_read(state: State<'_, AppState>, ids: Vec<i64>, read: bool) -> CmdResult<usize> {
    let archive = state.archive().map_err(cmd_err)?;
    archive.mark_read(&ids, read).map_err(cmd_err)
}

#[tauri::command]
pub fn delete_recall(state: State<'_, AppState>, id: i64) -> CmdResult<bool> {
    let archive = state.archive().map_err(cmd_err)?;
    archive.delete_recall(id).map_err(cmd_err)
}

#[tauri::command]
pub fn clear_archive(state: State<'_, AppState>) -> CmdResult<()> {
    let archive = state.archive().map_err(cmd_err)?;
    archive.clear().map_err(cmd_err)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings_snapshot()
}

#[tauri::command]
pub fn update_settings(app: AppHandle<Wry>, state: State<'_, AppState>, settings: Settings) -> CmdResult<Settings> {
    let next = settings.normalized();
    config::save(&state.paths.config_file(), &next).map_err(cmd_err)?;
    if let Ok(mut slot) = state.settings.lock() {
        *slot = next.clone();
    }
    state.send(Command::ApplySettings(next.clone()));
    // Autostart writes only the current user's login item.
    use tauri_plugin_autostart::ManagerExt;
    let autostart = app.autolaunch();
    let changed = if next.autostart { autostart.enable() } else { autostart.disable() };
    if let Err(e) = changed {
        tracing::warn!(error = %e, "autostart setting could not be applied");
    }
    Ok(next)
}

/// Resize and show the main window for the wizard (720×520) or the app (960×640).
#[tauri::command]
pub fn set_phase(app: AppHandle<Wry>, state: State<'_, AppState>, phase: String) -> CmdResult<()> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    let (width, height) = if phase == "wizard" { (720.0, 520.0) } else { (960.0, 640.0) };
    window
        .set_size(Size::Logical(LogicalSize { width, height }))
        .map_err(cmd_err)?;
    let _ = window.center();
    // A login-item launch stays in the tray until the tray icon is clicked.
    if !state.autostarted {
        let _ = window.show();
    }
    Ok(())
}

/// Called when a reminder card is clicked: bring up the timeline at that record.
#[tauri::command]
pub fn focus_recall(app: AppHandle<Wry>, id: i64) -> CmdResult<()> {
    crate::tray::show_main(&app);
    let _ = app.emit_to("main", "focus:recall", id);
    Ok(())
}

/// Called by the reminder window once its last card has gone.
#[tauri::command]
pub fn dismiss_toast(window: WebviewWindow<Wry>) {
    crate::toast_window::hide(&window);
}

/// Deliver notifications that arrived before the reminder WebView was ready.
#[tauri::command]
pub fn take_toast() -> Vec<crate::toast_window::ToastPayload> {
    crate::toast_window::take_pending()
}

#[tauri::command]
pub fn open_data_dir(state: State<'_, AppState>) -> CmdResult<()> {
    std::process::Command::new("explorer")
        .arg(&state.paths.root)
        .spawn()
        .map_err(cmd_err)?;
    Ok(())
}

#[tauri::command]
pub fn save_diagnostics(state: State<'_, AppState>, text: String) -> CmdResult<String> {
    let stamp = qqplus_core::poll::now_secs();
    let path = state.paths.root.join(format!("diagnostics-{stamp}.json"));
    std::fs::write(&path, text).map_err(cmd_err)?;
    Ok(path.display().to_string())
}
