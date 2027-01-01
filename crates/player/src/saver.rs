//! 在后台保存队列和进度，下次启动时恢复。

use std::{sync::Arc, time::Duration};

use model::Song;
use store::{Store, StoreError, keys};
use tokio::{sync::watch, task::spawn_blocking, time::sleep};

use crate::PlayMode;

/// 播放中断电时最多丢失这么久的进度；写得更勤会磨损电视的闪存。
pub(crate) const SAVE_EVERY: Duration = Duration::from_secs(15);

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pub songs: Arc<[Song]>,
    pub queue_name: String,
    pub current: usize,
    pub position_ms: u64,
    pub mode: PlayMode,
}

/// 只保存最新的内容，写入较慢时中间的会被跳过。播放器关闭后保存最后一次并退出。
pub(crate) async fn run(store: Arc<Store>, mut latest: watch::Receiver<Snapshot>) {
    let mut saved_songs = latest.borrow_and_update().songs.clone();
    while latest.changed().await.is_ok() {
        let snapshot = latest.borrow_and_update().clone();
        let is_new_queue = !Arc::ptr_eq(&saved_songs, &snapshot.songs);
        let songs = snapshot.songs.clone();
        let target = store.clone();
        match spawn_blocking(move || save(&target, &snapshot, is_new_queue)).await {
            Ok(Ok(())) => saved_songs = songs,
            Ok(Err(error)) => {
                log::warn!("无法保存播放进度: {error}");
                sleep(SAVE_EVERY).await;
            }
            Err(_) => return,
        }
    }
}

fn save(store: &Store, snapshot: &Snapshot, is_new_queue: bool) -> Result<(), StoreError> {
    if is_new_queue {
        store.session().save_queue(&snapshot.songs)?;
        store.settings().set(&keys::LAST_PLAYLIST_NAME, &snapshot.queue_name)?;
    }
    store.session().save_progress(snapshot.current, snapshot.position_ms, snapshot.mode.code())
}
