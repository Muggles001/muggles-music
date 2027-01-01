//! 把分开提供的译文和逐字时间对应到原文的每一句。

use crate::Line;

/// 译文与原文的时间最多相差这么多。
const TRANSLATION_TOLERANCE_MS: u64 = 1200;
/// 文字相同时不容易配错，可以相差更多。
const WORDS_TOLERANCE_MS: u64 = 3000;

/// 每句译文只用一次，时间最接近的优先。
pub(crate) fn add_translation(lines: &mut [Line], mut translations: Vec<Line>) {
    for (line, translation) in pair(lines, &translations, TRANSLATION_TOLERANCE_MS, |_, _| true) {
        let text = std::mem::take(&mut translations[translation].text);
        // QQ 音乐用 `//` 表示这一句没有译文
        if text != lines[line].text && text != "//" {
            lines[line].translation = text;
        }
    }
}

/// 只对应文字相同的句子，避免填色落在别的字上。逐字歌词的时间更准，行首也以它为准。
pub(crate) fn add_words(lines: &mut [Line], mut word_timed: Vec<Line>) {
    let is_same = |line: &Line, other: &Line| !other.words.is_empty() && letters(line).eq(letters(other));
    for (line, other) in pair(lines, &word_timed, WORDS_TOLERANCE_MS, is_same) {
        // 空格可能不同，连同文字一起换掉，字节范围才对得上
        lines[line].text = std::mem::take(&mut word_timed[other].text);
        lines[line].words = std::mem::take(&mut word_timed[other].words);
        lines[line].start_ms = word_timed[other].start_ms;
    }
    lines.sort_by_key(|line| line.start_ms);
}

fn letters(line: &Line) -> impl Iterator<Item = char> {
    line.text.chars().filter(|letter| !letter.is_whitespace())
}

/// 两边都按时间排序。返回一一对应的序号，时间越接近越先配对。
fn pair(
    lines: &[Line],
    others: &[Line],
    tolerance_ms: u64,
    can_pair: impl Fn(&Line, &Line) -> bool,
) -> Vec<(usize, usize)> {
    let mut candidates = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let first = others.partition_point(|other| other.start_ms + tolerance_ms < line.start_ms);
        let nearby = others[first..].iter().take_while(|other| other.start_ms <= line.start_ms + tolerance_ms);
        for (other_index, other) in (first..).zip(nearby) {
            if can_pair(line, other) {
                candidates.push((line.start_ms.abs_diff(other.start_ms), index, other_index));
            }
        }
    }
    candidates.sort_by_key(|(distance, ..)| *distance);

    let (mut used_lines, mut used_others) = (vec![false; lines.len()], vec![false; others.len()]);
    candidates.retain(|(_, line, other)| {
        let is_free = !used_lines[*line] && !used_others[*other];
        if is_free {
            (used_lines[*line], used_others[*other]) = (true, true);
        }
        is_free
    });
    candidates.into_iter().map(|(_, line, other)| (line, other)).collect()
}
