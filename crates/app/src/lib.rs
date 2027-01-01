//! 启动与装配，唯一知道所有模块的地方。
#![cfg(target_os = "android")]

mod core;

use std::{error::Error, os::unix::net::UnixStream, path::Path, sync::Arc, thread};

use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use android_logger::{Config, FilterBuilder};
use log::LevelFilter;
use net::{Http, NetConfig, NetError};

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    start_logging();
    // 打开数据会读写磁盘，不能占用界面线程
    let data_dir = app.internal_data_path().and_then(|files| files.parent().map(Path::to_owned));
    let startup = thread::spawn(move || {
        let result = data_dir.ok_or_else(|| "没有数据目录".into()).and_then(|dir| core::start(&dir));
        if let Err(error) = result {
            log::error!("启动失败: {error}");
        }
    });

    let mut running = true;
    while running {
        app.poll_events(None, |event| match event {
            PollEvent::Main(MainEvent::Destroy) => running = false,
            PollEvent::Main(MainEvent::InputAvailable) => return_input(&app),
            _ => {}
        });
    }
    let _ = startup.join();
}

/// 把按键交还系统处理，例如返回和媒体键。一直不读取会被系统当作没有响应。
fn return_input(app: &AndroidApp) {
    match app.input_events_iter() {
        Ok(mut events) => while events.next(|_| InputStatus::Unhandled) {},
        Err(error) => log::warn!("无法读取按键: {error}"),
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
