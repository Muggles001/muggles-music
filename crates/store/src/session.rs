use model::Song;
use rusqlite::{OptionalExtension, params};

use crate::{Store, StoreError};

/// 上次播放到哪里。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedSession {
    pub songs: Vec<Song>,
    /// 当前歌曲在 `songs` 中的位置，一定有效。
    pub current: usize,
    pub position_ms: u64,
    /// 播放模式代号，由播放器解释。
    pub mode: String,
}

/// 播放队列和进度，用于下次启动时恢复。
pub struct Session<'a> {
    pub(crate) store: &'a Store,
}

impl Session<'_> {
    /// 没有保存过，或队列为空时返回 `None`。
    pub fn load(&self) -> Result<Option<SavedSession>, StoreError> {
        let connection = self.store.main();
        let songs = connection
            .prepare_cached("SELECT json FROM queue ORDER BY position")?
            .query_map([], |row| row.get::<_, String>(0))?
            .map(|json| Ok(serde_json::from_str(&json?)?))
            .collect::<Result<Vec<Song>, StoreError>>()?;
        let progress = connection
            .prepare_cached("SELECT current, position_ms, mode FROM playback")?
            .query_row([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get(2)?)))
            .optional()?;
        let (current, position_ms, mode) = progress.unwrap_or_default();
        let Some(last) = songs.len().checked_sub(1) else { return Ok(None) };
        let current = usize::try_from(current).unwrap_or(0).min(last);
        Ok(Some(SavedSession { songs, current, position_ms: u64::try_from(position_ms).unwrap_or(0), mode }))
    }

    /// 替换整个队列，之后应立即保存一次进度。
    pub fn save_queue(&self, songs: &[Song]) -> Result<(), StoreError> {
        let mut connection = self.store.main();
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM queue", [])?;
        {
            let mut insert = transaction.prepare_cached("INSERT INTO queue (position, json) VALUES (?1, ?2)")?;
            for (position, song) in (0_i64..).zip(songs) {
                insert.execute(params![position, serde_json::to_string(song)?])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn save_progress(&self, current: usize, position_ms: u64, mode: &str) -> Result<(), StoreError> {
        let (current, position_ms) = (i64::try_from(current).unwrap_or(0), i64::try_from(position_ms).unwrap_or(0));
        self.store
            .main()
            .prepare_cached("INSERT OR REPLACE INTO playback (id, current, position_ms, mode) VALUES (0, ?1, ?2, ?3)")?
            .execute(params![current, position_ms, mode])?;
        Ok(())
    }
}
