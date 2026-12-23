//! Per-node safe physical memory cap evaluation: Android physical-RAM policy
//! (zram/RAM-Boost excluded), Windows WDDM VRAM cliff reserve, desktop headroom.

use super::{LiveNodeInput, NodeOs, ThermalState};
use crate::memory_policy::{
    android_safe_ram_cap_mb, desktop_safe_ram_cap_mb, effective_available_ram_mb,
    SAFE_RAM_PERCENT_DEFAULT,
};

/// Returns true when a node's reported VRAM comes from a unified/integrated GPU
/// sharing system RAM (APU / Apple Silicon / iGPU-only host), so VRAM and RAM
/// caps must not be double-counted.
pub(super) fn is_uma_node(node: &LiveNodeInput) -> bool {
    node.vram_total_mb > 0.0
        && !node.local_gpus.is_empty()
        && !node.local_gpus.iter().any(|g| g.is_discrete)
}

/// Evaluates non-root safe physical memory cap:
/// - Android: <= `safe_ram_percent_override` (clamped 25..=50, default 45) of physical MemTotal,
///   <= 80% MemAvailable minus reserve, AND <= MemAvailable - 512 MB (0 when avail <= 768 MB).
///   Credits `load_state.resident_shard_mb` during live replans so loaded workers stay stable.
/// - Windows/Linux/EdgeARM: respects OS headroom (85% of available, total minus reserve).
pub fn compute_safe_caps(node: &LiveNodeInput) -> (f64, f64, ThermalState) {
    let (thermal_state, scale) = match node.os {
        NodeOs::Android => {
            if node.temp_c >= 48.0 || node.thermal_headroom >= 0.95 {
                (ThermalState::EmergencyOffload, 0.0)
            } else if node.temp_c >= 45.0 || node.thermal_headroom >= 0.90 {
                (ThermalState::Shed25, 0.75)
            } else if node.temp_c >= 42.0 {
                (ThermalState::Warn, 0.90)
            } else {
                (ThermalState::Cool, 1.0)
            }
        }
        _ => {
            if node.temp_c >= 88.0 {
                (ThermalState::EmergencyOffload, 0.0)
            } else if node.temp_c >= 82.0 {
                (ThermalState::Shed25, 0.75)
            } else if node.temp_c >= 75.0 {
                (ThermalState::Warn, 0.92)
            } else {
                (ThermalState::Cool, 1.0)
            }
        }
    };

    let eff_avail_mb = effective_available_ram_mb(
        node.is_master,
        node.total_ram_mb,
        node.available_ram_mb,
        node.load_state.as_ref(),
    );
    let resident_credit_mb = (eff_avail_mb - node.available_ram_mb.max(0.0)).max(0.0);

    let (raw_ram_cap, raw_vram_cap) = match node.os {
        NodeOs::Android => {
            let phys_cap = android_safe_ram_cap_mb(
                node.total_ram_mb,
                eff_avail_mb,
                node.safe_ram_percent_override
                    .unwrap_or(SAFE_RAM_PERCENT_DEFAULT),
            );
            // The device computes its own spawn gate at service start and rejects
            // `expectedMb > min(requested, localMaxSafeCapMb)`. Honor that reported cap
            // so a plan is never emitted that the worker is guaranteed to reject.
            let reported_cap = node.reported_safe_cap_mb.max(0.0);
            let phys_cap = if reported_cap > 0.0 {
                phys_cap.min(reported_cap)
            } else {
                phys_cap
            };
            // RAM-Boost/zram is telemetry only: a resident worker shard must fit in
            // physical RAM, otherwise the Android process is LMK-killed mid-load.
            let vram_cap = if phys_cap > 0.0 && node.vram_free_mb > 0.0 {
                let eff_vram_free = if node.vram_total_mb > 0.0 {
                    (node.vram_free_mb + resident_credit_mb).min(node.vram_total_mb)
                } else {
                    node.vram_free_mb + resident_credit_mb
                };
                let vram_reserve = (node.vram_total_mb * 0.08).max(256.0);
                (eff_vram_free - vram_reserve).clamp(0.0, phys_cap)
            } else {
                0.0
            };
            let ram_cap = (phys_cap - vram_cap).max(0.0);
            (ram_cap, vram_cap)
        }
        NodeOs::Windows => {
            let ram_cap = desktop_safe_ram_cap_mb(NodeOs::Windows, node.total_ram_mb, eff_avail_mb);
            // Windows WDDM VRAM cliff protection: reserve 12% or 512MB minimum on Windows GPUs.
            let vram_cap = if node.vram_free_mb > 0.0 {
                let vram_reserve = (node.vram_total_mb * 0.12).max(512.0);
                (node.vram_free_mb - vram_reserve).max(0.0)
            } else {
                0.0
            };
            if is_uma_node(node) {
                let capped_vram = vram_cap.min(ram_cap);
                ((ram_cap - capped_vram).max(0.0), capped_vram)
            } else {
                (ram_cap, vram_cap)
            }
        }
        NodeOs::Linux | NodeOs::EdgeArm | NodeOs::WebGPU => {
            let ram_cap = desktop_safe_ram_cap_mb(node.os, node.total_ram_mb, eff_avail_mb);
            let vram_cap = if node.vram_free_mb > 0.0 {
                let vram_reserve = (node.vram_total_mb * 0.08).max(256.0);
                (node.vram_free_mb - vram_reserve).max(0.0)
            } else {
                0.0
            };
            if is_uma_node(node) {
                let capped_vram = vram_cap.min(ram_cap);
                ((ram_cap - capped_vram).max(0.0), capped_vram)
            } else {
                (ram_cap, vram_cap)
            }
        }
    };

    // Keep Master online with minimal floor even if warm, while Workers shed cleanly to 0 on emergency.
    let eff_scale = if node.is_master && scale == 0.0 {
        0.5
    } else {
        scale
    };

    (
        raw_ram_cap * eff_scale,
        raw_vram_cap * eff_scale,
        thermal_state,
    )
}
