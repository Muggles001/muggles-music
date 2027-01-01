use std::{num::NonZeroU32, rc::Rc, sync::Arc, time::Duration};

use lyrics::Lyrics;
use model::Picture;

use crate::{
    Palette, VisualError, VisualLevel,
    gl::{Gl, Texture},
    layers::{
        Area, SCREEN,
        backdrop::{self, Backdrop},
        disc::{self, Disc},
        verses::{self, Verses},
    },
    level::Governor,
    motion::{approach, between},
    score::Score,
};

/// 每秒转过的角度。
const DISC_SPEED: f32 = 22.0;
/// 新配色铺满画面所需的时间，秒。
const SWAP: f32 = 1.3;
const COVER_FADE: f32 = 0.7;
/// 暂停后背景仍缓慢流动。
const IDLE_SPEED: f32 = 0.16;
const BEAT_RATE: f32 = 9.0;
/// 更长的间隔按此计算，卡顿后画面不会跳一大步。
const LONGEST_STEP: Duration = Duration::from_millis(100);
/// 背景更新后至少隔这么多帧再更新，把较重的工作分散开。
const BACKDROP_SPACING: u32 = 2;

/// 画一帧需要的信息。
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    /// 距离上一帧的时间。
    pub elapsed: Duration,
    /// 已加上歌词偏移的播放位置。
    pub lyric_position_ms: u64,
    /// 播放进度，0 到 1。
    pub progress: f32,
    pub is_playing: bool,
    /// 低音强度，0 到 1。
    pub bass: f32,
}

/// 画好的图层。纹理第一行在底部，颜色没有乘以不透明度，到 [`Stage::detach`] 为止有效。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    pub texture: NonZeroU32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layers {
    pub backdrop: Layer,
    pub disc: Layer,
    /// 没有歌词时为空。
    pub lyrics: Option<Layer>,
}

/// 播放页的全部画面。歌词、配色等状态在显卡资源销毁后仍然保留。
pub struct Stage {
    level: VisualLevel,
    governor: Governor,
    cover: Option<Arc<Picture>>,
    palette: Palette,
    old_palette: Palette,
    /// 换封面后经过的时间。
    swap: f32,
    time: f32,
    angle: f32,
    /// 播放时为 1，暂停时为 0，中间平缓过渡。
    motion: f32,
    beat: f32,
    beat_speed: f32,
    verses: Verses,
    surface: Option<Surface>,
}

/// 显卡资源。字段按声明顺序删除，`gl` 须在最后。
struct Surface {
    backdrop: Backdrop,
    disc: Disc,
    since_backdrop: Duration,
    frames_since_backdrop: u32,
    /// 背景还没按当前配色画过。
    is_stale: bool,
    gl: Rc<Gl>,
}

impl Stage {
    /// 唱片在 1920×1080 设计尺寸中的区域。
    pub const DISC: Area = disc::AREA;
    /// 歌词在 1920×1080 设计尺寸中的区域。
    pub const LYRICS: Area = verses::AREA;

    pub fn new(level: VisualLevel) -> Self {
        Self {
            level,
            governor: Governor::default(),
            cover: None,
            palette: Palette::default(),
            old_palette: Palette::default(),
            swap: f32::MAX,
            time: 0.0,
            angle: 0.0,
            motion: 0.0,
            beat: 0.0,
            beat_speed: 0.0,
            verses: Verses::new(),
            surface: None,
        }
    }

    /// 建立显卡资源。`height` 是窗口高度，单位为像素。
    ///
    /// # Safety
    /// 直到调用 [`Self::detach`] 为止，每次调用本类型的方法以及丢弃本类型时，
    /// `context` 对应的显卡上下文都须是当前线程的当前上下文。
    pub unsafe fn attach(&mut self, context: glow::Context, height: u32) -> Result<(), VisualError> {
        self.detach();
        let scale = (height as f32 / SCREEN[1]).clamp(0.25, 1.0);
        let gl = Gl::new(context)?;
        let result = gl.isolated(|| {
            let cover = cover_texture(&gl, self.cover.as_deref(), &self.palette)?;
            self.verses.attach(&gl, scale)?;
            Ok(Surface {
                backdrop: Backdrop::new(&gl)?,
                disc: Disc::new(&gl, scale, cover)?,
                since_backdrop: Duration::MAX,
                frames_since_backdrop: BACKDROP_SPACING,
                is_stale: true,
                gl: gl.clone(),
            })
        });
        match result {
            Ok(surface) => {
                log::info!("画面已就绪: {}", gl.renderer());
                self.surface = Some(surface);
                self.set_level(self.level);
                Ok(())
            }
            Err(error) => {
                self.verses.detach();
                Err(error)
            }
        }
    }

    /// 删除显卡资源。须在上下文销毁前调用，部分驱动不会随上下文回收。
    pub fn detach(&mut self) {
        self.verses.detach();
        self.surface = None;
    }

    pub fn level(&self) -> VisualLevel {
        self.level
    }

    /// 改用另一个等级，之后仍会在设备跟不上时自动降低。很旧的显卡只用最低等级。
    pub fn set_level(&mut self, level: VisualLevel) {
        let is_outdated = self.surface.as_ref().is_some_and(|surface| surface.gl.is_outdated());
        self.level = if is_outdated { VisualLevel::Basic } else { level };
        log::info!("画面等级 {:?}", self.level);
        self.governor.restart();
        if let Some(surface) = &mut self.surface {
            surface.is_stale = true;
        }
    }

    /// 换成另一张封面和由它得到的配色，没有封面时为空。
    pub fn set_cover(&mut self, cover: Option<Arc<Picture>>, palette: Palette) {
        self.old_palette = std::mem::replace(&mut self.palette, palette);
        self.cover = cover;
        self.swap = 0.0;
        self.governor.restart();
        let Some(surface) = &mut self.surface else { return };
        surface.is_stale = true;
        let gl = surface.gl.clone();
        match gl.isolated(|| cover_texture(&gl, self.cover.as_deref(), &self.palette)) {
            Ok(texture) => surface.disc.change_cover(texture),
            Err(error) => log::warn!("无法显示封面: {error}"),
        }
    }

    pub fn set_lyrics(&mut self, lyrics: &Lyrics, with_translation: bool) {
        self.verses.replace(Score::new(lyrics, with_translation));
    }

    /// 画出下一帧。没有显卡资源时只推进动画，返回空。
    pub fn draw(&mut self, frame: &Frame) -> Option<Layers> {
        self.step(frame);
        let surface = self.surface.as_mut()?;
        let level = self.level;
        surface.since_backdrop = surface.since_backdrop.saturating_add(frame.elapsed);
        surface.frames_since_backdrop += 1;
        let is_swapping = self.swap < SWAP;
        let is_due = level.backdrop_interval().is_some_and(|interval| {
            surface.since_backdrop >= interval && surface.frames_since_backdrop >= BACKDROP_SPACING
        });
        let gl = surface.gl.clone();
        let fade = between(self.swap, 0.0, COVER_FADE);
        let palettes = (&self.old_palette, &self.palette, fade);
        let result = gl.isolated(|| {
            if is_due || surface.is_stale || is_swapping && surface.frames_since_backdrop >= BACKDROP_SPACING {
                surface.backdrop.draw(&backdrop::Scene {
                    level,
                    time: self.time,
                    beat: self.beat,
                    old: &self.old_palette,
                    new: &self.palette,
                    swap: between(self.swap, 0.0, SWAP),
                });
                (surface.since_backdrop, surface.frames_since_backdrop) = (Duration::ZERO, 0);
                // 铺开结束后还要画一次最终的样子
                surface.is_stale = is_swapping;
            }
            surface.disc.draw(&disc::Scene {
                old: &self.old_palette,
                new: &self.palette,
                tint: fade,
                fade,
                pop: 1.0 - (between(self.swap, 0.0, SWAP / 1.6) * std::f32::consts::PI).sin() * 0.045,
                angle: self.angle,
                progress: frame.progress,
                beat: self.beat,
            });
            self.verses.draw(frame.lyric_position_ms, level, palettes)
        });
        if let Err(error) = result {
            log::warn!("无法绘制歌词: {error}");
        }
        if let Some(error) = gl.take_error() {
            log::warn!("显卡报告错误 {error:#x}");
        }
        if let Some(lower) = self.governor.record(frame.elapsed, level) {
            log::info!("画面不够流畅，等级由 {level:?} 降为 {lower:?}");
            self.level = lower;
            surface.is_stale = true;
        }
        Some(Layers {
            backdrop: layer(surface.backdrop.canvas.texture()),
            disc: layer(surface.disc.canvas.texture()),
            lyrics: self.verses.texture().filter(|_| self.verses.is_showing()).map(layer),
        })
    }

    fn step(&mut self, frame: &Frame) {
        let seconds = frame.elapsed.min(LONGEST_STEP).as_secs_f32();
        let playing = f32::from(u8::from(frame.is_playing));
        approach(&mut self.motion, playing, 4.0, seconds);
        self.time += seconds * (IDLE_SPEED + (1.0 - IDLE_SPEED) * self.motion);
        self.angle = (self.angle + seconds * DISC_SPEED * self.motion) % 360.0;
        self.swap += seconds;
        // 临界阻尼：只留起伏，不留突跳
        let pull = BEAT_RATE * BEAT_RATE * (frame.bass * self.motion - self.beat) - 2.0 * BEAT_RATE * self.beat_speed;
        self.beat_speed += pull * seconds;
        self.beat += self.beat_speed * seconds;
        self.verses.step(frame.lyric_position_ms, frame.progress, seconds);
    }
}

/// 没有封面时用配色画一张渐变。
fn cover_texture(gl: &Rc<Gl>, cover: Option<&Picture>, palette: &Palette) -> Result<Texture, VisualError> {
    if let Some(cover) = cover {
        return Texture::new(gl, cover.width(), cover.height(), Some(cover.pixels()));
    }
    const SIDE: u32 = 32;
    let pixels = (0..SIDE * SIDE).flat_map(|index| {
        let along = ((index % SIDE + index / SIDE) as f32 / (SIDE * 2 - 2) as f32).clamp(0.0, 1.0);
        let [red, green, blue] =
            crate::color::mix(palette.glow, palette.silk[1], along).map(|part| (part * 255.0) as u8);
        [red, green, blue, 255]
    });
    Texture::new(gl, SIDE, SIDE, Some(&pixels.collect::<Vec<_>>()))
}

fn layer(texture: &Texture) -> Layer {
    Layer { texture: texture.id(), width: texture.width, height: texture.height }
}
