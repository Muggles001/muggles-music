use catalog::CatalogError;
use model::FailureKind;
use net::NetError;
use source::SourceError;
use store::StoreError;

/// 错误文本不含地址和搜索内容，可以写入日志。
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PlayerError {
    /// 试过所有途径，没有可用的播放地址。
    #[error("这首歌暂时无法播放")]
    Unavailable,
    #[error("获取播放地址超时")]
    Timeout,
    #[error("无法识别的音频格式")]
    UnsupportedFormat,
    #[error("音频内容已损坏")]
    Damaged,
    #[error("无法打开音频输出")]
    Output,
    #[error("无法启动播放线程")]
    Thread,
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Network(#[from] NetError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl PlayerError {
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Unavailable | Self::Timeout | Self::Output => FailureKind::Retryable,
            Self::UnsupportedFormat | Self::Damaged | Self::Thread => FailureKind::Permanent,
            Self::Source(error) => error.kind(),
            Self::Catalog(error) => error.kind(),
            Self::Network(error) => error.kind(),
            Self::Store(error) => error.kind(),
        }
    }
}
