use serde_json::Value;

use crate::json::{Object, scalar};

/// 一首歌的歌词原文，没有的部分为空字符串。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricText {
    pub original: String,
    pub translation: String,
    pub romanization: String,
    /// LX 格式的逐字歌词。
    pub word_timed: String,
}

impl LyricText {
    pub fn from_json(raw: &serde_json::Map<String, Value>) -> Self {
        let first = |raw: &Object, keys: &[&str]| {
            keys.iter()
                .filter_map(|key| scalar(raw, key))
                .find(|text| !text.is_empty())
                .unwrap_or_default()
                .into_owned()
        };
        Self {
            original: first(raw, &["lyric", "lrc"]),
            translation: first(raw, &["tlyric"]),
            romanization: first(raw, &["rlyric"]),
            word_timed: first(raw, &["lxlyric", "klyric"]),
        }
    }
}
