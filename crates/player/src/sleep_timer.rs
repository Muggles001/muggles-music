use std::time::Duration;

use tokio::time::Instant;

/// 睡眠定时的选项。到时后暂停播放。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SleepTimer {
    Minutes(u32),
    /// 自然播完这么多首后暂停；手动切歌不计入。
    Songs(u32),
}

impl SleepTimer {
    /// 可选的全部值，按界面显示的顺序排列。
    pub const CHOICES: [Self; 7] = [
        Self::Minutes(30),
        Self::Minutes(60),
        Self::Minutes(90),
        Self::Songs(1),
        Self::Songs(3),
        Self::Songs(5),
        Self::Songs(10),
    ];
}

/// 正在运行的睡眠定时。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SleepStatus {
    pub timer: SleepTimer,
    deadline: Option<Instant>,
    songs_left: u32,
}

impl SleepStatus {
    /// 不在 [`SleepTimer::CHOICES`] 中的值返回 `None`。
    pub(crate) fn start(timer: SleepTimer) -> Option<Self> {
        let (deadline, songs_left) = match timer {
            SleepTimer::Minutes(minutes) => (Some(Instant::now() + Duration::from_secs(u64::from(minutes) * 60)), 0),
            SleepTimer::Songs(songs) => (None, songs),
        };
        SleepTimer::CHOICES.contains(&timer).then_some(Self { timer, deadline, songs_left })
    }

    /// 剩余的分钟数（向上取整）或歌曲数。
    pub fn remaining(&self) -> u32 {
        match self.deadline {
            Some(deadline) => deadline.saturating_duration_since(Instant::now()).as_millis().div_ceil(60_000) as u32,
            None => self.songs_left,
        }
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// 播完当前歌曲后就该停止。
    pub(crate) fn ends_with_this_song(&self) -> bool {
        self.songs_left == 1
    }

    /// 一首歌自然播完。返回更新后的状态，到时则返回 `None`。
    pub(crate) fn song_finished(self) -> Option<Self> {
        if self.deadline.is_some() {
            return Some(self);
        }
        let songs_left = self.songs_left.saturating_sub(1);
        (songs_left > 0).then_some(Self { songs_left, ..self })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn minutes_left_are_rounded_up() {
        let status = SleepStatus::start(SleepTimer::Minutes(30)).unwrap();
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(status.remaining(), 30);
        tokio::time::advance(Duration::from_secs(29 * 60)).await;
        assert_eq!(status.remaining(), 1);
        assert_eq!(status.song_finished(), Some(status));
    }

    #[tokio::test(start_paused = true)]
    async fn song_timer_counts_finished_songs() {
        let status = SleepStatus::start(SleepTimer::Songs(3)).unwrap();
        let status = status.song_finished().unwrap();
        assert_eq!((status.remaining(), status.ends_with_this_song()), (2, false));
        let status = status.song_finished().unwrap();
        assert!(status.ends_with_this_song());
        assert_eq!(status.song_finished(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn only_listed_choices_are_accepted() {
        assert_eq!(SleepStatus::start(SleepTimer::Minutes(15)), None);
        assert_eq!(SleepStatus::start(SleepTimer::Songs(2)), None);
    }
}
