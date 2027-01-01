#![allow(clippy::unwrap_used)]

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpListener},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use model::{FailureKind, MusicPlatform, Song};
use net::{Http, NetConfig};
use source::{Launcher, SourceError, SourceHealth, Sources, run_scripts};
use store::Store;
use tempfile::TempDir;

/// 旧版测试使用的标准脚本写法。
fn script(name: &str, handler: &str) -> String {
    format!(
        "/**\n * @name {name}\n * @version 1.0.0\n */\n
        const {{ EVENT_NAMES, on, send, request, utils }} = globalThis.lx
        on(EVENT_NAMES.request, ({{ source, action, info }}) => {handler})
        send(EVENT_NAMES.inited, {{ sources: {{
            wy: {{ name: '网易云', type: 'music', actions: ['musicUrl'], qualitys: ['128k', '320k'] }},
            kw: {{ name: '酷我', type: 'music', actions: ['musicUrl'], qualitys: ['320k'] }},
            other: {{ type: 'music', actions: ['musicUrl'] }},
        }} }})"
    )
}

const BY_ID: &str = "Promise.resolve(`http://play.test/${source}/${info.musicInfo.songmid}/${info.type}`)";

/// 依次返回这些内容的假服务器，并记录请求。
struct Web {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Web {
    fn start(bodies: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/source.js", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        thread::spawn(move || {
            for body in bodies {
                let mut stream = listener.accept().unwrap().0;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                while !head.ends_with("\r\n\r\n") {
                    let start = head.len();
                    reader.read_line(&mut head).unwrap();
                    let line = head[start..].to_ascii_lowercase();
                    length = line.strip_prefix("content-length: ").map_or(length, |text| text.trim().parse().unwrap());
                }
                let mut content = vec![0; length];
                reader.read_exact(&mut content).unwrap();
                log.lock().unwrap().push(head + &String::from_utf8(content).unwrap());
                let length = body.len();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nX-Reply: yes\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        Self { url, requests }
    }
}

fn http() -> Http {
    Http::new(NetConfig { system_root_dirs: Vec::new(), ..NetConfig::default() }).unwrap()
}

struct App {
    sources: Sources,
    launches: Arc<AtomicUsize>,
    /// 当前脚本进程的连接，关闭它相当于进程崩溃。
    process: Arc<Mutex<Option<UnixStream>>>,
    store: Arc<Store>,
    _dir: TempDir,
}

impl App {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap().store);
        let launches = Arc::new(AtomicUsize::new(0));
        let process = Arc::new(Mutex::new(None));
        let launcher: Launcher = Box::new({
            let (launches, process) = (launches.clone(), process.clone());
            move || {
                launches.fetch_add(1, Ordering::Relaxed);
                let (ours, theirs) = UnixStream::pair()?;
                *process.lock().unwrap() = Some(theirs.try_clone()?);
                thread::Builder::new().stack_size(4 << 20).spawn(move || run_scripts(theirs, http(), || {}))?;
                Ok(ours)
            }
        });
        let sources = Sources::open(store.clone(), http(), launcher).unwrap();
        Self { sources, launches, process, store, _dir: dir }
    }

    async fn with_script(handler: &str) -> Self {
        let app = Self::new();
        app.import(script("测试音源", handler)).await.unwrap();
        app
    }

    async fn import(&self, script: String) -> Result<source::SourceInfo, SourceError> {
        self.sources.import(&Web::start(vec![script]).url).await
    }

    async fn resolve(&self) -> Result<String, SourceError> {
        let song: Song = serde_json::from_str(r#"{"songmid":"456","name":"歌"}"#).unwrap();
        self.sources.resolve_url(MusicPlatform::Netease, &song, "320k").await
    }

    fn crash(&self) {
        self.process.lock().unwrap().take().unwrap().shutdown(Shutdown::Both).unwrap();
    }
}

#[tokio::test]
async fn imports_a_script_and_asks_it_for_an_address() {
    let app = App::with_script(BY_ID).await;

    assert_eq!(app.sources.active().unwrap().name, "测试音源");
    assert_eq!(app.sources.platforms(), [MusicPlatform::Kuwo, MusicPlatform::Netease]);
    assert_eq!(app.resolve().await.unwrap(), "http://play.test/wy/456/320k");
    assert_eq!(app.launches.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn accepts_an_object_with_a_url() {
    let app = App::with_script("({ url: ' http://play.test/a ' })").await;
    assert_eq!(app.resolve().await.unwrap(), "http://play.test/a");
}

#[tokio::test]
async fn reports_what_the_script_says_went_wrong() {
    let app = App::with_script("Promise.reject(new Error('额度用完'))").await;
    assert!(matches!(app.resolve().await, Err(SourceError::Script(message)) if message == "额度用完"));
    let app = App::with_script("null").await;
    assert!(matches!(app.resolve().await, Err(SourceError::NoAddress)));
}

#[tokio::test]
async fn timers_and_crypto_work_inside_scripts() {
    let handler = "new Promise(done => {
        const order = []
        setTimeout(() => order.push('b'), 2)
        clearTimeout(setTimeout(() => order.push('x'), 1))
        setTimeout(value => order.push(value), 0, 'a')
        setTimeout(() => done(order.join('') + utils.crypto.md5('hello')
            + utils.buffer.bufToString(utils.crypto.randomBytes(4), 'hex').length), 5)
    })";
    let app = App::with_script(handler).await;
    assert_eq!(app.resolve().await.unwrap(), "ab5d41402abc4b2a76b9719d911017c5928");
}

#[tokio::test]
async fn scripts_can_send_requests() {
    let web = Web::start(vec![r#"{"data":{"url":"http://play.test/x"}}"#.to_owned(), "plain".to_owned()]);
    let handler = "new Promise((done, fail) => {
        request('WEB', { method: 'post', headers: { 'X-Key': 'k' }, form: { id: 1, name: '歌 名' } }, (error, reply, body) => {
            if (error) return fail(error)
            request('WEB', {}, (_, second, text) =>
                done([body.data.url, reply.statusCode, reply.headers['x-reply'], text].join('|')))
        })
    })";
    let app = App::with_script(&handler.replace("WEB", &web.url)).await;

    assert_eq!(app.resolve().await.unwrap(), "http://play.test/x|200|yes|plain");

    let first = web.requests.lock().unwrap()[0].to_ascii_lowercase();
    assert!(first.starts_with("post /source.js"));
    assert!(first.contains("x-key: k") && first.contains("mozilla/5.0 (linux; android tv) mugglesmusic/2"));
    assert!(first.ends_with("id=1&name=%e6%ad%8c+%e5%90%8d"));
}

#[tokio::test]
async fn scripts_see_request_failures_as_errors() {
    let handler = "new Promise(done => request('file:///etc/hosts', {}, error => done('e:' + error.message)))";
    assert_eq!(App::with_script(handler).await.resolve().await.unwrap(), "e:请求地址或请求头无效");
}

#[tokio::test]
async fn a_script_that_cannot_start_leaves_the_current_one_in_use() {
    let app = App::with_script(BY_ID).await;

    let broken = "/** @name 坏的 */ throw new Error('初始化失败')".to_owned();
    assert!(matches!(app.import(broken).await, Err(SourceError::Script(message)) if message == "初始化失败"));
    let unsupported =
        "/** @name 本地 */ lx.send('inited', { sources: { local: { type: 'music', actions: ['pic'] } } })";
    assert!(matches!(app.import(unsupported.to_owned()).await, Err(SourceError::NoSupportedPlatform)));
    assert!(matches!(app.import("<html>".to_owned()).await, Err(SourceError::InvalidScript)));

    assert_eq!(app.sources.active().unwrap().name, "测试音源");
    assert!(!app.sources.has_previous().unwrap());
    assert_eq!(app.resolve().await.unwrap(), "http://play.test/wy/456/320k");
}

#[tokio::test]
async fn rejects_addresses_that_are_not_web_pages() {
    let app = App::new();
    for address in ["ftp://example.test/a.js", "example.test/a.js", ""] {
        assert!(matches!(app.sources.import(address).await, Err(SourceError::InvalidAddress)));
    }
    assert!(matches!(app.resolve().await, Err(SourceError::NotImported)));
}

#[tokio::test]
async fn can_go_back_to_the_previous_source_and_remove_everything() {
    let app = App::with_script("'http://play.test/first'").await;
    app.import(script("第二个", "'http://play.test/second'")).await.unwrap();
    assert_eq!(app.resolve().await.unwrap(), "http://play.test/second");

    assert_eq!(app.sources.rollback().await.unwrap().unwrap().name, "测试音源");
    assert_eq!(app.resolve().await.unwrap(), "http://play.test/first");

    app.sources.remove().await.unwrap();
    assert_eq!((app.sources.active(), app.sources.platforms()), (None, Vec::new()));
    assert!(app.store.credentials().active_source().unwrap().is_none());
    assert_eq!(app.sources.rollback().await.unwrap(), None);
}

#[tokio::test]
async fn restarts_the_process_and_retries_after_a_crash() {
    let app = App::with_script(BY_ID).await;
    app.crash();

    assert_eq!(app.resolve().await.unwrap(), "http://play.test/wy/456/320k");

    assert_eq!(app.launches.load(Ordering::Relaxed), 2);
    assert_eq!(*app.sources.health().borrow(), SourceHealth::Normal);
}

#[tokio::test]
async fn stops_restarting_after_repeated_crashes_until_the_user_acts() {
    let app = App::with_script(BY_ID).await;
    for _ in 0..2 {
        app.crash();
        app.resolve().await.unwrap();
    }
    app.crash();

    let error = app.resolve().await.unwrap_err();

    assert!(matches!(error, SourceError::Stopped));
    assert_eq!(error.kind(), FailureKind::NeedsUser);
    assert_eq!(*app.sources.health().borrow(), SourceHealth::Stopped);
    app.import(script("测试音源", BY_ID)).await.unwrap();
    assert_eq!(*app.sources.health().borrow(), SourceHealth::Normal);
    assert!(app.resolve().await.is_ok());
}

#[tokio::test]
async fn a_cancelled_request_does_not_disturb_the_next_one() {
    let handler =
        "new Promise(done => setTimeout(() => done('http://play.test/' + info.type), info.type === 'slow' ? 30 : 0))";
    let app = App::with_script(handler).await;
    let song = Song::default();
    let slow = app.sources.resolve_url(MusicPlatform::Netease, &song, "slow");
    assert!(tokio::time::timeout(std::time::Duration::from_millis(5), slow).await.is_err());

    assert_eq!(app.resolve().await.unwrap(), "http://play.test/320k");
    assert_eq!(app.launches.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn importing_moves_waiting_requests_to_the_new_source() {
    let app = App::with_script("new Promise(() => {})").await;

    let (address, imported) = tokio::join!(app.resolve(), app.import(script("第二个", BY_ID)));

    imported.unwrap();
    assert_eq!(address.unwrap(), "http://play.test/wy/456/320k");
    assert_eq!(app.launches.load(Ordering::Relaxed), 2);
}

#[test]
fn an_endless_script_ends_when_the_connection_closes() {
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let worker = thread::Builder::new().stack_size(4 << 20).spawn(move || run_scripts(theirs, http(), || {})).unwrap();
    ours.write_all(b"{\"id\":1,\"kind\":\"load\",\"info\":{},\"script\":\"for (;;) {}\",\"future\":1}\n").unwrap();
    drop(ours);
    let _ = worker.join().unwrap();
}
