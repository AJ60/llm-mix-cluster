//! Pipeline throughput estimation and the speed-driven auto-prune gate.
//!
//! `estimate_pipeline` models additive sequential stage latency (byte-bandwidth +
//! per-hop RPC RTT/transfer + optional lazy-engram disk streaming); the auto-prune
//! gate compares the distributed estimate against a Master-solo candidate and
//! replaces the allocation state in place when solo is measurably faster (small
//! models in the fast tier, or CUDA+mmap NVMe streaming beating slow CPU RPC).
//! Pure code motion from `compute_cluster_plan`; the mutation targets
//! (`allocations`, `tensor_split`) are the same in the same order.

use super::config::{ExecutionTopology, ModelLoadConfig};
use super::partition::node_stage_params;
use super::{LiveNodeInput, PlannedNodeAllocation, ThermalState};
use crate::gguf::{GgufModelCard, ModelArchMode};
use crate::history::LearnedProfile;

/// Read-only slice of the plan state consumed by [`estimate_and_auto_prune`].
pub(super) struct EstimateCtx<'a> {
    pub(super) card: &'a GgufModelCard,
    pub(super) cfg: &'a ModelLoadConfig,
    pub(super) evaluated: &'a [(&'a LiveNodeInput, f64, f64, ThermalState)],
    pub(super) ordered_indices: &'a [usize],
    pub(super) worker_indices: &'a [usize],
    pub(super) learned: Option<&'a LearnedProfile>,
    pub(super) lazy_engram_streamed: bool,
    pub(super) total_kv_mb: f64,
    pub(super) total_layers: u32,
    pub(super) total_model_need_mb: f64,
    pub(super) master_vram_total: f64,
    pub(super) master_idx: usize,
    pub(super) use_no_mmap: bool,
    pub(super) has_discrete_gpu: bool,
    pub(super) all_workers_cpu_only: bool,
    pub(super) low_vram_large_moe_master: bool,
    pub(super) manual_override: Option<&'a Vec<f64>>,
}

/// What the estimation + auto-prune pass produced. Owned end-to-end so every
/// context borrow ends at the call site.
pub(super) struct EstimateOutput {
    pub(super) estimated_cluster_tok_per_sec: f64,
    pub(super) auto_pruned_for_speed: bool,
    pub(super) estimated_handoff_ms: f64,
}

/// Estimates the distributed pipeline, optionally replaces the allocation state
/// with the Master-solo candidate (mutating `allocations` + rebuilding
/// `tensor_split` in place), stamps per-stage tok/s, and sums handoff latency.
pub(super) fn estimate_and_auto_prune(
    EstimateCtx {
        card,
        cfg,
        evaluated,
        ordered_indices,
        worker_indices,
        learned,
        lazy_engram_streamed,
        total_kv_mb,
        total_layers,
        total_model_need_mb,
        master_vram_total,
        master_idx,
        use_no_mmap,
        has_discrete_gpu,
        all_workers_cpu_only,
        low_vram_large_moe_master,
        manual_override,
    }: EstimateCtx<'_>,
    allocations: &mut Vec<PlannedNodeAllocation>,
    tensor_split: &mut Vec<f64>,
) -> EstimateOutput {
    // Disk estimates affect only lazy-streamed bytes, and only when every evaluated node has a
    // sample. Mixed measured/unmeasured clusters retain the previous memory-bandwidth model.
    let disk_streaming_available = lazy_engram_streamed
        && card.lazy_engram_mb > 0.0
        && evaluated.iter().all(|(node, _, _, _)| {
            node.disk_read_rnd_mbps
                .or(node.disk_read_seq_mbps)
                .is_some_and(|mbps| mbps.is_finite() && mbps > 0.0)
        });
    let estimate_pipeline = |allocs: &[PlannedNodeAllocation]| -> (f64, Vec<f64>) {
        let model_gb = if card.arch_mode == ModelArchMode::MoE && card.active_params_b > 0.0 {
            let gb_per_b = if card.estimated_params_b > 0.0 && card.file_size_mb > 0.0 {
                let active_file_mb = if lazy_engram_streamed && !card.lazy_engram_external {
                    (card.file_size_mb - card.lazy_engram_mb).max(400.0)
                } else {
                    card.file_size_mb
                };
                ((active_file_mb / 1024.0) / card.estimated_params_b).clamp(0.25, 2.1)
            } else {
                0.55
            };
            (card.active_params_b * gb_per_b).max(0.5)
        } else {
            let active_mb = if lazy_engram_streamed && !card.lazy_engram_external {
                (card.file_size_mb - card.lazy_engram_mb).max(400.0)
            } else {
                card.file_size_mb
            };
            (active_mb / 1024.0).max(0.4)
        };
        let kv_gb = (total_kv_mb / 1024.0).max(0.0);
        let hidden_dim = card.embedding_length.max(1024) as f64;
        let mut total_ms = 0.0;
        let mut stage_tps = vec![0.0; allocs.len()];
        for &idx in ordered_indices {
            let layers = allocs[idx].layer_count;
            if layers == 0 {
                continue;
            }
            let node = evaluated[idx].0;
            let f_i = layers as f64 / total_layers.max(1) as f64;
            let (eff_bw, remote_ms) = node_stage_params(
                node,
                allocs[idx].thermal_state,
                &card.quant_label,
                hidden_dim,
                learned,
            );
            let compute_ms = ((model_gb + kv_gb) * f_i / eff_bw) * 1000.0;
            let streaming_ms = if disk_streaming_available {
                let disk_mbps = node
                    .disk_read_rnd_mbps
                    .or(node.disk_read_seq_mbps)
                    .expect("disk availability checked for every evaluated node");
                // Lazy engram tables are sparsely indexed per token — reading a few MB of
                // active embedding rows, not streaming the entire multi-GB table every token.
                let active_engram_mb_per_tok = (card.lazy_engram_mb * 0.002).clamp(1.0, 16.0);
                (active_engram_mb_per_tok * f_i / disk_mbps.max(0.01)) * 1000.0
            } else {
                0.0
            };
            let node_ms = (compute_ms + remote_ms + streaming_ms).max(0.5);
            total_ms += node_ms;
            stage_tps[idx] = ((1000.0 / node_ms) * 100.0).round() / 100.0;
        }
        let has_active_worker = worker_indices
            .iter()
            .any(|&i| !allocs[i].pruned && allocs[i].layer_count > 0);
        let mtp_speedup = if cfg.speculative_mode == crate::speculative::SpeculativeMode::NativeMtp
            && card.has_native_mtp
            && !has_active_worker
        {
            1.45
        } else {
            1.0
        };
        let cluster_tps = if total_ms > 0.0 {
            ((1000.0 / total_ms) * mtp_speedup).clamp(0.1, 120.0)
        } else {
            0.1
        };
        (((cluster_tps * 100.0).round() / 100.0), stage_tps)
    };

    let (mut estimated_cluster_tok_per_sec, mut stage_tps) = estimate_pipeline(allocations);
    let mut auto_pruned_for_speed = false;
    if cfg.execution_topology == ExecutionTopology::Auto
        && manual_override.is_none()
        && worker_indices
            .iter()
            .any(|&i| allocations[i].layer_count > 0)
    {
        let master_fast_tier_mb = if allocations[master_idx].vram_safe_mb > 0.0 {
            allocations[master_idx].vram_safe_mb
        } else {
            allocations[master_idx].safe_cap_mb
        };
        let master_pool_mb =
            allocations[master_idx].safe_cap_mb + allocations[master_idx].vram_safe_mb;
        let master_total_phys_mb = if super::caps::is_uma_node(evaluated[master_idx].0) {
            evaluated[master_idx].0.total_ram_mb
        } else {
            evaluated[master_idx].0.total_ram_mb + master_vram_total
        };
        let total_worker_layers: u32 = worker_indices
            .iter()
            .map(|&i| allocations[i].layer_count)
            .sum();
        let tiny_cpu_rpc_tail = all_workers_cpu_only
            && total_worker_layers > 0
            && (total_worker_layers <= 2
                || (total_worker_layers as f64 / total_layers.max(1) as f64) < 0.10);
        let solo_small_fits =
            master_fast_tier_mb >= total_model_need_mb * 1.15 && card.file_size_mb <= 3500.0;
        let solo_mmap_nvme_beats_usb = !use_no_mmap
            && has_discrete_gpu
            && (all_workers_cpu_only || low_vram_large_moe_master)
            && master_total_phys_mb >= total_model_need_mb * 1.05
            && (master_pool_mb >= total_model_need_mb * 0.85 || tiny_cpu_rpc_tail);
        if solo_small_fits || solo_mmap_nvme_beats_usb {
            let mut solo_allocs = allocations.clone();
            solo_allocs[master_idx].layer_count = total_layers;
            solo_allocs[master_idx].layer_start = Some(0);
            solo_allocs[master_idx].layer_end = Some(total_layers.saturating_sub(1));
            solo_allocs[master_idx].alloc_mb = total_model_need_mb;
            solo_allocs[master_idx].kv_cache_mb = total_kv_mb;
            solo_allocs[master_idx].handoff_count = 0;
            solo_allocs[master_idx].estimated_handoff_ms = 0.0;
            solo_allocs[master_idx].tensor_split_pct = 100.0;
            for &wi in worker_indices {
                solo_allocs[wi].layer_count = 0;
                solo_allocs[wi].layer_start = None;
                solo_allocs[wi].layer_end = None;
                solo_allocs[wi].alloc_mb = 0.0;
                solo_allocs[wi].kv_cache_mb = 0.0;
                solo_allocs[wi].handoff_count = 0;
                solo_allocs[wi].estimated_handoff_ms = 0.0;
                solo_allocs[wi].tensor_split_pct = 0.0;
                solo_allocs[wi].pruned = true;
                solo_allocs[wi].prune_reason = Some(if solo_small_fits {
                    "Auto-pruned for speed (Master fast tier fits solo)".to_string()
                } else if tiny_cpu_rpc_tail {
                    "Auto-pruned tiny CPU RPC tail (preserves Flash Attention, -ncmoe, and cache reuse on Master; select ShardedRpcLayer to force split)".to_string()
                } else {
                    "Auto-pruned slow CPU RPC workers (Master CUDA+mmap streams faster; select ShardedRpcLayer to force split)".to_string()
                });
            }
            let (solo_tps, solo_stage) = estimate_pipeline(&solo_allocs);
            let speedup_gate = if solo_small_fits || tiny_cpu_rpc_tail {
                estimated_cluster_tok_per_sec < solo_tps * 0.95
            } else {
                estimated_cluster_tok_per_sec * 2.0 < solo_tps
            };
            if speedup_gate {
                *allocations = solo_allocs;
                tensor_split.clear();
                for &idx in ordered_indices {
                    tensor_split.push(allocations[idx].tensor_split_pct);
                }
                estimated_cluster_tok_per_sec = solo_tps;
                stage_tps = solo_stage;
                auto_pruned_for_speed = true;
            }
        }
    }
    for &idx in ordered_indices {
        allocations[idx].estimated_tok_per_sec = stage_tps[idx];
    }
    let estimated_handoff_ms: f64 = ordered_indices
        .iter()
        .map(|&i| allocations[i].estimated_handoff_ms)
        .sum();
    EstimateOutput {
        estimated_cluster_tok_per_sec,
        auto_pruned_for_speed,
        estimated_handoff_ms,
    }
}
