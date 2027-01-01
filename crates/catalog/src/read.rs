//! 读取各平台返回的 JSON。字段缺失或类型不对时按空值处理，一首歌有问题不影响整页。

use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use serde_json::{Map, Value, json};
use url::form_urlencoded;

use model::{MusicPlatform, Playlist, Song};

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// 按顺序取第一个非空字段，数字也转为文本。
pub(crate) fn text(object: &Value, names: &[&str]) -> String {
    names.iter().map(|name| scalar(&object[*name])).find(|text| !text.is_empty()).unwrap_or_default()
}

pub(crate) fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// 按顺序取第一个能读成整数的字段，都没有时为 0。
pub(crate) fn number(object: &Value, names: &[&str]) -> i64 {
    names
        .iter()
        .find_map(|name| match &object[*name] {
            Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|number| number as i64)),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        })
        .unwrap_or(0)
}

pub(crate) fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(crate) fn or(text: String, fallback: &str) -> String {
    if text.is_empty() { fallback.to_owned() } else { text }
}

/// 列表中每一项的 `name`，用顿号连接。
pub(crate) fn names(list: &Value) -> String {
    let names: Vec<String> =
        items(list).iter().map(|item| text(item, &["name"])).filter(|name| !name.is_empty()).collect();
    names.join("、")
}

/// 去掉平台混在文字里的 HTML 标记和转义。
pub(crate) fn plain(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(['<', '&']) {
        output.push_str(&rest[..index]);
        rest = &rest[index..];
        let taken = if rest.starts_with('<') { tag(rest) } else { entity(rest) };
        let (replacement, length) = taken.unwrap_or((rest.chars().next(), 1));
        output.extend(replacement);
        rest = &rest[length..];
    }
    output.push_str(rest);
    output
}

fn tag(text: &str) -> Option<(Option<char>, usize)> {
    let end = text.find('>')?;
    let name = text[1..end].trim_start_matches('/');
    name.starts_with(|first: char| first.is_ascii_alphabetic()).then_some(())?;
    let is_line_break = name.get(..2).is_some_and(|name| name.eq_ignore_ascii_case("br"));
    Some((is_line_break.then_some('\n'), end + 1))
}

fn entity(text: &str) -> Option<(Option<char>, usize)> {
    let end = text.find(';').filter(|end| *end <= 10)?;
    let replacement = match &text[1..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        name => {
            let code = name.strip_prefix('#')?;
            let code = match code.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => code.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((Some(replacement), end + 1))
}

/// 各平台都接受 `%20`，统一使用它表示空格。
pub(crate) fn encode(text: &str) -> String {
    form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>().replace('+', "%20")
}

pub(crate) fn query(pairs: &[(&str, &str)]) -> String {
    let pairs: Vec<String> = pairs.iter().map(|(name, value)| format!("{name}={}", encode(value))).collect();
    pairs.join("&")
}

/// Base64 内容无效时返回空内容。
pub(crate) fn base64(text: &str) -> Vec<u8> {
    let compact: String = text.split_ascii_whitespace().collect();
    BASE64.decode(compact).unwrap_or_default()
}

pub(crate) fn base64_text(text: &str) -> String {
    String::from_utf8_lossy(&base64(text)).into_owned()
}

pub(crate) fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

/// `03:45` 或 `1:03:45` 对应的秒数。
pub(crate) fn seconds(duration: &str) -> i64 {
    duration
        .split(':')
        .fold(0_i64, |total, part| total.saturating_mul(60).saturating_add(part.trim().parse().unwrap_or(0)))
}

/// 去掉平台前缀等包装，只留下平台内的编号。
pub(crate) fn bare_id(id: &str) -> &str {
    id.rsplit_once("__").map_or(id, |(_, id)| id).trim_start_matches("id_")
}

/// 按 LX 的字段名组装一首歌，使音源脚本和旧版数据都能识别。
pub(crate) struct SongFields {
    raw: Map<String, Value>,
    qualities: Vec<Value>,
    details: Map<String, Value>,
}

impl SongFields {
    pub fn new(platform: MusicPlatform, id: &str, name: String, singer: String) -> Self {
        let mut fields = Self { raw: Map::new(), qualities: Vec::new(), details: Map::new() };
        fields.set("source", platform.code());
        fields.set("songmid", id);
        fields.set("id", id);
        fields.set("name", or(name, "未知歌曲"));
        fields.set("singer", singer);
        fields
    }

    pub fn set(&mut self, name: &str, value: impl Into<Value>) {
        self.raw.insert(name.to_owned(), value.into());
    }

    /// 同一音质只保留第一次给出的。
    pub fn quality(&mut self, code: &str, size: &str, hash: &str) {
        if self.details.contains_key(code) {
            return;
        }
        let mut detail = Map::from_iter([("size".to_owned(), Value::from(size))]);
        if !hash.is_empty() {
            detail.insert("hash".to_owned(), Value::from(hash));
        }
        let mut item = Map::from_iter([("type".to_owned(), Value::from(code))]);
        item.extend(detail.clone());
        self.qualities.push(Value::Object(item));
        self.details.insert(code.to_owned(), Value::Object(detail));
    }

    pub fn quality_of_size(&mut self, code: &str, bytes: i64, hash: &str) {
        if bytes > 0 {
            self.quality(code, &size(bytes), hash);
        }
    }

    pub fn has_quality(&self) -> bool {
        !self.qualities.is_empty()
    }

    pub fn finish(mut self) -> Song {
        let (qualities, details) = (std::mem::take(&mut self.qualities), std::mem::take(&mut self.details));
        self.set("types", qualities);
        self.set("_types", details);
        Song::from_json(self.raw)
    }
}

pub(crate) fn size(bytes: i64) -> String {
    if bytes > 0 { format!("{:.2} MB", bytes as f64 / 1_048_576.0) } else { String::new() }
}

/// 逐首转换，去掉没有编号和重复的歌曲。
pub(crate) fn songs<'a>(raw: impl IntoIterator<Item = &'a Value>, map: impl Fn(&Value) -> Song) -> Vec<Song> {
    let mut seen = std::collections::HashSet::new();
    let songs = raw.into_iter().filter(|item| item.is_object()).map(map);
    songs.filter(|song| song.songmid().is_some_and(|id| !id.is_empty() && seen.insert(id.into_owned()))).collect()
}

/// 歌单的简介信息，列表页和详情页共用。
pub(crate) struct PlaylistFields {
    pub platform: MusicPlatform,
    pub id: String,
    pub name: String,
    pub cover: String,
    pub description: String,
    pub creator: String,
    pub song_count: i64,
    pub play_count: Value,
}

impl PlaylistFields {
    /// 列表页没有歌曲，`songs` 为 `None`；没有编号的歌单返回 `None`。
    pub fn finish(self, songs: Option<Vec<Song>>) -> Option<Playlist> {
        if self.id.is_empty() {
            return None;
        }
        let raw = json!({
            "id": self.id,
            "source": self.platform.code(),
            "name": self.name,
            "img": self.cover,
            "desc": self.description,
            "author": self.creator,
            "total": self.song_count,
            "playCount": self.play_count,
        });
        let Value::Object(raw) = raw else { return None };
        let mut playlist = Playlist::from_json(raw)?;
        playlist.songs = songs;
        Some(playlist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_loses_markup_but_keeps_ordinary_symbols() {
        assert_eq!(plain("<em>A</em> &amp; B&#39;s &quot;C&quot;"), "A & B's \"C\"");
        assert_eq!(plain("一<br/>二&#x4e09;"), "一\n二三");
        assert_eq!(plain("3 < 5 & 6 > 2 &unknown; I <3 U"), "3 < 5 & 6 > 2 &unknown; I <3 U");
        assert_eq!(plain("结尾&"), "结尾&");
    }

    #[test]
    fn reads_numbers_written_as_text() {
        let raw = json!({ "a": "", "b": "12", "c": 3.9, "d": null });
        assert_eq!((number(&raw, &["a", "b"]), number(&raw, &["c"]), number(&raw, &["d", "x"])), (12, 3, 0));
        assert_eq!(text(&raw, &["a", "d", "b"]), "12");
    }

    #[test]
    fn ids_lose_their_wrapping() {
        assert_eq!(
            (bare_id("kw__93"), bare_id("id_7"), bare_id("digest-8__42"), bare_id("42")),
            ("93", "7", "42", "42")
        );
    }

    #[test]
    fn durations_go_both_ways() {
        assert_eq!((duration(225), duration(-1), duration(6000)), ("03:45".into(), "00:00".into(), "100:00".into()));
        assert_eq!((seconds("03:45"), seconds("1:00:01"), seconds("")), (225, 3601, 0));
    }
}
