import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { getBackend } from "../lib/bridge";
import {
  DEFAULT_SETTINGS,
  DEFAULT_STATUS,
  type AppStatus,
  type Backend,
  type RecallEvent,
  type ScanProgressView,
  type Settings,
} from "../lib/api";

export type Phase = "wizard" | "main";

const SETUP_DONE_KEY = "qq-safe-anti-recall.setupDone";
/** The key used before the project was renamed; read once so existing users keep their state. */
const LEGACY_SETUP_DONE_KEY = "qqplus.setupDone";

export function readStoredPhase(): Phase {
  try {
    if (window.localStorage.getItem(SETUP_DONE_KEY) === "1") return "main";
    if (window.localStorage.getItem(LEGACY_SETUP_DONE_KEY) === "1") {
      window.localStorage.setItem(SETUP_DONE_KEY, "1");
      window.localStorage.removeItem(LEGACY_SETUP_DONE_KEY);
      return "main";
    }
    return "wizard";
  } catch {
    return "wizard";
  }
}

export interface AppContextValue {
  backend: Backend;
  status: AppStatus;
  settings: Settings;
  phase: Phase;
  scanning: ScanProgressView | null;
  /** Bumped on every `recall:new`, so lists know to refetch. */
  recallVersion: number;
  focusedRecallId: number | null;
  finishSetup(): Promise<void>;
  reopenSetup(): void;
  updateSettings(patch: Partial<Settings>): Promise<Settings>;
  toggleMonitoring(): Promise<void>;
  requestFocus(id: number | null): void;
  onRecall(callback: (event: RecallEvent) => void): () => void;
}

const AppContext = createContext<AppContextValue | null>(null);

export function AppProvider({ children }: { children: ReactNode }) {
  const backend = useMemo(() => getBackend(), []);
  const [status, setStatus] = useState<AppStatus>(DEFAULT_STATUS);
  const [settings, setSettings] = useState<Settings>(DEFAULT_SETTINGS);
  const settingsRef = useRef<Settings>(DEFAULT_SETTINGS);
  const [phase, setPhaseState] = useState<Phase>(() => readStoredPhase());
  const [scanning, setScanning] = useState<ScanProgressView | null>(null);
  const [recallVersion, setRecallVersion] = useState(0);
  const [focusedRecallId, setFocusedRecallId] = useState<number | null>(null);
  const recallListeners = useRef(new Set<(event: RecallEvent) => void>());

  useEffect(() => {
    let active = true;
    backend.getStatus().then(
      (next) => active && setStatus(next),
      (error) => console.error("读取状态失败", error),
    );
    backend.getSettings().then(
      (next) => {
        if (!active) return;
        settingsRef.current = next;
        setSettings(next);
      },
      (error) => console.error("读取设置失败", error),
    );
    const offs = [
      backend.onStatus(setStatus),
      backend.onScanProgress(setScanning),
      backend.onRecall((event) => {
        setRecallVersion((v) => v + 1);
        setStatus((s) => ({ ...s, unreadRecalls: s.unreadRecalls + 1 }));
        recallListeners.current.forEach((cb) => cb(event));
      }),
      backend.onFocusRecall((id) => {
        setFocusedRecallId(id);
        // The page switch lives in App.tsx; a DOM event keeps the two decoupled.
        window.dispatchEvent(new CustomEvent("qq-safe-anti-recall:navigate", { detail: "timeline" }));
      }),
    ];
    backend.setPhase(phase).catch((error) => console.error("调整窗口失败", error));
    return () => {
      active = false;
      offs.forEach((off) => off());
    };
    // The backend and the phase at mount are all this effect depends on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [backend]);

  const setPhase = useCallback(
    (next: Phase) => {
      setPhaseState(next);
      backend.setPhase(next).catch((error) => console.error("调整窗口失败", error));
    },
    [backend],
  );

  const finishSetup = useCallback(async () => {
    window.localStorage.setItem(SETUP_DONE_KEY, "1");
    setPhase("main");
  }, [setPhase]);

  const reopenSetup = useCallback(() => {
    window.localStorage.removeItem(SETUP_DONE_KEY);
    setPhase("wizard");
  }, [setPhase]);

  const updateSettings = useCallback(
    async (patch: Partial<Settings>) => {
      const merged = { ...settingsRef.current, ...patch };
      settingsRef.current = merged;
      const next = await backend.updateSettings(merged);
      settingsRef.current = next;
      setSettings(next);
      return next;
    },
    [backend],
  );

  const toggleMonitoring = useCallback(async () => {
    if (status.paused) await backend.resumeMonitor();
    else await backend.pauseMonitor();
  }, [backend, status.paused]);

  const onRecall = useCallback((callback: (event: RecallEvent) => void) => {
    recallListeners.current.add(callback);
    return () => {
      recallListeners.current.delete(callback);
    };
  }, []);

  const value = useMemo<AppContextValue>(
    () => ({
      backend,
      status,
      settings,
      phase,
      scanning,
      recallVersion,
      focusedRecallId,
      finishSetup,
      reopenSetup,
      updateSettings,
      toggleMonitoring,
      requestFocus: setFocusedRecallId,
      onRecall,
    }),
    [
      backend,
      status,
      settings,
      phase,
      scanning,
      recallVersion,
      focusedRecallId,
      finishSetup,
      reopenSetup,
      updateSettings,
      toggleMonitoring,
      onRecall,
    ],
  );

  return <AppContext.Provider value={value}>{children}</AppContext.Provider>;
}

export function useApp(): AppContextValue {
  const context = useContext(AppContext);
  if (!context) throw new Error("useApp 必须在 AppProvider 内使用");
  return context;
}
