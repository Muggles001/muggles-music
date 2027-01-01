use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, ffi, params};

use crate::StoreError;

/// 每个元素把数据库升级一版；只能在末尾追加，已发布的不能修改。
pub(crate) type Upgrades = &'static [&'static str];

pub(crate) struct OpenedDatabase {
    pub connection: Connection,
    /// 原文件已损坏并改名保留，当前是一个新建的空库。
    pub was_damaged: bool,
}

pub(crate) fn open(path: &Path, upgrades: Upgrades) -> Result<OpenedDatabase, StoreError> {
    match open_checked(path, upgrades) {
        Ok(connection) => Ok(OpenedDatabase { connection, was_damaged: false }),
        Err(error) if error.is_damage() => {
            log::error!("数据库损坏，改名保留后新建: {error}");
            set_aside(path)?;
            Ok(OpenedDatabase { connection: open_checked(path, upgrades)?, was_damaged: true })
        }
        Err(error) => Err(error),
    }
}

fn open_checked(path: &Path, upgrades: Upgrades) -> Result<Connection, StoreError> {
    let mut connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let report: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if report != "ok" {
        let code = ffi::Error::new(ffi::SQLITE_CORRUPT);
        return Err(rusqlite::Error::SqliteFailure(code, Some(report)).into());
    }
    connection.pragma_update(None, "journal_mode", "WAL")?;
    // 电视常被直接断电，宁可写入慢一点也不丢最近的修改
    connection.pragma_update(None, "synchronous", "FULL")?;
    upgrade(&mut connection, upgrades)?;
    Ok(connection)
}

fn upgrade(connection: &mut Connection, upgrades: Upgrades) -> Result<(), StoreError> {
    let found: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let done = usize::try_from(found).ok().filter(|done| *done <= upgrades.len());
    let Some(done) = done else { return Err(StoreError::NewerVersion { found }) };
    for (version, script) in (1_i64..).zip(upgrades).skip(done) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(script)?;
        transaction.pragma_update(None, "user_version", version)?;
        transaction.commit()?;
    }
    Ok(())
}

fn set_aside(path: &Path) -> io::Result<()> {
    let free = (1..).map(|n| with_suffix(path, &format!(".damaged-{n}"))).find(|name| !name.exists());
    let Some(target) = free else { return Ok(()) };
    for suffix in ["", "-wal", "-shm"] {
        let from = with_suffix(path, suffix);
        if from.exists() {
            fs::rename(from, with_suffix(&target, suffix))?;
        }
    }
    Ok(())
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// 键值表 `entry` 的读写，两个库都有这张表。
pub(crate) fn read_entry(connection: &Connection, key: &str) -> Result<Option<String>, StoreError> {
    Ok(connection
        .prepare_cached("SELECT value FROM entry WHERE key = ?1")?
        .query_row([key], |row| row.get(0))
        .optional()?)
}

pub(crate) fn write_entry(connection: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
    connection
        .prepare_cached("INSERT INTO entry (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2")?
        .execute(params![key, value])?;
    Ok(())
}

pub(crate) fn remove_entry(connection: &Connection, key: &str) -> Result<(), StoreError> {
    connection.prepare_cached("DELETE FROM entry WHERE key = ?1")?.execute([key])?;
    Ok(())
}
