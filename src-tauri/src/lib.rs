//! Tauri shell for QQ-plus: plugins, tray, windows, events and IPC commands.

mod commands;
mod diagnostics;
mod state;
mod toast_window;
mod tray;

use state::AppState;
use tauri::{Manager, WindowEvent};

pub fn run() {
    let autostarted = std::env::args().any(|arg| arg == "--autostart");
    let paths = qqplus_core::paths::AppPaths::system().expect("app data directory");
    let settings = qqplus_core::config::load(&paths.config_file());
    let (state_paths, state_settings) = (paths.clone(), settings.clone());

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // A second launch just brings the existing window back.
            tray::show_main(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let (state, events_rx) = AppState::new(state_paths, state_settings, autostarted)?;
            app.manage(state);
            if let Some(managed) = app.try_state::<AppState>() {
                managed.start_bridge(app.handle().clone(), events_rx);
            }
            tray::create(app.handle())?;
            // The window starts hidden in the config; a login-item launch keeps
            // it that way and stays in the tray until the icon is clicked.
            if !autostarted {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                }
            }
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
            commands::open_data_dir,
            commands::save_diagnostics,
            diagnostics::get_diagnostics,
        ])
        .run(tauri::generate_context!())
        .expect("QQ-plus failed to start");
}
