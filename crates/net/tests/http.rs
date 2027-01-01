#![allow(clippy::unwrap_used)]

mod server;

use std::{path::PathBuf, sync::Arc, time::Duration};

use model::FailureKind;
use net::{Body, Http, NetConfig, NetError, Request, ResumePoint};
use server::{Reply, Server, TestAuthority, ok, response};
use tokio::net::TcpListener;

/// 重试不等待，测试不依赖时间流逝。
fn config() -> NetConfig {
    NetConfig { system_root_dirs: Vec::new(), retry_delays: vec![Duration::ZERO; 2], ..NetConfig::default() }
}

fn http() -> Http {
    Http::new(config()).unwrap()
}

fn trusting(dir: PathBuf) -> Http {
    Http::new(NetConfig { system_root_dirs: vec![dir, "/不存在".into()], ..config() }).unwrap()
}

#[tokio::test]
async fn get_sends_headers_and_returns_the_body() {
    let server = Server::start(vec![response("200 OK", "X-Kind: a\r\n", "内容")]).await;
    let request = Request::new(format!("{}/p?q=1", server.url)).header("X-One", "1").header("x-one", "2");

    let reply = http().get(&request).await.unwrap();

    assert_eq!((reply.status, &reply.body[..]), (200, "内容".as_bytes()));
    assert_eq!(reply.header("x-kind"), Some("a"));
    let sent = server.request(0);
    assert!(sent.starts_with("get /p?q=1 http/1.1"));
    assert!(sent.contains("x-one: 2") && !sent.contains("x-one: 1"));
}

#[tokio::test]
async fn any_status_is_returned_and_can_be_turned_into_an_error() {
    let server = Server::start(vec![response("401 Unauthorized", "", "请登录")]).await;

    let reply = http().get(&Request::new(&server.url)).await.unwrap();

    assert_eq!(&reply.body[..], "请登录".as_bytes());
    let error = reply.into_success().err().unwrap();
    assert!(matches!(error, NetError::Status(401)));
    assert_eq!(error.kind(), FailureKind::NeedsUser);
}

#[tokio::test]
async fn get_retries_after_a_dropped_connection_and_a_busy_server() {
    let cut_off = Reply::Send("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc".to_owned());
    let server = Server::start(vec![cut_off, response("503 Busy", "", ""), ok("done")]).await;

    let reply = http().get(&Request::new(&server.url)).await.unwrap();

    assert_eq!(&reply.body[..], b"done");
    assert_eq!(server.request_count(), 3);
}

#[tokio::test]
async fn get_gives_up_after_the_last_retry() {
    let server = Server::start(vec![response("503 Busy", "", ""); 3]).await;

    assert_eq!(http().get(&Request::new(&server.url)).await.unwrap().status, 503);
    assert_eq!(server.request_count(), 3);
}

#[tokio::test]
async fn get_does_not_retry_an_ordinary_failure() {
    let server = Server::start(vec![response("404 Not Found", "", ""), ok("")]).await;

    assert_eq!(http().get(&Request::new(&server.url)).await.unwrap().status, 404);
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn post_is_never_sent_twice_once_the_server_has_it() {
    let server = Server::start(vec![Reply::Send(String::new()), ok("")]).await;

    let result = http().post(&Request::new(&server.url), Body::json("{\"a\":1}")).await;

    assert!(matches!(result, Err(NetError::Interrupted)));
    assert_eq!(server.request_count(), 1);
    assert!(server.request(0).contains("content-type: application/json"));
    assert!(server.request(0).ends_with("{\"a\":1}"));
}

#[tokio::test]
async fn post_keeps_the_callers_content_type() {
    let server = Server::start(vec![ok("")]).await;

    let request = Request::new(&server.url).header("Content-Type", "text/plain");
    http().post(&request, Body::form("a=1")).await.unwrap();

    assert!(server.request(0).contains("content-type: text/plain"));
    assert!(!server.request(0).contains("form-urlencoded"));
}

#[tokio::test]
async fn reports_a_server_that_cannot_be_reached() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();

    let error = http().get(&Request::new(format!("http://127.0.0.1:{port}"))).await.err().unwrap();

    assert!(matches!(error, NetError::Connect));
    assert_eq!(error.kind(), FailureKind::Retryable);
}

#[tokio::test]
async fn stops_waiting_when_the_time_limit_is_reached() {
    let server = Server::start(vec![Reply::Hang; 3]).await;

    let request = Request::new(&server.url).timeout(Duration::from_millis(50));

    assert!(matches!(http().get(&request).await, Err(NetError::Timeout)));
}

#[tokio::test]
async fn dropping_a_request_closes_its_connection() {
    let server = Server::start(vec![Reply::Hang, ok("next")]).await;
    let http = http();
    let request = Request::new(&server.url);
    let first = tokio::spawn({
        let (http, request) = (http.clone(), request.clone());
        async move { http.get(&request).await.map(|_| ()) }
    });
    while server.request_count() == 0 {
        tokio::task::yield_now().await;
    }

    first.abort();

    // 假服务器一次只处理一个连接，第二个请求有回应说明第一个已断开
    assert_eq!(&http.get(&request).await.unwrap().body[..], b"next");
}

#[tokio::test]
async fn refuses_a_response_that_is_too_large() {
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nabcde\r\n0\r\n\r\n";
    let server = Server::start(vec![ok("abcde"), Reply::Send(chunked.to_owned())]).await;
    let http = http();
    for _ in 0..2 {
        let result = http.get(&Request::new(&server.url).max_bytes(4)).await;
        assert!(matches!(result, Err(NetError::TooLarge)));
    }
}

#[tokio::test]
async fn follows_redirects_without_revealing_the_previous_address() {
    let target = Server::start(vec![ok("moved")]).await;
    let moved = response("302 Found", &format!("Location: {}/new\r\n", target.url), "");
    let server = Server::start(vec![moved]).await;

    let reply = http().get(&Request::new(format!("{}/old?token=x", server.url))).await.unwrap();

    assert_eq!(reply.url, format!("{}/new", target.url));
    assert!(!target.request(0).contains("referer"));
}

#[tokio::test]
async fn refuses_addresses_and_headers_it_cannot_send() {
    for request in [
        Request::new("file:///etc/hosts"),
        Request::new("不是地址"),
        Request::new("http://127.0.0.1").header("X-A", "a\r\nX-B: b"),
    ] {
        assert!(matches!(http().get(&request).await, Err(NetError::InvalidRequest)));
    }
}

#[tokio::test]
async fn resumes_a_broken_download_where_it_stopped() {
    let first = "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nabc";
    let rest = response("206 Partial Content", "Content-Range: bytes 3-5/6\r\n", "def");
    let server = Server::start(vec![Reply::Send(first.to_owned()), rest]).await;
    let (http, request) = (http(), Request::new(&server.url));

    let mut download = http.stream(&request, &ResumePoint::default()).await.unwrap();
    assert_eq!((download.position(), download.total()), (0, Some(6)));
    assert_eq!(&download.next().await.unwrap().unwrap()[..], b"abc");
    assert!(matches!(download.next().await, Err(NetError::Interrupted)));

    let mut download = http.stream(&request, &download.resume_point()).await.unwrap();
    assert_eq!((download.position(), download.total()), (3, Some(6)));
    assert_eq!(&download.next().await.unwrap().unwrap()[..], b"def");
    assert!(download.next().await.unwrap().is_none());
    assert!(!server.request(0).contains("range:"));
    assert!(server.request(0).contains("accept-encoding: identity"));
    assert!(server.request(1).contains("\r\nrange: bytes=3-\r\n"));
    assert!(server.request(1).contains("if-range: \"v1\""));
}

#[tokio::test]
async fn tells_the_caller_when_the_server_starts_over() {
    let server = Server::start(vec![ok("abcdef")]).await;

    let download = http().stream(&Request::new(&server.url), &ResumePoint::at(3)).await.unwrap();

    assert_eq!(download.position(), 0);
}

#[tokio::test]
async fn rejects_a_part_that_was_not_asked_for() {
    let wrong = response("206 Partial Content", "Content-Range: bytes 0-2/6\r\n", "abc");
    let server = Server::start(vec![wrong]).await;

    let result = http().stream(&Request::new(&server.url), &ResumePoint::at(3)).await;

    assert!(matches!(result, Err(NetError::InvalidResponse)));
}

#[tokio::test]
async fn reports_an_expired_download_address() {
    let server = Server::start(vec![response("403 Forbidden", "", "")]).await;

    let result = http().stream(&Request::new(&server.url), &ResumePoint::default()).await;

    assert!(matches!(result, Err(NetError::Status(403))));
}

#[tokio::test]
async fn a_stalled_download_times_out() {
    let partial = "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabc";
    let server = Server::start(vec![Reply::SendThenHang(partial.to_owned())]).await;
    let http = Http::new(NetConfig { read_timeout: Duration::from_millis(100), ..config() }).unwrap();

    let mut download = http.stream(&Request::new(&server.url), &ResumePoint::default()).await.unwrap();

    assert_eq!(&download.next().await.unwrap().unwrap()[..], b"abc");
    assert!(matches!(download.next().await, Err(NetError::Timeout)));
}

#[tokio::test]
async fn trusts_certificates_from_the_system_directory() {
    let authority = TestAuthority::new();
    let server = Server::start_tls(vec![ok("secure")], authority.server_config((2020, 2090))).await;

    let reply = trusting(authority.dir.path().into()).get(&Request::new(&server.url)).await.unwrap();

    assert_eq!(&reply.body[..], b"secure");
}

#[tokio::test]
async fn refuses_an_untrusted_certificate_without_retrying() {
    let server = Server::start_tls(vec![ok(""); 3], TestAuthority::new().server_config((2020, 2090))).await;

    let error = http().get(&Request::new(&server.url)).await.err().unwrap();

    assert!(matches!(error, NetError::Certificate));
    assert_eq!(server.request_count(), 0);
}

#[tokio::test]
async fn asks_the_user_to_check_the_clock_when_the_certificate_date_is_wrong() {
    let authority = TestAuthority::new();
    for years in [(2080, 2090), (2010, 2011)] {
        let server = Server::start_tls(vec![ok("")], authority.server_config(years)).await;

        let error = trusting(authority.dir.path().into()).get(&Request::new(&server.url)).await.err().unwrap();

        assert!(matches!(error, NetError::CertificateDate { .. }), "{error:?}");
        assert_eq!(error.kind(), FailureKind::NeedsUser);
    }
}

#[tokio::test]
async fn uses_the_proxy_only_for_addresses_that_need_it() {
    let proxy = Server::start(vec![ok("经过代理")]).await;
    let direct = Server::start(vec![ok("直接连接")]).await;
    let address = proxy.url.clone();
    let lookup = move |url: &str| url.starts_with("http://far.test/").then(|| address.clone());
    let http = Http::new(NetConfig { proxy: Some(Arc::new(lookup)), ..config() }).unwrap();

    let reply = http.get(&Request::new("http://far.test/song")).await.unwrap();
    assert_eq!(&reply.body[..], "经过代理".as_bytes());
    assert!(proxy.request(0).starts_with("get http://far.test/song http/1.1"));

    let reply = http.get(&Request::new(&direct.url)).await.unwrap();
    assert_eq!(&reply.body[..], "直接连接".as_bytes());
}
