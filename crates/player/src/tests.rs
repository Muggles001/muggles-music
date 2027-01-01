//! 用假的播放设备和本机服务器检查完整的播放流程。
#![allow(clippy::unwrap_used)]

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use model::MusicPlatform;
use net::{Http, NetConfig};
use platform::MediaEvent;
use store::{Store, keys};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

use crate::{
    LyricsStatus, PlayMode, PlayStatus, PlayerCommand, PlayerError, PlayerEvent, PlayerHandle, PlayerState, SleepTimer,
    controller::Input,
    lyrics::tests::Fake as Lyrics,
    output::{CHANNELS, OpenOutput, Output, Ring},
    resolve::tests::{Fake, song},
    start,
    test_audio::{flac, flac_at},
};

/// 比实际播放快这么多倍，缩短测试时间。
const SPEED: u32 = 8;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reply {
    Normal,
    /// 总是从头返回整个文件。
    WholeFile,
    /// 依次发到这两个位置，每次停顿片刻，再发送其余部分。
    Paced(usize, usize),
    /// 发送这么多字节后断开，只断一次。
    CutOnce(usize),
    /// 发送这么多字节后断开，之后不能再访问。
    Expire(usize),
    /// 发送这么多字节后不再发送，也不断开。
    Stall(usize),
    Missing,
}

/// 路径、内容和访问时的表现。
type File = (String, Vec<u8>, Reply);

/// 按路径提供音频文件的服务器，支持从中间下载。
#[derive(Clone)]
pub(crate) struct Media {
    address: String,
    files: Arc<Mutex<Vec<File>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Media {
    pub(crate) fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let media = Self {
            address: format!("http://{}", listener.local_addr().unwrap()),
            files: Arc::default(),
            requests: Arc::default(),
        };
        let server = media.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (server, mut stream) = (server.clone(), stream.unwrap());
                thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    let path = lines.next()?.ok()?.split(' ').nth(1)?.to_owned();
                    let headers: Vec<_> = lines.map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
                    let range = headers
                        .iter()
                        .find_map(|line| line.to_lowercase().strip_prefix("range: bytes=").map(str::to_owned));
                    let offset: usize = range.and_then(|range| range.trim_end_matches('-').parse().ok()).unwrap_or(0);
                    server.requests.lock().unwrap().push(format!("{path} {offset}"));
                    server.answer(&mut stream, &path, offset)
                });
            }
        });
        media
    }

    fn answer(&self, stream: &mut impl Write, path: &str, offset: usize) -> Option<()> {
        let (content, reply) = {
            let mut files = self.files.lock().unwrap();
            let file = files.iter_mut().find(|(known, ..)| known == path);
            let Some((_, content, reply)) = file else { return not_found(stream) };
            let current = *reply;
            match current {
                Reply::CutOnce(_) => *reply = Reply::Normal,
                Reply::Expire(_) => *reply = Reply::Missing,
                _ => {}
            }
            (content.clone(), current)
        };
        let offset = if reply == Reply::WholeFile { 0 } else { offset };
        let (total, end) = match reply {
            Reply::Missing => return not_found(stream),
            Reply::CutOnce(end) | Reply::Expire(end) | Reply::Stall(end) => (content.len(), end),
            Reply::Normal | Reply::WholeFile | Reply::Paced(..) => (content.len(), content.len()),
        };
        let status = if offset > 0 { "206 Partial Content" } else { "200 OK" };
        let length = total - offset;
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: audio/flac\r\nContent-Length: {length}\r\nContent-Range: bytes {offset}-{}/{total}\r\nConnection: close\r\n\r\n",
            total - 1
        )
        .ok()?;
        if let Reply::Paced(first, second) = reply {
            for part in [offset..first, first..second, second..total] {
                stream.write_all(&content[part]).ok()?;
                thread::sleep(Duration::from_millis(200));
            }
            return Some(());
        }
        stream.write_all(&content[offset..end.max(offset)]).ok()?;
        if matches!(reply, Reply::Stall(_)) {
            stream.flush().ok()?;
            thread::sleep(Duration::from_secs(2));
        }
        Some(())
    }

    pub(crate) fn put(&self, path: &str, content: Vec<u8>, reply: Reply) -> String {
        let mut files = self.files.lock().unwrap();
        files.retain(|(known, ..)| known != path);
        files.push((path.to_owned(), content, reply));
        format!("{}{path}", self.address)
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn not_found(stream: &mut impl Write) -> Option<()> {
    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok()
}

/// 按固定速度取走声音的假设备。
struct Speaker {
    is_running: Arc<AtomicBool>,
    is_closed: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
struct Speakers {
    opened: Arc<Mutex<Vec<u32>>>,
    heard: Arc<AtomicUsize>,
    is_broken: Arc<AtomicBool>,
    is_lost: Arc<AtomicBool>,
}

impl Speakers {
    fn opener(&self) -> OpenOutput {
        let speakers = self.clone();
        Box::new(move |rate, ring| speakers.open(rate, ring))
    }

    fn open(&self, rate: u32, ring: &Arc<Ring>) -> Result<Box<dyn Output>, PlayerError> {
        if self.is_broken.load(Ordering::Relaxed) {
            return Err(PlayerError::Output);
        }
        self.opened.lock().unwrap().push(rate);
        self.is_lost.store(false, Ordering::Relaxed);
        let speaker = Speaker { is_running: Arc::default(), is_closed: Arc::default() };
        let (is_running, is_closed) = (speaker.is_running.clone(), speaker.is_closed.clone());
        let (ring, heard) = (ring.clone(), self.heard.clone());
        thread::spawn(move || {
            let mut block = vec![0.0; (rate * SPEED / 200) as usize * CHANNELS];
            while !is_closed.load(Ordering::Relaxed) {
                if is_running.load(Ordering::Relaxed) {
                    ring.read(&mut block);
                    heard
                        .fetch_add(block.iter().filter(|sample| **sample != 0.0).count() / CHANNELS, Ordering::Relaxed);
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        Ok(Box::new(LosableSpeaker { speaker, is_lost: self.is_lost.clone() }))
    }

    fn opened(&self) -> Vec<u32> {
        self.opened.lock().unwrap().clone()
    }
}

struct LosableSpeaker {
    speaker: Speaker,
    is_lost: Arc<AtomicBool>,
}

impl Output for LosableSpeaker {
    fn play(&mut self) -> Result<(), PlayerError> {
        self.speaker.is_running.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn pause(&mut self) {
        self.speaker.is_running.store(false, Ordering::Relaxed);
    }

    fn flush(&mut self) {
        self.pause();
    }

    fn latency(&self) -> Duration {
        Duration::ZERO
    }

    fn is_lost(&self) -> bool {
        self.is_lost.load(Ordering::Relaxed)
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::Relaxed);
    }
}

struct App {
    player: PlayerHandle,
    store: Arc<Store>,
    speakers: Speakers,
    media: Media,
    _dir: TempDir,
}

impl App {
    /// 歌曲 `a`、`b`、`c` 各长四秒，可以从 `wy` 平台取得；`files` 可以替换或增加。
    fn start(files: &[(&str, Vec<u8>, Reply)]) -> Self {
        Self::with(files, Fake::default(), |_| {})
    }

    fn with(files: &[(&str, Vec<u8>, Reply)], fake: Fake, prepare: impl FnOnce(&Store)) -> Self {
        let media = Media::start();
        let fake = Fake { platforms: vec![MusicPlatform::Netease, MusicPlatform::Kuwo], ..fake };
        for name in ["wy a 320k", "wy b 320k", "wy c 320k"] {
            media.put(&path(name), flac(2, 4.0), Reply::Normal);
        }
        for (name, content, reply) in files {
            media.put(&path(name), content.clone(), *reply);
        }
        for (path, ..) in media.files.lock().unwrap().iter() {
            let call = path.trim_start_matches('/').replace('-', " ");
            fake.urls.lock().unwrap().push((call, format!("{}{path}", media.address)));
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap().store);
        prepare(&store);
        let http = Http::new(NetConfig { system_root_dirs: Vec::new(), ..NetConfig::default() }).unwrap();
        let lyrics = Lyrics { lyrics: vec![("b", "[00:01]第二首")], ..Lyrics::default() };
        let speakers = Speakers::default();
        let player = start(store.clone(), http, fake, Arc::new(lyrics), 1024 * 1024, speakers.opener()).unwrap();
        Self { player, store, speakers, media, _dir: dir }
    }

    fn play(&self, ids: &[&str]) {
        let songs = ids.iter().map(|id| song("wy", id, &[])).collect();
        self.player.send(PlayerCommand::PlayQueue { songs, start: 0, name: "歌单".to_owned() });
    }

    fn now(&self) -> PlayerState {
        self.player.state().borrow().clone()
    }

    async fn until(&self, what: &str, is_reached: impl Fn(&PlayerState) -> bool) -> PlayerState {
        let mut state = self.player.state();
        let found = timeout(Duration::from_secs(10), state.wait_for(|state| is_reached(state))).await;
        match found {
            Ok(state) => state.unwrap().clone(),
            Err(_) => panic!("没有等到{what}: {:?}", self.now()),
        }
    }

    async fn until_playing(&self, index: usize) -> PlayerState {
        let is_playing = |state: &PlayerState| state.status == PlayStatus::Playing && state.current == Some(index);
        self.until("播放", is_playing).await
    }
}

fn path(call: &str) -> String {
    format!("/{}", call.replace(' ', "-"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_plays_through_and_starts_again_without_gaps() {
    let app = App::start(&[]);
    app.play(&["a", "b", "c"]);
    for index in [0, 1, 2, 0] {
        app.until_playing(index).await;
    }
    // 三首歌无间隙衔接，设备只打开一次
    assert_eq!(app.speakers.opened(), [44_100]);
    assert!(app.speakers.heard.load(Ordering::Relaxed) > 2 * 44_100);
}

#[tokio::test(flavor = "multi_thread")]
async fn songs_with_another_sample_rate_reopen_the_output() {
    let app = App::start(&[("wy b 320k", flac_at(48_000, 1, 4.0), Reply::Normal)]);
    app.play(&["a", "b"]);
    app.until_playing(0).await;
    app.until_playing(1).await;
    app.until_playing(0).await;
    assert_eq!(app.speakers.opened(), [44_100, 48_000, 44_100]);
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_holds_the_position_and_playing_continues_from_it() {
    let app = App::start(&[("wy a 320k", flac(2, 20.0), Reply::Normal)]);
    app.play(&["a"]);
    app.until("进度", |state| state.position_ms > 2000).await;
    app.player.send(PlayerCommand::Toggle);
    let paused = app.until("暂停", |state| state.status == PlayStatus::Paused).await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(app.now().position_ms(), paused.position_ms());
    app.player.send(PlayerCommand::Toggle);
    let resumed = app.until("继续", |state| state.status == PlayStatus::Playing).await;
    assert!(resumed.position_ms().abs_diff(paused.position_ms()) < 1000);
    assert_eq!(app.media.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn seeking_moves_forward_and_back() {
    let app = App::start(&[("wy a 320k", flac(2, 60.0), Reply::Normal)]);
    app.play(&["a"]);
    assert_eq!(app.until_playing(0).await.duration_ms, Some(60_000));
    // 连续跳转只需到达最后一个位置
    for position in [10_000, 20_000, 50_000] {
        app.player.send(PlayerCommand::Seek(position));
    }
    app.until("跳到 50 秒", |state| {
        (49_500..53_000).contains(&state.position_ms) && state.status == PlayStatus::Playing
    })
    .await;
    app.player.send(PlayerCommand::Seek(5000));
    app.until("跳到 5 秒", |state| (5001..8000).contains(&state.position_ms)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unusable_address_falls_back_to_another_platform() {
    let found = vec![song("kw", "k", &["320k"])];
    let files = [
        ("wy a 320k", b"<html></html>".to_vec(), Reply::Normal),
        ("wy a 128k", Vec::new(), Reply::Missing),
        ("kw k 320k", flac(2, 2.0), Reply::Normal),
    ];
    let app = App::with(&files, Fake { found, ..Fake::default() }, |_| {});
    let mut events = app.player.events();
    app.play(&["a"]);
    assert_eq!(app.until_playing(0).await.replaced_by, Some(MusicPlatform::Kuwo));
    let event = events.recv().await.unwrap();
    assert!(matches!(event, PlayerEvent::SourceSwitched { platform: MusicPlatform::Kuwo, .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_songs_are_skipped_until_none_is_left() {
    let app = App::start(&[]);
    app.play(&["x", "a", "y"]);
    app.until_playing(1).await;

    let mut events = app.player.events();
    app.play(&["x", "y", "z"]);
    let state = app.until("停止", |state| state.failure.is_some()).await;
    assert_eq!((state.status, state.current), (PlayStatus::Paused, Some(2)));
    for id in ["x", "y", "z"] {
        let event = events.recv().await.unwrap();
        assert!(matches!(event, PlayerEvent::TrackFailed { song, .. } if song.songmid().unwrap() == id));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_queue_while_a_song_starts_does_not_skip() {
    let app = App::start(&[]);
    for round in 0..20 {
        app.play(&["a", "b"]);
        sleep(Duration::from_millis(round)).await;
        app.play(&["c", "a", "b"]);
        sleep(Duration::from_millis(60)).await;
        assert_eq!(app.now().current, Some(0), "第 {round} 轮");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_song_stays_when_skipping_is_off() {
    let app = App::with(&[], Fake::default(), |store| store.settings().set(&keys::SKIP_FAILED_TRACKS, &false).unwrap());
    app.play(&["x", "a"]);
    let state = app.until("失败", |state| state.failure.is_some()).await;
    assert_eq!((state.status, state.current), (PlayStatus::Paused, Some(0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_download_continues_where_it_stopped() {
    let app = App::start(&[("wy a 320k", flac(2, 20.0), Reply::CutOnce(1_500_000))]);
    app.play(&["a"]);
    app.until("播过断开处", |state| state.position_ms > 12_000).await;
    assert_eq!(app.media.requests(), ["/wy-a-320k 0", "/wy-a-320k 1500000"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn running_out_of_data_shows_buffering_and_holds_the_position() {
    let app = App::start(&[("wy a 320k", flac(2, 20.0), Reply::Stall(1_000_000))]);
    app.play(&["a"]);
    app.until_playing(0).await;
    let waiting = app.until("等待数据", |state| state.status == PlayStatus::Buffering).await;
    assert!((5000..5700).contains(&waiting.position_ms()), "{}", waiting.position_ms());
    sleep(Duration::from_millis(300)).await;
    assert!(app.now().position_ms().abs_diff(waiting.position_ms()) < 100);
    app.media.put("/wy-a-320k", flac(2, 20.0), Reply::Normal);
    app.until("继续播放", |state| state.status == PlayStatus::Playing && state.position_ms > 8000).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_address_is_replaced_once_and_playback_continues() {
    let app = App::start(&[("wy a 320k", flac(2, 20.0), Reply::Expire(1_500_000))]);
    app.play(&["a", "b"]);
    app.until("播放到一半", |state| state.position_ms > 4000).await;
    app.media.put("/wy-a-320k", flac(2, 20.0), Reply::Expire(3_000_000));
    app.until("从断开处继续", |state| state.current == Some(0) && state.position_ms > 10_000).await;
    // 第二次失效时换下一首
    app.until_playing(1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_queue_is_restored_paused_at_the_saved_position() {
    let app = App::with(&[("wy b 320k", flac(2, 20.0), Reply::Normal)], Fake::default(), |store| {
        store.session().save_queue(&["a", "b"].map(|id| song("wy", id, &[]))).unwrap();
        store.session().save_progress(1, 8000, "repeat_one").unwrap();
    });
    let state = app.now();
    assert_eq!((state.status, state.current, state.mode), (PlayStatus::Paused, Some(1), PlayMode::RepeatOne));
    assert_eq!(state.position_ms(), 8000);
    assert!(app.media.requests().is_empty() && app.speakers.opened().is_empty());

    app.player.send(PlayerCommand::Play);
    let state = app.until_playing(1).await;
    assert!((7500..10_000).contains(&state.position_ms()), "{}", state.position_ms());
}

#[tokio::test(flavor = "multi_thread")]
async fn progress_is_saved_when_paused() {
    let app = App::start(&[("wy b 320k", flac(2, 20.0), Reply::Normal)]);
    app.play(&["a", "b"]);
    app.player.send(PlayerCommand::Next);
    app.until("进度", |state| state.current == Some(1) && state.position_ms > 3000).await;
    app.player.send(PlayerCommand::Pause);
    let paused = app.until("暂停", |state| state.status == PlayStatus::Paused).await;
    let saved = async {
        loop {
            let saved = app.store.session().load().unwrap();
            if let Some(saved) = saved.filter(|saved| saved.position_ms == paused.position_ms()) {
                return saved;
            }
            sleep(Duration::from_millis(10)).await;
        }
    };
    let saved = timeout(Duration::from_secs(5), saved).await.unwrap();
    assert_eq!((saved.songs.len(), saved.current), (2, 1));
    assert_eq!(app.store.settings().get(&keys::LAST_PLAYLIST_NAME).unwrap(), "歌单");
}

#[tokio::test(flavor = "multi_thread")]
async fn repeating_one_song_does_not_download_it_again() {
    let app = App::start(&[]);
    app.player.send(PlayerCommand::SetMode(PlayMode::RepeatOne));
    app.play(&["a", "b"]);
    app.until("播到后半", |state| state.position_ms > 1500).await;
    app.until("回到开头", |state| state.position_ms < 1000).await;
    app.until("再次播到后半", |state| state.position_ms > 1500).await;
    assert_eq!((app.now().current, app.media.requests().len()), (Some(0), 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_song_timer_pauses_before_the_next_song() {
    let app = App::start(&[]);
    app.player.send(PlayerCommand::SetSleepTimer(Some(SleepTimer::Songs(1))));
    app.play(&["a", "b"]);
    assert_eq!(app.until_playing(0).await.sleep_timer.unwrap().remaining(), 1);
    let state = app.until("定时暂停", |state| state.status == PlayStatus::Paused).await;
    assert_eq!((state.current, state.sleep_timer), (Some(1), None));
    app.player.send(PlayerCommand::Play);
    app.until_playing(1).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_brief_interruption_resumes_unless_the_user_paused() {
    let app = App::start(&[("wy a 320k", flac(2, 60.0), Reply::Normal)]);
    let system = |event| app.player.forward(Input::System(event));
    app.play(&["a"]);
    app.until_playing(0).await;
    system(MediaEvent::FocusPaused);
    app.until("让出声音", |state| state.status == PlayStatus::Paused).await;
    system(MediaEvent::FocusReturned);
    app.until_playing(0).await;

    system(MediaEvent::FocusPaused);
    app.player.send(PlayerCommand::Pause);
    system(MediaEvent::FocusReturned);
    sleep(Duration::from_millis(100)).await;
    assert_eq!(app.now().status, PlayStatus::Paused);

    app.player.send(PlayerCommand::Play);
    app.until_playing(0).await;
    system(MediaEvent::OutputRemoved);
    app.until("设备拔出后暂停", |state| state.status == PlayStatus::Paused).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_the_app_stops_playback_only_when_background_play_is_off() {
    let app = App::start(&[("wy a 320k", flac(2, 60.0), Reply::Normal)]);
    app.play(&["a"]);
    app.until_playing(0).await;
    app.player.forward(Input::System(MediaEvent::TaskRemoved));
    sleep(Duration::from_millis(100)).await;
    assert_eq!(app.now().status, PlayStatus::Playing);
    app.store.settings().set(&keys::BACKGROUND_PLAYBACK, &false).unwrap();
    app.player.forward(Input::System(MediaEvent::TaskRemoved));
    let state = app.until("停止", |state| state.status == PlayStatus::Paused).await;
    assert!(!state.is_loaded && state.position_ms() > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_output_is_reopened_and_a_broken_one_pauses() {
    let app = App::start(&[("wy a 320k", flac(2, 60.0), Reply::Normal)]);
    app.play(&["a"]);
    app.until_playing(0).await;
    app.speakers.is_lost.store(true, Ordering::Relaxed);
    app.until("等待重新打开", |state| state.status == PlayStatus::Buffering).await;
    app.until_playing(0).await;
    assert_eq!(app.speakers.opened().len(), 2);

    app.speakers.is_broken.store(true, Ordering::Relaxed);
    app.speakers.is_lost.store(true, Ordering::Relaxed);
    let state = app.until("无法播放", |state| state.failure.is_some()).await;
    assert_eq!(state.status, PlayStatus::Paused);
    assert!(matches!(*state.failure.unwrap(), PlayerError::Output));
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_is_measured_while_someone_is_listening() {
    let app = App::start(&[("wy a 320k", flac(2, 20.0), Reply::Normal)]);
    let mut spectrum = app.player.spectrum();
    app.play(&["a"]);
    let is_loud = |heard: &crate::Spectrum| heard.level > 0.5 && heard.bands.iter().any(|band| *band > 0.3);
    assert!(timeout(Duration::from_secs(5), spectrum.wait_for(is_loud)).await.is_ok());
}

#[tokio::test]
async fn lyrics_change_with_the_song_while_someone_is_watching() {
    let app = App::start(&[]);
    app.play(&["a", "b"]);
    app.until_playing(0).await;
    let mut lyrics = app.player.lyrics();
    app.player.send(PlayerCommand::Next);
    let shown = lyrics
        .wait_for(|lyrics| matches!(&lyrics.status, LyricsStatus::Ready(text) if **text != ::lyrics::Lyrics::Empty));
    let song = timeout(Duration::from_secs(5), shown).await.unwrap().unwrap().song.clone().unwrap();
    assert_eq!(song.songmid().unwrap(), "b");
}
