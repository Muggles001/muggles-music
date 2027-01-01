//! 数据、音源和播放器。随进程存在，界面关闭后仍可在后台播放，再次打开时继续使用。

use std::{
    error::Error,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use catalog::{Catalog, CatalogError};
use platform::DeviceTier;
use player::{Player, PlayerDeps, PlayerHandle};
use source::Sources;
use store::Store;
use tokio::runtime::{Builder, Runtime};

const WORKERS: usize = 2;
const MIB: usize = 1024 * 1024;

static CORE: Mutex<Option<Core>> = Mutex::new(None);

struct Core {
    /// 尚未选择使用方式时为空。
    player: Option<PlayerHandle>,
    _runtime: Runtime,
}

/// 首次启动时读取数据并恢复播放队列，之后的调用没有作用。
pub(crate) fn start(data_dir: &Path) -> Result<(), Box<dyn Error>> {
    let mut core = CORE.lock().unwrap_or_else(PoisonError::into_inner);
    if core.is_none() {
        *core = Some(open(data_dir)?);
    }
    let queue = core.iter().filter_map(|core| core.player.as_ref()).map(|player| player.state().borrow().queue.len());
    log::info!("播放队列 {} 首", queue.sum::<usize>());
    Ok(())
}

fn open(data_dir: &Path) -> Result<Core, Box<dyn Error>> {
    let opened = Store::open(data_dir)?;
    let store = Arc::new(opened.store);
    let http = crate::http()?;
    let lists = store.library().load()?;
    let sources = Arc::new(Sources::open(store.clone(), http.clone(), Box::new(platform::spawn_source_process))?);
    let tier = platform::device_tier();
    log::info!(
        "数据已就绪: 默认 {}，收藏 {}，自建歌单 {}，音源平台 {}，设备 {tier:?}，提示 {:?}",
        lists.default_list.len(),
        lists.love_list.len(),
        lists.user_list.len(),
        sources.platforms().len(),
        opened.notices
    );

    let runtime = Builder::new_multi_thread().worker_threads(WORKERS).enable_all().build()?;
    let entered = runtime.enter();
    let player = match Catalog::connect(store.clone(), http.clone()) {
        Ok(catalog) => {
            let read_ahead = if tier == DeviceTier::Low { 8 * MIB } else { 16 * MIB };
            Some(Player::start(PlayerDeps { store, http, catalog: Arc::new(catalog), sources, read_ahead })?)
        }
        Err(CatalogError::NotConfigured) => None,
        Err(error) => return Err(error.into()),
    };
    drop(entered);
    Ok(Core { player, _runtime: runtime })
}
