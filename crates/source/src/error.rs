use model::FailureKind;
use net::NetError;
use store::StoreError;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SourceError {
    #[error("只支持 HTTP 或 HTTPS 的音源地址")]
    InvalidAddress,
    #[error("音源脚本不完整或格式不对")]
    InvalidScript,
    #[error("音源没有声明支持的平台")]
    NoSupportedPlatform,
    #[error("还没有导入音源")]
    NotImported,
    /// 脚本自己给出的说明。来自第三方，可以显示但不能写入日志。
    #[error("音源返回错误")]
    Script(String),
    #[error("音源没有给出播放地址")]
    NoAddress,
    #[error("音源没有响应")]
    Unresponsive,
    /// 短时间内多次崩溃，已停止自动重启。
    #[error("音源反复崩溃，已停用")]
    Stopped,
    #[error("下载音源失败")]
    Download(#[source] NetError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl SourceError {
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Script(_) | Self::NoAddress | Self::Unresponsive => FailureKind::Retryable,
            Self::NotImported | Self::Stopped | Self::InvalidAddress => FailureKind::NeedsUser,
            Self::InvalidScript | Self::NoSupportedPlatform => FailureKind::Permanent,
            Self::Download(error) => error.kind(),
            Self::Store(error) => error.kind(),
        }
    }
}
