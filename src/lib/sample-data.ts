/**
 * Realistic stand-in data for the browser preview, so every screen can be
 * reviewed with content that looks like the real thing.
 */

import { APP_VERSION, type AppStatus, type Diagnostics, type RecallEvent, type SessionInfo, type Settings } from "./api";

export const now = () => Math.floor(Date.now() / 1000);

const HOUR = 3600;

export const SAMPLE_SETTINGS: Settings = {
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

/** Conversations the preview picker offers. */
export function sampleSessions(): SessionInfo[] {
  const t = now();
  return [
    { account: SAMPLE_ACCOUNT.masked, kind: "group", sessionId: "837168207", key: "g:837168207", number: null, name: "产品需求评审", aliases: ["张三"], lastAt: t - 120, rows: 1_284 },
    { account: SAMPLE_ACCOUNT.masked, kind: "private", sessionId: "u_9fK2sQd8", key: "p:u_9fK2sQd8", number: "2033184729", name: "陈晓", aliases: ["小陈"], lastAt: t - 3_600, rows: 96 },
    { account: SAMPLE_ACCOUNT.masked, kind: "group", sessionId: "741209551", key: "g:741209551", number: null, name: null, aliases: ["李四"], lastAt: t - 86_400, rows: 12 },
  ];
}

export const SAMPLE_ACCOUNT = {
  account: "1483920615",
  masked: "148******",
  dbPath: "C:\\Users\\VOS-User\\Documents\\Tencent Files\\1483920615\\nt_qq\\nt_db\\nt_msg.db",
  dbBytes: 167_773_184,
  enabled: true,
};

export function sampleStatus(setupDone: boolean): AppStatus {
  return {
    state: setupDone ? "monitoring" : "need_key",
    message: setupDone ? "1 个账号监控中" : "需要提取消息库密钥",
    accounts: [{ ...SAMPLE_ACCOUNT, hasKey: setupDone, lastVerifiedAt: setupDone ? now() : null }],
    lastCheckAt: now() - 3,
    lastCheckMs: 14,
    archivedMessages: 1284,
    unreadRecalls: 2,
    paused: false,
    recentErrors: [],
    scanning: null,
  };
}

export function sampleRecalls(): RecallEvent[] {
  const t = now();
  const base = { account: SAMPLE_ACCOUNT.account, senderIsSelf: false, recallerId: null, tipText: null, read: false };
  const self = <T extends RecallEvent>(overrides: Partial<T>): T =>
    ({ ...base, ...overrides }) as T;
  return [
    self<RecallEvent>({
      id: 106,
      sessionKind: "group",
      sessionId: "810293475",
      sessionName: "摸鱼俱乐部",
      senderId: "2033184729",
      senderName: "陈晓",
      content: { kind: "text", text: "下午的评审会改到三点半，会议室换成 5 楼东侧的那间，记得带上投影转接头" },
      sentAt: t - 4 * 60,
      recalledAt: t - 3 * 60,
      recallerId: "2033184729",
      recallerName: "陈晓",
      confidence: "exact",
      tipText: "\"陈晓\" 撤回了一条消息",
    }),
    self<RecallEvent>({
      id: 105,
      sessionKind: "private",
      sessionId: "2741905583",
      sessionName: "林悦",
      senderId: "2741905583",
      senderName: "林悦",
      content: { kind: "image", fileName: "IMG_20261125_142033.png", localPath: "media/preview-image.png" },
      sentAt: t - 38 * 60,
      recalledAt: t - 37 * 60,
      recallerId: "2741905583",
      recallerName: "林悦",
      confidence: "exact",
      tipText: "对方撤回了一条消息",
    }),
    self<RecallEvent>({
      id: 104,
      sessionKind: "group",
      sessionId: "690417732",
      sessionName: "产品需求评审",
      senderId: "3055120748",
      senderName: "周明远",
      content: { kind: "file", fileName: "V2.3 需求文档-终版(3).xlsx", size: 482_130, localPath: null },
      sentAt: t - 2 * HOUR,
      recalledAt: t - 2 * HOUR + 50,
      recallerId: "1770020451",
      recallerName: "群主",
      confidence: "inferred",
      tipText: "管理员撤回了周明远的一条消息",
      read: true,
    }),
    self<RecallEvent>({
      id: 103,
      sessionKind: "group",
      sessionId: "810293475",
      sessionName: "摸鱼俱乐部",
      senderId: "1155903827",
      senderName: "苏晚",
      content: { kind: "sticker", label: "/猫猫捂脸" },
      sentAt: t - 26 * HOUR,
      recalledAt: t - 26 * HOUR + 20,
      recallerId: "1155903827",
      recallerName: "苏晚",
      confidence: "exact",
      tipText: "\"苏晚\" 撤回了一条消息",
      read: true,
    }),
    self<RecallEvent>({
      id: 102,
      sessionKind: "private",
      sessionId: "3391804276",
      sessionName: "爸爸",
      senderId: "3391804276",
      senderName: "爸爸",
      content: { kind: "text", text: "周末回家吃饭吗，你妈炖了排骨" },
      sentAt: t - 27 * HOUR,
      recalledAt: t - 27 * HOUR + 60,
      recallerId: "3391804276",
      recallerName: "爸爸",
      confidence: "exact",
      tipText: "对方撤回了一条消息",
      read: true,
    }),
    self<RecallEvent>({
      id: 101,
      sessionKind: "group",
      sessionId: "690417732",
      sessionName: "产品需求评审",
      senderId: "unknown",
      senderName: null,
      content: { kind: "not_archived", tipText: "\"何青\" 撤回了一条消息" },
      sentAt: 0,
      recalledAt: t - 3 * 24 * HOUR,
      recallerId: "2817364059",
      recallerName: "何青",
      confidence: "unknown",
      tipText: "\"何青\" 撤回了一条消息",
      read: true,
    }),
    self<RecallEvent>({
      id: 100,
      sessionKind: "group",
      sessionId: "810293475",
      sessionName: "摸鱼俱乐部",
      senderId: "2033184729",
      senderName: "陈晓",
      senderIsSelf: true,
      content: { kind: "video", fileName: "团队聚餐.mp4", localPath: null },
      sentAt: t - 5 * 24 * HOUR,
      recalledAt: t - 5 * 24 * HOUR + 30,
      recallerId: SAMPLE_ACCOUNT.account,
      recallerName: "陈晓",
      confidence: "exact",
      tipText: "你撤回了一条消息",
      read: true,
    }),
  ];
}

export function sampleDiagnostics(status: AppStatus): Diagnostics {
  const columns = (names: string[], blobFrom = 9) =>
    names.map((name, i) => ({ name, declared: i >= blobFrom ? "BLOB" : "INTEGER", primaryKey: false }));
  return {
    appVersion: APP_VERSION,
    qqDir: "E:\\QQ",
    qqLauncherVersion: "9.9.33",
    qqKernelVersions: ["9.9.33-52230", "9.9.36-53644"],
    tencentFilesDir: "C:\\Users\\VOS-User\\Documents\\Tencent Files",
    accounts: status.accounts,
    keyForms: { [SAMPLE_ACCOUNT.account]: "raw_key_salt_sha1" },
    tables: [
      {
        name: "c2c_msg_table",
        kind: "private",
        keyColumn: "rowid",
        withoutRowid: false,
        rows: 1_318_588,
        columns: columns(["40001", "40011", "40012", "40013", "40020", "40021", "40030", "40033", "40050", "40093", "40800"]),
      },
      {
        name: "group_msg_table",
        kind: "group",
        keyColumn: "rowid",
        withoutRowid: false,
        rows: 540_018,
        columns: columns(["40001", "40011", "40013", "40020", "40021", "40030", "40050", "40800"], 7),
      },
    ],
    polls: 412,
    fullCopies: 9,
    lastCheckAt: status.lastCheckAt,
    lastCheckMs: status.lastCheckMs,
    recentErrors: [],
  };
}
