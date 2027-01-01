use std::{
    sync::{Arc, mpsc},
    time::Instant,
};

use lyrics::Lyrics;
use player::{
    LyricsState, LyricsStatus, PlayStatus, PlayerCommand, PlayerHandle, PlayerState, SPECTRUM_BANDS, Spectrum,
};
use slint::{Color, ComponentHandle, GraphicsAPI, Image};
use tokio::sync::watch;
use visual::{Frame, Layers, Palette, Rgb, Stage, VisualLevel};

use crate::{
    Services,
    cover::{self, Cover},
    generated::{Area, MainWindow, Theme},
    surface,
};

/// 鼓点所在的低频部分。
const BASS_BANDS: usize = SPECTRUM_BANDS / 6;

/// 播放页。每画一帧查看一次状态变化，不需要回调。
pub(crate) struct PlayerPage {
    stage: Stage,
    services: mpsc::Receiver<Services>,
    feed: Option<Feed>,
    /// 已经显示的歌词。
    shown_lyrics: Arc<Lyrics>,
    last_frame: Option<Instant>,
    is_shown: bool,
}

/// 播放器给出的内容。
struct Feed {
    player: PlayerHandle,
    state: watch::Receiver<PlayerState>,
    lyrics: watch::Receiver<LyricsState>,
    covers: watch::Receiver<Option<Cover>>,
    /// 只在显示时订阅，否则播放器一直在后台计算。
    spectrum: Option<watch::Receiver<Spectrum>>,
    with_translation: bool,
}

impl PlayerPage {
    pub fn new(services: mpsc::Receiver<Services>) -> Self {
        Self {
            stage: Stage::new(VisualLevel::Basic),
            services,
            feed: None,
            shown_lyrics: Arc::default(),
            last_frame: None,
            is_shown: false,
        }
    }

    /// 现在的画面等级，服务还没准备好时为空。
    pub fn level(&self) -> Option<VisualLevel> {
        self.feed.as_ref().map(|_| self.stage.level())
    }

    pub fn is_shown(&self) -> bool {
        self.is_shown
    }

    /// 界面进入前台或退到后台。
    pub fn set_shown(&mut self, is_shown: bool) {
        self.is_shown = is_shown;
        self.last_frame = None;
        if let Some(feed) = &mut self.feed {
            feed.spectrum = is_shown.then(|| feed.player.spectrum());
        }
    }

    pub fn toggle(&self) {
        if let Some(feed) = &self.feed {
            feed.player.send(PlayerCommand::Toggle);
        }
    }

    pub fn attach(&mut self, window: &MainWindow, api: &GraphicsAPI<'_>) {
        window.set_disc_area(area(Stage::DISC));
        window.set_lyrics_area(area(Stage::LYRICS));
        if let Err(error) = surface::attach(&mut self.stage, api, window.window().size().height) {
            log::error!("无法使用画面效果: {error}");
        }
    }

    pub fn detach(&mut self, window: &MainWindow) {
        window.set_backdrop(Image::default());
        window.set_disc(Image::default());
        window.set_lyrics(Image::default());
        self.stage.detach();
    }

    pub fn draw(&mut self, window: &MainWindow) {
        self.connect();
        let now = Instant::now();
        let elapsed = self.last_frame.replace(now).map(|last| now - last).unwrap_or_default();
        let Some(feed) = &mut self.feed else {
            show(window, self.stage.draw(&Frame { elapsed, ..Frame::default() }));
            return;
        };

        if feed.state.has_changed().unwrap_or(false) {
            let state = feed.state.borrow_and_update();
            let song = state.song();
            let text = |text: Option<std::borrow::Cow<'_, str>>| text.as_deref().unwrap_or_default().into();
            window.set_has_song(song.is_some());
            window.set_song_title(text(song.and_then(|song| song.name())));
            window.set_singer(text(song.and_then(|song| song.singer())));
        }
        if feed.lyrics.has_changed().unwrap_or(false) {
            let state = feed.lyrics.borrow_and_update();
            let lyrics = match &state.status {
                LyricsStatus::Ready(lyrics) => lyrics.clone(),
                _ => Arc::default(),
            };
            window.set_has_no_lyrics(*lyrics == Lyrics::Empty && !matches!(state.status, LyricsStatus::Loading));
            // 调整偏移时歌词本身不变，不能重新开始
            if *lyrics != *self.shown_lyrics {
                self.stage.set_lyrics(&lyrics, feed.with_translation);
                self.shown_lyrics = lyrics;
            }
        }
        if feed.covers.has_changed().unwrap_or(false)
            && let Some(cover) = feed.covers.borrow_and_update().clone()
        {
            recolor(window, &cover.palette);
            self.stage.set_cover(cover.picture, cover.palette);
        }

        let state = feed.state.borrow();
        let position_ms = state.position_ms();
        let spectrum = feed.spectrum.as_ref().map(|spectrum| *spectrum.borrow()).unwrap_or_default();
        let frame = Frame {
            elapsed,
            lyric_position_ms: feed.lyrics.borrow().position_ms(position_ms),
            progress: state.duration_ms.map_or(0.0, |duration| position_ms as f32 / duration.max(1) as f32),
            is_playing: state.status == PlayStatus::Playing,
            bass: spectrum.bands[..BASS_BANDS].iter().sum::<f32>() / BASS_BANDS as f32,
        };
        drop(state);
        show(window, self.stage.draw(&frame));
    }

    /// 服务准备好后开始接收内容。
    fn connect(&mut self) {
        let Ok(services) = self.services.try_recv() else { return };
        let Services { player, catalog, runtime, level, with_translation } = services;
        let (sender, covers) = watch::channel(None);
        runtime.spawn(cover::follow(catalog, player.lyrics(), sender));
        let (mut state, mut lyrics) = (player.state(), player.lyrics());
        // 已有的内容也要显示一次
        state.mark_changed();
        lyrics.mark_changed();
        let spectrum = self.is_shown.then(|| player.spectrum());
        self.stage.set_level(level);
        self.feed = Some(Feed { player, state, lyrics, covers, spectrum, with_translation });
    }
}

fn show(window: &MainWindow, layers: Option<Layers>) {
    let Some(layers) = layers else { return };
    window.set_backdrop(surface::image(layers.backdrop));
    window.set_disc(surface::image(layers.disc));
    window.set_lyrics(layers.lyrics.map(surface::image).unwrap_or_default());
}

fn recolor(window: &MainWindow, palette: &Palette) {
    let color = |rgb: Rgb| {
        let [red, green, blue] = rgb;
        Color::from_rgb_f32(red, green, blue)
    };
    let theme = window.global::<Theme>();
    theme.set_base(color(palette.base));
    theme.set_ink(color(palette.ink));
    theme.set_subtle(color(palette.subtle));
}

fn area([x, y, width, height]: [f32; 4]) -> Area {
    Area { x, y, width, height }
}
