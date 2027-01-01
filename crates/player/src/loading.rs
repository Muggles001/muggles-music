//! 把一首歌变成可以播放的内容：找地址、连接、确认能解码。

use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

use model::{Quality, Song};
use net::Http;
use tokio::{task::spawn_blocking, time::timeout};

use crate::{
    PlayerError,
    decode::Decoder,
    resolve::{Lookup, Resolver},
    stream::Stream,
};

const TIME_LIMIT: Duration = Duration::from_secs(45);

pub(crate) struct Loaded {
    pub stream: Stream,
    pub decoder: Decoder,
    /// 解码器所在的位置。
    pub position_ms: u64,
    pub replacement: Option<Song>,
}

/// 丢弃后取消下载和进行中的解码。
pub(crate) type Loading = Pin<Box<dyn Future<Output = Result<Loaded, PlayerError>> + Send>>;

/// 依次尝试各个地址，直到有一个能够播放。
pub(crate) fn load<L: Lookup>(
    resolver: Arc<Resolver<L>>,
    http: Http,
    song: Song,
    quality: Quality,
    position_ms: u64,
    read_ahead: usize,
) -> Loading {
    Box::pin(async move {
        let attempts = async {
            let mut candidates = resolver.candidates(&song, quality);
            let mut failure = None;
            loop {
                let address = match candidates.next().await {
                    Ok(address) => address,
                    // 有地址但打不开时，说明打不开的原因更有用
                    Err(PlayerError::Unavailable) => return Err(failure.unwrap_or(PlayerError::Unavailable)),
                    Err(error) => return Err(error),
                };
                match open(&http, &address.url, position_ms, read_ahead).await {
                    Ok((stream, decoder, position_ms)) => {
                        if let Some(replacement) = &address.replacement {
                            resolver.remember(&song, replacement.clone());
                        }
                        return Ok(Loaded { stream, decoder, position_ms, replacement: address.replacement });
                    }
                    Err(error) => {
                        log::info!("播放地址不可用: {error}");
                        failure = Some(error);
                    }
                }
            }
        };
        timeout(TIME_LIMIT, attempts).await.unwrap_or(Err(PlayerError::Timeout))
    })
}

async fn open(
    http: &Http,
    url: &str,
    position_ms: u64,
    read_ahead: usize,
) -> Result<(Stream, Decoder, u64), PlayerError> {
    let stream = Stream::open(http, url, read_ahead).await?;
    let (reader, content_type) = (stream.reader(), stream.content_type().map(str::to_owned));
    let decode = move || {
        let mut decoder = Decoder::open(reader, content_type.as_deref())?;
        let position_ms = if position_ms > 0 { decoder.seek(position_ms)? } else { 0 };
        Ok((decoder, position_ms))
    };
    match spawn_blocking(decode).await {
        Ok(Ok((decoder, position_ms))) => Ok((stream, decoder, position_ms)),
        Ok(Err(error)) => Err(stream.interrupter().take_failure().map_or(error, PlayerError::from)),
        Err(_) => Err(PlayerError::Damaged),
    }
}
