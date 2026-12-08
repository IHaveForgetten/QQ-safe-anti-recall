//! Tauri shell for QQ-safe-anti-recall: plugins, tray, windows, events and IPC commands.

mod chat;
mod commands;
mod diagnostics;
mod export;
mod folder_picker;
mod launcher;
mod state;
mod toast_window;
mod tray;
#[cfg(windows)]
mod winicon;

use state::AppState;
use tauri::{Manager, WindowEvent};

pub fn run() {
    let autostarted = std::env::args().any(|arg| arg == "--autostart");
    // A QQ shortcut pointing here passes --launch-qq: start QQ, stay in the
    // tray, and close together with it.
    let launcher_mode = launcher::is_launcher_mode();
    let silent_start = autostarted || launcher_mode;
    let paths = qq_safe_anti_recall_core::paths::AppPaths::system().expect("app data directory");
    let settings = qq_safe_anti_recall_core::config::load(&paths.config_file());
    let (state_paths, state_settings) = (paths.clone(), settings.clone());

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|arg| arg == launcher::LAUNCH_FLAG) {
                // The user clicked the QQ shortcut: start QQ and stay in the
                // tray rather than stealing focus with our own window.
                launcher::activate(app);
            } else {
                // A normal second launch just brings the existing window back.
                tray::show_main(app);
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let (state, events_rx) = AppState::new(state_paths, state_settings, silent_start)?;
            app.manage(state);
            if let Some(managed) = app.try_state::<AppState>() {
                managed.start_bridge(app.handle().clone(), events_rx);
            }
            tray::create(app.handle())?;
            // The window starts hidden in the config. A login-item launch and a
            // QQ-shortcut launch both stay in the tray until the icon is clicked.
            if !silent_start {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                }
            }
            if launcher_mode {
                launcher::activate(app.handle());
            }
            // Always watching: the "exit with QQ" setting can be enabled later.
            launcher::start_exit_watch(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    let minimize = window
                        .try_state::<AppState>()
                        .map(|state| state.settings_snapshot().minimize_to_tray)
                        .unwrap_or(true);
                    if minimize {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::start_monitor,
            commands::pause_monitor,
            commands::resume_monitor,
            commands::scan_key,
            commands::cancel_scan,
            commands::list_recalls,
            commands::mark_read,
            commands::delete_recall,
            commands::clear_archive,
            commands::get_settings,
            commands::update_settings,
            commands::set_phase,
            commands::focus_recall,
            commands::dismiss_toast,
            commands::take_toast,
            export::export_recalls,
            export::export_chat,
            commands::open_data_dir,
            commands::get_data_dir,
            commands::pick_folder,
            commands::set_data_dir,
            commands::open_export_dir,
            commands::media_data,
            commands::open_media_file,
            commands::list_sessions,
            commands::set_window_icon,
            commands::launcher_status,
            commands::install_launcher,
            commands::restore_launcher,
            commands::launch_qq_now,
            commands::save_diagnostics,
            diagnostics::get_diagnostics,
        ])
        .run(tauri::generate_context!())
        .expect("QQ-safe-anti-recall failed to start");
}
