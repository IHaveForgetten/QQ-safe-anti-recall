use thiserror::Error;

/// Every failure surfaced by the core, paired with advice the UI can show as-is.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("QQ 未运行或未登录：{0}")]
    QqNotRunning(String),

    #[error("无法读取 QQ 进程内存（{0}）")]
    ProcessAccess(String),

    #[error("未在 QQ 进程中找到与该消息库匹配的密钥")]
    KeyNotFound,

    #[error("密钥无效或与当前 QQ 版本不兼容（{0}）")]
    KeyRejected(String),

    #[error("找不到消息库：{0}")]
    DbNotFound(String),

    #[error("复制消息库快照失败：{0}")]
    Snapshot(String),

    #[error("快照在复制过程中持续变化，已跳过本轮")]
    SnapshotUnstable,

    #[error("解密或读取失败：{0}")]
    Cipher(String),

    #[error("消息库结构无法识别：{0}")]
    Schema(String),

    #[error("归档库错误：{0}")]
    Archive(String),

    #[error("本地文件错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("数据解析错误：{0}")]
    Parse(String),

    #[error("系统接口错误：{0}")]
    Win(String),

    #[error("配置错误：{0}")]
    Config(String),
}

impl CoreError {
    /// Short, actionable hint for the person using the app.
    pub fn advice(&self) -> &'static str {
        match self {
            CoreError::QqNotRunning(_) => "请先启动 QQ 并登录，再重试。",
            CoreError::ProcessAccess(_) => "请以管理员身份运行本工具一次以提取密钥。",
            CoreError::KeyNotFound => "请确认 QQ 已登录；QQ 更新后可能需要重新提取。",
            CoreError::KeyRejected(_) => "请重新提取密钥；若仍失败，QQ 可能更改了数据库格式。",
            CoreError::DbNotFound(_) => "请确认 QQ 已登录过至少一次，或手动指定数据目录。",
            CoreError::Snapshot(_) | CoreError::SnapshotUnstable => "稍后会自动重试；若持续出现请重启 QQ。",
            CoreError::Cipher(_) => "请重新提取密钥后重试。",
            CoreError::Schema(_) => "QQ 可能已更新数据库结构，请导出诊断报告。",
            CoreError::Archive(_) => "请在设置中尝试清空归档。",
            CoreError::Win(_) => "请以管理员身份运行后重试。",
            _ => "请稍后重试；若持续出现请查看诊断页。",
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;

/// Map a `windows` crate HRESULT into [`CoreError::Win`].
pub fn win_err<T>(r: windows::core::Result<T>) -> CoreResult<T> {
    r.map_err(|e| CoreError::Win(e.message().to_string()))
}
