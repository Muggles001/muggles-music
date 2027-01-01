use std::{collections::VecDeque, f32::consts::TAU};

use tokio::sync::watch;

use crate::output::CHANNELS;

pub const SPECTRUM_BANDS: usize = 24;

const WINDOW: usize = 1024;
const LOW_HZ: f32 = 55.0;
const HIGH_HZ: f32 = 12_000.0;
const GAIN: f32 = 24.0;
const ATTACK: f32 = 0.5;
const RELEASE: f32 = 0.12;

/// 当前听到的声音的频谱，各值在 0 到 1 之间，按频率从低到高排列。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spectrum {
    pub bands: [f32; SPECTRUM_BANDS],
    pub level: f32,
}

/// 分析即将播放的内容，等真正播到时再发布。没有人订阅时不计算。
pub(crate) struct Analyzer {
    sender: watch::Sender<Spectrum>,
    rate: u32,
    coefficients: [f32; SPECTRUM_BANDS],
    window: Vec<f32>,
    latest: Spectrum,
    /// 播到对应位置时发布。
    upcoming: VecDeque<(u64, Spectrum)>,
}

impl Analyzer {
    pub fn new(sender: watch::Sender<Spectrum>) -> Self {
        Self {
            sender,
            rate: 0,
            coefficients: [0.0; SPECTRUM_BANDS],
            window: Vec::with_capacity(WINDOW),
            latest: Spectrum::default(),
            upcoming: VecDeque::new(),
        }
    }

    /// `position` 是 `samples` 第一帧的播放位置。
    pub fn analyze(&mut self, rate: u32, position: u64, samples: &[f32]) {
        if self.sender.receiver_count() == 0 {
            return;
        }
        if self.rate != rate {
            self.rate = rate;
            self.coefficients = coefficients(rate);
            self.window.clear();
        }
        for (frame, offset) in samples.as_chunks::<CHANNELS>().0.iter().zip(1..) {
            self.window.push(frame.iter().sum::<f32>() / CHANNELS as f32);
            if self.window.len() == WINDOW {
                self.latest = measure(&self.window, &self.coefficients, &self.latest);
                self.upcoming.push_back((position + offset, self.latest));
                self.window.clear();
            }
        }
    }

    pub fn publish(&mut self, position: u64) {
        let mut heard = None;
        while let Some((_, spectrum)) = self.upcoming.pop_front_if(|(end, _)| *end <= position) {
            heard = Some(spectrum);
        }
        if let Some(spectrum) = heard {
            self.sender.send_replace(spectrum);
        }
    }

    /// 跳转或停止后，以前分析的内容不会再播放。
    pub fn clear(&mut self) {
        self.window.clear();
        self.upcoming.clear();
        self.latest = Spectrum::default();
        self.sender.send_if_modified(|spectrum| std::mem::take(spectrum) != Spectrum::default());
    }
}

/// 各频段按对数间隔分布。
fn coefficients(rate: u32) -> [f32; SPECTRUM_BANDS] {
    let rate = rate as f32;
    let ratio = HIGH_HZ.min(rate * 0.45) / LOW_HZ;
    std::array::from_fn(|band| {
        let hertz = LOW_HZ * ratio.powf(band as f32 / (SPECTRUM_BANDS - 1) as f32);
        2.0 * (TAU * hertz / rate).cos()
    })
}

/// Goertzel 算法逐个频段求强度，再与上一次平滑：升得快，降得慢。
fn measure(window: &[f32], coefficients: &[f32; SPECTRUM_BANDS], previous: &Spectrum) -> Spectrum {
    let count = window.len() as f32;
    let bands = std::array::from_fn(|band| {
        let coefficient = coefficients[band];
        let (mut first, mut second) = (0.0, 0.0);
        for sample in window {
            (first, second) = (sample + coefficient * first - second, first);
        }
        let power: f32 = first * first + second * second - coefficient * first * second;
        let strength = (power.max(0.0).sqrt() / count * GAIN).ln_1p() / GAIN.ln_1p();
        let before = previous.bands[band];
        let strength = strength.min(1.0);
        before + (strength - before) * if strength > before { ATTACK } else { RELEASE }
    });
    let mean_square = window.iter().map(|sample| sample * sample).sum::<f32>() / count;
    Spectrum { bands, level: (mean_square.sqrt() * 2.5).min(1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn tone(hertz: f32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|frame| [(TAU * hertz * frame as f32 / RATE as f32).sin() * 0.8; CHANNELS]).collect()
    }

    fn loudest(spectrum: &Spectrum) -> usize {
        (0..SPECTRUM_BANDS).fold(0, |best, band| if spectrum.bands[band] > spectrum.bands[best] { band } else { best })
    }

    #[test]
    fn a_tone_lights_up_its_own_band() {
        let (sender, receiver) = watch::channel(Spectrum::default());
        let mut analyzer = Analyzer::new(sender);
        for hertz in [110.0, 1000.0, 8000.0] {
            analyzer.clear();
            analyzer.analyze(RATE, 0, &tone(hertz, WINDOW * 4));
            analyzer.publish(WINDOW as u64 * 4);
            let heard = *receiver.borrow();
            let expected = (hertz / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln() * (SPECTRUM_BANDS - 1) as f32;
            assert!((loudest(&heard) as f32 - expected).abs() <= 1.0, "{hertz}: {heard:?}");
            assert!(heard.level > 0.9 && heard.bands.iter().all(|band| (0.0..=1.0).contains(band)));
        }
    }

    #[test]
    fn a_result_waits_until_its_sound_is_heard() {
        let (sender, receiver) = watch::channel(Spectrum::default());
        let mut analyzer = Analyzer::new(sender);
        analyzer.analyze(RATE, 5000, &tone(440.0, WINDOW));
        analyzer.publish(5000 + WINDOW as u64 - 1);
        assert_eq!(*receiver.borrow(), Spectrum::default());
        analyzer.publish(5000 + WINDOW as u64);
        assert_ne!(*receiver.borrow(), Spectrum::default());
        analyzer.clear();
        assert_eq!(*receiver.borrow(), Spectrum::default());
    }

    #[test]
    fn nothing_is_computed_without_a_listener() {
        let (sender, receiver) = watch::channel(Spectrum::default());
        drop(receiver);
        let mut analyzer = Analyzer::new(sender);
        analyzer.analyze(RATE, 0, &tone(440.0, WINDOW * 2));
        assert!(analyzer.upcoming.is_empty());
    }
}
