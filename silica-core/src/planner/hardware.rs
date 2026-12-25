//! Shared hardware capability model, static bandwidth/compute priors and
//! per-layer latency costs.
//!
//! This is the single source of truth for planner, estimation, and tier CLI
//! emission decisions:
//! - `node_effective_stage_params` replaces the old OS/quant `base_node_eta`
//!   heuristic with tier-aware effective bandwidth.
//! - `per_layer_ms` models dense and MoE layers from `LayerFootprint`.
//! - `split_node_block_to_tiers` / `split_worker_block_to_tiers` assign a
//!   contiguous node layer block across execution tiers using predicted
//!   latency and exact tier budgets. The CLI emitter consumes the same
//!   capability tiers and splits.

use super::config::ModelLoadConfig;
use super::partition::quant_cost_class;
use super::{LiveNodeInput, NodeOs, ThermalState};
use crate::gguf::{GgufModelCard, LayerFootprint, ModelArchMode};
use crate::history::LearnedProfile;
use crate::protocol::{FLAG_ARM_DOTPROD, FLAG_VULKAN_FP16};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TierKind {
    DiscreteGpu { dev_id: String },
    IntegratedGpu { dev_id: String },
    Cpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KernelClass {
    Cuda,
    VulkanFp16,
    CpuKleidiAi,
    CpuNeon,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResidentWeightMode {
    /// All layer weights (+ KV when included) count against this tier's budget.
    FullLayer,
    /// Routed MoE experts execute on CPU (`-ot .ffn_.*_exps.=CPU`); only
    /// attention weights (+ KV when included) stay resident on this GPU tier.
    AttentionOnly,
}

#[derive(Debug, Clone)]
pub(super) struct ExecutionTier {
    pub tier_id: String,
    pub kind: TierKind,
    pub budget_mb: f64,
    pub eff_bw_gbps: f64,
    pub compute_tflops: f64,
    pub speed_mult: f64,
    pub resident_weights: ResidentWeightMode,
    pub include_kv_in_budget: bool,
    pub cpu_eff_bw_gbps: f64,
    pub cpu_compute_tflops: f64,
    pub max_layers: Option<u32>,
}

/// Inputs to [`build_master_tiers`] that come from plan-level derived facts.
pub(super) struct MasterTierInputs {
    pub safe_cap_mb: f64,
    pub effective_pinned_overhead_mb: f64,
    pub has_discrete_gpu: bool,
    pub low_vram_large_moe: bool,
    pub all_master_attn_fits_in_dgpu: bool,
    pub dgpu_moe_assist: bool,
    pub planned_master_layers: u32,
    pub master_vram_safe: f64,
    pub master_attn_unit_mb: f64,
    pub full_attn_vram_need_mb: f64,
    pub avg_attn_weight_mb: f64,
    pub avg_layer_cost_mb: f64,
    pub avg_kv_mb: f64,
    pub auto_nkvo: bool,
}

/// Inputs to [`build_worker_tiers`].
pub(super) struct WorkerTierInputs {
    pub safe_cap_mb: f64,
    pub vram_safe_mb: f64,
    pub include_kv_in_budget: bool,
    pub secondary_cpu_enabled: bool,
}

struct TierSpec {
    tier_id: String,
    kind: TierKind,
    budget_mb: f64,
    thermal_state: ThermalState,
    resident_weights: ResidentWeightMode,
    include_kv_in_budget: bool,
    max_layers: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct TierSlice {
    pub tier_index: usize,
    pub layer_count: u32,
    pub memory_mb: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct TierLayerSplit {
    pub slices: Vec<TierSlice>,
}

impl TierLayerSplit {
    pub(super) fn counts(&self, tier_count: usize) -> Vec<u32> {
        let mut counts = vec![0u32; tier_count];
        for slice in &self.slices {
            if slice.tier_index < counts.len() {
                counts[slice.tier_index] += slice.layer_count;
            }
        }
        counts
    }
}

/// Request shared by the master and worker tier split helpers.
pub(super) struct TierSplitRequest<'a> {
    pub block_start: u32,
    pub block_count: u32,
    pub profiles: &'a [LayerFootprint],
    pub card: &'a GgufModelCard,
    pub cfg: &'a ModelLoadConfig,
    pub lazy_stream: bool,
    pub disk_mbps: Option<f64>,
}

/// True when a registered worker should expose a GPU execution tier. Real
/// v11 Android registrations set `vram_total_mb > 0` only for active Vulkan,
/// while legacy/synthetic inputs without metadata preserve that signal.
pub(super) fn worker_gpu_active(node: &LiveNodeInput) -> bool {
    if node.is_master || node.vram_total_mb <= 0.0 {
        return false;
    }
    let backend = node.backend_type.as_deref().map(|b| b.to_ascii_lowercase());
    let vulkan_flag = node.handshake_flags & FLAG_VULKAN_FP16 != 0;
    let backend_gpu = backend
        .as_deref()
        .is_some_and(|b| b.contains("vulkan") || b.contains("cuda") || b.contains("metal"));
    if vulkan_flag || backend_gpu {
        return true;
    }
    let backend_cpu = backend.as_deref().is_some_and(|b| {
        b.contains("cpu") || b.contains("neon") || b.contains("armv") || b.contains("kleidi")
    });
    if backend_cpu {
        return false;
    }
    // Legacy/synthetic fixture: VRAM reported without any backend handshake
    // metadata was always treated as an offload-capable worker.
    backend.is_none() && node.handshake_flags == 0
}

pub(super) fn kernel_class(
    node: &LiveNodeInput,
    kind: &TierKind,
    quant_label: &str,
) -> KernelClass {
    match kind {
        TierKind::DiscreteGpu { dev_id } | TierKind::IntegratedGpu { dev_id } => {
            let dev_upper = dev_id.to_ascii_uppercase();
            let backend_lower = node
                .backend_type
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if dev_upper.starts_with("CUDA") || backend_lower.contains("cuda") {
                KernelClass::Cuda
            } else if dev_upper.starts_with("VULKAN")
                || dev_upper.starts_with("METAL")
                || backend_lower.contains("vulkan")
                || matches!(kind, TierKind::IntegratedGpu { .. })
            {
                KernelClass::VulkanFp16
            } else if dev_upper.is_empty() {
                KernelClass::Unknown
            } else {
                KernelClass::VulkanFp16
            }
        }
        TierKind::Cpu => {
            let accelerated = quant_cost_class(quant_label)
                == super::partition::QuantCostClass::KleidiAiAccelerated;
            if node.os == NodeOs::Android && accelerated {
                let dotprod = node.handshake_flags & FLAG_ARM_DOTPROD != 0;
                let calibrated = node.compute_tflops >= 1.0
                    || dotprod
                    || node.calibration_score.unwrap_or(0) >= 20;
                if calibrated {
                    KernelClass::CpuKleidiAi
                } else {
                    KernelClass::CpuNeon
                }
            } else if node.compute_tflops <= 0.0 && node.mem_bw_gbps <= 0.0 {
                KernelClass::Unknown
            } else {
                KernelClass::CpuNeon
            }
        }
    }
}

fn quant_is_accelerated(quant_label: &str) -> bool {
    quant_cost_class(quant_label) == super::partition::QuantCostClass::KleidiAiAccelerated
}

fn lookup_gpu_vram_bw_gbps(name: &str) -> Option<f64> {
    let lower = name.to_ascii_lowercase();
    // Small static table of common laptop/desktop GPUs. Specific SKUs precede
    // their broader family prefixes.
    const TABLE: &[(&str, f64)] = &[
        ("rtx 5090", 1792.0),
        ("rtx 5080", 960.0),
        ("rtx 4090", 1008.0),
        ("rtx 4080", 717.0),
        ("rtx 4070 laptop", 256.0),
        ("rtx 4070", 504.0),
        ("rtx 4060 laptop", 256.0),
        ("rtx 4060", 272.0),
        ("rtx 3080 laptop", 448.0),
        ("rtx 3080", 760.0),
        ("rtx 3070 laptop", 384.0),
        ("rtx 3070", 448.0),
        ("rtx 3060 laptop", 336.0),
        ("rtx 3060", 360.0),
        ("rtx 3050 laptop", 168.0),
        ("rtx 3050", 224.0),
        ("rtx 2080", 448.0),
        ("rtx 2070", 448.0),
        ("rtx 2060", 336.0),
        ("gtx 1660", 192.0),
        ("gtx 1650", 128.0),
        ("mx450", 80.0),
        ("radeon rx 7900", 960.0),
        ("radeon rx 6800", 512.0),
        ("radeon rx 6600", 224.0),
        ("intel arc a770", 560.0),
    ];
    TABLE
        .iter()
        .find_map(|(needle, bw)| lower.contains(needle).then_some(*bw))
}

fn lookup_gpu_compute_tflops(name: &str) -> Option<f64> {
    let lower = name.to_ascii_lowercase();
    const TABLE: &[(&str, f64)] = &[
        ("rtx 5090", 104.8),
        ("rtx 4090", 82.6),
        ("rtx 4080", 48.7),
        ("rtx 4070 laptop", 29.0),
        ("rtx 4070", 29.1),
        ("rtx 4060 laptop", 15.1),
        ("rtx 4060", 15.1),
        ("rtx 3080 laptop", 20.0),
        ("rtx 3080", 29.8),
        ("rtx 3070 laptop", 15.9),
        ("rtx 3070", 20.3),
        ("rtx 3060 laptop", 13.0),
        ("rtx 3060", 12.7),
        ("rtx 3050 laptop", 9.8),
        ("rtx 3050", 9.1),
        ("gtx 1660", 5.0),
        ("gtx 1650", 3.0),
    ];
    TABLE
        .iter()
        .find_map(|(needle, tf)| lower.contains(needle).then_some(*tf))
}

fn gpu_kernel_bandwidth_factor(kernel: KernelClass, accelerated: bool, discrete: bool) -> f64 {
    match kernel {
        KernelClass::Cuda | KernelClass::VulkanFp16 if discrete => {
            if accelerated {
                0.65
            } else {
                0.50
            }
        }
        KernelClass::Cuda | KernelClass::VulkanFp16 => {
            if accelerated {
                0.55
            } else {
                0.42
            }
        }
        _ => {
            if accelerated {
                0.45
            } else {
                0.30
            }
        }
    }
}

fn cpu_kernel_bandwidth_factor(node: &LiveNodeInput, kernel: KernelClass) -> f64 {
    match kernel {
        KernelClass::CpuKleidiAi => 0.30,
        KernelClass::CpuNeon if node.os == NodeOs::Android => 0.12,
        KernelClass::CpuNeon => 0.35,
        _ => 0.12,
    }
}

/// Effective read bandwidth in GB/s for a tier before thermal/learned scaling.
pub(super) fn tier_effective_bandwidth(
    node: &LiveNodeInput,
    kind: &TierKind,
    kernel: KernelClass,
    quant_label: &str,
) -> f64 {
    let accelerated = quant_is_accelerated(quant_label);
    match kind {
        TierKind::DiscreteGpu { .. } | TierKind::IntegratedGpu { .. } => {
            let is_discrete = matches!(kind, TierKind::DiscreteGpu { .. });
            let prior = if is_discrete && node.is_master && !node.local_gpus.is_empty() {
                let dev_id = match kind {
                    TierKind::DiscreteGpu { dev_id } => dev_id,
                    _ => unreachable!("matched discrete tier"),
                };
                node.local_gpus
                    .iter()
                    .find(|g| &g.dev_id == dev_id)
                    .map(|dev| {
                        lookup_gpu_vram_bw_gbps(&dev.name)
                            .unwrap_or_else(|| (node.mem_bw_gbps.max(10.0) * 2.0).max(100.0))
                    })
                    .unwrap_or_else(|| node.mem_bw_gbps.max(10.0))
            } else {
                node.mem_bw_gbps.max(10.0)
            };
            let factor = if matches!(kind, TierKind::IntegratedGpu { .. }) && node.is_master {
                // Shared-RAM desktop iGPUs contend with CPU memory; keep them
                // below a dedicated discrete GPU prior.
                if accelerated {
                    0.45
                } else {
                    0.35
                }
            } else {
                gpu_kernel_bandwidth_factor(kernel, accelerated, is_discrete)
            };
            (prior * factor).max(0.5)
        }
        TierKind::Cpu => {
            (node.mem_bw_gbps.max(10.0) * cpu_kernel_bandwidth_factor(node, kernel)).max(0.5)
        }
    }
}

fn thermal_bandwidth_factor(state: ThermalState, os: NodeOs) -> f64 {
    if os == NodeOs::Android {
        match state {
            ThermalState::Cool => 1.0,
            ThermalState::Warn => 0.85,
            ThermalState::Shed25 => 0.50,
            ThermalState::EmergencyOffload => 0.05,
        }
    } else {
        // Desktop/laptop CPUs & GPUs throttle boost clocks (~15-40%), not 95%,
        // so keep throughput estimation realistic instead of fleeing a warm PC
        // onto slow remote USB/LAN workers.
        match state {
            ThermalState::Cool => 1.0,
            ThermalState::Warn => 0.90,
            ThermalState::Shed25 => 0.75,
            ThermalState::EmergencyOffload => 0.60,
        }
    }
}

fn learned_multiplier(node: &LiveNodeInput, learned: Option<&LearnedProfile>) -> f64 {
    learned
        .and_then(|l| l.node_efficiency.get(&node.node_id).copied())
        .unwrap_or(1.0)
        .clamp(0.25, 2.0)
}

fn cpu_compute_ceiling(node: &LiveNodeInput) -> f64 {
    node.cpu_compute_tflops
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or_else(|| node.compute_tflops.max(0.1))
        .max(0.1)
}

fn tier_compute_ceiling(node: &LiveNodeInput, kind: &TierKind, accelerated: bool) -> f64 {
    match kind {
        TierKind::DiscreteGpu { dev_id } | TierKind::IntegratedGpu { dev_id } => {
            if node.is_master && !node.local_gpus.is_empty() {
                if let Some(dev) = node.local_gpus.iter().find(|g| &g.dev_id == dev_id) {
                    if dev.is_discrete {
                        if let Some(tf) = lookup_gpu_compute_tflops(&dev.name) {
                            return tf.max(0.5);
                        }
                    }
                }
            }
            if node.is_master {
                (cpu_compute_ceiling(node) * 4.0).max(0.5)
            } else {
                (node.compute_tflops.max(0.1) * if accelerated { 1.0 } else { 0.6 }).max(0.1)
            }
        }
        TierKind::Cpu => cpu_compute_ceiling(node),
    }
}

/// Remote per-token fixed stage overhead (RTT + activation transfer + loss).
/// Unmeasured links are treated conservatively (bandwidth prior halved).
pub(super) fn remote_fixed_stage_ms(node: &LiveNodeInput, hidden_dim: f64) -> f64 {
    if node.is_master {
        return 0.0;
    }
    let raw_bw = node.bandwidth_mbps.max(1.0);
    let effective_bw = if node.bandwidth_measured {
        raw_bw
    } else {
        (raw_bw * 0.5).max(1.0)
    };
    3.0 * node.rtt_p95_ms.max(0.1)
        + (2.0 * hidden_dim * 4.0 * 8.0) / (effective_bw * 1000.0)
        + node.pkt_loss_pct.max(0.0) * 20.0
}

fn build_execution_tier(
    node: &LiveNodeInput,
    card: &GgufModelCard,
    learned: Option<&LearnedProfile>,
    spec: TierSpec,
) -> ExecutionTier {
    let kernel = kernel_class(node, &spec.kind, &card.quant_label);
    let accelerated = quant_is_accelerated(&card.quant_label);
    let raw_bw = tier_effective_bandwidth(node, &spec.kind, kernel, &card.quant_label);
    let tau = thermal_bandwidth_factor(spec.thermal_state, node.os);
    let cpu_kernel = kernel_class(node, &TierKind::Cpu, &card.quant_label);
    let cpu_raw_bw = tier_effective_bandwidth(node, &TierKind::Cpu, cpu_kernel, &card.quant_label);
    let speed_mult = learned_multiplier(node, learned);
    let compute_tflops = tier_compute_ceiling(node, &spec.kind, accelerated);
    ExecutionTier {
        tier_id: spec.tier_id,
        kind: spec.kind,
        budget_mb: spec.budget_mb.max(0.0),
        eff_bw_gbps: (raw_bw * tau).max(0.05),
        compute_tflops,
        speed_mult,
        resident_weights: spec.resident_weights,
        include_kv_in_budget: spec.include_kv_in_budget,
        cpu_eff_bw_gbps: (cpu_raw_bw * tau).max(0.05),
        cpu_compute_tflops: cpu_compute_ceiling(node),
        max_layers: spec.max_layers,
    }
}

pub(super) fn node_effective_stage_params(
    node: &LiveNodeInput,
    thermal_state: ThermalState,
    quant_label: &str,
    hidden_dim: f64,
    learned: Option<&LearnedProfile>,
) -> (f64, f64) {
    let tau = thermal_bandwidth_factor(thermal_state, node.os);
    let speed_mult = learned_multiplier(node, learned);
    let best_bw = if node.is_master {
        if !node.local_gpus.is_empty() {
            let mut best = 0.0_f64;
            for dev in &node.local_gpus {
                let kind = if dev.is_discrete {
                    TierKind::DiscreteGpu {
                        dev_id: dev.dev_id.clone(),
                    }
                } else {
                    TierKind::IntegratedGpu {
                        dev_id: dev.dev_id.clone(),
                    }
                };
                let kernel = kernel_class(node, &kind, quant_label);
                best = best.max(tier_effective_bandwidth(node, &kind, kernel, quant_label));
            }
            let cpu_kind = TierKind::Cpu;
            let cpu_kernel = kernel_class(node, &cpu_kind, quant_label);
            best.max(tier_effective_bandwidth(
                node,
                &cpu_kind,
                cpu_kernel,
                quant_label,
            ))
        } else if node.vram_total_mb > 0.0 {
            // Synthetic/legacy master with VRAM but no enumerated device list:
            // preserve the established 0.65 GPU utilization prior.
            node.mem_bw_gbps.max(10.0) * 0.65
        } else {
            let cpu_kind = TierKind::Cpu;
            let cpu_kernel = kernel_class(node, &cpu_kind, quant_label);
            tier_effective_bandwidth(node, &cpu_kind, cpu_kernel, quant_label)
        }
    } else if worker_gpu_active(node) {
        let kind = TierKind::IntegratedGpu {
            dev_id: "RPC".to_string(),
        };
        let kernel = kernel_class(node, &kind, quant_label);
        tier_effective_bandwidth(node, &kind, kernel, quant_label)
    } else {
        let kind = TierKind::Cpu;
        let kernel = kernel_class(node, &kind, quant_label);
        tier_effective_bandwidth(node, &kind, kernel, quant_label)
    };
    let eff_bw = (best_bw * speed_mult * tau).max(0.5);
    let remote_fixed_ms = if node.is_master {
        0.0
    } else {
        remote_fixed_stage_ms(node, hidden_dim)
    };
    (eff_bw, remote_fixed_ms)
}

/// Build Master GPU/iGPU/CPU execution tiers using the existing eligibility
/// rules and safe budgets, with capability-aware bandwidth priors.
pub(super) fn build_master_tiers(
    node: &LiveNodeInput,
    thermal_state: ThermalState,
    card: &GgufModelCard,
    cfg: &ModelLoadConfig,
    learned: Option<&LearnedProfile>,
    inputs: &MasterTierInputs,
) -> Vec<ExecutionTier> {
    let mut tiers = Vec::new();
    if node.local_gpus.is_empty() {
        return tiers;
    }
    let igpu_count = node.local_gpus.iter().filter(|g| !g.is_discrete).count();
    let master_ram_after_pinned =
        (inputs.safe_cap_mb - inputs.effective_pinned_overhead_mb).max(0.0);
    let igpu_each_ram_cap = if igpu_count > 0 {
        (master_ram_after_pinned * 0.50) / igpu_count as f64
    } else {
        0.0
    };
    let avg_layer_cost = inputs.avg_layer_cost_mb.max(1e-6);
    let kv_charge = if inputs.auto_nkvo {
        0.0
    } else {
        inputs.avg_kv_mb.max(0.0)
    };

    for (i, dev) in node.local_gpus.iter().enumerate() {
        let kind = if dev.is_discrete {
            TierKind::DiscreteGpu {
                dev_id: dev.dev_id.clone(),
            }
        } else {
            TierKind::IntegratedGpu {
                dev_id: dev.dev_id.clone(),
            }
        };
        let (budget_mb, resident, max_layers) = if dev.is_discrete {
            let safe_mb = if inputs.low_vram_large_moe && !inputs.dgpu_moe_assist {
                0.0
            } else {
                let free = if dev.free_mb > 0.0 {
                    dev.free_mb
                } else {
                    inputs.master_vram_safe
                };
                let reserve = if node.os == NodeOs::Windows {
                    (dev.total_mb * 0.12).max(512.0)
                } else {
                    (dev.total_mb * 0.08).max(256.0)
                };
                let capped = (free - reserve).max(0.0);
                if inputs.all_master_attn_fits_in_dgpu {
                    capped.max(inputs.full_attn_vram_need_mb - 600.0)
                } else if inputs.low_vram_large_moe && inputs.dgpu_moe_assist {
                    capped * 0.65
                } else {
                    capped
                }
            };
            let moe_offload = inputs.low_vram_large_moe && cfg.moe_cpu_offload;
            let resident = if moe_offload {
                ResidentWeightMode::AttentionOnly
            } else {
                ResidentWeightMode::FullLayer
            };
            let eff_cost = if moe_offload {
                if inputs.all_master_attn_fits_in_dgpu {
                    inputs.master_attn_unit_mb + kv_charge
                } else {
                    let attn_cost = if inputs.avg_attn_weight_mb > 0.0 {
                        inputs.avg_attn_weight_mb
                    } else {
                        avg_layer_cost * 0.35
                    };
                    attn_cost.max(96.0)
                }
            } else {
                avg_layer_cost
            }
            .max(1e-6);
            let max_layers = if inputs.all_master_attn_fits_in_dgpu {
                inputs.planned_master_layers
            } else if inputs.low_vram_large_moe && inputs.dgpu_moe_assist {
                if safe_mb > 0.0 {
                    (safe_mb / eff_cost).floor().clamp(1.0, 8.0) as u32
                } else {
                    0
                }
            } else {
                (safe_mb / avg_layer_cost).floor().max(0.0) as u32
            };
            (safe_mb, resident, Some(max_layers))
        } else if (inputs.has_discrete_gpu && !cfg.gpu_assist) || inputs.low_vram_large_moe {
            // Skip shared-RAM iGPUs when a dGPU is preferred, and on low-VRAM large MoE.
            (0.0, ResidentWeightMode::FullLayer, Some(0))
        } else {
            let dev_free = if dev.free_mb > 0.0 {
                (dev.free_mb - 512.0).max(0.0)
            } else {
                igpu_each_ram_cap
            };
            let budget = dev_free.min(igpu_each_ram_cap);
            let max_layers = (budget / avg_layer_cost).floor().max(0.0) as u32;
            (budget, ResidentWeightMode::FullLayer, Some(max_layers))
        };

        let spec = TierSpec {
            tier_id: format!("master-gpu-{i}"),
            kind,
            budget_mb,
            thermal_state,
            resident_weights: resident,
            include_kv_in_budget: !inputs.auto_nkvo,
            max_layers,
        };
        tiers.push(build_execution_tier(node, card, learned, spec));
    }

    // Master CPU absorbs any residual layers (mmap streaming fallback).
    tiers.push(build_execution_tier(
        node,
        card,
        learned,
        TierSpec {
            tier_id: "master-cpu".to_string(),
            kind: TierKind::Cpu,
            budget_mb: (inputs.safe_cap_mb - inputs.effective_pinned_overhead_mb).max(0.0),
            thermal_state,
            resident_weights: ResidentWeightMode::FullLayer,
            include_kv_in_budget: !inputs.auto_nkvo,
            max_layers: None,
        },
    ));
    tiers
}

/// Build worker GPU/CPU execution tiers. When the secondary CPU endpoint is
/// eligible, GPU and secondary-CPU receive separate budgets; otherwise a
/// single primary endpoint tier owns the worker's full safe cap.
pub(super) fn build_worker_tiers(
    node: &LiveNodeInput,
    thermal_state: ThermalState,
    card: &GgufModelCard,
    learned: Option<&LearnedProfile>,
    inputs: &WorkerTierInputs,
) -> Vec<ExecutionTier> {
    let total_cap = (inputs.safe_cap_mb + inputs.vram_safe_mb).max(0.0);
    let has_secondary = inputs.secondary_cpu_enabled && node.secondary_cpu_rpc_port.is_some();
    let secondary_cap = if !has_secondary {
        0.0
    } else if node.secondary_cpu_safe_cap_mb > 0.0 {
        node.secondary_cpu_safe_cap_mb.min(total_cap)
    } else {
        // Legacy secondary-CPU registrations omitted a cap; reserve half the
        // worker pool as the old equal-split path implicitly did.
        total_cap * 0.5
    };
    if worker_gpu_active(node) {
        let gpu_spec = TierSpec {
            tier_id: if has_secondary {
                format!("{}-gpu", node.node_id)
            } else {
                node.node_id.clone()
            },
            kind: TierKind::IntegratedGpu {
                dev_id: "RPC".to_string(),
            },
            budget_mb: if has_secondary {
                (total_cap - secondary_cap).max(0.0)
            } else {
                total_cap
            },
            thermal_state,
            resident_weights: ResidentWeightMode::FullLayer,
            include_kv_in_budget: inputs.include_kv_in_budget,
            max_layers: None,
        };
        if !has_secondary {
            return vec![build_execution_tier(node, card, learned, gpu_spec)];
        }
        let cpu_spec = TierSpec {
            tier_id: format!("{}-cpu", node.node_id),
            kind: TierKind::Cpu,
            budget_mb: secondary_cap,
            thermal_state,
            resident_weights: ResidentWeightMode::FullLayer,
            include_kv_in_budget: inputs.include_kv_in_budget,
            max_layers: None,
        };
        vec![
            build_execution_tier(node, card, learned, gpu_spec),
            build_execution_tier(node, card, learned, cpu_spec),
        ]
    } else {
        vec![build_execution_tier(
            node,
            card,
            learned,
            TierSpec {
                tier_id: node.node_id.clone(),
                kind: TierKind::Cpu,
                budget_mb: total_cap,
                thermal_state,
                resident_weights: ResidentWeightMode::FullLayer,
                include_kv_in_budget: inputs.include_kv_in_budget,
                max_layers: None,
            },
        )]
    }
}

fn active_expert_fraction(card: &GgufModelCard) -> f64 {
    if card.arch_mode != ModelArchMode::MoE {
        return 1.0;
    }
    if card.expert_count > 0 && card.expert_used_count > 0 {
        return (card.expert_used_count as f64 / card.expert_count as f64).clamp(0.01, 1.0);
    }
    if card.estimated_params_b > 0.0 && card.active_params_b > 0.0 {
        return (card.active_params_b / card.estimated_params_b).clamp(0.01, 1.0);
    }
    0.25
}

fn layer_weight_read_mb(profile: &LayerFootprint, card: &GgufModelCard) -> f64 {
    if card.arch_mode == ModelArchMode::MoE {
        let frac = active_expert_fraction(card);
        let experts = if profile.ffn_or_expert_weight_mb > 0.0 {
            profile.ffn_or_expert_weight_mb
        } else {
            (profile.total_weight_mb - profile.attention_weight_mb).max(0.0)
        };
        profile.attention_weight_mb + experts * frac
    } else {
        profile.total_weight_mb
    }
}

fn attention_weight_mb(profile: &LayerFootprint) -> f64 {
    if profile.attention_weight_mb > 0.0 {
        profile.attention_weight_mb
    } else {
        (profile.total_weight_mb * 0.30).max(0.0)
    }
}

fn moe_expert_weight_mb(profile: &LayerFootprint) -> f64 {
    if profile.ffn_or_expert_weight_mb > 0.0 {
        profile.ffn_or_expert_weight_mb
    } else {
        (profile.total_weight_mb - profile.attention_weight_mb).max(0.0)
    }
}

/// Memory charged against a tier's budget for one layer.
pub(super) fn tier_layer_memory_mb(tier: &ExecutionTier, profile: &LayerFootprint) -> f64 {
    let kv = if tier.include_kv_in_budget {
        profile.kv_cache_mb.max(0.0)
    } else {
        0.0
    };
    match tier.resident_weights {
        ResidentWeightMode::FullLayer => profile.total_weight_mb.max(0.0) + kv,
        ResidentWeightMode::AttentionOnly => attention_weight_mb(profile) + kv,
    }
}

/// Per-token latency contribution (ms) of one layer assigned to `tier`.
/// Fixed stage RTT/transfer overhead is intentionally excluded; callers charge
/// it once per active tier slice.
pub(super) fn per_layer_ms(
    tier: &ExecutionTier,
    card: &GgufModelCard,
    cfg: &ModelLoadConfig,
    profile: &LayerFootprint,
    lazy_stream: bool,
    disk_mbps: Option<f64>,
) -> f64 {
    let _ = cfg;
    let kv_mb = if tier.include_kv_in_budget {
        profile.kv_cache_mb.max(0.0)
    } else {
        0.0
    };
    let gpu_bw = tier.eff_bw_gbps.max(0.05);
    let cpu_bw = tier.cpu_eff_bw_gbps.max(0.05);
    let mut mem_ms = match (&tier.kind, tier.resident_weights) {
        (TierKind::Cpu, _) => {
            let bytes = layer_weight_read_mb(profile, card) + kv_mb;
            mb_to_ms(bytes, cpu_bw)
        }
        (_, ResidentWeightMode::AttentionOnly) => {
            // Attention weights/KV stay on the GPU tier; routed experts execute
            // on CPU and only the active expert slice is re-read per token.
            let active_experts = moe_expert_weight_mb(profile) * active_expert_fraction(card);
            mb_to_ms(attention_weight_mb(profile) + kv_mb, gpu_bw)
                + mb_to_ms(active_experts, cpu_bw)
        }
        (_, ResidentWeightMode::FullLayer) => {
            let bytes = layer_weight_read_mb(profile, card) + kv_mb;
            mb_to_ms(bytes, gpu_bw)
        }
    };

    // Compute roofline: 2 * active params per layer over the tier compute ceiling.
    let block_count = card.block_count.max(1) as f64;
    let active_params_b = if card.active_params_b > 0.0 {
        card.active_params_b
    } else {
        card.estimated_params_b.max(0.1)
    };
    let params_per_layer = active_params_b * 1e9 / block_count;
    let compute_tflops = match (&tier.kind, tier.resident_weights) {
        (TierKind::Cpu, _) => tier.cpu_compute_tflops.max(0.05),
        _ => tier.compute_tflops.max(0.05),
    };
    let compute_ms = (2.0 * params_per_layer) / (compute_tflops * 1e9);
    mem_ms = mem_ms.max(compute_ms).max(0.01);

    if lazy_stream && card.lazy_engram_mb > 0.0 {
        if let Some(disk_mbps) = disk_mbps.filter(|v| v.is_finite() && *v > 0.0) {
            let active_engram_mb_per_tok = (card.lazy_engram_mb * 0.002).clamp(1.0, 16.0);
            mem_ms += (active_engram_mb_per_tok / block_count / disk_mbps.max(0.01)) * 1000.0;
        }
    }

    // Learned speed multiplier: >1 means faster than the static prior.
    mem_ms / tier.speed_mult.clamp(0.25, 2.0)
}

fn mb_to_ms(mb: f64, gbps: f64) -> f64 {
    (mb.max(0.0) / 1024.0) / gbps.max(0.05) * 1000.0
}

fn synthetic_profile(card: &GgufModelCard) -> LayerFootprint {
    let layers = card.block_count.max(1) as f64;
    LayerFootprint {
        layer_index: 0,
        attention_weight_mb: card.file_size_mb * 0.3 / layers,
        ffn_or_expert_weight_mb: card.file_size_mb * 0.7 / layers,
        total_weight_mb: card.file_size_mb / layers,
        kv_cache_mb: card.embedding_length as f64 * 0.0005,
        is_moe_layer: card.arch_mode == ModelArchMode::MoE,
    }
}

fn profile_for_layer<'a>(
    req: &TierSplitRequest<'a>,
    layer_index: u32,
) -> Option<&'a LayerFootprint> {
    if req.profiles.is_empty() {
        return None;
    }
    let idx = layer_index.min(req.profiles.len().saturating_sub(1) as u32) as usize;
    Some(&req.profiles[idx])
}

fn layer_tier_cost(req: &TierSplitRequest<'_>, tier: &ExecutionTier, layer_index: u32) -> f64 {
    let synthetic;
    let profile = match profile_for_layer(req, layer_index) {
        Some(p) => p,
        None => {
            synthetic = synthetic_profile(req.card);
            &synthetic
        }
    };
    per_layer_ms(
        tier,
        req.card,
        req.cfg,
        profile,
        req.lazy_stream,
        req.disk_mbps,
    )
}

fn layer_tier_memory(req: &TierSplitRequest<'_>, tier: &ExecutionTier, layer_index: u32) -> f64 {
    let synthetic;
    let profile = match profile_for_layer(req, layer_index) {
        Some(p) => p,
        None => {
            synthetic = synthetic_profile(req.card);
            &synthetic
        }
    };
    tier_layer_memory_mb(tier, profile)
}

/// Assign a contiguous layer block across `tiers` using predicted per-layer
/// latency and each tier's exact memory budget.
///
/// Tiers are filled in descending predicted speed (lowest `ms/layer` first),
/// subject to `budget_mb`, `max_layers` and the exact layer bytes charged by
/// [`tier_layer_memory_mb`]. Remaining layers spill to slower tiers; if every
/// budget is exhausted, overflow goes to the tier with the largest remaining
/// capacity (master CPU mmap / primary worker endpoint) so finalize/cap checks
/// still see every layer assigned exactly once.
pub(super) fn split_node_block_to_tiers(
    tiers: &[ExecutionTier],
    req: &TierSplitRequest<'_>,
) -> TierLayerSplit {
    let total = req.block_count;
    if tiers.is_empty() || total == 0 {
        return TierLayerSplit { slices: Vec::new() };
    }

    let mut avg_ms = vec![0.0f64; tiers.len()];
    let num_layers = total as usize;
    for (ti, tier) in tiers.iter().enumerate() {
        let mut sum = 0.0;
        for offset in 0..num_layers {
            let layer_index = req.block_start + offset as u32;
            sum += layer_tier_cost(req, tier, layer_index);
        }
        avg_ms[ti] = sum / num_layers as f64;
    }
    let is_cpu_tier = |ti: usize| matches!(tiers[ti].kind, TierKind::Cpu);
    let mut order: Vec<usize> = (0..tiers.len()).collect();
    order.sort_by(|&a, &b| {
        let diff = avg_ms[a] - avg_ms[b];
        let scale = avg_ms[a].abs().max(avg_ms[b].abs()).max(1e-9);
        if diff.abs() > 1e-9 * scale {
            diff.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        } else {
            // Capability-equivalent tiers: prefer the accelerator over the CPU
            // so offload isn't lost to floating-point rounding ties, then keep
            // the caller's deterministic tier order.
            is_cpu_tier(a).cmp(&is_cpu_tier(b)).then_with(|| a.cmp(&b))
        }
    });

    let mut counts = vec![0u32; tiers.len()];
    let mut used_mb = vec![0.0f64; tiers.len()];
    let mut assigned = 0u32;

    for &ti in &order {
        if assigned >= total {
            break;
        }
        let tier = &tiers[ti];
        if tier.budget_mb <= 0.0 || tier.max_layers == Some(0) {
            continue;
        }
        let limit = tier
            .max_layers
            .unwrap_or(total)
            .min(total.saturating_sub(assigned));
        if limit == 0 {
            continue;
        }
        let mut take = 0u32;
        for k in 0..limit {
            let layer_index = req.block_start + assigned + k;
            let mem = layer_tier_memory(req, tier, layer_index);
            if used_mb[ti] + mem > tier.budget_mb + 1e-6 {
                break;
            }
            used_mb[ti] += mem;
            take += 1;
        }
        counts[ti] = take;
        assigned += take;
    }

    // Every layer must be owned. Prefer the tier with the most remaining
    // nominal budget; fall back to the last tier (master CPU / primary worker).
    while assigned < total {
        let layer_index = req.block_start + assigned;
        let mut best = None;
        let mut best_room = f64::NEG_INFINITY;
        for (ti, tier) in tiers.iter().enumerate() {
            if let Some(max_layers) = tier.max_layers {
                if counts[ti] >= max_layers {
                    continue;
                }
            }
            let room = tier.budget_mb - used_mb[ti];
            if room > best_room {
                best_room = room;
                best = Some(ti);
            }
        }
        let ti = match best {
            Some(ti) => ti,
            None => tiers.len() - 1,
        };
        let mem = layer_tier_memory(req, &tiers[ti], layer_index);
        used_mb[ti] += mem;
        counts[ti] += 1;
        assigned += 1;
    }

    let slices = counts
        .into_iter()
        .zip(used_mb)
        .enumerate()
        .filter(|(_, (count, _))| *count > 0)
        .map(|(tier_index, (layer_count, memory_mb))| TierSlice {
            tier_index,
            layer_count,
            memory_mb,
        })
        .collect();
    TierLayerSplit { slices }
}
