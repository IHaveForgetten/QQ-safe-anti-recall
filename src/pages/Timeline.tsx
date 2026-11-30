import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, Inbox, SearchX } from "lucide-react";
import { RecallCard } from "../components/RecallCard";
import { Button } from "../components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "../components/ui/select";
import { useApp } from "../app/AppContext";
import type { RecallEvent, RecallFilter, SessionKind } from "../lib/api";
import { dayLabel } from "../lib/format";
import { cn } from "../lib/utils";

type KindFilter = "all" | SessionKind;
const ALL = "all";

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
        <div key={i} className="h-[132px] animate-pulse rounded-xl border border-border/70 bg-card/60 p-4" style={{ animationDelay: `${i * 120}ms` }}>
          <div className="h-4 w-1/3 rounded bg-muted" />
          <div className="mt-4 h-10 w-4/5 rounded-lg bg-muted" />
          <div className="mt-3 h-3 w-1/2 rounded bg-muted" />
        </div>
      ))}
    </div>
  );
}

function EmptyState({ filtered }: { filtered: boolean }) {
  return (
    <div className="flex animate-recall-in flex-col items-center px-6 py-14 text-center">
      <span className="flex h-16 w-16 items-center justify-center rounded-2xl border border-border/80 bg-card text-recall shadow-sm">
        {filtered ? <SearchX className="h-7 w-7" /> : <Inbox className="h-7 w-7" />}
      </span>
      <h2 className="mt-5 text-heading">{filtered ? "没有符合条件的记录" : "还没有撤回记录"}</h2>
      <p className="mt-2 max-w-md text-sm leading-6 text-muted-foreground">
        {filtered
          ? "换个关键词，或者把“只看未读”和会话筛选放宽一些。"
          : "监控开启后，QQ 里被撤回的消息会留在这里。可以请另一位好友发一条消息再撤回，验证整条链路是否通畅。"}
      </p>
    </div>
  );
}

/** The main page: every revoked message, newest first, grouped by day. */
export function TimelinePage({ query }: { query: string }) {
  const { backend, recallVersion, focusedRecallId, requestFocus } = useApp();
  const [kind, setKind] = useState<KindFilter>(ALL);
  const [unreadOnly, setUnreadOnly] = useState(false);
  const [session, setSession] = useState(ALL);
  const [recalls, setRecalls] = useState<RecallEvent[]>([]);
  const [sessions, setSessions] = useState<{ id: string; title: string }[]>([]);
  const [loading, setLoading] = useState(true);
  const [copied, setCopied] = useState(false);
  const [flash, setFlash] = useState<number | null>(null);
  const searchTimer = useRef<number | undefined>(undefined);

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
      fetchList({ kind: kind === ALL ? null : kind, unreadOnly, sessionId: session === ALL ? null : session, query: query || null })
        .then(() => active && setLoading(false))
        .catch((error) => console.error("读取撤回记录失败", error));
    }, 120);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [fetchList, kind, unreadOnly, session, query, recallVersion]);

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

  return (
    <div className="mx-auto w-full max-w-[820px] px-6 pb-10">
      <div className="flex flex-wrap items-center gap-3 pt-5">
        <div>
          <h1 className="text-heading">撤回时间线</h1>
          <p className="mt-0.5 text-sm text-muted-foreground">
            共 <span className="tabular-nums text-foreground">{recalls.length}</span> 条
            {recalls.some((r) => !r.read) && (
              <>
                ，<span className="tabular-nums text-recall">{recalls.filter((r) => !r.read).length}</span> 条未读
              </>
            )}
          </p>
        </div>

        <div className="ml-auto flex flex-wrap items-center gap-2">
          <div className="flex items-center rounded-lg border border-border bg-muted/60 p-0.5" role="group" aria-label="会话类型">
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
                  "h-7 cursor-pointer rounded-md px-3 text-xs font-medium transition-all duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                  kind === value ? "bg-card text-foreground shadow-sm" : "text-muted-foreground hover:text-foreground",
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
              "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition-all duration-200 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
              unreadOnly ? "border-recall/40 bg-recall/10 text-recall" : "border-border bg-card text-muted-foreground hover:text-foreground",
            )}
          >
            <span className={cn("dot", unreadOnly ? "bg-recall" : "bg-border")} />
            只看未读
          </button>

          <Select value={session} onValueChange={setSession}>
            <SelectTrigger className="h-8 w-[168px] text-xs">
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
      </div>

      {loading ? (
        <div className="mt-6">
          <Skeleton />
        </div>
      ) : recalls.length === 0 ? (
        <div className="surface mt-6">
          <EmptyState filtered={filtered} />
        </div>
      ) : (
        <div className="relative mt-6 pl-7 before:absolute before:bottom-6 before:left-[3px] before:top-2 before:w-px before:bg-border">
          {groups.map((group) => (
            <section key={group.label} className="relative pb-2">
              <div className="sticky top-14 z-10 -mx-2 mb-3 flex items-center gap-2 px-2 py-1.5">
                <span className="rounded-full border border-border/70 bg-card/85 px-2.5 py-0.5 text-xs font-medium text-muted-foreground backdrop-blur-md">
                  {group.label}
                </span>
                <span className="h-px flex-1 bg-gradient-to-r from-border/70 to-transparent" />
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
          "pointer-events-none fixed bottom-12 left-1/2 z-40 -translate-x-1/2 rounded-full bg-foreground px-3.5 py-1.5 text-xs font-medium text-background shadow-lg transition-all duration-300",
          copied ? "translate-y-0 opacity-100" : "translate-y-2 opacity-0",
        )}
        role="status"
      >
        原文已复制到剪贴板
      </div>
    </div>
  );
}
