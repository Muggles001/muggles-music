//! 播放页的各个图层，每个文件一层。坐标都以 1920×1080 的设计尺寸为单位，左上角为原点。

pub(crate) mod backdrop;
pub(crate) mod disc;
pub(crate) mod verses;

/// 设计尺寸中的区域：左、上、宽、高。
pub(crate) type Area = [f32; 4];

pub(crate) const SCREEN: [f32; 2] = [1920.0, 1080.0];
pub(crate) const DISC_CENTER: [f32; 2] = [528.0, 540.0];
