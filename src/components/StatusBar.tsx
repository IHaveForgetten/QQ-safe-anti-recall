import { useEffect, useState } from "react";
import { KeyRound, Radio } from "lucide-react";
import { useApp } from "../app/AppContext";
import { APP_VERSION } from "../lib/api";
import { formatBytes, formatTime, maskId } from "../lib/format";
import { cn } from "../lib/utils";

function useNow(intervalMs = 10_000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), intervalMs);
    return () => window.clearInterval(timer);
  }, [intervalMs]);
  return now;
}

export function describeKeyStatus(accounts: { hasKey: boolean }[]): {
  value: string;
  tone: "ok" | "warn";
  title?: string;
} {
  const total = accounts.length;
  if (total === 0) return { value: "—", tone: "warn" };
  const ready = accounts.filter((a) => a.hasKey).length;
  if (ready === total) {
    return {
      value: "已就绪",
      tone: "ok",
      title: total > 1 ? `全部 ${total} 个账号密钥已就绪` : "密钥已就绪",
    };
  }
  if (ready > 0) {
    return {
      value: `已就绪 ${ready}/${total}`,
      tone: "ok",
      title: `${ready} 个账号密钥已就绪，另有 ${total - ready} 个未登录或待提取`,
    };
  }
  return {
    value: "待提取",
    tone: "warn",
    title: "尚未提取消息库密钥",
  };
}

/** Bottom rule of the grid: fixed 32px strip, no decoration. */
export function StatusBar() {
  const { status } = useApp();
  const now = useNow();
  const enabledAccounts = status.accounts.filter((a) => a.enabled);
  const account = enabledAccounts.find((a) => a.hasKey) ?? enabledAccounts[0];
  const extraAccounts = Math.max(enabledAccounts.length - 1, 0);
  const keyStatus = describeKeyStatus(enabledAccounts);

  const items: { label: string; value: string; tone?: "ok" | "warn" | "bad"; title?: string }[] = [
    {
      label: "账号",
      value: account ? maskId(account.account) + (extraAccounts ? ` 等 ${enabledAccounts.length} 个` : "") : "未发现",
      tone: account ? "ok" : "warn",
    },
    { label: "密钥", value: keyStatus.value, tone: keyStatus.tone, title: keyStatus.title },
    { label: "上次检查", value: status.lastCheckAt ? formatTime(status.lastCheckAt, new Date(now)) : "尚未检查" },
    { label: "耗时", value: status.lastCheckMs != null ? `${status.lastCheckMs} ms` : "—" },
    { label: "已归档", value: status.archivedMessages.toLocaleString("zh-CN") },
  ];

  return (
    <footer className="app-statusbar flex items-center gap-4 overflow-hidden whitespace-nowrap px-4 text-[11px] text-muted-foreground select-none">
      <span className="inline-flex shrink-0 items-center gap-1.5 font-semibold uppercase tracking-[0.12em] text-foreground">
        <Radio className="h-3 w-3" />
        本机只读
      </span>
      <span className="h-3 w-px shrink-0 bg-border" />
      {items.map((item) => (
        <span key={item.label} title={item.title} className="inline-flex shrink-0 items-center gap-1.5">
          <span className="opacity-70">{item.label}</span>
          <span
            className={cn(
              "font-medium tabular-nums text-foreground/85",
              item.tone === "ok" && "text-success",
              item.tone === "warn" && "text-recall",
            )}
          >
            {item.label === "密钥" && <KeyRound className="mr-0.5 inline h-3 w-3 align-[-2px]" />}
            {item.value}
          </span>
        </span>
      ))}
      {account && <span className="hidden truncate xl:inline">消息库 {formatBytes(account.dbBytes)}</span>}
      <span className="ml-auto shrink-0 font-mono font-medium tabular-nums">v{APP_VERSION}</span>
    </footer>
  );
}
