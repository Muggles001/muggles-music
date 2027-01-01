//! 与 `NativeBridge.java` 一一对应。Java 调用的函数都经过 `with_env`，崩溃不会越过语言边界。

use std::{
    io,
    os::{
        fd::{FromRawFd, IntoRawFd},
        unix::net::UnixStream,
    },
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, OnceLock, PoisonError, RwLock},
    thread,
};

use jni::{
    Env, EnvUnowned, JValue, JavaVM,
    errors::{Error, LogErrorAndDefault},
    jni_mangle, jni_sig, jni_str,
    objects::{JClass, JLongArray, JString},
    refs::Global,
    sys::{jint, jlong},
};

use crate::{DeviceTier, MediaEvent, NowPlaying};

/// 脚本引擎自身最多用 1 MB，其余留给解析和加密。
const SOURCE_STACK_BYTES: usize = 4 * 1024 * 1024;

/// 自建线程只能找到系统类，因此由 Java 一侧把这个类交过来保存。
static BRIDGE: OnceLock<Global<JClass<'static>>> = OnceLock::new();

type MediaListener = Arc<dyn Fn(MediaEvent) + Send + Sync>;
static MEDIA_LISTENER: RwLock<Option<MediaListener>> = RwLock::new(None);

unsafe extern "Rust" {
    fn source_main(stream: UnixStream);
}

#[jni_mangle("top.boluofan.musictv.NativeBridge")]
pub fn attach<'local>(mut env: EnvUnowned<'local>, class: JClass<'local>) {
    env.with_env(|env| -> Result<(), Error> {
        let class = env.new_global_ref(class)?;
        BRIDGE.get_or_init(|| class);
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

/// 在新线程运行音源脚本，无论怎样结束都退出所在的进程。
#[jni_mangle("top.boluofan.musictv.NativeBridge")]
pub fn run_source<'local>(mut env: EnvUnowned<'local>, _class: JClass<'local>, socket: jint) {
    env.with_env(|_| -> Result<(), Error> {
        // SAFETY: Java 一侧已用 detachFd 交出所有权，不再使用这个描述符。
        let stream = unsafe { UnixStream::from_raw_fd(socket) };
        let run = move || {
            // SAFETY: 由 app 定义，签名与上面的声明相同。
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { source_main(stream) }));
            exit_process();
        };
        if thread::Builder::new().name("source".to_owned()).stack_size(SOURCE_STACK_BYTES).spawn(run).is_err() {
            exit_process();
        }
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

#[jni_mangle("top.boluofan.musictv.NativeBridge")]
pub fn on_media_event<'local>(mut env: EnvUnowned<'local>, _class: JClass<'local>, event: jint, position_ms: jlong) {
    env.with_env(|_| -> Result<(), Error> {
        let listener = MEDIA_LISTENER.read().unwrap_or_else(PoisonError::into_inner).clone();
        if let (Some(listener), Some(event)) = (listener, media_event(event, position_ms)) {
            listener(event);
        }
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

fn media_event(event: jint, position_ms: jlong) -> Option<MediaEvent> {
    Some(match event {
        1 => MediaEvent::Play,
        2 => MediaEvent::Pause,
        3 => MediaEvent::Next,
        4 => MediaEvent::Previous,
        5 => MediaEvent::Seek(u64::try_from(position_ms).unwrap_or(0)),
        6 => MediaEvent::Stop,
        7 => MediaEvent::FocusLost,
        8 => MediaEvent::FocusPaused,
        9 => MediaEvent::FocusReturned,
        10 => MediaEvent::OutputRemoved,
        11 => MediaEvent::TaskRemoved,
        _ => return None,
    })
}

/// 接收系统的播放操作，替换之前设置的。`listener` 在系统线程上运行，不能阻塞。
pub fn on_media_event_received(listener: impl Fn(MediaEvent) + Send + Sync + 'static) {
    *MEDIA_LISTENER.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(listener));
}

/// 在系统播放面板中显示，并让应用在后台继续运行。正在播放时会取得音频焦点。
pub fn show_playback(playing: &NowPlaying) {
    let shown = call(|env, bridge| {
        let (title, artist) = (env.new_string(&playing.title)?, env.new_string(&playing.artist)?);
        let arguments = [
            JValue::Object(&title),
            JValue::Object(&artist),
            JValue::Long(playing.duration_ms.map_or(-1, |duration| duration as jlong)),
            JValue::Long(playing.position_ms as jlong),
            JValue::Bool(playing.is_playing),
            JValue::Bool(playing.is_buffering),
        ];
        let signature = jni_sig!("(Ljava/lang/String;Ljava/lang/String;JJZZ)V");
        env.call_static_method(bridge, jni_str!("showPlayback"), signature, &arguments)?.v()
    });
    if let Err(error) = shown {
        log::warn!("无法更新系统播放状态: {error}");
    }
}

/// 从系统播放面板中移除，不再保持后台运行。
pub fn hide_playback() {
    let hidden =
        call(|env, bridge| env.call_static_method(bridge, jni_str!("hidePlayback"), jni_sig!("()V"), &[])?.v());
    if let Err(error) = hidden {
        log::warn!("无法移除系统播放状态: {error}");
    }
}

/// 系统的 API 级别，读取失败时为 0。
pub fn sdk_version() -> i32 {
    call(|env, _| env.get_static_field(jni_str!("android/os/Build$VERSION"), jni_str!("SDK_INT"), jni_sig!("I"))?.i())
        .unwrap_or(0)
}

/// 让当前线程优先运行，避免界面繁忙时声音断续。
pub fn raise_audio_priority() {
    /// 与系统为音频线程规定的 `THREAD_PRIORITY_AUDIO` 相同。
    const AUDIO: i32 = -16;
    // SAFETY: 只影响当前线程，没有内存方面的前置条件。
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, AUDIO) } != 0 {
        log::info!("无法提高播放线程的优先级");
    }
}

/// 立即结束当前进程，不执行清理：其他线程可能还在运行，清理反而会崩溃。
pub fn exit_process() {
    // SAFETY: 没有前置条件，且不会返回。
    unsafe { libc::_exit(0) }
}

/// 启动一个新的脚本进程。上一个进程的连接须已关闭，这里会等它退出。
pub fn spawn_source_process() -> io::Result<UnixStream> {
    let (ours, theirs) = UnixStream::pair()?;
    let started = call(|env, bridge| {
        let socket = JValue::Int(theirs.into_raw_fd());
        env.call_static_method(bridge, jni_str!("startSource"), jni_sig!("(I)Z"), &[socket])?.z()
    });
    match started {
        Ok(true) => Ok(ours),
        Ok(false) => Err(io::Error::other("系统拒绝启动脚本进程")),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// 访问 `url` 时应使用的系统代理。
pub fn system_proxy(url: &str) -> Option<String> {
    call(|env, bridge| {
        let url = env.new_string(url)?;
        let signature = jni_sig!("(Ljava/lang/String;)Ljava/lang/String;");
        let proxy = env.call_static_method(bridge, jni_str!("proxyFor"), signature, &[JValue::Object(&url)])?.l()?;
        if proxy.is_null() {
            return Ok(None);
        }
        env.cast_local::<JString>(proxy)?.try_to_string(env).map(Some)
    })
    .unwrap_or_else(|error| {
        log::warn!("无法读取系统代理: {error}");
        None
    })
}

/// 读取失败时按最低档处理。
pub fn device_tier() -> DeviceTier {
    let info = call(|env, bridge| {
        let info = env.call_static_method(bridge, jni_str!("deviceInfo"), jni_sig!("()[J"), &[])?.l()?;
        let mut values = [0; 3];
        env.cast_local::<JLongArray>(info)?.get_region(env, 0, &mut values)?;
        Ok(values)
    });
    match info {
        Ok([is_low_ram, gles_version, memory]) => {
            DeviceTier::classify(is_low_ram != 0, gles_version as u32, memory as u64)
        }
        Err(error) => {
            log::warn!("无法读取设备信息: {error}");
            DeviceTier::Low
        }
    }
}

fn call<T>(work: impl FnOnce(&mut Env<'_>, &JClass<'static>) -> Result<T, Error>) -> Result<T, Error> {
    let bridge = BRIDGE.get().ok_or(Error::UninitializedJavaVM)?;
    JavaVM::singleton()?.attach_current_thread(|env| work(env, bridge))
}
