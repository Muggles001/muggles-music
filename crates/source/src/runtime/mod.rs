//! 脚本进程的主循环。全部脚本代码都在调用 [`run_scripts`] 的线程上执行。

mod crypto;
mod engine;
mod http;

use std::{
    io::{self, BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
};

use net::Http;

use crate::protocol::{Call, Outcome, Reply, Request};
use engine::{Engine, Event};

/// 处理主进程发来的请求，直到连接断开。需要在栈不小于 2 MB 的线程上调用。
///
/// 断开时立即调用 `on_disconnect`，即使脚本正在死循环或等待网络；安卓上用它结束进程。
pub fn run_scripts(stream: UnixStream, http: Http, on_disconnect: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let disconnected = Arc::new(AtomicBool::new(false));
    let (sender, requests) = mpsc::channel();
    let reader = BufReader::new(stream.try_clone()?);
    thread::Builder::new().name("source-reader".to_owned()).spawn({
        let disconnected = disconnected.clone();
        move || {
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(request) = serde_json::from_str::<Request>(&line)
                    && sender.send(request).is_err()
                {
                    break;
                }
            }
            disconnected.store(true, Ordering::Relaxed);
            on_disconnect();
        }
    })?;
    Server { stream, http: http::HttpBridge::new(http)?, disconnected, engine: None, loading: None }.run(&requests)
}

struct Server {
    stream: UnixStream,
    http: http::HttpBridge,
    disconnected: Arc<AtomicBool>,
    engine: Option<Engine>,
    /// 还在等脚本声明平台的载入请求。
    loading: Option<u64>,
}

impl Server {
    fn run(mut self, requests: &mpsc::Receiver<Request>) -> io::Result<()> {
        loop {
            let next = match self.engine.as_ref().and_then(Engine::until_next_timer) {
                Some(delay) => requests.recv_timeout(delay),
                None => requests.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match next {
                Ok(request) => self.handle(request)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            if let Some(engine) = &self.engine {
                engine.fire_due_timers();
            }
            self.forward_events()?;
        }
    }

    fn handle(&mut self, request: Request) -> io::Result<()> {
        let result = match request.call {
            Call::Load { info, script } => {
                self.loading = Some(request.id);
                let engine = Engine::new(&self.http, self.disconnected.clone());
                let result = engine.and_then(|engine| self.engine.insert(engine).load(info, &script));
                // 先送出已声明的平台，脚本之后才出错不影响使用
                self.forward_events()?;
                if self.loading.is_none() { Ok(()) } else { result }
            }
            Call::Resolve { source, action, info } => match &self.engine {
                Some(engine) => engine.resolve(request.id, &source, &action, &info),
                None => Err("音源尚未初始化".to_owned()),
            },
        };
        match result {
            Ok(()) => Ok(()),
            Err(message) => {
                self.loading = self.loading.filter(|id| *id != request.id);
                self.reply(request.id, Outcome::Error(message))
            }
        }
    }

    fn forward_events(&mut self) -> io::Result<()> {
        let events = self.engine.as_ref().map(Engine::take_events).unwrap_or_default();
        for event in events {
            match event {
                Event::Ready(platforms) => {
                    if let Some(id) = self.loading.take() {
                        self.reply(id, Outcome::Data(platforms))?;
                    }
                }
                Event::Finished { id, outcome } => self.reply(id, outcome)?,
            }
        }
        Ok(())
    }

    fn reply(&mut self, id: u64, outcome: Outcome) -> io::Result<()> {
        let mut message = serde_json::to_vec(&Reply { id, outcome })?;
        message.push(b'\n');
        self.stream.write_all(&message)
    }
}
