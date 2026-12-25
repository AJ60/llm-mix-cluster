//! Zero-dependency shared Android physical-RAM safety cap policy.
//!
//! Used by `silica-core` (coordinator planner + standalone worker spawn gate)
//! and ready for reuse in Android JNI (`crates/silica-android-jni`).
//!
//! Hard invariants:
//! - Android never adds virtual swap / zRAM / RAM-Boost capacity onto usable tensor RAM.
//! - Android stays strictly <= 50% of physical `MemTotal` (default 45%, clamped `25..=50`).
//! - Android leaves at least 512 MB post-load `MemAvailable` headroom (returns `0.0` when
//!   `available_ram_mb <= 768.0`) so workers never trip the 400 MB emergency shed loop.

/// Physical-RAM policy bounds shared by the planner, the Rust worker spawn gate and the
/// Android worker's `SILICA_SAFE_CAP_MB` spawn gate (`DynamicLoadBalancer.androidSpawnSafeCapMb`).
pub const SAFE_RAM_PERCENT_MIN: u32 = 25;
pub const SAFE_RAM_PERCENT_MAX: u32 = 50;
pub const SAFE_RAM_PERCENT_DEFAULT: u32 = 45;

/// Minimum pre-load physical `MemAvailable` required to allocate at least a 256 MB shard
/// while still leaving >= 512 MB post-load headroom above Android's 400 MB emergency shed floor.
pub const ANDROID_MIN_ALLOC_AVAILABLE_MB: f64 = 768.0;
pub const ANDROID_HARD_OS_RESERVE_MB: f64 = 512.0;

pub fn clamp_safe_ram_percent(percent: u32) -> u32 {
    percent.clamp(SAFE_RAM_PERCENT_MIN, SAFE_RAM_PERCENT_MAX)
}

/// Android: (<= pct% of physical MemTotal) AND (<= 80% MemAvailable minus a small OS reserve)
/// AND (<= MemAvailable - 512 MB), returning 0 when MemAvailable <= 768 MB.
/// zRAM / OEM RAM-Boost is deliberately excluded: a resident shard must fit in physical DRAM.
pub fn android_safe_ram_cap_mb(
    total_ram_mb: f64,
    available_ram_mb: f64,
    safe_ram_percent: u32,
) -> f64 {
    if !total_ram_mb.is_finite()
        || !available_ram_mb.is_finite()
        || total_ram_mb <= 0.0
        || available_ram_mb <= ANDROID_MIN_ALLOC_AVAILABLE_MB
    {
        return 0.0;
    }
    let pct = clamp_safe_ram_percent(safe_ram_percent) as f64;
    let reserve = 256.0_f64.min(available_ram_mb * 0.15);
    let avail_80 = (available_ram_mb * 0.80 - reserve).max(0.0);
    let avail_floor = (available_ram_mb - ANDROID_HARD_OS_RESERVE_MB).max(0.0);
    let total_cap = (total_ram_mb * pct / 100.0).max(0.0);
    avail_80.min(avail_floor).min(total_cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_percent_to_bounds() {
        assert_eq!(clamp_safe_ram_percent(10), SAFE_RAM_PERCENT_MIN);
        assert_eq!(clamp_safe_ram_percent(45), 45);
        assert_eq!(clamp_safe_ram_percent(90), SAFE_RAM_PERCENT_MAX);
    }

    #[test]
    fn rejects_non_finite_and_low_memory() {
        assert_eq!(android_safe_ram_cap_mb(f64::NAN, 4096.0, 45), 0.0);
        assert_eq!(android_safe_ram_cap_mb(4096.0, 768.0, 50), 0.0);
        assert_eq!(android_safe_ram_cap_mb(0.0, 4096.0, 45), 0.0);
    }

    #[test]
    fn preserves_512mb_post_load_headroom() {
        for avail in [450.0, 600.0, 768.0, 800.0, 900.0, 1000.0, 1100.0, 1200.0] {
            let cap = android_safe_ram_cap_mb(4096.0, avail, 50);
            if cap > 0.0 {
                assert!(avail - cap >= ANDROID_HARD_OS_RESERVE_MB - 1e-6);
            } else {
                assert!(avail <= ANDROID_MIN_ALLOC_AVAILABLE_MB);
            }
        }
    }
}
