import type { Confidence, RecalledContent, SessionKind } from "./api";

const pad = (n: number) => String(n).padStart(2, "0");

function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

/** `刚刚` / `5 分钟前` / `今天 14:32` / `昨天 09:10` / `11月20日 18:04` / `2025年12月1日` */
export function formatTime(ts: number, now: Date = new Date()): string {
  if (!ts || ts <= 0) return "时间未知";
  const d = new Date(ts * 1000);
  const diffSec = Math.max(0, Math.floor((now.getTime() - d.getTime()) / 1000));
  const clock = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (sameDay(d, now)) {
    if (diffSec < 60) return "刚刚";
    if (diffSec < 3600) return `${Math.floor(diffSec / 60)} 分钟前`;
    return `今天 ${clock}`;
  }
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(d, yesterday)) return `昨天 ${clock}`;
  if (d.getFullYear() === now.getFullYear()) return `${d.getMonth() + 1}月${d.getDate()}日 ${clock}`;
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日`;
}

export function formatClock(ts: number): string {
  const d = new Date(ts * 1000);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function formatDateTime(ts: number | null): string {
  if (!ts || ts <= 0) return "—";
  const d = new Date(ts * 1000);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** Heading for a group of records: `今天` / `昨天` / `2026年11月20日 周四`. */
export function dayLabel(ts: number, now: Date = new Date()): string {
  const d = new Date(ts * 1000);
  if (sameDay(d, now)) return "今天";
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(d, yesterday)) return "昨天";
  const weekday = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"][d.getDay()];
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 ${weekday}`;
}

/** Keep the first three characters, as the core does for logs and diagnostics. */
export function maskId(id: string): string {
  const chars = Array.from(id);
  if (chars.length <= 3) return "*".repeat(Math.max(chars.length, 1));
  return chars.slice(0, 3).join("") + "*".repeat(Math.min(chars.length - 3, 6));
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

/** Human name of a record's content shape, e.g. `[图片]`. */
export function contentTitle(content: RecalledContent): string {
  switch (content.kind) {
    case "text":
      return "文字消息";
    case "image":
      return "图片";
    case "video":
      return "视频";
    case "file":
      return "文件";
    case "sticker":
      return "表情";
    case "other":
      return "其他内容";
    case "not_archived":
      return "内容未归档";
  }
}

/** One-line text for cards, notifications and search previews. */
export function contentSummary(content: RecalledContent): string {
  switch (content.kind) {
    case "text":
      return content.text;
    case "image":
      return `[图片]${content.fileName ?? ""}`;
    case "video":
      return `[视频]${content.fileName ?? ""}`;
    case "file": {
      const size = content.size != null ? ` · ${formatBytes(content.size)}` : "";
      return `[文件]${content.fileName ?? "未命名文件"}${size}`;
    }
    case "sticker":
      return `[表情]${content.label ?? ""}`;
    case "other":
      return content.label;
    case "not_archived":
      return content.tipText ?? "对方撤回了一条消息";
  }
}

export function sessionTitle(kind: SessionKind, id: string, name: string | null): string {
  if (name) return name;
  return kind === "group" ? `群 ${id}` : `好友 ${id}`;
}

export function confidenceLabel(confidence: Confidence): string {
  switch (confidence) {
    case "exact":
      return "精确匹配";
    case "inferred":
      return "推测";
    default:
      return "未能定位原消息";
  }
}

/** `20:00`-`08:00` style range for the quiet-hours control. */
export function quietLabel(start: string | null, end: string | null): string {
  return start && end ? `${start} – ${end}` : "未设置";
}
