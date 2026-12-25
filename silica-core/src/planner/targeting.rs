//! Worker targeting: capability-aware desirability weights, RPC chain ordering,
//! per-tier memory caps, and the per-node layer-count targets fed to the DP
//! placement solver. Pure code motion from `compute_cluster_plan` — the block is
//! read-only over its inputs; every produced value is returned in the output struct.

use super::config::{ExecutionTopology, ModelLoadConfig};
use super::partition::{link_cost, node_score, ordered_worker_chain};
use super::{LiveNodeInput, PlannedNodeAllocation, ThermalState};
use crate::gguf::{GgufModelCard, ModelArchMode};
use crate::history::LearnedProfile;

/// Read-only slice of the plan state consumed by [`compute_worker_targets`].
pub(super) struct WorkerTargetingCtx<'a> {
    pub(super) cfg: &'a ModelLoadConfig,
    pub(super) card: &'a GgufModelCard,
    pub(super) evaluated: &'a [(&'a LiveNodeInput, f64, f64, ThermalState)],
    pub(super) allocations: &'a [PlannedNodeAllocation],
    pub(super) active_indices: &'a [usize],
    pub(super) learned: Option<&'a LearnedProfile>,
    pub(super) master_idx: usize,
    pub(super) activation_mb: f64,
    pub(super) effective_pinned_overhead_mb: f64,
    pub(super) master_vram_total: f64,
    pub(super) total_model_need_mb: f64,
    pub(super) total_layers: u32,
}

/// Everything the targeting block produces. Owned end-to-end on purpose: a
/// borrowed field would pin the context's lifetime and keep `allocations`
/// immutably borrowed past the later `&mut allocations` finalization calls.
/// The two cloned fields are tiny (a handful of GPU devices / split weights)
/// and this runs once per plan, not per request.
pub(super) struct WorkerTargetingOutput {
    pub(super) raw_weights: Vec<(usize, f64)>,
    pub(super) weight_sum: f64,
    pub(super) worker_indices: Vec<usize>,
    pub(super) ordered_indices: Vec<usize>,
    pub(super) caps: Vec<f64>,
    pub(super) pinned: Vec<f64>,
    pub(super) targets: Vec<u32>,
    pub(super) has_discrete_gpu: bool,
    pub(super) low_vram_large_moe_master: bool,
    pub(super) all_workers_cpu_only: bool,
    pub(super) manual_override: Option<Vec<f64>>,
}

/// Sizes every node against a dedicated worker budget (the master's memory would
/// otherwise dominate the score denominator), orders the worker chain by link cost,
/// and applies the manual-override / excess-deduction / min-layers policies.
pub(super) fn compute_worker_targets(
    WorkerTargetingCtx {
        cfg,
        card,
        evaluated,
        allocations,
        active_indices,
        learned,
        master_idx,
        activation_mb,
        effective_pinned_overhead_mb,
        master_vram_total,
        total_model_need_mb,
        total_layers,
    }: WorkerTargetingCtx<'_>,
) -> WorkerTargetingOutput {
    // Capability-aware desirability: memory, measured capacity, compute, live load, thermal state,
    // learned efficiency and measured link quality all influence the split.
    let raw_weights: Vec<(usize, f64)> = active_indices
        .iter()
        .map(|&idx| {
            let node = evaluated[idx].0;
            let ema_mult = learned
                .and_then(|l| l.node_efficiency.get(&node.node_id).copied())
                .unwrap_or(1.0);
            let link_cost_ms = if idx == master_idx {
                0.0
            } else {
                link_cost(evaluated[master_idx].0, node, activation_mb)
            };
            (
                idx,
                node_score(
                    node,
                    allocations[idx].safe_cap_mb + allocations[idx].vram_safe_mb,
                    ema_mult,
                    link_cost_ms,
                ),
            )
        })
        .collect();

    let weight_sum: f64 = raw_weights.iter().map(|(_, w)| *w).sum::<f64>().max(1e-6);

    // Master gets the prefix; workers get contiguous subsequent slices.
    let worker_indices = ordered_worker_chain(
        evaluated[master_idx].0,
        &active_indices
            .iter()
            .copied()
            .filter(|&i| i != master_idx)
            .collect::<Vec<_>>(),
        evaluated,
        activation_mb,
    );

    let ordered_indices: Vec<usize> = std::iter::once(master_idx)
        .chain(worker_indices.iter().copied())
        .collect();

    let caps: Vec<f64> = ordered_indices
        .iter()
        .map(|&i| allocations[i].safe_cap_mb + allocations[i].vram_safe_mb)
        .collect();
    let pinned: Vec<f64> = ordered_indices
        .iter()
        .enumerate()
        .map(|(pos, &i)| {
            if i == master_idx {
                effective_pinned_overhead_mb.min(caps[pos].max(0.0))
            } else {
                0.0
            }
        })
        .collect();

    // Workers are sized against a dedicated worker budget rather than the full model
    // including the master. The master's much larger memory would otherwise dominate the
    // score denominator and leave every worker with a single layer even when it has room
    // for several. When Master exposes multiple accelerators (e.g. dGPU + iGPU + CPU),
    // balance layers dynamically across all Master tiers + Worker GPU/CPU tiers.
    let master_local_gpus = &evaluated[master_idx].0.local_gpus;
    let has_discrete_gpu = master_local_gpus.iter().any(|g| g.is_discrete);
    let low_vram_large_moe_master = master_vram_total > 0.0
        && master_vram_total <= 4300.0
        && card.arch_mode == ModelArchMode::MoE
        && card.expert_count >= 32
        && card.file_size_mb >= 9000.0;
    // Count the RPC endpoints each worker actually provides: a worker exposing a
    // secondary CPU listener serves two independent tiers (GPU + CPU), matching
    // the offload-target structure built below (`can_use_secondary_cpu` splits
    // its layers across two endpoints). Single-tier workers count 1.
    let worker_tier_count: usize = worker_indices
        .iter()
        .map(|&idx| {
            let n = evaluated[idx].0;
            if n.secondary_cpu_rpc_port.is_some() {
                2
            } else {
                1
            }
        })
        .sum();
    let master_cap_mb = caps.first().copied().unwrap_or(1.0).max(1.0);
    let master_overflow_ratio = if total_model_need_mb > master_cap_mb {
        ((total_model_need_mb - master_cap_mb * 0.85) / total_model_need_mb.max(1.0))
            .clamp(0.60, 0.92)
    } else {
        0.60
    };
    let all_workers_cpu_only = !worker_indices.is_empty()
        && worker_indices
            .iter()
            .all(|&idx| evaluated[idx].0.vram_total_mb <= 0.0);
    let worker_score_sum: f64 = worker_indices
        .iter()
        .filter_map(|&idx| {
            raw_weights
                .iter()
                .find(|(weight_idx, _)| *weight_idx == idx)
                .map(|(_, score)| *score)
        })
        .sum::<f64>()
        .max(1e-6);
    let dynamic_worker_fraction = if matches!(
        cfg.execution_topology,
        ExecutionTopology::SoloMaster | ExecutionTopology::ReplicaPool
    ) {
        0.0
    } else if total_model_need_mb > master_cap_mb && worker_tier_count > 0 {
        master_overflow_ratio
    } else if cfg.execution_topology != ExecutionTopology::ShardedRpcLayer
        && has_discrete_gpu
        && total_model_need_mb <= master_cap_mb
        && ((low_vram_large_moe_master && cfg.moe_cpu_offload) || all_workers_cpu_only)
    {
        // When Master has a discrete GPU (e.g. RTX 3050 Vulkan1) + enough system RAM/VRAM to fit
        // the entire model locally, keep CPU-only USB/LAN workers on standby (0 RPC layers) so
        // generation isn't bottlenecked 5-7x by ~138 Mb/s RPC tensor transfers and ARM CPU compute.
        0.0
    } else if cfg.execution_topology == ExecutionTopology::ShardedRpcLayer
        && has_discrete_gpu
        && total_model_need_mb <= master_cap_mb
        && !worker_indices.is_empty()
    {
        // Weight Master vs. workers by capability (`node_score`) in forced ShardedRpcLayer mode
        // when the model fits on Master, instead of sending a flat 60% to slower RPC workers.
        (worker_score_sum / weight_sum).clamp(0.18, 0.60)
    } else if master_local_gpus.len() >= 2 && worker_tier_count > 0 {
        let master_tiers = master_local_gpus.len() + 1;
        (worker_tier_count as f64 / (master_tiers + worker_tier_count) as f64).clamp(0.35, 0.60)
    } else {
        0.60
    };
    let mut targets = vec![0u32; ordered_indices.len()];
    let manual_override = cfg.manual_tensor_split.as_ref().filter(|manual| {
        manual.len() == ordered_indices.len()
            && manual.iter().all(|v| v.is_finite() && *v >= 0.0)
            && manual.iter().sum::<f64>() > 0.0
    });
    if let Some(manual) = manual_override {
        let msum: f64 = manual.iter().sum();
        for (pos, weight) in manual.iter().enumerate().skip(1) {
            let desired = ((total_layers as f64) * (*weight / msum)).round() as u32;
            targets[pos] = if *weight > 0.0 { desired.max(1) } else { 0 };
        }
    } else {
        let worker_budget = ((total_layers as f64) * dynamic_worker_fraction).floor() as u32;
        for (pos, &idx) in ordered_indices.iter().enumerate().skip(1) {
            let score = raw_weights
                .iter()
                .find(|(weight_idx, _)| *weight_idx == idx)
                .map(|(_, score)| *score)
                .unwrap_or(1.0);
            targets[pos] = ((worker_budget as f64) * (score / worker_score_sum))
                .round()
                .max(0.0) as u32;
        }
    }
    let mut worker_target_sum: u32 = targets.iter().skip(1).sum();
    if worker_target_sum >= total_layers && total_layers > 1 {
        let allowed = total_layers - 1;
        let mut excess = worker_target_sum - allowed;
        for pos in (1..targets.len()).rev() {
            let deduct = targets[pos].min(excess);
            targets[pos] -= deduct;
            excess -= deduct;
            if excess == 0 {
                break;
            }
        }
        worker_target_sum = allowed;
    }
    // Nudge under-allocated workers up to `min_layers_per_worker` (soft target
    // only — the DP solver below still enforces hard safe-cap invariants, so a
    // worker that cannot fit the minimum simply receives fewer layers).
    // Applied only when the master has enough layers to donate without starving.
    // Compute master's tentative allocation before checking whether it can donate
    // layers to bring under-allocated workers up to `min_layers_per_worker`.
    targets[0] = total_layers.saturating_sub(worker_target_sum).max(1);
    let min_layers = cfg.min_layers_per_worker.unwrap_or(2);
    if cfg.execution_topology == ExecutionTopology::ShardedRpcLayer
        || cfg.execution_topology == ExecutionTopology::Auto
    {
        let min_needed: u32 = targets
            .iter()
            .skip(1)
            .filter(|&&t| t > 0 && t < min_layers)
            .map(|&t| min_layers - t)
            .sum();
        if min_needed > 0 && targets[0] > min_needed {
            for t in targets.iter_mut().skip(1) {
                if *t > 0 && *t < min_layers {
                    *t = min_layers;
                }
            }
            worker_target_sum = targets.iter().skip(1).sum();
            targets[0] = total_layers.saturating_sub(worker_target_sum).max(1);
        }
    }
    // `master_local_gpus` stays internal: the caller's tier-metrics section
    // re-derives it from `evaluated` (as it always did). `has_discrete_gpu` is
    // exported because the auto-prune gate runs before that re-derivation.
    WorkerTargetingOutput {
        raw_weights,
        weight_sum,
        worker_indices,
        ordered_indices,
        caps,
        pinned,
        targets,
        has_discrete_gpu,
        low_vram_large_moe_master,
        all_workers_cpu_only,
        manual_override: manual_override.cloned(),
    }
}
