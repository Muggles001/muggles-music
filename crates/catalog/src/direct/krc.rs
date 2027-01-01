//! 酷狗的逐字歌词格式：压缩后再逐字节异或的文本，译文和音译放在 `language` 标签里。

use std::io::Read;

use flate2::read::ZlibDecoder;
use model::LyricText;
use serde_json::Value;

use crate::read::{base64_text, items, number, scalar};

const KEY: [u8; 16] = [64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105];
const MAX_BYTES: u64 = 1024 * 1024;

pub(super) fn read(content: &[u8]) -> Option<LyricText> {
    let packed: Vec<u8> = content.strip_prefix(b"krc1")?.iter().zip(KEY.iter().cycle()).map(|(a, b)| a ^ b).collect();
    let mut word_timed = String::new();
    ZlibDecoder::new(&*packed).take(MAX_BYTES).read_to_string(&mut word_timed).ok()?;

    let tag = |name: &str| word_timed.lines().find_map(|line| line.strip_prefix(name)?.strip_suffix(']'));
    let languages: Value =
        tag("[language:").and_then(|encoded| serde_json::from_str(&base64_text(encoded)).ok()).unwrap_or_default();
    let offset = tag("[offset:").unwrap_or("0");
    let starts: Vec<&str> = word_timed.lines().filter_map(line_start).collect();
    // 每种语言按顺序给出各行的文字，没有时间
    let language = |kind: i64| {
        let found = items(&languages["content"]).iter().find(|language| number(language, &["type"]) == kind);
        let Some(language) = found else { return String::new() };
        let lines = starts.iter().zip(items(&language["lyricContent"])).map(|(start, pieces)| {
            let text: String = items(pieces).iter().map(scalar).collect();
            format!("[{start},0]{text}\n")
        });
        format!("[offset:{offset}]\n{}", lines.collect::<String>())
    };
    Some(LyricText { original: String::new(), translation: language(1), romanization: language(0), word_timed })
}

fn line_start(line: &str) -> Option<&str> {
    let start = line.strip_prefix('[')?.split_once(',')?.0;
    start.bytes().all(|byte| byte.is_ascii_digit()).then_some(start)
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::Write;

    use flate2::{Compression, write::ZlibEncoder};

    use super::*;

    pub(crate) fn pack(text: &str) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        let packed = encoder.finish().unwrap();
        b"krc1".iter().copied().chain(packed.iter().zip(KEY.iter().cycle()).map(|(a, b)| a ^ b)).collect()
    }

    #[test]
    fn translations_take_the_times_of_the_original_lines() {
        // {"content":[{"type":0,"lyricContent":[["yi ","er"],["san"]]},{"type":1,"lyricContent":[[" "],["译"]]}]}
        let languages = "eyJjb250ZW50IjpbeyJ0eXBlIjowLCJseXJpY0NvbnRlbnQiOltbInlpICIsImVyIl0sWyJzYW4iXV19LHsidHlwZSI6MSwibHlyaWNDb250ZW50IjpbWyIgIl0sWyLor5EiXV19XX0=";
        let text = format!(
            "\u{feff}[ti:歌]\r\n[language:{languages}]\r\n[offset:5]\r\n[10,20]<0,10,0>一<10,10,0>二\r\n[30,5]<0,5,0>三\r\n"
        );
        let lyric = read(&pack(&text)).unwrap();
        assert_eq!(lyric.word_timed, text);
        assert_eq!(lyric.translation, "[offset:5]\n[10,0] \n[30,0]译\n");
        assert_eq!(lyric.romanization, "[offset:5]\n[10,0]yi er\n[30,0]san\n");
    }

    #[test]
    fn lyrics_without_other_languages_are_still_read() {
        let lyric = read(&pack("[10,20]<0,10,0>一")).unwrap();
        assert_eq!(lyric, LyricText { word_timed: "[10,20]<0,10,0>一".into(), ..LyricText::default() });
    }

    #[test]
    fn other_formats_and_damaged_content_are_refused() {
        assert_eq!(read("[00:01]歌".as_bytes()), None);
        assert_eq!(read(b"krc1damaged"), None);
    }
}
