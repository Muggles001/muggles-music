use model::Quality;
use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError, database};

/// 一个设置项。新增设置只需在 [`keys`] 里加一行并给出默认值。
pub struct Setting<T> {
    pub(crate) key: &'static str,
    pub(crate) default: T,
}

/// 能存进设置表的类型。无法识别的旧值返回 `None`，按默认值处理。
pub trait SettingValue: Clone {
    fn encode(&self) -> String;
    fn decode(text: &str) -> Option<Self>;
}

pub mod keys {
    use super::{BrowseMotion, Quality, Setting};

    pub const PREFERRED_QUALITY: Setting<Quality> = Setting { key: "preferred_quality", default: Quality::K320 };
    pub const BACKGROUND_PLAYBACK: Setting<bool> = Setting { key: "background_playback", default: true };
    pub const SKIP_FAILED_TRACKS: Setting<bool> = Setting { key: "skip_failed_tracks", default: true };
    pub const KEEP_SCREEN_ON: Setting<bool> = Setting { key: "keep_screen_on", default: true };
    pub const LYRIC_TRANSLATION: Setting<bool> = Setting { key: "lyric_translation", default: true };
    pub const BROWSE_MOTION: Setting<BrowseMotion> = Setting { key: "browse_motion", default: BrowseMotion::Standard };
    pub const LAST_PLAYLIST_NAME: Setting<String> = Setting { key: "last_playlist_name", default: String::new() };
    pub const LAST_SONG_NAME: Setting<String> = Setting { key: "last_song_name", default: String::new() };
}

/// 首页动效强度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowseMotion {
    Standard,
    Reduced,
    Still,
}

pub struct Settings<'a> {
    pub(crate) store: &'a Store,
}

impl Settings<'_> {
    pub fn get<T: SettingValue>(&self, setting: &Setting<T>) -> Result<T, StoreError> {
        let saved = database::read_entry(&self.store.main(), setting.key)?;
        Ok(saved.and_then(|text| T::decode(&text)).unwrap_or_else(|| setting.default.clone()))
    }

    pub fn set<T: SettingValue>(&self, setting: &Setting<T>, value: &T) -> Result<(), StoreError> {
        database::write_entry(&self.store.main(), setting.key, &value.encode())
    }

    /// 单曲歌词偏移，没有设置过时为 0。
    pub fn lyric_offset_ms(&self, source: &str, song_id: &str) -> Result<i64, StoreError> {
        let offset = self
            .store
            .main()
            .prepare_cached("SELECT offset_ms FROM lyric_offset WHERE source = ?1 AND song_id = ?2")?
            .query_row([source, song_id], |row| row.get(0))
            .optional()?;
        Ok(offset.unwrap_or(0))
    }

    pub fn set_lyric_offset_ms(&self, source: &str, song_id: &str, offset_ms: i64) -> Result<(), StoreError> {
        let connection = self.store.main();
        if offset_ms == 0 {
            connection.execute("DELETE FROM lyric_offset WHERE source = ?1 AND song_id = ?2", [source, song_id])?;
        } else {
            connection.execute(
                "INSERT OR REPLACE INTO lyric_offset VALUES (?1, ?2, ?3)",
                params![source, song_id, offset_ms],
            )?;
        }
        Ok(())
    }

    pub fn lyric_offset_count(&self) -> Result<usize, StoreError> {
        let count: i64 = self.store.main().query_row("SELECT COUNT(*) FROM lyric_offset", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn clear_lyric_offsets(&self) -> Result<(), StoreError> {
        self.store.main().execute("DELETE FROM lyric_offset", [])?;
        Ok(())
    }
}

impl SettingValue for bool {
    fn encode(&self) -> String {
        self.to_string()
    }

    fn decode(text: &str) -> Option<Self> {
        text.parse().ok()
    }
}

impl SettingValue for String {
    fn encode(&self) -> String {
        self.clone()
    }

    fn decode(text: &str) -> Option<Self> {
        Some(text.to_owned())
    }
}

impl SettingValue for Quality {
    fn encode(&self) -> String {
        self.code().to_owned()
    }

    fn decode(text: &str) -> Option<Self> {
        Self::from_code(text)
    }
}

impl SettingValue for BrowseMotion {
    fn encode(&self) -> String {
        match self {
            Self::Standard => "STANDARD",
            Self::Reduced => "REDUCED",
            Self::Still => "STILL",
        }
        .to_owned()
    }

    fn decode(text: &str) -> Option<Self> {
        [Self::Standard, Self::Reduced, Self::Still].into_iter().find(|motion| motion.encode() == text)
    }
}
