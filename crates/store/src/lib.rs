//! 本机数据：歌单、设置、登录信息和旧版迁移。
//!
//! 唯一入口是 [`Store::open`]。全部操作都会读写磁盘，不能在界面线程和音频线程调用。
//!
//! 数据分两个库：`databases/muggles-v3.db` 存歌单和设置，可随系统备份；
//! `no_backup/muggles-v3-private.db` 存登录信息、后端模式和音源，只留在本机。
//! 封面另存在 `cache/artwork`，系统空间不足时可能清除。
#![forbid(unsafe_code)]

mod backup;
mod cache;
mod credentials;
mod database;
mod error;
mod library;
mod migrate;
mod session;
mod settings;
mod store;

pub use cache::FileCache;
pub use credentials::{Account, Credentials, SourceScript};
pub use error::StoreError;
pub use library::Library;
pub use session::{SavedSession, Session};
pub use settings::{BrowseMotion, Setting, SettingValue, Settings, keys};
pub use store::{Opened, Store, StoreNotice};
