/**
 * Picks the backend for the current environment: Tauri IPC inside the app,
 * an in-memory imitation in a plain browser so the UI can be reviewed and
 * exercised without QQ.
 */

import { createTauriBackend } from "./tauri-backend";
import { isTauri } from "./utils";
import { SAMPLE_ACCOUNT, SAMPLE_SETTINGS, now, sampleDiagnostics, sampleRecalls, sampleStatus } from "./sample-data";
import type {
  AppStatus,
  Backend,
  Diagnostics,
  RecallEvent,
  RecallFilter,
  ScanProgressView,
  ScanReport,
  Settings,
} from "./api";

type Listener<T> = (payload: T) => void;

/** In-memory backend for browsers, with hooks for scripted checks. */
export interface MockBackend extends Backend {
  /** Pretend QQ just reported a revoke. */
  emitRecall(event: RecallEvent): void;
  /** Go back to the first-run wizard. */
  resetSetup(): void;
}

export function createMockBackend(): MockBackend {
  const recallListeners = new Set<Listener<RecallEvent>>();
  const statusListeners = new Set<Listener<AppStatus>>();
  const scanListeners = new Set<Listener<ScanProgressView>>();
  const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

  let recalls = sampleRecalls();
  let settings: Settings = { ...SAMPLE_SETTINGS };
  let setupDone = !new URLSearchParams(window.location.search).has("setup");
  let status: AppStatus = sampleStatus(setupDone);

  const emitStatus = () => {
    status = { ...status, unreadRecalls: recalls.filter((r) => !r.read).length };
    statusListeners.forEach((cb) => cb(status));
  };
  const subscribe = <T>(set: Set<Listener<T>>, cb: Listener<T>) => {
    set.add(cb);
    return () => {
      set.delete(cb);
    };
  };

  return {
    getStatus: async () => status,
    startMonitor: async () => {
      status = { ...status, state: "monitoring", message: "1 个账号监控中", paused: false };
      emitStatus();
    },
    pauseMonitor: async () => {
      status = { ...status, state: "paused", message: "监控已暂停", paused: true };
      emitStatus();
    },
    resumeMonitor: async () => {
      status = { ...status, state: "monitoring", message: "1 个账号监控中", paused: false };
      emitStatus();
    },
    scanKey: async () => {
      const bytesTotal = 1_324_567_000;
      const steps = 14;
      for (let i = 0; i <= steps; i++) {
        const progress = { bytesDone: Math.round((bytesTotal * i) / steps), bytesTotal, processIndex: 3, processCount: 8 };
        status = { ...status, scanning: progress };
        scanListeners.forEach((cb) => cb(progress));
        await sleep(110);
      }
      setupDone = true;
      status = {
        ...status,
        scanning: null,
        state: "monitoring",
        message: "1 个账号监控中",
        accounts: status.accounts.map((a) => ({ ...a, hasKey: true, lastVerifiedAt: now() })),
      };
      emitStatus();
      return {
        accounts: [{ account: SAMPLE_ACCOUNT.account, masked: SAMPLE_ACCOUNT.masked, outcome: "verified", form: "raw_key_salt_sha1", detail: null }],
        processesScanned: 8,
        bytesScanned: bytesTotal,
        elapsedMs: steps * 110,
        cancelled: false,
        scanErrors: [],
      } satisfies ScanReport;
    },
    listRecalls: async (filter: RecallFilter) => {
      const q = filter.query?.trim().toLowerCase();
      const hay = (r: RecallEvent) =>
        [r.sessionName ?? r.sessionId, r.senderName ?? "", r.tipText ?? "", JSON.stringify(r.content)].join(" ").toLowerCase();
      return recalls
        .filter((r) => (filter.kind ? r.sessionKind === filter.kind : true))
        .filter((r) => (filter.unreadOnly ? !r.read : true))
        .filter((r) => (filter.sessionId ? r.sessionId === filter.sessionId : true))
        .filter((r) => (q ? hay(r).includes(q) : true))
        .sort((a, b) => b.recalledAt - a.recalledAt)
        .slice(filter.offset ?? 0, (filter.offset ?? 0) + (filter.limit ?? 200));
    },
    markRead: async (ids, read) => {
      recalls = recalls.map((r) => (ids.includes(r.id) ? { ...r, read } : r));
      emitStatus();
      return ids.length;
    },
    deleteRecall: async (id) => {
      const before = recalls.length;
      recalls = recalls.filter((r) => r.id !== id);
      emitStatus();
      return recalls.length !== before;
    },
    getSettings: async () => settings,
    updateSettings: async (next) => {
      settings = { ...next };
      return settings;
    },
    clearArchive: async () => {
      recalls = [];
      status = { ...status, archivedMessages: 0 };
      emitStatus();
    },
    getDiagnostics: async (): Promise<Diagnostics> => sampleDiagnostics(status),
    saveDiagnostics: async () => "C:\\Users\\VOS-User\\AppData\\Local\\QQ-plus\\diagnostics.json",
    openDataDir: async () => undefined,
    setPhase: async () => undefined,
    focusRecall: async () => undefined,
    dismissToast: async () => undefined,
    takeToast: async () => [],
    onToast: () => () => undefined,
    onFocusRecall: () => () => undefined,
    onRecall: (cb) => subscribe(recallListeners, cb),
    onStatus: (cb) => subscribe(statusListeners, cb),
    onScanProgress: (cb) => subscribe(scanListeners, cb),
    emitRecall: (event) => {
      recalls = [event, ...recalls];
      status = { ...status, archivedMessages: status.archivedMessages + 1 };
      emitStatus();
      recallListeners.forEach((cb) => cb(event));
    },
    resetSetup: () => {
      setupDone = false;
      status = { ...status, state: "need_key", message: "需要提取消息库密钥", accounts: status.accounts.map((a) => ({ ...a, hasKey: false })) };
      emitStatus();
    },
  };
}

let cached: Backend | null = null;

export function getBackend(): Backend {
  if (cached) return cached;
  if (isTauri()) {
    cached = createTauriBackend();
  } else {
    const mock = createMockBackend();
    (window as unknown as { __QQPLUS_MOCK__: MockBackend }).__QQPLUS_MOCK__ = mock;
    cached = mock;
  }
  return cached;
}
