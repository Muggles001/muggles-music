use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::NetError;

const DEFAULT_MAX_BYTES: usize = 32 * 1024 * 1024;

/// 一次请求的地址、请求头和限制。
#[derive(Clone)]
pub struct Request {
    url: String,
    headers: Vec<(String, String)>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) max_bytes: usize,
}

impl Request {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into(), headers: Vec::new(), timeout: None, max_bytes: DEFAULT_MAX_BYTES }
    }

    /// 同名请求头以最后一次设置为准。
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// 总时限，含重试；不设置时使用 [`crate::NetConfig::total_timeout`]。
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    #[must_use]
    pub fn max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub(crate) fn url(&self) -> Result<reqwest::Url, NetError> {
        let url = reqwest::Url::parse(&self.url).map_err(|_| NetError::InvalidRequest)?;
        if matches!(url.scheme(), "http" | "https") { Ok(url) } else { Err(NetError::InvalidRequest) }
    }

    pub(crate) fn headers(&self) -> Result<HeaderMap, NetError> {
        let mut map = HeaderMap::new();
        for (name, value) in &self.headers {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| NetError::InvalidRequest)?;
            map.insert(name, HeaderValue::from_str(value).map_err(|_| NetError::InvalidRequest)?);
        }
        Ok(map)
    }
}

/// 请求内容。请求头里没有 `Content-Type` 时使用这里的类型。
#[derive(Clone)]
pub struct Body {
    pub(crate) content_type: Option<&'static str>,
    pub(crate) bytes: Bytes,
}

impl Body {
    pub fn json(text: impl Into<Bytes>) -> Self {
        Self { content_type: Some("application/json; charset=utf-8"), bytes: text.into() }
    }

    /// 已编码的表单内容。
    pub fn form(text: impl Into<Bytes>) -> Self {
        Self { content_type: Some("application/x-www-form-urlencoded"), bytes: text.into() }
    }

    pub fn empty() -> Self {
        Self { content_type: None, bytes: Bytes::new() }
    }
}

/// 完整读入内存的响应。任何状态码都算成功返回，由调用方判断。
pub struct Response {
    pub status: u16,
    /// 跳转后的最终地址。
    pub url: String,
    pub body: Bytes,
    pub(crate) headers: HeaderMap,
}

impl Response {
    /// 非 2xx 状态转为错误。
    pub fn into_success(self) -> Result<Self, NetError> {
        if (200..300).contains(&self.status) { Ok(self) } else { Err(NetError::Status(self.status)) }
    }

    /// 状态码的标准说明，例如 `Not Found`。
    pub fn status_text(&self) -> &'static str {
        reqwest::StatusCode::from_u16(self.status).ok().and_then(|status| status.canonical_reason()).unwrap_or("")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers.iter().filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
    }
}
