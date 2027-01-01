//! 播放流程：决定播放哪一首、失败后怎么办，并把结果公布给界面。

use std::{sync::Arc, time::Instant};

use model::{MusicPlatform, Song};
use net::Http;
use store::{Store, StoreError, keys};
use tokio::{
    sync::{broadcast, mpsc, watch},
    time::sleep_until,
};

use crate::{
    PlayMode, PlayStatus, PlayerCommand, PlayerError, PlayerEvent, PlayerState, SleepStatus,
    engine::{Command, Engine, Event, Progress, Track},
    loading::{Loaded, Loading, load},
    queue::Queue,
    resolve::{Lookup, Resolver, duration_seconds},
    saver::{SAVE_EVERY, Snapshot},
    state::Preferences,
    stream::{Interrupter, Stream},
};

/// 剩下这么久且当前歌曲已下载完时，开始准备下一首。
const PREPARE_BEFORE_MS: u64 = 30_000;

/// 界面和系统发来的操作。
pub(crate) enum Input {
    User(PlayerCommand),
    System(platform::MediaEvent),
}

pub(crate) struct Controller<L> {
    pub store: Arc<Store>,
    pub http: Http,
    pub resolver: Arc<Resolver<L>>,
    pub read_ahead: usize,
    pub engine: Engine,
    pub state: watch::Sender<PlayerState>,
    pub events: broadcast::Sender<PlayerEvent>,
    pub snapshot: watch::Sender<Snapshot>,
    pub session: Session,
}

/// 随播放变化的部分。
#[derive(Default)]
pub(crate) struct Session {
    queue: Queue,
    queue_name: String,
    /// 用户希望正在播放。数据没准备好时也可能为真。
    is_playing: bool,
    /// 因其他应用出声而暂停，对方结束后自动继续。
    is_yielding: bool,
    position_ms: u64,
    position_at: Option<Instant>,
    is_waiting: bool,
    current: Current,
    next: Next,
    /// 已取消的下一首。播放线程可能来不及取消而接上它。
    cancelled_next: Option<u64>,
    sleep_timer: Option<SleepStatus>,
    failure: Option<Arc<PlayerError>>,
    last_id: u64,
    saved_at: Option<Instant>,
}

/// 当前歌曲的准备情况。
#[derive(Default)]
enum Current {
    /// 没有载入，播放时从 `position_ms` 开始。
    #[default]
    Unloaded,
    Loading {
        work: Loading,
        is_retry: bool,
    },
    Loaded(Playing),
}

/// 提前准备的下一首。
#[derive(Default)]
enum Next {
    #[default]
    None,
    Loading(usize, Loading),
    /// 已交给播放线程。
    Ready(usize, Playing),
    /// 没能准备好，轮到它时再试。
    Failed,
}

struct Playing {
    id: u64,
    stream: Stream,
    interrupter: Interrupter,
    duration_ms: Option<u64>,
    replaced_by: Option<MusicPlatform>,
    /// 中途失败后已经重新取过一次地址。
    is_retry: bool,
}

enum Wake {
    Input(Option<Input>),
    Engine(Option<Event>),
    Progress,
    Loaded(Result<Loaded, PlayerError>),
    NextLoaded(Result<Loaded, PlayerError>),
    SleepTimer,
}

impl Session {
    /// 恢复上次的队列和进度，处于暂停状态。
    pub fn restore(store: &Store) -> Result<Self, StoreError> {
        let mut session = Self::default();
        if let Some(saved) = store.session().load()? {
            session.queue.set_mode(PlayMode::from_code(&saved.mode));
            session.queue.replace(saved.songs, saved.current);
            session.queue_name = store.settings().get(&keys::LAST_PLAYLIST_NAME)?;
            session.position_ms = saved.position_ms;
        }
        Ok(session)
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            songs: self.queue.songs().clone(),
            queue_name: self.queue_name.clone(),
            current: self.queue.current().unwrap_or(0),
            position_ms: self.position_ms,
            mode: self.queue.mode(),
        }
    }

    pub fn state(&self) -> PlayerState {
        let (duration_ms, replaced_by) = match &self.current {
            Current::Loaded(playing) => (playing.duration_ms, playing.replaced_by),
            _ => (None, None),
        };
        let listed = || self.queue.current_song().and_then(duration_seconds).map(|seconds| u64::from(seconds) * 1000);
        PlayerState {
            queue: self.queue.songs().clone(),
            current: self.queue.current(),
            mode: self.queue.mode(),
            status: self.status(),
            duration_ms: duration_ms.or_else(listed),
            sleep_timer: self.sleep_timer,
            failure: self.failure.clone(),
            replaced_by,
            is_loaded: !matches!(self.current, Current::Unloaded),
            position_ms: self.position_ms,
            position_at: self.position_at.unwrap_or_else(Instant::now),
        }
    }

    fn status(&self) -> PlayStatus {
        match &self.current {
            _ if self.queue.current().is_none() => PlayStatus::Idle,
            _ if !self.is_playing => PlayStatus::Paused,
            Current::Loaded(_) if !self.is_waiting => PlayStatus::Playing,
            _ => PlayStatus::Buffering,
        }
    }
}

impl<L: Lookup> Controller<L> {
    /// 运行到所有 [`crate::PlayerHandle`] 都被丢弃为止。
    pub async fn run(mut self, mut inputs: mpsc::Receiver<Input>) {
        loop {
            self.publish();
            match self.wake(&mut inputs).await {
                Wake::Input(Some(Input::User(command))) => {
                    self.session.is_yielding = false;
                    self.obey(command);
                }
                Wake::Input(Some(Input::System(event))) => self.follow_system(event),
                Wake::Input(None) | Wake::Engine(None) => break,
                Wake::Engine(Some(event)) => self.on_event(event),
                Wake::Progress => self.on_progress(),
                Wake::Loaded(result) => self.on_loaded(result),
                Wake::NextLoaded(result) => self.on_next_loaded(result),
                Wake::SleepTimer => {
                    self.session.sleep_timer = None;
                    self.pause();
                }
            }
        }
        self.save();
    }

    async fn wake(&mut self, inputs: &mut mpsc::Receiver<Input>) -> Wake {
        let Session { current, next, sleep_timer, .. } = &mut self.session;
        let deadline = sleep_timer.as_ref().and_then(SleepStatus::deadline);
        tokio::select! {
            input = inputs.recv() => Wake::Input(input),
            event = self.engine.events.recv() => Wake::Engine(event),
            Ok(()) = self.engine.progress.changed() => Wake::Progress,
            result = current_loading(current) => Wake::Loaded(result),
            result = next_loading(next) => Wake::NextLoaded(result),
            () = async { match deadline {
                Some(deadline) => sleep_until(deadline).await,
                None => std::future::pending().await,
            } } => Wake::SleepTimer,
        }
    }

    fn obey(&mut self, command: PlayerCommand) {
        match command {
            PlayerCommand::PlayQueue { songs, start, name } => {
                self.session.queue.replace(songs, start);
                self.session.queue_name = name;
                match self.session.queue.current() {
                    Some(index) => self.start(index, true),
                    None => self.stop(),
                }
            }
            PlayerCommand::PlayAt(index) => {
                self.session.queue.clear_failures();
                self.start(index, true);
            }
            PlayerCommand::Play => self.play(),
            PlayerCommand::Pause => self.pause(),
            PlayerCommand::Toggle if self.session.is_playing => self.pause(),
            PlayerCommand::Toggle => self.play(),
            PlayerCommand::Seek(position_ms) => self.seek(position_ms),
            PlayerCommand::Next => self.skip_to(self.session.queue.next()),
            PlayerCommand::Previous => self.skip_to(self.session.queue.previous()),
            PlayerCommand::SetMode(mode) => {
                self.session.queue.set_mode(mode);
                self.forget_next();
                self.save();
            }
            PlayerCommand::SetSleepTimer(timer) => {
                self.session.sleep_timer = timer.and_then(SleepStatus::start);
                self.forget_next();
            }
            PlayerCommand::Stop => self.stop(),
        }
    }

    fn follow_system(&mut self, event: platform::MediaEvent) {
        use platform::MediaEvent;
        let was_yielding = std::mem::take(&mut self.session.is_yielding);
        match event {
            MediaEvent::Play => self.play(),
            MediaEvent::Pause | MediaEvent::FocusLost | MediaEvent::OutputRemoved => self.pause(),
            MediaEvent::Next => self.obey(PlayerCommand::Next),
            MediaEvent::Previous => self.obey(PlayerCommand::Previous),
            MediaEvent::Seek(position_ms) => self.seek(position_ms),
            MediaEvent::Stop => self.stop(),
            MediaEvent::FocusPaused => {
                let was_playing = self.session.is_playing;
                self.pause();
                self.session.is_yielding = was_playing || was_yielding;
            }
            MediaEvent::FocusReturned if was_yielding => self.play(),
            MediaEvent::FocusReturned => {}
            MediaEvent::TaskRemoved => {
                self.session.is_yielding = was_yielding;
                let stays = self.store.settings().get(&keys::BACKGROUND_PLAYBACK).unwrap_or(true);
                if !stays || !self.session.is_playing {
                    self.stop();
                }
            }
            _ => {}
        }
    }

    fn play(&mut self) {
        let Some(index) = self.session.queue.current() else { return };
        match &self.session.current {
            Current::Unloaded => {
                let position_ms = self.session.position_ms;
                self.session.queue.clear_failures();
                self.start_at(index, position_ms, true, false);
            }
            Current::Loading { .. } => self.session.is_playing = true,
            Current::Loaded(_) => {
                self.session.is_playing = true;
                self.session.position_at = Some(Instant::now());
                self.engine.send(Command::Play);
            }
        }
    }

    fn pause(&mut self) {
        if let Current::Loaded(_) = &self.session.current {
            self.engine.send(Command::Pause);
        }
        if self.session.is_playing {
            self.session.position_ms = self.session.state().position_ms();
            self.session.position_at = Some(Instant::now());
            self.session.is_playing = false;
        }
        self.save();
    }

    fn stop(&mut self) {
        self.pause();
        self.unload();
        self.session.failure = None;
        self.save();
    }

    fn unload(&mut self) {
        self.forget_next();
        self.session.cancelled_next = None;
        self.engine.send(Command::Unload);
        // 丢弃下载会中断播放线程正在进行的读取
        self.session.current = Current::Unloaded;
        self.session.is_waiting = false;
    }

    fn skip_to(&mut self, index: Option<usize>) {
        if let Some(index) = index {
            self.session.queue.clear_failures();
            self.start(index, self.session.is_playing);
        }
    }

    fn start(&mut self, index: usize, is_playing: bool) {
        self.start_at(index, 0, is_playing, false);
    }

    fn start_at(&mut self, index: usize, position_ms: u64, is_playing: bool, is_retry: bool) {
        if !self.session.queue.select(index) {
            return;
        }
        let prepared = match std::mem::take(&mut self.session.next) {
            Next::Loading(prepared, work) if prepared == index && position_ms == 0 => Some(work),
            _ => None,
        };
        self.unload();
        let Some(song) = self.session.queue.current_song().cloned() else { return };
        let work = prepared.unwrap_or_else(|| self.load(song, position_ms));
        self.session.current = Current::Loading { work, is_retry };
        self.session.is_playing = is_playing;
        self.session.position_ms = position_ms;
        self.session.position_at = Some(Instant::now());
        self.session.failure = None;
        self.save();
    }

    fn load(&self, song: Song, position_ms: u64) -> Loading {
        let quality = self.preferences().quality;
        load(self.resolver.clone(), self.http.clone(), song, quality, position_ms, self.read_ahead)
    }

    fn preferences(&self) -> Preferences {
        let settings = self.store.settings();
        // 读不出设置时按默认值播放
        Preferences {
            quality: settings.get(&keys::PREFERRED_QUALITY).unwrap_or_default(),
            skips_failures: settings.get(&keys::SKIP_FAILED_TRACKS).unwrap_or(true),
        }
    }

    fn seek(&mut self, position_ms: u64) {
        let duration_ms = self.session.state().duration_ms;
        let position_ms = duration_ms.map_or(position_ms, |duration| position_ms.min(duration));
        self.session.position_ms = position_ms;
        self.session.position_at = Some(Instant::now());
        // 还没载入时，载入后会跳到这个位置
        if let Current::Loaded(playing) = &self.session.current {
            playing.interrupter.interrupt();
            self.engine.send(Command::Seek { id: playing.id, position_ms });
        }
        self.save();
    }

    fn on_loaded(&mut self, result: Result<Loaded, PlayerError>) {
        let Current::Loading { is_retry, .. } = std::mem::take(&mut self.session.current) else { return };
        match result {
            Ok(loaded) => {
                let reached = loaded.position_ms;
                let replacement = loaded.replacement.as_ref().and_then(Song::platform);
                let (playing, track) = self.accept(loaded, is_retry);
                self.engine.send(Command::Load { track, is_playing: self.session.is_playing });
                self.session.current = Current::Loaded(playing);
                self.session.is_waiting = true;
                if reached.abs_diff(self.session.position_ms) > 1000 {
                    self.seek(self.session.position_ms);
                }
                self.announce_replacement(replacement);
            }
            Err(error) => self.fail(error),
        }
    }

    fn accept(&mut self, loaded: Loaded, is_retry: bool) -> (Playing, Box<Track>) {
        self.session.last_id += 1;
        let id = self.session.last_id;
        let interrupter = loaded.stream.interrupter();
        let playing = Playing {
            id,
            duration_ms: loaded.decoder.duration_ms(),
            stream: loaded.stream,
            interrupter: interrupter.clone(),
            replaced_by: loaded.replacement.as_ref().and_then(Song::platform),
            is_retry,
        };
        let track = Track { id, decoder: loaded.decoder, interrupter, position_ms: loaded.position_ms };
        (playing, Box::new(track))
    }

    fn announce_replacement(&self, platform: Option<MusicPlatform>) {
        if let (Some(platform), Some(song)) = (platform, self.session.queue.current_song()) {
            let _ = self.events.send(PlayerEvent::SourceSwitched { song: song.clone(), platform });
        }
    }

    /// 当前歌曲无法播放。
    fn fail(&mut self, error: PlayerError) {
        log::warn!("歌曲无法播放: {error}");
        let error = Arc::new(error);
        if let Some(song) = self.session.queue.current_song() {
            let _ = self.events.send(PlayerEvent::TrackFailed { song: song.clone(), error: error.clone() });
        }
        let is_playing = self.session.is_playing;
        let next = self.session.queue.after_failure().filter(|_| is_playing && self.preferences().skips_failures);
        self.unload();
        match next {
            Some(index) => self.start(index, is_playing),
            None => {
                self.session.is_playing = false;
                self.session.failure = Some(error);
            }
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Started(id) => self.on_started(id),
            Event::Finished(id) if self.is_current(id) => self.on_finished(),
            Event::Failed { id, position_ms, error } if self.is_current(id) => {
                let is_retry = matches!(&self.session.current, Current::Loaded(playing) if playing.is_retry);
                match self.session.queue.current() {
                    Some(index) if !is_retry => {
                        log::info!("播放中断，重新获取地址: {error}");
                        self.start_at(index, position_ms, self.session.is_playing, true);
                    }
                    _ => self.fail(error),
                }
            }
            Event::OutputFailed => {
                self.pause();
                self.session.failure = Some(Arc::new(PlayerError::Output));
            }
            // 已经换歌，旧歌曲的消息不再有意义
            Event::Finished(_) | Event::Failed { .. } => {}
        }
    }

    fn is_current(&self, id: u64) -> bool {
        matches!(&self.session.current, Current::Loaded(playing) if playing.id == id)
    }

    fn on_started(&mut self, id: u64) {
        if !self.is_current(id) {
            match std::mem::take(&mut self.session.next) {
                Next::Ready(index, playing) if playing.id == id => {
                    let replacement = playing.replaced_by;
                    self.session.queue.select(index);
                    self.session.current = Current::Loaded(playing);
                    self.session.position_ms = 0;
                    self.session.position_at = Some(Instant::now());
                    self.announce_replacement(replacement);
                    self.count_finished_song();
                }
                _ if self.session.cancelled_next == Some(id) => {
                    return self.skip_to(self.session.queue.after_finish());
                }
                // 换歌之前发出的通知
                next => {
                    self.session.next = next;
                    return;
                }
            }
        }
        self.session.queue.clear_failures();
        self.session.failure = None;
        self.save();
    }

    fn on_finished(&mut self) {
        let Some(next) = self.session.queue.after_finish() else { return };
        self.count_finished_song();
        if self.session.queue.current() == Some(next) && self.session.is_playing {
            self.seek(0);
            self.engine.send(Command::Play);
        } else {
            self.start(next, self.session.is_playing);
        }
    }

    /// 更新按歌曲计数的睡眠定时，到时暂停。
    fn count_finished_song(&mut self) {
        let Some(status) = self.session.sleep_timer else { return };
        self.session.sleep_timer = status.song_finished();
        if self.session.sleep_timer.is_none() {
            self.pause();
        }
    }

    fn on_progress(&mut self) {
        let progress = *self.engine.progress.borrow_and_update();
        let Some(Progress { id, position_ms, at, is_waiting }) = progress else { return };
        if !self.is_current(id) || !self.session.is_playing {
            return;
        }
        self.session.position_ms = position_ms;
        self.session.position_at = Some(at);
        self.session.is_waiting = is_waiting;
        if self.session.saved_at.is_none_or(|at| at.elapsed() >= SAVE_EVERY) {
            self.save();
        }
        self.prepare_next();
    }

    /// 快播完时准备下一首，做到无间隙衔接。
    fn prepare_next(&mut self) {
        let Session { queue, current: Current::Loaded(playing), next: Next::None, sleep_timer, position_ms, .. } =
            &self.session
        else {
            return;
        };
        let ends_soon = playing.duration_ms.is_some_and(|duration| position_ms + PREPARE_BEFORE_MS >= duration);
        let next = queue.after_finish().filter(|next| Some(*next) != queue.current());
        if !ends_soon || !playing.stream.is_complete() || sleep_timer.is_some_and(|timer| timer.ends_with_this_song()) {
            return;
        }
        if let Some((index, song)) = next.and_then(|index| Some((index, queue.songs().get(index)?.clone()))) {
            self.session.next = Next::Loading(index, self.load(song, 0));
        }
    }

    fn on_next_loaded(&mut self, result: Result<Loaded, PlayerError>) {
        let Next::Loading(index, _) = std::mem::replace(&mut self.session.next, Next::Failed) else { return };
        if let Ok(loaded) = result {
            let (playing, track) = self.accept(loaded, false);
            self.engine.send(Command::Follow(track));
            self.session.next = Next::Ready(index, playing);
        }
    }

    fn forget_next(&mut self) {
        if let Next::Ready(_, playing) = std::mem::take(&mut self.session.next) {
            self.session.cancelled_next = Some(playing.id);
            self.engine.send(Command::Unfollow);
        }
    }

    fn save(&mut self) {
        self.session.saved_at = Some(Instant::now());
        self.snapshot.send_replace(self.session.snapshot());
    }

    fn publish(&self) {
        self.state.send_replace(self.session.state());
    }
}

async fn current_loading(current: &mut Current) -> Result<Loaded, PlayerError> {
    match current {
        Current::Loading { work, .. } => work.await,
        _ => std::future::pending().await,
    }
}

async fn next_loading(next: &mut Next) -> Result<Loaded, PlayerError> {
    match next {
        Next::Loading(_, work) => work.await,
        _ => std::future::pending().await,
    }
}
