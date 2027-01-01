use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    MusicPlatform,
    json::{Object, child, first_text, scalar},
};

/// 一首歌。整体保留来源给出的 JSON，不认识的字段在读写和迁移时都不会丢失。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Song {
    raw: Object,
}

impl Song {
    pub fn from_json(raw: serde_json::Map<String, Value>) -> Self {
        Self { raw }
    }

    pub fn as_json(&self) -> &serde_json::Map<String, Value> {
        &self.raw
    }

    pub fn name(&self) -> Option<Cow<'_, str>> {
        self.field(&["name", "songName", "songname"])
    }

    pub fn singer(&self) -> Option<Cow<'_, str>> {
        self.field(&["singer", "singerName", "singername", "artist"])
    }

    pub fn album(&self) -> Option<Cow<'_, str>> {
        first_text(&self.raw, &["albumName", "album"]).or_else(|| first_text(self.meta()?, &["albumName"]))
    }

    /// 来源代号。可能是 [`MusicPlatform`] 之外的值，因此保留原文。
    pub fn source(&self) -> Option<Cow<'_, str>> {
        self.field(&["source"])
    }

    pub fn platform(&self) -> Option<MusicPlatform> {
        MusicPlatform::from_code(&self.source()?)
    }

    /// 形如 `03:45` 的时长文本。
    pub fn duration_text(&self) -> Option<Cow<'_, str>> {
        self.field(&["interval"])
    }

    pub fn cover_url(&self) -> Option<Cow<'_, str>> {
        first_text(&self.raw, &["img", "picUrl"]).or_else(|| first_text(self.meta()?, &["picUrl"]))
    }

    /// 平台内的歌曲编号，与来源一起构成歌曲身份。
    pub fn songmid(&self) -> Option<Cow<'_, str>> {
        ["songmid", "songId"]
            .iter()
            .filter_map(|key| scalar(&self.raw, key))
            .find(|text| !text.is_empty())
            .or_else(|| first_text(self.meta()?, &["songId", "songmid"]))
            .or_else(|| scalar(&self.raw, "id"))
    }

    /// 歌曲声明的音质代号，顺序与来源一致。
    pub fn declared_qualities(&self) -> Vec<&str> {
        self.raw
            .get("types")
            .and_then(Value::as_array)
            .or_else(|| self.meta()?.get("qualitys")?.as_array())
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("type")?.as_str())
            .collect()
    }

    /// 两边都有编号时比较来源和编号，否则比较来源、歌名和歌手。
    pub fn is_same_song(&self, other: &Self) -> bool {
        let same = |a: Option<Cow<'_, str>>, b: Option<Cow<'_, str>>| trimmed(&a) == trimmed(&b);
        if !same(self.source(), other.source()) {
            return false;
        }
        let (mine, theirs) = (self.songmid(), other.songmid());
        match (trimmed(&mine), trimmed(&theirs)) {
            (Some(mine), Some(theirs)) => mine == theirs,
            _ => same(self.name(), other.name()) && same(self.singer(), other.singer()),
        }
    }

    fn field(&self, keys: &[&str]) -> Option<Cow<'_, str>> {
        first_text(&self.raw, keys).or_else(|| first_text(self.meta()?, keys))
    }

    fn meta(&self) -> Option<&Object> {
        child(&self.raw, "meta")
    }
}

fn trimmed<'a>(text: &'a Option<Cow<'_, str>>) -> Option<&'a str> {
    text.as_deref().map(str::trim).filter(|text| !text.is_empty())
}
