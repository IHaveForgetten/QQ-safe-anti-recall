//! QQ launcher mode.
//!
//! A QQ shortcut can point at QQ-safe-anti-recall with `--launch-qq`. In that mode QQ-safe-anti-recall
//! starts QQ itself, stays in the tray, and closes a few seconds after QQ
//! exits. It never modifies QQ's files, injects into its process, or changes
//! any shortcut unless the user explicitly asks for it in Settings.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use qq_safe_anti_recall_core::paths::{find_qq_install, AppPaths};
use qq_safe_anti_recall_core::qqproc::qq_running;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Wry};

use crate::state::AppState;

/// Shortcut argument that turns this process into a QQ launcher.
pub const LAUNCH_FLAG: &str = "--launch-qq";
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// Avoid quitting during a quick QQ restart or upgrade.
const EXIT_GRACE: Duration = Duration::from_secs(5);

static LAUNCHER_ACTIVE: AtomicBool = AtomicBool::new(false);
static WATCH_STARTED: AtomicBool = AtomicBool::new(false);

/// Remembered original shortcut target. Kept in our own data directory only.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LauncherConfig {
    qq_command: Option<String>,
    qq_args: Option<String>,
    shortcut: Option<String>,
    original_shortcut: Option<String>,
    backup: Option<String>,
    installed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherStatus {
    pub launcher_mode: bool,
    pub qq_running: bool,
    pub qq_command: Option<String>,
    pub shortcut: Option<String>,
    pub backup: Option<String>,
    pub installed: bool,
    pub exe: String,
}

fn config_path(paths: &AppPaths) -> PathBuf {
    paths.root.join("launcher.json")
}

fn read_config(paths: &AppPaths) -> LauncherConfig {
    std::fs::read_to_string(config_path(paths))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_config(paths: &AppPaths, config: &LauncherConfig) -> Result<(), String> {
    let path = config_path(paths);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("无法保存启动器配置：{e}"))
}

fn current_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

pub fn is_launcher_mode() -> bool {
    std::env::args().any(|arg| arg == LAUNCH_FLAG)
}

/// Resolve what to run to start QQ: the remembered shortcut target first, then
/// the uninstall registry entry, then well-known install locations.
pub fn qq_command(paths: &AppPaths) -> Option<(PathBuf, String)> {
    let config = read_config(paths);
    if let Some((command, args)) = config.qq_command.as_ref().map(|c| (PathBuf::from(c), config.qq_args.clone().unwrap_or_default())) {
        if command.is_file() {
            return Some((command, args));
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(install) = find_qq_install() {
        candidates.push(install.dir.join("QQ.exe"));
        candidates.push(install.dir.join("Bin").join("QQ.exe"));
        if let Ok(entries) = std::fs::read_dir(&install.dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    candidates.push(entry.path().join("QQ.exe"));
                }
            }
        }
    }
    for root in [
        std::env::var("ProgramFiles(x86)").unwrap_or_default(),
        std::env::var("ProgramFiles").unwrap_or_default(),
        "C:\\Program Files (x86)".into(),
        "C:\\Program Files".into(),
    ] {
        if root.is_empty() {
            continue;
        }
        for tail in ["Tencent\\QQ\\Bin\\QQ.exe", "Tencent\\QQ\\QQ.exe", "QQ\\Bin\\QQ.exe"] {
            candidates.push(PathBuf::from(&root).join(tail));
        }
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| (path, String::new()))
}

/// Start QQ once. Safe to call when QQ is already running.
pub fn launch_qq(paths: &AppPaths) -> Result<String, String> {
    if qq_running() {
        return Ok("QQ 已在运行，无需重复启动".into());
    }
    let (exe, args) = qq_command(paths).ok_or_else(|| {
        "找不到 QQ 的启动程序。请在设置里点「切换 QQ 快捷方式」，或检查 QQ 是否已安装".to_string()
    })?;
    let mut command = Command::new(&exe);
    if let Some(parent) = exe.parent() {
        command.current_dir(parent);
    }
    if !args.trim().is_empty() {
        for part in args.split_whitespace() {
            command.arg(part);
        }
    }
    command.spawn().map_err(|e| format!("启动 QQ 失败：{e}"))?;

    let mut config = read_config(paths);
    config.qq_command = Some(exe.to_string_lossy().into_owned());
    config.qq_args = Some(args);
    let _ = write_config(paths, &config);
    Ok(exe.to_string_lossy().into_owned())
}

/// Activate launcher behaviour for this process (setup or a second instance).
pub fn activate(app: &AppHandle<Wry>) {
    LAUNCHER_ACTIVE.store(true, Ordering::SeqCst);
    if let Some(state) = app.try_state::<AppState>() {
        let paths = state.paths_snapshot();
        match launch_qq(&paths) {
            Ok(target) => tracing::info!(target = %target, "QQ started by QQ-safe-anti-recall"),
            Err(error) => tracing::warn!(error = %error, "QQ could not be started"),
        }
    }
}

pub fn status(paths: &AppPaths) -> LauncherStatus {
    let config = read_config(paths);
    let resolved = qq_command(paths).map(|(path, _)| path.to_string_lossy().into_owned());
    LauncherStatus {
        launcher_mode: is_launcher_mode() || LAUNCHER_ACTIVE.load(Ordering::SeqCst),
        qq_running: qq_running(),
        qq_command: resolved,
        shortcut: config.shortcut,
        backup: config.backup,
        installed: config.installed,
        exe: current_exe().to_string_lossy().into_owned(),
    }
}

/* ------------------------------------------------------------------------- */
/* Exit watcher                                                              */
/* ------------------------------------------------------------------------- */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// QQ has not been observed yet (it may still be starting).
    Waiting,
    Running,
    Leaving,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Exit,
}

/// Pure state machine, so the timing behaviour is testable without a GUI.
pub struct Watch {
    pub phase: Phase,
    missing_since: Option<Instant>,
}

impl Watch {
    pub fn new() -> Self {
        Self { phase: Phase::Waiting, missing_since: None }
    }

    pub fn observe(&mut self, qq: bool, active: bool, now: Instant) -> Action {
        if !active {
            self.phase = Phase::Waiting;
            self.missing_since = None;
            return Action::None;
        }
        if qq {
            self.phase = Phase::Running;
            self.missing_since = None;
            return Action::None;
        }
        match self.phase {
            // QQ never appeared: a failed start must not close the tool.
            Phase::Waiting => Action::None,
            Phase::Running => {
                self.phase = Phase::Leaving;
                self.missing_since = Some(now);
                Action::None
            }
            Phase::Leaving => {
                if now.duration_since(self.missing_since.unwrap_or(now)) >= EXIT_GRACE {
                    self.phase = Phase::Done;
                    Action::Exit
                } else {
                    Action::None
                }
            }
            Phase::Done => Action::Exit,
        }
    }
}

impl Default for Watch {
    fn default() -> Self {
        Self::new()
    }
}

/// One watcher per process. It reads settings live, so toggling "exit with QQ"
/// takes effect without a restart.
pub fn start_exit_watch(app: AppHandle<Wry>) {
    if WATCH_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("qq-safe-anti-recall-qq-lifetime".into())
        .spawn(move || {
            let mut watch = Watch::new();
            loop {
                let active = LAUNCHER_ACTIVE.load(Ordering::SeqCst)
                    || app
                        .try_state::<AppState>()
                        .map(|state| state.settings_snapshot().exit_with_qq)
                        .unwrap_or(false);
                let present = qq_running();
                if watch.observe(present, active, Instant::now()) == Action::Exit {
                    tracing::info!("QQ exited; closing QQ-safe-anti-recall");
                    app.exit(0);
                    return;
                }
                std::thread::sleep(CHECK_EVERY);
            }
        });
    if let Err(error) = spawned {
        WATCH_STARTED.store(false, Ordering::SeqCst);
        tracing::error!(error = %error, "failed to start the QQ lifetime watcher");
    }
}

/* ------------------------------------------------------------------------- */
/* Optional shortcut switching                                               */
/* ------------------------------------------------------------------------- */

fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn powershell(script: &str) -> Result<String, String> {
    // The child inherits the console code page (GBK on a Chinese Windows), so a
    // Chinese path such as the `QQ.原版.lnk` backup would come back mangled and
    // no longer match a file on disk. Ask for UTF-8 explicitly.
    let script = format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}");
    let output = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", script.as_str()])
        .output()
        .map_err(|error| format!("无法运行 PowerShell：{error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        return Err(if stderr.is_empty() { stdout } else { stderr });
    }
    Ok(stdout)
}

const INSTALL_PS: &str = r#"
$ErrorActionPreference = 'Stop'
$desktop = __DESKTOP__
$shell = New-Object -ComObject WScript.Shell
$appExe = __EXE__
$qqIcon = __QQ_ICON__
$workdir = __DIR__
$backup = Join-Path $desktop 'QQ.原版.lnk'
$lnk = Join-Path $desktop 'QQ-safe-anti-recall.lnk'
$source = $null
$original = ''
$oldArgs = ''
foreach ($name in @('QQ.lnk','腾讯QQ.lnk','QQ-safe-anti-recall.lnk')) {
  $candidate = Join-Path $desktop $name
  if (Test-Path -LiteralPath $candidate) { $source = $candidate; break }
}
if ($source) {
  $old = $shell.CreateShortcut($source)
  $original = [string]$old.TargetPath
  $oldArgs = [string]$old.Arguments
  if ($original -and ($original -ine $appExe)) {
    # Preserve the real QQ shortcut, then replace it with the clearly named
    # QQ-safe-anti-recall entry so the user does not accidentally bypass the launcher.
    Copy-Item -LiteralPath $source -Destination $backup -Force
    if ($source -ine $lnk) { Remove-Item -LiteralPath $source -Force }
  } elseif ($source -ine $lnk) {
    # Migrate an earlier QQ-safe-anti-recall build that created QQ.lnk.
    Remove-Item -LiteralPath $source -Force
  }
}
$s = $shell.CreateShortcut($lnk)
$s.TargetPath = $appExe
$s.Arguments = '--launch-qq'
$s.WorkingDirectory = $workdir
if ($original -and ($original -ine $appExe) -and (Test-Path -LiteralPath $original)) {
  $s.IconLocation = "$original,0"
} elseif ($qqIcon -and (Test-Path -LiteralPath $qqIcon)) {
  $s.IconLocation = "$qqIcon,0"
} else {
  $s.IconLocation = "$appExe,0"
}
$s.Save()
Write-Output ($original + '|' + $lnk + '|' + $backup + '|' + $oldArgs + '|' + $source)
"#;

const RESTORE_PS: &str = r#"
$ErrorActionPreference = 'Stop'
$shell = New-Object -ComObject WScript.Shell
$lnk = __LNK__
$original = __ORIGINAL__
$backup = __BACKUP__
$appExe = __EXE__
$result = 'nothing-to-restore'
if ($backup -and (Test-Path -LiteralPath $backup)) {
  $destination = if ($original) { $original } else { $lnk }
  Copy-Item -LiteralPath $backup -Destination $destination -Force
  Remove-Item -LiteralPath $backup -Force
  if ($lnk -and $lnk -ine $destination -and (Test-Path -LiteralPath $lnk)) {
    $s = $shell.CreateShortcut($lnk)
    if ($s.TargetPath -ieq $appExe) { Remove-Item -LiteralPath $lnk -Force }
  }
  $result = 'restored'
} elseif ($lnk -and (Test-Path -LiteralPath $lnk)) {
  $s = $shell.CreateShortcut($lnk)
  if ($s.TargetPath -ieq $appExe) {
    Remove-Item -LiteralPath $lnk -Force
    $result = 'removed'
  }
}
Write-Output $result
"#;

/// Point the desktop QQ shortcut at QQ-safe-anti-recall, backing up the original.
pub fn install_shortcut(paths: &AppPaths) -> Result<LauncherStatus, String> {
    let desktop = powershell("[Environment]::GetFolderPath('Desktop')")?;
    install_shortcut_in(paths, desktop.trim())
}

fn install_shortcut_in(paths: &AppPaths, desktop: &str) -> Result<LauncherStatus, String> {
    let exe = current_exe();
    let dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
    // Prefer the exact QQ executable remembered from the original shortcut;
    // it carries QQ's own icon even when the registry has no uninstall entry.
    let qq_icon = qq_command(paths).map(|(path, _)| path).unwrap_or_default();
    let script = INSTALL_PS
        .replace("__EXE__", &ps_quote(&exe.to_string_lossy()))
        .replace("__QQ_ICON__", &ps_quote(&qq_icon.to_string_lossy()))
        .replace("__DIR__", &ps_quote(&dir.to_string_lossy()))
        .replace("__DESKTOP__", &ps_quote(desktop));
    let output = powershell(&script)?;
    let parts: Vec<&str> = output.splitn(5, '|').collect();
    if parts.len() < 3 {
        return Err(format!("快捷方式脚本返回了意外结果：{output}"));
    }
    let original = parts[0].trim();
    let shortcut = parts[1].trim();
    let backup = parts[2].trim();
    let args = parts.get(3).copied().unwrap_or("").trim();
    let source = parts.get(4).copied().unwrap_or("").trim();

    let mut config = read_config(paths);
    if !original.is_empty() && !original.eq_ignore_ascii_case(&exe.to_string_lossy()) {
        config.qq_command = Some(original.to_string());
        config.qq_args = if args.is_empty() { None } else { Some(args.to_string()) };
        config.original_shortcut = if source.is_empty() { None } else { Some(source.to_string()) };
    } else if config.original_shortcut.is_none() {
        // Legacy installs kept the generated file at QQ.lnk.
        config.original_shortcut = None;
    }
    config.shortcut = Some(shortcut.to_string());
    config.backup = if Path::new(backup).is_file() { Some(backup.to_string()) } else { None };
    config.installed = true;
    write_config(paths, &config)?;
    Ok(status(paths))
}

/// Put the original shortcut back (or remove the one we created).
pub fn restore_shortcut(paths: &AppPaths) -> Result<LauncherStatus, String> {
    let config = read_config(paths);
    let script = RESTORE_PS
        .replace("__LNK__", &ps_quote(config.shortcut.as_deref().unwrap_or("")))
        .replace("__ORIGINAL__", &ps_quote(config.original_shortcut.as_deref().unwrap_or("")))
        .replace("__BACKUP__", &ps_quote(config.backup.as_deref().unwrap_or("")))
        .replace("__EXE__", &ps_quote(&current_exe().to_string_lossy()));
    powershell(&script)?;

    let mut next = config;
    next.shortcut = None;
    next.original_shortcut = None;
    next.backup = None;
    next.installed = false;
    write_config(paths, &next)?;
    Ok(status(paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_seen_qq_does_not_close_the_tool() {
        let mut watch = Watch::new();
        let now = Instant::now();
        for seconds in 0..60 {
            assert_eq!(watch.observe(false, true, now + Duration::from_secs(seconds)), Action::None);
        }
        assert_eq!(watch.phase, Phase::Waiting);
    }

    #[test]
    fn exits_after_the_grace_period() {
        let mut watch = Watch::new();
        let now = Instant::now();
        assert_eq!(watch.observe(true, true, now), Action::None);
        assert_eq!(watch.observe(false, true, now + Duration::from_secs(2)), Action::None);
        assert_eq!(watch.observe(false, true, now + Duration::from_secs(4)), Action::None);
        assert_eq!(watch.observe(false, true, now + Duration::from_secs(7)), Action::Exit);
        assert_eq!(watch.phase, Phase::Done);
    }

    #[test]
    fn a_quick_qq_restart_cancels_the_exit() {
        let mut watch = Watch::new();
        let now = Instant::now();
        watch.observe(true, true, now);
        watch.observe(false, true, now + Duration::from_secs(2));
        assert_eq!(watch.observe(true, true, now + Duration::from_secs(4)), Action::None);
        assert_eq!(watch.phase, Phase::Running);
        assert_eq!(watch.observe(false, true, now + Duration::from_secs(5)), Action::None);
        assert_eq!(watch.observe(false, true, now + Duration::from_secs(11)), Action::Exit);
    }

    #[test]
    fn disabled_setting_never_exits() {
        let mut watch = Watch::new();
        let now = Instant::now();
        watch.observe(true, false, now);
        assert_eq!(watch.observe(false, false, now + Duration::from_secs(30)), Action::None);
        assert_eq!(watch.phase, Phase::Waiting);
    }

    /// Exercise the real COM shortcut script in a temp folder, never the
    /// user's desktop, and prove the original can be restored.
    #[cfg(windows)]
    #[test]
    fn shortcut_switch_is_reversible() {
        use qq_safe_anti_recall_core::paths::AppPaths;

        let root = std::env::temp_dir().join(format!("qq-safe-anti-recall-launcher-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let desktop = root.join("desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        let paths = AppPaths::new(root.join("app"));
        let original_lnk = desktop.join("QQ.lnk");
        let lnk = desktop.join("QQ-safe-anti-recall.lnk");
        let notepad = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()))
            .join("System32")
            .join("notepad.exe");

        let create = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath={}; $s.Save()",
            ps_quote(&original_lnk.to_string_lossy()),
            ps_quote(&notepad.to_string_lossy())
        );
        powershell(&create).expect("create the stand-in QQ shortcut");

        let installed = install_shortcut_in(&paths, &desktop.to_string_lossy()).unwrap();
        assert!(installed.installed);
        assert_eq!(
            read_config(&paths).qq_command.as_deref(),
            Some(notepad.to_string_lossy().as_ref())
        );
        assert!(desktop.join("QQ.原版.lnk").is_file(), "original shortcut must be backed up");
        assert!(!original_lnk.exists(), "the old QQ.lnk must be replaced, not left as a bypass");
        assert!(lnk.is_file(), "the generated shortcut must be named QQ-safe-anti-recall.lnk");

        let inspect = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({}); Write-Output ($s.TargetPath + '|' + $s.Arguments + '|' + $s.IconLocation)",
            ps_quote(&lnk.to_string_lossy())
        );
        let switched = powershell(&inspect).unwrap();
        assert!(switched.contains("--launch-qq"), "{switched}");
        assert!(switched.to_ascii_lowercase().contains("notepad.exe"), "QQ icon must come from the original target: {switched}");

        let restored = restore_shortcut(&paths).unwrap();
        assert!(!restored.installed);
        assert!(!desktop.join("QQ.原版.lnk").is_file());
        assert!(!lnk.exists(), "restore must remove the generated QQ-safe-anti-recall.lnk");
        let inspect_original = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({}); Write-Output ($s.TargetPath + '|' + $s.Arguments)",
            ps_quote(&original_lnk.to_string_lossy())
        );
        let after = powershell(&inspect_original).unwrap();
        assert!(after.to_ascii_lowercase().contains("notepad.exe"), "{after}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
