use std::ops::Range;

/// 一句歌词。
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Line {
    pub start_ms: u64,
    pub text: String,
    /// 没有译文，或译文与原文相同时为空。
    pub translation: String,
    /// 按演唱顺序排列，没有逐字时间时为空。
    pub words: Vec<Word>,
}

/// 一起唱出的一个字或几个字。
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Word {
    /// 在 [`Line::text`] 中的字节范围。
    pub range: Range<usize>,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Line {
    /// 正在唱的是第几个词，以及这个词唱完的比例。没有逐字时间或还没开始唱时为空，
    /// 两个词之间停顿时停在前一个词的末尾。
    pub fn word_at(&self, position_ms: u64) -> Option<(usize, f32)> {
        let index = self.words.iter().rposition(|word| word.start_ms <= position_ms)?;
        let Word { start_ms, end_ms, .. } = self.words[index];
        let is_finished = position_ms >= end_ms;
        let sung = if is_finished { 1.0 } else { (position_ms - start_ms) as f32 / (end_ms - start_ms) as f32 };
        Some((index, sung))
    }
}

/// 按时间排列的歌词，至少有一句。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timeline {
    lines: Vec<Line>,
}

impl Timeline {
    pub(crate) fn new(lines: Vec<Line>) -> Self {
        Self { lines }
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// 正在唱的是第几句。第一句开始前为空，同时开始的几句取最后一句。
    pub fn at(&self, position_ms: u64) -> Option<usize> {
        self.lines.partition_point(|line| line.start_ms <= position_ms).checked_sub(1)
    }
}
