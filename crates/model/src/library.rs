use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Playlist, Song, json::Object};

/// 用户的全部歌单。字段名与 LXserver 接口和旧版本机数据一致。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserLists {
    #[serde(default, deserialize_with = "objects")]
    pub default_list: Vec<Song>,
    #[serde(default, deserialize_with = "objects")]
    pub love_list: Vec<Song>,
    #[serde(default, deserialize_with = "objects")]
    pub user_list: Vec<Playlist>,
    #[serde(default, deserialize_with = "objects")]
    pub temp_list: Vec<Song>,
    #[serde(flatten)]
    extra: Object,
}

impl UserLists {
    pub fn is_empty(&self) -> bool {
        self.default_list.is_empty()
            && self.love_list.is_empty()
            && self.user_list.is_empty()
            && self.temp_list.is_empty()
    }
}

fn objects<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    optional_objects(deserializer).map(Option::unwrap_or_default)
}

/// 旧数据里列表可能是 `null`，也可能夹着 `null` 项；它们不含信息，跳过后其余顺序不变。
pub(crate) fn optional_objects<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let Some(items) = Option::<Vec<Value>>::deserialize(deserializer)? else {
        return Ok(None);
    };
    items
        .into_iter()
        .filter(|item| !item.is_null())
        .map(|item| serde_json::from_value(item).map_err(serde::de::Error::custom))
        .collect::<Result<_, _>>()
        .map(Some)
}
