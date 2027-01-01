use net::{Body, Http, Request};
use serde_json::Value;

use crate::CatalogError;

const BROWSER: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

pub(crate) type Headers<'a> = &'a [(&'a str, &'a str)];

/// 访问音乐平台。没有指定时使用桌面浏览器的 `User-Agent`。
#[derive(Clone)]
pub(crate) struct Client {
    http: Http,
    #[cfg(test)]
    recording: Option<tests::Recording>,
}

impl Client {
    pub fn live(http: Http) -> Self {
        Self {
            http,
            #[cfg(test)]
            recording: None,
        }
    }

    pub async fn get_json(&self, url: &str, headers: Headers<'_>) -> Result<Value, CatalogError> {
        parse(&self.get_text(url, headers).await?)
    }

    pub async fn get_text(&self, url: &str, headers: Headers<'_>) -> Result<String, CatalogError> {
        self.send("GET", url, headers, None).await
    }

    pub async fn post_json(&self, url: &str, headers: Headers<'_>, body: &Value) -> Result<Value, CatalogError> {
        parse(&self.send("POST", url, headers, Some(body.to_string())).await?)
    }

    async fn send(
        &self,
        method: &str,
        url: &str,
        headers: Headers<'_>,
        body: Option<String>,
    ) -> Result<String, CatalogError> {
        #[cfg(test)]
        if let Some(recording) = &self.recording {
            return recording.answer(url, headers, body);
        }
        let request = Request::new(url).header("User-Agent", BROWSER);
        let request = headers.iter().fold(request, |request, (name, value)| request.header(*name, *value));
        let response = self.http.send(method, &request, body.map(Body::json)).await?.into_success()?;
        Ok(String::from_utf8_lossy(&response.body).into_owned())
    }
}

fn parse(text: &str) -> Result<Value, CatalogError> {
    serde_json::from_str(text)
        .ok()
        .filter(|value: &Value| value.is_object() || value.is_array())
        .ok_or(CatalogError::InvalidResponse)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use net::NetConfig;

    use super::*;

    /// 依次返回预设内容，并记录请求。
    #[derive(Clone, Default)]
    pub(crate) struct Recording {
        replies: Arc<Mutex<VecDeque<String>>>,
        requests: Arc<Mutex<Vec<Sent>>>,
    }

    #[derive(Clone)]
    pub(crate) struct Sent {
        pub url: String,
        pub headers: Vec<(String, String)>,
        pub body: Value,
    }

    impl Recording {
        pub fn client(replies: &[&str]) -> (Client, Self) {
            let recording = Self::default();
            recording.replies.lock().unwrap().extend(replies.iter().map(|reply| (*reply).to_owned()));
            let http = Http::new(NetConfig { system_root_dirs: Vec::new(), ..NetConfig::default() }).unwrap();
            (Client { http, recording: Some(recording.clone()) }, recording)
        }

        pub fn sent(&self) -> Vec<Sent> {
            self.requests.lock().unwrap().clone()
        }

        pub fn url(&self) -> String {
            self.sent()[0].url.clone()
        }

        pub fn answer(&self, url: &str, headers: Headers<'_>, body: Option<String>) -> Result<String, CatalogError> {
            let headers = headers.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
            let body = body.map_or(Value::Null, |body| serde_json::from_str(&body).unwrap());
            self.requests.lock().unwrap().push(Sent { url: url.to_owned(), headers, body });
            self.replies.lock().unwrap().pop_front().ok_or(CatalogError::InvalidResponse)
        }
    }
}
