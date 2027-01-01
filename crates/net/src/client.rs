use std::{future::Future, path::PathBuf, sync::Arc, time::Duration};

use reqwest::{
    Client, Method, Proxy, RequestBuilder,
    header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderValue},
};
use tokio::time::{sleep, timeout};

use crate::{Body, Download, NetError, Request, Response, ResumePoint, tls};

/// 由目标地址查询代理地址，如 `http://127.0.0.1:8080`。
pub type ProxyLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct NetConfig {
    /// 每次连接前查询代理；没有时直接连接。
    pub proxy: Option<ProxyLookup>,
    /// 存放系统根证书的目录，不存在的会忽略。
    pub system_root_dirs: Vec<PathBuf>,
    pub connect_timeout: Duration,
    /// 多久收不到新数据算超时。
    pub read_timeout: Duration,
    /// `get` 和 `post` 的总时限，含重试。
    pub total_timeout: Duration,
    /// 每次重试前的等待时间，个数即重试次数。
    pub retry_delays: Vec<Duration>,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            proxy: None,
            // Android 14 起系统证书随 conscrypt 模块更新，旧目录不再是最新的
            system_root_dirs: ["/apex/com.android.conscrypt/cacerts", "/system/etc/security/cacerts"]
                .map(PathBuf::from)
                .into(),
            connect_timeout: Duration::from_secs(12),
            read_timeout: Duration::from_secs(20),
            total_timeout: Duration::from_secs(25),
            retry_delays: vec![Duration::from_millis(300), Duration::from_secs(1)],
        }
    }
}

/// 可廉价复制，副本共用连接池。
#[derive(Clone)]
pub struct Http {
    client: Client,
    total_timeout: Duration,
    retry_delays: Vec<Duration>,
}

impl Http {
    /// 会读取系统证书，应在后台线程创建。
    pub fn new(config: NetConfig) -> Result<Self, NetError> {
        let mut builder = Client::builder()
            .tls_backend_preconfigured(tls::client_config(&config.system_root_dirs)?)
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_timeout)
            .referer(false);
        if let Some(lookup) = config.proxy {
            builder = builder.proxy(Proxy::custom(move |url| lookup(url.as_str())));
        }
        let client = builder.build().map_err(|_| NetError::Setup)?;
        Ok(Self { client, total_timeout: config.total_timeout, retry_delays: config.retry_delays })
    }

    /// 连接失败、中断、超时和 502、503、504 会自动重试。
    pub async fn get(&self, request: &Request) -> Result<Response, NetError> {
        self.send("GET", request, None).await
    }

    /// 只在没能连上服务器时重试；请求可能已送达时不会重发。
    pub async fn post(&self, request: &Request, body: Body) -> Result<Response, NetError> {
        self.send("POST", request, Some(body)).await
    }

    /// 使用任意方法。`GET` 和 `HEAD` 的重试规则同 [`Self::get`]，其余同 [`Self::post`]。
    pub async fn send(&self, method: &str, request: &Request, body: Option<Body>) -> Result<Response, NetError> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| NetError::InvalidRequest)?;
        let is_repeatable = matches!(method, Method::GET | Method::HEAD);
        let mut headers = request.headers()?;
        let mut builder = self.client.request(method, request.url()?);
        if let Some(body) = body {
            if let Some(content_type) = body.content_type {
                headers.entry(CONTENT_TYPE).or_insert(HeaderValue::from_static(content_type));
            }
            builder = builder.body(body.bytes);
        }
        let builder = builder.headers(headers);
        let attempt = || self.fetch(&builder, request.max_bytes);
        let should_retry = |result: &Result<Response, NetError>| match result {
            Ok(response) => is_repeatable && matches!(response.status, 502..=504),
            Err(NetError::Connect) => true,
            Err(error) => is_repeatable && is_transient(error),
        };
        self.with_deadline(request, self.with_retry(attempt, should_retry)).await
    }

    /// 从指定位置开始下载。总时限只管到收到响应头为止，之后按 `read_timeout` 判断。
    ///
    /// 中途断开不会自动续传，因为间隔和次数取决于播放缓冲，由播放器决定。
    pub async fn stream(&self, request: &Request, from: &ResumePoint) -> Result<Download, NetError> {
        let mut headers = request.headers()?;
        // 压缩后的位置与文件位置对不上，无法续传
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        from.apply(&mut headers);
        let builder = self.client.get(request.url()?).headers(headers);
        let attempt = || async {
            let response = send(&builder).await?;
            Download::new(response, from.offset)
        };
        let should_retry = |result: &Result<Download, NetError>| match result {
            Ok(_) => false,
            Err(error) => is_transient(error) || matches!(error, NetError::Status(502..=504)),
        };
        self.with_deadline(request, self.with_retry(attempt, should_retry)).await
    }

    async fn fetch(&self, builder: &RequestBuilder, max_bytes: usize) -> Result<Response, NetError> {
        let mut response = send(builder).await?;
        if response.content_length().is_some_and(|length| length > max_bytes as u64) {
            return Err(NetError::TooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| NetError::from_reqwest(&error))? {
            if body.len() + chunk.len() > max_bytes {
                return Err(NetError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response {
            status: response.status().as_u16(),
            url: response.url().to_string(),
            headers: response.headers().clone(),
            body: body.into(),
        })
    }

    async fn with_retry<T, F>(
        &self,
        attempt: impl Fn() -> F,
        should_retry: impl Fn(&Result<T, NetError>) -> bool,
    ) -> Result<T, NetError>
    where
        F: Future<Output = Result<T, NetError>>,
    {
        for delay in &self.retry_delays {
            let result = attempt().await;
            if !should_retry(&result) {
                return result;
            }
            sleep(*delay).await;
        }
        attempt().await
    }

    async fn with_deadline<T>(
        &self,
        request: &Request,
        work: impl Future<Output = Result<T, NetError>>,
    ) -> Result<T, NetError> {
        timeout(request.timeout.unwrap_or(self.total_timeout), work).await.unwrap_or(Err(NetError::Timeout))
    }
}

async fn send(builder: &RequestBuilder) -> Result<reqwest::Response, NetError> {
    let builder = builder.try_clone().ok_or(NetError::InvalidRequest)?;
    builder.send().await.map_err(|error| NetError::from_reqwest(&error))
}

fn is_transient(error: &NetError) -> bool {
    matches!(error, NetError::Connect | NetError::Interrupted | NetError::Timeout)
}
