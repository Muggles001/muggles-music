//! 与 `NativeBridge.java` 一一对应。Java 调用的函数都经过 `with_env`，崩溃不会越过语言边界。

use std::{
    io,
    os::{
        fd::{FromRawFd, IntoRawFd},
        unix::net::UnixStream,
    },
    panic::{AssertUnwindSafe, catch_unwind},
    sync::OnceLock,
    thread,
};

use jni::{
    Env, EnvUnowned, JValue, JavaVM,
    errors::{Error, LogErrorAndDefault},
    jni_mangle, jni_sig, jni_str,
    objects::{JClass, JLongArray, JString},
    refs::Global,
    sys::jint,
};

use crate::DeviceTier;

/// 脚本引擎自身最多用 1 MB，其余留给解析和加密。
const SOURCE_STACK_BYTES: usize = 4 * 1024 * 1024;

/// 自建线程只能找到系统类，因此由 Java 一侧把这个类交过来保存。
static BRIDGE: OnceLock<Global<JClass<'static>>> = OnceLock::new();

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
