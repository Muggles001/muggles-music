use std::{collections::HashMap, time::SystemTime};

use model::UserLists;
use rusqlite::{Connection, params};
use serde_json::{Map, Value};

use crate::{Store, StoreError, migrate};

/// 自建歌单逐个存一行，改一个歌单时不必重写全部歌曲。
const USER_LISTS: &str = "userList";

/// 本机歌单。只用于直连模式；LXserver 的歌单在服务器上。
pub struct Library<'a> {
    pub(crate) store: &'a Store,
}

impl Library<'_> {
    pub fn load(&self) -> Result<UserLists, StoreError> {
        read(&self.store.main())
    }

    /// 在一个事务内读取、修改并保存。返回 `Err` 时磁盘内容不变。
    pub fn update<R>(&self, edit: impl FnOnce(&mut UserLists) -> R) -> Result<R, StoreError> {
        let mut connection = self.store.main();
        let transaction = connection.transaction()?;
        let mut lists = read(&transaction)?;
        if !lists.is_empty()
            && let Err(error) = self.store.backups().save_if_due(&lists, SystemTime::now())
        {
            // 备份失败不应妨碍用户修改歌单
            log::warn!("歌单备份失败: {error}");
        }
        let result = edit(&mut lists);
        write(&transaction, &lists)?;
        // 用户已开始使用新歌单，此后不能再用旧版歌单覆盖
        migrate::mark_done(&transaction, migrate::LIBRARY)?;
        transaction.commit()?;
        Ok(result)
    }
}

pub(crate) fn read(connection: &Connection) -> Result<UserLists, StoreError> {
    let mut statement = connection.prepare_cached("SELECT part, json FROM library ORDER BY part, position")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut root = Map::new();
    let mut user_lists = Vec::new();
    for row in rows {
        let (part, json) = row?;
        let value: Value = serde_json::from_str(&json)?;
        if part == USER_LISTS {
            user_lists.push(value);
        } else {
            root.insert(part, value);
        }
    }
    root.insert(USER_LISTS.to_owned(), Value::Array(user_lists));
    Ok(serde_json::from_value(Value::Object(root))?)
}

/// 只写入有变化的行。调用者负责事务。
pub(crate) fn write(connection: &Connection, lists: &UserLists) -> Result<(), StoreError> {
    let mut old: HashMap<(String, i64), String> = connection
        .prepare_cached("SELECT part, position, json FROM library")?
        .query_map([], |row| Ok(((row.get(0)?, row.get(1)?), row.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let Value::Object(root) = serde_json::to_value(lists)? else { return Ok(()) };
    let mut put =
        connection.prepare_cached("INSERT OR REPLACE INTO library (part, position, json) VALUES (?1, ?2, ?3)")?;
    for (part, value) in root {
        let rows = match value {
            Value::Array(playlists) if part == USER_LISTS => playlists,
            whole => vec![whole],
        };
        for (position, row) in (0_i64..).zip(rows) {
            let json = row.to_string();
            if old.remove(&(part.clone(), position)).as_ref() != Some(&json) {
                put.execute(params![part, position, json])?;
            }
        }
    }
    let mut delete = connection.prepare_cached("DELETE FROM library WHERE part = ?1 AND position = ?2")?;
    for (part, position) in old.into_keys() {
        delete.execute(params![part, position])?;
    }
    Ok(())
}
