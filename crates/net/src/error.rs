use std::{
    error::Error,
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use model::FailureKind;
use rustls::CertificateError;

/// 错误文本不含请求地址，可以写入日志。
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NetError {
    #[error("请求地址或请求头无效")]
    InvalidRequest,
    #[error("无法连接服务器")]
    Connect,
    #[error("请求超时")]
    Timeout,
    #[error("连接中断")]
    Interrupted,
    /// 服务器证书不在有效期内。多半是电视时间不对，提示用户核对 `device_time`。
    #[error("证书不在有效期内，请核对电视时间")]
    CertificateDate { device_time: SystemTime },
    #[error("服务器证书不可信")]
    Certificate,
    #[error("服务器返回 {0}")]
    Status(u16),
    #[error("响应超过大小限制")]
    TooLarge,
    #[error("服务器响应无法识别")]
    InvalidResponse,
    #[error("无法初始化加密连接")]
    Setup,
}

impl NetError {
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Connect | Self::Timeout | Self::Interrupted => FailureKind::Retryable,
            Self::Status(408 | 429 | 500..=599) => FailureKind::Retryable,
            Self::CertificateDate { .. } | Self::Status(401 | 403) => FailureKind::NeedsUser,
            _ => FailureKind::Permanent,
        }
    }

    pub(crate) fn from_reqwest(error: &reqwest::Error) -> Self {
        if let Some(rustls::Error::InvalidCertificate(reason)) = find_tls_error(error) {
            return Self::from_certificate(reason);
        }
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_builder() {
            Self::InvalidRequest
        } else if error.is_connect() {
            Self::Connect
        } else if error.is_redirect() {
            Self::InvalidResponse
        } else {
            Self::Interrupted
        }
    }

    fn from_certificate(reason: &CertificateError) -> Self {
        match reason {
            CertificateError::ExpiredContext { time, .. } | CertificateError::NotValidYetContext { time, .. } => {
                Self::CertificateDate { device_time: UNIX_EPOCH + Duration::from_secs(time.as_secs()) }
            }
            CertificateError::Expired | CertificateError::NotValidYet => {
                Self::CertificateDate { device_time: SystemTime::now() }
            }
            _ => Self::Certificate,
        }
    }
}

fn find_tls_error<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a rustls::Error> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(found) = error.downcast_ref() {
            return Some(found);
        }
        // `io::Error::source` 会跳过它直接包裹的那一层
        current = match error.downcast_ref::<io::Error>().and_then(io::Error::get_ref) {
            Some(inner) => Some(inner),
            None => error.source(),
        };
    }
    None
}
