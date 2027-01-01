use std::{io, rc::Rc, time::Duration};

use net::{Body, Http, NetError, Request, Response};
use serde_json::{Map, Value, json};
use tokio::runtime::{Builder, Runtime};
use url::form_urlencoded;

const USER_AGENT: &str = "Mozilla/5.0 (Linux; Android TV) MugglesMusic/2";
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);

/// 脚本的网络请求。对脚本来说是同步的，与旧版一致。
#[derive(Clone)]
pub(super) struct HttpBridge {
    runtime: Rc<Runtime>,
    http: Http,
}

impl HttpBridge {
    pub fn new(http: Http) -> io::Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        Ok(Self { runtime: Rc::new(runtime), http })
    }

    /// 返回 `{"response": {...}}` 或 `{"error": "..."}`。
    pub fn request(&self, url: &str, options: &str) -> String {
        let options: Map<String, Value> = serde_json::from_str(options).unwrap_or_default();
        let result = match self.runtime.block_on(self.send(url, &options)) {
            Ok(response) => json!({ "response": describe(&response) }),
            Err(error) => json!({ "error": error.to_string() }),
        };
        result.to_string()
    }

    async fn send(&self, url: &str, options: &Map<String, Value>) -> Result<Response, NetError> {
        let method = options.get("method").and_then(Value::as_str).unwrap_or("GET").to_ascii_uppercase();
        let mut request =
            Request::new(url).header("User-Agent", USER_AGENT).timeout(TIMEOUT).max_bytes(MAX_RESPONSE_BYTES);
        for (name, value) in options.get("headers").and_then(Value::as_object).into_iter().flatten() {
            if !value.is_null() {
                request = request.header(name, text(value));
            }
        }
        let needs_body = matches!(method.as_str(), "POST" | "PUT" | "PATCH");
        let body = needs_body.then(|| body(options));
        self.http.send(&method, &request, body).await
    }
}

fn body(options: &Map<String, Value>) -> Body {
    if let Some(form) = options.get("form").and_then(Value::as_object).filter(|form| !form.is_empty()) {
        let mut encoded = form_urlencoded::Serializer::new(String::new());
        for (name, value) in form {
            encoded.append_pair(name, &if value.is_null() { String::new() } else { text(value) });
        }
        return Body::form(encoded.finish());
    }
    match options.get("body") {
        None | Some(Value::Null) => Body::empty(),
        Some(value) => Body::json(text(value)),
    }
}

fn describe(response: &Response) -> Value {
    let content = String::from_utf8_lossy(&response.body);
    // 与旧版一致：能解析成 JSON 就给对象，否则给原文
    let body = match content.trim() {
        "" => Value::Null,
        text => serde_json::from_str(text).unwrap_or_else(|_| Value::from(&*content)),
    };
    let headers: Map<String, Value> =
        response.headers().map(|(name, value)| (name.to_owned(), Value::from(value))).collect();
    json!({
        "statusCode": response.status,
        "statusMessage": response.status_text(),
        "url": response.url,
        "ok": (200..300).contains(&response.status),
        "headers": headers,
        "body": body,
    })
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}
