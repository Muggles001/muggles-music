/// 设备性能分档，只决定画面等级的起点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceTier {
    Low,
    Medium,
    High,
}

const MEDIUM_MEMORY: u64 = 2560 * 1024 * 1024;
const GLES_3_0: u32 = 0x3_0000;

impl DeviceTier {
    /// `gles_version` 高 16 位是主版本，低 16 位是次版本。
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn classify(is_low_ram: bool, gles_version: u32, memory_bytes: u64) -> Self {
        if is_low_ram || gles_version < GLES_3_0 {
            Self::Low
        } else if memory_bytes < MEDIUM_MEMORY {
            Self::Medium
        } else {
            Self::High
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn low_memory_or_old_graphics_start_at_the_bottom() {
        assert_eq!(DeviceTier::classify(true, 0x3_0002, 4 * GIB), DeviceTier::Low);
        assert_eq!(DeviceTier::classify(false, 0x2_0000, 4 * GIB), DeviceTier::Low);
    }

    #[test]
    fn memory_separates_the_other_two() {
        assert_eq!(DeviceTier::classify(false, 0x3_0000, 2 * GIB), DeviceTier::Medium);
        assert_eq!(DeviceTier::classify(false, 0x3_0002, 3 * GIB), DeviceTier::High);
    }
}
