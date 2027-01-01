//! 启动与装配，唯一知道所有模块的地方。
#![cfg(target_os = "android")]

use std::{error::Error, os::unix::net::UnixStream, path::Path, sync::Arc, thread};

use android_activity::{AndroidApp, MainEvent, PollEvent};
use log::LevelFilter;
use net::{Http, NetConfig, NetError};
use source::Sources;
use store::Store;

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    start_logging();
    // 打开数据会读写磁盘，不能占用界面线程
    let data_dir = app.internal_data_path().and_then(|files| files.parent().map(Path::to_owned));
    let startup = thread::spawn(move || {
        let result = data_dir.ok_or_else(|| "没有数据目录".into()).and_then(|dir| start(&dir));
        if let Err(error) = result {
            log::error!("启动失败: {error}");
        }
    });

    let mut running = true;
    while running {
        app.poll_events(None, |event| running = !matches!(event, PollEvent::Main(MainEvent::Destroy)));
    }
    let _ = startup.join();
}

/// 脚本进程的入口。
#[unsafe(no_mangle)]
fn source_main(stream: UnixStream) {
    start_logging();
    let result = http()
        .map_err(Into::into)
        .and_then(|http| source::run_scripts(stream, http, platform::exit_process).map_err(Box::<dyn Error>::from));
    if let Err(error) = result {
        log::error!("脚本进程出错: {error}");
    }
}

fn start(data_dir: &Path) -> Result<(), Box<dyn Error>> {
    let opened = Store::open(data_dir)?;
    let store = Arc::new(opened.store);
    let lists = store.library().load()?;
    let sources = Sources::open(store, http()?, Box::new(platform::spawn_source_process))?;
    log::info!(
        "数据已就绪: 默认 {}，收藏 {}，自建歌单 {}，音源平台 {}，设备 {:?}，提示 {:?}",
        lists.default_list.len(),
        lists.love_list.len(),
        lists.user_list.len(),
        sources.platforms().len(),
        platform::device_tier(),
        opened.notices
    );
    Ok(())
}

fn http() -> Result<Http, NetError> {
    Http::new(NetConfig { proxy: Some(Arc::new(platform::system_proxy)), ..NetConfig::default() })
}

fn start_logging() {
    android_logger::init_once(android_logger::Config::default().with_max_level(LevelFilter::Info).with_tag("muggles"));
}
