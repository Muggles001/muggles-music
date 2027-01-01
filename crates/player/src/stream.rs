//! 边下载边播放。后台任务提前下载一段，解码线程按普通文件读取。

use std::{
    collections::VecDeque,
    io::{self, Read, Seek, SeekFrom},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use bytes::Bytes;
use model::FailureKind;
use net::{Download, Http, NetError, Request, ResumePoint};
use symphonia::core::io::MediaSource;
use tokio::{sync::Notify, task::JoinHandle, time::sleep};

/// 有的平台拒绝不像浏览器的请求，与旧版保持一致。
const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
/// 合计约 15 秒，足够电视重新连上无线网络。
const RETRY_DELAYS: [Duration; 4] =
    [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8)];
/// 要读的位置离已下载部分这么近时继续等，比重新连接更快。
const NEAR: u64 = 256 * 1024;
/// 有这么多内容时，解码一段不需要等待网络。
const READY: u64 = 64 * 1024;

/// 一个正在下载的文件。丢弃后停止下载，正在等待的读取立即失败。
pub(crate) struct Stream {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
    content_type: Option<String>,
}

/// 文件内容，可在任意线程读取。
pub(crate) struct StreamReader {
    shared: Arc<Shared>,
    position: u64,
}

/// 从解码线程之外了解和控制读取：避免等待，或让等待中的读取立即返回。
#[derive(Clone)]
pub(crate) struct Interrupter {
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    /// 有新数据、失败或中断。
    changed: Condvar,
    /// 有空位或需要换位置下载。
    wake: Notify,
}

struct State {
    /// 连续的一段内容，每块带有它在文件中的位置。
    chunks: VecDeque<(u64, Bytes)>,
    buffered: usize,
    limit: usize,
    /// 下一段要写入的位置，即已下载部分的末尾。
    end: u64,
    total: Option<u64>,
    /// 正在读或刚读完的位置。
    read_to: u64,
    /// 改从 `end` 重新下载。
    is_moved: bool,
    failure: Option<NetError>,
    interrupts: u32,
    is_closed: bool,
}

impl Stream {
    /// 连接成功后返回。`limit` 是最多保留在内存中的字节数，小于它的文件会整个留下。
    pub async fn open(http: &Http, url: &str, limit: usize) -> Result<Self, NetError> {
        let request = Request::new(url).header("User-Agent", USER_AGENT);
        let download = http.stream(&request, &ResumePoint::default()).await?;
        let content_type = download.content_type().map(str::to_owned);
        let state = State {
            chunks: VecDeque::new(),
            buffered: 0,
            limit,
            end: 0,
            total: download.total(),
            read_to: 0,
            is_moved: false,
            failure: None,
            interrupts: 0,
            is_closed: false,
        };
        let shared = Arc::new(Shared { state: Mutex::new(state), changed: Condvar::new(), wake: Notify::new() });
        let task = tokio::spawn(run(shared.clone(), http.clone(), request, download));
        Ok(Self { shared, task, content_type })
    }

    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    pub fn reader(&self) -> StreamReader {
        StreamReader { shared: self.shared.clone(), position: 0 }
    }

    pub fn interrupter(&self) -> Interrupter {
        Interrupter { shared: self.shared.clone() }
    }

    /// 已经下载到文件末尾，不再占用网络。
    pub fn is_complete(&self) -> bool {
        let state = self.shared.lock();
        state.total == Some(state.end)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.task.abort();
        self.shared.lock().is_closed = true;
        self.shared.changed.notify_all();
    }
}

impl Interrupter {
    /// 每次调用都要对应一次 [`Self::resume`]，在那之前的读取全部失败。
    pub fn interrupt(&self) {
        self.shared.lock().interrupts += 1;
        self.shared.changed.notify_all();
    }

    pub fn resume(&self) {
        let mut state = self.shared.lock();
        state.interrupts = state.interrupts.saturating_sub(1);
    }

    /// 读取失败是因为中断或关闭，而不是内容有问题。
    pub fn is_interrupted(&self) -> bool {
        let state = self.shared.lock();
        state.is_closed || state.interrupts > 0
    }

    /// 接着读不会等待网络：已有足够内容，或已经到末尾、失败。
    pub fn is_ready(&self) -> bool {
        let state = self.shared.lock();
        state.failure.is_some() || state.total == Some(state.end) || state.end >= state.read_to + READY
    }

    /// 取出导致读取失败的网络错误。
    pub fn take_failure(&self) -> Option<NetError> {
        self.shared.lock().failure.take()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn append(&self, offset: u64, chunk: Bytes) {
        let mut state = self.lock();
        if state.is_moved {
            return;
        }
        // 服务器不支持从中间下载时会从头返回，跳过已有的部分
        let known = state.end.saturating_sub(offset);
        if known < chunk.len() as u64 {
            let chunk = chunk.slice(known as usize..);
            let start = state.end;
            state.buffered += chunk.len();
            state.end += chunk.len() as u64;
            state.chunks.push_back((start, chunk));
            drop(state);
            self.changed.notify_all();
        }
    }
}

impl State {
    fn move_to(&mut self, position: u64) {
        self.chunks.clear();
        self.buffered = 0;
        self.end = position;
        self.is_moved = true;
        self.failure = None;
    }

    /// 空间不足时丢掉已读过的内容，保留一部分供小幅后退。
    fn trim(&mut self, position: u64) {
        let keep_from = position.saturating_sub(self.limit as u64 / 4);
        while self.buffered >= self.limit
            && let Some((start, chunk)) = self.chunks.front()
            && start + chunk.len() as u64 <= keep_from
        {
            self.buffered -= chunk.len();
            self.chunks.pop_front();
        }
    }
}

async fn run(shared: Arc<Shared>, http: Http, request: Request, download: Download) {
    let mut download = Some(download);
    let mut resume = ResumePoint::default();
    let mut failures = 0;
    loop {
        let should_wait = {
            let mut state = shared.lock();
            if state.is_moved {
                state.is_moved = false;
                resume = ResumePoint::at(state.end);
                download = None;
                failures = 0;
            }
            // 读取方可能正在等更多内容而不再读取，不能指望由它腾出空间
            let read_to = state.read_to;
            state.trim(read_to);
            state.failure.is_some() || state.buffered >= state.limit || state.total == Some(state.end)
        };
        if should_wait {
            shared.wake.notified().await;
            continue;
        }
        let result = tokio::select! {
            () = shared.wake.notified() => continue,
            result = read_next(&http, &request, &resume, &mut download) => result,
        };
        let error = match result {
            Ok(Some((offset, chunk))) => {
                failures = 0;
                shared.append(offset, chunk);
                continue;
            }
            Ok(None) => {
                let position = download.as_ref().map_or(0, Download::position);
                let mut state = shared.lock();
                if state.is_moved {
                    continue;
                }
                if state.total.is_none_or(|total| total <= position) {
                    state.total = Some(state.end);
                    drop(state);
                    shared.changed.notify_all();
                    continue;
                }
                NetError::Interrupted
            }
            Err(error) => error,
        };
        if let Some(broken) = download.take() {
            resume = broken.resume_point();
        }
        match RETRY_DELAYS.get(failures).filter(|_| error.kind() == FailureKind::Retryable) {
            Some(delay) => {
                failures += 1;
                log::info!("下载中断，稍后继续: {error}");
                tokio::select! {
                    () = sleep(*delay) => {}
                    () = shared.wake.notified() => {}
                }
            }
            None => {
                let mut state = shared.lock();
                if !state.is_moved {
                    state.failure = Some(error);
                    drop(state);
                    shared.changed.notify_all();
                }
            }
        }
    }
}

/// 取得下一段和它的位置，还没有连接时先连接。
async fn read_next(
    http: &Http,
    request: &Request,
    resume: &ResumePoint,
    download: &mut Option<Download>,
) -> Result<Option<(u64, Bytes)>, NetError> {
    let download = match download {
        Some(download) => download,
        None => download.insert(http.stream(request, resume).await?),
    };
    let offset = download.position();
    Ok(download.next().await?.map(|chunk| (offset, chunk)))
}

impl Read for StreamReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut state = self.shared.lock();
        state.read_to = self.position;
        loop {
            if state.is_closed || state.interrupts > 0 {
                return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
            }
            let start = state.chunks.front().map_or(state.end, |(start, _)| *start);
            if (start..state.end).contains(&self.position) {
                let index = state.chunks.partition_point(|(start, _)| *start <= self.position) - 1;
                let (start, chunk) = &state.chunks[index];
                let content = &chunk[(self.position - start) as usize..];
                let count = content.len().min(buffer.len());
                buffer[..count].copy_from_slice(&content[..count]);
                self.position += count as u64;
                state.read_to = self.position;
                let was_full = state.buffered >= state.limit;
                state.trim(self.position);
                if was_full && state.buffered < state.limit {
                    self.shared.wake.notify_one();
                }
                return Ok(count);
            }
            if state.total.is_some_and(|total| self.position >= total) {
                return Ok(0);
            }
            if self.position < start || self.position > state.end + NEAR {
                state.move_to(self.position);
                self.shared.wake.notify_one();
            } else if state.failure.is_some() {
                return Err(io::Error::from(io::ErrorKind::ConnectionReset));
            } else if state.buffered >= state.limit {
                // 缓冲已满却还没到要读的位置，只可能是刚刚向前跳过
                state.trim(self.position);
                if state.buffered >= state.limit {
                    state.move_to(self.position);
                }
                self.shared.wake.notify_one();
            }
            state = self.shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Seek for StreamReader {
    /// 只改变位置，真正读取时才决定是否重新连接。
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let position = match target {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.byte_len().and_then(|total| total.checked_add_signed(offset)),
        };
        self.position = position.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

impl MediaSource for StreamReader {
    fn is_seekable(&self) -> bool {
        self.byte_len().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.shared.lock().total
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{thread, time::Instant};

    use net::NetConfig;
    use tokio::task::spawn_blocking;

    use super::*;
    use crate::tests::{Media, Reply};

    const SIZE: usize = 2_000_000;

    fn content() -> Vec<u8> {
        (0..SIZE).map(|index| (index / 251 + index) as u8).collect()
    }

    async fn open(reply: Reply, limit: usize) -> (Stream, Media) {
        let media = Media::start();
        let url = media.put("/song", content(), reply);
        let http = Http::new(NetConfig { system_root_dirs: Vec::new(), ..NetConfig::default() }).unwrap();
        (Stream::open(&http, &url, limit).await.unwrap(), media)
    }

    async fn read_at(stream: &Stream, position: u64, count: usize) -> io::Result<Vec<u8>> {
        let mut reader = stream.reader();
        let read = move || {
            reader.seek(SeekFrom::Start(position))?;
            let mut bytes = vec![0; count];
            reader.read_exact(&mut bytes).map(|()| bytes)
        };
        spawn_blocking(read).await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_larger_than_memory_is_read_completely() {
        for reply in [Reply::Normal, Reply::WholeFile, Reply::CutOnce(900_000)] {
            let (stream, _media) = open(reply, 300_000).await;
            assert!(read_at(&stream, 0, SIZE).await.unwrap() == content());
            assert!(stream.is_complete());
            // 网络库一次最多给出约 400 KB
            assert!(stream.shared.lock().buffered < 800_000);
        }
    }

    /// 播放线程不会为了等网络而读取，缓冲写满时它可能已经停下。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_buffer_makes_room_while_nobody_is_reading() {
        let (stream, _media) = open(Reply::Paced(998_000, 1_003_000), 1_000_000).await;
        let (ready, mut reader) = (stream.interrupter(), stream.reader());
        let read = move || {
            let (started, mut bytes) = (Instant::now(), Vec::new());
            while bytes.len() < SIZE && started.elapsed() < Duration::from_secs(3) {
                if ready.is_ready() {
                    let mut block = [0; 30_000];
                    let count = reader.read(&mut block)?;
                    bytes.extend_from_slice(&block[..count]);
                } else {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            Ok::<_, io::Error>(bytes)
        };
        let bytes = spawn_blocking(read).await.unwrap().unwrap();
        assert!(bytes == content(), "只读到 {} 字节", bytes.len());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn jumping_out_of_the_downloaded_part_reconnects_there() {
        for reply in [Reply::Normal, Reply::WholeFile] {
            let (stream, media) = open(reply, 200_000).await;
            for position in [0, 1_500_000, 300_000] {
                let expected = &content()[position..position + 5000];
                assert!(read_at(&stream, position as u64, 5000).await.unwrap() == expected);
            }
            assert_eq!(media.requests(), ["/song 0", "/song 1500000", "/song 300000"]);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn interrupting_releases_a_waiting_read_until_resumed() {
        let (stream, _media) = open(Reply::Stall(1000), 1_000_000).await;
        let (interrupter, mut reader) = (stream.interrupter(), stream.reader());
        let waiting = thread::spawn(move || reader.read_exact(&mut [0; 5000]));
        sleep(Duration::from_millis(50)).await;
        interrupter.interrupt();
        interrupter.interrupt();
        assert!(waiting.join().unwrap().is_err());
        interrupter.resume();
        assert!(interrupter.is_interrupted() && read_at(&stream, 0, 10).await.is_err());
        interrupter.resume();
        assert!(read_at(&stream, 0, 10).await.is_ok());

        let mut reader = stream.reader();
        let waiting = thread::spawn(move || reader.read_exact(&mut [0; 5000]));
        let started = Instant::now();
        drop(stream);
        assert!(waiting.join().unwrap().is_err() && interrupter.is_interrupted());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dead_address_reports_the_network_error_after_the_buffered_part() {
        let (stream, _media) = open(Reply::Expire(500_000), 1_000_000).await;
        assert!(read_at(&stream, 0, 500_000).await.is_ok());
        assert!(read_at(&stream, 490_000, 20_000).await.is_err());
        assert!(!stream.interrupter().is_interrupted() && stream.interrupter().take_failure().is_some());
    }
}
