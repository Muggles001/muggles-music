//! 播放线程：解码、写入环形缓冲、管理输出设备。
//!
//! 命令进、事件出。控制器保证先中断再发命令，因此读取网络数据时也能及时响应。

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use net::NetError;
use tokio::sync::{mpsc, watch};

use crate::{
    PlayerError,
    decode::Decoder,
    output::{OpenOutput, Output, Ring},
    spectrum::Analyzer,
    stream::Interrupter,
};

const QUEUE: usize = 32;
/// 缓冲时长与最高采样率下的帧数。
const RING_MILLIS: u64 = 500;
/// 攒够这么多才开始出声，避免刚开始就断断续续。
const START_MILLIS: u64 = 250;
const TICK: Duration = Duration::from_millis(20);
const REPORT_EVERY: Duration = Duration::from_millis(250);
/// 设备断开后等一会儿再重新打开，让“耳机已拔出”之类的通知先到达并暂停播放。
const REOPEN_DELAY: Duration = Duration::from_millis(300);

pub(crate) struct Track {
    pub id: u64,
    pub decoder: Decoder,
    pub interrupter: Interrupter,
    /// 解码器当前的位置。
    pub position_ms: u64,
}

pub(crate) enum Command {
    /// 立即改放这一首，是否出声由 `is_playing` 决定。
    Load {
        track: Box<Track>,
        is_playing: bool,
    },
    /// 当前歌曲结束后无间隙接上这一首。
    Follow(Box<Track>),
    /// 取消 [`Self::Follow`]。已经开始解码时无效。
    Unfollow,
    Play,
    Pause,
    /// 发送前必须中断该歌曲的读取。
    Seek {
        id: u64,
        position_ms: u64,
    },
    Unload,
}

#[derive(Debug)]
pub(crate) enum Event {
    /// 这首歌开始出声。
    Started(u64),
    Finished(u64),
    /// 已缓冲的内容播完后才发出。`position_ms` 是可以继续的位置。
    Failed {
        id: u64,
        position_ms: u64,
        error: PlayerError,
    },
    OutputFailed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Progress {
    pub id: u64,
    pub position_ms: u64,
    pub at: Instant,
    /// 应该在播放，但数据不够。
    pub is_waiting: bool,
}

/// 播放线程的入口。丢弃后线程退出。
pub(crate) struct Engine {
    commands: SyncSender<Command>,
    pub events: mpsc::Receiver<Event>,
    pub progress: watch::Receiver<Option<Progress>>,
}

struct Worker {
    open_output: OpenOutput,
    events: mpsc::Sender<Event>,
    progress: watch::Sender<Option<Progress>>,
    analyzer: Analyzer,
    ring: Arc<Ring>,
    output: Option<OpenedOutput>,
    /// 正在解码的歌曲。
    track: Option<Box<Track>>,
    following: Option<Box<Track>>,
    /// 当前歌曲不再有新内容的原因。
    ending: Option<Ending>,
    /// 缓冲中各首歌的起点，第一项是正在播放的。
    segments: VecDeque<Segment>,
    pending: Vec<f32>,
    written: usize,
    is_playing: bool,
    reopen_at: Option<Instant>,
}

struct OpenedOutput {
    device: Box<dyn Output>,
    rate: u32,
    is_running: bool,
}

struct Segment {
    id: u64,
    start: u64,
    start_ms: u64,
    rate: u32,
    is_heard: bool,
}

struct Ending {
    error: Option<PlayerError>,
    /// 最后的内容离开缓冲后，还要等设备播完。
    drained_at: Option<Instant>,
    is_reported: bool,
}

impl Engine {
    pub fn start(open_output: OpenOutput, analyzer: Analyzer) -> Result<Self, PlayerError> {
        let (commands, inbox) = sync_channel(QUEUE);
        let (events, outbox) = mpsc::channel(QUEUE);
        let (progress, latest) = watch::channel(None);
        let run = move || {
            #[cfg(target_os = "android")]
            platform::raise_audio_priority();
            Worker::new(open_output, events, progress, analyzer).run(&inbox);
        };
        thread::Builder::new().name("player".to_owned()).spawn(run).map_err(|_| PlayerError::Thread)?;
        Ok(Self { commands, events: outbox, progress: latest })
    }

    pub fn send(&self, command: Command) {
        // 播放线程在中断后很快处理命令，队列占满只可能是它已经退出或卡死
        if self.commands.try_send(command).is_err() {
            log::error!("播放线程没有响应");
        }
    }
}

impl Worker {
    fn new(
        open_output: OpenOutput,
        events: mpsc::Sender<Event>,
        progress: watch::Sender<Option<Progress>>,
        analyzer: Analyzer,
    ) -> Self {
        Self {
            open_output,
            events,
            progress,
            analyzer,
            ring: Arc::new(Ring::new(1)),
            output: None,
            track: None,
            following: None,
            ending: None,
            segments: VecDeque::new(),
            pending: Vec::new(),
            written: 0,
            is_playing: false,
            reopen_at: None,
        }
    }

    fn run(mut self, inbox: &Receiver<Command>) {
        loop {
            let command = match self.next_wait() {
                Some(wait) if wait.is_zero() => match inbox.try_recv() {
                    Ok(command) => Some(command),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => return,
                },
                Some(wait) => match inbox.recv_timeout(wait) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match inbox.recv() {
                    Ok(command) => Some(command),
                    Err(_) => return,
                },
            };
            if let Some(command) = command {
                self.handle(command);
                continue;
            }
            self.decode();
            self.keep_output_running();
            self.report();
        }
    }

    /// 距离下一次工作的时间；没有事可做时返回 `None`，一直等到有命令。
    fn next_wait(&self) -> Option<Duration> {
        let can_decode = self.track.is_some() && self.ending.is_none() && !self.is_interrupted();
        if can_decode && (self.pending.is_empty() || self.ring.buffered() < self.ring.capacity() / 2) {
            return Some(if self.pending.is_empty() && !self.has_input() { TICK } else { Duration::ZERO });
        }
        (self.is_playing && self.track.is_some()).then_some(TICK)
    }

    fn is_interrupted(&self) -> bool {
        self.track.as_ref().is_some_and(|track| track.interrupter.is_interrupted())
    }

    /// 解码不会停下来等待网络，否则无法及时更新状态。
    fn has_input(&self) -> bool {
        self.track.as_ref().is_some_and(|track| track.interrupter.is_ready())
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Load { track, is_playing } => {
                self.silence();
                self.following = None;
                self.is_playing = is_playing;
                self.begin(track);
            }
            Command::Follow(track) => self.following = Some(track),
            Command::Unfollow => self.following = None,
            Command::Play => self.is_playing = true,
            Command::Pause => {
                self.is_playing = false;
                self.report_now();
                self.ring.stop();
                if let Some(output) = &mut self.output {
                    output.device.pause();
                    output.is_running = false;
                }
            }
            Command::Seek { id, position_ms } => self.seek(id, position_ms),
            Command::Unload => {
                self.silence();
                self.track = None;
                self.following = None;
                self.is_playing = false;
                self.output = None;
                self.progress.send_replace(None);
            }
        }
    }

    fn seek(&mut self, id: u64, position_ms: u64) {
        let Some(track) = self.track.as_mut().filter(|track| track.id == id) else { return };
        track.interrupter.resume();
        // 后面还有更新的跳转，这一次不必执行
        if track.interrupter.is_interrupted() {
            return;
        }
        let result = track.decoder.seek(position_ms);
        if result.is_err() && track.interrupter.is_interrupted() {
            return;
        }
        self.silence();
        match result {
            Ok(reached) => {
                if let Some(mut track) = self.track.take() {
                    track.position_ms = reached;
                    self.begin(track);
                }
            }
            Err(error) => {
                if let Some(track) = &mut self.track {
                    track.position_ms = position_ms;
                }
                self.end(Some(error));
            }
        }
    }

    /// 从 `track` 当前位置接着写入缓冲。
    fn begin(&mut self, track: Box<Track>) {
        let rate = track.decoder.rate();
        if self.output.as_ref().is_some_and(|output| output.rate != rate) {
            self.output = None;
        }
        if self.ring.capacity() != frames(rate, RING_MILLIS) {
            // 已打开的设备仍在使用旧缓冲
            self.output = None;
            self.ring = Arc::new(Ring::new(frames(rate, RING_MILLIS) as usize));
            self.segments.clear();
        }
        self.segments.push_back(Segment {
            id: track.id,
            start: self.ring.written(),
            start_ms: track.position_ms,
            rate,
            is_heard: false,
        });
        self.ending = None;
        self.track = Some(track);
    }

    /// 立即停止出声并丢掉未播放的内容。
    fn silence(&mut self) {
        self.ring.stop();
        self.ring.discard();
        if let Some(output) = &mut self.output
            && std::mem::take(&mut output.is_running)
        {
            output.device.flush();
        }
        self.pending.clear();
        self.written = 0;
        self.segments.clear();
        self.ending = None;
        self.analyzer.clear();
    }

    fn decode(&mut self) {
        if self.ending.is_none() && self.pending.is_empty() && !self.is_interrupted() && self.has_input() {
            self.decode_next();
        }
        if self.pending.is_empty() {
            return;
        }
        let (position, samples) = (self.ring.written(), &self.pending[self.written..]);
        let count = self.ring.write(samples);
        if let Some(track) = &mut self.track {
            let rate = track.decoder.rate();
            self.analyzer.analyze(rate, position, &samples[..count]);
        }
        self.written += count;
        if self.written == self.pending.len() {
            self.pending.clear();
            self.written = 0;
        }
    }

    fn decode_next(&mut self) {
        let Some(track) = &mut self.track else { return };
        match track.decoder.next(&mut self.pending) {
            Ok(true) => {}
            Ok(false) => {
                let has_same_rate =
                    |next: &mut Box<Track>| next.decoder.rate() == track.decoder.rate() && next.id != track.id;
                match self.following.take_if(has_same_rate) {
                    Some(next) => self.begin(next),
                    None => self.end(None),
                }
            }
            // 中断后会收到新的命令
            Err(_) if track.interrupter.is_interrupted() => {}
            Err(error) => self.end(Some(error)),
        }
    }

    fn end(&mut self, error: Option<PlayerError>) {
        let error = error.map(|error| {
            let network = self.track.as_ref().and_then(|track| track.interrupter.take_failure());
            network.map_or(error, |failure: NetError| failure.into())
        });
        self.ending = Some(Ending { error, drained_at: None, is_reported: false });
    }

    fn keep_output_running(&mut self) {
        if !self.is_playing {
            return;
        }
        if self.output.as_ref().is_some_and(|output| output.device.is_lost()) {
            log::info!("音频设备已断开，稍后重新打开");
            self.ring.stop();
            self.output = None;
            self.reopen_at = Some(Instant::now() + REOPEN_DELAY);
        }
        let is_ready = self.ring.buffered() >= self.ring.capacity() * START_MILLIS / RING_MILLIS
            || (self.ending.is_some() && self.pending.is_empty() && self.ring.buffered() > 0);
        if self.ring.is_flowing() || !is_ready || self.reopen_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        if let Err(error) = self.run_output() {
            log::error!("无法播放声音: {error}");
            self.output = None;
            self.is_playing = false;
            self.send(Event::OutputFailed);
            return;
        }
        self.reopen_at = None;
        self.ring.start();
    }

    fn run_output(&mut self) -> Result<(), PlayerError> {
        let Some(rate) = self.segments.front().map(|segment| segment.rate) else { return Ok(()) };
        let output = match &mut self.output {
            Some(output) => output,
            None => {
                let device = (self.open_output)(rate, &self.ring)?;
                self.output.insert(OpenedOutput { device, rate, is_running: false })
            }
        };
        if !output.is_running {
            output.device.play()?;
            output.is_running = true;
        }
        Ok(())
    }

    /// 发布进度，并在歌曲开始、结束时通知。
    fn report(&mut self) {
        let heard = self.heard();
        self.analyzer.publish(heard);
        while self.segments.get(1).is_some_and(|next| heard >= next.start) {
            self.segments.pop_front();
        }
        let mut is_new = false;
        if let Some(segment) = self.segments.front_mut()
            && !segment.is_heard
            && heard > segment.start
        {
            segment.is_heard = true;
            is_new = true;
            let id = segment.id;
            self.send(Event::Started(id));
        }
        let is_waiting = self.is_waiting();
        let is_due = self
            .progress
            .borrow()
            .is_none_or(|last| is_new || last.is_waiting != is_waiting || last.at.elapsed() >= REPORT_EVERY);
        if is_due {
            self.report_now();
        }
        self.report_ending();
    }

    fn report_ending(&mut self) {
        if !self.pending.is_empty() || self.ring.buffered() > 0 || self.segments.len() > 1 {
            return;
        }
        let latency = self.output.as_ref().map_or(Duration::ZERO, |output| output.device.latency());
        let Some(ending) = self.ending.as_mut().filter(|ending| !ending.is_reported) else { return };
        let drained_at = *ending.drained_at.get_or_insert_with(Instant::now);
        if drained_at.elapsed() < latency {
            return;
        }
        let has_failed = ending.error.is_some();
        // 采样率不同的下一首要等设备空出来才能接上
        if !has_failed && let Some(next) = self.following.take() {
            self.silence();
            self.begin(next);
            return;
        }
        ending.is_reported = true;
        let error = ending.error.take();
        let Some(track) = &self.track else { return };
        let (id, position_ms) = (track.id, self.position().unwrap_or(track.position_ms));
        // 保留歌曲，单曲循环时可以直接跳回开头
        self.is_playing = false;
        self.send(match error {
            Some(error) => Event::Failed { id, position_ms, error },
            None => Event::Finished(id),
        });
    }

    fn report_now(&self) {
        let Some(segment) = self.segments.front() else { return };
        let position_ms = self.position().unwrap_or(segment.start_ms);
        let progress = Progress { id: segment.id, position_ms, at: Instant::now(), is_waiting: self.is_waiting() };
        self.progress.send_replace(Some(progress));
    }

    fn is_waiting(&self) -> bool {
        self.is_playing && !self.ring.is_flowing() && self.ending.is_none()
    }

    /// 现在听到的位置，以毫秒计。
    fn position(&self) -> Option<u64> {
        let segment = self.segments.front()?;
        let frames = self.heard().saturating_sub(segment.start);
        Some(segment.start_ms + frames * 1000 / u64::from(segment.rate.max(1)))
    }

    fn heard(&self) -> u64 {
        let rate = self.output.as_ref().map_or(0, |output| output.rate);
        self.ring.played().saturating_sub(frames(rate, self.latency().as_millis() as u64))
    }

    fn latency(&self) -> Duration {
        match &self.output {
            Some(output) if output.is_running && self.ring.is_flowing() => output.device.latency(),
            _ => Duration::ZERO,
        }
    }

    fn send(&self, event: Event) {
        if self.events.blocking_send(event).is_err() {
            log::info!("播放器已关闭");
        }
    }
}

fn frames(rate: u32, millis: u64) -> u64 {
    u64::from(rate) * millis / 1000
}
