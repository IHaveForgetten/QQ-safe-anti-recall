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

/** Fixed 32px bottom bar: account, key, last check, archive size, version. */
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
    {
      label: "耗时",
      value: status.lastCheckMs != null ? `${status.lastCheckMs} ms` : "—",
    },
    { label: "已归档", value: status.archivedMessages.toLocaleString("zh-CN") },
  ];

  return (
    <footer className="chrome fixed inset-x-0 bottom-0 z-30 flex h-8 items-center gap-4 px-4 text-[11.5px] text-muted-foreground select-none">
      <span className="inline-flex items-center gap-1.5 font-medium text-foreground/80">
        <Radio className="h-3 w-3" />
        本机只读
      </span>
      <span className="h-3 w-px bg-border" />
      {items.map((item) => (
        <span key={item.label} className="inline-flex items-center gap-1.5 whitespace-nowrap">
          <span className="text-muted-foreground/70">{item.label}</span>
          <span
            className={cn(
              "font-medium tabular-nums text-foreground/80",
              item.tone === "ok" && "text-success",
              item.tone === "warn" && "text-recall",
            )}
          >
            {item.label === "密钥" && <KeyRound className="mr-0.5 inline h-3 w-3 align-[-2px]" />}
            {item.value}
          </span>
        </span>
      ))}
      {account && <span className="hidden truncate lg:inline">消息库 {formatBytes(account.dbBytes)}</span>}
      <span className="ml-auto font-medium tabular-nums">v{APP_VERSION}</span>
    </footer>
  );
}
