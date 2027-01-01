//! 判断其他平台搜到的歌曲是不是同一首。

use model::Song;

const MIN_SCORE: i32 = 85;

/// 最可信的一首；都不够可信时返回 `None`。分数相同时取靠前的。
pub(super) fn best_match<'a>(original: &Song, candidates: &'a [Song]) -> Option<&'a Song> {
    let mut best: Option<(i32, &Song)> = None;
    for candidate in candidates {
        if let Some(score) = score(original, candidate)
            && best.is_none_or(|(highest, _)| score > highest)
        {
            best = Some((score, candidate));
        }
    }
    best.filter(|(score, _)| *score >= MIN_SCORE).map(|(_, song)| song)
}

/// 搜索其他平台用的关键词。
pub(super) fn search_keyword(song: &Song) -> String {
    let (name, singer) = (song.name().unwrap_or_default(), song.singer().unwrap_or_default());
    format!("{} {}", name.trim(), singer.trim()).trim().to_owned()
}

fn score(original: &Song, candidate: &Song) -> Option<i32> {
    candidate.platform()?;
    candidate.songmid().filter(|id| !id.trim().is_empty())?;
    let title = |song: &Song| song.name().map(|name| normalize(&name)).filter(|name| !name.is_empty());
    let mut score = match similarity(&title(original)?, &title(candidate)?)? {
        Similarity::Equal => 100,
        Similarity::Contained => 72,
    };
    let (singer, other) = (primary_singer(original), primary_singer(candidate));
    if !singer.is_empty() && !other.is_empty() {
        score += match similarity(&singer, &other)? {
            Similarity::Equal => 30,
            Similarity::Contained => 18,
        };
    }
    if let (Some(seconds), Some(other)) = (duration_seconds(original), duration_seconds(candidate)) {
        score += match seconds.abs_diff(other) {
            0..=3 => 20,
            4..=8 => 10,
            9..=20 => 0,
            _ => -35,
        };
    }
    Some(score)
}

enum Similarity {
    Equal,
    Contained,
}

fn similarity(a: &str, b: &str) -> Option<Similarity> {
    if a == b {
        Some(Similarity::Equal)
    } else if a.contains(b) || b.contains(a) {
        Some(Similarity::Contained)
    } else {
        None
    }
}

fn normalize(text: &str) -> String {
    text.to_lowercase().chars().filter(|character| character.is_alphanumeric()).collect()
}

fn primary_singer(song: &Song) -> String {
    let singer = song.singer().unwrap_or_default();
    let is_separator =
        |character: char| matches!(character, '、' | ',' | '，' | '/' | '&') || character.is_whitespace();
    normalize(singer.trim().split(is_separator).next().unwrap_or_default())
}

/// 时长写作 `分:秒` 或秒数，无法识别或为 0 时返回 `None`。
pub(crate) fn duration_seconds(song: &Song) -> Option<u32> {
    let text = song.duration_text()?;
    let seconds = match text.trim().split_once(':') {
        Some((minutes, seconds)) => minutes.parse::<u32>().ok()?.checked_mul(60)?.checked_add(seconds.parse().ok()?)?,
        None => text.trim().parse().ok()?,
    };
    (seconds > 0).then_some(seconds)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn song(name: &str, singer: &str, interval: &str, source: &str, id: &str) -> Song {
        serde_json::from_value(serde_json::json!({
            "name": name, "singer": singer, "interval": interval, "source": source, "songmid": id
        }))
        .unwrap()
    }

    #[test]
    fn title_singer_and_duration_pick_the_right_song() {
        let original = song("山谷里的灯", "纸船乐队", "04:12", "wy", "1");
        let found = [
            song("山谷里的灯", "另一位歌手", "04:12", "kw", "2"),
            song("山谷里的灯 (Live)", "纸船乐队", "05:40", "kw", "3"),
            song("山谷里的灯", "纸船乐队、阿树", "04:10", "kw", "4"),
        ];
        assert_eq!(best_match(&original, &found), Some(&found[2]));
    }

    #[test]
    fn a_different_recording_is_rejected() {
        let original = song("同名歌曲", "歌手甲", "03:10", "wy", "1");
        assert_eq!(best_match(&original, &[song("同名歌曲 Live", "歌手乙", "05:40", "tx", "2")]), None);
        // 标题只是包含且时长相差很大：72 + 30 - 35
        assert_eq!(best_match(&original, &[song("同名歌曲 Live", "歌手甲", "05:40", "tx", "2")]), None);
        assert_eq!(best_match(&original, &[song("同名歌曲", "歌手甲", "03:10", "tx", "")]), None);
    }

    #[test]
    fn equal_scores_keep_the_first_result() {
        let original = song("Paper Boat", "Someone", "200", "wy", "1");
        let found =
            [song("paper boat", "someone", "03:20", "kw", "2"), song("Paper-Boat", "Someone", "03:20", "kw", "3")];
        assert_eq!(best_match(&original, &found), Some(&found[0]));
    }

    #[test]
    fn missing_singer_or_duration_is_not_held_against_a_match() {
        let original = song("山谷里的灯", "", "", "wy", "1");
        let found = [song("山谷里的灯", "纸船乐队", "04:12", "kw", "2")];
        assert_eq!(best_match(&original, &found), Some(&found[0]));
        assert_eq!(search_keyword(&original), "山谷里的灯");
        assert_eq!(search_keyword(&found[0]), "山谷里的灯 纸船乐队");
    }
}
