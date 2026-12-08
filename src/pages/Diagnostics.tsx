import { useEffect, useState } from "react";
import { Check, ClipboardList, Download, RefreshCw, TriangleAlert } from "lucide-react";
import { Badge } from "../components/ui/badge";
import { Button } from "../components/ui/button";
import { useApp } from "../app/AppContext";
import type { Diagnostics, KeyForm } from "../lib/api";
import { formatBytes, formatDateTime, maskId } from "../lib/format";
import { cn } from "../lib/utils";

const FORM_LABELS: Record<KeyForm, string> = {
  raw_key_salt_sha1: "密钥+盐，HMAC-SHA1",
  raw_key_salt: "密钥+盐，默认参数",
  raw_key_only: "仅密钥",
  passphrase: "口令形态",
};

/** Account numbers never leave this page unmasked, not even inside paths. */
function maskPath(path: string, accounts: { account: string }[]): string {
  let masked = path;
  for (const a of accounts) masked = masked.split(a.account).join(maskId(a.account));
  return masked;
}

function buildReport(d: Diagnostics, accounts: { account: string }[]): string {
  const lines = [
    "QQ-safe-anti-recall 诊断报告（已脱敏）",
    `生成时间: ${formatDateTime(Math.floor(Date.now() / 1000))}`,
    `应用版本: ${d.appVersion}`,
    `QQ 程序目录: ${d.qqDir ?? "未从注册表检测到"}`,
    `QQ 启动器版本: ${d.qqLauncherVersion ?? "未知"}`,
    `QQ 内核版本: ${d.qqKernelVersions.join("、") || "未知"}`,
    `数据目录: ${maskPath(d.tencentFilesDir, accounts)}`,
    "",
    "账号:",
    ...d.accounts.map((a) => {
      const form = d.keyForms[a.account];
      return `  - ${a.masked}${a.enabled ? "" : "（已排除）"}  密钥: ${a.hasKey ? `已就绪${form ? `（${FORM_LABELS[form]}）` : ""}` : "待提取"}  消息库 ${formatBytes(a.dbBytes)}  最近校验 ${a.lastVerifiedAt ? formatDateTime(a.lastVerifiedAt) : "尚未"}`;
    }),
    "",
    "消息表:",
    ...d.tables.map(
      (t) =>
        `  - ${t.name} (${t.kind ?? "未识别"}) 约 ${(t.rows ?? 0).toLocaleString("zh-CN")} 行，排序列 ${t.keyColumn || "无"}${t.withoutRowid ? "（WITHOUT ROWID）" : ""}\n    列: ${t.columns.map((c) => c.name).join(", ") || "无"}`,
    ),
    "",
    "运行:",
    `  检查次数 ${d.polls}，全量复制 ${d.fullCopies} 次，上次耗时 ${d.lastCheckMs ?? "—"} ms`,
    `  上次检查 ${d.lastCheckAt ? formatDateTime(d.lastCheckAt) : "尚未"}`,
    `  近期错误: ${d.recentErrors.length ? "" : "无"}`,
    ...d.recentErrors.map((e) => `    - ${formatDateTime(e.at)} ${e.message}`),
  ];
  return lines.join("\n");
}

function Block({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="surface animate-recall-in p-5">
      <h2 className="text-[15px] font-medium">{title}</h2>
      <dl className="mt-3 space-y-2 text-sm">{children}</dl>
    </section>
  );
}

function Field({ label, children, mono }: { label: string; children: React.ReactNode; mono?: boolean }) {
  return (
    <div className="grid grid-cols-[96px_1fr] gap-x-4 gap-y-0.5">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className={cn("min-w-0 break-all", mono && "font-mono text-xs leading-6")}>{children}</dd>
    </div>
  );
}

/** Read-only view of everything that helps when QQ changes under us. */
export function DiagnosticsPage() {
  const { backend, status } = useApp();
  const [diag, setDiag] = useState<Diagnostics | null>(null);
  const [copied, setCopied] = useState<"copy" | "save" | null>(null);
  const accounts = diag?.accounts ?? status.accounts;

  const load = () => backend.getDiagnostics().then(setDiag, (error) => console.error("读取诊断信息失败", error));
  useEffect(() => {
    load();
    // A changed monitoring state usually means keys or accounts changed too.
  }, [backend, status.state, status.accounts.length]);

  const flash = (kind: "copy" | "save") => {
    setCopied(kind);
    window.setTimeout(() => setCopied((c) => (c === kind ? null : c)), 2000);
  };

  const copyReport = async () => {
    if (!diag) return;
    await navigator.clipboard.writeText(buildReport(diag, accounts)).catch((error) => console.error("复制失败", error));
    flash("copy");
  };

  const exportJson = async () => {
    if (!diag) return;
    const text = JSON.stringify({ generatedAt: formatDateTime(Math.floor(Date.now() / 1000)), ...diag }, null, 2);
    await backend.saveDiagnostics(text).catch((error) => console.error("导出失败", error));
    flash("save");
  };

  return (
    <div className="mx-auto w-full max-w-[760px] px-4 pb-10 sm:px-6">
      <div className="flex flex-wrap items-end gap-3 pt-5">
        <div>
          <h1 className="text-heading">诊断</h1>
          <p className="mt-0.5 text-sm text-muted-foreground">只读的环境信息。QQ 升级后如果出了问题，这里的报告能帮助快速定位。</p>
        </div>
        <div className="ml-auto flex items-center gap-2">
          <Button size="sm" variant="ghost" onClick={() => void load()} className="text-muted-foreground">
            <RefreshCw className={cn(diag === null && "animate-spin")} />
            重新检测
          </Button>
          <Button size="sm" variant="outline" onClick={() => void copyReport()}>
            {copied === "copy" ? <Check className="text-success" /> : <ClipboardList />}
            复制脱敏报告
          </Button>
          <Button size="sm" variant="outline" onClick={() => void exportJson()}>
            {copied === "save" ? <Check className="text-success" /> : <Download />}
            导出 JSON
          </Button>
        </div>
      </div>

      {!diag ? (
        <div className="surface mt-5 h-40 animate-pulse" />
      ) : (
        <div className="mt-5 space-y-4">
          <Block title="环境">
            <Field label="QQ 程序" mono>
              {diag.qqDir ?? "未在注册表中找到 QQ 的安装信息（不影响使用）"}
            </Field>
            <Field label="QQ 版本">
              内核 {diag.qqKernelVersions.at(-1) ?? "未知"}
              {diag.qqLauncherVersion && <span className="text-muted-foreground">（启动器 {diag.qqLauncherVersion}）</span>}
            </Field>
            <Field label="数据目录" mono>
              {maskPath(diag.tencentFilesDir, accounts)}
            </Field>
            <Field label="本工具版本">
              <span className="font-mono text-xs">v{diag.appVersion}</span>
            </Field>
          </Block>

          <Block title="账号与密钥">
            {diag.accounts.length === 0 && <p className="text-muted-foreground">尚未发现账号，请先登录 QQ。</p>}
            {diag.accounts.map((a) => {
              const form = diag.keyForms[a.account];
              return (
                <div key={a.account} className="rounded-lg border border-border/70 bg-muted/40 p-3">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-sm font-medium">{a.masked}</span>
                    {a.hasKey ? <Badge variant="success">密钥已就绪</Badge> : <Badge variant="recall">待提取密钥</Badge>}
                    {!a.enabled && <Badge variant="secondary">已排除</Badge>}
                    <span className="ml-auto text-xs tabular-nums text-muted-foreground">消息库 {formatBytes(a.dbBytes)}</span>
                  </div>
                  <div className="mt-1.5 font-mono text-xs leading-5 text-muted-foreground">{maskPath(a.dbPath, accounts)}</div>
                  <div className="mt-1 text-xs text-muted-foreground">
                    {form ? `密钥形态：${FORM_LABELS[form]}` : "尚未确定密钥形态"}
                    {a.lastVerifiedAt ? ` · 最近校验 ${formatDateTime(a.lastVerifiedAt)}` : ""}
                  </div>
                </div>
              );
            })}
          </Block>

          <Block title="消息表结构">
            {diag.tables.length === 0 && <p className="text-muted-foreground">还没有读到消息表。</p>}
            {diag.tables.map((t) => (
              <div key={t.name} className="rounded-lg border border-border/70 bg-muted/40 p-3">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-mono text-sm font-medium">{t.name}</span>
                  {t.kind === "group" ? <Badge variant="default">群聊</Badge> : t.kind === "private" ? <Badge variant="private">私聊</Badge> : <Badge variant="secondary">未使用</Badge>}
                  <span className="ml-auto text-xs tabular-nums text-muted-foreground">约 {(t.rows ?? 0).toLocaleString("zh-CN")} 行</span>
                </div>
                <div className="mt-2 flex flex-wrap gap-1">
                  {t.columns.map((c) => (
                    <span key={c.name} className="rounded bg-background px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                      {c.name}
                      <span className="opacity-60">{c.declared ? `:${c.declared}` : ""}</span>
                    </span>
                  ))}
                </div>
                <div className="mt-2 font-mono text-[11px] text-muted-foreground">
                  排序列 {t.keyColumn || "无"}
                  {t.withoutRowid ? " · WITHOUT ROWID" : ""}
                </div>
              </div>
            ))}
          </Block>

          <Block title="运行统计">
            <Field label="检查">
              共 {diag.polls} 次，全量复制 {diag.fullCopies} 次
            </Field>
            <Field label="上次检查">
              {diag.lastCheckAt ? `${formatDateTime(diag.lastCheckAt)} · ${diag.lastCheckMs ?? "—"} ms` : "尚未检查"}
            </Field>
            <div className="pt-1">
              <dt className="text-muted-foreground">近期错误</dt>
              <dd className="mt-1">
                {diag.recentErrors.length === 0 ? (
                  <span className="inline-flex items-center gap-1.5 text-success">
                    <Check className="h-3.5 w-3.5" />
                    一切正常
                  </span>
                ) : (
                  <ul className="space-y-1.5">
                    {diag.recentErrors.map((e, i) => (
                      <li key={i} className="flex gap-2 rounded-lg border border-destructive/25 bg-destructive/5 px-3 py-2 text-xs">
                        <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0 text-destructive" />
                        <span>
                          <span className="font-mono text-muted-foreground">{formatDateTime(e.at)}</span> {e.message}
                          <span className="block text-muted-foreground">{e.advice}</span>
                        </span>
                      </li>
                    ))}
                  </ul>
                )}
              </dd>
            </div>
          </Block>
        </div>
      )}

      <div
        className={cn(
          "pointer-events-none fixed bottom-12 left-1/2 z-40 -translate-x-1/2 border border-foreground bg-foreground px-3.5 py-1.5 text-xs font-semibold text-background transition-all duration-200",
          copied ? "translate-y-0 opacity-100" : "translate-y-2 opacity-0",
        )}
        role="status"
      >
        {copied === "save" ? "已保存到数据目录" : "报告已复制到剪贴板"}
      </div>
    </div>
  );
}
