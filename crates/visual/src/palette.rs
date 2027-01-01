use model::Picture;

use crate::color::{Oklab, Rgb, hue_distance, oklch};

const SAMPLES_PER_SIDE: u32 = 40;
const GROUPS: usize = 8;
const ROUNDS: usize = 12;
/// 彩度低于此值看起来是灰色，不能代表封面。
const MIN_CHROMA: f32 = 0.025;
/// 第二种颜色与主色的色相至少相差这么多。
const MIN_HUE_DISTANCE: f32 = 0.3;
const MINT: f32 = 2.88;

/// 由封面得到的一组配色。亮度固定，只有色相和彩度随封面变化，因此文字总能看清。
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Palette {
    /// 背景底色。
    pub base: Rgb,
    /// 标题和当前歌词。
    pub ink: Rgb,
    /// 其他歌词。
    pub deep: Rgb,
    /// 歌手和译文。
    pub subtle: Rgb,
    pub(crate) glow: Rgb,
    pub(crate) accent: Rgb,
    pub(crate) pale: Rgb,
    pub(crate) disc: Rgb,
    pub(crate) silk: [Rgb; 2],
}

impl Default for Palette {
    /// 没有封面时使用薄荷绿。
    fn default() -> Self {
        Self::from_hues(MINT, MINT + 0.35, 0.06)
    }
}

impl Palette {
    /// 需要几毫秒，应在后台线程调用。
    pub fn from_picture(picture: &Picture) -> Self {
        let mut hues = dominant_colors(&sample(picture)).into_iter();
        let Some(main) = hues.next() else { return Self::default() };
        let other = hues.find(|color| hue_distance(color.hue(), main.hue()) > MIN_HUE_DISTANCE);
        let second = other.map_or(main.hue() + 0.35, Oklab::hue);
        Self::from_hues(main.hue(), second, main.chroma().clamp(0.055, 0.1))
    }

    fn from_hues(main: f32, second: f32, chroma: f32) -> Self {
        Self {
            base: oklch(0.875, chroma * 0.85, main),
            ink: oklch(0.25, 0.045, main),
            deep: oklch(0.47, (chroma * 1.3).min(0.13), main),
            subtle: oklch(0.4, 0.06, main),
            glow: oklch(0.8, chroma * 1.15, main),
            accent: oklch(0.86, chroma * 0.9, second),
            pale: oklch(0.955, chroma * 0.4, main),
            disc: oklch(0.935, chroma * 0.5, main),
            silk: [oklch(0.68, chroma * 1.75, main), oklch(0.775, chroma * 1.35, second)],
        }
    }
}

fn sample(picture: &Picture) -> Vec<Oklab> {
    let (width, height) = (picture.width(), picture.height());
    let points = (0..SAMPLES_PER_SIDE * SAMPLES_PER_SIDE).map(|index| {
        let x = (index % SAMPLES_PER_SIDE * 2 + 1) * width / (SAMPLES_PER_SIDE * 2);
        let y = (index / SAMPLES_PER_SIDE * 2 + 1) * height / (SAMPLES_PER_SIDE * 2);
        (y as usize * width as usize + x as usize) * 4
    });
    points
        .filter_map(|start| match picture.pixels().get(start..start + 3)? {
            [red, green, blue] => Some(Oklab::from_rgb([red, green, blue].map(|part| f32::from(*part) / 255.0))),
            _ => None,
        })
        .collect()
}

/// 把相近的颜色归为一组，按面积和鲜艳程度排列各组的平均颜色，不含灰色。
fn dominant_colors(samples: &[Oklab]) -> Vec<Oklab> {
    let mut centers: Vec<_> = samples.iter().step_by((samples.len() / GROUPS).max(1)).copied().collect();
    let mut weights = vec![0.0_f32; centers.len()];
    for _ in 0..ROUNDS {
        let mut sums = vec![(Oklab::default(), 0.0_f32); centers.len()];
        for color in samples {
            let distances = centers.iter().map(|center| center.distance_squared(*color)).enumerate();
            let Some((nearest, _)) = distances.min_by(|(_, first), (_, second)| first.total_cmp(second)) else {
                continue;
            };
            let (sum, count) = &mut sums[nearest];
            sum.lightness += color.lightness;
            sum.a += color.a;
            sum.b += color.b;
            *count += 1.0;
        }
        for ((center, weight), (sum, count)) in centers.iter_mut().zip(&mut weights).zip(sums) {
            *weight = count;
            if count > 0.0 {
                *center = Oklab { lightness: sum.lightness / count, a: sum.a / count, b: sum.b / count };
            }
        }
    }
    let score = |color: &Oklab, count: f32| {
        // 接近纯黑或纯白时色相不可靠
        let trust = if (0.15..0.95).contains(&color.lightness) { 1.0 } else { 0.1 };
        count * color.chroma().powf(1.3) * trust
    };
    let mut scored: Vec<_> = centers.iter().zip(weights).map(|(color, count)| (score(color, count), *color)).collect();
    scored.retain(|(score, color)| *score > 0.0 && color.chroma() > MIN_CHROMA);
    scored.sort_by(|(first, _), (second, _)| second.total_cmp(first));
    scored.into_iter().map(|(_, color)| color).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::contrast;

    fn picture(color: impl Fn(u32, u32) -> [u8; 3]) -> Picture {
        let pixels = (0..64 * 64).flat_map(|index| {
            let [red, green, blue] = color(index % 64, index / 64);
            [red, green, blue, 255]
        });
        Picture::new(64, 64, pixels.collect()).unwrap()
    }

    fn hue(rgb: Rgb) -> f32 {
        Oklab::from_rgb(rgb).hue()
    }

    #[test]
    fn the_background_follows_the_main_color_and_the_second_color_is_different() {
        let palette = Palette::from_picture(&picture(|x, _| if x < 44 { [220, 80, 40] } else { [40, 90, 200] }));
        assert!(hue_distance(hue(palette.base), hue([0.86, 0.31, 0.16])) < 0.15);
        assert!(hue_distance(hue(palette.silk[1]), hue([0.16, 0.35, 0.78])) < 0.3);
    }

    #[test]
    fn a_gray_cover_uses_the_default_colors() {
        assert_eq!(Palette::from_picture(&picture(|x, y| [(x * 2 + y) as u8; 3])), Palette::default());
    }

    #[test]
    fn text_stays_readable_on_any_cover() {
        for index in 0..36 {
            let palette = Palette::from_hues(index as f32 * 0.175, index as f32 * 0.4, 0.055 + index as f32 * 0.00125);
            for background in [palette.base, palette.glow, palette.accent, palette.pale] {
                assert!(contrast(palette.ink, background) > 7.0);
                assert!(contrast(palette.subtle, background) > 4.5, "{index}");
                // 标题和歌词都是大字
                assert!(contrast(palette.deep, background) > 3.0);
            }
        }
    }
}
