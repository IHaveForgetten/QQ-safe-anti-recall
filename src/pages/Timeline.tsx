import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, Download, ExternalLink, Inbox, Search, SearchX, X } from "lucide-react";
import { RecallCard } from "../components/RecallCard";
import { Button } from "../components/ui/button";
import { Input } from "../components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../components/ui/select";
import { useApp } from "../app/AppContext";
import type { ChatScope, ExportFormat, RecallEvent, RecallFilter, SessionKind } from "../lib/api";
import { dayLabel } from "../lib/format";
import { cn } from "../lib/utils";

type KindFilter = "all" | SessionKind;
const ALL = "all";

const EXPORT_FORMATS: { id: ExportFormat; label: string; hint: string }[] = [
  { id: "md", label: "Markdown", hint: ".md · 分节引用" },
  { id: "txt", label: "TXT", hint: ".txt · 纯文本" },
  { id: "xlsx", label: "Excel", hint: ".xlsx · 表格" },
  { id: "html", label: "HTML", hint: ".html · 聊天界面" },
];

function groupByDay(recalls: RecallEvent[]): { label: string; items: RecallEvent[] }[] {
  const now = new Date();
  const groups: { label: string; items: RecallEvent[] }[] = [];
  for (const recall of recalls) {
    const label = dayLabel(recall.recalledAt, now);
    const last = groups[groups.length - 1];
    if (last && last.label === label) last.items.push(recall);
    else groups.push({ label, items: [recall] });
  }
  return groups;
}

function Skeleton() {
  return (
    <div className="space-y-3">
      {[0, 1, 2].map((i) => (
        <div key={i} className="h-[132px] animate-pulse border border-border bg-card/60 p-4" style={{ animationDelay: `${i * 120}ms` }}>
          <div className="h-4 w-1/3 bg-muted" />
          <div className="mt-4 h-10 w-4/5 bg-muted" />
          <div className="mt-3 h-3 w-1/2 bg-muted" />
        </div>
      ))}
    </div>
  );
}

function EmptyState({ filtered }: { filtered: boolean }) {
  return (
    <div className="flex animate-recall-in flex-col items-start px-8 py-16 text-left">
      <span className="flex h-12 w-12 items-center justify-center border border-recall bg-card text-recall">
        {filtered ? <SearchX className="h-6 w-6" /> : <Inbox className="h-6 w-6" />}
      </span>
      <h2 className="mt-6 text-heading">{filtered ? "没有符合条件的记录" : "还没有撤回记录"}</h2>
      <p className="mt-2 max-w-md text-body text-muted-foreground">
        {filtered
          ? "换个关键词，或者把「只看未读」和会话筛选放宽一些。"
          : "监控开启后，QQ 里被撤回的消息会留在这里。可以请另一位好友发一条消息再撤回，验证整条链路是否通畅。"}
      </p>
    </div>
  );
}

/** The main page: every revoked message, newest first, grouped by day. */
export function TimelinePage() {
  const { backend, recallVersion, focusedRecallId, requestFocus } = useApp();
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState<KindFilter>(ALL);
  const [unreadOnly, setUnreadOnly] = useState(false);
  const [session, setSession] = useState(ALL);
  const [scope, setScope] = useState<ChatScope>("all");
  const [recalls, setRecalls] = useState<RecallEvent[]>([]);
  const [sessions, setSessions] = useState<{ id: string; title: string }[]>([]);
  const [loading, setLoading] = useState(true);
  const [copied, setCopied] = useState(false);
  const [flash, setFlash] = useState<number | null>(null);
  const [exporting, setExporting] = useState<ExportFormat | null>(null);
  const [exportPath, setExportPath] = useState<string | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);
  const searchTimer = useRef<number | undefined>(undefined);

  const activeFilter: RecallFilter = useMemo(
    () => ({
      kind: kind === ALL ? null : kind,
      unreadOnly,
      sessionId: session === ALL ? null : session,
      query: query.trim() || null,
    }),
    [kind, unreadOnly, session, query],
  );

  const fetchList = useCallback(
    async (filter: RecallFilter) => {
      const list = await backend.listRecalls({ limit: 500, ...filter });
      setRecalls(list);
      return list;
    },
    [backend],
  );

  // Any change (filters, search, a new revoke) reloads the list.
  useEffect(() => {
    let active = true;
    setLoading(true);
    const timer = window.setTimeout(() => {
      fetchList(activeFilter)
        .then(() => active && setLoading(false))
        .catch((error) => console.error("读取撤回记录失败", error));
    }, 120);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [fetchList, activeFilter, recallVersion]);

  // The session filter offers every conversation that ever had a revoke.
  useEffect(() => {
    backend
      .listRecalls({ limit: 500 })
      .then((all) => {
        const seen = new Map<string, string>();
        for (const r of all) if (!seen.has(r.sessionId)) seen.set(r.sessionId, r.sessionName ?? r.sessionId);
        setSessions([...seen].map(([id, title]) => ({ id, title })));
      })
      .catch((error) => console.error("读取会话列表失败", error));
  }, [backend, recallVersion]);

  // Jump to a record when a toast was clicked.
  useEffect(() => {
    if (focusedRecallId == null) return;
    const node = document.getElementById(`recall-${focusedRecallId}`);
    if (!node) return;
    node.scrollIntoView({ behavior: "smooth", block: "center" });
    setFlash(focusedRecallId);
    const timer = window.setTimeout(() => {
      setFlash(null);
      requestFocus(null);
    }, 2600);
    return () => window.clearTimeout(timer);
  }, [focusedRecallId, requestFocus, recalls.length]);

  const groups = useMemo(() => groupByDay(recalls), [recalls]);
  const filtered = kind !== ALL || unreadOnly || session !== ALL || query !== "";

  const markRead = async (id: number, read: boolean) => {
    setRecalls((prev) => prev.map((r) => (r.id === id ? { ...r, read } : r)));
    await backend.markRead([id], read);
    if (unreadOnly) setRecalls((prev) => prev.filter((r) => r.id !== id || !read));
  };
  const remove = async (id: number) => {
    setRecalls((prev) => prev.filter((r) => r.id !== id));
    await backend.deleteRecall(id);
  };
  const copy = async (text: string) => {
    await navigator.clipboard.writeText(text);
    setCopied(true);
    window.clearTimeout(searchTimer.current);
    searchTimer.current = window.setTimeout(() => setCopied(false), 1600);
  };
  const markAll = async () => {
    const ids = recalls.filter((r) => !r.read).map((r) => r.id);
    if (!ids.length) return;
    await backend.markRead(ids, true);
    setRecalls((prev) => prev.map((r) => (ids.includes(r.id) ? { ...r, read: true } : r)));
  };

  const doExport = async (format: ExportFormat) => {
    setExporting(format);
    setExportError(null);
    setExportPath(null);
    try {
      const path = await backend.exportChat(format, {
        scope,
        kind: kind === ALL ? null : kind,
        sessionId: session === ALL ? null : session,
        query: query.trim() || null,
        limit: 0,
      });
      setExportPath(path);
    } catch (error) {
      setExportError(String(error));
    } finally {
      setExporting(null);
    }
  };

  return (
    <div className="mx-auto w-full max-w-[1080px] px-4 pb-14 pt-6 sm:px-8 sm:pt-8">
      <div className="eyebrow">01 / 撤回时间线 · Timeline</div>

      <div className="mt-4 flex flex-wrap items-end justify-between gap-5 border-b border-border pb-6">
        <div>
          <h1 className="text-display">撤回时间线</h1>
          <p className="mt-3 text-body text-muted-foreground">
            共 <span className="metric">{recalls.length}</span> 条
            {recalls.some((r) => !r.read) && (
              <>
                {" · "}
                <span className="metric text-recall">{recalls.filter((r) => !r.read).length}</span> 条未读
              </>
            )}
            {" · 本机只读归档"}
          </p>
        </div>
        <div className="relative w-full sm:w-72">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="搜索原文、会话或发送者"
            aria-label="搜索撤回记录"
            className="h-9 w-full border-border bg-card pl-9 pr-9 text-body shadow-none"
          />
          {query && (
            <button
              type="button"
              onClick={() => setQuery("")}
              aria-label="清空搜索"
              className="absolute right-2 top-1/2 flex h-5 w-5 -translate-y-1/2 cursor-pointer items-center justify-center text-muted-foreground hover:text-foreground"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      </div>

      <div className="mt-5 flex flex-wrap items-center gap-2">
        <div className="flex items-center border border-border" role="group" aria-label="会话类型">
          {(
            [
              [ALL, "全部"],
              ["group", "群聊"],
              ["private", "私聊"],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              onClick={() => setKind(value)}
              className={cn(
                "h-8 cursor-pointer px-4 text-xs font-semibold tracking-wide transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                kind === value ? "bg-primary text-primary-foreground" : "bg-card text-muted-foreground hover:text-foreground",
              )}
            >
              {label}
            </button>
          ))}
        </div>

        <button
          type="button"
          onClick={() => setUnreadOnly((v) => !v)}
          aria-pressed={unreadOnly}
          className={cn(
            "inline-flex h-8 cursor-pointer items-center gap-2 border px-3 text-xs font-semibold transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
            unreadOnly ? "border-recall bg-recall text-recall-foreground" : "border-border bg-card text-muted-foreground hover:text-foreground",
          )}
        >
          <span className={cn("dot", unreadOnly ? "bg-current" : "bg-border")} />
          只看未读
        </button>

        <Select value={session} onValueChange={setSession}>
          <SelectTrigger className="h-8 w-[180px] text-xs">
            <SelectValue placeholder="全部会话" />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>全部会话</SelectItem>
            {sessions.map((s) => (
              <SelectItem key={s.id} value={s.id}>
                <span className="block max-w-[180px] truncate">{s.title}</span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>

        {recalls.some((r) => !r.read) && (
          <Button variant="ghost" size="sm" onClick={() => void markAll()} className="text-muted-foreground">
            <Check className="h-3.5 w-3.5" />
            全部已读
          </Button>
        )}
      </div>

      {/* Export: revoke records or every message QQ holds. */}
      <section className="mt-7 border-t border-border pt-4" aria-label="导出聊天记录">
        <div className="flex flex-wrap items-center gap-2">
          <span className="eyebrow mr-2">导出 / Export</span>
          <div className="flex items-center border border-border" role="group" aria-label="导出范围">
            {(
              [
                ["all", "全部聊天记录"],
                ["recalls", "仅撤回记录"],
              ] as const
            ).map(([value, label]) => (
              <button
                key={value}
                type="button"
                onClick={() => setScope(value)}
                aria-pressed={scope === value}
                className={cn(
                  "h-8 cursor-pointer px-3 text-xs font-semibold transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                  scope === value
                    ? "bg-primary text-primary-foreground"
                    : "bg-card text-muted-foreground hover:text-foreground",
                )}
              >
                {label}
              </button>
            ))}
          </div>
          <span className="mx-1 hidden h-4 w-px bg-border sm:block" />
          {EXPORT_FORMATS.map((item) => (
            <Button
              key={item.id}
              variant="outline"
              size="sm"
              title={item.hint}
              disabled={exporting !== null}
              onClick={() => void doExport(item.id)}
              className="font-mono text-[11px] tracking-wide"
            >
              <Download className="h-3.5 w-3.5" />
              {exporting === item.id ? (scope === "all" ? "导出中…（全量）" : "导出中…") : item.label}
            </Button>
          ))}
        </div>
        <p className="mt-2 max-w-3xl text-[11px] leading-5 text-muted-foreground">
          {scope === "all"
            ? "全部聊天记录：读取 QQ 消息库里所有会话的全部消息，包含未撤回的消息、图片、文件、视频与表情；撤回的消息会带红色标记。本机约 16 万行，首次导出可能需要 30 秒以上。图片与可找到的附件保存在同目录的 media 文件夹，HTML 请与它一起保留。"
            : "仅撤回记录：导出时间线中的撤回记录，附带已保全的图片。按当前会话类型、会话与关键词筛选。"}
        </p>
        {exportPath && (
          <div className="mt-3 flex flex-wrap items-center gap-3 border-l-2 border-success bg-card px-3 py-2 text-xs">
            <span className="font-semibold text-success">已导出</span>
            <code className="min-w-0 flex-1 break-all font-mono text-muted-foreground">{exportPath}</code>
            <Button variant="ghost" size="sm" onClick={() => void backend.openExportDir()} className="text-muted-foreground">
              <ExternalLink className="h-3.5 w-3.5" />
              打开导出目录
            </Button>
          </div>
        )}
        {exportError && (
          <div className="mt-3 border-l-2 border-destructive bg-card px-3 py-2 text-xs text-destructive">导出失败：{exportError}</div>
        )}
      </section>

      {loading ? (
        <div className="mt-7">
          <Skeleton />
        </div>
      ) : recalls.length === 0 ? (
        <div className="surface mt-7">
          <EmptyState filtered={filtered} />
        </div>
      ) : (
        <div className="relative mt-7 pl-7 before:absolute before:bottom-6 before:left-[3px] before:top-2 before:w-px before:bg-muted-foreground/40">
          {groups.map((group) => (
            <section key={group.label} className="relative pb-2">
              <div className="sticky top-0 z-10 -mx-2 mb-3 flex items-center gap-2 bg-background/95 px-2 py-1.5">
                <span className="border border-border bg-card px-2.5 py-0.5 font-mono text-[11px] font-semibold uppercase tracking-[0.1em] text-muted-foreground">
                  {group.label}
                </span>
                <span className="h-px flex-1 bg-border" />
              </div>
              <div className="space-y-3">
                {group.items.map((recall) => (
                  <div key={recall.id} id={`recall-${recall.id}`}>
                    <RecallCard
                      recall={recall}
                      highlighted={flash === recall.id}
                      onCopy={(text) => void copy(text)}
                      onMarkRead={(id, read) => void markRead(id, read)}
                      onDelete={(id) => void remove(id)}
                    />
                  </div>
                ))}
              </div>
            </section>
          ))}
        </div>
      )}

      <div
        className={cn(
          "pointer-events-none fixed bottom-12 left-1/2 z-40 -translate-x-1/2 border border-foreground bg-foreground px-3.5 py-1.5 text-xs font-semibold text-background transition-all duration-200",
          copied ? "translate-y-0 opacity-100" : "translate-y-2 opacity-0",
        )}
        role="status"
      >
        原文已复制到剪贴板
      </div>
    </div>
  );
}
