use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Song,
    json::{Object, child, first_text, scalar},
    library::optional_objects,
};

/// 一个歌单。除歌曲外的字段原样保留。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    /// `None` 表示来源没有给出歌曲，与空歌单不同。
    #[serde(rename = "list", default, deserialize_with = "optional_objects", skip_serializing_if = "Option::is_none")]
    pub songs: Option<Vec<Song>>,
    #[serde(flatten)]
    raw: Object,
}

impl Playlist {
    pub fn new(id: &str, name: &str) -> Self {
        let mut raw = Object::new();
        raw.insert("id".to_owned(), Value::from(id));
        raw.insert("name".to_owned(), Value::from(name));
        Self { songs: Some(Vec::new()), raw }
    }

    /// 由来源给出的 JSON 建立，歌曲列表格式不对时返回 `None`。
    pub fn from_json(raw: serde_json::Map<String, Value>) -> Option<Self> {
        serde_json::from_value(Value::Object(raw)).ok()
    }

    pub fn id(&self) -> Option<Cow<'_, str>> {
        scalar(&self.raw, "id")
    }

    pub fn name(&self) -> Option<Cow<'_, str>> {
        self.info("name").or_else(|| scalar(&self.raw, "name"))
    }

    pub fn set_name(&mut self, name: &str) {
        self.raw.insert("name".to_owned(), Value::from(name));
        if let Some(info) = self.raw.get_mut("info").and_then(Value::as_object_mut) {
            info.remove("name");
        }
    }

    pub fn source(&self) -> Option<Cow<'_, str>> {
        scalar(&self.raw, "source")
    }

    pub fn creator(&self) -> Option<Cow<'_, str>> {
        self.info("author").or_else(|| first_text(&self.raw, &["creator", "author"]))
    }

    pub fn description(&self) -> Option<Cow<'_, str>> {
        self.info("desc").or_else(|| scalar(&self.raw, "desc"))
    }

    /// 没有专属封面时使用第一首歌的封面。
    pub fn cover_url(&self) -> Option<Cow<'_, str>> {
        self.info("img")
            .or_else(|| first_text(&self.raw, &["picUrl", "img"]))
            .or_else(|| self.songs.as_ref()?.first()?.cover_url())
    }

    /// 来源声明的数量优先，因为列表页的歌单通常不带歌曲。
    pub fn song_count(&self) -> usize {
        let declared = |key| scalar(&self.raw, key).filter(|text| !text.is_empty());
        match declared("songCount").or_else(|| declared("total")) {
            Some(text) => text.parse().unwrap_or(0),
            None => self.songs.as_ref().map_or(0, Vec::len),
        }
    }

    fn info(&self, key: &str) -> Option<Cow<'_, str>> {
        first_text(child(&self.raw, "info")?, &[key])
    }
}
