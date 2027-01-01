//! 一首歌的歌词正在怎样移动：每句的位置、大小和明暗，以及要画出的形状。

use crate::{
    motion::{Feel, Spring, approach, between, ease_in_out, ease_out, lerp, smooth},
    score::{Cue, Place, Score, TRANSLATION_GAP, arrange},
    typeset::{Cell, PADDING, VerseShape},
};

const MOVE: Feel = Feel { stiffness: 90.0, damping: 15.0, mass: 0.9 };
const GROW: Feel = Feel { stiffness: 100.0, damping: 25.0, mass: 2.0 };
/// 各句依次出发，间隔逐渐缩短。
const STAGGER: f32 = 0.05;
const STAGGER_SHRINK: f32 = 1.05;
/// 缩放时保持不动的高度，为第一行的中线。
const PIVOT: f32 = 48.0;
/// 高于此位置的句子看不见。
const TOP: f32 = -260.0;
const LIFT: f32 = 5.0;
/// 换行处的分界比行高多出的比例。
const DESCENT: f32 = 0.07;
/// 比这更长的字会放大并发光。
const LONG_NOTE: f32 = 1.0;
/// 没有逐字时间时，整句点亮所需的时间。
const LINE_LIGHT: f32 = 0.35;
/// 逐字填充的渐变宽度，相对于字宽。
const FILL_WIDTH: f32 = 0.9;
/// 填充位置为此值时是普通颜色，既没唱到也没变淡。
pub(crate) const PLAIN_FILL: f32 = FILL_WIDTH / 2.0;
const DOT: f32 = 20.0;
const DOT_STEP: f32 = 38.0;
const DOT_TOP: f32 = 28.0;

/// 画布中的一个矩形。数组依次为左、上、右、下；成对的数值依次为左边缘和右边缘。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Piece {
    pub place: [f32; 4],
    /// 在图片中的位置，以设计尺寸为单位，含四周留白。
    pub source: [f32; 4],
    /// 0 为已唱的颜色，[`PLAIN_FILL`] 为普通颜色，[`FILL_WIDTH`] 为未唱。
    pub fill: [f32; 2],
    pub opacity: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
struct Row {
    y: Spring,
    scale: Spring,
    opacity: f32,
    blur: f32,
    /// 0 为普通句，1 为当前句。
    heat: f32,
    translation: f32,
    wait: f32,
}

/// 一句歌词要画的全部内容。
#[derive(Default)]
pub(crate) struct Drawing {
    pub glow: Vec<Piece>,
    pub text: Vec<Piece>,
    pub translation: Vec<Piece>,
    pub blur: f32,
}

pub(crate) struct Sheet {
    pub score: Score,
    shapes: Vec<VerseShape>,
    places: Vec<Place>,
    rows: Vec<Row>,
    cue: Option<Cue>,
    /// 整张歌词的不透明度。
    pub opacity: f32,
    seconds: f32,
}

impl Sheet {
    pub fn new(score: Score) -> Self {
        let (shapes, places, rows) = (Vec::new(), Vec::new(), Vec::new());
        Self { score, shapes, places, rows, cue: None, opacity: 0.0, seconds: 0.0 }
    }

    /// 排版完成，之后才有内容可画。
    pub fn set_shapes(&mut self, shapes: Vec<VerseShape>) {
        self.shapes = shapes;
        self.cue = None;
        self.rows.clear();
    }

    pub fn step(&mut self, position_ms: u64, played: f32, seconds: f32) {
        if self.shapes.is_empty() {
            return;
        }
        self.seconds += seconds;
        let cue = self.score.cue(position_ms, played);
        // 间奏的进度一直在变，但各句的位置不变
        let has_moved = match (self.cue, cue) {
            (Some(Cue::Rest { next: old, .. }), Cue::Rest { next: new, .. }) => old != new,
            (old, new) => old != Some(new),
        };
        self.cue = Some(cue);
        if has_moved {
            self.places = arrange(cue, &self.shapes);
            if self.rows.is_empty() {
                self.rows = self.places.iter().map(Row::settled).collect();
            } else if !matches!(cue, Cue::Scroll(_)) {
                self.stagger();
            }
        }
        for (row, place) in self.rows.iter_mut().zip(&self.places) {
            row.step(place, seconds);
        }
    }

    /// 让各句从上到下依次出发。
    fn stagger(&mut self) {
        let (mut wait, mut gap) = (0.0, STAGGER);
        for (row, place) in self.rows.iter_mut().zip(&self.places) {
            row.wait = wait;
            if place.y > TOP {
                wait += gap;
                if place.y >= 0.0 {
                    gap /= STAGGER_SHRINK;
                }
            }
        }
    }

    /// 即将或正在显示的句子，当前句在前。
    pub fn visible(&self) -> Vec<usize> {
        let is_seen = |index: &usize| {
            self.places[*index].opacity > 0.0 || self.rows.get(*index).is_some_and(|row| row.opacity > 0.01)
        };
        let mut visible: Vec<_> = (0..self.places.len()).filter(is_seen).collect();
        visible.sort_by(|first, second| self.places[*second].opacity.total_cmp(&self.places[*first].opacity));
        visible
    }

    pub fn draw(&self, index: usize, position_ms: u64) -> Drawing {
        let (Some(row), Some(shape)) = (self.rows.get(index), self.shapes.get(index)) else {
            return Drawing::default();
        };
        let opacity = row.opacity * self.opacity;
        let mut drawing = Drawing { blur: row.blur, ..Drawing::default() };
        if opacity < 0.01 {
            return drawing;
        }
        if row.heat > 0.01 {
            for (number, cell) in shape.cells.iter().enumerate() {
                self.draw_cell(index, number, cell, position_ms, opacity, &mut drawing);
            }
        } else {
            let source = [-PADDING, -PADDING, shape.main.width + PADDING, shape.main.height + PADDING];
            drawing.text.push(row.piece(source, [PLAIN_FILL; 2], [opacity; 2]));
        }
        if row.translation > 0.01 && shape.translation.height > 0.0 {
            let source = [-PADDING, -PADDING, shape.translation.width + PADDING, shape.translation.height + PADDING];
            let mut piece = row.piece(source, [0.0; 2], [opacity * row.translation; 2]);
            let down = shape.main.height + TRANSLATION_GAP - 10.0 * (1.0 - row.translation);
            (piece.place[1], piece.place[3]) =
                (piece.place[1] + down * row.scale.value, piece.place[3] + down * row.scale.value);
            drawing.translation.push(piece);
        }
        drawing
    }

    fn draw_cell(
        &self,
        index: usize,
        number: usize,
        cell: &Cell,
        position_ms: u64,
        opacity: f32,
        drawing: &mut Drawing,
    ) {
        let (row, shape, verse) = (&self.rows[index], &self.shapes[index], &self.score.verses[index]);
        let since = |start_ms: u64| (position_ms as f32 - start_ms as f32) / 1000.0;
        let (mut fill, lift, glow) = match cell.word.and_then(|word| verse.words.get(word)) {
            Some(word) => {
                let elapsed = since(word.start_ms);
                let length = (word.end_ms.saturating_sub(word.start_ms) as f32 / 1000.0).max(0.01);
                let front =
                    between(elapsed / length, cell.share.start, cell.share.end) * (1.0 + FILL_WIDTH) - FILL_WIDTH;
                let glow = if length > LONG_NOTE {
                    (std::f32::consts::PI * between(elapsed, 0.0, length + 0.35)).sin()
                } else {
                    0.0
                };
                ([-front, 1.0 - front], smooth(elapsed / length.max(0.5)), glow)
            }
            None => ([FILL_WIDTH * (1.0 - between(since(verse.start_ms), 0.0, LINE_LIGHT)); 2], 0.0, 0.0),
        };
        fill = fill.map(|fill| lerp(PLAIN_FILL, fill, row.heat));
        // 每行两端和上下边缘带上留白，超出字格的笔画和模糊才不会被切掉
        let is_first = number == 0 || shape.cells[number - 1].top != cell.top;
        let is_last = shape.cells.get(number + 1).is_none_or(|next| next.top != cell.top);
        let pad = |is_edge: bool| if is_edge { PADDING } else { 0.0 };
        // 字母的下半部分会伸出行外，两行要从下一行文字上方的空白处分开
        let cut = (cell.bottom - cell.top) * DESCENT;
        let source = [
            cell.left - pad(is_first),
            if cell.top <= 0.5 { cell.top - PADDING } else { cell.top + cut },
            cell.right + pad(is_last),
            if cell.bottom >= shape.main.height - 0.5 { cell.bottom + PADDING } else { cell.bottom + cut },
        ];
        let width = (cell.right - cell.left).max(1.0);
        let slope = (fill[1] - fill[0]) / width;
        let padded = [fill[0] - slope * pad(is_first), fill[1] + slope * pad(is_last)];
        let center = [(cell.left + cell.right) / 2.0, (cell.top + cell.bottom) / 2.0];
        let change = |piece: Piece| {
            let (size, up) = (1.0 + glow * 0.07 * row.heat, LIFT * lift * row.heat * row.scale.value);
            let [x, y] = row.at(center);
            let [left, top, right, bottom] = piece.place;
            let place = [
                x + (left - x) * size,
                y + (top - y) * size - up,
                x + (right - x) * size,
                y + (bottom - y) * size - up,
            ];
            Piece { place, ..piece }
        };
        drawing.text.push(change(row.piece(source, padded, [opacity; 2])));
        if glow * row.heat > 0.01 {
            let bright = opacity * glow * row.heat;
            let (top, bottom) = (cell.top - PADDING, cell.bottom + PADDING);
            let around = [
                ([cell.left - PADDING, top, cell.left, bottom], [0.0, bright]),
                ([cell.left, top, cell.right, bottom], [bright, bright]),
                ([cell.right, top, cell.right + PADDING, bottom], [bright, 0.0]),
            ];
            drawing.glow.extend(around.map(|(source, opacity)| change(row.piece(source, [0.0; 2], opacity))));
        }
    }

    /// 间奏的三个圆点，依次点亮并轻轻起伏。
    pub fn dots(&self) -> Vec<Piece> {
        let Some(Cue::Rest { progress, .. }) = self.cue else { return Vec::new() };
        let size = ease_out(between(progress, 0.0, 0.14)) * (1.0 - ease_in_out(between(progress, 0.9, 1.0)));
        let size = size * (1.0 + (self.seconds * 2.4).sin() * 0.06);
        let middle = DOT_TOP + DOT / 2.0;
        (0..3)
            .map(|index| {
                let start = 0.08 + index as f32 * 0.27;
                let opacity = self.opacity * size.min(1.0) * (0.25 + 0.75 * between(progress, start, start + 0.24));
                let left = index as f32 * DOT_STEP * size;
                let half = DOT / 2.0 * size;
                Piece {
                    place: [left, middle - half, left + half * 2.0, middle + half],
                    source: [0.0, 0.0, 1.0, 1.0],
                    fill: [0.0; 2],
                    opacity: [opacity; 2],
                }
            })
            .collect()
    }
}

impl Row {
    fn settled(place: &Place) -> Self {
        let heat = f32::from(u8::from(place.is_active));
        let (y, scale) = (Spring::at(place.y), Spring::at(place.scale));
        Self { y, scale, opacity: place.opacity, blur: place.blur, heat, translation: heat, wait: 0.0 }
    }

    fn step(&mut self, place: &Place, seconds: f32) {
        let heat = f32::from(u8::from(place.is_active));
        approach(&mut self.opacity, place.opacity, 7.0, seconds);
        approach(&mut self.blur, place.blur, 7.0, seconds);
        approach(&mut self.heat, heat, 9.0, seconds);
        // 译文出现得比原文慢，消失得比原文快
        approach(&mut self.translation, heat, if place.is_active { 5.0 } else { 14.0 }, seconds);
        let moving = (seconds - self.wait).max(0.0);
        self.wait = (self.wait - seconds).max(0.0);
        if moving > 0.0 {
            self.y.step(place.y, MOVE, moving);
            self.scale.step(place.scale, GROW, moving);
        }
    }

    /// 句内的一点在画布中的位置。
    fn at(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [x * self.scale.value, self.y.value + PIVOT + (y - PIVOT) * self.scale.value]
    }

    fn piece(&self, source: [f32; 4], fill: [f32; 2], opacity: [f32; 2]) -> Piece {
        let [left, top] = self.at([source[0], source[1]]);
        let [right, bottom] = self.at([source[2], source[3]]);
        Piece { place: [left, top, right, bottom], source: source.map(|edge| edge + PADDING), fill, opacity }
    }
}

#[cfg(test)]
mod tests {
    use lyrics::parse;
    use model::LyricText;

    use super::*;
    use crate::typeset::BlockShape;

    /// 每句四个字，每字一秒，最后一字两秒。
    fn sheet(lines: usize) -> Sheet {
        let word_timed = (0..lines)
            .map(|line| format!("[00:{:02}.00]<0,1000>一<1000,1000>二<2000,1000>三<3000,2000>四\n", line * 5))
            .collect();
        let text = LyricText { word_timed, ..LyricText::default() };
        let mut sheet = Sheet::new(Score::new(&parse(&text), true).unwrap());
        let cell = |word: usize| Cell {
            word: Some(word),
            left: word as f32 * 76.0,
            right: (word + 1) as f32 * 76.0,
            top: 0.0,
            bottom: 96.0,
            share: 0.0..1.0,
        };
        let shape = VerseShape {
            main: BlockShape { width: 304.0, height: 96.0 },
            translation: BlockShape { width: 200.0, height: 40.0 },
            cells: (0..4).map(cell).collect(),
        };
        sheet.set_shapes(vec![shape; lines]);
        sheet.opacity = 1.0;
        sheet
    }

    #[test]
    fn nothing_is_drawn_before_typesetting() {
        let text = LyricText { original: "[00:01.00]一".into(), ..LyricText::default() };
        let mut sheet = Sheet::new(Score::new(&parse(&text), true).unwrap());
        sheet.step(1000, 0.0, 0.016);
        assert!(sheet.visible().is_empty() && sheet.draw(0, 1000).text.is_empty());
    }

    #[test]
    fn the_fill_passes_through_words_in_order() {
        let mut sheet = sheet(3);
        sheet.step(1500, 0.0, 0.016);
        let text = sheet.draw(0, 1500).text;
        assert_eq!(text.len(), 4);
        // 唱完的字全部是已唱颜色，没唱到的全部变淡
        assert!(text[0].fill.iter().all(|fill| *fill <= 0.01));
        assert!(text[1].fill[0] < FILL_WIDTH && text[1].fill[1] > 0.0);
        assert!(text[2].fill.iter().all(|fill| *fill >= FILL_WIDTH - 0.01));
        // 唱过的字升起
        assert!(text[0].place[1] < text[2].place[1]);
    }

    #[test]
    fn only_long_notes_glow() {
        let mut sheet = sheet(3);
        sheet.step(1500, 0.0, 0.016);
        assert!(sheet.draw(0, 1500).glow.is_empty());
        assert_eq!(sheet.draw(0, 4000).glow.len(), 3);
    }

    #[test]
    fn neighbouring_words_do_not_overlap_in_the_picture() {
        let mut sheet = sheet(3);
        sheet.step(1500, 0.0, 0.016);
        let text = sheet.draw(0, 1500).text;
        assert!(text.windows(2).all(|pair| pair[0].source[2] == pair[1].source[0]));
        assert_eq!((text[0].source[0], text[3].source[2]), (0.0, 304.0 + PADDING * 2.0));
    }

    #[test]
    fn wrapped_rows_meet_below_the_descenders_of_the_upper_row() {
        let mut sheet = sheet(1);
        let mut shape = sheet.shapes[0].clone();
        shape.main.height = 192.0;
        for cell in &mut shape.cells[2..] {
            (cell.left, cell.right) = (cell.left - 152.0, cell.right - 152.0);
            (cell.top, cell.bottom) = (96.0, 192.0);
        }
        sheet.set_shapes(vec![shape]);
        sheet.step(1500, 0.0, 0.016);
        let text = sheet.draw(0, 1500).text;
        assert!(text[1].source[3] > 96.0 + PADDING + 5.0 && text[1].source[3] == text[2].source[1]);
        assert_eq!((text[0].source[1], text[3].source[3]), (0.0, 192.0 + PADDING * 2.0));
    }

    #[test]
    fn lines_start_moving_one_after_another_and_then_settle() {
        let mut sheet = sheet(6);
        sheet.step(1000, 0.0, 0.016);
        let before: Vec<_> = sheet.rows.iter().map(|row| row.y.value).collect();
        for _ in 0..6 {
            sheet.step(5000, 0.0, 0.016);
        }
        let moved: Vec<_> = sheet.rows.iter().zip(&before).map(|(row, before)| before - row.y.value).collect();
        assert!(moved[0] > moved[1] && moved[1] > moved[3] && moved[4] == 0.0, "{moved:?}");
        for _ in 0..180 {
            sheet.step(5000, 0.0, 0.016);
        }
        assert!((sheet.rows[1].y.value).abs() < 0.5 && (sheet.rows[1].scale.value - 1.0).abs() < 0.01);
        assert!(sheet.rows[1].heat > 0.99 && sheet.rows[0].heat < 0.01);
        assert_eq!(sheet.visible()[0], 1);
    }

    #[test]
    fn rests_show_three_dots_that_light_up_in_turn() {
        let text = LyricText { word_timed: "[00:10.00]<0,1000>一".into(), ..LyricText::default() };
        let mut sheet = Sheet::new(Score::new(&parse(&text), true).unwrap());
        sheet.set_shapes(vec![VerseShape::default()]);
        sheet.opacity = 1.0;
        sheet.step(5000, 0.0, 0.016);
        let dots = sheet.dots();
        assert!(dots.len() == 3 && dots[0].opacity[0] > dots[1].opacity[0] && dots[1].opacity[0] > dots[2].opacity[0]);
        sheet.step(10_200, 0.0, 0.016);
        assert!(sheet.dots().is_empty());
    }
}
