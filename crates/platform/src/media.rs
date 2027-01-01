/// 系统要求播放器做的事：遥控器媒体键、系统播放面板和其他应用出声。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MediaEvent {
    Play,
    Pause,
    Next,
    Previous,
    /// 跳到指定的毫秒数。
    Seek(u64),
    Stop,
    /// 其他应用开始长时间播放，不应自动继续。
    FocusLost,
    /// 其他应用短暂出声，结束后会收到 [`Self::FocusReturned`]。
    FocusPaused,
    FocusReturned,
    /// 耳机或音响断开，继续播放会从电视喇叭外放。
    OutputRemoved,
    /// 用户从最近任务中移除了应用。
    TaskRemoved,
}

/// 显示在系统播放面板和通知中的内容。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<u64>,
    pub position_ms: u64,
    /// 用户希望正在播放，包括等待数据的时候。
    pub is_playing: bool,
    pub is_buffering: bool,
}
