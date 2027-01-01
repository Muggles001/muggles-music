use model::FailureKind;
use net::NetError;
use store::StoreError;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CatalogError {
    #[error("还没有设置音乐来源")]
    NotConfigured,
    /// 服务器给出的说明。可以显示，不能写入日志。
    #[error("用户名或密码错误")]
    SignInRejected(Option<String>),
    #[error("返回的内容无法识别")]
    InvalidResponse,
    #[error("服务器没有给出播放地址")]
    NoAddress,
    #[error(transparent)]
    Network(#[from] NetError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl CatalogError {
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::NotConfigured | Self::SignInRejected(_) => FailureKind::NeedsUser,
            Self::InvalidResponse | Self::NoAddress => FailureKind::Retryable,
            Self::Network(error) => error.kind(),
            Self::Store(error) => error.kind(),
        }
    }
}
