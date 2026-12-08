import { useEffect, useState } from "react";
import { ArrowLeft, ArrowRight, Check, Filter, FolderSearch, KeyRound, LoaderCircle, RefreshCw, ShieldCheck, TriangleAlert, Users } from "lucide-react";
import { Button } from "../components/ui/button";
import { Progress } from "../components/ui/progress";
import { Logo } from "../components/TopNav";
import { SessionPicker } from "../components/SessionPicker";
import { RecordTypesPicker } from "../components/RecordTypesPicker";
import { useApp } from "../app/AppContext";
import type { Diagnostics, ScanReport } from "../lib/api";
import { allVerified, scanAdvice } from "../lib/api";
import { formatBytes, formatTime, maskId } from "../lib/format";
import { cn } from "../lib/utils";

const STEPS = ["检测 QQ", "提取密钥", "开始监控"] as const;

const PROMISES = [
  { title: "不修改 QQ 文件", detail: "安装目录里的任何文件都不会被改动，随时可以正常升级 QQ。" },
  { title: "不注入、不 Hook", detail: "不往 QQ 进程里写任何东西。只在这一次提取密钥时只读扫描一次内存。" },
  { title: "不联网、不登录", detail: "没有网络连接，也不会用你的账号做任何登录动作。" },
];

function Dot({ tone }: { tone: "ok" | "warn" | "idle" | "busy" }) {
  return (
    <span
      className={cn(
        "dot",
        tone === "ok" && "bg-success",
        tone === "warn" && "bg-recall",
        tone === "idle" && "bg-border",
        tone === "busy" && "bg-primary dot-live",
      )}
    />
  );
}

/** First-run flow: see what is on this machine, extract the key once, start monitoring. */
export function WizardPage() {
  const { backend, status, scanning, finishSetup } = useApp();
  const [step, setStep] = useState(0);
  const [diag, setDiag] = useState<Diagnostics | null>(null);
  const [report, setReport] = useState<ScanReport | null>(null);
  const [scanningKey, setScanningKey] = useState(false);
  const [failure, setFailure] = useState<{ message: string; advice: string } | null>(null);

  const loadEnvironment = () =>
    backend.getDiagnostics().then(
      (next) => {
        setDiag(next);
        setFailure(null);
      },
      (error) => setFailure({ message: String(error), advice: "请稍后重试，或在诊断页查看详情。" }),
    );

  useEffect(() => {
    void loadEnvironment();
  }, [backend, status.state]);

  const allAccounts = diag?.accounts ?? status.accounts;
  const enabledAccounts = allAccounts.filter((a) => a.enabled);
  const accounts = enabledAccounts.length > 0 ? enabledAccounts : allAccounts;
  const readyAccounts = accounts.filter((a) => a.hasKey).length;
  const anyReady = readyAccounts > 0;
  const allReady = accounts.length > 0 && readyAccounts === accounts.length;
  const progress = scanning && scanning.bytesTotal > 0 ? Math.round((scanning.bytesDone / scanning.bytesTotal) * 100) : 0;

  const runScan = () => {
    setScanningKey(true);
    setFailure(null);
    backend
      .scanKey()
      .then(async (result) => {
        setReport(result);
        if (!allVerified(result)) {
          const advice = result.accounts.find((a) => a.outcome !== "verified")?.detail ?? null;
          setFailure({ message: advice ?? "部分账号未能提取密钥。", advice: scanAdvice(result) ?? "" });
        }
        await loadEnvironment();
      })
      .catch((error) => {
        console.error("提取密钥失败", error);
        setFailure({ message: String(error), advice: "请确认 QQ 正在运行并已登录，然后重试。" });
      })
      .finally(() => setScanningKey(false));
  };

  return (
    <div className="app-backdrop flex h-screen flex-col">
      <header className="flex h-14 shrink-0 items-center gap-3 border-b border-border/80 px-5 select-none">
        <Logo />
        <div className="leading-tight">
          <div className="text-[15px] font-semibold">欢迎使用 QQ-safe-anti-recall</div>
          <div className="text-[11px] text-muted-foreground">三步开始，之后就可以把它忘掉</div>
        </div>
        <ol className="ml-auto flex items-center gap-1.5" aria-label="设置步骤">
          {STEPS.map((label, i) => {
            const state = i < step ? "done" : i === step ? "current" : "todo";
            return (
              <li
                key={label}
                aria-current={state === "current" ? "step" : undefined}
                className={cn(
                  "flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs transition-all duration-300",
                  state === "current" && "border-primary/40 bg-primary/10 font-medium text-primary",
                  state === "done" && "border-success/30 bg-success/10 text-success",
                  state === "todo" && "border-border text-muted-foreground",
                )}
              >
                {state === "done" ? <Check className="h-3 w-3" /> : <span className="tabular-nums">{i + 1}</span>}
                {label}
              </li>
            );
          })}
        </ol>
      </header>

      <main className="min-h-0 flex-1 overflow-y-auto px-6 py-5">
        {/* Recording scope comes first: recording everything makes every check
            read the whole database, so it is worth deciding before monitoring. */}
        <section className="surface p-4">
          <div className="flex items-center gap-2 text-[15px] font-medium">
            <Users className="h-4 w-4 text-primary" />
            选择要记录的聊天
          </div>
          <p className="mt-2 text-sm leading-6 text-muted-foreground">
            默认记录本机所有会话，但这样每次检查都要读完整个消息库，会慢不少；只记录你勾选的人与群会明显更快。
            列表读自本机消息库，完成「提取密钥」后才会出现。这一步可以跳过，之后随时能在「设置 → 只记录指定的人」里改。
          </p>
          <div className="mt-3">
            <SessionPicker />
          </div>
        </section>

        <section className="surface mt-4 p-4">
          <div className="flex items-center gap-2 text-[15px] font-medium">
            <Filter className="h-4 w-4 text-primary" />
            选择要记录的消息类型
          </div>
          <p className="mt-2 text-sm leading-6 text-muted-foreground">
            关掉的类型不会归档、不会保全附件，也不会在撤回时生成记录。记录的类型越少，每次检查要读取和保全的内容越少，耗时越短。
          </p>
          <div className="mt-3">
            <RecordTypesPicker />
          </div>
        </section>

        {/* promises: always visible so the choice to continue is an informed one */}
        <section className="surface p-4">
          <div className="flex items-center gap-2 text-[15px] font-medium">
            <ShieldCheck className="h-4 w-4 text-primary" />
            它如何做到不碰 QQ
          </div>
          <div className="mt-3 grid grid-cols-3 gap-3">
            {PROMISES.map((p) => (
              <div key={p.title} className="rounded-lg border border-border/70 bg-muted/40 p-3">
                <div className="text-sm font-medium">{p.title}</div>
                <p className="mt-1 text-xs leading-5 text-muted-foreground">{p.detail}</p>
              </div>
            ))}
          </div>
          <p className="mt-3 flex gap-2 text-xs leading-5 text-muted-foreground">
            <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0 text-recall" />
            <span>
              需要如实说明：任何第三方工具都无法承诺绝对不会被封号。本工具消除的是已知的三类检测面（客户端文件被改动、进程被篡改、异常登录会话），并且只用于本人设备上的本人账号。
            </span>
          </p>
        </section>

        {step === 0 && (
          <section className="surface mt-4 animate-recall-in p-4">
            <div className="flex items-center gap-2 text-[15px] font-medium">
              <FolderSearch className="h-4 w-4 text-primary" />
              环境检测
            </div>
            <dl className="mt-3 space-y-2.5 text-sm">
              <div className="grid grid-cols-[88px_1fr] gap-x-4">
                <dt className="flex items-center gap-2 text-muted-foreground">
                  <Dot tone={diag ? (diag.qqDir ? "ok" : "warn") : "busy"} />
                  QQ
                </dt>
                <dd className="min-w-0">
                  {diag?.qqDir ? (
                    <>
                      内核 {diag.qqKernelVersions.at(-1) ?? "未知"}
                      <span className="ml-2 font-mono text-xs text-muted-foreground">{diag.qqDir}</span>
                    </>
                  ) : (
                    <span className="text-muted-foreground">{diag ? "没有在注册表里找到 QQ，不影响使用" : "正在检测…"}</span>
                  )}
                </dd>
              </div>
              <div className="grid grid-cols-[88px_1fr] gap-x-4">
                <dt className="flex items-center gap-2 text-muted-foreground">
                  <Dot tone={accounts.length ? "ok" : diag ? "warn" : "busy"} />
                  账号
                </dt>
                <dd className="min-w-0">
                  {accounts.length === 0 ? (
                    <span className="text-muted-foreground">
                      {diag ? "没有找到消息库。请先登录 QQ，再点“重新检测”。" : "正在检测…"}
                    </span>
                  ) : (
                    <ul className="space-y-1">
                      {accounts.map((a) => (
                        <li key={a.account} className="flex flex-wrap items-center gap-2">
                          <span className="font-mono">{maskId(a.account)}</span>
                          <span className="text-xs text-muted-foreground">消息库 {formatBytes(a.dbBytes)}</span>
                          {a.hasKey && <span className="text-xs text-success">密钥已就绪</span>}
                        </li>
                      ))}
                    </ul>
                  )}
                </dd>
              </div>
              <div className="grid grid-cols-[88px_1fr] gap-x-4">
                <dt className="flex items-center gap-2 text-muted-foreground">
                  <Dot tone={status.state === "error" ? "warn" : status.state === "monitoring" ? "ok" : "idle"} />
                  监控
                </dt>
                <dd className="text-muted-foreground">{status.message ?? "等待开始"}</dd>
              </div>
            </dl>
            {failure && <p className="mt-3 text-xs text-destructive">{failure.message}</p>}
            <div className="mt-3">
              <Button size="sm" variant="ghost" onClick={() => void loadEnvironment()} className="text-muted-foreground">
                <RefreshCw />
                重新检测
              </Button>
            </div>
          </section>
        )}

        {step === 1 && (
          <section className="surface mt-4 animate-recall-in p-4">
            <div className="flex items-center gap-2 text-[15px] font-medium">
              <KeyRound className="h-4 w-4 text-primary" />
              提取消息库密钥
            </div>
            <p className="mt-2 text-sm leading-6 text-muted-foreground">
              QQ 登录后，解密消息库所需的密钥会留在它的进程内存里。下面这一步会做一次
              <span className="text-foreground">只读扫描</span>
              ，把密钥找出来、用真实消息库验证，然后加密保存在本机。整个过程不写入 QQ 进程，也不会上传任何东西。个别安全软件可能对“读取其他进程内存”给出提示，这是正常现象。
            </p>

            <div className="mt-4 flex items-center gap-4">
              <Button size="lg" onClick={() => void runScan()} disabled={scanningKey} className="min-w-[168px]">
                {scanningKey ? <LoaderCircle className="animate-spin" /> : <KeyRound />}
                {scanningKey ? "正在扫描…" : allReady ? "重新提取密钥" : "一键提取密钥"}
              </Button>
              <div className="min-w-0 flex-1">
                {scanningKey ? (
                  <>
                    <Progress value={progress} />
                    <div className="mt-1.5 font-mono text-xs tabular-nums text-muted-foreground">
                      已扫描 {(scanning?.bytesDone ?? 0).toLocaleString("zh-CN")} / {(scanning?.bytesTotal ?? 0).toLocaleString("zh-CN")} 字节 · 进程{" "}
                      {(scanning?.processIndex ?? 0) + 1}/{scanning?.processCount ?? 0}
                    </div>
                  </>
                ) : (
                  <span className="text-xs text-muted-foreground">通常几秒内完成。QQ 必须处于登录状态。</span>
                )}
              </div>
            </div>

            {report && (
              <ul className="mt-4 space-y-1.5">
                {report.accounts.map((a) => (
                  <li key={a.account} className="flex items-start gap-2 text-sm">
                    {a.outcome === "verified" ? (
                      <Check className="mt-0.5 h-4 w-4 text-success" />
                    ) : a.outcome === "not_logged_in" ? (
                      <LoaderCircle className="mt-0.5 h-4 w-4 text-muted-foreground" />
                    ) : (
                      <TriangleAlert className="mt-0.5 h-4 w-4 text-recall" />
                    )}
                    <span className="font-mono">{a.masked}</span>
                    <span
                      className={
                        a.outcome === "verified" ? "text-success" : a.outcome === "not_logged_in" ? "text-muted-foreground" : "text-recall"
                      }
                    >
                      {a.outcome === "verified"
                        ? "已验证并保存"
                        : a.outcome === "not_logged_in"
                          ? "当前未登录，登录后可在向导里重新提取"
                          : a.detail ?? "未找到密钥"}
                    </span>
                  </li>
                ))}
              </ul>
            )}
            {failure && !scanningKey && (
              <div className="mt-3 rounded-lg border border-recall/30 bg-recall/10 px-3 py-2 text-sm">
                <div>{failure.message}</div>
                {failure.advice && <div className="mt-0.5 text-xs text-muted-foreground">{failure.advice}</div>}
              </div>
            )}
            {anyReady && !failure && (
              <p className="mt-3 text-sm text-success">
                {allReady
                  ? `${readyAccounts} 个账号的密钥已就绪。`
                  : `${readyAccounts}/${accounts.length} 个账号的密钥已就绪（其余账号未登录或待提取）。`}
                {status.lastCheckAt ? `上次检查 ${formatTime(status.lastCheckAt)}。` : ""}
              </p>
            )}
          </section>
        )}

        {step === 2 && (
          <section className="surface mt-4 animate-recall-in p-4">
            <div className="flex items-center gap-2 text-[15px] font-medium">
              <Check className="h-4 w-4 text-success" />
              {anyReady ? "监控已开启" : "已进入主窗口"}
            </div>
            <p className="mt-2 text-sm leading-6 text-muted-foreground">
              {anyReady
                ? allReady
                  ? "QQ-safe-anti-recall 会在托盘里安静地待着。有人撤回消息时，右下角会弹出提醒，记录同时保存到撤回时间线。关掉窗口它也不会退出。"
                  : `已有 ${readyAccounts}/${accounts.length} 个账号开始监控，QQ-safe-anti-recall 会在托盘里安静地待着。有人撤回消息时，右下角会弹出提醒，记录同时保存到撤回时间线；未登录的账号以后登录时可再从设置里打开向导提取密钥。`
                : "目前还没有可监控的账号。登录 QQ 后，在设置里点“打开向导”重新提取密钥即可。"}
            </p>
            <ul className="mt-3 space-y-1.5 text-sm text-muted-foreground">
              <li>
                <Check className="mr-1.5 inline h-3.5 w-3.5 text-success" />
                状态胶囊（顶部）可以随时暂停或恢复，快捷键 Ctrl+P
              </li>
              <li>
                <Check className="mr-1.5 inline h-3.5 w-3.5 text-success" />
                提醒卡片点一下就能跳到对应记录
              </li>
              <li>
                <Check className="mr-1.5 inline h-3.5 w-3.5 text-success" />
                所有数据只在本机，设置里可以一键清空
              </li>
            </ul>
          </section>
        )}
      </main>

      <footer className="flex h-14 shrink-0 items-center gap-3 border-t border-border/80 bg-card/70 px-6 backdrop-blur-md">
        {step > 0 && (
          <Button variant="ghost" onClick={() => setStep((s) => s - 1)}>
            <ArrowLeft />
            上一步
          </Button>
        )}
        <button
          type="button"
          onClick={() => void finishSetup()}
          className="cursor-pointer text-xs text-muted-foreground underline-offset-4 transition-colors hover:text-foreground hover:underline"
        >
          暂时跳过，进入主窗口
        </button>
        <div className="ml-auto flex items-center gap-2">
          {step < STEPS.length - 1 ? (
            <Button onClick={() => setStep((s) => s + 1)} disabled={step === 0 && accounts.length === 0}>
              下一步
              <ArrowRight />
            </Button>
          ) : (
            <Button onClick={() => void finishSetup()}>
              <Check />
              进入主窗口
            </Button>
          )}
        </div>
      </footer>
    </div>
  );
}
