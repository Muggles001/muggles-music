use std::fmt;

use model::{BackendMode, ServerUrl};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Store, StoreError,
    database::{read_entry, remove_entry, write_entry},
};

pub(crate) const SERVER_URL: &str = "server_url";
pub(crate) const USERNAME: &str = "username";
pub(crate) const PASSWORD: &str = "password";
pub(crate) const TOKEN: &str = "token";
pub(crate) const BACKEND_MODE: &str = "backend_mode";
pub(crate) const ACTIVE: &str = "active";
pub(crate) const PREVIOUS: &str = "previous";

/// LXserver 的地址和登录信息，未设置的项为空字符串。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Account {
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub token: String,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Account(..)")
    }
}

/// 已导入的音源。字段名与旧版保存的描述一致。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SourceScript {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub homepage: String,
    pub sha256: String,
    pub import_url: Option<String>,
    /// 脚本声明的平台与音质，原样保存。
    pub capabilities_json: String,
    #[serde(skip)]
    pub script: String,
}

/// 导入地址可能带有令牌，不显示。
impl fmt::Debug for SourceScript {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceScript").field("name", &self.name).field("version", &self.version).finish_non_exhaustive()
    }
}

impl SourceScript {
    /// 脚本内容与记录的摘要相符。
    pub(crate) fn is_intact(&self) -> bool {
        let digest: String = Sha256::digest(&self.script).iter().map(|byte| format!("{byte:02x}")).collect();
        digest == self.sha256
    }
}

/// 登录信息、后端模式和音源。内容不得写入日志。
pub struct Credentials<'a> {
    pub(crate) store: &'a Store,
}

impl Credentials<'_> {
    pub fn account(&self) -> Result<Account, StoreError> {
        let connection = self.store.private();
        let read = |key| read_entry(&connection, key).map(Option::unwrap_or_default);
        Ok(Account {
            server_url: read(SERVER_URL)?,
            username: read(USERNAME)?,
            password: read(PASSWORD)?,
            token: read(TOKEN)?,
        })
    }

    pub fn save_account(&self, account: &Account) -> Result<(), StoreError> {
        let mut connection = self.store.private();
        let transaction = connection.transaction()?;
        write_entry(&transaction, SERVER_URL, &account.server_url)?;
        write_entry(&transaction, USERNAME, &account.username)?;
        write_entry(&transaction, PASSWORD, &account.password)?;
        write_entry(&transaction, TOKEN, &account.token)?;
        Ok(transaction.commit()?)
    }

    /// 退出登录，保留服务器地址。
    pub fn sign_out(&self) -> Result<(), StoreError> {
        let mut connection = self.store.private();
        let transaction = connection.transaction()?;
        for key in [USERNAME, PASSWORD, TOKEN] {
            remove_entry(&transaction, key)?;
        }
        Ok(transaction.commit()?)
    }

    pub fn backend_mode(&self) -> Result<Option<BackendMode>, StoreError> {
        Ok(read_entry(&self.store.private(), BACKEND_MODE)?.and_then(|code| BackendMode::from_code(&code)))
    }

    pub fn set_backend_mode(&self, mode: BackendMode) -> Result<(), StoreError> {
        write_entry(&self.store.private(), BACKEND_MODE, mode.code())
    }

    pub fn active_source(&self) -> Result<Option<SourceScript>, StoreError> {
        read_source(&self.store.private(), ACTIVE)
    }

    /// 启用新音源，原来的保留为上一个音源。重复启用同一份脚本不影响上一个。
    pub fn activate_source(&self, source: &SourceScript) -> Result<(), StoreError> {
        let mut connection = self.store.private();
        let transaction = connection.transaction()?;
        if let Some(current) = read_source(&transaction, ACTIVE)?
            && current.sha256 != source.sha256
        {
            write_source(&transaction, PREVIOUS, &current)?;
        }
        write_source(&transaction, ACTIVE, source)?;
        Ok(transaction.commit()?)
    }

    /// 换回上一个音源，当前的变为上一个。没有可用的上一个音源时不做改动并返回 `None`。
    pub fn restore_previous_source(&self) -> Result<Option<SourceScript>, StoreError> {
        let mut connection = self.store.private();
        let transaction = connection.transaction()?;
        let Some(previous) = read_source(&transaction, PREVIOUS)? else { return Ok(None) };
        match read_source(&transaction, ACTIVE)? {
            Some(current) => write_source(&transaction, PREVIOUS, &current)?,
            None => remove_source(&transaction, PREVIOUS)?,
        }
        write_source(&transaction, ACTIVE, &previous)?;
        transaction.commit()?;
        Ok(Some(previous))
    }

    /// 删除全部音源，并清除后端模式，由用户重新选择。
    pub fn remove_sources(&self) -> Result<(), StoreError> {
        let mut connection = self.store.private();
        let transaction = connection.transaction()?;
        remove_source(&transaction, ACTIVE)?;
        remove_source(&transaction, PREVIOUS)?;
        remove_entry(&transaction, BACKEND_MODE)?;
        Ok(transaction.commit()?)
    }

    pub fn previous_source(&self) -> Result<Option<SourceScript>, StoreError> {
        read_source(&self.store.private(), PREVIOUS)
    }
}

pub(crate) fn read_source(connection: &Connection, slot: &str) -> Result<Option<SourceScript>, StoreError> {
    let row: Option<(String, String)> = connection
        .prepare_cached("SELECT info, script FROM source_script WHERE slot = ?1")?
        .query_row([slot], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((info, script)) = row else { return Ok(None) };
    let source = SourceScript { script, ..serde_json::from_str(&info)? };
    Ok(Some(source).filter(SourceScript::is_intact))
}

pub(crate) fn write_source(connection: &Connection, slot: &str, source: &SourceScript) -> Result<(), StoreError> {
    connection.execute(
        "INSERT OR REPLACE INTO source_script (slot, info, script) VALUES (?1, ?2, ?3)",
        params![slot, serde_json::to_string(source)?, source.script],
    )?;
    Ok(())
}

fn remove_source(connection: &Connection, slot: &str) -> Result<(), StoreError> {
    connection.execute("DELETE FROM source_script WHERE slot = ?1", [slot])?;
    Ok(())
}

/// 保存的模式没有对应配置时，依次改用已配置的 LXserver 或音源；都没有则清除。
pub(crate) fn settle_backend_mode(connection: &Connection) -> Result<(), StoreError> {
    let has_server = read_entry(connection, SERVER_URL)?.is_some_and(|url| ServerUrl::parse(&url).is_some());
    let has_source = read_source(connection, ACTIVE)?.is_some();
    let is_configured = |mode: &BackendMode| match mode {
        BackendMode::LxServer => has_server,
        BackendMode::DirectSource => has_source,
    };
    let saved = read_entry(connection, BACKEND_MODE)?;
    let mode = saved
        .as_deref()
        .and_then(BackendMode::from_code)
        .into_iter()
        .chain([BackendMode::LxServer, BackendMode::DirectSource])
        .find(is_configured);
    match mode {
        Some(mode) if saved.as_deref() != Some(mode.code()) => write_entry(connection, BACKEND_MODE, mode.code()),
        None if saved.is_some() => remove_entry(connection, BACKEND_MODE),
        _ => Ok(()),
    }
}
