//! OpenSL ES 只用到播放所需的几个函数。接口以函数表表示，用不到的项只占位置。

use std::{
    cell::UnsafeCell,
    ffi::c_void,
    ptr::{self, null},
    sync::Arc,
    time::Duration,
};

use super::{CHANNELS, Output, Ring};
use crate::PlayerError;

const QUEUED_BUFFERS: usize = 4;
const BUFFER_MILLIS: u32 = 50;

const PCM: u32 = 2;
const OUTPUT_MIX: u32 = 4;
const SIMPLE_BUFFER_QUEUE: u32 = 0x8000_07bd;
const FRONT_LEFT_AND_RIGHT: u32 = 0x1 | 0x2;
const LITTLE_ENDIAN: u32 = 2;
const STOPPED: u32 = 1;
const PAUSED: u32 = 2;
const PLAYING: u32 = 3;

type Code = u32;
type InterfaceId = *const c_void;
type Unused = *const c_void;
/// 每个接口都是指向函数表指针的指针，并作为第一个参数传回。
type Interface<T> = *const *const T;

#[repr(C)]
struct ObjectTable {
    realize: unsafe extern "C" fn(Interface<ObjectTable>, u32) -> Code,
    resume: Unused,
    get_state: Unused,
    get_interface: unsafe extern "C" fn(Interface<ObjectTable>, InterfaceId, *mut c_void) -> Code,
    register_callback: Unused,
    abort: Unused,
    destroy: unsafe extern "C" fn(Interface<ObjectTable>),
}

#[repr(C)]
struct EngineTable {
    create_led: Unused,
    create_vibra: Unused,
    create_player: unsafe extern "C" fn(
        Interface<EngineTable>,
        *mut Interface<ObjectTable>,
        *const Locator,
        *const Locator,
        u32,
        *const InterfaceId,
        *const u32,
    ) -> Code,
    create_recorder: Unused,
    create_midi: Unused,
    create_listener: Unused,
    create_group: Unused,
    create_mix: unsafe extern "C" fn(
        Interface<EngineTable>,
        *mut Interface<ObjectTable>,
        u32,
        *const InterfaceId,
        *const u32,
    ) -> Code,
}

#[repr(C)]
struct PlayTable {
    set_state: unsafe extern "C" fn(Interface<PlayTable>, u32) -> Code,
}

#[repr(C)]
struct QueueTable {
    enqueue: unsafe extern "C" fn(Interface<QueueTable>, *const c_void, u32) -> Code,
    clear: unsafe extern "C" fn(Interface<QueueTable>) -> Code,
    get_state: Unused,
    register_callback: unsafe extern "C" fn(
        Interface<QueueTable>,
        unsafe extern "C" fn(Interface<QueueTable>, *mut c_void),
        *mut c_void,
    ) -> Code,
}

/// 数据的来源或去向：位置说明加格式说明。
#[repr(C)]
struct Locator {
    place: *const c_void,
    format: *const c_void,
}

#[repr(C)]
struct QueuePlace {
    kind: u32,
    buffers: u32,
}

#[repr(C)]
struct MixPlace {
    kind: u32,
    mix: Interface<ObjectTable>,
}

#[repr(C)]
struct PcmFormat {
    kind: u32,
    channels: u32,
    milli_hertz: u32,
    bits: u32,
    container_bits: u32,
    channel_mask: u32,
    byte_order: u32,
}

#[link(name = "OpenSLES")]
unsafe extern "C" {
    static SL_IID_ENGINE: InterfaceId;
    static SL_IID_PLAY: InterfaceId;
    static SL_IID_ANDROIDSIMPLEBUFFERQUEUE: InterfaceId;
    #[link_name = "slCreateEngine"]
    fn create_engine(
        engine: *mut Interface<ObjectTable>,
        options: u32,
        option_list: *const c_void,
        interfaces: u32,
        ids: *const InterfaceId,
        required: *const u32,
    ) -> Code;
}

/// 系统对象，丢弃时销毁。
struct Object(Interface<ObjectTable>);

impl Object {
    fn create(create: impl FnOnce(*mut Interface<ObjectTable>) -> Code) -> Result<Self, PlayerError> {
        let mut object = null();
        check(create(&mut object))?;
        let object = Self(object);
        // SAFETY: 创建成功后 object 有效，且只初始化这一次。
        check(unsafe { ((**object.0).realize)(object.0, 0) })?;
        Ok(object)
    }

    /// `T` 必须是 `id` 对应的函数表。
    unsafe fn interface<T>(&self, id: InterfaceId) -> Result<Interface<T>, PlayerError> {
        let mut interface: Interface<T> = null();
        // SAFETY: 对象已初始化；接口指针写入同样大小的变量。类型由调用者保证。
        check(unsafe { ((**self.0).get_interface)(self.0, id, ptr::from_mut(&mut interface).cast()) })?;
        Ok(interface)
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: 对象有效，之后不再使用。播放器的销毁会等回调结束。
        unsafe { ((**self.0).destroy)(self.0) }
    }
}

/// 回调使用的数据。开始播放后只由回调访问。
struct Feed {
    ring: Arc<Ring>,
    buffers: [Vec<i16>; QUEUED_BUFFERS],
    mixed: Vec<f32>,
    next: usize,
}

impl Feed {
    /// 填好下一块并交给系统。不分配内存，也不等待。
    fn fill(&mut self, queue: Interface<QueueTable>) -> Code {
        self.ring.read(&mut self.mixed);
        let buffer = &mut self.buffers[self.next];
        for (output, sample) in buffer.iter_mut().zip(&self.mixed) {
            *output = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
        }
        self.next = (self.next + 1) % QUEUED_BUFFERS;
        let bytes = size_of_val(buffer.as_slice()) as u32;
        // SAFETY: queue 有效；buffer 在它播完前不会再被改写，因为队列中最多有 QUEUED_BUFFERS 块。
        unsafe { ((**queue).enqueue)(queue, buffer.as_ptr().cast(), bytes) }
    }
}

unsafe extern "C" fn on_buffer_played(queue: Interface<QueueTable>, feed: *mut c_void) {
    // SAFETY: feed 来自 open 中的 UnsafeCell，直到播放器销毁后才释放；回调不会并发执行。
    unsafe { (*feed.cast::<Feed>()).fill(queue) };
}

/// 字段按销毁顺序排列：播放器停止后才能释放它使用的输出和数据。
pub(super) struct OpenSlOutput {
    play: Interface<PlayTable>,
    queue: Interface<QueueTable>,
    _player: Object,
    _mix: Object,
    _engine: Object,
    feed: Box<UnsafeCell<Feed>>,
}

impl OpenSlOutput {
    pub fn open(rate: u32, ring: &Arc<Ring>) -> Result<Self, PlayerError> {
        let samples = (rate * BUFFER_MILLIS / 1000) as usize * CHANNELS;
        let feed = Box::new(UnsafeCell::new(Feed {
            ring: ring.clone(),
            buffers: std::array::from_fn(|_| vec![0; samples]),
            mixed: vec![0.0; samples],
            next: 0,
        }));
        // SAFETY: 各参数在调用期间有效，函数表类型与接口编号一一对应；
        // feed 的地址固定，并且晚于播放器释放。
        unsafe {
            let engine = Object::create(|engine| create_engine(engine, 0, null(), 0, null(), null()))?;
            let api = engine.interface::<EngineTable>(SL_IID_ENGINE)?;
            let mix = Object::create(|mix| ((**api).create_mix)(api, mix, 0, null(), null()))?;

            let place = QueuePlace { kind: SIMPLE_BUFFER_QUEUE, buffers: QUEUED_BUFFERS as u32 };
            let format = PcmFormat {
                kind: PCM,
                channels: CHANNELS as u32,
                milli_hertz: rate * 1000,
                bits: 16,
                container_bits: 16,
                channel_mask: FRONT_LEFT_AND_RIGHT,
                byte_order: LITTLE_ENDIAN,
            };
            let source = Locator { place: ptr::from_ref(&place).cast(), format: ptr::from_ref(&format).cast() };
            let place = MixPlace { kind: OUTPUT_MIX, mix: mix.0 };
            let target = Locator { place: ptr::from_ref(&place).cast(), format: null() };
            let (ids, required) = ([SL_IID_ANDROIDSIMPLEBUFFERQUEUE], [1]);
            let player = Object::create(|player| {
                ((**api).create_player)(api, player, &source, &target, 1, ids.as_ptr(), required.as_ptr())
            })?;
            let play = player.interface::<PlayTable>(SL_IID_PLAY)?;
            let queue = player.interface::<QueueTable>(SL_IID_ANDROIDSIMPLEBUFFERQUEUE)?;
            check(((**queue).register_callback)(queue, on_buffer_played, feed.get().cast()))?;
            log::info!("音频输出: OpenSL ES，{rate} Hz");
            let mut output = Self { play, queue, _player: player, _mix: mix, _engine: engine, feed };
            output.fill_queue()?;
            Ok(output)
        }
    }

    /// 只能在停止状态调用，此时没有回调。
    fn fill_queue(&mut self) -> Result<(), PlayerError> {
        let feed = self.feed.get_mut();
        (0..QUEUED_BUFFERS).try_for_each(|_| check(feed.fill(self.queue)))
    }

    fn set_state(&self, state: u32) -> Result<(), PlayerError> {
        // SAFETY: 播放器有效。
        check(unsafe { ((**self.play).set_state)(self.play, state) })
    }
}

impl Output for OpenSlOutput {
    fn play(&mut self) -> Result<(), PlayerError> {
        self.set_state(PLAYING)
    }

    fn pause(&mut self) {
        let _ = self.set_state(PAUSED);
    }

    fn flush(&mut self) {
        let _ = self.set_state(STOPPED);
        // SAFETY: 播放器已停止。
        let _ = unsafe { ((**self.queue).clear)(self.queue) };
        let _ = self.fill_queue();
    }

    /// 没有可靠的查询方法，按排队的长度计算。
    fn latency(&self) -> Duration {
        Duration::from_millis(u64::from(BUFFER_MILLIS) * (QUEUED_BUFFERS as u64 - 1))
    }

    /// 设备变化由系统处理，不会断开。
    fn is_lost(&self) -> bool {
        false
    }
}

fn check(code: Code) -> Result<(), PlayerError> {
    if code == 0 {
        return Ok(());
    }
    log::warn!("OpenSL ES 返回错误 {code}");
    Err(PlayerError::Output)
}
