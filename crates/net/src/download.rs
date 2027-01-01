use bytes::Bytes;
use reqwest::{
    StatusCode,
    header::{CONTENT_RANGE, ETAG, HeaderMap, HeaderValue, IF_RANGE, LAST_MODIFIED, RANGE},
};

use crate::NetError;

/// 从哪里继续下载。由 [`Download::resume_point`] 得到，也可以只指定位置（用于跳转播放）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResumePoint {
    pub offset: u64,
    /// 文件的版本标记。带上它后，文件变了服务器会从头返回，不会拼出错误内容。
    validator: Option<HeaderValue>,
}

impl ResumePoint {
    pub fn at(offset: u64) -> Self {
        Self { offset, validator: None }
    }

    pub(crate) fn apply(&self, headers: &mut HeaderMap) {
        if self.offset == 0 {
            return;
        }
        if let Ok(range) = HeaderValue::from_str(&format!("bytes={}-", self.offset)) {
            headers.insert(RANGE, range);
        }
        if let Some(validator) = &self.validator {
            headers.insert(IF_RANGE, validator.clone());
        }
    }
}

/// 边下边用的响应。
pub struct Download {
    response: reqwest::Response,
    position: u64,
    total: Option<u64>,
    validator: Option<HeaderValue>,
}

impl Download {
    pub(crate) fn new(response: reqwest::Response, requested: u64) -> Result<Self, NetError> {
        let headers = response.headers();
        let (position, total) = match response.status() {
            StatusCode::PARTIAL_CONTENT => {
                let range = headers.get(CONTENT_RANGE).and_then(|value| value.to_str().ok()).and_then(parse_range);
                range.filter(|(start, _)| *start == requested).ok_or(NetError::InvalidResponse)?
            }
            status if status.is_success() => (0, response.content_length()),
            status => return Err(NetError::Status(status.as_u16())),
        };
        // 弱 ETag 不能用于续传
        let strong_etag = headers.get(ETAG).filter(|tag| !tag.as_bytes().starts_with(b"W/"));
        let validator = strong_etag.or_else(|| headers.get(LAST_MODIFIED)).cloned();
        Ok(Self { response, position, total, validator })
    }

    /// 下一段数据在文件中的位置。服务器不支持续传或文件已变化时，开头会是 0 而不是请求的位置。
    pub fn position(&self) -> u64 {
        self.position
    }

    /// 整个文件的大小，服务器没有给出时为空。
    pub fn total(&self) -> Option<u64> {
        self.total
    }

    pub fn content_type(&self) -> Option<&str> {
        self.response.headers().get(reqwest::header::CONTENT_TYPE)?.to_str().ok()
    }

    /// 读取下一段，全部读完后返回 `None`。中途断开返回错误，可从 [`Self::resume_point`] 继续。
    pub async fn next(&mut self) -> Result<Option<Bytes>, NetError> {
        let chunk = self.response.chunk().await.map_err(|error| NetError::from_reqwest(&error))?;
        if let Some(chunk) = &chunk {
            self.position += chunk.len() as u64;
        }
        Ok(chunk)
    }

    pub fn resume_point(&self) -> ResumePoint {
        ResumePoint { offset: self.position, validator: self.validator.clone() }
    }
}

/// 解析 `bytes 100-199/200`，总大小未知时写作 `*`。
fn parse_range(text: &str) -> Option<(u64, Option<u64>)> {
    let (range, total) = text.strip_prefix("bytes ")?.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}
