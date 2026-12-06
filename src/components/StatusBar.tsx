import { useEffect, useState } from "react";
import { KeyRound, Radio } from "lucide-react";
import { useApp } from "../app/AppContext";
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

const APP_VERSION = "0.1.0";

/** Bottom rule of the grid: fixed 32px strip, no decoration. */
export function StatusBar() {
  const { status } = useApp();
  const now = useNow();
  const account = status.accounts[0];
  const extraAccounts = Math.max(status.accounts.length - 1, 0);
  const keyReady = status.accounts.length > 0 && status.accounts.every((a) => a.hasKey);

  const items: { label: string; value: string; tone?: "ok" | "warn" | "bad" }[] = [
    {
      label: "账号",
      value: account ? maskId(account.account) + (extraAccounts ? ` 等 ${status.accounts.length} 个` : "") : "未发现",
      tone: account ? "ok" : "warn",
    },
    { label: "密钥", value: keyReady ? "已就绪" : status.accounts.length ? "待提取" : "—", tone: keyReady ? "ok" : "warn" },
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
        <span key={item.label} className="inline-flex shrink-0 items-center gap-1.5">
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
