//! Android 系统能力，唯一使用 JNI 的模块。
//!
//! 使用它的动态库需要像 `android_main` 一样提供脚本进程的入口：
//!
//! ```ignore
//! #[unsafe(no_mangle)]
//! fn source_main(stream: std::os::unix::net::UnixStream) {}
//! ```

#[cfg(target_os = "android")]
mod bridge;
mod device;
mod media;

#[cfg(target_os = "android")]
pub use bridge::{
    device_tier, exit_process, hide_playback, on_media_event_received, raise_audio_priority, sdk_version,
    show_playback, spawn_source_process, system_proxy,
};
pub use device::DeviceTier;
pub use media::{MediaEvent, NowPlaying};
