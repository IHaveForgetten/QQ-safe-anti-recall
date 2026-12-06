//! The frameless reminder window shown near the tray.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use qq_safe_anti_recall_core::model::RecallEvent;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, Position, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, Wry,
};

const TOAST_LABEL: &str = "toast";
/// Enough room for three stacked cards; the unused area is transparent.
const WIDTH: f64 = 360.0;
const HEIGHT: f64 = 390.0;
const MARGIN: f64 = 20.0;
/// Cards live for six seconds; hide the window a little later even if the
/// front end never reports back (e.g. its WebView failed to load).
const MAX_VISIBLE_SECS: u64 = 9;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToastPayload {
    event: RecallEvent,
    show_text: bool,
}

/// Notifications that arrived while the reminder WebView was still loading.
/// Emitting to a just-created window loses the event, which used to leave an
/// empty, permanently visible, always-on-top window. The front end drains
/// this queue as soon as it mounts.
fn pending() -> &'static Mutex<Vec<ToastPayload>> {
    static PENDING: OnceLock<Mutex<Vec<ToastPayload>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(Vec::new()))
}

/// Only the most recent `show` is allowed to auto-hide the window.
static SHOW_SEQ: AtomicU64 = AtomicU64::new(0);

/// Take everything queued for a freshly created reminder window.
pub fn take_pending() -> Vec<ToastPayload> {
    pending()
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Show (or reuse) the reminder window and hand it the new card.
pub fn show(app: &AppHandle<Wry>, recall: &RecallEvent, show_text: bool) {
    let payload = ToastPayload { event: recall.clone(), show_text };
    let is_new = app.get_webview_window(TOAST_LABEL).is_none();
    if is_new {
        if let Ok(mut q) = pending().lock() {
            q.push(payload.clone());
        }
    }

    let window = match app.get_webview_window(TOAST_LABEL) {
        Some(existing) => existing,
        None => match create(app) {
            Some(created) => created,
            None => return,
        },
    };
    place(app, &window);
    // Tauri's undecorated windows default to a shadow that draws a 1px white
    // border on Windows. Keep the edge perfectly clean.
    let _ = window.set_shadow(false);
    let _ = window.show();

    // A freshly created WebView has not registered its listener yet; the card
    // is delivered by `take_pending` from the front end instead.
    if !is_new {
        let _ = app.emit_to(TOAST_LABEL, "toast:show", payload);
    }

    // Last-resort cleanup: no blank window may stay on screen forever.
    let seq = SHOW_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(MAX_VISIBLE_SECS));
        if SHOW_SEQ.load(Ordering::SeqCst) == seq {
            if let Some(w) = app.get_webview_window(TOAST_LABEL) {
                let _ = w.hide();
            }
        }
    });
}

/// Hide the reminder window once its last card has gone.
pub fn hide(window: &WebviewWindow<Wry>) {
    let _ = window.hide();
}

fn create(app: &AppHandle<Wry>) -> Option<WebviewWindow<Wry>> {
    match WebviewWindowBuilder::new(app, TOAST_LABEL, WebviewUrl::App("index.html?window=toast".into()))
        .title("QQ-safe-anti-recall 提醒")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .visible(false)
        .build()
    {
        Ok(window) => Some(window),
        Err(e) => {
            tracing::error!(error = %e, "failed to create the reminder window");
            None
        }
    }
}

/// Bottom-right of the primary monitor's work area.
///
/// `set_position` with `Position::Physical` needs physical pixels, while
/// `inner_size` takes logical pixels — mixing the two used to place the window
/// away from the corner on scaled displays. Recomputed on every show so a
/// monitor change is picked up too.
fn place(app: &AppHandle<Wry>, window: &WebviewWindow<Wry>) {
    let Some(monitor) = app.primary_monitor().ok().flatten() else {
        return;
    };
    let scale = monitor.scale_factor();
    let origin = monitor.position();
    let size = monitor.size();
    let width = (WIDTH * scale) as i32;
    let height = (HEIGHT * scale) as i32;
    let margin = (MARGIN * scale) as i32;
    let x = origin.x + size.width as i32 - width - margin;
    let y = origin.y + size.height as i32 - height - margin;
    let _ = window.set_position(Position::Physical(PhysicalPosition::new(x, y)));
}
