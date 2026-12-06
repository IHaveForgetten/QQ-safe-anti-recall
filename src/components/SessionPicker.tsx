import { useEffect, useMemo, useState } from "react";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Progress } from "./ui/progress";
import { Switch } from "./ui/switch";
import { useApp } from "../app/AppContext";
import type { SessionInfo, SessionProgress } from "../lib/api";
import { formatDateTime } from "../lib/format";

/**
 * "Only record these people and groups": `null` records every conversation, a
 * list records just what it names, and an empty list records nothing. Shown on
 * both the settings page and the wizard, so individual chats can be picked
 * wherever the setting appears.
 */
export function SessionPicker() {
  const { backend, settings, updateSettings } = useApp();
  const restricted = settings.recordSessions != null;
  const selected = settings.recordSessions ?? [];
  const [loaded, setLoaded] = useState<SessionInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [progress, setProgress] = useState<SessionProgress | null>(null);
  const [query, setQuery] = useState("");

  // One row per conversation: should a build ever hand the same chat back
  // twice, duplicate React keys would leave stale rows behind whenever the list
  // is filtered, and the search would look broken.
  const sessions = useMemo(() => {
    const seen = new Set<string>();
    return loaded.filter((s) => {
      const id = `${s.account}|${s.key}`;
      if (seen.has(id)) return false;
      seen.add(id);
      return true;
    });
  }, [loaded]);

  const set = (value: string[] | null) => {
    updateSettings({ recordSessions: value }).catch((error) => console.error("保存设置失败", error));
  };

  const load = () => {
    setLoading(true);
    setProgress({ stage: "准备读取", done: 0, total: 1 });
    backend
      .listSessions((next) => setProgress(next))
      .then((list) => {
        setLoaded(list);
        setProgress(null);
      })
      .catch((error) => {
        console.error("读取会话列表失败", error);
        setProgress(null);
      })
      .finally(() => setLoading(false));
  };

  // The counts behind the one-click scopes are needed as soon as the picker is
  // on screen, so the list is read once on mount.
  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const toggle = (key: string, on: boolean) => {
    const kept = selected.filter((k) => k !== key);
    set(on ? [...kept, key] : kept);
  };

  /** Add every conversation of one kind to the current selection. */
  const addKind = (kind: SessionInfo["kind"]) => {
    const next = [...selected];
    for (const session of sessions) {
      if (session.kind === kind && !next.includes(session.key)) next.push(session.key);
    }
    set(next);
  };

  /** Keep only the conversations of one kind. */
  const onlyKind = (kind: SessionInfo["kind"]) => {
    set(sessions.filter((s) => s.kind === kind).map((s) => s.key));
  };

  const visible = sessions.filter((s) => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return [s.sessionId, s.number ?? "", s.name ?? "", ...s.aliases, s.account, s.key].some((v) => v.toLowerCase().includes(q));
  });

  const groups = sessions.filter((s) => s.kind === "group").length;
  const friends = sessions.length - groups;
  const label = (s: SessionInfo) => s.name ?? (s.kind === "group" ? `群 ${s.sessionId}` : `QQ ${s.number ?? s.sessionId}`);
  const percent = progress && progress.total > 0 ? Math.round((progress.done / progress.total) * 100) : 0;

  return (
    <div className="divide-y divide-border/70">
      <div className="flex items-center justify-between gap-6 py-3.5 first:pt-0 last:pb-0">
        <div className="min-w-0">
          <div className="text-sm font-medium">只记录勾选的会话</div>
          <div className="mt-0.5 text-xs leading-5 text-muted-foreground">
            {restricted
              ? `已勾选 ${selected.length} 个会话；未勾选的会话不会被记录，每次检查也更快。`
              : "关闭时记录本机所有会话——每次检查都要读完整个消息库，会慢不少。"}
          </div>
        </div>
        <Switch checked={restricted} onCheckedChange={(v) => set(v ? selected : null)} aria-label="只记录勾选的会话" />
      </div>

      <div className="space-y-3 py-3.5">
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="ghost" onClick={() => set(null)} disabled={!restricted}>
            记录全部
          </Button>
          <Button size="sm" variant="outline" onClick={() => onlyKind("group")} disabled={groups === 0}>
            只记录群聊{groups > 0 ? `（${groups}）` : ""}
          </Button>
          <Button size="sm" variant="outline" onClick={() => onlyKind("private")} disabled={friends === 0}>
            只记录好友{friends > 0 ? `（${friends}）` : ""}
          </Button>
          <Button size="sm" variant="ghost" onClick={load} disabled={loading}>
            {loading ? "读取中…" : "刷新列表"}
          </Button>
        </div>

        {loading && progress && (
          <div className="space-y-1">
            <Progress value={percent} />
            <p className="font-mono text-xs tabular-nums text-muted-foreground">
              {progress.stage}（{progress.done}/{progress.total}）
            </p>
          </div>
        )}

        {restricted && (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <Input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="搜索 QQ 名、QQ 号或群号"
                className="w-56 text-xs"
                aria-label="搜索会话"
              />
              <Button size="sm" variant="outline" onClick={() => addKind("group")} disabled={groups === 0}>
                全选群聊{groups > 0 ? `（${groups}）` : ""}
              </Button>
              <Button size="sm" variant="outline" onClick={() => addKind("private")} disabled={friends === 0}>
                全选好友{friends > 0 ? `（${friends}）` : ""}
              </Button>
              {selected.length > 0 && (
                <Button size="sm" variant="secondary" onClick={() => set([])}>
                  清空勾选
                </Button>
              )}
            </div>

            {selected.length === 0 && <p className="text-xs text-recall">还没有勾选任何会话：现在不会记录任何消息。</p>}

            <div className="max-h-72 overflow-y-auto border border-border/70">
              {visible.length === 0 ? (
                <p className="p-3 text-xs text-muted-foreground">
                  {loading ? "正在读取会话…" : "没有可显示的会话。QQ 产生新消息后点“刷新列表”。"}
                </p>
              ) : (
                visible.map((s) => (
                  <label
                    key={`${s.account}-${s.key}`}
                    className="flex cursor-pointer items-center gap-3 border-b border-border/50 px-3 py-2 last:border-b-0"
                  >
                    <span className="w-9 shrink-0 text-[11px] text-muted-foreground">{s.kind === "group" ? "群聊" : "好友"}</span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm">{label(s)}</span>
                      <span className="block truncate font-mono text-[11px] text-muted-foreground">
                        {s.kind === "group" ? `群号 ${s.sessionId}` : `QQ ${s.number ?? "未知"}`} · {s.rows} 条 · {formatDateTime(s.lastAt)} · 账号{" "}
                        {s.account}
                      </span>
                      {s.aliases.length > 0 && (
                        <span className="block truncate text-[11px] text-muted-foreground">也叫：{s.aliases.join(" / ")}</span>
                      )}
                    </span>
                    <Switch
                      checked={selected.includes(s.key)}
                      onCheckedChange={(v) => toggle(s.key, v)}
                      aria-label={`记录 ${s.name ?? s.sessionId}`}
                    />
                  </label>
                ))
              )}
            </div>
          </>
        )}

        {!restricted && sessions.length === 0 && !loading && (
          <p className="text-xs text-muted-foreground">还没读到会话：QQ 产生新消息后点“刷新列表”。</p>
        )}
      </div>
    </div>
  );
}
