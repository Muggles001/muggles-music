use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::CHANNELS;

/// 解码线程与音频回调之间的环形缓冲，双方都不会等待对方。
///
/// 位置以帧计，从 0 开始一直增加，可以用来换算播放进度。
pub(crate) struct Ring {
    samples: Box<[AtomicU32]>,
    capacity: u64,
    written: AtomicU64,
    read: AtomicU64,
    /// 这个位置之前的内容不再播放。
    discarded: AtomicU64,
    /// 为否时输出静音且不消耗内容。数据用完时由回调关闭，缓冲足够后由解码线程打开。
    is_flowing: AtomicBool,
}

impl Ring {
    pub fn new(frames: usize) -> Self {
        Self {
            samples: (0..frames * CHANNELS).map(|_| AtomicU32::new(0)).collect(),
            capacity: frames as u64,
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
            discarded: AtomicU64::new(0),
            is_flowing: AtomicBool::new(false),
        }
    }

    /// 写入尽可能多的整帧，返回写入的采样数。只能由解码线程调用。
    pub fn write(&self, samples: &[f32]) -> usize {
        let free = (self.capacity - self.buffered().min(self.capacity)) as usize;
        let count = (samples.len() / CHANNELS).min(free) * CHANNELS;
        let written = self.written.load(Ordering::Relaxed);
        let start = self.index(written);
        for (offset, sample) in samples[..count].iter().enumerate() {
            self.samples[(start + offset) % self.samples.len()].store(sample.to_bits(), Ordering::Relaxed);
        }
        self.written.store(written + (count / CHANNELS) as u64, Ordering::Release);
        count
    }

    /// 填满 `output`，内容不足时补静音。只能由音频回调调用，不分配内存也不等待。
    pub fn read(&self, output: &mut [f32]) {
        if !self.is_flowing.load(Ordering::Acquire) {
            output.fill(0.0);
            return;
        }
        let written = self.written.load(Ordering::Acquire);
        let read = self.played();
        let wanted = (output.len() / CHANNELS) as u64;
        let count = written.saturating_sub(read).min(wanted);
        let start = self.index(read);
        let (content, silence) = output.split_at_mut(count as usize * CHANNELS);
        for (offset, sample) in content.iter_mut().enumerate() {
            *sample = f32::from_bits(self.samples[(start + offset) % self.samples.len()].load(Ordering::Relaxed));
        }
        silence.fill(0.0);
        self.read.store(read + count, Ordering::Release);
        if count < wanted {
            self.is_flowing.store(false, Ordering::Release);
        }
    }

    pub fn start(&self) {
        self.is_flowing.store(true, Ordering::Release);
    }

    pub fn stop(&self) {
        self.is_flowing.store(false, Ordering::Release);
    }

    pub fn is_flowing(&self) -> bool {
        self.is_flowing.load(Ordering::Acquire)
    }

    /// 丢掉还没播放的内容。
    pub fn discard(&self) {
        self.discarded.store(self.written.load(Ordering::Relaxed), Ordering::Release);
    }

    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    /// 已经交给系统的位置。
    pub fn played(&self) -> u64 {
        self.read.load(Ordering::Acquire).max(self.discarded.load(Ordering::Acquire))
    }

    pub fn buffered(&self) -> u64 {
        self.written().saturating_sub(self.played())
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    fn index(&self, frame: u64) -> usize {
        (frame % self.capacity) as usize * CHANNELS
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, thread};

    use super::*;
    use crate::allocations;

    fn frames(range: std::ops::Range<u32>) -> Vec<f32> {
        range.flat_map(|frame| [frame as f32, -(frame as f32)]).collect()
    }

    fn take(ring: &Ring, count: usize) -> Vec<f32> {
        let mut output = vec![9.0; count * CHANNELS];
        ring.read(&mut output);
        output
    }

    #[test]
    fn content_comes_out_in_order_across_the_end_of_the_buffer() {
        let ring = Ring::new(8);
        ring.start();
        for start in (0..60).step_by(6) {
            assert_eq!(ring.write(&frames(start..start + 6)), 12);
            assert_eq!(take(&ring, 6), frames(start..start + 6));
        }
        assert_eq!((ring.written(), ring.played()), (60, 60));
    }

    #[test]
    fn a_full_buffer_accepts_only_what_fits() {
        let ring = Ring::new(4);
        assert_eq!(ring.write(&frames(0..6)), 8);
        assert_eq!(ring.write(&frames(4..6)), 0);
    }

    #[test]
    fn nothing_is_consumed_while_stopped() {
        let ring = Ring::new(8);
        ring.write(&frames(1..5));
        assert_eq!(take(&ring, 2), [0.0; 4]);
        ring.start();
        assert_eq!(take(&ring, 2), frames(1..3));
    }

    #[test]
    fn running_out_plays_silence_and_stops_until_restarted() {
        let ring = Ring::new(8);
        ring.start();
        ring.write(&frames(1..3));
        assert_eq!(take(&ring, 3), [1.0, -1.0, 2.0, -2.0, 0.0, 0.0]);
        assert!(!ring.is_flowing());
        ring.write(&frames(3..4));
        assert_eq!(take(&ring, 1), [0.0, 0.0]);
        ring.start();
        assert_eq!(take(&ring, 1), frames(3..4));
    }

    #[test]
    fn discarded_content_makes_room_at_once() {
        let ring = Ring::new(4);
        ring.write(&frames(0..4));
        ring.discard();
        assert_eq!((ring.buffered(), ring.played()), (0, 4));
        ring.write(&frames(10..12));
        ring.start();
        assert_eq!(take(&ring, 2), frames(10..12));
    }

    #[test]
    fn two_threads_exchange_everything_without_loss() {
        const TOTAL: u32 = 200_000;
        let ring = Arc::new(Ring::new(256));
        let writer = ring.clone();
        let thread = thread::spawn(move || {
            let content = frames(1..TOTAL + 1);
            let mut sent = 0;
            while sent < content.len() {
                sent += writer.write(&content[sent..]);
                writer.start();
            }
        });
        let mut expected = 1;
        let mut output = [0.0; 128];
        while expected <= TOTAL {
            ring.read(&mut output);
            for frame in output.chunks(CHANNELS).filter(|frame| frame[0] != 0.0) {
                assert_eq!(frame, [expected as f32, -(expected as f32)]);
                expected += 1;
            }
            if !ring.is_flowing() && ring.buffered() > 0 {
                ring.start();
            }
        }
        assert!(thread.join().is_ok());
    }

    #[test]
    fn the_audio_callback_never_allocates() {
        let ring = Ring::new(64);
        ring.write(&frames(0..64));
        ring.start();
        let mut output = [0.0; 48];
        let before = allocations::count();
        for _ in 0..8 {
            ring.read(&mut output);
        }
        assert_eq!(allocations::count(), before);
    }
}
