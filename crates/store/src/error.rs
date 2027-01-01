use model::FailureKind;
use rusqlite::ErrorCode;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    #[error("数据库操作失败")]
    Database(#[from] rusqlite::Error),
    #[error("读写文件失败")]
    File(#[from] std::io::Error),
    #[error("数据格式不正确")]
    Format(#[from] serde_json::Error),
    /// 数据由更新的版本写入，继续使用会破坏它。
    #[error("数据来自更新的版本（{found}）")]
    NewerVersion { found: i64 },
}

impl StoreError {
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Database(error) => match error.sqlite_error_code() {
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => FailureKind::Retryable,
                Some(ErrorCode::DiskFull) => FailureKind::NeedsUser,
                _ => FailureKind::Permanent,
            },
            Self::File(error) if error.kind() == std::io::ErrorKind::StorageFull => FailureKind::NeedsUser,
            Self::File(_) => FailureKind::Retryable,
            Self::Format(_) => FailureKind::Permanent,
            Self::NewerVersion { .. } => FailureKind::NeedsUser,
        }
    }

    pub(crate) fn is_damage(&self) -> bool {
        matches!(self, Self::Database(error) if matches!(
            error.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        ))
    }
}
