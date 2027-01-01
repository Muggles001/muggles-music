#![allow(clippy::unwrap_used, clippy::panic)]

use lyrics::{Line, Lyrics, Timeline, parse};
use model::LyricText;

fn from_json(raw: &str) -> Lyrics {
    parse(&LyricText::from_json(&serde_json::from_str(raw).unwrap()))
}

fn timed(lyric: &LyricText) -> Timeline {
    match parse(lyric) {
        Lyrics::Timed(timeline) => timeline,
        other => panic!("没有时间轴: {other:?}"),
    }
}

fn original(original: &str) -> LyricText {
    LyricText { original: original.into(), ..LyricText::default() }
}

fn translated(text: &str, translation: &str) -> LyricText {
    LyricText { translation: translation.into(), ..original(text) }
}

fn word_timed(text: &str, word_timed: &str) -> LyricText {
    LyricText { word_timed: word_timed.into(), ..original(text) }
}

fn lines(lyric: &LyricText) -> Vec<(u64, String, String)> {
    timed(lyric).lines().iter().map(|line| (line.start_ms, line.text.clone(), line.translation.clone())).collect()
}

fn texts(lyric: &LyricText) -> Vec<String> {
    timed(lyric).lines().iter().map(|line| line.text.clone()).collect()
}

/// 每个词的文字、开始和结束时间。
fn words(line: &Line) -> Vec<(&str, u64, u64)> {
    line.words.iter().map(|word| (&line.text[word.range.clone()], word.start_ms, word.end_ms)).collect()
}

fn row(start_ms: u64, text: &str, translation: &str) -> (u64, String, String) {
    (start_ms, text.into(), translation.into())
}

#[test]
fn the_first_part_with_text_is_used() {
    let text = |raw: &str| match from_json(raw) {
        Lyrics::Timed(timeline) => timeline.lines()[0].text.clone(),
        other => panic!("没有时间轴: {other:?}"),
    };
    assert_eq!(text(r#"{"lrc":"[00:01.00]第一句"}"#), "第一句");
    assert_eq!(text(r#"{"klyric":"[00:02.00]<-20,300>你<300,-10>好"}"#), "你好");
    assert_eq!(text(r#"{"lyric":" ","rlyric":"[00:01]yi","tlyric":"[00:01]Translated"}"#), "yi");
    assert_eq!(text(r#"{"tlyric":"[00:03.00]Translated"}"#), "Translated");
}

#[test]
fn credits_and_millisecond_lines_can_be_mixed() {
    let lyric = original(
        "[00:00.00]作词：某某\n[00:01.20]编曲：某某\n[15440,3530]<0,300>第<300,300>一<600,300>句\n\
         [19000,2800]<0,300>第<300,300>二<600,300>句",
    );
    assert_eq!(
        lines(&lyric),
        [row(0, "作词：某某", ""), row(1200, "编曲：某某", ""), row(15440, "第一句", ""), row(19000, "第二句", "")]
    );
}

#[test]
fn lines_are_sorted_and_repeated_ones_expanded() {
    let lyric = original("[00:05.50]后一句\r\n[00:01.2][00:03.250]重复句");
    assert_eq!(lines(&lyric), [row(1200, "重复句", ""), row(3250, "重复句", ""), row(5500, "后一句", "")]);
}

#[test]
fn a_positive_offset_moves_lyrics_earlier() {
    assert_eq!(lines(&original("[offset:500]\n[00:02.00]提前")), [row(1500, "提前", "")]);
    assert_eq!(lines(&original("[Offset:-500]\n[00:02.00]延后")), [row(2500, "延后", "")]);
    assert_eq!(lines(&original("[offset:+9000]\n[2000,100]不早于零")), [row(0, "不早于零", "")]);
    assert_eq!(lines(&original("[offset:x]\n[00:02.00]无效")), [row(2000, "无效", "")]);
}

#[test]
fn byte_order_mark_and_leading_spaces_are_accepted() {
    let timeline = timed(&original("\u{feff}  [15440,3530]<0,300> 带<300,300>空<600,300>格 "));
    assert_eq!(words(&timeline.lines()[0]), [("带", 15440, 15740), ("空", 15740, 16040), ("格", 16040, 16340)]);
}

#[test]
fn malformed_lines_are_skipped() {
    let lyric = original("[ti:歌名]\n[00:xx]坏\n[1000:00]坏\n[00:01.]坏\n[1,x]坏\n[00:02.00]\n没有时间\n[00:03.00]好");
    assert_eq!(lines(&lyric), [row(3000, "好", "")]);
}

#[test]
fn text_without_any_time_stays_plain_and_blank_text_is_empty() {
    assert_eq!(parse(&original("第一行\n第二行\n")), Lyrics::Plain("第一行\n第二行".into()));
    assert_eq!(parse(&original("  \n")), Lyrics::Empty);
}

#[test]
fn translations_join_the_nearby_line() {
    let lyric = translated("[00:10.00]How are you\n[00:14.00]I am fine", "[00:10.35]你好吗\n[00:14.20]我很好");
    assert_eq!(lines(&lyric), [row(10000, "How are you", "你好吗"), row(14000, "I am fine", "我很好")]);
}

#[test]
fn identical_or_distant_translations_are_left_out() {
    assert_eq!(lines(&translated("[00:10.00]同一句", "[00:10.00]同一句")), [row(10000, "同一句", "")]);
    assert_eq!(lines(&translated("[00:10.00]A", "[00:10.00]//")), [row(10000, "A", "")]);
    assert_eq!(lines(&translated("[00:10.00]A", "[00:11.201]甲")), [row(10000, "A", "")]);
    assert_eq!(lines(&translated("[00:10.00]A", "[00:11.200]甲")), [row(10000, "A", "甲")]);
}

#[test]
fn a_lone_translation_goes_to_the_closest_line() {
    let lyric = translated("[00:10.00]A\n[00:11.00]B", "[00:11.10]乙");
    assert_eq!(lines(&lyric), [row(10000, "A", ""), row(11000, "B", "乙")]);
}

#[test]
fn more_complete_word_timed_lyrics_replace_credits() {
    let lyric = word_timed(
        "[00:00]作词：某某\n[00:01]编曲：某某",
        "[0,1000]<0,200>第<200,200>一<400,200>句\n[3000,1000]<0,200>第<200,200>二<400,200>句\n\
         [6000,1000]<0,200>第<200,200>三<400,200>句",
    );
    assert_eq!(texts(&lyric), ["第一句", "第二句", "第三句"]);
    assert_eq!(words(&timed(&lyric).lines()[1])[2], ("句", 3400, 3600));
}

#[test]
fn word_times_are_added_to_lines_with_the_same_text() {
    let lyric = LyricText {
        translation: "[00:10.00]你好".into(),
        ..word_timed(
            "[00:01.00]作曲：某某\n[00:10.00]Hello  world\n[00:20.00]另一句\n[00:30.00]Hello world",
            "[00:12.00]<0,300>Hello <300,400>world\n[00:20.00]<0,300>不同\n[00:30.00]没有逐字时间",
        )
    };
    let timeline = timed(&lyric);
    let [credit, hello, other, again] = timeline.lines() else { panic!("句数不对") };
    assert_eq!((hello.start_ms, &*hello.text, &*hello.translation), (12000, "Hello world", "你好"));
    assert_eq!(words(hello), [("Hello ", 12000, 12300), ("world", 12300, 12700)]);
    assert!([credit, other, again].iter().all(|line| line.words.is_empty()));
    assert_eq!(other.text, "另一句");
}

#[test]
fn only_complete_word_tags_are_removed() {
    let timeline = timed(&original("[1000,900]<0,100,0>I <100,200,0><3<300,-5,0> U <x,1>"));
    assert_eq!(timeline.lines()[0].text, "I <3 U <x,1>");
    assert_eq!(words(&timeline.lines()[0]), [("I ", 1000, 1100), ("<3", 1100, 1300), (" U <x,1>", 1300, 1300)]);
}

#[test]
fn the_active_line_is_the_last_one_started() {
    let timeline = timed(&original("[00:01]一\n[00:02]二\n[00:02]三\n[00:04]四"));
    let active = [0, 999, 1000, 1999, 2000, 3999, 4000, u64::MAX].map(|position| timeline.at(position));
    assert_eq!(active, [None, None, Some(0), Some(0), Some(2), Some(2), Some(3), Some(3)]);
}

#[test]
fn words_fill_gradually_and_hold_between_words() {
    let timeline = timed(&original("[1000,900]<0,200>一<400,200>二<600,0>三"));
    let line = &timeline.lines()[0];
    let sung = [999, 1000, 1100, 1300, 1500, 1600, 9000].map(|position| line.word_at(position));
    assert_eq!(
        sung,
        [None, Some((0, 0.0)), Some((0, 0.5)), Some((0, 1.0)), Some((1, 0.5)), Some((2, 1.0)), Some((2, 1.0))]
    );
    assert_eq!(timed(&original("[00:01]一")).lines()[0].word_at(5000), None);
}
