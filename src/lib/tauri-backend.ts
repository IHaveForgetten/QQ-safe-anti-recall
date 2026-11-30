import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Backend } from "./api";

function subscribe<T>(name: string, callback: (payload: T) => void): () => void {
  let unlisten: UnlistenFn | null = null;
  let cancelled = false;
  listen<T>(name, (event) => callback(event.payload))
    .then((stop) => {
      // Unsubscribed before registration finished: do not leak the listener.
      if (cancelled) stop();
      else unlisten = stop;
    })
    .catch((error) => console.error(`无法订阅事件 ${name}`, error));
  return () => {
    cancelled = true;
    unlisten?.();
    unlisten = null;
  };
}

/** Talks to the Rust shell over Tauri IPC. */
export function createTauriBackend(): Backend {
  return {
    getStatus: () => invoke("get_status"),
    startMonitor: () => invoke("start_monitor"),
    pauseMonitor: () => invoke("pause_monitor"),
    resumeMonitor: () => invoke("resume_monitor"),
    scanKey: () => invoke("scan_key"),
    listRecalls: (filter) => invoke("list_recalls", { filter }),
    markRead: (ids, read) => invoke("mark_read", { ids, read }),
    deleteRecall: (id) => invoke("delete_recall", { id }),
    getSettings: () => invoke("get_settings"),
    updateSettings: (settings) => invoke("update_settings", { settings }),
    clearArchive: () => invoke("clear_archive"),
    getDiagnostics: () => invoke("get_diagnostics"),
    saveDiagnostics: (text) => invoke("save_diagnostics", { text }),
    openDataDir: () => invoke("open_data_dir"),
    setPhase: (phase) => invoke("set_phase", { phase }),
    focusRecall: (id) => invoke("focus_recall", { id }),
    dismissToast: () => invoke("dismiss_toast"),
    takeToast: () => invoke("take_toast"),
    onRecall: (callback) => subscribe("recall:new", callback),
    onToast: (callback) => subscribe("toast:show", callback),
    onFocusRecall: (callback) => subscribe("focus:recall", callback),
    onStatus: (callback) => subscribe("status:changed", callback),
    onScanProgress: (callback) => subscribe("scan:progress", callback),
  };
}
