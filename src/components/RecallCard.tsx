import { useState } from "react";
import {
  Check,
  CheckCheck,
  Copy,
  ExternalLink,
  FileSpreadsheet,
  Film,
  HelpCircle,
  ImageIcon,
  MessageSquareDashed,
  Sticker,
  Trash2,
  Volume2,
} from "lucide-react";
import { Badge } from "./ui/badge";
import { Button } from "./ui/button";
import { MediaImage } from "./MediaImage";
import { useApp } from "../app/AppContext";
import { SessionBadge } from "./StatusPill";
import type { RecallEvent, RecalledContent } from "../lib/api";
import { confidenceLabel, contentSummary, contentTitle, formatBytes, formatTime, sessionTitle } from "../lib/format";
import { cn } from "../lib/utils";

function ContentIcon({ content, className }: { content: RecalledContent; className?: string }) {
  const cls = cn("h-4 w-4 shrink-0", className);
  switch (content.kind) {
    case "image":
      return <ImageIcon className={cls} />;
    case "video":
      return <Film className={cls} />;
    case "file":
      return <FileSpreadsheet className={cls} />;
    case "sticker":
      return <Sticker className={cls} />;
    case "not_archived":
      return <HelpCircle className={cls} />;
    case "other":
      return content.label.includes("语音") ? <Volume2 className={cls} /> : <MessageSquareDashed className={cls} />;
    default:
      return null;
  }
}

interface RecallCardProps {
  recall: RecallEvent;
  highlighted?: boolean;
  onCopy: (text: string) => void;
  onMarkRead: (id: number, read: boolean) => void;
  onDelete: (id: number) => void;
}

/** One revoked message: who, where, what was taken back, and how sure we are. */
export function RecallCard({ recall, highlighted, onCopy, onMarkRead, onDelete }: RecallCardProps) {
  const [expanded, setExpanded] = useState(false);
  const { backend } = useApp();
  const { content } = recall;
  const archived = content.kind !== "not_archived";
  const savedAttachment = content.kind === "video" || content.kind === "file" ? content.localPath : null;
  const title = sessionTitle(recall.sessionKind, recall.sessionId, recall.sessionName);
  const recaller =
    recall.recallerName ?? (recall.recallerId === recall.senderId ? recall.senderName : null) ?? "对方";
  const copied = () => onCopy(contentSummary(content));

  return (
    <article
      className={cn(
        "group relative animate-recall-in border bg-card p-5 transition-colors duration-150",
        recall.read ? "border-border" : "border-border border-l-2 border-l-recall",
        highlighted && "ring-2 ring-primary/60 ring-offset-2 ring-offset-background",
      )}
    >
      <span
        className={cn("absolute -left-[27px] top-[26px] dot", recall.read ? "bg-border" : "bg-recall")}
        aria-label={recall.read ? "已读" : "未读"}
      />

      <div className="flex items-start gap-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
          <SessionBadge kind={recall.sessionKind} />
          <h3 className="truncate text-[15px] font-medium leading-6">{title}</h3>
          <span className="text-muted-foreground">·</span>
          <span className="truncate text-sm text-muted-foreground">
            {recall.senderName ?? "未知发送者"}
            {recall.senderIsSelf && <span className="ml-1 text-xs text-primary">（我）</span>}
          </span>
        </div>
        <time className="shrink-0 text-xs tabular-nums text-muted-foreground" title={new Date(recall.recalledAt * 1000).toLocaleString("zh-CN")}>
          {formatTime(recall.recalledAt)}
        </time>
      </div>

      {/* what was taken back */}
      <div className="mt-3">
        {content.kind === "text" ? (
          <blockquote className="quoted line-clamp-2 px-3 py-2 text-[14px] leading-6 text-foreground transition-all duration-200 group-hover:line-clamp-none">
            {content.text}
          </blockquote>
        ) : (
          <>
            <div className="flex items-center gap-3 border border-dashed border-border bg-muted/50 px-3 py-2.5">
              <span className="flex h-9 w-9 shrink-0 items-center justify-center bg-recall/10 text-recall">
                <ContentIcon content={content} />
              </span>
              <div className="min-w-0">
                <div className="text-xs font-medium text-muted-foreground">{contentTitle(content)}</div>
                <div className="truncate text-sm">{contentSummary(content)}</div>
              </div>
              {content.kind === "file" && content.size != null && (
                <span className="ml-auto shrink-0 text-xs tabular-nums text-muted-foreground">{formatBytes(content.size)}</span>
              )}
            </div>
            {content.kind === "image" &&
              (content.localPath ? (
                <MediaImage path={content.localPath} alt={content.fileName ?? "被撤回的图片"} />
              ) : (
                <p className="mt-2 text-xs text-muted-foreground">
                  这张图片未被保全：可能早于图片防撤回功能启用，或 QQ 未在本机留下原图。
                </p>
              ))}
            {(content.kind === "video" || content.kind === "file") &&
              (savedAttachment ? (
                <div className="mt-2 flex flex-wrap items-center gap-2">
                  <Button size="sm" variant="outline" onClick={() => void backend.openMediaFile(savedAttachment)}>
                    <ExternalLink className="h-3.5 w-3.5" />
                    打开保全的文件
                  </Button>
                  <span className="text-xs text-muted-foreground">附件已复制到本机 media 目录，QQ 清理缓存也不会丢。</span>
                </div>
              ) : (
                <p className="mt-2 text-xs text-muted-foreground">
                  这个附件未被保全：可能早于附件保全功能启用，或 QQ 未在本机留下缓存。
                </p>
              ))}
          </>
        )}
        {!archived && (
          <p className="mt-2 text-xs leading-5 text-muted-foreground">
            这条消息在工具开始监控之前就已存在，原文没有被留痕；上面显示的是 QQ 的撤回提示。
          </p>
        )}
      </div>

      {/* context line */}
      <div className="mt-2.5 flex items-center gap-2 text-xs text-muted-foreground">
        <span>
          <span className="text-recall">{recaller}</span> 撤回
          {recall.sentAt > 0 && <span> · 发送于 {formatTime(recall.sentAt)}</span>}
        </span>
        <span className="h-3 w-px bg-border" />
        <ConfidenceTag confidence={recall.confidence} />
      </div>

      {/* hover actions */}
      <div
        className={cn(
          "absolute bottom-3 right-3 flex items-center gap-0.5 border border-border bg-card p-0.5 transition-all duration-200",
          expanded ? "opacity-100" : "opacity-0 translate-y-1 pointer-events-none group-hover:opacity-100 group-hover:translate-y-0 group-hover:pointer-events-auto focus-within:opacity-100 focus-within:translate-y-0 focus-within:pointer-events-auto",
        )}
      >
        {archived && (
          <button type="button" onClick={copied} title="复制原文" className="icon-action">
            <Copy />
          </button>
        )}
        <button
          type="button"
          onClick={() => onMarkRead(recall.id, !recall.read)}
          title={recall.read ? "标为未读" : "标为已读"}
          className="icon-action"
        >
          {recall.read ? <Check /> : <CheckCheck />}
        </button>
        <button type="button" onClick={() => onDelete(recall.id)} title="删除这条记录" className="icon-action hover:text-destructive">
          <Trash2 />
        </button>
      </div>

      <button
        type="button"
        onClick={() => setExpanded((v) => !v)}
        aria-expanded={expanded}
        className="mt-1 cursor-pointer text-xs text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring rounded"
      >
        {expanded ? "收起详情" : "查看详情"}
      </button>

      {expanded && (
        <dl className="mt-3 grid animate-recall-in grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 bg-muted p-3 font-mono text-xs">
          <dt className="text-muted-foreground">会话 ID</dt>
          <dd className="break-all">{recall.sessionId}</dd>
          <dt className="text-muted-foreground">发送者 ID</dt>
          <dd className="break-all">{recall.senderId}</dd>
          <dt className="text-muted-foreground">撤回时间</dt>
          <dd>{new Date(recall.recalledAt * 1000).toLocaleString("zh-CN")}</dd>
        </dl>
      )}
    </article>
  );
}

function ConfidenceTag({ confidence }: { confidence: RecallEvent["confidence"] }) {
  if (confidence === "exact") {
    return (
      <span className="inline-flex items-center gap-1 text-success">
        <Check className="h-3 w-3" />
        {confidenceLabel(confidence)}
      </span>
    );
  }
  return (
    <Badge variant={confidence === "inferred" ? "outline" : "secondary"} className="font-normal">
      {confidenceLabel(confidence)}
    </Badge>
  );
}
