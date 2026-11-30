import { useCallback, useEffect, useRef, useState } from "react";
import { getBackend } from "../lib/bridge";
import { sampleRecalls } from "../lib/sample-data";
import type { RecallEvent, ToastPayload } from "../lib/api";
import { contentSummary, formatClock, sessionTitle } from "../lib/format";
import { cn } from "../lib/utils";

/** Seconds a reminder card stays on screen. */
export const TOAST_SECONDS = 6;
const TICK_MS = 100;

interface Card {
  id: string;
  event: RecallEvent;
  showText: boolean;
  leftMs: number;
}

/**
 * Reminder cards, shown in one small frameless window near the tray. Several
 * can be stacked; each has its own countdown, paused while hovered.
 */
export function ToastPage() {
  const backend = getBackend();
  const isPreview = !("__TAURI_INTERNALS__" in window);
  const [cards, setCards] = useState<Card[]>(() =>
    isPreview
      ? [{ id: "preview", event: sampleRecalls()[0], showText: true, leftMs: TOAST_SECONDS * 1000 }]
      : [],
  );
  const [hovered, setHovered] = useState<string | null>(null);
  const hasShown = useRef(false);
  const dismissed = useRef(false);

  const pushCard = useCallback((payload: ToastPayload) => {
    hasShown.current = true;
    dismissed.current = false;
    const prefix = `${payload.event.id}-`;
    const card: Card = {
      id: `${prefix}${Date.now()}`,
      event: payload.event,
      showText: payload.showText,
      leftMs: TOAST_SECONDS * 1000,
    };
    // One card per record; the window fits three, older ones are replaced.
    setCards((prev) => [...prev.filter((c) => !c.id.startsWith(prefix)).slice(-2), card]);
  }, []);

  // The window may have been created before this page finished loading, in
  // which case the emit was not heard. Ask the shell for anything queued.
  useEffect(() => {
    if (isPreview) return;
    backend
      .takeToast()
      .then((pending) => pending.forEach(pushCard))
      .catch((error) => console.error("读取待显示提醒失败", error));
  }, [backend, isPreview, pushCard]);

  useEffect(() => backend.onToast(pushCard), [backend, pushCard]);

  // No card and no queued notification: never leave a blank window on screen.
  useEffect(() => {
    if (isPreview) return;
    const timer = window.setTimeout(() => {
      if (!hasShown.current && !dismissed.current) {
        dismissed.current = true;
        backend.dismissToast().catch((error) => console.error("关闭提醒失败", error));
      }
    }, (TOAST_SECONDS + 3) * 1000);
    return () => window.clearTimeout(timer);
  }, [backend, isPreview]);

  useEffect(() => {
    if (isPreview || cards.length === 0) return;
    const timer = window.setInterval(() => {
      setCards((prev) =>
        prev
          .map((card) =>
            card.id === hovered ? card : { ...card, leftMs: Math.max(0, card.leftMs - TICK_MS) },
          )
          .filter((card) => card.leftMs > 0),
      );
    }, TICK_MS);
    return () => window.clearInterval(timer);
  }, [cards.length, hovered, isPreview]);

  useEffect(() => {
    if (!hasShown.current || isPreview || cards.length > 0 || dismissed.current) return;
    dismissed.current = true;
    backend.dismissToast().catch((error) => console.error("关闭提醒失败", error));
  }, [cards.length, isPreview, backend]);

  const openRecord = (event: RecallEvent) => {
    backend.focusRecall(event.id).catch((error) => console.error("打开主窗口失败", error));
    backend.dismissToast().catch((error) => console.error("关闭提醒失败", error));
    setCards([]);
  };

  return (
    <div className="pointer-events-none flex h-screen w-screen flex-col justify-end gap-2 px-2 pb-2">
      {cards.map((card) => {
        const { event, showText } = card;
        const hidden = !showText || event.content.kind !== "text";
        return (
          <div
            key={card.id}
            role="status"
            onMouseEnter={() => setHovered(card.id)}
            onMouseLeave={() => setHovered(null)}
            onClick={() => openRecord(event)}
            className="group pointer-events-auto relative animate-toast-in cursor-pointer select-none overflow-hidden rounded-xl border border-recall/35 bg-card/95 p-3.5 text-card-foreground shadow-[0_18px_48px_-16px_rgba(0,0,0,0.5)] backdrop-blur-xl transition-transform duration-200 hover:scale-[1.015]"
          >
            <div className="flex items-center gap-2">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-recall text-recall-foreground">
                <svg
                  viewBox="0 0 24 24"
                  className="h-3.5 w-3.5"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.4"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden
                >
                  <path d="M20 11.5a7.5 7.5 0 0 1-10.9 6.7L4 19.5l1.4-4.6A7.5 7.5 0 1 1 20 11.5z" />
                  <path d="M12.5 14.5 9.8 11.8 12.5 9" />
                </svg>
              </span>
              <span className="truncate text-[13px] font-medium">
                {event.sessionKind === "group" ? "群聊 · " : ""}
                {sessionTitle(event.sessionKind, event.sessionId, event.sessionName)}
                <span className="text-muted-foreground"> · {event.senderName ?? "有人"}</span>
              </span>
              <time className="ml-auto shrink-0 font-mono text-[11px] text-muted-foreground">
                {formatClock(event.recalledAt)}
              </time>
            </div>

            <div className="quoted mt-2.5 line-clamp-2 rounded-r-lg px-2.5 py-1.5 text-[13px] leading-5">
              {hidden ? (
                <span className="text-muted-foreground">
                  {event.content.kind === "text" ? "已隐藏消息原文" : contentSummary(event.content)}
                </span>
              ) : (
                contentSummary(event.content)
              )}
            </div>

            <div className="mt-2 flex items-center gap-2 text-[11px] text-muted-foreground">
              <span>
                {event.recallerName ? `${event.recallerName} 撤回了一条消息` : "一条消息被撤回"}
                {event.senderIsSelf && " · 你发的"}
              </span>
              <span className="ml-auto">{hovered === card.id ? "已暂停" : `${Math.ceil(card.leftMs / 1000)} 秒`}</span>
            </div>

            <div className="absolute inset-x-0 bottom-0 h-[3px] bg-primary/15">
              <div
                className={cn("h-full bg-recall", hovered !== card.id && "transition-[width] duration-100 ease-linear")}
                style={{ width: `${((TOAST_SECONDS * 1000 - card.leftMs) / (TOAST_SECONDS * 1000)) * 100}%` }}
              />
            </div>
          </div>
        );
      })}
    </div>
  );
}
