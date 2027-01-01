//! 读取一份歌词原文。支持 `[分:秒.毫秒]` 和 `[开始毫秒,时长]` 两种行，
//! 行内可以带 `<距行首毫秒,时长>` 的逐字时间。

use crate::{Line, Word};

/// 按时间排序；没有时间或没有文字的行会被去掉。
pub(crate) fn parse(raw: &str) -> Vec<Line> {
    let offset_ms = offset(raw);
    let mut lines = Vec::new();
    for raw in raw.lines() {
        let raw = raw.trim_start_matches('\u{feff}');
        let (starts, content) = match clock_tags(raw) {
            (starts, content) if !starts.is_empty() => (starts, content),
            _ => match millisecond_tag(raw) {
                Some((start, content)) => (vec![start], content),
                None => continue,
            },
        };
        for start in starts {
            // 正的 offset 让歌词提前出现，与 LX 网页播放器一致
            let start_ms = start.saturating_sub(offset_ms).max(0) as u64;
            let (text, words) = words(content, start_ms);
            if !text.is_empty() {
                lines.push(Line { start_ms, text, translation: String::new(), words });
            }
        }
    }
    lines.sort_by_key(|line| line.start_ms);
    lines
}

fn offset(raw: &str) -> i64 {
    const TAG: &str = "[offset:";
    raw.match_indices('[')
        .filter(|(at, _)| raw.get(*at..at + TAG.len()).is_some_and(|tag| tag.eq_ignore_ascii_case(TAG)))
        .find_map(|(at, _)| raw[at + TAG.len()..].split_once(']')?.0.parse().ok())
        .unwrap_or(0)
}

/// 行内所有时间标签，以及最后一个标签之后的内容。
fn clock_tags(raw: &str) -> (Vec<i64>, &str) {
    let mut starts = Vec::new();
    let mut content = raw;
    for (at, _) in raw.match_indices('[') {
        if let Some((tag, rest)) = raw[at + 1..].split_once(']')
            && let Some(start) = clock(tag)
        {
            starts.push(start);
            content = rest;
        }
    }
    (starts, content)
}

fn clock(tag: &str) -> Option<i64> {
    let (minutes, rest) = tag.split_once(':')?;
    let (seconds, fraction) = rest.split_once(['.', ':']).unwrap_or((rest, "0"));
    let fraction = number(fraction, 3)? * 10_i64.pow(3 - fraction.len() as u32);
    Some((number(minutes, 3)? * 60 + number(seconds, 2)?) * 1000 + fraction)
}

fn number(digits: &str, max_length: usize) -> Option<i64> {
    let is_number = digits.len() <= max_length && digits.bytes().all(|byte| byte.is_ascii_digit());
    is_number.then(|| digits.parse().ok())?
}

fn millisecond_tag(raw: &str) -> Option<(i64, &str)> {
    let (tag, content) = raw.trim_start().strip_prefix('[')?.split_once(']')?;
    let (start, duration) = tag.split_once(',')?;
    duration.parse::<u64>().ok()?;
    Some((start.parse().ok()?, content))
}

/// 去掉逐字标签，返回文字和每个词的时间。
fn words(content: &str, line_start_ms: u64) -> (String, Vec<Word>) {
    let mut text = String::with_capacity(content.len());
    let mut words: Vec<Word> = Vec::new();
    let mut rest = content.trim_start();
    while let Some(at) = rest.find('<') {
        push(&mut text, &mut words, &rest[..at]);
        rest = &rest[at..];
        match word_tag(rest) {
            Some((offset, duration, after)) => {
                let start_ms = line_start_ms.saturating_add_signed(offset);
                let end_ms = start_ms.saturating_add(duration);
                words.push(Word { range: text.len()..text.len(), start_ms, end_ms });
                rest = after;
            }
            None => {
                push(&mut text, &mut words, "<");
                rest = &rest[1..];
            }
        }
    }
    push(&mut text, &mut words, rest);

    let leading = text.len() - text.trim_start().len();
    let text = text.trim().to_owned();
    for word in &mut words {
        let clip = |at: usize| at.saturating_sub(leading).min(text.len());
        word.range = clip(word.range.start)..clip(word.range.end);
    }
    words.retain(|word| !word.range.is_empty());
    words.sort_by_key(|word| word.start_ms);
    (text, words)
}

fn push(text: &mut String, words: &mut [Word], piece: &str) {
    text.push_str(piece);
    if let Some(word) = words.last_mut() {
        word.range.end = text.len();
    }
}

/// `<开始,时长>`，有的来源还带第三个数字。负的时长按 0 处理。
fn word_tag(raw: &str) -> Option<(i64, u64, &str)> {
    let (tag, after) = raw.strip_prefix('<')?.split_once('>')?;
    let mut numbers = tag.splitn(3, ',').map(|number| number.parse::<i64>().ok());
    let (offset, duration) = (numbers.next()??, numbers.next()??);
    if numbers.next().is_some_and(|third| third.is_none()) {
        return None;
    }
    Some((offset, duration.max(0) as u64, after))
}
