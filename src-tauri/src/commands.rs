//! IPC commands exposed to the React front end.

use std::sync::{atomic::Ordering, Arc};

use qq_safe_anti_recall_core::{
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
    let paths = state.paths_snapshot();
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
    let app_root = state.paths_snapshot().root;
    let mut events = archive.list_recalls(&filter).map_err(cmd_err)?;
    for event in &mut events {
        qq_safe_anti_recall_core::media::reanchor_content(&app_root, &mut event.content);
    }
    Ok(events)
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
    let paths = state.paths_snapshot();
    config::save(&paths.config_file(), &next).map_err(cmd_err)?;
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
    if !state.silent_start {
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
    let paths = state.paths_snapshot();
    std::process::Command::new("explorer")
        .arg(&paths.root)
        .spawn()
        .map_err(cmd_err)?;
    Ok(())
}

/// Serve one preserved image as a data URL. Only our own media folder is
/// reachable, so a value taken from the database can never expose arbitrary files.
#[tauri::command]
pub fn media_data(state: State<'_, AppState>, path: String) -> CmdResult<String> {
    let paths = state.paths_snapshot();
    let file = qq_safe_anti_recall_core::media::resolve_preserved(&paths.root, &path)
        .ok_or_else(|| "图片不在保全目录内".to_string())?;
    let bytes = std::fs::read(&file).map_err(cmd_err)?;
    if bytes.len() > 20 * 1024 * 1024 {
        return Err("图片过大，无法在界面中显示".into());
    }
    let mime = qq_safe_anti_recall_core::media::image_mime(&file);
    Ok(format!("data:{mime};base64,{}", qq_safe_anti_recall_core::media::base64_encode(&bytes)))
}

#[tauri::command]
pub fn launcher_status(state: State<'_, AppState>) -> crate::launcher::LauncherStatus {
    crate::launcher::status(&state.paths_snapshot())
}

#[tauri::command]
pub fn install_launcher(state: State<'_, AppState>) -> CmdResult<crate::launcher::LauncherStatus> {
    crate::launcher::install_shortcut(&state.paths_snapshot())
}

#[tauri::command]
pub fn restore_launcher(state: State<'_, AppState>) -> CmdResult<crate::launcher::LauncherStatus> {
    crate::launcher::restore_shortcut(&state.paths_snapshot())
}

#[tauri::command]
pub fn launch_qq_now(state: State<'_, AppState>) -> CmdResult<String> {
    crate::launcher::launch_qq(&state.paths_snapshot())
}

/// Open a preserved attachment (video / pptx / markdown …) with its default
/// application. Only our own media folder is reachable.
#[tauri::command]
pub fn open_media_file(state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let paths = state.paths_snapshot();
    let file = qq_safe_anti_recall_core::media::resolve_preserved(&paths.root, &path)
        .ok_or_else(|| "附件不在保全目录内".to_string())?;
    std::process::Command::new("explorer")
        .arg(&file)
        .spawn()
        .map_err(cmd_err)?;
    Ok(())
}

/// Keep the title bar and the taskbar icon in step with the sidebar mark, which
/// changes colour with the system theme. Tauri only ever sets the small icon,
/// so the taskbar one is set here.
#[tauri::command]
pub fn set_window_icon(app: AppHandle<Wry>, dark: bool) -> CmdResult<()> {
    let bytes: &[u8] = if dark {
        include_bytes!("../icons/taskbar-dark.png")
    } else {
        include_bytes!("../icons/taskbar-light.png")
    };
    let icon = tauri::image::Image::from_bytes(bytes).map_err(cmd_err)?;
    for label in ["main", "toast"] {
        let Some(window) = app.get_webview_window(label) else { continue };
        let _ = window.set_icon(icon.clone());
        #[cfg(windows)]
        crate::winicon::set_taskbar_icon(&window, icon.rgba().to_vec(), icon.width(), icon.height())?;
    }
    Ok(())
}

/// Open the folder the exporter writes into, creating it if this is the first export.
#[tauri::command]
pub fn open_export_dir(state: State<'_, AppState>) -> CmdResult<()> {
    let dir = state.paths_snapshot().root.join("exports");
    std::fs::create_dir_all(&dir).map_err(cmd_err)?;
    std::process::Command::new("explorer")
        .arg(&dir)
        .spawn()
        .map_err(cmd_err)?;
    Ok(())
}

#[tauri::command]
pub fn save_diagnostics(state: State<'_, AppState>, text: String) -> CmdResult<String> {
    let stamp = qq_safe_anti_recall_core::poll::now_secs();
    let path = state.paths_snapshot().root.join(format!("diagnostics-{stamp}.json"));
    std::fs::write(&path, text).map_err(cmd_err)?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub fn get_data_dir(state: State<'_, AppState>) -> CmdResult<qq_safe_anti_recall_core::storage::DataDirInfo> {
    state.data_dir_info()
}

#[tauri::command]
pub async fn pick_folder(
    window: WebviewWindow<Wry>,
    title: Option<String>,
    initial_dir: Option<String>,
) -> CmdResult<Option<String>> {
    #[cfg(windows)]
    let owner_hwnd = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(windows))]
    let owner_hwnd: Option<isize> = {
        let _ = window;
        None
    };
    let title = title.unwrap_or_else(|| "选择文件夹".into());
    let initial = initial_dir.filter(|s| !s.trim().is_empty()).map(std::path::PathBuf::from);
    tauri::async_runtime::spawn_blocking(move || crate::folder_picker::pick_folder(owner_hwnd, &title, initial))
        .await
        .map_err(cmd_err)?
        .map(|opt| opt.map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn set_data_dir(
    app: AppHandle<Wry>,
    path: Option<String>,
) -> CmdResult<qq_safe_anti_recall_core::storage::DataDirInfo> {
    let target = path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<AppState>();
        state.relocate_data_dir(&handle, target)
    })
    .await
    .map_err(cmd_err)?
}

/// One conversation the user may restrict recording to.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub account: String,
    pub kind: qq_safe_anti_recall_core::model::SessionKind,
    pub session_id: String,
    /// `g:<group>` / `p:<qq>` — what `Settings.recordSessions` stores.
    pub key: String,
    /// QQ number of the other party in a private chat; null for a group.
    pub number: Option<String>,
    pub name: Option<String>,
    pub aliases: Vec<String>,
    pub last_at: Option<i64>,
    pub rows: i64,
}

/// Conversations of every monitored account, most recent first, so the settings
/// page can offer "only record these people and groups".
///
/// Runs off the UI thread and reports progress: reading the conversation list
/// walks the whole snapshot, which would otherwise freeze the window.
#[tauri::command]
pub async fn list_sessions(app: AppHandle<Wry>, state: State<'_, AppState>) -> CmdResult<Vec<SessionView>> {
    let settings = state.settings_snapshot();
    let paths = state.paths_snapshot();
    let credentials = setup::load_credentials(&paths);
    tauri::async_runtime::spawn_blocking(move || {
        let mut out: Vec<SessionView> = Vec::new();
        for account in setup::enabled_accounts(&settings) {
            let Some(credential) = credentials.get(&account.account) else { continue };
            let snapshot = paths.snapshot_db(&account.account);
            if !snapshot.db.is_file() {
                continue;
            }
            let report = |progress: qq_safe_anti_recall_core::sessions::SessionProgress| {
                let _ = app.emit("sessions:progress", &progress);
            };
            // An unreadable snapshot only means "no list right now", never an
            // error that would break the page.
            let Ok(sessions) = qq_safe_anti_recall_core::sessions::list_sessions_with(&snapshot.db, credential, report) else { continue };
            for session in sessions {
                out.push(SessionView {
                    account: qq_safe_anti_recall_core::model::mask_id(&account.account),
                    kind: session.kind,
                    session_id: session.session_id,
                    key: session.key,
                    number: Some(session.number).filter(|n| !n.is_empty()),
                    name: session.name,
                    aliases: session.aliases,
                    last_at: session.last_at,
                    rows: session.rows,
                });
            }
        }
        out.sort_by(|a, b| b.last_at.unwrap_or(0).cmp(&a.last_at.unwrap_or(0)).then_with(|| b.rows.cmp(&a.rows)));
        out.truncate(1_000);
        Ok(out)
    })
    .await
    .map_err(cmd_err)?
}
