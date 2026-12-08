/**
 * Typed contract with the Rust side. Field names mirror the serde output of
 * `qq-safe-anti-recall-core` exactly (camelCase), so what the UI sees is what the core sends.
 */

export type MonitorState = "idle" | "need_key" | "ready" | "monitoring" | "paused" | "error";

export const APP_VERSION = "0.2.0";
export type SessionKind = "group" | "private";
export type Confidence = "exact" | "inferred" | "unknown";
export type ScanOutcome = "verified" | "not_found" | "not_logged_in";
export type KeyForm = "raw_key_salt_sha1" | "raw_key_salt" | "raw_key_only" | "passphrase";

export type RecalledContent =
  | { kind: "text"; text: string }
  | { kind: "image"; fileName: string | null; localPath: string | null }
  | { kind: "video"; fileName: string | null; localPath: string | null }
  | { kind: "file"; fileName: string | null; size: number | null; localPath: string | null }
  | { kind: "sticker"; label: string | null }
  | { kind: "other"; label: string }
  | { kind: "not_archived"; tipText: string | null };

export interface RecallEvent {
  id: number;
  account: string;
  sessionKind: SessionKind;
  sessionId: string;
  sessionName: string | null;
  senderId: string;
  senderName: string | null;
  senderIsSelf: boolean;
  content: RecalledContent;
  sentAt: number;
  recalledAt: number;
  recallerId: string | null;
  recallerName: string | null;
  confidence: Confidence;
  tipText: string | null;
  read: boolean;
}

export interface RecallFilter {
  kind?: SessionKind | null;
  unreadOnly?: boolean;
  sessionId?: string | null;
  query?: string | null;
  limit?: number;
  offset?: number;
}

/** Every logged-in account got its key; accounts that are not logged in are skipped. */
export function allVerified(report: ScanReport): boolean {
  const verified = report.accounts.filter((a) => a.outcome === "verified").length;
  const loggedIn = report.accounts.filter((a) => a.outcome !== "not_logged_in").length;
  return verified > 0 && verified === loggedIn;
}

/** What to tell the user next, mirroring the core's advice. */
export function scanAdvice(report: ScanReport): string | null {
  if (report.accounts.length === 0) return "没有可处理的账号。";
  if (report.cancelled) return "扫描已取消，未完成密钥提取。";
  if (allVerified(report)) return null;
  if (report.scanErrors.length > 0) return "无法读取 QQ 进程内存。请以管理员身份运行本工具一次，再重新提取密钥。";
  if (!report.accounts.some((a) => a.outcome === "verified")) {
    return "未找到密钥。请确认 QQ 已登录并处于运行状态；QQ 刚更新过的话，请重启 QQ 后重试。";
  }
  return "部分账号未能提取密钥，可稍后重试；这些账号暂不监控。";
}

export interface ErrorEntry {
  at: number;
  message: string;
  advice: string;
}

export interface ScanProgressView {
  bytesDone: number;
  bytesTotal: number;
  processIndex: number;
  processCount: number;
}

export interface AccountStatus {
  account: string;
  masked: string;
  dbPath: string;
  dbBytes: number;
  hasKey: boolean;
  enabled: boolean;
  lastVerifiedAt: number | null;
}

export interface AppStatus {
  state: MonitorState;
  message: string | null;
  accounts: AccountStatus[];
  lastCheckAt: number | null;
  lastCheckMs: number | null;
  archivedMessages: number;
  unreadRecalls: number;
  paused: boolean;
  recentErrors: ErrorEntry[];
  scanning: ScanProgressView | null;
}

export interface Settings {
  pollIntervalMs: number;
  retainDays: number;
  notify: boolean;
  notifyShowText: boolean;
  quietStart: string | null;
  quietEnd: string | null;
  autostart: boolean;
  minimizeToTray: boolean;
  autoStartMonitor: boolean;
  /** Close QQ-safe-anti-recall once QQ exits, even outside launcher mode. */
  exitWithQq: boolean;
  /** Which message kinds are archived and may become a revoke record. */
  recordTypes: RecordTypes;
  enabledAccounts: string[];
  /**
   * Conversations to record, as `g:<group>` / `p:<qq>`. `null` records every
   * conversation; a list records only what it names, and `[]` records nothing.
   */
  recordSessions: string[] | null;
  tencentFilesDir: string | null;
}

/** Per-type switches for what gets archived; all true by default. */
export interface RecordTypes {
  text: boolean;
  image: boolean;
  video: boolean;
  pptx: boolean;
  markdown: boolean;
  otherFile: boolean;
  sticker: boolean;
  voice: boolean;
  other: boolean;
}

/** State of the optional "QQ shortcut → QQ-safe-anti-recall" launcher. */
export interface LauncherStatus {
  launcherMode: boolean;
  qqRunning: boolean;
  qqCommand: string | null;
  shortcut: string | null;
  backup: string | null;
  installed: boolean;
  exe: string;
}

export interface AccountScan {
  account: string;
  masked: string;
  outcome: ScanOutcome;
  form: KeyForm | null;
  detail: string | null;
}

/** File formats produced by the chat-record exporter. */
export type ExportFormat = "md" | "txt" | "xlsx" | "html";

/** `all` reads QQ's whole history; `recalls` only the revoke records. */
export type ChatScope = "all" | "recalls";

export interface ChatFilter {
  scope: ChatScope;
  kind?: SessionKind | null;
  sessionId?: string | null;
  query?: string | null;
  /** Unix seconds; only messages at or after this time. */
  since?: number | null;
  /** `0` means no cap. */
  limit?: number;
}

/** What the reminder window receives for each card. */
export interface ToastPayload {
  event: RecallEvent;
  showText: boolean;
}

export interface ScanReport {
  accounts: AccountScan[];
  processesScanned: number;
  bytesScanned: number;
  elapsedMs: number;
  cancelled: boolean;
  scanErrors: string[];
}

export interface ColumnDescription {
  name: string;
  declared: string;
  primaryKey: boolean;
}

export interface TableDescription {
  name: string;
  kind: SessionKind | null;
  columns: ColumnDescription[];
  keyColumn: string;
  withoutRowid: boolean;
  rows: number | null;
}

export interface Diagnostics {
  appVersion: string;
  qqDir: string | null;
  qqLauncherVersion: string | null;
  qqKernelVersions: string[];
  tencentFilesDir: string;
  accounts: AccountStatus[];
  keyForms: Record<string, KeyForm | null>;
  tables: TableDescription[];
  polls: number;
  fullCopies: number;
  lastCheckAt: number | null;
  lastCheckMs: number | null;
  recentErrors: ErrorEntry[];
}

/** How far reading the conversation list has got. */
export interface SessionProgress {
  stage: string;
  done: number;
  total: number;
}

/** One conversation of a monitored account, as the "only record these people" picker shows it. */
export interface SessionInfo {
  account: string;
  kind: SessionKind;
  sessionId: string;
  /** `g:<group>` / `p:<qq>` — what `Settings.recordSessions` stores. */
  key: string;
  /** QQ number of the other party in a private chat; null for a group. */
  number: string | null;
  /** The name QQ shows for this conversation (peer name or group name). */
  name: string | null;
  /** Nickname, alias and — for a group — the most recent speaker; all searchable. */
  aliases: string[];
  lastAt: number | null;
  rows: number;
}

export interface DataDirInfo {
  current: string;
  defaultDir: string;
  isCustom: boolean;
}

/** Everything the UI may ask the shell to do. Implemented by Tauri IPC or the preview bridge. */
export interface Backend {
  getStatus(): Promise<AppStatus>;
  startMonitor(): Promise<void>;
  pauseMonitor(): Promise<void>;
  resumeMonitor(): Promise<void>;
  /** Blocks until the one-shot key scan finishes; progress arrives through `onScanProgress`. */
  scanKey(): Promise<ScanReport>;
  listRecalls(filter: RecallFilter): Promise<RecallEvent[]>;
  markRead(ids: number[], read: boolean): Promise<number>;
  deleteRecall(id: number): Promise<boolean>;
  getSettings(): Promise<Settings>;
  updateSettings(settings: Settings): Promise<Settings>;
  clearArchive(): Promise<void>;
  getDiagnostics(): Promise<Diagnostics>;
  /** Write a diagnostic report into the data directory; returns the file path. */
  saveDiagnostics(text: string): Promise<string>;
  openDataDir(): Promise<void>;
  getDataDir(): Promise<DataDirInfo>;
  pickFolder(title?: string, initialDir?: string | null): Promise<string | null>;
  setDataDir(path: string | null): Promise<DataDirInfo>;
  /** Resize the main window for its current purpose. */
  setPhase(phase: "wizard" | "main"): Promise<void>;
  focusRecall(id: number): Promise<void>;
  /** Close the reminder window that calls it. */
  dismissToast(): Promise<void>;
  /** Notifications that arrived before the reminder view finished loading. */
  takeToast(): Promise<ToastPayload[]>;
  /** Write the archived records to the exports directory; returns the file path. */
  exportRecalls(format: ExportFormat, filter: RecallFilter | null): Promise<string>;
  /** Export revoke records or the whole QQ chat history; returns the file path. */
  exportChat(format: ExportFormat, filter: ChatFilter): Promise<string>;
  /** Reveal the exports directory in Explorer. */
  openExportDir(): Promise<void>;
  /** A preserved image as a `data:` URL, for `<img src>`. Empty when missing. */
  mediaData(path: string): Promise<string>;
  /** Open a preserved attachment with its default application. */
  openMediaFile(path: string): Promise<void>;
  /** Conversations of the monitored accounts, for the "only record these people" picker. */
  listSessions(onProgress?: (progress: SessionProgress) => void): Promise<SessionInfo[]>;
  /** Keep the title bar and taskbar icon in step with the sidebar mark. */
  setWindowIcon(dark: boolean): Promise<void>;
  launcherStatus(): Promise<LauncherStatus>;
  installLauncher(): Promise<LauncherStatus>;
  restoreLauncher(): Promise<LauncherStatus>;
  /** Start QQ on demand; returns what was launched. */
  launchQqNow(): Promise<string>;
  /** This reminder is for the calling window only (used by the reminder window). */
  onToast(callback: (payload: ToastPayload) => void): () => void;
  /** A reminder was clicked; the main window should jump to this record. */
  onFocusRecall(callback: (id: number) => void): () => void;
  onRecall(callback: (event: RecallEvent) => void): () => void;
  onStatus(callback: (status: AppStatus) => void): () => void;
  onScanProgress(callback: (progress: ScanProgressView) => void): () => void;
}

export const DEFAULT_STATUS: AppStatus = {
  state: "idle",
  message: "正在连接…",
  accounts: [],
  lastCheckAt: null,
  lastCheckMs: null,
  archivedMessages: 0,
  unreadRecalls: 0,
  paused: false,
  recentErrors: [],
  scanning: null,
};

export const DEFAULT_SETTINGS: Settings = {
  pollIntervalMs: 2000,
  retainDays: 30,
  notify: true,
  notifyShowText: true,
  quietStart: null,
  quietEnd: null,
  autostart: false,
  minimizeToTray: true,
  autoStartMonitor: true,
  exitWithQq: false,
  recordTypes: {
    text: true,
    image: true,
    video: true,
    pptx: true,
    markdown: true,
    otherFile: true,
    sticker: true,
    voice: true,
    other: true,
  },
  enabledAccounts: [],
  recordSessions: null,
  tencentFilesDir: null,
};
