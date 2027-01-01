use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Exception, Function, Runtime, Value, context::EvalOptions};
use serde_json::{Map, Value as Json};

use super::{crypto, http::HttpBridge};
use crate::protocol::Outcome;

const MEMORY_LIMIT: usize = 24 * 1024 * 1024;
const STACK_LIMIT: usize = 1024 * 1024;

/// 脚本常用 `console` 输出请求内容，其中可能有播放地址和搜索词，因此全部丢弃。
const CONSOLE: &str = "globalThis.console = Object.fromEntries(
    ['log', 'info', 'warn', 'error', 'debug'].map(name => [name, () => {}]))";
const PRELOAD: &str = include_str!("source-preload.js");

pub(super) enum Event {
    /// 脚本已声明支持的平台。
    Ready(Json),
    Finished {
        id: u64,
        outcome: Outcome,
    },
}

/// 一个脚本的运行环境。
pub(super) struct Engine {
    context: Context,
    shared: Rc<Shared>,
}

#[derive(Default)]
struct Shared {
    events: RefCell<Vec<Event>>,
    timers: RefCell<Vec<Timer>>,
    next_order: Cell<u64>,
}

struct Timer {
    due: Instant,
    /// 同时到期的按设置顺序触发。
    order: u64,
    id: i32,
}

impl Engine {
    pub fn new(http: &HttpBridge, disconnected: Arc<AtomicBool>) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|error| error.to_string())?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(STACK_LIMIT);
        runtime.set_interrupt_handler(Some(Box::new(move || disconnected.load(Ordering::Relaxed))));
        let context = Context::full(&runtime).map_err(|error| error.to_string())?;
        let shared = Rc::new(Shared::default());
        context.with(|ctx| install(&ctx, &shared, http).catch(&ctx).map_err(describe))?;
        Ok(Self { context, shared })
    }

    pub fn load(&self, info: Map<String, Json>, script: &str) -> Result<(), String> {
        let mut info = info;
        let name = info.get("name").and_then(Json::as_str).unwrap_or("source").to_owned();
        info.insert("rawScript".to_owned(), Json::from(script));
        let info = Json::Object(info).to_string();
        self.enter(|ctx| {
            evaluate(ctx, CONSOLE, "console.js")?;
            evaluate(ctx, PRELOAD, "source-preload.js")?;
            ctx.globals().get::<_, Function>("__muggles_setup")?.call::<_, ()>((info,))?;
            evaluate(ctx, script, &format!("{name}.js"))
        })
    }

    pub fn resolve(&self, id: u64, source: &str, action: &str, info: &Json) -> Result<(), String> {
        self.enter(|ctx| {
            let call: Function = ctx.globals().get("__muggles_call")?;
            call.call((id.to_string(), source, action, info.to_string()))
        })
    }

    pub fn until_next_timer(&self) -> Option<Duration> {
        let timers = self.shared.timers.borrow();
        timers.iter().map(|timer| timer.due).min().map(|due| due.saturating_duration_since(Instant::now()))
    }

    pub fn fire_due_timers(&self) {
        let now = Instant::now();
        let mut due = Vec::new();
        self.shared.timers.borrow_mut().retain(|timer| {
            let is_due = timer.due <= now;
            if is_due {
                due.push((timer.due, timer.order, timer.id));
            }
            !is_due
        });
        due.sort_unstable();
        for (_, _, id) in due {
            let result = self.enter(|ctx| {
                let fire: Function = ctx.globals().get("__muggles_fire_timeout")?;
                fire.call((id,))
            });
            if result.is_err() {
                log::warn!("音源的定时任务出错");
            }
        }
    }

    pub fn take_events(&self) -> Vec<Event> {
        self.shared.events.take()
    }

    /// 执行一段脚本，并处理完由它产生的 Promise。
    fn enter(&self, work: impl for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<()>) -> Result<(), String> {
        self.context.with(|ctx| {
            let result = work(&ctx).catch(&ctx).map_err(describe);
            // 遇到出错的任务会停下，继续执行剩下的；每次至少完成一个，因此一定会结束
            while ctx.drain_jobs().is_err() {}
            result
        })
    }
}

fn evaluate(ctx: &Ctx<'_>, script: &str, name: &str) -> rquickjs::Result<()> {
    let mut options = EvalOptions::default();
    // 现有音源不一定能在严格模式下运行
    options.strict = false;
    options.filename = Some(name.to_owned());
    ctx.eval_with_options::<Value, _>(script, options).map(|_| ())
}

fn describe(error: CaughtError<'_>) -> String {
    let message = match &error {
        CaughtError::Exception(exception) => exception.message(),
        CaughtError::Value(value) => value.as_string().and_then(|text| text.to_string().ok()),
        CaughtError::Error(error) => Some(error.to_string()),
    };
    message.filter(|text| !text.trim().is_empty()).unwrap_or_else(|| "音源脚本出错".to_owned())
}

/// 提供 `source-preload.js` 约定的 `__muggles_*__` 函数。
fn install<'js>(ctx: &Ctx<'js>, shared: &Rc<Shared>, http: &HttpBridge) -> rquickjs::Result<()> {
    let globals = ctx.globals();
    let bridge = http.clone();
    globals.set(
        "__muggles_http__",
        Function::new(ctx.clone(), move |url: String, options: String| bridge.request(&url, &options))?,
    )?;
    let events = shared.clone();
    globals.set(
        "__muggles_emit__",
        Function::new(ctx.clone(), move |name: String, payload: String| events.emit(&name, &payload))?,
    )?;
    let timers = shared.clone();
    globals.set(
        "__muggles_set_timeout__",
        Function::new(ctx.clone(), move |id: i32, delay: f64| timers.add_timer(id, delay))?,
    )?;
    globals.set("__muggles_md5__", Function::new(ctx.clone(), |text: String| crypto::md5(&text))?)?;
    globals.set(
        "__muggles_random__",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, size: f64| throw(&ctx, crypto::random(size)))?,
    )?;
    globals.set(
        "__muggles_aes__",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, data: String, mode: String, key: String, iv: String| {
            throw(&ctx, crypto::aes(&data, &mode, &key, &iv))
        })?,
    )?;
    globals.set(
        "__muggles_rsa__",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, data: String, key: String| throw(&ctx, crypto::rsa(&data, &key)))?,
    )?;
    globals.set(
        "__muggles_hex_to_base64__",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, hex: String| throw(&ctx, crypto::hex_to_base64(&hex)))?,
    )?;
    globals.set(
        "__muggles_base64_to_hex__",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String| throw(&ctx, crypto::base64_to_hex(&text)))?,
    )
}

fn throw(ctx: &Ctx<'_>, result: Result<String, &'static str>) -> rquickjs::Result<String> {
    result.map_err(|message| Exception::throw_message(ctx, message))
}

impl Shared {
    fn emit(&self, name: &str, payload: &str) {
        let Ok(Json::Object(mut data)) = serde_json::from_str(payload) else { return };
        let event = match name {
            "inited" => Event::Ready(data.remove("sources").unwrap_or_default()),
            "result" => {
                let id = data.get("requestId").and_then(Json::as_str).and_then(|id| id.parse().ok());
                let Some(id) = id else { return };
                let outcome = if data.get("ok").and_then(Json::as_bool) == Some(true) {
                    Outcome::Data(data.remove("data").unwrap_or_default())
                } else {
                    Outcome::Error(data.get("error").and_then(Json::as_str).unwrap_or("音源解析失败").to_owned())
                };
                Event::Finished { id, outcome }
            }
            _ => return,
        };
        self.events.borrow_mut().push(event);
    }

    /// `source-preload.js` 已把延时限制在 0 到 60 秒。
    fn add_timer(&self, id: i32, delay_ms: f64) {
        let order = self.next_order.replace(self.next_order.get() + 1);
        let due = Instant::now() + Duration::from_secs_f64(delay_ms.clamp(0.0, 60_000.0) / 1000.0);
        self.timers.borrow_mut().push(Timer { due, order, id });
    }
}
