/**
 * Picks the backend for the current environment: Tauri IPC inside the app,
 * an in-memory imitation in a plain browser so the UI can be reviewed and
 * exercised without QQ.
 */

import { createTauriBackend } from "./tauri-backend";
import { isTauri } from "./utils";
import { SAMPLE_ACCOUNT, SAMPLE_SETTINGS, now, sampleDiagnostics, sampleRecalls, sampleSessions, sampleStatus } from "./sample-data";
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
  const defaultDataDir = "C:\\Users\\VOS-User\\AppData\\Local\\QQ-safe-anti-recall";
  let dataDir = defaultDataDir;
  let setupDone = !new URLSearchParams(window.location.search).has("setup");
  let status: AppStatus = sampleStatus(setupDone);
  let launcherInstalled = false;
  const mockLauncher = () => ({
    launcherMode: false,
    qqRunning: true,
    qqCommand: "E:\\QQ\\QQ.exe",
    shortcut: launcherInstalled ? "C:\\Users\\VOS-User\\Desktop\\QQ-safe-anti-recall.lnk" : null,
    backup: launcherInstalled ? "C:\\Users\\VOS-User\\Desktop\\QQ.原版.lnk" : null,
    installed: launcherInstalled,
    exe: "E:\\WorkSpace\\QQ-safe-anti-recall\\target\\release\\qq-safe-anti-recall.exe",
  });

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
      const all = settings.enabledAccounts.length === 0;
      status = {
        ...status,
        accounts: status.accounts.map((a) => ({
          ...a,
          enabled: all || settings.enabledAccounts.includes(a.account),
        })),
      };
      emitStatus();
      return settings;
    },
    clearArchive: async () => {
      recalls = [];
      status = { ...status, archivedMessages: 0 };
      emitStatus();
    },
    getDiagnostics: async (): Promise<Diagnostics> => sampleDiagnostics(status),
    saveDiagnostics: async () => `${dataDir}\\diagnostics.json`,
    openDataDir: async () => undefined,
    getDataDir: async () => ({
      current: dataDir,
      defaultDir: defaultDataDir,
      isCustom: dataDir !== defaultDataDir,
    }),
    pickFolder: async (_title, initialDir) => initialDir || "D:\\QQ-safe-anti-recall-data",
    setDataDir: async (path) => {
      const next = path?.trim();
      dataDir = next ? next : defaultDataDir;
      return {
        current: dataDir,
        defaultDir: defaultDataDir,
        isCustom: dataDir !== defaultDataDir,
      };
    },
    setPhase: async () => undefined,
    focusRecall: async () => undefined,
    dismissToast: async () => undefined,
    takeToast: async () => [],
    exportChat: async (format, filter) =>
      `${filter.scope === "all" ? "全部聊天记录" : "撤回记录"}-preview.${format}`,
    openExportDir: async () => undefined,
    mediaData: async () =>
      "data:image/svg+xml;utf8," +
      encodeURIComponent(
        '<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="100%" height="100%" fill="#1d1d1d"/><text x="50%" y="50%" fill="#ff4b3e" font-family="sans-serif" font-size="20" text-anchor="middle" dominant-baseline="middle">示例图片（预览）</text></svg>',
      ),
    openMediaFile: async () => undefined,
    listSessions: async (onProgress) => {
      const steps: [number, string][] = [
        [0, "打开消息库"],
        [1, "读取群聊的会话"],
        [2, "读取群聊的昵称"],
        [3, "读取好友的会话"],
        [4, "读取好友的昵称"],
      ];
      for (const [done, stage] of steps) {
        onProgress?.({ stage, done, total: 4 });
        await sleep(160);
      }
      return sampleSessions();
    },
    setWindowIcon: async () => undefined,
    launcherStatus: async () => mockLauncher(),
    installLauncher: async () => {
      launcherInstalled = true;
      return mockLauncher();
    },
    restoreLauncher: async () => {
      launcherInstalled = false;
      return mockLauncher();
    },
    launchQqNow: async () => "QQ 已在运行（预览）",
    exportRecalls: async (format) => {
      const stamp = new Date().toISOString().replace(/[-:T]/g, "").slice(0, 14);
      const name = `撤回记录-${stamp}.${format === "xlsx" ? "xlsx" : format}`;
      if (format !== "xlsx") {
        const body =
          format === "html"
            ? `<!doctype html><meta charset="utf-8"><title>QQ-safe-anti-recall 预览导出</title><h1>QQ-safe-anti-recall · 撤回消息记录</h1><p>预览模式下的示例导出。正式导出会生成完整的聊天界面。</p><ul>${recalls.map((r) => `<li>${r.senderName ?? "未知"}：${r.content.kind === "text" ? r.content.text : r.content.kind}</li>`).join("")}</ul>`
            : `# QQ-safe-anti-recall · 撤回消息记录\n\n${recalls.map((r) => `- ${r.senderName ?? "未知"}：${r.content.kind === "text" ? r.content.text : r.content.kind}`).join("\n")}\n`;
        const url = URL.createObjectURL(new Blob([body], { type: "text/plain;charset=utf-8" }));
        const link = document.createElement("a");
        link.href = url;
        link.download = name;
        link.click();
        window.setTimeout(() => URL.revokeObjectURL(url), 1000);
      }
      return name;
    },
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
    (window as unknown as { __QQSAFE_MOCK__: MockBackend }).__QQSAFE_MOCK__ = mock;
    cached = mock;
  }
  return cached;
}
