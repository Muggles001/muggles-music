//! 播放：队列、换源、解码、输出、当前歌词和系统媒体控制。
//!
//! 唯一入口是 [`Player::start`]。用 [`PlayerHandle`] 发命令并订阅状态，
//! 全部丢弃后停止播放并退出。
#![deny(unsafe_code)]
// 播放设备和系统媒体控制只有安卓版
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

#[cfg(test)]
mod allocations;
mod controller;
mod decode;
mod engine;
mod error;
mod loading;
mod lyrics;
#[allow(unsafe_code)]
mod output;
mod queue;
mod resolve;
mod saver;
mod sleep_timer;
mod spectrum;
mod state;
mod stream;
#[cfg(target_os = "android")]
mod system;
#[cfg(test)]
mod test_audio;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use catalog::Catalog;
use net::Http;
use source::Sources;
use store::Store;
use tokio::sync::{broadcast, mpsc, watch};

pub use error::PlayerError;
pub use lyrics::{LyricsCommand, LyricsState, LyricsStatus};
pub use queue::PlayMode;
pub use sleep_timer::{SleepStatus, SleepTimer};
pub use spectrum::{SPECTRUM_BANDS, Spectrum};
pub use state::{PlayStatus, PlayerCommand, PlayerEvent, PlayerState};

use crate::{
    controller::{Controller, Input, Session},
    engine::Engine,
    lyrics::{Follower, LyricSource, Request},
    output::OpenOutput,
    resolve::{Lookup, Resolver, Services},
    spectrum::Analyzer,
};

const COMMAND_QUEUE: usize = 32;
const LYRICS_QUEUE: usize = 8;
const EVENT_QUEUE: usize = 16;

pub struct PlayerDeps {
    pub store: Arc<Store>,
    pub http: Http,
    pub catalog: Arc<Catalog>,
    pub sources: Arc<Sources>,
    /// 提前下载的最大字节数，低内存设备应减小。
    pub read_ahead: usize,
}

pub struct Player;

impl Player {
    /// 恢复上次的队列，处于暂停状态。需要在 Tokio 运行环境中调用。
    pub fn start(deps: PlayerDeps) -> Result<PlayerHandle, PlayerError> {
        let services = Services { catalog: deps.catalog.clone(), sources: deps.sources };
        let handle = start(deps.store, deps.http, services, deps.catalog, deps.read_ahead, Box::new(output::open))?;
        #[cfg(target_os = "android")]
        system::connect(&handle);
        Ok(handle)
    }
}

fn start(
    store: Arc<Store>,
    http: Http,
    lookup: impl Lookup,
    lyric_source: Arc<impl LyricSource>,
    read_ahead: usize,
    open_output: OpenOutput,
) -> Result<PlayerHandle, PlayerError> {
    let (commands, inputs) = mpsc::channel(COMMAND_QUEUE);
    let (events, _) = broadcast::channel(EVENT_QUEUE);
    let (spectrum, _) = watch::channel(Spectrum::default());
    let session = Session::restore(&store)?;
    let (state, latest_state) = watch::channel(session.state());
    let (snapshot, latest_snapshot) = watch::channel(session.snapshot());
    let engine = Engine::start(open_output, Analyzer::new(spectrum.clone()))?;
    tokio::spawn(saver::run(store.clone(), latest_snapshot));
    let (lyrics, _) = watch::channel(LyricsState::default());
    let (lyrics_requests, requests) = mpsc::channel(LYRICS_QUEUE);
    let follower = Follower::new(lyric_source, store.clone(), latest_state.clone(), lyrics.clone());
    tokio::spawn(follower.run(requests));
    let controller = Controller {
        store,
        http,
        resolver: Arc::new(Resolver::new(lookup)),
        read_ahead,
        engine,
        state,
        events: events.clone(),
        snapshot,
        session,
    };
    tokio::spawn(controller.run(inputs));
    Ok(PlayerHandle { commands, state: latest_state, events, spectrum, lyrics, lyrics_requests })
}

/// 可廉价复制，副本控制同一个播放器。
#[derive(Clone)]
pub struct PlayerHandle {
    commands: mpsc::Sender<Input>,
    state: watch::Receiver<PlayerState>,
    events: broadcast::Sender<PlayerEvent>,
    spectrum: watch::Sender<Spectrum>,
    lyrics: watch::Sender<LyricsState>,
    lyrics_requests: mpsc::Sender<Request>,
}

impl PlayerHandle {
    /// 不会等待。播放器忙不过来时丢弃命令并记录日志。
    pub fn send(&self, command: PlayerCommand) {
        self.forward(Input::User(command));
    }

    pub fn state(&self) -> watch::Receiver<PlayerState> {
        self.state.clone()
    }

    pub fn events(&self) -> broadcast::Receiver<PlayerEvent> {
        self.events.subscribe()
    }

    /// 有人订阅时才计算频谱，不用时应及时丢弃。
    pub fn spectrum(&self) -> watch::Receiver<Spectrum> {
        self.spectrum.subscribe()
    }

    /// 有人订阅时才下载歌词，不用时应及时丢弃。
    pub fn lyrics(&self) -> watch::Receiver<LyricsState> {
        let latest = self.lyrics.subscribe();
        self.request_lyrics(Request::Watch);
        latest
    }

    /// 不会等待，与 [`Self::send`] 相同。
    pub fn send_lyrics(&self, command: LyricsCommand) {
        self.request_lyrics(Request::User(command));
    }

    fn request_lyrics(&self, request: Request) {
        if self.lyrics_requests.try_send(request).is_err() {
            log::warn!("没有及时处理歌词操作");
        }
    }

    fn forward(&self, input: Input) {
        if self.commands.try_send(input).is_err() {
            log::warn!("播放器没有及时处理命令");
        }
    }
}
