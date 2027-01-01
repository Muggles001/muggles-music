#![allow(clippy::unwrap_used)]

use std::{
    io::Cursor,
    sync::{Arc, Mutex},
};

use catalog::{Catalog, CatalogError, sign_in};
use image::{ImageFormat, Rgb, RgbImage};
use model::{BackendMode, FailureKind, MusicPlatform::Netease, Quality, Song};
use net::{Http, NetConfig};
use store::{Account, Store};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// 依次返回预设的状态码和内容，并记录请求。
struct Server {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start<B: AsRef<[u8]>>(replies: &[(u16, B)]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/base", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let replies: Vec<_> = replies.iter().map(|(status, body)| (*status, body.as_ref().to_owned())).collect();
        let log = requests.clone();
        tokio::spawn(async move {
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut received = Vec::new();
                while !is_complete(&received) {
                    stream.read_buf(&mut received).await.unwrap();
                }
                log.lock().unwrap().push(String::from_utf8(received).unwrap());
                let length = body.len();
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
                stream.write_all(&[head.as_bytes(), &body].concat()).await.unwrap();
            }
        });
        Self { url, requests }
    }

    fn request(&self, index: usize) -> String {
        self.requests.lock().unwrap()[index].clone()
    }

    /// 请求行，例如 `GET /path`。
    fn line(&self, index: usize) -> String {
        self.request(index).split(" HTTP/").next().unwrap().to_owned()
    }
}

fn is_complete(received: &[u8]) -> bool {
    let text = String::from_utf8_lossy(received).to_ascii_lowercase();
    let Some((head, _)) = text.split_once("\r\n\r\n") else { return false };
    let length =
        head.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |text| text.parse().unwrap());
    received.len() >= head.len() + 4 + length
}

fn http() -> Http {
    Http::new(NetConfig { system_root_dirs: Vec::new(), ..NetConfig::default() }).unwrap()
}

fn account(server: &Server, token: &str) -> Account {
    Account { server_url: server.url.clone(), username: "user".into(), password: "pass".into(), token: token.into() }
}

fn connect(account: &Account) -> (Catalog, Arc<Store>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap().store);
    store.credentials().save_account(account).unwrap();
    store.credentials().set_backend_mode(BackendMode::LxServer).unwrap();
    (Catalog::connect(store.clone(), http()).unwrap(), store, dir)
}

fn song() -> Song {
    serde_json::from_str(r#"{"source":"kg","songmid":"1","name":"歌 名","hash":"H","interval":"03:45","lrcUrl":""}"#)
        .unwrap()
}

#[tokio::test]
async fn public_requests_carry_no_account() {
    let server = Server::start(&[
        (200, r#"[{"songmid":"1","name":"歌"},null]"#),
        (200, r#"{"list":["a",1,"b"]}"#),
        (200, r#"["1","2","3","4","5","6","7","8","9"]"#),
        (200, r#"{"list":[{"id":5,"name":"榜"}]}"#),
        (200, r#"{"list":[{"songmid":"1"},{"songmid":"2","source":"kw"}]}"#),
        (200, r#"{"list":[{"id":"p","name":"歌单"}],"limit":30,"total":31}"#),
        (200, r#"{"list":[{"songmid":"1"}],"info":{"name":"详情"}}"#),
    ])
    .await;
    let (catalog, _, _dir) = connect(&account(&server, "T"));

    assert_eq!(catalog.search(Netease, "a b&c", 2, 30).await.unwrap().len(), 1);
    assert_eq!(catalog.hot_searches(Netease).await.unwrap(), ["a", "b"]);
    assert_eq!(catalog.suggest(Netease, "a").await.unwrap().len(), 8);
    assert_eq!(catalog.boards(Netease).await.unwrap()[0].id, "5");
    let ranked = catalog.board_songs(Netease, "wy__1").await.unwrap();
    assert_eq!((ranked[0].source().unwrap(), ranked[1].source().unwrap()), ("wy".into(), "kw".into()));
    assert!(catalog.playlists(Netease, 1).await.unwrap().has_more);
    let detail = catalog.playlist_detail(Netease, "p/1", 1).await.unwrap();
    assert_eq!((detail.name().unwrap(), detail.songs.as_ref().unwrap().len()), ("详情".into(), 1));

    let lines: Vec<String> = (0..7).map(|index| server.line(index)).collect();
    assert_eq!(
        lines,
        [
            "GET /base/api/music/search?name=a%20b%26c&source=wy&page=2&limit=30",
            "GET /base/api/music/hotSearch?source=wy",
            "GET /base/api/music/tipSearch?name=a&source=wy",
            "GET /base/api/music/leaderboard/boards?source=wy",
            "GET /base/api/music/leaderboard/list?source=wy&bangid=wy__1&page=1",
            "GET /base/api/music/songList/list?source=wy&tagId=&sortId=hot&page=1",
            "GET /base/api/music/songList/detail?source=wy&id=p%2F1&page=1",
        ]
    );
    assert!(!server.request(0).contains("x-user-") && server.request(0).contains("user-agent: okhttp/4.9.0"));
}

#[tokio::test]
async fn lyric_sends_only_known_fields() {
    let server = Server::start(&[(200, r#"{"lrc":"原","tlyric":"译","lxlyric":"逐"}"#)]).await;
    let (catalog, _, _dir) = connect(&account(&server, "T"));
    let lyric = catalog.lyric(&song()).await.unwrap();
    assert_eq!((&*lyric.original, &*lyric.translation, &*lyric.word_timed), ("原", "译", "逐"));
    assert_eq!(
        server.line(0),
        "GET /base/api/music/lyric?source=kg&songmid=1&name=%E6%AD%8C%20%E5%90%8D&hash=H&interval=03%3A45"
    );
    assert!(server.request(0).contains("x-user-token: T"));
}

#[tokio::test]
async fn an_expired_sign_in_is_renewed_once() {
    let server = Server::start(&[
        (401, ""),
        (200, r#"{"success":true,"token":"NEW"}"#),
        (200, r#"{"url":"http://play.test/a"}"#),
    ])
    .await;
    let (catalog, store, _dir) = connect(&account(&server, "OLD"));

    let url = catalog.server().unwrap().music_url(&song(), Quality::Lossless).await.unwrap();

    assert_eq!(url, "http://play.test/a");
    assert!(server.request(1).ends_with(r#"{"username":"user","password":"pass"}"#));
    assert!(server.request(2).contains("x-user-token: NEW"));
    let body = r#"{"songInfo":{"source":"kg","songmid":"1","name":"歌 名"},"quality":"flac"}"#;
    assert!(server.request(2).ends_with(body));
    assert_eq!(store.credentials().account().unwrap().token, "NEW");
}

#[tokio::test]
async fn user_lists_round_trip_with_unknown_fields() {
    let lists = r#"{"defaultList":[{"songmid":"1","x":1}],"loveList":[],"userList":[],"tempList":[],"extra":{"y":2}}"#;
    let server = Server::start(&[(200, lists), (200, "{}"), (500, "")]).await;
    let (catalog, _, _dir) = connect(&account(&server, "T"));
    let remote = catalog.server().unwrap();

    let read = remote.user_lists().await.unwrap();
    remote.save_user_lists(&read).await.unwrap();

    assert!(server.line(1).starts_with("POST /base/api/user/list"));
    let sent = server.request(1);
    let sent: serde_json::Value = serde_json::from_str(sent.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(sent, serde_json::from_str::<serde_json::Value>(lists).unwrap());
    assert!(remote.save_user_lists(&read).await.is_err());
}

#[tokio::test]
async fn sign_in_checks_the_server_and_returns_what_to_save() {
    let server = Server::start(&[
        (200, "{}"),
        (200, r#"{"success":true,"token":"T"}"#),
        (200, r#"{"success":false,"message":"账号停用"}"#),
        (200, r#"{"success":false,"message":" "}"#),
    ])
    .await;
    let guest = Account { username: String::new(), ..account(&server, "kept") };

    let saved = sign_in(&http(), &guest).await.unwrap();
    assert_eq!((saved.server_url, saved.token), (format!("{}/", server.url), "kept".to_owned()));
    assert_eq!(server.line(0), "GET /base/api/music/songList/tags?source=wy");
    assert_eq!(sign_in(&http(), &account(&server, "")).await.unwrap().token, "T");

    let error = sign_in(&http(), &account(&server, "")).await.unwrap_err();
    assert_eq!(error.kind(), FailureKind::NeedsUser);
    assert!(matches!(error, CatalogError::SignInRejected(Some(message)) if message == "账号停用"));
    assert!(matches!(sign_in(&http(), &account(&server, "")).await, Err(CatalogError::SignInRejected(None))));
    let invalid = Account { server_url: " ".into(), ..Account::default() };
    assert!(matches!(sign_in(&http(), &invalid).await, Err(CatalogError::NotConfigured)));
}

#[tokio::test]
async fn needs_a_saved_mode_and_address() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap().store);
    assert!(matches!(Catalog::connect(store.clone(), http()), Err(CatalogError::NotConfigured)));
    store.credentials().set_backend_mode(BackendMode::LxServer).unwrap();
    assert!(matches!(Catalog::connect(store.clone(), http()), Err(CatalogError::NotConfigured)));

    store.credentials().set_backend_mode(BackendMode::DirectSource).unwrap();
    let direct = Catalog::connect(store, http()).unwrap();
    assert!(direct.server().is_none());
    assert_eq!(direct.boards(Netease).await.unwrap()[0].id, "wy__19723756");
    assert_eq!(direct.hot_searches(Netease).await.unwrap().len(), 8);
}

#[tokio::test]
async fn artwork_is_downloaded_once_and_broken_replies_are_not_kept() {
    let mut png = Cursor::new(Vec::new());
    RgbImage::from_pixel(1, 1, Rgb([1, 2, 3])).write_to(&mut png, ImageFormat::Png).unwrap();
    let server = Server::start(&[(200, &b"<html>"[..]), (200, png.get_ref())]).await;
    let (catalog, _store, _dir) = connect(&account(&server, "t"));
    let url = format!("{}/cover", server.url);
    assert!(catalog.artwork(&url, 500).await.is_err());
    for _ in 0..2 {
        assert_eq!(catalog.artwork(&url, 500).await.unwrap().pixels(), [1, 2, 3, 255]);
    }
    assert!(server.line(1) == "GET /base/cover" && !server.request(1).contains("user"));
}
