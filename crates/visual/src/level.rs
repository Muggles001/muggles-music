use std::time::Duration;

/// 慢于此时长的帧肉眼可见。
const SLOW_FRAME: Duration = Duration::from_micros(33_400);
/// 更长的间隔是暂停绘制造成的，不代表设备慢。
const LONGEST_FRAME: Duration = Duration::from_millis(500);
const WINDOW: Duration = Duration::from_secs(5);
/// 刚打开页面时要上传图片和编译着色器，不计入。
const WARM_UP: Duration = Duration::from_secs(2);
/// 慢帧超过 1/20 时降级。
const ALLOWED_SLOW: u32 = 20;

/// 画面等级，由低到高。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VisualLevel {
    /// 静态背景，只有唱片和歌词会动。
    Basic,
    /// 没有光点和模糊。
    Reduced,
    Full,
}

impl VisualLevel {
    fn lower(self) -> Option<Self> {
        match self {
            Self::Full => Some(Self::Reduced),
            Self::Reduced => Some(Self::Basic),
            Self::Basic => None,
        }
    }

    /// 背景多久画一次。为空时只在颜色变化时画。
    pub(crate) fn backdrop_interval(self) -> Option<Duration> {
        match self {
            Self::Full => Some(Duration::from_millis(30)),
            Self::Reduced => Some(Duration::from_millis(46)),
            Self::Basic => None,
        }
    }
}

/// 帧耗时持续偏高时降低画面等级。不自动升回，避免来回跳动。
#[derive(Default)]
pub(crate) struct Governor {
    warmed: Duration,
    elapsed: Duration,
    frames: u32,
    slow: u32,
}

impl Governor {
    /// 换歌或重新打开页面后，开头几帧不计入。
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// 返回应降到的等级。
    pub fn record(&mut self, frame: Duration, level: VisualLevel) -> Option<VisualLevel> {
        if frame > LONGEST_FRAME {
            self.restart();
            return None;
        }
        if self.warmed < WARM_UP {
            self.warmed += frame;
            return None;
        }
        self.elapsed += frame;
        self.frames += 1;
        self.slow += u32::from(frame > SLOW_FRAME);
        if self.elapsed < WINDOW {
            return None;
        }
        let is_slow = self.slow * ALLOWED_SLOW > self.frames;
        (self.elapsed, self.frames, self.slow) = (Duration::ZERO, 0, 0);
        if is_slow { level.lower() } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(governor: &mut Governor, seconds: u64, slow_every: usize) -> Option<VisualLevel> {
        let mut elapsed = Duration::ZERO;
        for index in 1.. {
            let frame = Duration::from_millis(if index % slow_every == 0 { 40 } else { 16 });
            elapsed += frame;
            if elapsed > Duration::from_secs(seconds) {
                return None;
            }
            if let Some(level) = governor.record(frame, VisualLevel::Full) {
                return Some(level);
            }
        }
        None
    }

    #[test]
    fn many_slow_frames_lower_the_level() {
        assert_eq!(run(&mut Governor::default(), 8, 10), Some(VisualLevel::Reduced));
        assert_eq!(run(&mut Governor::default(), 30, 40), None);
    }

    #[test]
    fn loading_and_pauses_do_not_count() {
        let mut governor = Governor::default();
        for _ in 0..40 {
            assert_eq!(governor.record(Duration::from_millis(50), VisualLevel::Full), None);
        }
        assert_eq!(governor.record(Duration::from_secs(60), VisualLevel::Full), None);
        assert_eq!(run(&mut governor, 30, 40), None);
    }

    #[test]
    fn the_lowest_level_stays() {
        let mut governor = Governor::default();
        for _ in 0..1000 {
            assert_eq!(governor.record(Duration::from_millis(50), VisualLevel::Basic), None);
        }
    }
}
