//! 界面：页面、按键和画面的摆放。
//!
//! 唯一入口是 [`run`]，在主线程调用，直到界面关闭才返回。所需的服务可以稍后送来，
//! 在那之前显示空的播放页。界面关闭后音乐继续播放。
#![deny(unsafe_code)]
// 界面只在安卓上运行
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

mod cover;
mod player_page;
#[allow(unsafe_code)]
mod surface;

use std::sync::Arc;

use catalog::Catalog;
use player::PlayerHandle;
use tokio::runtime::Handle;
pub use visual::VisualLevel;

// 生成的代码不受本项目的约定限制
#[allow(unsafe_code, clippy::all, clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod generated {
    slint::include_modules!();
}

/// 界面使用的服务。
pub struct Services {
    pub player: PlayerHandle,
    pub catalog: Arc<Catalog>,
    pub runtime: Handle,
    /// 画面从这个等级开始，设备跟不上时自动降低。
    pub level: VisualLevel,
    pub with_translation: bool,
}

#[cfg(target_os = "android")]
pub use android::run;

#[cfg(target_os = "android")]
mod android {
    use std::{cell::RefCell, rc::Rc, sync::mpsc, time::Duration};

    use slint::{
        ComponentHandle, PlatformError, RenderingState, Timer, TimerMode,
        android::{
            AndroidApp,
            android_activity::{MainEvent, PollEvent},
        },
    };

    use crate::{Services, VisualLevel, generated::MainWindow, player_page::PlayerPage};

    const FRAME: Duration = Duration::from_millis(16);

    /// 显示界面。`services` 准备好后送来一次。返回关闭时的画面等级，下次应从它开始。
    pub fn run(app: AndroidApp, services: mpsc::Receiver<Services>) -> Result<Option<VisualLevel>, PlatformError> {
        let page = Rc::new(RefCell::new(PlayerPage::new(services)));
        let listener = page.clone();
        let on_event = move |event: &PollEvent<'_>| match event {
            PollEvent::Main(MainEvent::Resume { .. }) => listener.borrow_mut().set_shown(true),
            PollEvent::Main(MainEvent::Pause) => listener.borrow_mut().set_shown(false),
            _ => {}
        };
        slint::android::init_with_event_listener(app, on_event)
            .map_err(|error| PlatformError::Other(error.to_string()))?;
        let window = MainWindow::new()?;

        let toggled = page.clone();
        window.on_toggle(move || toggled.borrow().toggle());

        let (drawn, weak) = (page.clone(), window.as_weak());
        let on_render = move |state, api: &slint::GraphicsAPI<'_>| {
            let Some(window) = weak.upgrade() else { return };
            let mut page = drawn.borrow_mut();
            match state {
                RenderingState::RenderingSetup => page.attach(&window, api),
                RenderingState::BeforeRendering => page.draw(&window),
                RenderingState::RenderingTeardown => page.detach(&window),
                _ => {}
            }
        };
        window.window().set_rendering_notifier(on_render).map_err(|error| PlatformError::Other(error.to_string()))?;

        let (ticked, weak) = (page.clone(), window.as_weak());
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, FRAME, move || {
            if let Some(window) = weak.upgrade().filter(|_| ticked.borrow().is_shown()) {
                window.window().request_redraw();
            }
        });

        let mut result = window.run();
        // 系统收回画面时可能正好在提交一帧，事件循环会因此出错退出；继续运行即可恢复
        while let Err(error) = result {
            log::warn!("界面出错后继续: {error}");
            result = slint::run_event_loop();
        }
        let level = page.borrow().level();
        Ok(level)
    }
}
