//! OKLCH 与 sRGB 换算。OKLCH 中亮度相同的颜色看起来一样亮，适合按固定亮度配色。

use std::f32::consts::{PI, TAU};

/// 各分量在 0 到 1 之间的 sRGB 颜色。
pub type Rgb = [f32; 3];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Oklab {
    pub lightness: f32,
    pub a: f32,
    pub b: f32,
}

impl Oklab {
    pub fn from_rgb(rgb: Rgb) -> Self {
        let [red, green, blue] = rgb.map(to_linear);
        let l = (0.412_221_46 * red + 0.536_332_55 * green + 0.051_445_995 * blue).cbrt();
        let m = (0.211_903_5 * red + 0.680_699_5 * green + 0.107_396_96 * blue).cbrt();
        let s = (0.088_302_46 * red + 0.281_718_85 * green + 0.629_978_7 * blue).cbrt();
        Self {
            lightness: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        }
    }

    pub fn chroma(self) -> f32 {
        self.a.hypot(self.b)
    }

    pub fn hue(self) -> f32 {
        self.b.atan2(self.a)
    }

    pub fn distance_squared(self, other: Self) -> f32 {
        (self.lightness - other.lightness).powi(2) + (self.a - other.a).powi(2) + (self.b - other.b).powi(2)
    }
}

/// 屏幕显示不了这么鲜艳的颜色时降低彩度，亮度和色相不变。
pub(crate) fn oklch(lightness: f32, mut chroma: f32, hue: f32) -> Rgb {
    const STEP: f32 = 0.004;
    loop {
        let rgb = linear_rgb(lightness, chroma * hue.cos(), chroma * hue.sin());
        let is_displayable = rgb.iter().all(|part| (-0.001..=1.001).contains(part));
        if is_displayable || chroma <= 0.0 {
            return rgb.map(from_linear);
        }
        chroma = (chroma - STEP).max(0.0);
    }
}

/// 两个色相相差多少，最大为半圈。
pub(crate) fn hue_distance(first: f32, second: f32) -> f32 {
    let difference = (first - second).rem_euclid(TAU);
    if difference > PI { TAU - difference } else { difference }
}

pub(crate) fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    std::array::from_fn(|part| from[part] + (to[part] - from[part]) * amount)
}

fn linear_rgb(lightness: f32, a: f32, b: f32) -> Rgb {
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

fn to_linear(part: f32) -> f32 {
    if part <= 0.040_45 { part / 12.92 } else { ((part + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(part: f32) -> f32 {
    let part = part.clamp(0.0, 1.0);
    if part <= 0.003_130_8 { part * 12.92 } else { 1.055 * part.powf(1.0 / 2.4) - 0.055 }
}

#[cfg(test)]
pub(crate) fn contrast(first: Rgb, second: Rgb) -> f32 {
    let luminance = |rgb: Rgb| {
        let [red, green, blue] = rgb.map(to_linear);
        0.2126 * red + 0.7152 * green + 0.0722 * blue + 0.05
    };
    let (first, second) = (luminance(first), luminance(second));
    first.max(second) / first.min(second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converting_there_and_back_keeps_the_color() {
        for rgb in [[0.0; 3], [1.0; 3], [0.93, 0.42, 0.23], [0.1, 0.3, 0.9]] {
            let lab = Oklab::from_rgb(rgb);
            let back = oklch(lab.lightness, lab.chroma(), lab.hue());
            assert!(rgb.iter().zip(back).all(|(before, after)| (before - after).abs() < 0.01), "{rgb:?} {back:?}");
        }
    }

    #[test]
    fn impossible_colors_keep_their_brightness() {
        let lab = Oklab::from_rgb(oklch(0.8, 0.4, 4.0));
        assert!((lab.lightness - 0.8).abs() < 0.01 && lab.chroma() < 0.2);
    }
}
