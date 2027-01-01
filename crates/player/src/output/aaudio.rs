use std::{
    slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ndk::audio::{
    AudioCallbackResult, AudioDirection, AudioFormat, AudioPerformanceMode, AudioStream, AudioStreamBuilder,
    AudioStreamState, Clockid,
};

use super::{CHANNELS, Output, Ring};
use crate::PlayerError;

/// 实测低性能设备的回调间隔最长约 185 毫秒，缓冲必须比它长。
const BUFFER_MILLIS: u32 = 250;
const STATE_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_LATENCY: Duration = Duration::from_secs(1);

pub(super) struct AaudioOutput {
    stream: AudioStream,
    rate: u32,
    is_lost: Arc<AtomicBool>,
}

impl AaudioOutput {
    pub fn open(rate: u32, ring: &Arc<Ring>) -> Result<Self, ndk::audio::AudioError> {
        let is_lost = Arc::new(AtomicBool::new(false));
        let (source, lost) = (ring.clone(), is_lost.clone());
        let frames = (rate * BUFFER_MILLIS / 1000) as i32;
        let stream = AudioStreamBuilder::new()?
            .direction(AudioDirection::Output)
            .format(AudioFormat::PCM_Float)
            .channel_count(CHANNELS as i32)
            .sample_rate(rate as i32)
            // 省电模式使用较大的系统缓冲，并由系统转换采样率
            .performance_mode(AudioPerformanceMode::PowerSaving)
            .buffer_capacity_in_frames(frames)
            .data_callback(Box::new(move |_, buffer, frames| {
                let samples = frames as usize * CHANNELS;
                // SAFETY: AAudio 保证回调期间 buffer 可写，大小为 frames 帧双声道 f32。
                source.read(unsafe { slice::from_raw_parts_mut(buffer.cast::<f32>(), samples) });
                AudioCallbackResult::Continue
            }))
            .error_callback(Box::new(move |_, _| lost.store(true, Ordering::Release)))
            .open_stream()?;
        // 系统会限制在允许范围内，失败时沿用默认大小
        let _ = stream.set_buffer_size_in_frames(frames);
        log::info!("音频输出: AAudio，{rate} Hz，缓冲 {} 帧", stream.buffer_size_in_frames());
        Ok(Self { stream, rate, is_lost })
    }

    fn wait_while(&self, state: AudioStreamState) {
        let _ = self.stream.wait_for_state_change(state, STATE_TIMEOUT.as_nanos() as i64);
    }
}

impl Output for AaudioOutput {
    fn play(&mut self) -> Result<(), PlayerError> {
        self.stream.request_start().map_err(|error| {
            log::warn!("AAudio 无法开始播放: {error}");
            PlayerError::Output
        })
    }

    fn pause(&mut self) {
        let _ = self.stream.request_pause();
    }

    /// 只有暂停完成后才能清空。
    fn flush(&mut self) {
        if self.stream.request_pause().is_ok() {
            self.wait_while(AudioStreamState::Pausing);
            let _ = self.stream.request_flush();
            self.wait_while(AudioStreamState::Flushing);
        }
    }

    fn latency(&self) -> Duration {
        // 刚开始播放时还没有时间戳，先按系统已取走的部分估计
        let (heard, since) = match self.stream.timestamp(Clockid::Monotonic) {
            Ok(heard) => (heard.frame_position, (monotonic_nanos() - heard.time_nanoseconds).max(0) as u64),
            Err(_) => (self.stream.frames_read(), 0),
        };
        let waiting = (self.stream.frames_written() - heard).max(0) as u64;
        let waiting = Duration::from_nanos(waiting * 1_000_000_000 / u64::from(self.rate));
        waiting.saturating_sub(Duration::from_nanos(since)).min(MAX_LATENCY)
    }

    fn is_lost(&self) -> bool {
        self.is_lost.load(Ordering::Acquire)
    }
}

// 32 位设备上这两个字段是 i32
#[allow(clippy::useless_conversion)]
fn monotonic_nanos() -> i64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: time 在调用期间有效；这个时钟在安卓上一直可用。
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    i64::from(time.tv_sec) * 1_000_000_000 + i64::from(time.tv_nsec)
}
