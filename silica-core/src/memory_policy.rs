//! Shared OS-branched physical memory policy used by both the coordinator planner
//! (`planner.rs`), standalone worker (`worker.rs`), and Android spawn gate (`DynamicLoadBalancer.kt`).
//!
//! Hard invariants:
//! - Android never adds virtual swap / zRAM / RAM-Boost capacity onto usable tensor RAM.
//! - Android stays strictly <= 50% of physical `MemTotal` (default 45%, clamped `25..=50`).
//! - Android leaves at least 512 MB post-load `MemAvailable` headroom (returns `0.0` when
//!   `available_ram_mb <= 768.0`) so workers never trip the 400 MB emergency shed loop.
//! - Windows/Linux/EdgeARM retain desktop headroom ratios (`desktop_safe_ram_cap_mb`).

use crate::planner::{NodeOs, WorkerLoadPhase, WorkerLoadState};

// Re-export the zero-dependency Android physical-RAM policy from `crates/silica-policy`
// so `clusterd` and future Android JNI bindings share a single source of truth.
#[allow(unused_imports)]
pub use silica_policy::{
    android_safe_ram_cap_mb, clamp_safe_ram_percent, ANDROID_HARD_OS_RESERVE_MB,
    ANDROID_MIN_ALLOC_AVAILABLE_MB, SAFE_RAM_PERCENT_DEFAULT, SAFE_RAM_PERCENT_MAX,
    SAFE_RAM_PERCENT_MIN,
};

/// Desktop/edge: OS headroom (85% of available or total minus an 18–22% reserve).
pub fn desktop_safe_ram_cap_mb(os: NodeOs, total_ram_mb: f64, available_ram_mb: f64) -> f64 {
    if !total_ram_mb.is_finite() || !available_ram_mb.is_finite() || total_ram_mb <= 0.0 {
        return 0.0;
    }
    match os {
        NodeOs::Windows => {
            let reserve = (total_ram_mb * 0.22).max(2048.0);
            (available_ram_mb - reserve * 0.35)
                .min((total_ram_mb - reserve).max(0.0))
                .max(0.0)
        }
        _ => {
            let reserve = (total_ram_mb * 0.18).max(768.0);
            (available_ram_mb * 0.85)
                .min((total_ram_mb - reserve).max(0.0))
                .max(0.0)
        }
    }
}

/// NodeOs-branched safe physical RAM cap: the single policy every spawn gate uses.
pub fn safe_ram_cap_mb_for_os(
    os: NodeOs,
    total_ram_mb: f64,
    available_ram_mb: f64,
    safe_ram_percent: u32,
) -> f64 {
    match os {
        NodeOs::Android => {
            android_safe_ram_cap_mb(total_ram_mb, available_ram_mb, safe_ram_percent)
        }
        _ => desktop_safe_ram_cap_mb(os, total_ram_mb, available_ram_mb),
    }
}

/// Maps a host probe (`os_name`/`arch`) to the `NodeOs` branch used for the RAM policy.
pub fn node_os_from_host(os_name: &str, arch: &str) -> NodeOs {
    match os_name.to_ascii_lowercase().as_str() {
        "android" => NodeOs::Android,
        "windows" => NodeOs::Windows,
        "edge-arm" | "rpi" | "sbc" => NodeOs::EdgeArm,
        "webgpu" => NodeOs::WebGPU,
        "macos" | "darwin" => NodeOs::Linux,
        // Android NDK builds report os_name="linux"; ARM Linux SBCs map to EdgeArm.
        _ if cfg!(target_os = "android") => NodeOs::Android,
        _ if arch == "aarch64" || arch == "arm" => NodeOs::EdgeArm,
        _ => NodeOs::Linux,
    }
}

/// Prevents self-shrinking caps during live heartbeats/replans by crediting back a loaded
/// worker's own currently resident shard footprint (`WorkerLoadState.resident_shard_mb`),
/// strictly bounded by `total_ram_mb`.
pub fn effective_available_ram_mb(
    is_master: bool,
    total_ram_mb: f64,
    available_ram_mb: f64,
    load_state: Option<&WorkerLoadState>,
) -> f64 {
    let raw = if available_ram_mb.is_finite() {
        available_ram_mb.max(0.0)
    } else {
        0.0
    };
    if is_master || !total_ram_mb.is_finite() || total_ram_mb <= 0.0 {
        return raw;
    }
    let resident_credit = match load_state {
        Some(ls)
            if matches!(
                ls.phase,
                WorkerLoadPhase::Loading | WorkerLoadPhase::Verifying | WorkerLoadPhase::Ready
            ) && ls.resident_shard_mb.is_finite()
                && ls.resident_shard_mb > 0.0 =>
        {
            ls.resident_shard_mb
        }
        _ => 0.0,
    };
    (raw + resident_credit).min(total_ram_mb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SafeCapVector {
        name: String,
        total_ram_mb: f64,
        available_ram_mb: f64,
        safe_ram_percent: u32,
        expected_cap_mb: f64,
    }

    #[test]
    fn android_safe_cap_matches_shared_parity_vectors() {
        let raw = include_str!("../../tests/fixtures/android_safe_cap_vectors.json");
        let vectors: Vec<SafeCapVector> = serde_json::from_str(raw).expect("valid parity vectors");
        assert!(!vectors.is_empty());
        for v in vectors {
            let got =
                android_safe_ram_cap_mb(v.total_ram_mb, v.available_ram_mb, v.safe_ram_percent)
                    .floor();
            assert_eq!(
                got, v.expected_cap_mb,
                "vector `{}` mismatch: total={}, avail={}, pct={}",
                v.name, v.total_ram_mb, v.available_ram_mb, v.safe_ram_percent
            );
            if got > 0.0 {
                let post_load_avail = v.available_ram_mb - got;
                assert!(
                    post_load_avail >= 512.0 - 1e-6,
                    "vector `{}` left only {} MB post-load (< 512 MB reserve, risks 400 MB shed loop)",
                    v.name,
                    post_load_avail
                );
            }
        }
    }

    #[test]
    fn tight_available_ram_prevents_400mb_shed_oscillation_loop() {
        for avail in [450.0, 600.0, 768.0, 800.0, 900.0, 1000.0, 1100.0, 1200.0] {
            let cap = android_safe_ram_cap_mb(4096.0, avail, 50);
            if cap > 0.0 {
                assert!(
                    avail - cap >= 512.0 - 1e-6,
                    "avail={avail} allocated cap={cap}, leaving {} MB <= 512 MB",
                    avail - cap
                );
            } else {
                assert!(avail <= 768.0);
            }
        }
    }

    #[test]
    fn desktop_policy_stays_distinct_from_android_50pct_cap() {
        let win_cap = safe_ram_cap_mb_for_os(NodeOs::Windows, 32768.0, 26000.0, 45);
        assert!(win_cap > 32768.0 * 0.50);
        let linux_cap = safe_ram_cap_mb_for_os(NodeOs::Linux, 16384.0, 14000.0, 45);
        assert!(linux_cap > 16384.0 * 0.50);
    }

    #[test]
    fn effective_available_credits_active_resident_shard_only() {
        let ready = WorkerLoadState {
            phase: WorkerLoadPhase::Ready,
            resident_shard_mb: 1400.0,
            ..Default::default()
        };
        assert_eq!(
            effective_available_ram_mb(false, 7299.0, 1800.0, Some(&ready)),
            3200.0
        );

        let idle = WorkerLoadState {
            phase: WorkerLoadPhase::Idle,
            resident_shard_mb: 1400.0,
            ..Default::default()
        };
        assert_eq!(
            effective_available_ram_mb(false, 7299.0, 1800.0, Some(&idle)),
            1800.0
        );

        // Master never credits worker load_state.
        assert_eq!(
            effective_available_ram_mb(true, 16384.0, 6000.0, Some(&ready)),
            6000.0
        );
    }

    #[test]
    fn macos_apple_silicon_maps_to_desktop_policy_never_edge_arm() {
        assert_eq!(node_os_from_host("macos", "aarch64"), NodeOs::Linux);
        assert_eq!(node_os_from_host("darwin", "x86_64"), NodeOs::Linux);
        assert_eq!(node_os_from_host("linux", "aarch64"), NodeOs::EdgeArm);
        assert_eq!(node_os_from_host("android", "aarch64"), NodeOs::Android);
    }
}
