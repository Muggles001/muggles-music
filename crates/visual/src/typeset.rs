//! 歌词排版：换行、测量每个字的位置，并画成可以直接上传的图片。
//!
//! 在单独的线程进行，首次读取系统字体需要几百毫秒。长度都以 1920×1080 的设计尺寸为单位。

use std::{
    borrow::Cow,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

use lyrics::Word;
use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontWeight, GenericFamily, Layout,
    LayoutContext, LineHeight, OverflowWrap, PositionedLayoutItem, StyleProperty,
};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    zeno::{Format, Vector},
};

/// 文字四周留出的空白，模糊和发光会超出文字本身。
pub(crate) const PADDING: f32 = 24.0;
const MAX_WIDTH: f32 = 840.0;
/// 依次尝试的字号，直到不超过两行。
const SIZES: [f32; 3] = [76.0, 64.0, 54.0];
const MAX_ROWS: usize = 2;
const ROW_HEIGHT: f32 = 96.0 / 76.0;
const TRANSLATION_SIZE: f32 = 30.0;
const TRANSLATION_ROW_HEIGHT: f32 = 4.0 / 3.0;
/// 系统只有一种粗细时，把笔画加粗字号的这么多倍。
const SYNTHETIC_BOLD: f32 = 0.022;
/// 图片后三个通道的模糊程度。前两档用于远近虚化，最后一档用于发光。
const BLURS: [f32; 3] = [1.8, 3.6, 9.0];

/// 一句歌词的文字和逐字时间。
#[derive(Clone, Debug, Default)]
pub(crate) struct Verse {
    pub start_ms: u64,
    pub text: String,
    pub translation: String,
    pub words: Vec<Word>,
}

/// 排版后的一句。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct VerseShape {
    pub main: BlockShape,
    /// 没有译文时高度为 0。
    pub translation: BlockShape,
    /// 按演唱顺序排列。没有逐字时间时每行一格。
    pub cells: Vec<Cell>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BlockShape {
    pub width: f32,
    pub height: f32,
}

/// 同一行内一起点亮的一段文字。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cell {
    /// 属于第几个词。没有逐字时间时为空。
    pub word: Option<usize>,
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    /// 占整个词的哪一部分。一个词被换行分开时有多格。
    pub share: Range<f32>,
}

/// 四个通道依次为清晰的文字和三档模糊，第一行在顶部。
pub(crate) struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub(crate) struct VersePaint {
    pub main: Bitmap,
    pub translation: Option<Bitmap>,
}

pub(crate) enum Done {
    /// 全部歌词的尺寸，顺序与歌词相同。
    Measured(Vec<VerseShape>),
    Painted(usize, VersePaint),
}

enum Job {
    Measure(Arc<[Verse]>),
    Paint(Arc<[Verse]>, usize),
}

/// 丢弃后线程自行结束。
pub(crate) struct Typesetter {
    jobs: mpsc::Sender<(u64, f32, Job)>,
    done: mpsc::Receiver<(u64, Done)>,
    /// 换歌后，之前排队的工作不再需要。
    current: Arc<AtomicU64>,
}

impl Typesetter {
    pub fn start() -> Option<Self> {
        let (jobs, inbox) = mpsc::channel::<(u64, f32, Job)>();
        let (outbox, done) = mpsc::channel();
        let current = Arc::new(AtomicU64::new(0));
        let latest = current.clone();
        let work = move || {
            let mut writer = Writer::new();
            for (song, scale, job) in inbox {
                if song != latest.load(Ordering::Relaxed) {
                    continue;
                }
                let result = match job {
                    Job::Measure(verses) => Done::Measured(verses.iter().map(|verse| writer.measure(verse)).collect()),
                    Job::Paint(verses, index) => match verses.get(index) {
                        Some(verse) => Done::Painted(index, writer.paint(verse, scale)),
                        None => continue,
                    },
                };
                if outbox.send((song, result)).is_err() {
                    return;
                }
            }
        };
        match thread::Builder::new().name("lyrics-typeset".into()).spawn(work) {
            Ok(_) => Some(Self { jobs, done, current }),
            Err(error) => {
                log::error!("无法排版歌词: {error}");
                None
            }
        }
    }

    /// 开始处理另一首歌的歌词。
    pub fn measure(&self, verses: Arc<[Verse]>) {
        let song = self.current.fetch_add(1, Ordering::Relaxed) + 1;
        self.send(song, 1.0, Job::Measure(verses));
    }

    /// `scale` 是每个设计单位对应的像素数。
    pub fn paint(&self, verses: Arc<[Verse]>, index: usize, scale: f32) {
        self.send(self.current.load(Ordering::Relaxed), scale, Job::Paint(verses, index));
    }

    /// 取出一件完成的工作，不等待。
    pub fn poll(&self) -> Option<Done> {
        let current = self.current.load(Ordering::Relaxed);
        self.done.try_iter().find(|(song, _)| *song == current).map(|(_, done)| done)
    }

    fn send(&self, song: u64, scale: f32, job: Job) {
        if self.jobs.send((song, scale, job)).is_err() {
            log::error!("歌词排版线程已退出");
        }
    }
}

struct Writer {
    fonts: FontContext,
    layouts: LayoutContext<()>,
    glyphs: ScaleContext,
}

impl Writer {
    fn new() -> Self {
        Self { fonts: FontContext::new(), layouts: LayoutContext::new(), glyphs: ScaleContext::new() }
    }

    fn measure(&mut self, verse: &Verse) -> VerseShape {
        let layout = self.main_layout(&verse.text, 1.0);
        let translation = match verse.translation.as_str() {
            "" => BlockShape::default(),
            text => shape(&self.translation_layout(text, 1.0)),
        };
        VerseShape { main: shape(&layout), translation, cells: cells(&layout, &verse.words) }
    }

    fn paint(&mut self, verse: &Verse, scale: f32) -> VersePaint {
        let layout = self.main_layout(&verse.text, scale);
        let main = self.draw(&layout, scale);
        let translation = (!verse.translation.is_empty()).then(|| {
            let layout = self.translation_layout(&verse.translation, scale);
            self.draw(&layout, scale)
        });
        VersePaint { main, translation }
    }

    fn main_layout(&mut self, text: &str, scale: f32) -> Layout<()> {
        let mut layout = Layout::new();
        for size in SIZES {
            layout = self.layout(text, size, ROW_HEIGHT, 700.0, scale);
            if layout.len() <= MAX_ROWS {
                break;
            }
        }
        layout
    }

    fn translation_layout(&mut self, text: &str, scale: f32) -> Layout<()> {
        self.layout(text, TRANSLATION_SIZE, TRANSLATION_ROW_HEIGHT, 500.0, scale)
    }

    fn layout(&mut self, text: &str, size: f32, row_height: f32, weight: f32, scale: f32) -> Layout<()> {
        // 不同大小的字体微调后宽度略有差异，按设计尺寸排版再放大，换行位置才不会随分辨率变化
        let mut builder = self.layouts.ranged_builder(&mut self.fonts, text, scale, false);
        // Android 8 和 9 的系统字体表不完整，自动选择字体会找不到中文
        let families = ["Noto Sans CJK SC", "Noto Sans SC", "PingFang SC"].map(FontFamilyName::named);
        let families = [&families[..], &[GenericFamily::SansSerif.into(), GenericFamily::Emoji.into()]].concat();
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(families))));
        builder.push_default(StyleProperty::FontSize(size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(weight)));
        builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(row_height)));
        builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
        let mut layout = builder.build(text);
        layout.break_all_lines(Some(MAX_WIDTH * scale));
        layout.align(Alignment::Start, AlignmentOptions::default());
        layout
    }

    fn draw(&mut self, layout: &Layout<()>, scale: f32) -> Bitmap {
        let padding = (PADDING * scale).round();
        let width = (layout.width() + padding * 2.0).ceil().max(1.0) as usize;
        let height = (layout.height() + padding * 2.0).ceil().max(1.0) as usize;
        let mut sharp = vec![0.0_f32; width * height];
        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else { continue };
                let run = glyph_run.run();
                let font = run.font();
                let Some(font) = FontRef::from_index(font.data.as_ref(), font.index as usize) else { continue };
                let mut scaler = self
                    .glyphs
                    .builder(font)
                    .size(run.font_size())
                    .normalized_coords(run.normalized_coords().iter().map(|part| part.to_bits()))
                    .build();
                let embolden = if run.synthesis().embolden() { run.font_size() * SYNTHETIC_BOLD } else { 0.0 };
                for glyph in glyph_run.positioned_glyphs() {
                    let (x, y) = (glyph.x + padding, glyph.y + padding);
                    let sources = [Source::ColorBitmap(StrikeWith::BestFit), Source::ColorOutline(0), Source::Outline];
                    let image = Render::new(&sources)
                        .format(Format::Alpha)
                        .offset(Vector::new(x.fract(), 0.0))
                        .embolden(embolden)
                        .render(&mut scaler, glyph.id as u16);
                    let Some(image) = image else { continue };
                    // 彩色表情只取形状，与文字同色
                    let stride = if image.content == Content::Mask { 1 } else { 4 };
                    let left = x.floor() as i32 + image.placement.left;
                    let top = y.round() as i32 - image.placement.top;
                    for (index, pixel) in image.data.chunks_exact(stride).enumerate() {
                        let column = left + (index as u32 % image.placement.width) as i32;
                        let row = top + (index as u32 / image.placement.width) as i32;
                        if (0..width as i32).contains(&column) && (0..height as i32).contains(&row) {
                            let covered = &mut sharp[row as usize * width + column as usize];
                            *covered = covered.max(f32::from(pixel[stride - 1]));
                        }
                    }
                }
            }
        }
        let blurred = BLURS.map(|radius| blur(&sharp, width, radius * scale));
        let channels = sharp.iter().zip(&blurred[0]).zip(&blurred[1]).zip(&blurred[2]);
        let pixels = channels.flat_map(|(((sharp, near), far), glow)| [sharp, near, far, glow].map(|part| *part as u8));
        Bitmap { width: width as u32, height: height as u32, pixels: pixels.collect() }
    }
}

fn shape(layout: &Layout<()>) -> BlockShape {
    BlockShape { width: layout.width(), height: layout.height() }
}

/// 找出每个词在各行中的左右边界。
fn cells(layout: &Layout<()>, words: &[Word]) -> Vec<Cell> {
    let mut cells: Vec<Cell> = Vec::new();
    for line in layout.lines() {
        let metrics = line.metrics();
        let (top, bottom) = (metrics.block_min_coord, metrics.block_max_coord);
        let mut x = metrics.offset;
        let first_in_row = cells.len();
        for cluster in line.runs().flat_map(|run| run.visual_clusters().collect::<Vec<_>>()) {
            let (left, right) = (x, x + cluster.advance());
            x = right;
            let start = cluster.text_range().start;
            let word = words.iter().position(|word| word.range.contains(&start));
            match cells[first_in_row..].last_mut() {
                // 不属于任何词的空格和标点跟随前一个词
                Some(cell) if word.is_none() || cell.word == word => cell.right = right,
                _ => cells.push(Cell { word, left, right, top, bottom, share: 0.0..1.0 }),
            }
        }
    }
    for word in 0..words.len() {
        let width = |cell: &Cell| if cell.word == Some(word) { cell.right - cell.left } else { 0.0 };
        let total: f32 = cells.iter().map(width).sum();
        let mut done = 0.0;
        for cell in cells.iter_mut().filter(|cell| cell.word == Some(word)) {
            let end = done + cell.right - cell.left;
            cell.share = if total > 0.0 { done / total..end / total } else { 0.0..1.0 };
            done = end;
        }
    }
    cells
}

/// 三次均值模糊，结果接近标准差为 `deviation` 的高斯模糊。
fn blur(source: &[f32], width: usize, deviation: f32) -> Vec<f32> {
    const PASSES: usize = 3;
    let radius = ((deviation * deviation * 12.0 / PASSES as f32 + 1.0).sqrt() - 1.0) / 2.0;
    let height = source.len() / width;
    let mut current = source.to_vec();
    let mut line = Vec::new();
    for _ in 0..PASSES {
        for row in current.chunks_exact_mut(width) {
            line.clear();
            line.extend_from_slice(row);
            box_blur(&line, radius, |index, value| row[index] = value);
        }
        for column in 0..width {
            line.clear();
            line.extend((0..height).map(|row| current[row * width + column]));
            box_blur(&line, radius, |index, value| current[index * width + column] = value);
        }
    }
    current
}

/// 求每个位置左右各 `radius` 范围内的平均值，半径可以不是整数。范围以外按 0 计算。
fn box_blur(source: &[f32], radius: f32, mut write: impl FnMut(usize, f32)) {
    let whole = radius.floor() as usize;
    let edge = radius.fract();
    let at = |index: Option<usize>| index.and_then(|index| source.get(index)).copied().unwrap_or(0.0);
    let mut sum: f32 = source.iter().take(whole).sum();
    for index in 0..source.len() {
        sum += at(Some(index + whole));
        let edges = at(index.checked_sub(whole + 1)) + at(Some(index + whole + 1));
        write(index, (sum + edges * edge) / (radius * 2.0 + 1.0));
        sum -= at(index.checked_sub(whole));
    }
}

#[cfg(test)]
mod tests {
    use lyrics::{Lyrics, parse};
    use model::LyricText;

    use super::*;

    fn verse(word_timed: &str) -> Verse {
        let original = word_timed.to_owned();
        let Lyrics::Timed(timeline) = parse(&LyricText { word_timed: original, ..LyricText::default() }) else {
            panic!("没有时间");
        };
        let line = timeline.lines()[0].clone();
        Verse { start_ms: line.start_ms, text: line.text, translation: line.translation, words: line.words }
    }

    #[test]
    fn every_word_gets_its_place_in_order() {
        let verse = verse("[00:01.00]<0,300>Hello <300,400>big <700,500>world");
        let shape = Writer::new().measure(&verse);
        assert_eq!(shape.cells.iter().map(|cell| cell.word).collect::<Vec<_>>(), [Some(0), Some(1), Some(2)]);
        assert!(shape.cells.windows(2).all(|pair| (pair[0].right - pair[1].left).abs() < 0.01));
        assert!(shape.cells.iter().all(|cell| cell.share == (0.0..1.0) && cell.right > cell.left));
        assert_eq!((shape.main.height, shape.translation.height), (96.0, 0.0));
    }

    #[test]
    fn a_word_split_by_wrapping_keeps_its_progress_continuous() {
        let text = "Somebody once told me the world was gonna roll me again and again";
        let shape = Writer::new().measure(&verse(&format!("[00:01.00]<0,3000>{text}")));
        assert!(shape.cells.len() > 1 && shape.main.width <= MAX_WIDTH);
        assert!(
            shape.cells.windows(2).all(|pair| pair[0].share.end == pair[1].share.start && pair[0].top < pair[1].top)
        );
        assert_eq!((shape.cells[0].share.start, shape.cells.last().unwrap().share.end), (0.0, 1.0));
    }

    #[test]
    fn a_line_without_word_times_is_one_cell_per_row() {
        let verse = Verse { start_ms: 0, text: "一二三".into(), translation: "译".into(), words: Vec::new() };
        let shape = Writer::new().measure(&verse);
        assert_eq!(shape.cells.len(), 1);
        assert!(shape.cells[0].word.is_none() && shape.translation.height == 40.0);
    }

    #[test]
    fn blurring_spreads_light_without_losing_it() {
        let (width, height) = (61, 61);
        let mut source = vec![0.0; width * height];
        source[30 * width + 30] = 1000.0;
        let blurred = blur(&source, width, 3.6);
        assert!((blurred.iter().sum::<f32>() - 1000.0).abs() < 1.0);
        let spread: f32 =
            (0..blurred.len()).map(|index| (index % width) as f32 - 30.0).zip(&blurred).map(|(x, v)| x * x * v).sum();
        assert!(((spread / 1000.0).sqrt() - 3.6).abs() < 0.1);
    }

    #[test]
    fn painting_has_all_four_sharpness_steps() {
        let verse = Verse { start_ms: 0, text: "Hi".into(), translation: String::new(), words: Vec::new() };
        let paint = Writer::new().paint(&verse, 0.5);
        let peak = |channel: usize| paint.main.pixels.iter().skip(channel).step_by(4).copied().max().unwrap();
        assert!(peak(0) > 240 && peak(0) > peak(1) && peak(1) > peak(2) && peak(2) > peak(3) && peak(3) > 0);
        assert!(paint.translation.is_none());
    }
}
