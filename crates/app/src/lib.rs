//! 启动与装配，唯一知道所有模块的地方。
#![cfg(target_os = "android")]

mod core;

use std::{
    error::Error,
    os::unix::net::UnixStream,
    path::Path,
    sync::{Arc, mpsc},
    thread,
};

use android_activity::AndroidApp;
use android_logger::{Config, FilterBuilder};
use log::LevelFilter;
use net::{Http, NetConfig, NetError};

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    start_logging();
    let data_dir = app.internal_data_path().and_then(|files| files.parent().map(Path::to_owned));
    let (sender, services) = mpsc::channel();
    // 打开数据会读写磁盘，不能占用界面线程
    let startup = thread::spawn(move || {
        match data_dir.ok_or_else(|| "没有数据目录".into()).and_then(|dir| core::start(&dir)) {
            // 界面可能已经关闭，此时不需要再送去
            Ok(ready) => drop(ready.map(|services| sender.send(services))),
            Err(error) => log::error!("启动失败: {error}"),
        }
    });
    let shown = ui::run(app, services);
    let _ = startup.join();
    match shown {
        Ok(level) => drop(level.map(core::keep_level)),
        Err(error) => log::error!("无法显示界面: {error}"),
    }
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

fn http() -> Result<Http, NetError> {
    Http::new(NetConfig { proxy: Some(Arc::new(platform::system_proxy)), ..NetConfig::default() })
}

fn start_logging() {
    // 解码库每打开一个文件都会输出细节
    let mut filter = FilterBuilder::new();
    filter.filter_level(LevelFilter::Info).filter_module("symphonia", LevelFilter::Error);
    let config = Config::default().with_max_level(LevelFilter::Info).with_tag("muggles").with_filter(filter.build());
    android_logger::init_once(config);
}
