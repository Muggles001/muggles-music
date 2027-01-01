//! 与系统的媒体控制相连：播放面板、媒体键、音频焦点和后台保活。

use std::time::{Duration, Instant};

use platform::NowPlaying;
use tokio::sync::watch;

use crate::{PlayStatus, PlayerHandle, PlayerState, controller::Input};

/// 系统按播放速度自行推算进度，相差超过这么多才需要重新告知。
const MAX_DRIFT: Duration = Duration::from_millis(1500);

pub(crate) fn connect(handle: &PlayerHandle) {
    // 不能因为系统回调一直存在而让播放器无法关闭
    let commands = handle.commands.downgrade();
    platform::on_media_event_received(move |event| {
        if let Some(commands) = commands.upgrade()
            && commands.try_send(Input::System(event)).is_err()
        {
            log::warn!("播放器没有及时处理系统事件");
        }
    });
    tokio::spawn(show(handle.state()));
}

async fn show(mut state: watch::Receiver<PlayerState>) {
    let mut shown: Option<(NowPlaying, Instant)> = None;
    loop {
        let now = describe(&state.borrow_and_update(), shown.is_some());
        match (&now, &shown) {
            (Some(now), Some((last, at))) if !has_changed(now, last, *at) => {}
            (Some(now), _) => {
                platform::show_playback(now);
                shown = Some((now.clone(), Instant::now()));
            }
            (None, Some(_)) => {
                platform::hide_playback();
                shown = None;
            }
            (None, None) => {}
        }
        if state.changed().await.is_err() {
            platform::hide_playback();
            return;
        }
    }
}

/// 第一次开始播放后才显示；停止后返回 `None`。因失败而暂停时继续显示，以便用媒体键重试。
fn describe(state: &PlayerState, is_shown: bool) -> Option<NowPlaying> {
    let song = state.song()?;
    let is_playing = matches!(state.status, PlayStatus::Playing | PlayStatus::Buffering);
    (is_playing || (is_shown && (state.is_loaded || state.failure.is_some()))).then(|| NowPlaying {
        title: song.name().unwrap_or_default().into_owned(),
        artist: song.singer().unwrap_or_default().into_owned(),
        duration_ms: state.duration_ms,
        position_ms: state.position_ms(),
        is_playing,
        is_buffering: state.status == PlayStatus::Buffering,
    })
}

fn has_changed(now: &NowPlaying, last: &NowPlaying, at: Instant) -> bool {
    let moved = if last.is_playing && !last.is_buffering { at.elapsed() } else { Duration::ZERO };
    let expected = last.position_ms + moved.as_millis() as u64;
    let is_same = *now == NowPlaying { position_ms: now.position_ms, ..last.clone() };
    !is_same || now.position_ms.abs_diff(expected) > MAX_DRIFT.as_millis() as u64
}
