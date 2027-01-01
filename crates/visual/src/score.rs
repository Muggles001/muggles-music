//! 歌词此刻应该怎样摆放。只计算目标位置，移动由 [`crate::sheet`] 完成。

use std::sync::Arc;

use lyrics::Lyrics;

use crate::{
    motion::between,
    typeset::{Verse, VerseShape},
};

/// 提前换行，让视线先到。
const EARLY_MS: u64 = 120;
/// 两句之间空出这么久才显示间奏。
const MIN_REST_MS: u64 = 3000;
/// 唱完后停留一会儿再进入间奏。
const LINGER_MS: u64 = 500;
pub(crate) const SMALL: f32 = 0.64;
/// 译文与原文的间距。
pub(crate) const TRANSLATION_GAP: f32 = 4.0;
/// 非当前句之间的空隙。
const GAP: f32 = 26.6;
const GAP_AFTER_ACTIVE: f32 = 26.0;
const GAP_BEFORE_ACTIVE: f32 = 42.6;
const REST_HEIGHT: f32 = 78.0;
const UPCOMING_OPACITY: [f32; 4] = [0.8, 0.56, 0.36, 0.2];
const PAST_OPACITY: [f32; 2] = [0.46, 0.2];
const UPCOMING_BLUR: [f32; 4] = [0.0, 1.2, 2.4, 3.6];
const PAST_BLUR: f32 = 1.6;

pub(crate) struct Score {
    pub verses: Arc<[Verse]>,
    /// 每句唱完的时间。
    ends: Vec<u64>,
    is_timed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Cue {
    Line(usize),
    /// 间奏或前奏，`next` 是接下来的一句。
    Rest {
        next: usize,
        progress: f32,
    },
    /// 没有时间的歌词，按播放进度滚动。
    Scroll(f32),
}

/// 一句歌词的目标样子。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Place {
    pub y: f32,
    pub scale: f32,
    pub opacity: f32,
    pub blur: f32,
    pub is_active: bool,
}

impl Score {
    /// 没有可显示的文字时为空。
    pub fn new(lyrics: &Lyrics, with_translation: bool) -> Option<Self> {
        let (mut verses, mut ends) = (Vec::new(), Vec::new());
        match lyrics {
            Lyrics::Empty => {}
            Lyrics::Plain(text) => {
                for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    verses.push(Verse { text: line.to_owned(), ..Verse::default() });
                    ends.push(0);
                }
            }
            Lyrics::Timed(timeline) => {
                for line in timeline.lines() {
                    ends.push(
                        line.words.last().map_or_else(|| line.start_ms + longest(&line.text), |word| word.end_ms),
                    );
                    let translation = if with_translation { line.translation.clone() } else { String::new() };
                    let (start_ms, text, words) = (line.start_ms, line.text.clone(), line.words.clone());
                    verses.push(Verse { start_ms, text, translation, words });
                }
            }
        }
        let is_timed = matches!(lyrics, Lyrics::Timed(_));
        (!verses.is_empty()).then(|| Self { verses: verses.into(), ends, is_timed })
    }

    /// `played` 是整首歌播放了多少，只用于没有时间的歌词。
    pub fn cue(&self, position_ms: u64, played: f32) -> Cue {
        if !self.is_timed {
            return Cue::Scroll(played);
        }
        let started = self.verses.partition_point(|verse| verse.start_ms <= position_ms + EARLY_MS);
        let silent_from = started.checked_sub(1).map_or(0, |line| self.ends[line].saturating_add(LINGER_MS));
        if let Some(next) = self.verses.get(started) {
            let until = next.start_ms.saturating_sub(EARLY_MS);
            if position_ms >= silent_from && until.saturating_sub(silent_from) + LINGER_MS > MIN_REST_MS {
                let progress = between(position_ms as f32, silent_from as f32, until as f32);
                return Cue::Rest { next: started, progress };
            }
        }
        Cue::Line(started.saturating_sub(1))
    }
}

/// 没有逐字时间时，估计一句最多唱多久，宁长勿短。
fn longest(text: &str) -> u64 {
    (text.chars().count() as u64 * 450).max(4000)
}

pub(crate) fn arrange(cue: Cue, shapes: &[VerseShape]) -> Vec<Place> {
    let small_step = |index: usize| shapes[index].main.height * SMALL + GAP;
    let mut places = vec![Place { scale: SMALL, ..Place::default() }; shapes.len()];
    if let Cue::Scroll(played) = cue {
        let total: f32 = (0..shapes.len()).map(small_step).sum();
        let mut y = -total * played;
        for (index, place) in places.iter_mut().enumerate() {
            (place.y, place.opacity) = (y, UPCOMING_OPACITY[0]);
            y += small_step(index);
        }
        return places;
    }
    let (first, is_rest) = match cue {
        Cue::Rest { next, .. } => (next, true),
        Cue::Line(line) => (line, false),
        Cue::Scroll(_) => (0, false),
    };
    let mut y = -GAP_BEFORE_ACTIVE;
    for (distance, index) in (0..first.min(shapes.len())).rev().enumerate() {
        y -= shapes[index].main.height * SMALL;
        places[index].y = y;
        places[index].opacity = PAST_OPACITY.get(distance).copied().unwrap_or(0.0);
        places[index].blur = PAST_BLUR * (distance + 1) as f32;
        y -= GAP;
    }
    let mut y = if is_rest { REST_HEIGHT } else { 0.0 };
    let mut upcoming = first;
    if !is_rest && let Some(shape) = shapes.get(first) {
        places[first] = Place { y: 0.0, scale: 1.0, opacity: 1.0, blur: 0.0, is_active: true };
        let translation = if shape.translation.height > 0.0 { TRANSLATION_GAP + shape.translation.height } else { 0.0 };
        y = shape.main.height + translation + GAP_AFTER_ACTIVE;
        upcoming += 1;
    }
    for (distance, index) in (upcoming..shapes.len()).enumerate() {
        places[index].y = y;
        places[index].opacity = UPCOMING_OPACITY.get(distance).copied().unwrap_or(0.0);
        places[index].blur = UPCOMING_BLUR.get(distance).copied().unwrap_or(UPCOMING_BLUR[3]);
        y += small_step(index);
    }
    places
}

#[cfg(test)]
mod tests {
    use lyrics::parse;
    use model::LyricText;

    use super::*;
    use crate::typeset::BlockShape;

    fn score(original: &str, word_timed: &str) -> Score {
        let text = LyricText { original: original.into(), word_timed: word_timed.into(), ..LyricText::default() };
        Score::new(&parse(&text), true).unwrap()
    }

    fn shapes(count: usize) -> Vec<VerseShape> {
        let main = BlockShape { width: 500.0, height: 96.0 };
        let translation = BlockShape { width: 300.0, height: 40.0 };
        vec![VerseShape { main, translation, cells: Vec::new() }; count]
    }

    #[test]
    fn lines_change_slightly_early() {
        let score = score("[00:01.00]一\n[00:03.00]二\n[00:05.00]三", "");
        assert_eq!(score.cue(1000, 0.0), Cue::Line(0));
        assert_eq!(score.cue(2870, 0.0), Cue::Line(0));
        assert_eq!(score.cue(2880, 0.0), Cue::Line(1));
        assert_eq!(score.cue(600_000, 0.0), Cue::Line(2));
    }

    #[test]
    fn long_gaps_become_rests_and_short_gaps_do_not() {
        let score = score("", "[00:08.00]<0,1000>一\n[00:10.00]<0,1000>二\n[00:20.00]<0,1000>三");
        assert!(matches!(score.cue(0, 0.0), Cue::Rest { next: 0, .. }));
        assert_eq!(score.cue(9600, 0.0), Cue::Line(0));
        assert_eq!(score.cue(11_400, 0.0), Cue::Line(1));
        let Cue::Rest { next: 2, progress } = score.cue(15_690, 0.0) else { panic!("没有间奏") };
        assert!((progress - 0.5).abs() < 0.01);
        assert_eq!(score.cue(19_880, 0.0), Cue::Line(2));
    }

    #[test]
    fn without_word_times_only_very_long_gaps_become_rests() {
        let score = score("[00:01.00]一二三\n[00:07.00]四五六\n[00:30.00]七", "");
        assert_eq!(score.cue(6500, 0.0), Cue::Line(0));
        assert_eq!(score.cue(11_000, 0.0), Cue::Line(1));
        assert!(matches!(score.cue(12_000, 0.0), Cue::Rest { next: 2, .. }));
    }

    #[test]
    fn the_active_line_makes_room_for_its_translation() {
        let places = arrange(Cue::Line(2), &shapes(8));
        let rounded: Vec<_> = places.iter().map(|place| place.y.round() as i32).collect();
        assert_eq!(rounded[..6], [-192, -104, 0, 166, 254, 342]);
        assert!(places[2].is_active && places[2].scale == 1.0 && places[1].blur == PAST_BLUR);
        assert_eq!(places[7].opacity, 0.0);
        let rest = arrange(Cue::Rest { next: 3, progress: 0.2 }, &shapes(8));
        assert!(rest.iter().all(|place| !place.is_active) && rest[3].y == 78.0 && rest[2].y < 0.0);
    }

    #[test]
    fn plain_lyrics_scroll_with_playback_and_highlight_nothing() {
        let score = Score::new(&Lyrics::Plain("一\n\n二\n三".into()), true).unwrap();
        assert_eq!((score.verses.len(), score.cue(9000, 0.5)), (3, Cue::Scroll(0.5)));
        let places = arrange(Cue::Scroll(1.0), &shapes(3));
        assert!(places.iter().all(|place| !place.is_active && place.y < 0.0));
    }

    #[test]
    fn nothing_to_show_without_text() {
        assert!(Score::new(&Lyrics::Empty, true).is_none());
        assert!(Score::new(&Lyrics::Plain(" \n ".into()), true).is_none());
    }
}
