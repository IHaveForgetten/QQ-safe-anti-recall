import type { ReactNode } from "react";
import { Activity, PanelLeftClose, PanelLeftOpen, Rocket, Settings, ScrollText } from "lucide-react";
import { StatusPill } from "./StatusPill";
import { useApp } from "../app/AppContext";
import { cn } from "../lib/utils";

export type Page = "timeline" | "settings" | "diagnostics" | "launcher";

const PAGES: { id: Page; label: string; icon: typeof Activity; index: string }[] = [
  { id: "timeline", label: "撤回时间线", icon: Activity, index: "01" },
  { id: "settings", label: "设置", icon: Settings, index: "02" },
  { id: "diagnostics", label: "诊断", icon: ScrollText, index: "03" },
  { id: "launcher", label: "QQ 启动器", icon: Rocket, index: "04" },
];

/** Square app mark: a speech bubble that keeps what was taken back. */
export function Logo({ className }: { className?: string }) {
  return (
    <span className={cn("inline-flex h-8 w-8 shrink-0 items-center justify-center bg-primary text-primary-foreground", className)}>
      <svg viewBox="0 0 24 24" className="h-[18px] w-[18px]" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="square" strokeLinejoin="miter" aria-hidden>
        <path d="M20 11.5a7.5 7.5 0 0 1-10.9 6.7L4 19.5l1.4-4.6A7.5 7.5 0 1 1 20 11.5z" />
        <path d="M12.5 14.5 9.8 11.8 12.5 9" />
      </svg>
    </span>
  );
}

/**
 * Left rail of the Swiss grid: identity, numbered navigation, live state.
 * The rail collapses to icons under 900px and to a top strip under 640px.
 */
export function TopNav({
  page,
  onNavigate,
  collapsed,
  onToggleCollapse,
  children,
}: {
  page: Page;
  onNavigate: (page: Page) => void;
  collapsed: boolean;
  onToggleCollapse: () => void;
  children?: ReactNode;
}) {
  const { status } = useApp();
  const unread = status.unreadRecalls;

  return (
    <aside className="app-sidebar flex h-full min-h-0 flex-col select-none">
      {/* The app mark doubles as the collapse control: hovering it reveals the
          rail icon, so no separate button takes up space in the sidebar. */}
      <button
        type="button"
        onClick={onToggleCollapse}
        title={collapsed ? "展开侧栏" : "收起侧栏"}
        aria-label={collapsed ? "展开侧栏" : "收起侧栏"}
        aria-expanded={!collapsed}
        className={cn(
          "brand-toggle group flex w-full shrink-0 cursor-pointer items-center gap-3 border-b border-border px-5 py-5 text-left transition-colors hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
          collapsed && "justify-center px-0",
        )}
      >
        <span className="relative inline-flex h-8 w-8 shrink-0 items-center justify-center">
          <Logo className="logo-mark transition-opacity duration-150 group-hover:opacity-0" />
          <span className="collapse-icon absolute inset-0 hidden items-center justify-center bg-primary text-primary-foreground group-hover:inline-flex">
            {collapsed ? <PanelLeftOpen className="h-[18px] w-[18px]" /> : <PanelLeftClose className="h-[18px] w-[18px]" />}
          </span>
        </span>
        <div className="brand-text min-w-0 leading-none">
          <div className="text-[15px] font-bold leading-[1.2] tracking-[-0.03em]">QQ-SAFE-ANTI-RECALL</div>
          <div className="mt-1.5 truncate text-[10px] font-semibold uppercase tracking-[0.14em] text-muted-foreground">撤回消息留痕</div>
        </div>
      </button>

      <div className="eyebrow nav-eyebrow px-5 pb-2 pt-6">导航 / Navigation</div>
      <nav className="flex flex-col" aria-label="页面切换">
        {PAGES.map(({ id, label, icon: Icon, index }) => {
          const active = page === id;
          return (
            <button
              key={id}
              type="button"
              onClick={() => onNavigate(id)}
              aria-current={active ? "page" : undefined}
              className={cn(
                "flex h-11 w-full cursor-pointer items-center gap-3 border-l-2 px-5 text-left text-[13px] transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                active
                  ? "border-l-primary bg-accent font-semibold text-foreground"
                  : "border-l-transparent font-medium text-muted-foreground hover:bg-accent hover:text-foreground",
              )}
            >
              <Icon className="h-4 w-4 shrink-0" />
              <span className="nav-label truncate">{label}</span>
              <span className="nav-index ml-auto font-mono text-[10px] opacity-60">{index}</span>
              {id === "timeline" && unread > 0 && (
                <span className="nav-badge ml-1 inline-flex h-[18px] min-w-[18px] items-center justify-center bg-recall px-1 font-mono text-[10px] font-bold leading-none text-recall-foreground">
                  {unread > 99 ? "99+" : unread}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      <div className="sidebar-foot mt-auto border-t border-border px-5 py-4">
        <div className="eyebrow mb-2">状态 / State</div>
        <StatusPill />
      </div>

      {children}
    </aside>
  );
}
