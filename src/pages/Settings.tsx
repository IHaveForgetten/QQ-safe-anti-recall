import { useEffect, useState, type ReactNode } from "react";
import { Bell, Database, Filter, FolderOpen, KeyRound, LoaderCircle, MonitorSmartphone, RotateCcw, ShieldCheck, Trash2, Users, type LucideIcon } from "lucide-react";
import { Button } from "../components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "../components/ui/dialog";
import { Input } from "../components/ui/input";
import { Slider } from "../components/ui/slider";
import { Switch } from "../components/ui/switch";
import { SessionPicker } from "../components/SessionPicker";
import { RecordTypesPicker } from "../components/RecordTypesPicker";
import { useApp } from "../app/AppContext";
import { APP_VERSION, type DataDirInfo, type Settings as SettingsModel } from "../lib/api";
import { formatBytes, maskId } from "../lib/format";
import { cn } from "../lib/utils";

const TIME = /^([01]\d|2[0-3]):[0-5]\d$/;
const DEFAULT_QUIET: [string, string] = ["22:00", "08:00"];

/**
 * Compute the next `enabledAccounts` list after toggling one discovered account.
 * Returns `null` when the toggle would leave zero monitored accounts.
 * Keep `[]` to represent "all discovered accounts enabled".
 */
export function nextEnabledAccounts(
  allAccounts: string[],
  currentEnabled: string[],
  account: string,
  on: boolean,
): string[] | null {
  const uniqueAll = Array.from(new Set(allAccounts));
  if (uniqueAll.length === 0) return null;
  const active =
    currentEnabled.length === 0
      ? uniqueAll
      : uniqueAll.filter((id) => currentEnabled.includes(id));
  const next = on
    ? Array.from(new Set([...active, account]))
    : active.filter((id) => id !== account);
  if (next.length === 0) return null;
  return uniqueAll.every((id) => next.includes(id)) ? [] : next;
}

function Section({ icon: Icon, title, description, children }: { icon: LucideIcon; title: string; description: string; children: ReactNode }) {
  return (
    <section className="surface animate-recall-in p-5">
      <div className="flex items-start gap-3">
        <span className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-primary">
          <Icon className="h-4 w-4" />
        </span>
        <div>
          <h2 className="text-[15px] font-medium">{title}</h2>
          <p className="mt-0.5 text-sm text-muted-foreground">{description}</p>
        </div>
      </div>
      <div className="mt-4 divide-y divide-border/70">{children}</div>
    </section>
  );
}

function Row({ title, description, children, danger }: { title: ReactNode; description: ReactNode; children: ReactNode; danger?: boolean }) {
  return (
    <div className="flex items-center justify-between gap-6 py-3.5 first:pt-0 last:pb-0">
      <div className="min-w-0">
        <div className={cn("text-sm font-medium", danger && "text-destructive")}>{title}</div>
        <div className="mt-0.5 text-xs leading-5 text-muted-foreground">{description}</div>
      </div>
      <div className="flex shrink-0 items-center gap-3">{children}</div>
    </div>
  );
}

/** The one place where behaviour can be tuned; every change is saved immediately. */
export function SettingsPage() {
  const { settings, updateSettings, status, reopenSetup, backend } = useApp();
  const [confirmClear, setConfirmClear] = useState(false);
  const [dir, setDir] = useState(settings.tencentFilesDir ?? "");
  const [dirtyDir, setDirtyDir] = useState(false);
  const [quietStart, setQuietStart] = useState(settings.quietStart ?? DEFAULT_QUIET[0]);
  const [quietEnd, setQuietEnd] = useState(settings.quietEnd ?? DEFAULT_QUIET[1]);
  const [dataDirInfo, setDataDirInfo] = useState<DataDirInfo | null>(null);
  const [dataDirInput, setDataDirInput] = useState("");
  const [pickingDir, setPickingDir] = useState(false);
  const [migratingDir, setMigratingDir] = useState(false);
  const [confirmRelocate, setConfirmRelocate] = useState<{ mode: "custom"; path: string } | { mode: "default" } | null>(null);
  const [dirError, setDirError] = useState<string | null>(null);
  const [dirSuccess, setDirSuccess] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    backend.getDataDir().then(
      (info) => {
        if (!active) return;
        setDataDirInfo(info);
        setDataDirInput(info.current);
      },
      (error) => {
        if (active) setDirError(String(error));
      },
    );
    return () => {
      active = false;
    };
  }, [backend]);

  const quietOn = settings.quietStart != null && settings.quietEnd != null;
  const quietValid = TIME.test(quietStart) && TIME.test(quietEnd);

  const set = <K extends keyof SettingsModel>(key: K, value: SettingsModel[K]) => {
    updateSettings({ [key]: value } as Partial<SettingsModel>).catch((error) => console.error("保存设置失败", error));
  };

  const saveQuiet = (start: string | null, end: string | null) => {
    updateSettings({ quietStart: start, quietEnd: end }).catch((error) => console.error("保存设置失败", error));
  };

  const toggleQuiet = (on: boolean) => {
    if (on) {
      const [start, end] = quietValid ? [quietStart, quietEnd] : DEFAULT_QUIET;
      setQuietStart(start);
      setQuietEnd(end);
      saveQuiet(start, end);
    } else {
      saveQuiet(null, null);
    }
  };

  const editQuiet = (start: string, end: string) => {
    setQuietStart(start);
    setQuietEnd(end);
    if (quietOn && TIME.test(start) && TIME.test(end)) saveQuiet(start, end);
  };

  const allAccountIds = status.accounts.map((a) => a.account);
  const activeAccountIds =
    settings.enabledAccounts.length === 0
      ? allAccountIds
      : allAccountIds.filter((id) => settings.enabledAccounts.includes(id));

  const toggleAccount = (account: string, on: boolean) => {
    const next = nextEnabledAccounts(allAccountIds, settings.enabledAccounts, account, on);
    if (next !== null) set("enabledAccounts", next);
  };

  const saveDir = () => {
    const trimmed = dir.trim();
    set("tencentFilesDir", trimmed ? trimmed : null);
    setDirtyDir(false);
  };

  const clearArchive = () => {
    setConfirmClear(false);
    backend.clearArchive().catch((error) => console.error("清空归档失败", error));
  };

  const trimmedDataDir = dataDirInput.trim();
  const canMigrateDataDir =
    !migratingDir &&
    !pickingDir &&
    Boolean(dataDirInfo) &&
    Boolean(trimmedDataDir) &&
    trimmedDataDir !== dataDirInfo?.current;

  const browseDataDir = async () => {
    setPickingDir(true);
    setDirError(null);
    try {
      const picked = await backend.pickFolder(
        "选择数据存储位置",
        trimmedDataDir || dataDirInfo?.current || null,
      );
      if (picked) {
        setDataDirInput(picked);
        setDirSuccess(null);
      }
    } catch (error) {
      setDirError(String(error));
    } finally {
      setPickingDir(false);
    }
  };

  const runRelocate = async () => {
    const target = confirmRelocate;
    if (!target) return;
    setConfirmRelocate(null);
    setMigratingDir(true);
    setDirError(null);
    setDirSuccess(null);
    try {
      const next = await backend.setDataDir(target.mode === "default" ? null : target.path);
      setDataDirInfo(next);
      setDataDirInput(next.current);
      setDirSuccess("数据已迁移并立即生效；运行日志将在下次重启后写入新目录。");
    } catch (error) {
      setDirError(String(error));
    } finally {
      setMigratingDir(false);
    }
  };

  return (
    <div className="mx-auto w-full max-w-[760px] space-y-4 px-4 pb-10 sm:px-6">
      <div className="pt-5">
        <h1 className="text-heading">设置</h1>
        <p className="mt-0.5 text-sm text-muted-foreground">改动即时生效，并只保存在本机。</p>
      </div>

      <Section icon={MonitorSmartphone} title="通用" description="窗口与启动方式。">
        <Row title="开机自启" description="登录 Windows 后在后台静默启动，不弹出窗口。">
          <Switch checked={settings.autostart} onCheckedChange={(v) => set("autostart", v)} aria-label="开机自启" />
        </Row>
        <Row title="关闭窗口即最小化到托盘" description="开启后，点关闭按钮只是收起窗口，监控继续。">
          <Switch checked={settings.minimizeToTray} onCheckedChange={(v) => set("minimizeToTray", v)} aria-label="关闭窗口最小化到托盘" />
        </Row>
      </Section>

      <Section icon={Filter} title="记录的消息类型" description="关掉的类型不会归档、不会保全附件，也不会在撤回时生成记录；记录得越少，每次检查越快。">
        <RecordTypesPicker />
      </Section>

      <Section icon={Users} title="只记录指定的人" description="默认记录本机所有会话，每次检查都要读完整个消息库。可以一键改成「只记录群聊」「只记录好友」，也可以在下面的列表里逐个勾选；未勾选的会话不归档、不保全附件、不生成撤回记录，导出也不会包含它们。">
        <SessionPicker />
      </Section>

      <Section icon={Database} title="监控" description="看哪些账号、多久看一次。只有 QQ 写入新消息时才会真正工作。">
        <Row title="启动后自动开始监控" description="关闭后，需要手动点击顶部的状态胶囊才会开始。">
          <Switch checked={settings.autoStartMonitor} onCheckedChange={(v) => set("autoStartMonitor", v)} aria-label="自动开始监控" />
        </Row>
        <Row
          title={
            <>
              检查间隔 <span className="tabular-nums text-primary">{settings.pollIntervalMs / 1000} 秒</span>
            </>
          }
          description="两次检查之间最短的时间。越短提醒越及时，后台占用也略高。"
        >
          <Slider
            className="w-48"
            min={1000}
            max={10000}
            step={500}
            value={[settings.pollIntervalMs]}
            onValueChange={([v]) => set("pollIntervalMs", v)}
            aria-label="检查间隔"
          />
        </Row>
        <Row title="监控的账号" description="默认监控本机所有已发现的账号，关掉开关可排除不使用的账号（至少保留 1 个；如需全部暂停请点顶部状态胶囊）。">
          <div className="flex flex-col items-end gap-2.5">
            {status.accounts.length === 0 && <span className="text-xs text-muted-foreground">尚未发现账号</span>}
            {status.accounts.map((a) => {
              const on = settings.enabledAccounts.length === 0 || settings.enabledAccounts.includes(a.account);
              return (
                <label key={a.account} className="flex cursor-pointer items-center gap-2.5 text-sm">
                  {!a.hasKey && <span className="text-[11px] text-muted-foreground/80">待提取</span>}
                  <span className="font-mono text-xs text-muted-foreground">{maskId(a.account)}</span>
                  <Switch
                    checked={on}
                    disabled={on && activeAccountIds.length <= 1}
                    onCheckedChange={(v) => toggleAccount(a.account, v)}
                    aria-label={`监控账号 ${a.masked}`}
                  />
                </label>
              );
            })}
          </div>
        </Row>
        <Row title="QQ 数据目录" description="通常是“文档 \ Tencent Files”。只有把它挪到别处时才需要填写。">
          <Input
            value={dir}
            onChange={(e) => {
              setDir(e.target.value);
              setDirtyDir(true);
            }}
            placeholder="留空使用默认位置"
            className="w-64 font-mono text-xs"
            aria-label="QQ 数据目录"
          />
          {dirtyDir && (
            <Button size="sm" variant="secondary" onClick={saveDir}>
              保存
            </Button>
          )}
        </Row>
      </Section>

      <Section icon={Bell} title="提醒" description="有人撤回消息时，在托盘上方弹出一张提醒卡片。">
        <Row title="启用提醒" description="关闭后只在主窗口里留下记录，不弹窗。">
          <Switch checked={settings.notify} onCheckedChange={(v) => set("notify", v)} aria-label="启用提醒" />
        </Row>
        <Row title="在提醒中显示原文" description="关闭后提醒只写“撤回了一条消息”，适合在共享屏幕时使用。">
          <Switch checked={settings.notifyShowText} onCheckedChange={(v) => set("notifyShowText", v)} aria-label="在提醒中显示原文" />
        </Row>
        <Row
          title="免打扰时段"
          description={quietOn ? `每天 ${settings.quietStart} 至 ${settings.quietEnd} 不弹提醒，记录照常保存。` : "设定后，该时段内不弹提醒，记录照常保存。"}
        >
          <div className={cn("flex items-center gap-2 transition-opacity duration-200", !quietOn && "pointer-events-none opacity-50")}>
            <Input
              type="time"
              value={quietStart}
              onChange={(e) => editQuiet(e.target.value, quietEnd)}
              className="w-[118px] text-sm"
              aria-label="免打扰开始时间"
            />
            <span className="text-xs text-muted-foreground">至</span>
            <Input
              type="time"
              value={quietEnd}
              onChange={(e) => editQuiet(quietStart, e.target.value)}
              className="w-[118px] text-sm"
              aria-label="免打扰结束时间"
            />
          </div>
          <Switch checked={quietOn} onCheckedChange={toggleQuiet} aria-label="启用免打扰时段" />
        </Row>
      </Section>

      <Section icon={FolderOpen} title="数据" description="归档只保存在本机，并用只有当前 Windows 账户才能解开的方式加密。">
        <Row
          title={
            <>
              未撤回的消息保留 <span className="tabular-nums text-primary">{settings.retainDays}</span> 天
            </>
          }
          description="要还原被撤回的内容，工具得先把看到的消息留存下来。到期自动清理，撤回记录不受影响。"
        >
          <Slider
            className="w-48"
            min={3}
            max={90}
            step={1}
            value={[settings.retainDays]}
            onValueChange={([v]) => set("retainDays", v)}
            aria-label="保留天数"
          />
        </Row>
        <div className="py-3.5">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div className="min-w-0">
              <div className="text-sm font-medium">数据存储位置</div>
              <div className="mt-0.5 text-xs leading-5 text-muted-foreground">
                归档库、密钥、保全图片、快照与导出文件的存放位置。支持迁移到其他磁盘以节省 C 盘空间。
              </div>
            </div>
            {dataDirInfo?.isCustom && (
              <Button
                size="sm"
                variant="ghost"
                disabled={migratingDir || pickingDir}
                onClick={() => {
                  setDirError(null);
                  setDirSuccess(null);
                  setConfirmRelocate({ mode: "default" });
                }}
              >
                <RotateCcw />
                恢复默认
              </Button>
            )}
          </div>
          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            <Input
              value={dataDirInput}
              onChange={(e) => {
                setDataDirInput(e.target.value);
                setDirError(null);
                setDirSuccess(null);
              }}
              disabled={migratingDir}
              placeholder={dataDirInfo?.defaultDir ?? "正在读取当前存储位置…"}
              className="min-w-[260px] flex-1 font-mono text-xs"
              aria-label="数据存储位置"
            />
            <Button size="sm" variant="outline" onClick={() => void browseDataDir()} disabled={migratingDir || pickingDir}>
              <FolderOpen />
              {pickingDir ? "选择中…" : "浏览…"}
            </Button>
            <Button
              size="sm"
              disabled={!canMigrateDataDir}
              onClick={() => {
                setDirError(null);
                setDirSuccess(null);
                setConfirmRelocate({ mode: "custom", path: trimmedDataDir });
              }}
            >
              {migratingDir && <LoaderCircle className="animate-spin" />}
              {migratingDir ? "正在迁移…" : "迁移位置"}
            </Button>
          </div>
          {dirError && <p className="mt-2 text-xs text-destructive">{dirError}</p>}
          {dirSuccess && <p className="mt-2 text-xs text-success">{dirSuccess}</p>}
        </div>
        <Row title="打开数据目录" description={`归档、日志和快照都在这里，当前已留存 ${status.archivedMessages.toLocaleString("zh-CN")} 条消息。`}>
          <Button size="sm" variant="outline" onClick={() => void backend.openDataDir().catch((error) => console.error("打开目录失败", error))}>
            <FolderOpen />
            打开目录
          </Button>
        </Row>
        <Row title="清空归档" description="删除全部已留存的消息和撤回记录。不会影响 QQ 本身。" danger>
          <Button size="sm" variant="destructive" onClick={() => setConfirmClear(true)}>
            <Trash2 />
            清空
          </Button>
        </Row>
      </Section>

      <Section icon={ShieldCheck} title="关于与安全" description="这个工具如何做到不碰 QQ。">
        <div className="space-y-2 py-1 text-sm leading-6 text-muted-foreground">
          <p>
            它不修改 QQ 的任何文件，不向 QQ 进程注入代码，不联网，也不做任何登录动作。唯一一次接触 QQ
            进程，是你在向导里点击“提取密钥”时的一次只读扫描；之后密钥加密保存在本机，不再读取。
          </p>
          <p className="text-xs">
            需要如实说明：任何第三方工具都无法承诺绝对不会被封号。本工具消除的是已知的三类检测面——客户端文件被改动、进程被篡改、以及异常的登录会话。
          </p>
        </div>
        <Row title="重新提取密钥" description="更换 QQ 版本或账号后，如果提示密钥失效，可以重新走一遍向导。">
          <Button size="sm" variant="outline" onClick={reopenSetup}>
            <KeyRound />
            打开向导
          </Button>
        </Row>
        <Row
          title="版本"
          description={`消息库 ${(status.accounts.find((a) => a.enabled && a.hasKey) ?? status.accounts.find((a) => a.enabled) ?? status.accounts[0]) ? formatBytes((status.accounts.find((a) => a.enabled && a.hasKey) ?? status.accounts.find((a) => a.enabled) ?? status.accounts[0]).dbBytes) : "尚未发现"}`}
        >
          <span className="font-mono text-xs text-muted-foreground">QQ-safe-anti-recall v{APP_VERSION}</span>
        </Row>
      </Section>

      <Dialog open={confirmClear} onOpenChange={setConfirmClear}>
        <DialogContent className="max-w-sm">
          <DialogHeader>
            <DialogTitle>清空全部归档？</DialogTitle>
            <DialogDescription>
              将删除 {status.archivedMessages.toLocaleString("zh-CN")} 条已留存的消息和所有撤回记录，此操作无法撤销。QQ
              里的聊天记录不受影响。
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <DialogClose asChild>
              <Button variant="secondary">取消</Button>
            </DialogClose>
            <Button variant="destructive" onClick={clearArchive}>
              确认清空
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={confirmRelocate != null} onOpenChange={(open) => !open && setConfirmRelocate(null)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>{confirmRelocate?.mode === "default" ? "恢复默认存储位置？" : "迁移数据存储位置？"}</DialogTitle>
            <DialogDescription>
              将把加密归档、密钥、保全图片、快照与设置迁移到：
            </DialogDescription>
          </DialogHeader>
          <div className="rounded-md border border-border bg-muted/50 px-3 py-2 font-mono text-xs break-all text-foreground">
            {confirmRelocate?.mode === "default" ? dataDirInfo?.defaultDir : confirmRelocate?.path}
          </div>
          <p className="text-xs leading-5 text-muted-foreground">
            迁移期间监控会短暂停顿，程序在校验新位置可正常解密后才会清理旧目录中的数据文件（不会改动程序本体或安装包）。
          </p>
          <DialogFooter>
            <DialogClose asChild>
              <Button variant="secondary">取消</Button>
            </DialogClose>
            <Button onClick={() => void runRelocate()}>
              确认迁移
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
