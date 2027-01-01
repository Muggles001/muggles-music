//! LX 音源：导入、启用、回退，以及在独立进程中运行脚本。
//!
//! 主进程使用 [`Sources`]；脚本进程只调用 [`run_scripts`]。两者之间只有一对套接字。
#![forbid(unsafe_code)]

mod error;
mod metadata;
mod process;
mod protocol;
mod runtime;
mod sources;

pub use error::SourceError;
pub use runtime::run_scripts;
pub use sources::{Launcher, SourceHealth, SourceInfo, Sources};
