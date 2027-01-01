//! 解码成双声道 f32。容器都由 Symphonia 解析；它不支持或解不了的编码交给系统解码器。

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
mod system;

use std::io;

use symphonia::core::{
    codecs::audio::{
        AudioCodecParameters, AudioDecoder, AudioDecoderOptions,
        well_known::{CODEC_ID_AAC, profiles::CODEC_PROFILE_AAC_LC},
    },
    errors::Error,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    packet::Packet,
    units::{Time, TimeBase, Timestamp},
};

use crate::{PlayerError, output::CHANNELS};

/// 偶尔有坏帧时跳过，连续这么多帧解不出来才算失败。
const MAX_BAD_PACKETS: u32 = 20;
/// 采样率不高于此值的 AAC 通常带有高频扩展（HE-AAC），只解基本部分会很闷。
const HE_AAC_CORE_RATE: u32 = 24_000;
/// 下混时中置和环绕声道的音量。
const SIDE_GAIN: f32 = 0.707;

pub(crate) struct Decoder {
    format: Box<dyn FormatReader>,
    track_id: u32,
    time_base: Option<TimeBase>,
    parameters: AudioCodecParameters,
    codec: Codec,
    rate: u32,
    duration_ms: Option<u64>,
    bad_packets: u32,
    /// 打开时为确认能够播放而提前解出的内容。
    ready: Vec<f32>,
    scratch: Vec<f32>,
    is_finished: bool,
}

enum Codec {
    Rust(Box<dyn AudioDecoder>),
    #[cfg(target_os = "android")]
    System(system::SystemCodec),
}

/// 一段已解码的交错采样。
struct Decoded<'a> {
    samples: &'a [f32],
    channels: usize,
}

impl Decoder {
    /// 会读取文件开头并解出第一段声音，应在允许阻塞的线程调用。
    pub fn open(source: impl MediaSource + 'static, content_type: Option<&str>) -> Result<Self, PlayerError> {
        let mut hint = Hint::new();
        if let Some(content_type) = content_type {
            hint.mime_type(content_type);
        }
        let source = MediaSourceStream::new(Box::new(source), Default::default());
        let format = symphonia::default::get_probe()
            .probe(&hint, source, FormatOptions::default(), MetadataOptions::default())
            .map_err(describe)?;
        let track = format.default_track(TrackType::Audio).ok_or(PlayerError::UnsupportedFormat)?;
        let parameters = track.codec_params.as_ref().and_then(|parameters| parameters.audio());
        let parameters = parameters.ok_or(PlayerError::UnsupportedFormat)?.clone();
        let (track_id, time_base) = (track.id, track.time_base);
        let duration = track.duration.map(|length| Timestamp::new(length.get().try_into().unwrap_or(i64::MAX)));
        let codec = Codec::open(&parameters, needs_system_codec(&parameters))?;
        let mut decoder = Self {
            format,
            track_id,
            time_base,
            rate: parameters.sample_rate.unwrap_or_default(),
            parameters,
            codec,
            duration_ms: None,
            bad_packets: 0,
            ready: Vec::new(),
            scratch: Vec::new(),
            is_finished: false,
        };
        decoder.duration_ms = duration.map(|end| decoder.millis(end)).filter(|length| *length > 0);
        let mut ready = Vec::new();
        while ready.is_empty() {
            if !decoder.next(&mut ready)? {
                return Err(PlayerError::Damaged);
            }
        }
        decoder.ready = ready;
        Ok(decoder)
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn duration_ms(&self) -> Option<u64> {
        self.duration_ms
    }

    /// 解出下一段并追加到 `output`，可能一次没有内容。全部解完后返回 `false`。
    pub fn next(&mut self, output: &mut Vec<f32>) -> Result<bool, PlayerError> {
        if !self.ready.is_empty() {
            output.append(&mut self.ready);
            return Ok(true);
        }
        if self.is_finished {
            return Ok(false);
        }
        let packet = match self.format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return self.finish(output),
            // 有的文件比声明的短
            Err(Error::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => return self.finish(output),
            Err(Error::DecodeError(_)) => return self.skip_bad_packet(),
            Err(error) => return Err(describe(error)),
        };
        if packet.track_id != self.track_id {
            return Ok(true);
        }
        match self.codec.decode(&packet, &mut self.scratch, |decoded| append_stereo(&decoded, output)) {
            Ok(rate) => {
                self.rate = rate.unwrap_or(self.rate);
                self.bad_packets = 0;
                Ok(true)
            }
            Err(Error::Unsupported(_)) => self.use_system_codec().map(|()| true),
            Err(_) => self.skip_bad_packet(),
        }
    }

    /// 跳到指定时间附近，返回实际位置。
    pub fn seek(&mut self, position_ms: u64) -> Result<u64, PlayerError> {
        let last = self.duration_ms.map_or(position_ms, |length| position_ms.min(length.saturating_sub(1)));
        let to = SeekTo::Time { time: Time::from_millis_u64(last), track_id: Some(self.track_id) };
        // 精确模式会从头读到目标位置，在网络文件上太慢
        let reached = self.format.seek(SeekMode::Coarse, to).map_err(describe)?;
        self.codec.reset();
        self.ready.clear();
        self.is_finished = false;
        self.bad_packets = 0;
        Ok(self.millis(reached.actual_ts))
    }

    fn millis(&self, timestamp: Timestamp) -> u64 {
        let time = self.time_base.and_then(|base| base.calc_time(timestamp));
        time.map_or(0, |time| u64::try_from(time.as_millis()).unwrap_or(0))
    }

    fn finish(&mut self, output: &mut Vec<f32>) -> Result<bool, PlayerError> {
        self.is_finished = true;
        let before = output.len();
        self.codec.finish(&mut self.scratch, |decoded| append_stereo(&decoded, output));
        Ok(output.len() > before)
    }

    fn skip_bad_packet(&mut self) -> Result<bool, PlayerError> {
        self.bad_packets += 1;
        if self.bad_packets < MAX_BAD_PACKETS {
            return Ok(true);
        }
        self.use_system_codec()?;
        self.bad_packets = 0;
        Ok(true)
    }

    fn use_system_codec(&mut self) -> Result<(), PlayerError> {
        if !matches!(self.codec, Codec::Rust(_)) {
            return Err(PlayerError::Damaged);
        }
        self.codec = Codec::open_system(&self.parameters).ok_or(PlayerError::Damaged)?;
        log::info!("改用系统解码器");
        Ok(())
    }
}

impl Codec {
    fn open(parameters: &AudioCodecParameters, prefers_system: bool) -> Result<Self, PlayerError> {
        if prefers_system && let Some(codec) = Self::open_system(parameters) {
            return Ok(codec);
        }
        match symphonia::default::get_codecs().make_audio_decoder(parameters, &AudioDecoderOptions::default()) {
            Ok(decoder) => Ok(Self::Rust(decoder)),
            Err(_) => Self::open_system(parameters).ok_or(PlayerError::UnsupportedFormat),
        }
    }

    #[cfg(target_os = "android")]
    fn open_system(parameters: &AudioCodecParameters) -> Option<Self> {
        system::SystemCodec::open(parameters).map(Self::System)
    }

    #[cfg(not(target_os = "android"))]
    fn open_system(_: &AudioCodecParameters) -> Option<Self> {
        None
    }

    /// 返回解出内容的采样率；这次没有解出内容时为空。
    fn decode(
        &mut self,
        packet: &Packet,
        scratch: &mut Vec<f32>,
        mut output: impl FnMut(Decoded<'_>),
    ) -> Result<Option<u32>, Error> {
        match self {
            Self::Rust(decoder) => {
                let buffer = decoder.decode(packet)?;
                let (rate, channels) = (buffer.spec().rate(), buffer.spec().channels().count());
                scratch.resize(buffer.samples_interleaved(), 0.0);
                buffer.copy_to_slice_interleaved(&mut scratch[..]);
                if scratch.is_empty() {
                    return Ok(None);
                }
                output(Decoded { samples: scratch, channels });
                Ok(Some(rate))
            }
            #[cfg(target_os = "android")]
            Self::System(codec) => codec.decode(&packet.data, scratch, output),
        }
    }

    #[cfg_attr(not(target_os = "android"), allow(unused_variables, clippy::ptr_arg))]
    fn finish(&mut self, scratch: &mut Vec<f32>, output: impl FnMut(Decoded<'_>)) {
        match self {
            Self::Rust(_) => {}
            #[cfg(target_os = "android")]
            Self::System(codec) => codec.finish(scratch, output),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Rust(decoder) => decoder.reset(),
            #[cfg(target_os = "android")]
            Self::System(codec) => codec.reset(),
        }
    }
}

fn needs_system_codec(parameters: &AudioCodecParameters) -> bool {
    parameters.codec == CODEC_ID_AAC
        && (parameters.sample_rate.is_some_and(|rate| rate <= HE_AAC_CORE_RATE)
            || parameters.profile.is_some_and(|profile| profile != CODEC_PROFILE_AAC_LC))
}

fn append_stereo(decoded: &Decoded<'_>, output: &mut Vec<f32>) {
    match decoded.channels {
        0 => {}
        1 => output.extend(decoded.samples.iter().flat_map(|sample| [*sample; CHANNELS])),
        2 => output.extend_from_slice(decoded.samples),
        channels => output.extend(decoded.samples.chunks_exact(channels).flat_map(downmix)),
    }
}

/// 声道顺序为左前、右前、中置、低音、左环绕、右环绕；低音声道不混入，与常见播放器一致。
fn downmix(frame: &[f32]) -> [f32; CHANNELS] {
    let (mut left, mut right, mut weight) = (frame[0], frame[1], 1.0);
    for (index, sample) in frame.iter().enumerate().skip(2) {
        match index {
            2 => {
                left += sample * SIDE_GAIN;
                right += sample * SIDE_GAIN;
                weight += SIDE_GAIN;
            }
            3 => {}
            _ if index % 2 == 0 => {
                left += sample * SIDE_GAIN;
                weight += SIDE_GAIN;
            }
            _ => right += sample * SIDE_GAIN,
        }
    }
    [left / weight, right / weight]
}

fn describe(error: Error) -> PlayerError {
    match error {
        Error::Unsupported(_) => PlayerError::UnsupportedFormat,
        // 读取失败的真正原因保存在下载流中，由调用者取出
        _ => PlayerError::Damaged,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::test_audio::{RATE, flac};

    fn open(content: Vec<u8>) -> Result<Decoder, PlayerError> {
        Decoder::open(Cursor::new(content), None)
    }

    fn rest(decoder: &mut Decoder) -> Vec<f32> {
        let mut samples = Vec::new();
        while decoder.next(&mut samples).unwrap() {}
        samples
    }

    #[test]
    fn mono_files_play_on_both_sides() {
        let mut decoder = open(flac(1, 2.0)).unwrap();
        assert_eq!((decoder.rate(), decoder.duration_ms()), (RATE, Some(2000)));
        let samples = rest(&mut decoder);
        assert_eq!(samples.len(), 2 * RATE as usize * CHANNELS);
        assert!(samples.chunks(CHANNELS).all(|frame| frame[0] == frame[1]));
        assert!(samples.iter().any(|sample| sample.abs() > 0.1));
    }

    #[test]
    fn seeking_lands_close_to_the_target_and_reports_where() {
        let mut decoder = open(flac(2, 4.0)).unwrap();
        let reached = decoder.seek(2500).unwrap();
        assert!((2300..=2500).contains(&reached), "{reached}");
        let left = rest(&mut decoder).len() as u64 * 1000 / u64::from(RATE) / CHANNELS as u64;
        assert!((4000 - reached).abs_diff(left) <= 1, "{reached} {left}");
        // 超出结尾时停在最后，仍能正常结束
        assert!(decoder.seek(60_000).unwrap() < 4000);
        rest(&mut decoder);
        assert!(!decoder.next(&mut Vec::new()).unwrap());
    }

    #[test]
    fn a_shortened_file_plays_what_is_there() {
        let mut content = flac(2, 4.0);
        content.truncate(content.len() / 2);
        let samples = rest(&mut open(content).unwrap()).len() / CHANNELS;
        assert!(samples > RATE as usize && samples < 3 * RATE as usize);
    }

    #[test]
    fn pages_and_noise_are_not_audio() {
        assert!(open(b"<html>gone</html>".repeat(500)).is_err());
        assert!(open(Vec::new()).is_err());
    }

    #[test]
    fn surround_sound_is_mixed_without_clipping() {
        assert_eq!(downmix(&[1.0; 6]), [1.0, 1.0]);
        let [left, right] = downmix(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert!(left > 0.2 && right == 0.0);
    }
}
