import type { ReactNode } from "react";
import { Activity, Settings, ScrollText } from "lucide-react";
import { StatusPill } from "./StatusPill";
import { useApp } from "../app/AppContext";
import { cn } from "../lib/utils";

export type Page = "timeline" | "settings" | "diagnostics";

const PAGES: { id: Page; label: string; icon: typeof Activity }[] = [
  { id: "timeline", label: "撤回时间线", icon: Activity },
  { id: "settings", label: "设置", icon: Settings },
  { id: "diagnostics", label: "诊断", icon: ScrollText },
];

/** App mark: a speech bubble that keeps what was taken back. */
export function Logo({ className }: { className?: string }) {
  return (
    <span className={cn("inline-flex h-7 w-7 items-center justify-center rounded-lg bg-gradient-to-br from-primary to-primary/70 text-primary-foreground shadow-sm", className)}>
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
        <path d="M20 11.5a7.5 7.5 0 0 1-10.9 6.7L4 19.5l1.4-4.6A7.5 7.5 0 1 1 20 11.5z" />
        <path d="M12.5 14.5 9.8 11.8 12.5 9" />
      </svg>
    </span>
  );
}

/** Fixed 56px top bar: identity, page switch, live state. Content below pads for it. */
export function TopNav({ page, onNavigate, children }: { page: Page; onNavigate: (page: Page) => void; children?: ReactNode }) {
  const { status } = useApp();
  const unread = status.unreadRecalls;

  return (
    <header className="chrome fixed inset-x-0 top-0 z-30 flex h-14 items-center gap-3 px-4 select-none">
      <div className="flex items-center gap-2.5">
        <Logo />
        <div className="leading-tight">
          <div className="text-[15px] font-semibold tracking-tight">QQ-plus</div>
          <div className="text-[11px] text-muted-foreground">撤回消息留痕</div>
        </div>
      </div>

      <nav className="mx-auto flex items-center gap-1 rounded-xl border border-border/70 bg-muted/60 p-1" aria-label="页面切换">
        {PAGES.map(({ id, label, icon: Icon }) => {
          const active = page === id;
          return (
            <button
              key={id}
              type="button"
              onClick={() => onNavigate(id)}
              aria-current={active ? "page" : undefined}
              className={cn(
                "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg px-3 text-sm transition-all duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                active ? "bg-card font-medium text-foreground shadow-sm" : "text-muted-foreground hover:bg-accent hover:text-foreground",
              )}
            >
              <Icon className="h-4 w-4" />
              {label}
              {id === "timeline" && unread > 0 && (
                <span className="ml-0.5 inline-flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-recall px-1 text-[11px] font-semibold leading-none text-recall-foreground">
                  {unread > 99 ? "99+" : unread}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      <div className="flex items-center gap-2">
        {children}
        <StatusPill />
      </div>
    </header>
  );
}
