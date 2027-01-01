//! 本地假服务器：每个连接按顺序执行一个预设动作，并记录收到的请求。
use std::sync::{Arc, Mutex};

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, date_time_ymd};
use tempfile::TempDir;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, crypto::ring, pki_types::PrivatePkcs8KeyDer},
};

#[derive(Clone)]
pub enum Reply {
    /// 发送这些内容后关闭连接。
    Send(String),
    /// 收到请求后不回应，直到对方放弃。
    Hang,
    /// 发送一部分后不再动。
    SendThenHang(String),
}

pub struct Server {
    pub url: String,
    pub requests: Arc<Mutex<Vec<String>>>,
}

pub fn ok(body: &str) -> Reply {
    response("200 OK", "", body)
}

pub fn response(status: &str, headers: &str, body: &str) -> Reply {
    let length = body.len();
    Reply::Send(format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"))
}

impl Server {
    pub async fn start(replies: Vec<Reply>) -> Self {
        Self::listen(replies, None).await
    }

    pub async fn start_tls(replies: Vec<Reply>, config: ServerConfig) -> Self {
        Self::listen(replies, Some(TlsAcceptor::from(Arc::new(config)))).await
    }

    async fn listen(replies: Vec<Reply>, tls: Option<TlsAcceptor>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = if tls.is_some() { format!("https://localhost:{port}") } else { format!("http://127.0.0.1:{port}") };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        tokio::spawn(async move {
            for reply in replies {
                let (socket, _) = listener.accept().await.unwrap();
                match &tls {
                    Some(acceptor) => {
                        if let Ok(stream) = acceptor.accept(socket).await {
                            answer(stream, reply, &log).await;
                        }
                    }
                    None => answer(socket, reply, &log).await,
                }
            }
        });
        Self { url, requests }
    }

    pub fn request(&self, index: usize) -> String {
        self.requests.lock().unwrap()[index].to_ascii_lowercase()
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

async fn answer(mut stream: impl AsyncRead + AsyncWrite + Unpin, reply: Reply, log: &Mutex<Vec<String>>) {
    let mut received = Vec::new();
    let mut buffer = [0; 4096];
    while !is_complete(&received) {
        match stream.read(&mut buffer).await {
            Ok(count) if count > 0 => received.extend_from_slice(&buffer[..count]),
            _ => return,
        }
    }
    log.lock().unwrap().push(String::from_utf8(received).unwrap());
    let (text, hang) = match reply {
        Reply::Send(text) => (text, false),
        Reply::Hang => (String::new(), true),
        Reply::SendThenHang(text) => (text, true),
    };
    let _ = stream.write_all(text.as_bytes()).await;
    let _ = stream.flush().await;
    if hang {
        // 对方断开时读取会立即返回
        let _ = stream.read(&mut buffer).await;
    } else {
        let _ = stream.shutdown().await;
    }
}

fn is_complete(received: &[u8]) -> bool {
    let text = String::from_utf8_lossy(received).to_ascii_lowercase();
    let Some((head, body)) = text.split_once("\r\n\r\n") else { return false };
    let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")?.parse().ok()).unwrap_or(0);
    body.len() >= length
}

/// 自建的根证书，以及放着它的“系统证书目录”。
pub struct TestAuthority {
    issuer: CertifiedIssuer<'static, KeyPair>,
    pub dir: TempDir,
}

impl TestAuthority {
    pub fn new() -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, "测试根证书");
        let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        // 安卓的证书文件在 PEM 之外还带有说明文字
        std::fs::write(dir.path().join("0a1b2c3d.0"), format!("{}Certificate:\n    Data:\n", issuer.pem())).unwrap();
        std::fs::write(dir.path().join("broken.0"), "-----BEGIN CERTIFICATE-----\n!!\n").unwrap();
        Self { issuer, dir }
    }

    pub fn server_config(&self, valid_years: (i32, i32)) -> ServerConfig {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
        params.not_before = date_time_ymd(valid_years.0, 1, 1);
        params.not_after = date_time_ymd(valid_years.1, 1, 1);
        let certificate = params.signed_by(&key, &self.issuer).unwrap();
        #[expect(deprecated, reason = "与产品代码使用同一种加密实现")]
        let provider = ring::default_provider();
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], PrivatePkcs8KeyDer::from(key.serialize_der()).into())
            .unwrap()
    }
}
