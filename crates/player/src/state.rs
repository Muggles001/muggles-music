use std::{sync::Arc, time::Instant};

use model::{MusicPlatform, Quality, Song};

use crate::{PlayMode, PlayerError, SleepStatus, SleepTimer};

/// 对播放器的操作。
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum PlayerCommand {
    /// 换成新的队列并播放其中第 `start` 首。`name` 是歌单或榜单的名称。
    PlayQueue {
        songs: Vec<Song>,
        start: usize,
        name: String,
    },
    /// 播放队列中的第几首。
    PlayAt(usize),
    Play,
    Pause,
    Toggle,
    /// 跳到指定的毫秒数。
    Seek(u64),
    Next,
    Previous,
    SetMode(PlayMode),
    /// 为空时关闭定时。
    SetSleepTimer(Option<SleepTimer>),
    /// 停止播放并释放设备和网络，队列和进度保留。
    Stop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlayStatus {
    /// 队列为空。
    #[default]
    Idle,
    /// 正在获取地址或等待数据，准备好后自动播放。
    Buffering,
    Playing,
    Paused,
}

/// 界面显示播放情况需要的全部内容。
#[derive(Clone, Debug)]
pub struct PlayerState {
    pub queue: Arc<[Song]>,
    /// 当前歌曲在 `queue` 中的位置。
    pub current: Option<usize>,
    pub mode: PlayMode,
    pub status: PlayStatus,
    pub duration_ms: Option<u64>,
    pub sleep_timer: Option<SleepStatus>,
    /// 停在当前歌曲上的原因。
    pub failure: Option<Arc<PlayerError>>,
    /// 原平台没有可用地址，正在播放这个平台上的同一首歌。
    pub replaced_by: Option<MusicPlatform>,
    /// 正在占用网络或播放设备；停止播放后为否。
    pub(crate) is_loaded: bool,
    pub(crate) position_ms: u64,
    pub(crate) position_at: Instant,
}

impl PlayerState {
    pub fn song(&self) -> Option<&Song> {
        self.queue.get(self.current?)
    }

    /// 此刻的播放位置。两次更新之间按时间推算，可以每帧调用。
    pub fn position_ms(&self) -> u64 {
        let moved = if self.status == PlayStatus::Playing { self.position_at.elapsed().as_millis() as u64 } else { 0 };
        let position = self.position_ms + moved;
        self.duration_ms.map_or(position, |duration| position.min(duration))
    }
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            queue: Arc::default(),
            current: None,
            mode: PlayMode::default(),
            status: PlayStatus::Idle,
            duration_ms: None,
            sleep_timer: None,
            failure: None,
            replaced_by: None,
            is_loaded: false,
            position_ms: 0,
            position_at: Instant::now(),
        }
    }
}

/// 需要提示用户的事。
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum PlayerEvent {
    /// 这首歌无法播放。开启自动跳过时会接着播放下一首。
    TrackFailed { song: Song, error: Arc<PlayerError> },
    /// 改用了其他平台上的同一首歌。
    SourceSwitched { song: Song, platform: MusicPlatform },
}

/// 播放器每次换歌时读取的设置。
#[derive(Clone, Copy)]
pub(crate) struct Preferences {
    pub quality: Quality,
    pub skips_failures: bool,
}
