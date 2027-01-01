//! 取得当前歌曲的歌词，并记住每首歌的时间偏移。

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use ::lyrics::{Lyrics, parse};
use catalog::{Catalog, CatalogError, SongMatch};
use model::{LyricText, Song};
use store::{Store, StoreError};
use tokio::{
    sync::{mpsc, watch},
    task::spawn_blocking,
    time::timeout,
};

use crate::PlayerState;

const SEARCH_LIMIT: Duration = Duration::from_secs(15);
const MAX_OFFSET_MS: i64 = 5000;

/// 对当前歌曲歌词的操作。
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum LyricsCommand {
    /// 让歌词再提前这么多毫秒，负数为推后。总偏移不超过 5 秒。
    Shift(i64),
    ResetShift,
    /// 歌词不对时，改为按歌名查找。找不到时保留原来的歌词。
    FindByName,
}

/// 当前歌曲的歌词。
#[derive(Clone, Debug, Default)]
pub struct LyricsState {
    /// 歌词属于这首歌。换歌时可能比 [`PlayerState`] 稍晚更新。
    pub song: Option<Song>,
    pub status: LyricsStatus,
    pub offset_ms: i64,
    /// 按歌名查找歌词时一同找到的封面。
    pub cover_url: Option<String>,
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum LyricsStatus {
    Loading,
    /// 内容为 [`Lyrics::Empty`] 时没有歌词。
    Ready(Arc<Lyrics>),
    /// 因网络等原因没能取得。
    Failed,
}

impl Default for LyricsStatus {
    fn default() -> Self {
        Self::Ready(Arc::default())
    }
}

impl LyricsState {
    /// 播放到 `playback_ms` 时，歌词应处的位置。
    pub fn position_ms(&self, playback_ms: u64) -> u64 {
        playback_ms.saturating_add_signed(self.offset_ms)
    }
}

pub(crate) enum Request {
    /// 有人开始查看歌词。
    Watch,
    User(LyricsCommand),
}

pub(crate) trait LyricSource: Send + Sync + 'static {
    fn lyric(&self, song: &Song) -> impl Future<Output = Result<LyricText, CatalogError>> + Send;
    fn find_by_name(&self, name: &str) -> impl Future<Output = Result<Option<SongMatch>, CatalogError>> + Send;
}

impl LyricSource for Catalog {
    async fn lyric(&self, song: &Song) -> Result<LyricText, CatalogError> {
        self.lyric(song).await
    }

    async fn find_by_name(&self, name: &str) -> Result<Option<SongMatch>, CatalogError> {
        self.find_by_name(name).await
    }
}

/// 丢弃后取消请求。
type Loading = Pin<Box<dyn Future<Output = Loaded> + Send>>;

struct Loaded {
    status: LyricsStatus,
    cover_url: Option<String>,
}

pub(crate) struct Follower<S> {
    source: Arc<S>,
    store: Arc<Store>,
    playback: watch::Receiver<PlayerState>,
    state: watch::Sender<LyricsState>,
    /// 当前歌曲还没有开始取歌词。
    is_pending: bool,
    work: Option<Loading>,
    /// 重新查找前的歌词。
    previous: Option<LyricsStatus>,
}

impl<S: LyricSource> Follower<S> {
    pub fn new(
        source: Arc<S>,
        store: Arc<Store>,
        playback: watch::Receiver<PlayerState>,
        state: watch::Sender<LyricsState>,
    ) -> Self {
        Self { source, store, playback, state, is_pending: false, work: None, previous: None }
    }

    /// 运行到播放器关闭为止。
    pub async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        loop {
            self.follow();
            let work = async {
                match &mut self.work {
                    Some(work) => work.await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                request = requests.recv() => match request {
                    Some(Request::User(command)) => self.obey(command).await,
                    // 重新打开歌词时再试一次
                    Some(Request::Watch) => self.is_pending |= matches!(self.state.borrow().status, LyricsStatus::Failed),
                    None => return,
                },
                changed = self.playback.changed() => if changed.is_err() { return },
                loaded = work => self.finish(loaded),
            }
        }
    }

    /// 换歌时更新歌词。没有人查看时不联网，避免后台播放时多余的请求。
    fn follow(&mut self) {
        let song = {
            let (playback, state) = (self.playback.borrow_and_update(), self.state.borrow());
            match (playback.song(), &state.song) {
                (None, None) => None,
                (Some(song), Some(known)) if song.is_same_song(known) => None,
                (song, _) => Some(song.cloned()),
            }
        };
        if let Some(song) = song {
            self.is_pending = song.is_some();
            self.work = None;
            self.previous = None;
            let status = if song.is_some() { LyricsStatus::Loading } else { LyricsStatus::default() };
            let offset_ms = song.as_ref().map_or(0, |song| self.saved_offset(song));
            self.state.send_replace(LyricsState { song, status, offset_ms, cover_url: None });
        }
        if self.is_pending && self.state.receiver_count() > 0 {
            self.load(false);
        }
    }

    fn load(&mut self, by_name: bool) {
        let Some(song) = self.state.borrow().song.clone() else { return };
        self.is_pending = false;
        self.state.send_modify(|state| state.status = LyricsStatus::Loading);
        self.work = Some(Box::pin(load(self.source.clone(), song, by_name)));
    }

    async fn obey(&mut self, command: LyricsCommand) {
        match command {
            LyricsCommand::Shift(delta_ms) => {
                let offset_ms = self.state.borrow().offset_ms.saturating_add(delta_ms);
                self.set_offset(offset_ms.clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS)).await;
            }
            LyricsCommand::ResetShift => self.set_offset(0).await,
            LyricsCommand::FindByName => {
                let status = self.state.borrow().status.clone();
                if has_lyrics(&status) {
                    self.previous = Some(status);
                }
                self.load(true);
            }
        }
    }

    fn finish(&mut self, loaded: Loaded) {
        self.work = None;
        let previous = self.previous.take();
        let status = if has_lyrics(&loaded.status) { loaded.status } else { previous.unwrap_or(loaded.status) };
        self.state.send_modify(|state| {
            state.status = status;
            state.cover_url = loaded.cover_url.or(state.cover_url.take());
        });
    }

    fn saved_offset(&self, song: &Song) -> i64 {
        let saved = self
            .store
            .settings()
            .lyric_offset_ms(&song.source().unwrap_or_default(), &song.songmid().unwrap_or_default());
        saved.unwrap_or(0).clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS)
    }

    async fn set_offset(&mut self, offset_ms: i64) {
        let Some(song) = self.state.borrow().song.clone() else { return };
        self.state.send_modify(|state| state.offset_ms = offset_ms);
        let store = self.store.clone();
        let save = move || -> Result<(), StoreError> {
            let (source, id) = (song.source().unwrap_or_default(), song.songmid().unwrap_or_default());
            store.settings().set_lyric_offset_ms(&source, &id, offset_ms)
        };
        if let Ok(Err(error)) = spawn_blocking(save).await {
            log::warn!("无法保存歌词偏移: {error}");
        }
    }
}

fn has_lyrics(status: &LyricsStatus) -> bool {
    matches!(status, LyricsStatus::Ready(lyrics) if **lyrics != Lyrics::Empty)
}

/// 先用歌曲所在平台的歌词，没有时按歌名查找。
async fn load<S: LyricSource>(source: Arc<S>, song: Song, by_name: bool) -> Loaded {
    let mut has_failed = false;
    if !by_name && song.songmid().is_some_and(|id| !id.trim().is_empty()) {
        match source.lyric(&song).await.map(|lyric| parse(&lyric)) {
            Ok(Lyrics::Empty) => {}
            Ok(lyrics) => return Loaded { status: LyricsStatus::Ready(Arc::new(lyrics)), cover_url: None },
            Err(error) => {
                log::info!("无法取得歌词: {error}");
                has_failed = true;
            }
        }
    }
    let found = match search_name(&song) {
        Some(name) => timeout(SEARCH_LIMIT, source.find_by_name(&name)).await,
        None => Ok(Ok(None)),
    };
    let found = match found {
        Ok(Ok(found)) => found.unwrap_or_default(),
        Ok(Err(_)) | Err(_) => {
            has_failed = true;
            SongMatch::default()
        }
    };
    let lyrics = parse(&found.lyric);
    let status = if has_failed && lyrics == Lyrics::Empty {
        LyricsStatus::Failed
    } else {
        LyricsStatus::Ready(Arc::new(lyrics))
    };
    Loaded { status, cover_url: Some(found.cover_url).filter(|url| !url.is_empty()) }
}

/// “歌手 - 歌名”，多位歌手时只用第一位。
fn search_name(song: &Song) -> Option<String> {
    let name = song.name().filter(|name| !name.trim().is_empty())?;
    let singer = song.singer().unwrap_or_default();
    let singer = singer.split(['、', '/', ',', '&']).next().unwrap_or_default().trim();
    Some(if singer.is_empty() { name.into_owned() } else { format!("{singer} - {name}") })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use serde_json::json;
    use tempfile::TempDir;
    use tokio::time::sleep;

    use super::*;

    /// 平台歌词按编号给出，空字符串表示请求失败；没有列出的没有歌词。
    #[derive(Default)]
    pub(crate) struct Fake {
        pub lyrics: Vec<(&'static str, &'static str)>,
        pub by_name: Option<&'static str>,
        pub is_search_stuck: bool,
        pub calls: Mutex<Vec<String>>,
    }

    impl LyricSource for Fake {
        async fn lyric(&self, song: &Song) -> Result<LyricText, CatalogError> {
            let id = song.songmid().unwrap().into_owned();
            self.calls.lock().unwrap().push(id.clone());
            sleep(Duration::from_millis(100)).await;
            match self.lyrics.iter().find(|(known, _)| *known == id) {
                Some((_, "")) => Err(CatalogError::InvalidResponse),
                Some((_, text)) => Ok(LyricText { original: (*text).into(), ..LyricText::default() }),
                None => Ok(LyricText::default()),
            }
        }

        async fn find_by_name(&self, name: &str) -> Result<Option<SongMatch>, CatalogError> {
            self.calls.lock().unwrap().push(name.to_owned());
            if self.is_search_stuck {
                std::future::pending::<()>().await;
            }
            let lyric = |text: &str| LyricText { original: text.into(), ..LyricText::default() };
            Ok(self.by_name.map(|text| SongMatch {
                lyric: lyric(text),
                cover_url: "https://cover".into(),
                ..SongMatch::default()
            }))
        }
    }

    struct Setup {
        source: Arc<Fake>,
        store: Arc<Store>,
        playback: watch::Sender<PlayerState>,
        state: watch::Sender<LyricsState>,
        requests: mpsc::Sender<Request>,
        _dir: TempDir,
    }

    impl Setup {
        fn new(source: Fake) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::open(dir.path()).unwrap().store);
            let (playback, latest) = watch::channel(PlayerState::default());
            let (state, _) = watch::channel(LyricsState::default());
            let (requests, received) = mpsc::channel(8);
            let source = Arc::new(source);
            let follower = Follower::new(source.clone(), store.clone(), latest, state.clone());
            tokio::spawn(follower.run(received));
            Self { source, store, playback, state, requests, _dir: dir }
        }

        fn play(&self, id: &str) {
            let song = json!({ "source": "wy", "songmid": id, "name": "纸船", "singer": "阿树、小林" });
            let queue = Arc::new([Song::from_json(song.as_object().unwrap().clone())]);
            self.playback.send_replace(PlayerState { queue, current: Some(0), ..PlayerState::default() });
        }

        async fn send(&self, request: Request) {
            self.requests.send(request).await.unwrap();
        }

        fn calls(&self) -> Vec<String> {
            std::mem::take(&mut self.source.calls.lock().unwrap())
        }
    }

    async fn settled(state: &mut watch::Receiver<LyricsState>) -> LyricsState {
        sleep(Duration::from_millis(1)).await;
        let settled = state.wait_for(|state| !matches!(state.status, LyricsStatus::Loading));
        settled.await.unwrap().clone()
    }

    /// 第一句歌词，没有时为空，失败时为“失败”。
    fn first(state: &LyricsState) -> String {
        match &state.status {
            LyricsStatus::Ready(lyrics) => match &**lyrics {
                Lyrics::Timed(timeline) => timeline.lines()[0].text.clone(),
                Lyrics::Plain(text) => text.clone(),
                Lyrics::Empty => String::new(),
            },
            LyricsStatus::Loading => "正在取得".into(),
            LyricsStatus::Failed => "失败".into(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn lyrics_follow_the_song_and_ignore_late_answers() {
        let setup = Setup::new(Fake { lyrics: vec![("1", "[00:01]一"), ("2", "[00:01]二")], ..Fake::default() });
        let mut state = setup.state.subscribe();
        setup.play("1");
        sleep(Duration::from_millis(50)).await;
        setup.play("2");
        assert_eq!(first(&settled(&mut state).await), "二");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(first(&state.borrow()), "二");

        setup.play("2");
        sleep(Duration::from_secs(1)).await;
        assert_eq!(setup.calls(), ["1", "2"]);

        setup.playback.send_replace(PlayerState::default());
        sleep(Duration::from_millis(1)).await;
        assert!(state.borrow().song.is_none() && first(&state.borrow()).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_requested_until_someone_watches() {
        let setup = Setup::new(Fake { lyrics: vec![("1", "[00:01]一")], ..Fake::default() });
        setup.play("1");
        sleep(Duration::from_secs(1)).await;
        assert!(setup.calls().is_empty());

        let mut state = setup.state.subscribe();
        setup.send(Request::Watch).await;
        assert_eq!(first(&settled(&mut state).await), "一");
    }

    #[tokio::test(start_paused = true)]
    async fn missing_and_failed_lyrics_are_looked_up_by_name() {
        for id in ["没有歌词", "失败", " "] {
            let source = Fake { lyrics: vec![("失败", "")], by_name: Some("[00:01]找到"), ..Fake::default() };
            let setup = Setup::new(source);
            let mut state = setup.state.subscribe();
            setup.play(id);
            let found = settled(&mut state).await;
            assert_eq!((first(&found).as_str(), found.cover_url.as_deref()), ("找到", Some("https://cover")), "{id}");
            assert_eq!(setup.calls().last().unwrap(), "阿树 - 纸船");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn only_real_failures_are_reported_as_failed() {
        for (id, is_search_stuck, expected) in
            [("没有歌词", false, ""), ("失败", false, "失败"), ("没有歌词", true, "失败")]
        {
            let setup = Setup::new(Fake { lyrics: vec![("失败", "")], is_search_stuck, ..Fake::default() });
            let mut state = setup.state.subscribe();
            setup.play(id);
            assert_eq!(first(&settled(&mut state).await), expected, "{id}");

            setup.calls();
            setup.send(Request::Watch).await;
            settled(&mut state).await;
            assert_eq!(setup.calls().is_empty(), expected.is_empty(), "只有失败后才重试");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn looking_up_by_name_replaces_wrong_lyrics_but_never_loses_them() {
        for (by_name, expected) in [(Some("[00:01]找到"), "找到"), (Some(""), "原来"), (None, "原来")] {
            let setup = Setup::new(Fake { lyrics: vec![("1", "[00:01]原来")], by_name, ..Fake::default() });
            let mut state = setup.state.subscribe();
            setup.play("1");
            settled(&mut state).await;
            setup.send(Request::User(LyricsCommand::FindByName)).await;
            setup.send(Request::User(LyricsCommand::FindByName)).await;
            assert_eq!(first(&settled(&mut state).await), expected);
        }
    }

    #[tokio::test]
    async fn offsets_add_up_stay_in_range_and_belong_to_one_song() {
        let setup = Setup::new(Fake::default());
        setup.store.settings().set_lyric_offset_ms("wy", "2", -9000).unwrap();
        let saved = |id: &str| setup.store.settings().lyric_offset_ms("wy", id).unwrap();
        let mut state = setup.state.subscribe();
        setup.play("1");
        for (delta, expected) in [(250, 250), (250, 500), (10_000, 5000), (-6000, -1000), (i64::MIN, -5000)] {
            setup.send(Request::User(LyricsCommand::Shift(delta))).await;
            state.wait_for(|state| state.offset_ms == expected).await.unwrap();
        }
        setup.play("2");
        state.wait_for(|state| state.song.as_ref().is_some_and(|song| song.songmid().unwrap() == "2")).await.unwrap();
        assert_eq!((saved("1"), state.borrow().offset_ms), (-5000, -5000));
        setup.send(Request::User(LyricsCommand::ResetShift)).await;
        state.wait_for(|state| state.offset_ms == 0).await.unwrap();
        // 下一个请求处理完时，前一次保存已经完成
        setup.send(Request::User(LyricsCommand::Shift(1))).await;
        state.wait_for(|state| state.offset_ms == 1).await.unwrap();
        assert_eq!(saved("1"), -5000);
    }

    #[test]
    fn a_positive_offset_shows_lyrics_earlier() {
        let at = |offset_ms| LyricsState { offset_ms, ..LyricsState::default() }.position_ms(1000);
        assert_eq!((at(500), at(-500), at(-2000)), (1500, 500, 0));
    }
}
