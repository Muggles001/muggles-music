//! 把歌词原文变成时间轴：每句的时间、译文和逐字时间。
//!
//! 唯一入口是 [`parse`]。不联网，也不保存任何内容。
#![forbid(unsafe_code)]

mod merge;
mod text;
mod timeline;

use model::LyricText;

pub use timeline::{Line, Timeline, Word};

/// 解析后的歌词。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Lyrics {
    #[default]
    Empty,
    /// 有文字但没有时间，只能整篇显示。
    Plain(String),
    Timed(Timeline),
}

/// 合并各部分歌词。逐字歌词比普通歌词完整时以它为准，否则只取其中的逐字时间。
pub fn parse(lyric: &LyricText) -> Lyrics {
    let parts = [&lyric.original, &lyric.word_timed, &lyric.romanization, &lyric.translation];
    let Some(primary) = parts.into_iter().find(|part| !part.trim().is_empty()) else { return Lyrics::Empty };

    let word_timed = text::parse(&lyric.word_timed);
    let mut lines = text::parse(primary);
    let is_word_timed = word_timed.len() > lines.len();
    if is_word_timed {
        lines.clone_from(&word_timed);
    }
    if lines.is_empty() {
        return Lyrics::Plain(primary.trim().to_owned());
    }
    // 译文按普通歌词的时间提供，要在改用逐字歌词的时间之前对应
    merge::add_translation(&mut lines, text::parse(&lyric.translation));
    if !is_word_timed {
        merge::add_words(&mut lines, word_timed);
    }
    Lyrics::Timed(Timeline::new(lines))
}
