use std::fmt;

use url::Url;

/// 歌曲和歌单从哪里来。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendMode {
    LxServer,
    DirectSource,
}

impl BackendMode {
    pub fn code(self) -> &'static str {
        match self {
            Self::LxServer => "LXSERVER",
            Self::DirectSource => "DIRECT_SOURCE",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [Self::LxServer, Self::DirectSource].into_iter().find(|mode| mode.code() == code)
    }
}

/// 校验过的 LXserver 地址，总以 `/` 结尾，不含查询和片段。
#[derive(Clone, PartialEq, Eq)]
pub struct ServerUrl(Url);

impl ServerUrl {
    /// 用户没写协议时按 `https` 处理。
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let lower = text.to_ascii_lowercase();
        let has_scheme = lower.starts_with("http://") || lower.starts_with("https://");
        let mut url = if has_scheme { Url::parse(text).ok()? } else { Url::parse(&format!("https://{text}")).ok()? };
        url.host_str().filter(|host| !host.is_empty())?;
        url.set_query(None);
        url.set_fragment(None);
        if !url.path().ends_with('/') {
            let path = format!("{}/", url.path());
            url.set_path(&path);
        }
        Some(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// 服务器地址属于隐私，调试输出也不显示。
impl fmt::Debug for ServerUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServerUrl(..)")
    }
}
