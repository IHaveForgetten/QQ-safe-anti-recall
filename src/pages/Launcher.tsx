import { useEffect, useState } from "react";
import { Check, Play, Rocket, RotateCcw } from "lucide-react";
import { Button } from "../components/ui/button";
import { Switch } from "../components/ui/switch";
import { useApp } from "../app/AppContext";
import type { LauncherStatus } from "../lib/api";

const STEPS = [
  {
    index: "01",
    title: "切换入口",
    detail: "桌面生成 QQ-safe-anti-recall.lnk，沿用 QQ 原图标；原快捷方式备份为 QQ.原版.lnk。",
  },
  {
    index: "02",
    title: "启动 QQ",
    detail: "点击 QQ 图标时由 QQ-safe-anti-recall 拉起 QQ，自己静默留在托盘，不抢窗口焦点。",
  },
  {
    index: "03",
    title: "一起关闭",
    detail: "QQ 退出后延迟约 5 秒确认不是重启，QQ-safe-anti-recall 随之结束，不留后台进程。",
  },
];

/** Dedicated page for following QQ's lifetime through a launcher shortcut. */
export function LauncherPage() {
  const { backend, settings, updateSettings } = useApp();
  const [status, setStatus] = useState<LauncherStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    backend.launcherStatus().then(setStatus).catch((reason) => setError(String(reason)));
  }, [backend]);

  const run = async (work: () => Promise<LauncherStatus | string>) => {
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      const result = await work();
      if (typeof result === "string") setMessage(result);
      else setStatus(result);
      setStatus(await backend.launcherStatus());
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };

  const toggleExitWithQq = (value: boolean) => {
    updateSettings({ exitWithQq: value }).catch((reason) => setError(String(reason)));
  };

  return (
    <div className="mx-auto w-full max-w-[900px] px-4 pb-14 pt-6 sm:px-8 sm:pt-8">
      <div className="eyebrow">04 / QQ 启动器 · Launcher</div>

      <div className="mt-4 border-b border-border pb-6">
        <h1 className="text-display">QQ 启动器</h1>
        <p className="mt-3 max-w-2xl text-body text-muted-foreground">
          在桌面生成名为 QQ-safe-anti-recall、图标与 QQ 一致的快捷方式，由它启动 QQ、留在托盘监控撤回，并在 QQ 退出后一起关闭。
          不需要常驻守护进程，也不改动 QQ 的安装目录或进程。
        </p>
      </div>

      <section className="surface mt-6 animate-recall-in p-6">
        <div className="rule-label">状态 / State</div>
        <dl className="mt-4 grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 bg-muted p-4 font-mono text-xs">
          <dt className="text-muted-foreground">启动器模式</dt>
          <dd>{status ? (status.launcherMode ? "是 · 本次由 QQ 快捷方式启动" : "否 · 普通启动") : "读取中…"}</dd>
          <dt className="text-muted-foreground">QQ 进程</dt>
          <dd className={status?.qqRunning ? "text-success" : "text-recall"}>
            {status ? (status.qqRunning ? "运行中" : "未运行") : "—"}
          </dd>
          <dt className="text-muted-foreground">QQ 启动程序</dt>
          <dd className="break-all">{status?.qqCommand ?? "未找到"}</dd>
          <dt className="text-muted-foreground">桌面快捷方式</dt>
          <dd className="break-all">{status?.installed ? "已生成 QQ-safe-anti-recall.lnk（原文件已备份）" : "未生成"}</dd>
          <dt className="text-muted-foreground">QQ-safe-anti-recall</dt>
          <dd className="break-all">{status?.exe ?? "—"}</dd>
        </dl>

        <div className="mt-5 flex flex-wrap items-center gap-2">
          <Button size="sm" variant="default" disabled={busy} onClick={() => void run(() => backend.installLauncher())}>
            <Rocket className="h-3.5 w-3.5" />
            {status?.installed ? "更新 QQ-safe-anti-recall 快捷方式" : "生成 QQ-safe-anti-recall 快捷方式"}
          </Button>
          <Button size="sm" variant="outline" disabled={busy || !status?.installed} onClick={() => void run(() => backend.restoreLauncher())}>
            <RotateCcw className="h-3.5 w-3.5" />
            恢复原快捷方式
          </Button>
          <Button size="sm" variant="ghost" disabled={busy} onClick={() => void run(() => backend.launchQqNow())}>
            <Play className="h-3.5 w-3.5" />
            立即启动 QQ
          </Button>
          {status?.installed && (
            <span className="ml-auto inline-flex items-center gap-1.5 text-xs font-semibold text-success">
              <Check className="h-3.5 w-3.5" />
              已启用
            </span>
          )}
        </div>

        {message && <p className="mt-3 border-l-2 border-success bg-card px-3 py-2 text-xs text-success">{message}</p>}
        {error && <p className="mt-3 border-l-2 border-destructive bg-card px-3 py-2 text-xs text-destructive">操作失败：{error}</p>}
      </section>

      <section className="surface mt-4 p-6">
        <div className="rule-label">行为 / Behaviour</div>
        <div className="mt-4 flex items-center justify-between gap-6">
          <div className="min-w-0">
            <div className="text-sm font-medium">QQ 退出时自动关闭本工具</div>
            <p className="mt-0.5 text-xs leading-5 text-muted-foreground">
              普通启动时也生效；通过 QQ 快捷方式启动时始终生效，此项不重复生效。
            </p>
          </div>
          <Switch checked={settings.exitWithQq} onCheckedChange={toggleExitWithQq} aria-label="QQ 退出时自动关闭" />
        </div>
      </section>

      <section className="mt-7">
        <div className="rule-label">工作方式 / How it works</div>
        <div className="mt-4 grid gap-px border border-border bg-border sm:grid-cols-3">
          {STEPS.map((step) => (
            <div key={step.index} className="bg-card p-5">
              <div className="font-mono text-[11px] font-bold tracking-[0.12em] text-recall">{step.index}</div>
              <h2 className="mt-3 text-subheading">{step.title}</h2>
              <p className="mt-2 text-xs leading-5 text-muted-foreground">{step.detail}</p>
            </div>
          ))}
        </div>
        <p className="mt-5 text-xs leading-6 text-muted-foreground">
          也可以手动把任意快捷方式的目标设为 <code className="font-mono text-foreground">{status?.exe ?? "QQ-safe-anti-recall.exe"}</code> 并在参数里加 <code className="font-mono text-foreground">--launch-qq</code>。
          若 QQ-safe-anti-recall 已在运行，再点该快捷方式会由已有实例启动 QQ，不会打开第二个窗口。
          只有在你点击「切换 / 恢复」时才会改动快捷方式，QQ 的安装目录、进程和消息库始终只读。
        </p>
      </section>
    </div>
  );
}
