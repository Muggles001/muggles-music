use std::{
    fs,
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

use rusqlite::Connection;

use crate::{
    Credentials, FileCache, Library, Session, Settings, StoreError, backup::Backups, credentials, database, library,
    migrate,
};

const MAIN_UPGRADES: database::Upgrades = &[
    "
    CREATE TABLE entry (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE library (part TEXT NOT NULL, position INTEGER NOT NULL, json TEXT NOT NULL, PRIMARY KEY (part, position));
    CREATE TABLE lyric_offset (source TEXT NOT NULL, song_id TEXT NOT NULL, offset_ms INTEGER NOT NULL, PRIMARY KEY (source, song_id));
    CREATE TABLE migration (part TEXT PRIMARY KEY);
",
    "
    CREATE TABLE queue (position INTEGER PRIMARY KEY, json TEXT NOT NULL);
    CREATE TABLE playback (id INTEGER PRIMARY KEY CHECK (id = 0), current INTEGER NOT NULL, position_ms INTEGER NOT NULL, mode TEXT NOT NULL);
",
];

const PRIVATE_UPGRADES: database::Upgrades = &["
    CREATE TABLE entry (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE source_script (slot TEXT PRIMARY KEY, info TEXT NOT NULL, script TEXT NOT NULL);
    CREATE TABLE migration (part TEXT PRIMARY KEY);
"];

/// 打开时发生过、需要告诉用户的事。
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreNotice {
    /// 歌单库损坏后已重建。`saved_at` 是所用备份的时间；为空表示没有备份，
    /// 此时会重新导入旧版歌单（如果有）。
    LibraryRestored { saved_at: Option<SystemTime> },
    /// 登录信息和音源损坏，可能需要重新登录或重新导入。
    PrivateDataLost,
    /// 旧版歌单读不出来。旧文件保留着，下次启动会再试。
    LegacyLibraryUnreadable,
}

pub struct Opened {
    pub store: Store,
    pub notices: Vec<StoreNotice>,
}

pub struct Store {
    main: Mutex<Connection>,
    private: Mutex<Connection>,
    backups: Backups,
    artwork: FileCache,
}

impl Store {
    /// 打开应用数据目录（安卓的 `dataDir`）。首次打开时迁移旧版数据，损坏时自动恢复。
    pub fn open(data_dir: &Path) -> Result<Opened, StoreError> {
        let databases = data_dir.join("databases");
        // 安卓不会备份这个目录，密码和损坏后保留的旧库都不会离开本机
        let private_dir = data_dir.join("no_backup");
        fs::create_dir_all(&databases)?;
        fs::create_dir_all(&private_dir)?;
        let backups = Backups::new(data_dir.join("files/library-backups"));
        let mut main = database::open(&databases.join("muggles-v3.db"), MAIN_UPGRADES)?;
        let mut private = database::open(&private_dir.join("muggles-v3-private.db"), PRIVATE_UPGRADES)?;
        let mut notices = Vec::new();

        // 以“未完成迁移”而不是“刚损坏”为准：恢复途中断电时，下次启动仍会用备份恢复
        let restorable = if migrate::is_done(&main.connection, migrate::LIBRARY)? { None } else { backups.latest() };
        if let Some(backup) = restorable {
            let transaction = main.connection.transaction()?;
            library::write(&transaction, &backup.lists)?;
            migrate::mark_done(&transaction, migrate::LIBRARY)?;
            transaction.commit()?;
            notices.push(StoreNotice::LibraryRestored { saved_at: Some(backup.saved_at) });
        } else if main.was_damaged {
            notices.push(StoreNotice::LibraryRestored { saved_at: None });
        }
        if private.was_damaged {
            notices.push(StoreNotice::PrivateDataLost);
        }

        let legacy = migrate::Legacy::new(data_dir);
        if let Err(error) = legacy.import_library(&mut main.connection) {
            if !matches!(error, migrate::LegacyError::Unreadable(_)) {
                return Err(error.into());
            }
            log::error!("旧版歌单无法读取: {error}");
            notices.push(StoreNotice::LegacyLibraryUnreadable);
        }
        legacy.import_settings(&mut main.connection)?;
        legacy.import_private(&mut private.connection)?;
        credentials::settle_backend_mode(&private.connection)?;

        let store = Self {
            main: Mutex::new(main.connection),
            private: Mutex::new(private.connection),
            backups,
            artwork: FileCache::artwork(data_dir.join("cache")),
        };
        Ok(Opened { store, notices })
    }

    pub fn library(&self) -> Library<'_> {
        Library { store: self }
    }

    pub fn settings(&self) -> Settings<'_> {
        Settings { store: self }
    }

    pub fn session(&self) -> Session<'_> {
        Session { store: self }
    }

    pub fn credentials(&self) -> Credentials<'_> {
        Credentials { store: self }
    }

    /// 下载过的封面。
    pub fn artwork_cache(&self) -> FileCache {
        self.artwork.clone()
    }

    pub(crate) fn main(&self) -> MutexGuard<'_, Connection> {
        lock(&self.main)
    }

    pub(crate) fn private(&self) -> MutexGuard<'_, Connection> {
        lock(&self.private)
    }

    pub(crate) fn backups(&self) -> &Backups {
        &self.backups
    }
}

/// 持锁线程异常退出时，未提交的事务已经回滚，连接仍可使用。
fn lock(connection: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    connection.lock().unwrap_or_else(PoisonError::into_inner)
}
