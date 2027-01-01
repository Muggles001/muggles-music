//! 读取 v2 版留下的文件。旧文件只读不改，失败时可以重来。

mod prefs;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use model::{Quality, UserLists};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    BrowseMotion, Setting, SettingValue, SourceScript, StoreError, credentials,
    database::{with_suffix, write_entry},
    keys, library,
};
use prefs::Prefs;

pub(crate) const LIBRARY: &str = "library";
const SETTINGS: &str = "settings";
const PRIVATE: &str = "private";
const LYRIC_PREFIX: &str = "lyric_timing_";

#[derive(Debug, thiserror::Error)]
pub(crate) enum LegacyError {
    #[error("旧数据无法读取: {0}")]
    Unreadable(StoreError),
    #[error("写入新数据失败: {0}")]
    Write(#[from] StoreError),
}

impl From<LegacyError> for StoreError {
    fn from(error: LegacyError) -> Self {
        match error {
            LegacyError::Unreadable(error) | LegacyError::Write(error) => error,
        }
    }
}

pub(crate) struct Legacy<'a> {
    data_dir: &'a Path,
}

impl<'a> Legacy<'a> {
    pub fn new(data_dir: &'a Path) -> Self {
        Self { data_dir }
    }

    /// 旧歌单读不出来时不标记完成，以便下次重试。
    pub fn import_library(&self, connection: &mut Connection) -> Result<(), LegacyError> {
        if is_done(connection, LIBRARY)? {
            return Ok(());
        }
        let lists = self.read_library().map_err(LegacyError::Unreadable)?;
        let transaction = connection.transaction().map_err(StoreError::from)?;
        library::write(&transaction, &lists)?;
        mark_done(&transaction, LIBRARY)?;
        Ok(transaction.commit().map_err(StoreError::from)?)
    }

    pub fn import_settings(&self, connection: &mut Connection) -> Result<(), StoreError> {
        if is_done(connection, SETTINGS)? {
            return Ok(());
        }
        let current = self.prefs("MugglesAppSettings")?;
        let older = self.prefs("LxMusicPrefs")?;
        let player = self.prefs("XiaoMusicPrefs")?;
        let lyrics = self.prefs("LyricTimingPrefs")?;

        let transaction = connection.transaction()?;
        let quality = if current.contains("preferred_quality") {
            current.string("preferred_quality")
        } else {
            older.string("quality")
        };
        put(&transaction, &keys::PREFERRED_QUALITY, quality.and_then(Quality::from_code))?;
        let background = if current.contains("background_playback") {
            current.boolean("background_playback")
        } else {
            older.boolean("background_play")
        };
        put(&transaction, &keys::BACKGROUND_PLAYBACK, background)?;
        for setting in [&keys::SKIP_FAILED_TRACKS, &keys::KEEP_SCREEN_ON, &keys::LYRIC_TRANSLATION] {
            put(&transaction, setting, current.boolean(setting.key))?;
        }
        put(&transaction, &keys::BROWSE_MOTION, current.string("browse_motion").and_then(BrowseMotion::decode))?;
        put(&transaction, &keys::LAST_PLAYLIST_NAME, older.string("last_playlist_name").map(str::to_owned))?;
        put(&transaction, &keys::LAST_SONG_NAME, player.string("current_song_name").map(str::to_owned))?;
        for (key, offset) in lyrics.longs() {
            // 平台代号不含下划线，歌曲编号可能有
            if offset != 0
                && let Some((source, song_id)) = key.strip_prefix(LYRIC_PREFIX).and_then(|rest| rest.split_once('_'))
            {
                transaction.execute(
                    "INSERT OR REPLACE INTO lyric_offset VALUES (?1, ?2, ?3)",
                    params![source, song_id, offset],
                )?;
            }
        }
        mark_done(&transaction, SETTINGS)?;
        Ok(transaction.commit()?)
    }

    pub fn import_private(&self, connection: &mut Connection) -> Result<(), StoreError> {
        if is_done(connection, PRIVATE)? {
            return Ok(());
        }
        let account = self.prefs("LxMusicPrefs")?;
        let backend = self.prefs("MugglesBackendPrefs")?;
        let sources = self.prefs("MugglesSourcePrefs")?;

        let transaction = connection.transaction()?;
        for (old, new) in [
            ("server_url", credentials::SERVER_URL),
            ("username", credentials::USERNAME),
            ("password", credentials::PASSWORD),
            ("x-user-token", credentials::TOKEN),
        ] {
            if let Some(value) = account.string(old) {
                write_entry(&transaction, new, value)?;
            }
        }
        if let Some(mode) = backend.string("mode") {
            write_entry(&transaction, credentials::BACKEND_MODE, mode)?;
        }
        for (old, slot) in [("active_source", credentials::ACTIVE), ("previous_source", credentials::PREVIOUS)] {
            if let Some(source) = sources.string(old).and_then(|json| self.read_source(json)) {
                credentials::write_source(&transaction, slot, &source)?;
            }
        }
        mark_done(&transaction, PRIVATE)?;
        Ok(transaction.commit()?)
    }

    fn read_library(&self) -> Result<UserLists, StoreError> {
        let original = self.data_dir.join("databases/muggles-v2.db");
        if !original.exists() {
            return Ok(UserLists::default());
        }
        // 打开带 WAL 的数据库会写文件，因此只在副本上操作
        let copy_dir = self.data_dir.join("cache/legacy-import");
        remove_dir(&copy_dir)?;
        fs::create_dir_all(&copy_dir)?;
        let result = copy_and_read(&original, &copy_dir.join("library.db"));
        remove_dir(&copy_dir)?;
        result
    }

    /// 脚本丢失或与记录不符时放弃，旧版同样不会启用它。
    fn read_source(&self, json: &str) -> Option<SourceScript> {
        let info: serde_json::Value = serde_json::from_str(json).ok()?;
        let source: SourceScript = serde_json::from_str(json).ok()?;
        let usual = self.data_dir.join(format!("files/sources/{}.js", source.sha256));
        let recorded = info.get("scriptPath").and_then(|path| path.as_str()).map(PathBuf::from);
        [Some(usual), recorded].into_iter().flatten().find_map(|path| {
            let source = SourceScript { script: fs::read_to_string(path).ok()?, ..source.clone() };
            source.is_intact().then_some(source)
        })
    }

    fn prefs(&self, name: &str) -> io::Result<Prefs> {
        Prefs::read(&self.data_dir.join("shared_prefs").join(format!("{name}.xml")))
    }
}

fn copy_and_read(original: &Path, copy: &Path) -> Result<UserLists, StoreError> {
    for suffix in ["", "-wal", "-journal"] {
        let from = with_suffix(original, suffix);
        if from.exists() {
            fs::copy(from, with_suffix(copy, suffix))?;
        }
    }
    let connection = Connection::open(copy)?;
    let has_table: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'local_library')",
        [],
        |row| row.get(0),
    )?;
    if !has_table {
        return Ok(UserLists::default());
    }
    let json: Option<String> =
        connection.query_row("SELECT json FROM local_library WHERE id = 1", [], |row| row.get(0)).optional()?.flatten();
    let lists: Option<UserLists> = json.map(|json| serde_json::from_str(&json)).transpose()?.flatten();
    Ok(lists.unwrap_or_default())
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn put<T: SettingValue>(connection: &Connection, setting: &Setting<T>, value: Option<T>) -> Result<(), StoreError> {
    match value {
        Some(value) => write_entry(connection, setting.key, &value.encode()),
        None => Ok(()),
    }
}

pub(crate) fn is_done(connection: &Connection, part: &str) -> Result<bool, StoreError> {
    Ok(connection.query_row("SELECT EXISTS (SELECT 1 FROM migration WHERE part = ?1)", [part], |row| row.get(0))?)
}

pub(crate) fn mark_done(connection: &Connection, part: &str) -> Result<(), StoreError> {
    connection.execute("INSERT OR IGNORE INTO migration (part) VALUES (?1)", [part])?;
    Ok(())
}
