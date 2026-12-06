import { useEffect } from "react";
import { Pause, Play, ShieldAlert } from "lucide-react";
import { Badge } from "./ui/badge";
import { useApp } from "../app/AppContext";
import type { MonitorState } from "../lib/api";
import { cn } from "../lib/utils";

type Tone = "primary" | "muted" | "recall" | "destructive";

function describe(state: MonitorState, paused: boolean): { label: string; tone: Tone } {
  if (paused) return { label: "已暂停", tone: "muted" };
  switch (state) {
    case "monitoring":
      return { label: "监控中", tone: "primary" };
    case "error":
      return { label: "运行异常", tone: "destructive" };
    case "need_key":
      return { label: "待提取密钥", tone: "recall" };
    case "idle":
      return { label: "未就绪", tone: "muted" };
    default:
      return { label: "就绪", tone: "primary" };
  }
}

const TONES: Record<Tone, string> = {
  primary: "border-primary bg-card text-primary hover:bg-accent",
  muted: "border-border bg-card text-muted-foreground hover:bg-accent",
  recall: "border-recall bg-card text-recall hover:bg-accent",
  destructive: "border-destructive bg-card text-destructive hover:bg-accent",
};

/** Live monitoring state; click (or press Ctrl+P) to pause or resume. */
export function StatusPill() {
  const { status, toggleMonitoring } = useApp();
  const pill = describe(status.state, status.paused);
  const canToggle = status.state === "monitoring" || status.paused;
  const running = canToggle && !status.paused;

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "p") {
        event.preventDefault();
        if (canToggle) void toggleMonitoring();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [canToggle, toggleMonitoring]);

  return (
    <button
      type="button"
      onClick={() => void toggleMonitoring()}
      disabled={!canToggle}
      title={status.message ?? undefined}
      className={cn(
        "inline-flex h-8 w-full cursor-pointer items-center gap-2 border pl-3 pr-2 text-xs font-semibold transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default disabled:pr-3",
        TONES[pill.tone],
      )}
    >
      {pill.tone === "destructive" ? (
        <ShieldAlert className="h-3.5 w-3.5" />
      ) : (
        <span className={cn("dot bg-current", running && "dot-live")} aria-hidden />
      )}
      {pill.label}
      {canToggle && (
        <span className="-mr-0.5 flex h-5 w-5 items-center justify-center border border-border transition-colors hover:bg-foreground/10">
          {status.paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
        </span>
      )}
    </button>
  );
}

export function SessionBadge({ kind }: { kind: "group" | "private" }) {
  return kind === "group" ? <Badge variant="default">群聊</Badge> : <Badge variant="private">私聊</Badge>;
}
