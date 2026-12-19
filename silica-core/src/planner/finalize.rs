//! Allocation finalization: contiguous layer-span assignment from the DP/fallback
//! counts, exact non-uniform byte allocation, tensor-split normalization, placement
//! scores, and inter-node handoff estimates. Pure code motion from
//! `compute_cluster_plan` — the same fields are mutated in the same order.

use super::config::ModelLoadConfig;
use super::partition::link_cost;
use super::{LiveNodeInput, PlannedNodeAllocation, ThermalState};
use crate::gguf::LayerFootprint;

/// Assign contiguous layer spans from the solved layer counts (master prefix first).
pub(super) fn assign_layer_spans(
    allocations: &mut [PlannedNodeAllocation],
    ordered_indices: &[usize],
    counts: &[u32],
) {
    let mut cursor = 0u32;
    for (pos, &idx) in ordered_indices.iter().enumerate() {
        let count = counts[pos];
        if count > 0 {
            allocations[idx].layer_count = count;
            allocations[idx].layer_start = Some(cursor);
            allocations[idx].layer_end = Some(cursor + count - 1);
        } else {
            allocations[idx].layer_count = 0;
            allocations[idx].layer_start = None;
            allocations[idx].layer_end = None;
        }
        cursor += count;
    }
}

/// Compute exact non-uniform byte allocation from the final spans. This is never
/// clamped: an over-cap value is a real signal that the model does not fit (the
/// master prefix streams via mmap), not something to hide behind a 100% gauge.
pub(super) fn compute_exact_alloc_mb(
    allocations: &mut [PlannedNodeAllocation],
    active_indices: &[usize],
    profiles: &[LayerFootprint],
    master_idx: usize,
    effective_pinned_overhead_mb: f64,
) {
    // Compute exact non-uniform byte allocation from the final spans. This is never
    // clamped: an over-cap value is a real signal that the model does not fit (the
    // master prefix streams via mmap), not something to hide behind a 100% gauge.
    for &idx in active_indices {
        allocations[idx].alloc_mb = 0.0;
        if let (Some(start), Some(end)) = (allocations[idx].layer_start, allocations[idx].layer_end)
        {
            let mut layer_mb = 0.0f64;
            let mut kv_mb = 0.0f64;
            for l_idx in start..=end {
                if let Some(prof) = profiles.get(l_idx as usize) {
                    layer_mb += prof.total_weight_mb + prof.kv_cache_mb;
                    kv_mb += prof.kv_cache_mb;
                }
            }
            let master_pinned = if idx == master_idx {
                effective_pinned_overhead_mb
            } else {
                0.0
            };
            allocations[idx].alloc_mb = layer_mb + master_pinned;
            allocations[idx].kv_cache_mb = kv_mb;
        }
    }
}

/// Read-only context for tensor-split / score / handoff finalization.
pub(super) struct SplitScoreCtx<'a> {
    pub(super) cfg: &'a ModelLoadConfig,
    pub(super) active_indices: &'a [usize],
    pub(super) ordered_indices: &'a [usize],
    pub(super) worker_indices: &'a [usize],
    pub(super) active_alloc_sum: f64,
    pub(super) raw_weights: &'a [(usize, f64)],
    pub(super) weight_sum: f64,
    pub(super) evaluated: &'a [(&'a LiveNodeInput, f64, f64, ThermalState)],
    pub(super) master_idx: usize,
    pub(super) activation_mb: f64,
}

/// Normalize `--tensor-split` percentages (manual override or alloc-weighted with a
/// clean 100.0 sum), stamp placement scores, and estimate per-node handoff counts/
/// latencies. Returns the tensor-split vector in ordered-index order.
pub(super) fn finalize_split_and_scores(
    SplitScoreCtx {
        cfg,
        active_indices,
        ordered_indices,
        worker_indices,
        active_alloc_sum,
        raw_weights,
        weight_sum,
        evaluated,
        master_idx,
        activation_mb,
    }: SplitScoreCtx<'_>,
    allocations: &mut [PlannedNodeAllocation],
) -> Vec<f64> {
    let mut tensor_split = Vec::with_capacity(active_indices.len());
    if let Some(ref manual) = cfg.manual_tensor_split {
        if manual.len() == active_indices.len()
            && manual.iter().all(|v| v.is_finite() && *v >= 0.0)
            && manual.iter().sum::<f64>() > 0.0
        {
            let msum: f64 = manual.iter().sum();
            for (k, &idx) in ordered_indices.iter().enumerate() {
                let pct = (manual[k] / msum) * 100.0;
                allocations[idx].tensor_split_pct = pct;
                tensor_split.push(pct);
            }
        }
    }

    if tensor_split.is_empty() && !active_indices.is_empty() {
        let count = active_indices.len();
        let raw: Vec<f64> = if active_alloc_sum > 0.0 {
            ordered_indices
                .iter()
                .map(|&idx| allocations[idx].alloc_mb)
                .collect()
        } else {
            vec![1.0; count]
        };
        let raw_sum = raw.iter().sum::<f64>().max(1e-6);
        let mut basis = Vec::with_capacity(count);
        let mut used_basis = 0u64;
        for (k, &raw_val) in raw.iter().take(count.saturating_sub(1)).enumerate() {
            let exact = (raw_val / raw_sum * 10000.0).floor().max(0.0) as u64;
            let reserved = (count - 1 - k) as u64;
            let value = exact.min(10000u64.saturating_sub(used_basis).saturating_sub(reserved));
            basis.push(value);
            used_basis += value;
        }
        basis.push(10000u64.saturating_sub(used_basis));
        for (k, &idx) in ordered_indices.iter().enumerate() {
            let pct = basis[k] as f64 / 100.0;
            allocations[idx].tensor_split_pct = pct;
            tensor_split.push(pct);
        }
    }

    for &idx in active_indices {
        if allocations[idx].layer_count == 0 {
            continue;
        }
        if let Some((raw_idx, raw_score)) = raw_weights.iter().find(|(i, _)| *i == idx) {
            let _ = raw_idx;
            allocations[idx].placement_score = (raw_score / weight_sum * 1000.0).round() / 10.0;
        }
        let order_position = if allocations[idx].is_master {
            0
        } else {
            worker_indices
                .iter()
                .position(|&i| i == idx)
                .map(|p| p + 1)
                .unwrap_or(0)
        };
        let previous = if order_position == 0 {
            None
        } else if order_position == 1 {
            Some(evaluated[master_idx].0)
        } else {
            evaluated[worker_indices[order_position - 2]].0.into()
        };
        if let Some(previous_node) = previous {
            allocations[idx].handoff_count = 1;
            allocations[idx].estimated_handoff_ms =
                (link_cost(previous_node, evaluated[idx].0, activation_mb) * 10.0).round() / 10.0;
        }
    }
    if allocations[master_idx].layer_count > 0
        && worker_indices
            .iter()
            .any(|&i| allocations[i].layer_count > 0)
    {
        let last_worker = worker_indices
            .iter()
            .rev()
            .find(|&&i| allocations[i].layer_count > 0)
            .copied();
        if let Some(last_idx) = last_worker {
            allocations[master_idx].handoff_count = 1;
            allocations[master_idx].estimated_handoff_ms = (link_cost(
                evaluated[last_idx].0,
                evaluated[master_idx].0,
                activation_mb,
            ) * 10.0)
                .round()
                / 10.0;
        }
    }
    tensor_split
}
