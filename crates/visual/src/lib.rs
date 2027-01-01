//! 播放页的画面：背景、唱片和歌词，以及由封面得到的配色。
//!
//! 唯一入口是 [`Stage`]。它把每个图层画进一张纹理，由界面摆放；不处理按键，也不知道播放器。
//!
//! - 背景只用 1280×720，每秒最多更新 30 次；唱片和歌词每帧更新。
//! - 设备跟不上时自动降低 [`VisualLevel`]。
//! - 除排版线程和 [`Palette::from_picture`] 外，都在界面线程调用。

mod color;
mod error;
mod gl;
mod layers;
mod level;
mod motion;
mod palette;
mod score;
mod sheet;
mod stage;
mod typeset;

pub use color::Rgb;
pub use error::VisualError;
pub use glow;
pub use level::VisualLevel;
pub use palette::Palette;
pub use stage::{Frame, Layer, Layers, Stage};
