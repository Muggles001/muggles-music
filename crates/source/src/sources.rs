use std::{
    io,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use model::{MusicPlatform, Song};
use net::{Http, Request};
use serde_json::{Map, Value, json};
use store::{SourceScript, Store};
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::{
    SourceError, metadata,
    process::{CallError, Process},
    protocol::Call,
};

const MAX_SCRIPT_BYTES: usize = 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(35);
/// 含脚本进程的启动时间。
const LOAD_TIMEOUT: Duration = Duration::from_secs(10);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(22);
const CRASH_LIMIT: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(5 * 60);

/// 平台的显示顺序，也是换源时的搜索顺序。
const PLATFORM_ORDER: [MusicPlatform; 5] =
    [MusicPlatform::Migu, MusicPlatform::Kuwo, MusicPlatform::Kugou, MusicPlatform::Qq, MusicPlatform::Netease];

/// 启动一个新的脚本进程，返回与它相连的套接字。同一时间最多只有一个脚本进程：
/// 再次调用时，上一个进程的连接一定已经关闭。
pub type Launcher = Box<dyn Fn() -> io::Result<UnixStream> + Send + Sync>;

/// 可以显示给用户的音源信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceInfo {
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceHealth {
    Normal,
    /// 反复崩溃后已停止自动重启，等用户恢复上一个音源或重新导入。
    Stopped,
}

pub struct Sources {
    store: Arc<Store>,
    http: Http,
    launcher: Launcher,
    active: Mutex<Option<Arc<SourceScript>>>,
    running: AsyncMutex<Running>,
    health: watch::Sender<SourceHealth>,
}

#[derive(Default)]
struct Running {
    process: Option<Arc<Process>>,
    crashes: Vec<Instant>,
}

impl Running {
    /// 请求可能还持有进程，只丢弃不足以让它退出。
    fn stop(&mut self) {
        if let Some(process) = self.process.take() {
            process.close();
        }
    }
}

impl Sources {
    /// 读取当前音源。脚本进程在第一次使用时才启动。
    pub fn open(store: Arc<Store>, http: Http, launcher: Launcher) -> Result<Self, SourceError> {
        let active = store.credentials().active_source()?.map(Arc::new);
        Ok(Self {
            store,
            http,
            launcher,
            active: Mutex::new(active),
            running: AsyncMutex::default(),
            health: watch::Sender::new(SourceHealth::Normal),
        })
    }

    pub fn active(&self) -> Option<SourceInfo> {
        self.active_script().map(|source| info(&source))
    }

    pub fn has_previous(&self) -> Result<bool, SourceError> {
        Ok(self.store.credentials().previous_source()?.is_some())
    }

    pub fn health(&self) -> watch::Receiver<SourceHealth> {
        self.health.subscribe()
    }

    /// 当前音源支持的平台。
    pub fn platforms(&self) -> Vec<MusicPlatform> {
        let declared: Map<String, Value> = self
            .active_script()
            .and_then(|source| serde_json::from_str(&source.capabilities_json).ok())
            .unwrap_or_default();
        PLATFORM_ORDER.into_iter().filter(|platform| declared.contains_key(platform.code())).collect()
    }

    /// 下载并试运行，成功后才替换当前音源。
    pub async fn import(&self, address: &str) -> Result<SourceInfo, SourceError> {
        let mut source = self.download(address).await?;
        let mut running = self.running.lock().await;
        running.stop();
        let (process, capabilities) = self.launch(&source).await.map_err(load_error)?;
        if !PLATFORM_ORDER.iter().any(|platform| capabilities.get(platform.code()).is_some()) {
            return Err(SourceError::NoSupportedPlatform);
        }
        source.capabilities_json = capabilities.to_string();
        self.store.credentials().activate_source(&source)?;
        let imported = info(&source);
        self.replace_active(Some(source));
        *running = Running { process: Some(Arc::new(process)), crashes: Vec::new() };
        self.health.send_replace(SourceHealth::Normal);
        Ok(imported)
    }

    /// 换回上一个音源，没有可用的时返回 `None`。
    pub async fn rollback(&self) -> Result<Option<SourceInfo>, SourceError> {
        let mut running = self.running.lock().await;
        let Some(source) = self.store.credentials().restore_previous_source()? else { return Ok(None) };
        let restored = info(&source);
        self.replace_active(Some(source));
        running.stop();
        running.crashes.clear();
        self.health.send_replace(SourceHealth::Normal);
        Ok(Some(restored))
    }

    /// 删除当前和上一个音源。
    pub async fn remove(&self) -> Result<(), SourceError> {
        let mut running = self.running.lock().await;
        self.store.credentials().remove_sources()?;
        self.replace_active(None);
        running.stop();
        running.crashes.clear();
        self.health.send_replace(SourceHealth::Normal);
        Ok(())
    }

    /// 向音源请求播放地址。`quality` 是歌曲声明的音质代号，由 [`model::Quality::choose`] 得到。
    pub async fn resolve_url(
        &self,
        platform: MusicPlatform,
        song: &Song,
        quality: &str,
    ) -> Result<String, SourceError> {
        match self.try_resolve(platform, song, quality).await {
            // 进程崩溃或卡死后已被清理，换新进程再试一次
            Err(SourceError::Unresponsive) => self.try_resolve(platform, song, quality).await,
            result => result,
        }
    }

    async fn try_resolve(&self, platform: MusicPlatform, song: &Song, quality: &str) -> Result<String, SourceError> {
        let process = self.ready().await?;
        let call = Call::Resolve {
            source: platform.code().to_owned(),
            action: "musicUrl".to_owned(),
            info: json!({ "type": quality, "musicInfo": song }),
        };
        match process.call(call, RESOLVE_TIMEOUT).await {
            Ok(result) => address(&result).ok_or(SourceError::NoAddress),
            Err(CallError::Script(message)) => Err(SourceError::Script(message)),
            Err(error) => {
                let mut running = self.running.lock().await;
                // 进程可能已被其他请求或导入操作换掉，那时不能算作崩溃
                if running.process.as_ref().is_some_and(|current| Arc::ptr_eq(current, &process)) {
                    self.discard(&mut running, &error);
                }
                Err(SourceError::Unresponsive)
            }
        }
    }

    /// 返回已载入当前音源的进程，没有就启动一个。
    async fn ready(&self) -> Result<Arc<Process>, SourceError> {
        let mut running = self.running.lock().await;
        if let Some(process) = &running.process {
            return Ok(process.clone());
        }
        let source = self.active_script().ok_or(SourceError::NotImported)?;
        if *self.health.borrow() == SourceHealth::Stopped {
            return Err(SourceError::Stopped);
        }
        match self.launch(&source).await {
            Ok((process, _)) => Ok(running.process.insert(Arc::new(process)).clone()),
            Err(error) => {
                self.discard(&mut running, &error);
                Err(load_error(error))
            }
        }
    }

    async fn launch(&self, source: &SourceScript) -> Result<(Process, Value), CallError> {
        let process = (self.launcher)().and_then(Process::attach).map_err(|error| {
            log::error!("脚本进程无法启动: {error}");
            CallError::Lost
        })?;
        let info = [
            ("id", &source.id),
            ("name", &source.name),
            ("description", &source.description),
            ("version", &source.version),
            ("author", &source.author),
            ("homepage", &source.homepage),
        ];
        let info = info.into_iter().map(|(key, value)| (key.to_owned(), Value::from(value.as_str()))).collect();
        let call = Call::Load { info, script: source.script.clone() };
        let capabilities = process.call(call, LOAD_TIMEOUT).await?;
        Ok((process, capabilities))
    }

    /// 断开当前进程；崩溃过于频繁时停止自动重启。
    fn discard(&self, running: &mut Running, error: &CallError) {
        running.stop();
        if !matches!(error, CallError::Lost) {
            return;
        }
        running.crashes.retain(|time| time.elapsed() < CRASH_WINDOW);
        running.crashes.push(Instant::now());
        log::warn!("脚本进程崩溃，5 分钟内第 {} 次", running.crashes.len());
        if running.crashes.len() >= CRASH_LIMIT {
            self.health.send_replace(SourceHealth::Stopped);
        }
    }

    async fn download(&self, address: &str) -> Result<SourceScript, SourceError> {
        let address = url::Url::parse(address.trim()).map_err(|_| SourceError::InvalidAddress)?;
        if !matches!(address.scheme(), "http" | "https") {
            return Err(SourceError::InvalidAddress);
        }
        let request = Request::new(address)
            .header("User-Agent", "MugglesMusic/2")
            .timeout(DOWNLOAD_TIMEOUT)
            .max_bytes(MAX_SCRIPT_BYTES);
        let response = self.http.get(&request).await.and_then(net::Response::into_success);
        let response = response.map_err(SourceError::Download)?;
        metadata::parse(String::from_utf8_lossy(&response.body).into_owned(), Some(response.url))
    }

    fn active_script(&self) -> Option<Arc<SourceScript>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn replace_active(&self, source: Option<SourceScript>) {
        *self.active.lock().unwrap_or_else(PoisonError::into_inner) = source.map(Arc::new);
    }
}

fn info(source: &SourceScript) -> SourceInfo {
    SourceInfo {
        name: source.name.clone(),
        description: source.description.clone(),
        version: source.version.clone(),
        author: source.author.clone(),
    }
}

fn load_error(error: CallError) -> SourceError {
    match error {
        CallError::Script(message) => SourceError::Script(message),
        CallError::TimedOut | CallError::Lost => SourceError::Unresponsive,
    }
}

/// 脚本可以直接返回地址，也可以返回带 `url` 的对象。
fn address(result: &Value) -> Option<String> {
    let text = result.as_str().or_else(|| result.get("url")?.as_str())?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
