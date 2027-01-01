//! 各模块共用的纯数据类型。不做网络、磁盘和界面操作，也不依赖其他模块。
#![forbid(unsafe_code)]

mod backend;
mod failure;
mod json;
mod library;
mod lyric;
mod picture;
mod platform;
mod playlist;
mod quality;
mod song;

pub use backend::{BackendMode, ServerUrl};
pub use failure::FailureKind;
pub use library::UserLists;
pub use lyric::LyricText;
pub use picture::Picture;
pub use platform::MusicPlatform;
pub use playlist::Playlist;
pub use quality::Quality;
pub use song::Song;
