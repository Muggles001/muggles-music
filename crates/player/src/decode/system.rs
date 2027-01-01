use std::time::{Duration, Instant};

use ndk::media::{
    media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection},
    media_format::MediaFormat,
};
use symphonia::core::{
    codecs::audio::{
        AudioCodecParameters,
        well_known::{CODEC_ID_AAC, CODEC_ID_FLAC, CODEC_ID_MP3},
    },
    errors::{Error, Result, decode_error},
};

use super::Decoded;

const END_OF_STREAM: u32 = 4;
const INPUT_TIMEOUT: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(5);
const AAC_LC: u8 = 2;
const AAC_RATES: [u32; 13] =
    [96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350];

/// 安卓系统解码器。
pub(super) struct SystemCodec {
    codec: MediaCodec,
    rate: u32,
    channels: usize,
}

// SAFETY: 系统允许在任意线程使用解码器，只要不同时调用；本类型的全部操作都需要 &mut。
unsafe impl Send for SystemCodec {}

impl SystemCodec {
    pub fn open(parameters: &AudioCodecParameters) -> Option<Self> {
        let rate = parameters.sample_rate?;
        let channels = parameters.channels.as_ref().map_or(2, |channels| channels.count());
        let extra = parameters.extra_data.as_deref();
        let (mime, setup) = match parameters.codec {
            CODEC_ID_AAC => {
                ("audio/mp4a-latm", Some(extra.map_or_else(|| aac_setup(rate, channels), |data| Some(data.to_vec()))?))
            }
            CODEC_ID_MP3 => ("audio/mpeg", None),
            CODEC_ID_FLAC => ("audio/flac", extra.map(flac_setup)),
            _ => return None,
        };
        let codec = MediaCodec::from_decoder_type(mime)?;
        let mut format = MediaFormat::new();
        format.set_str("mime", mime);
        format.set_i32("sample-rate", i32::try_from(rate).ok()?);
        format.set_i32("channel-count", i32::try_from(channels).ok()?);
        if let Some(setup) = setup {
            format.set_buffer("csd-0", &setup);
        }
        let started = codec.configure(&format, None, MediaCodecDirection::Decoder).and_then(|()| codec.start());
        started.inspect_err(|error| log::warn!("系统解码器无法启动: {error}")).ok()?;
        Some(Self { codec, rate, channels })
    }

    pub fn decode(
        &mut self,
        packet: &[u8],
        scratch: &mut Vec<f32>,
        mut output: impl FnMut(Decoded<'_>),
    ) -> Result<Option<u32>> {
        let deadline = Instant::now() + INPUT_TIMEOUT;
        let mut has_output = false;
        // 输入没有空位时，要先取走输出才能继续
        while !self.queue(packet, 0)? {
            has_output |= self.drain(Duration::ZERO, scratch, &mut output)?.0;
            if Instant::now() > deadline {
                return decode_error("系统解码器没有响应");
            }
        }
        has_output |= self.drain(Duration::ZERO, scratch, &mut output)?.0;
        Ok(has_output.then_some(self.rate))
    }

    /// 取出解码器中剩余的内容。
    pub fn finish(&mut self, scratch: &mut Vec<f32>, mut output: impl FnMut(Decoded<'_>)) {
        let deadline = Instant::now() + INPUT_TIMEOUT;
        let mut is_queued = false;
        while Instant::now() < deadline {
            is_queued = is_queued || self.queue(&[], END_OF_STREAM).unwrap_or(true);
            if !matches!(self.drain(POLL, scratch, &mut output), Ok((_, false))) {
                return;
            }
        }
    }

    pub fn reset(&mut self) {
        if let Err(error) = self.codec.flush() {
            log::warn!("系统解码器无法清空: {error}");
        }
    }

    /// 没有空位时返回 `false`。
    fn queue(&mut self, packet: &[u8], flags: u32) -> Result<bool> {
        match self.codec.dequeue_input_buffer(POLL).map_err(failed)? {
            DequeuedInputBufferResult::TryAgainLater => Ok(false),
            DequeuedInputBufferResult::Buffer(mut input) => {
                let Some(space) = input.buffer_mut().get_mut(..packet.len()) else {
                    return decode_error("音频帧过大");
                };
                for (target, byte) in space.iter_mut().zip(packet) {
                    target.write(*byte);
                }
                self.codec.queue_input_buffer(input, 0, packet.len(), 0, flags).map_err(failed)?;
                Ok(true)
            }
        }
    }

    /// 取出全部已解好的内容。返回是否有内容、是否已到结尾。
    fn drain(
        &mut self,
        wait: Duration,
        scratch: &mut Vec<f32>,
        output: &mut impl FnMut(Decoded<'_>),
    ) -> Result<(bool, bool)> {
        let mut has_output = false;
        loop {
            match self.codec.dequeue_output_buffer(wait).map_err(failed)? {
                DequeuedOutputBufferInfoResult::TryAgainLater => return Ok((has_output, false)),
                DequeuedOutputBufferInfoResult::OutputBuffersChanged => {}
                DequeuedOutputBufferInfoResult::OutputFormatChanged => {
                    let format = self.codec.output_format();
                    let read =
                        |key| format.i32(key).and_then(|value| u32::try_from(value).ok()).filter(|value| *value > 0);
                    self.rate = read("sample-rate").unwrap_or(self.rate);
                    self.channels = read("channel-count").map_or(self.channels, |count| count as usize);
                }
                DequeuedOutputBufferInfoResult::Buffer(buffer) => {
                    let (start, size) = (buffer.info().offset().max(0) as usize, buffer.info().size().max(0) as usize);
                    let is_end = buffer.info().flags() & END_OF_STREAM != 0;
                    let content = buffer.buffer().get(start..start + size).unwrap_or_default();
                    scratch.clear();
                    let samples = content.as_chunks::<2>().0.iter().map(|bytes| i16::from_le_bytes(*bytes));
                    scratch.extend(samples.map(|sample| f32::from(sample) / 32768.0));
                    self.codec.release_output_buffer(buffer, false).map_err(failed)?;
                    if !scratch.is_empty() {
                        has_output = true;
                        output(Decoded { samples: scratch, channels: self.channels });
                    }
                    if is_end {
                        return Ok((has_output, true));
                    }
                }
            }
        }
    }
}

/// ADTS 文件没有单独的配置，由采样率和声道数得出：5 位类型、4 位采样率编号、4 位声道数。
fn aac_setup(rate: u32, channels: usize) -> Option<Vec<u8>> {
    let rate = AAC_RATES.iter().position(|known| *known == rate)? as u8;
    Some(vec![AAC_LC << 3 | rate >> 1, rate << 7 | (channels as u8 & 0xf) << 3])
}

/// 系统需要带文件头的 STREAMINFO。
fn flac_setup(stream_info: &[u8]) -> Vec<u8> {
    const LAST_BLOCK: u8 = 0x80;
    [b"fLaC".as_slice(), &[LAST_BLOCK, 0, 0, stream_info.len() as u8], stream_info].concat()
}

fn failed(_: ndk::media_error::MediaError) -> Error {
    Error::DecodeError("系统解码器出错")
}
