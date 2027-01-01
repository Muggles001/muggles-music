//! 把声音交给系统播放。统一使用双声道，采样率与歌曲相同，由系统转换成设备需要的。

#[cfg(target_os = "android")]
mod aaudio;
#[cfg(target_os = "android")]
mod opensles;
mod ring;

use std::{sync::Arc, time::Duration};

pub(crate) use ring::Ring;

use crate::PlayerError;

pub(crate) const CHANNELS: usize = 2;

/// 一个已打开的播放设备。从 [`Ring`] 取内容，只在解码线程上操作。
pub(crate) trait Output {
    fn play(&mut self) -> Result<(), PlayerError>;
    fn pause(&mut self);
    /// 丢掉已交给系统但还没播放的内容。之后需要重新 [`Self::play`]。
    fn flush(&mut self);
    /// 内容从离开 [`Ring`] 到真正播放的时间。
    fn latency(&self) -> Duration;
    /// 设备已经断开，需要重新打开。
    fn is_lost(&self) -> bool;
}

/// 按采样率打开设备。
pub(crate) type OpenOutput = Box<dyn Fn(u32, &Arc<Ring>) -> Result<Box<dyn Output>, PlayerError> + Send>;

/// AAudio 在 Android 8.0 上不稳定，从 8.1 开始使用；它打不开时改用 OpenSL ES。
#[cfg(target_os = "android")]
pub(crate) fn open(rate: u32, ring: &Arc<Ring>) -> Result<Box<dyn Output>, PlayerError> {
    const ANDROID_8_1: i32 = 27;
    if platform::sdk_version() >= ANDROID_8_1 {
        match aaudio::AaudioOutput::open(rate, ring) {
            Ok(output) => return Ok(Box::new(output)),
            Err(error) => log::warn!("AAudio 无法使用，改用 OpenSL ES: {error}"),
        }
    }
    opensles::OpenSlOutput::open(rate, ring).map(|output| Box::new(output) as _)
}

#[cfg(not(target_os = "android"))]
pub(crate) fn open(_: u32, _: &Arc<Ring>) -> Result<Box<dyn Output>, PlayerError> {
    Err(PlayerError::Output)
}
