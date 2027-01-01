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
use store::{Store, keys};
use tokio::runtime::{Builder, Runtime};
use ui::{Services, VisualLevel};

const WORKERS: usize = 2;
const MIB: usize = 1024 * 1024;

static CORE: Mutex<Option<Core>> = Mutex::new(None);

struct Core {
    /// 尚未选择使用方式时为空。
    player: Option<(PlayerHandle, Arc<Catalog>)>,
    store: Arc<Store>,
    /// 画面等级。降低后一直保留到应用退出，不必每次打开都先卡顿几秒。
    level: VisualLevel,
    runtime: Runtime,
}

/// 首次启动时读取数据并恢复播放队列，之后直接使用已有的。返回界面需要的服务，尚未设置时为空。
pub(crate) fn start(data_dir: &Path) -> Result<Option<Services>, Box<dyn Error>> {
    let mut core = CORE.lock().unwrap_or_else(PoisonError::into_inner);
    let core = match &mut *core {
        Some(core) => core,
        empty => empty.insert(open(data_dir)?),
    };
    let Some((player, catalog)) = &core.player else { return Ok(None) };
    log::info!("播放队列 {} 首", player.state().borrow().queue.len());
    Ok(Some(Services {
        player: player.clone(),
        catalog: catalog.clone(),
        runtime: core.runtime.handle().clone(),
        level: core.level,
        with_translation: core.store.settings().get(&keys::LYRIC_TRANSLATION)?,
    }))
}

/// 记住界面关闭时的画面等级。
pub(crate) fn keep_level(level: VisualLevel) {
    if let Some(core) = &mut *CORE.lock().unwrap_or_else(PoisonError::into_inner) {
        core.level = level;
    }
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
            let (catalog, store) = (Arc::new(catalog), store.clone());
            let deps = PlayerDeps { store, http, catalog: catalog.clone(), sources, read_ahead };
            Some((Player::start(deps)?, catalog))
        }
        Err(CatalogError::NotConfigured) => None,
        Err(error) => return Err(error.into()),
    };
    drop(entered);
    let level = if tier == DeviceTier::Low { VisualLevel::Reduced } else { VisualLevel::Full };
    Ok(Core { player, store, level, runtime })
}
