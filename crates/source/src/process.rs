use std::{
    collections::HashMap,
    io,
    net::Shutdown,
    os::unix::net::UnixStream as StdStream,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

use crate::protocol::{Call, Outcome, Reply, Request};

pub(crate) enum CallError {
    /// 脚本给出的错误。
    Script(String),
    TimedOut,
    /// 进程已退出。
    Lost,
}

/// 与一个脚本进程的连接。关闭或丢弃时断开，对方随即退出。
pub(crate) struct Process {
    socket: StdStream,
    outgoing: mpsc::UnboundedSender<String>,
    waiting: Arc<Waiting>,
    next_id: AtomicU64,
    tasks: [JoinHandle<()>; 2],
}

/// 等待回复的请求；连接断开后为空。
struct Waiting(Mutex<Option<HashMap<u64, oneshot::Sender<Outcome>>>>);

impl Waiting {
    fn lock(&self) -> MutexGuard<'_, Option<HashMap<u64, oneshot::Sender<Outcome>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Process {
    pub fn attach(stream: StdStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let socket = stream.try_clone()?;
        let (reader, mut writer) = UnixStream::from_std(stream)?.into_split();
        let (outgoing, mut messages) = mpsc::unbounded_channel::<String>();
        let waiting = Arc::new(Waiting(Mutex::new(Some(HashMap::new()))));
        let write = tokio::spawn(async move {
            while let Some(message) = messages.recv().await {
                if writer.write_all(message.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let read = tokio::spawn({
            let waiting = waiting.clone();
            async move {
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(reply) = serde_json::from_str::<Reply>(&line) else { continue };
                    let target = waiting.lock().as_mut().and_then(|waiting| waiting.remove(&reply.id));
                    if let Some(target) = target {
                        // 请求可能已取消，没人接收是正常的
                        let _ = target.send(reply.outcome);
                    }
                }
                *waiting.lock() = None;
            }
        });
        Ok(Self { socket, outgoing, waiting, next_id: AtomicU64::new(1), tasks: [write, read] })
    }

    /// 取消时只是不再等待结果，脚本进程继续可用。
    pub async fn call(&self, call: Call, limit: Duration) -> Result<Value, CallError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let Ok(mut message) = serde_json::to_string(&Request { id, call }) else { return Err(CallError::Lost) };
        message.push('\n');
        let (sender, receiver) = oneshot::channel();
        match self.waiting.lock().as_mut() {
            Some(waiting) => waiting.insert(id, sender),
            None => return Err(CallError::Lost),
        };
        if self.outgoing.send(message).is_err() {
            return Err(CallError::Lost);
        }
        match timeout(limit, receiver).await {
            Ok(Ok(Outcome::Data(data))) => Ok(data),
            Ok(Ok(Outcome::Error(message))) => Err(CallError::Script(message)),
            Ok(Err(_)) => Err(CallError::Lost),
            Err(_) => Err(CallError::TimedOut),
        }
    }
}

impl Process {
    /// 立即断开，正在等待的请求得到 [`CallError::Lost`]。
    pub fn close(&self) {
        // 对方可能已经断开
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.close();
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}
