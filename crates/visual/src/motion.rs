//! 动画用的曲线和弹簧。时间以秒为单位。

/// 弹簧每步的最长时间。更长时在掉帧后会不稳定。
const SPRING_STEP: f32 = 0.008;

pub(crate) fn clamp(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// `value` 在 `start` 到 `end` 之间走了多少。
pub(crate) fn between(value: f32, start: f32, end: f32) -> f32 {
    clamp((value - start) / (end - start))
}

pub(crate) fn lerp(from: f32, to: f32, amount: f32) -> f32 {
    from + (to - from) * amount
}

/// 两端平缓。
pub(crate) fn smooth(value: f32) -> f32 {
    let value = clamp(value);
    value * value * (3.0 - 2.0 * value)
}

/// 开头快，结尾慢。
pub(crate) fn ease_out(value: f32) -> f32 {
    1.0 - (1.0 - value).powi(4)
}

/// 两端慢，中间快。
pub(crate) fn ease_in_out(value: f32) -> f32 {
    if value < 0.5 { 8.0 * value.powi(4) } else { 1.0 - (2.0 - 2.0 * value).powi(4) / 2.0 }
}

/// 每秒按 `rate` 的速度靠近目标，与帧率无关。
pub(crate) fn approach(value: &mut f32, target: f32, rate: f32, seconds: f32) {
    *value += (target - *value) * (1.0 - (-seconds * rate).exp());
}

/// 弹簧的软硬。
#[derive(Clone, Copy)]
pub(crate) struct Feel {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spring {
    pub value: f32,
    velocity: f32,
}

impl Spring {
    pub fn at(value: f32) -> Self {
        Self { value, velocity: 0.0 }
    }

    pub fn step(&mut self, target: f32, feel: Feel, seconds: f32) {
        let steps = (seconds / SPRING_STEP).ceil().max(1.0);
        let step = seconds / steps;
        for _ in 0..steps as u32 {
            let force = (target - self.value) * feel.stiffness - self.velocity * feel.damping;
            self.velocity += force / feel.mass * step;
            self.value += self.velocity * step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEEL: Feel = Feel { stiffness: 90.0, damping: 15.0, mass: 0.9 };

    #[test]
    fn springs_settle_the_same_way_at_any_frame_rate() {
        let run = |frames: u32| {
            let mut spring = Spring::at(0.0);
            (0..frames).for_each(|_| spring.step(100.0, FEEL, 0.4 / frames as f32));
            spring.value
        };
        assert!((run(24) - run(8)).abs() < 3.0, "{} {}", run(24), run(8));
        let mut spring = Spring::at(0.0);
        (0..120).for_each(|_| spring.step(100.0, FEEL, 1.0 / 60.0));
        assert!((spring.value - 100.0).abs() < 0.1);
    }

    #[test]
    fn a_very_long_frame_does_not_explode() {
        let mut spring = Spring::at(0.0);
        spring.step(100.0, FEEL, 3.0);
        assert!((spring.value - 100.0).abs() < 0.1);
    }
}
