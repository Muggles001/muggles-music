//! 测试用的音频：用最简单的方式编码成 FLAC，不需要保存音频文件。

pub(crate) const RATE: u32 = 44_100;
const BLOCK: usize = 4096;

/// 一段 440 Hz 的声音。
pub(crate) fn flac(channels: u8, seconds: f32) -> Vec<u8> {
    flac_at(RATE, channels, seconds)
}

pub(crate) fn flac_at(rate: u32, channels: u8, seconds: f32) -> Vec<u8> {
    let frames = (rate as f32 * seconds) as usize;
    let mut file = b"fLaC\x80\x00\x00\x22".to_vec();
    file.extend([(BLOCK as u16).to_be_bytes(), (BLOCK as u16).to_be_bytes()].concat());
    file.extend([0; 6]);
    // 20 位采样率、3 位声道数减一、5 位采样精度减一、36 位总帧数
    let format = u64::from(rate) << 44 | u64::from(channels - 1) << 41 | 15 << 36 | frames as u64;
    file.extend(format.to_be_bytes());
    file.extend([0; 16]);
    for (number, start) in (0..frames).step_by(BLOCK).enumerate() {
        let count = BLOCK.min(frames - start);
        let mut block = vec![0xff, 0xf8, 0x70, (channels - 1) << 4 | 0x8];
        let number = char::from_u32(number as u32).unwrap_or_default();
        block.extend(number.encode_utf8(&mut [0; 4]).bytes());
        block.extend((count as u16 - 1).to_be_bytes());
        block.push(crc8(&block));
        for _ in 0..channels {
            block.push(0x02);
            let sample = |frame: usize| (std::f32::consts::TAU * 440.0 * frame as f32 / rate as f32).sin() * 16_000.0;
            block.extend((start..start + count).flat_map(|frame| (sample(frame) as i16).to_be_bytes()));
        }
        block.extend(crc16(&block).to_be_bytes());
        file.extend(block);
    }
    file
}

fn crc8(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .fold(0, |crc, byte| (0..8).fold(crc ^ byte, |crc, _| if crc & 0x80 != 0 { crc << 1 ^ 0x07 } else { crc << 1 }))
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte) << 8, |crc, _| if crc & 0x8000 != 0 { crc << 1 ^ 0x8005 } else { crc << 1 })
    })
}
