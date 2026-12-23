//! Device-tier CLI emission: translates the planned layer allocation into
//! stock `llama.cpp` device flags (`--rpc`, `-dev`, `-sm`, `--tensor-split`,
//! `-ngl`) and the telemetry-facing `TierAllocation` records.
//!
//! Two paths:
//! - Multi-tier: `--list-devices` enumerated Master GPUs (dGPU -> iGPU -> CPU)
//!   plus worker GPU/CPU RPC endpoints, with equal-share layer balancing.
//! - Legacy: no local GPU enumeration; RPC endpoints + VRAM-weighted split only.

use super::config::ModelLoadConfig;
use super::{LiveNodeInput, NodeOs, PlannedNodeAllocation, ThermalState, TierAllocation};
use crate::gguf::GgufModelCard;
use std::collections::HashSet;

/// Read-only slice of the plan state consumed by [`emit_device_tier_cli`].
pub(super) struct DeviceTierCliCtx<'a> {
    pub(super) card: &'a GgufModelCard,
    pub(super) cfg: &'a ModelLoadConfig,
    pub(super) evaluated: &'a [(&'a LiveNodeInput, f64, f64, ThermalState)],
    pub(super) allocations: &'a [PlannedNodeAllocation],
    pub(super) ordered_indices: &'a [usize],
    pub(super) worker_indices: &'a [usize],
    pub(super) master_idx: usize,
    pub(super) master_local_gpus: &'a [crate::hardware::LocalGpuDevice],
    pub(super) has_discrete_gpu: bool,
    pub(super) low_vram_large_moe: bool,
    pub(super) all_master_attn_fits_in_dgpu: bool,
    pub(super) dgpu_moe_assist: bool,
    pub(super) auto_nkvo: bool,
    pub(super) planned_master_layers: u32,
    pub(super) master_vram_safe: f64,
    pub(super) master_attn_unit_mb: f64,
    pub(super) full_attn_vram_need_mb: f64,
    pub(super) avg_attn_weight_mb: f64,
    pub(super) avg_layer_cost_mb: f64,
    pub(super) avg_kv_mb: f64,
    pub(super) effective_pinned_overhead_mb: f64,
    pub(super) ngl: u32,
    pub(super) worker_allocated_layers: u32,
    pub(super) rpc_endpoints_csv: Option<String>,
    pub(super) tensor_split_csv: &'a str,
    pub(super) tensor_split: &'a [f64],
}

/// What the device-tier emission produced for the caller.
pub(super) struct DeviceTierCliOutput {
    pub(super) tier_allocations: Vec<TierAllocation>,
    pub(super) device_list_arg: Option<String>,
    /// `rpc_endpoints_csv` recomputed from the final endpoint list.
    pub(super) rpc_endpoints_csv: Option<String>,
}

/// Emits the device-tier CLI flags, appending to `cli_args` in the exact
/// order the legacy inline block used (callers and tests rely on flag adjacency).
pub(super) fn emit_device_tier_cli(
    DeviceTierCliCtx {
        card,
        cfg,
        evaluated,
        allocations,
        ordered_indices,
        worker_indices,
        master_idx,
        master_local_gpus,
        has_discrete_gpu,
        low_vram_large_moe,
        all_master_attn_fits_in_dgpu,
        dgpu_moe_assist,
        auto_nkvo,
        planned_master_layers,
        master_vram_safe,
        master_attn_unit_mb,
        full_attn_vram_need_mb,
        avg_attn_weight_mb,
        avg_layer_cost_mb,
        avg_kv_mb,
        effective_pinned_overhead_mb,
        ngl,
        worker_allocated_layers,
        rpc_endpoints_csv,
        tensor_split_csv,
        tensor_split,
    }: DeviceTierCliCtx<'_>,
    cli_args: &mut Vec<String>,
) -> DeviceTierCliOutput {
    let mut tier_allocations: Vec<TierAllocation> = Vec::new();
    let mut final_rpc_endpoints: Vec<String> = Vec::new();
    let mut device_list_arg: Option<String> = None;

    if !master_local_gpus.is_empty() {
        // Multi-tier distribution across Master dGPU(s) -> Master iGPU(s) -> Master CPU ->
        // Worker GPU(s) -> Worker CPU(s).
        let master_layers = allocations[master_idx].layer_count;
        let master_start = allocations[master_idx].layer_start.unwrap_or(0);
        let master_ram_after_pinned =
            (allocations[master_idx].safe_cap_mb - effective_pinned_overhead_mb).max(0.0);
        let igpu_count = master_local_gpus.iter().filter(|g| !g.is_discrete).count();
        let igpu_each_ram_cap = if igpu_count > 0 {
            // Reserve 50% of Master's remaining physical RAM for Master CPU so iGPU and CPU
            // never double-count system memory.
            (master_ram_after_pinned * 0.50) / igpu_count as f64
        } else {
            0.0
        };

        let mut master_gpu_caps: Vec<(&crate::hardware::LocalGpuDevice, u32, f64)> =
            Vec::with_capacity(master_local_gpus.len());
        for dev in master_local_gpus {
            let safe_mb = if dev.is_discrete {
                if low_vram_large_moe && !dgpu_moe_assist {
                    0.0
                } else {
                    let free = if dev.free_mb > 0.0 {
                        dev.free_mb
                    } else {
                        master_vram_safe
                    };
                    let reserve = if evaluated[master_idx].0.os == NodeOs::Windows {
                        (dev.total_mb * 0.12).max(512.0)
                    } else {
                        (dev.total_mb * 0.08).max(256.0)
                    };
                    let capped = (free - reserve).max(0.0);
                    if all_master_attn_fits_in_dgpu {
                        capped.max(full_attn_vram_need_mb - 600.0)
                    } else if low_vram_large_moe && dgpu_moe_assist {
                        capped * 0.65
                    } else {
                        capped
                    }
                }
            } else if has_discrete_gpu && !cfg.gpu_assist {
                // Skip shared-RAM iGPU (e.g. Vulkan0 AMD Radeon) whenever a discrete GPU is
                // available unless gpu_assist is explicitly enabled, avoiding DDR4 contention and
                // FlashAttention fallback that halves Q2_0/MoE throughput.
                0.0
            } else if low_vram_large_moe {
                // Skip integrated GPU (e.g. Vulkan0 AMD Radeon) on low-VRAM large MoE models
                // even with explicit gpu_assist: shared system RAM is needed for CPU-offloaded
                // MoE experts (-ot .ffn_.*_exps.=CPU), and a dGPU remains the only useful tier.
                0.0
            } else {
                let dev_free = if dev.free_mb > 0.0 {
                    (dev.free_mb - 512.0).max(0.0)
                } else {
                    igpu_each_ram_cap
                };
                dev_free.min(igpu_each_ram_cap)
            };
            let effective_gpu_layer_cost_mb =
                if low_vram_large_moe && cfg.moe_cpu_offload && dev.is_discrete {
                    if all_master_attn_fits_in_dgpu {
                        master_attn_unit_mb + if auto_nkvo { 0.0 } else { avg_kv_mb }
                    } else {
                        let attn_cost = if avg_attn_weight_mb > 0.0 {
                            avg_attn_weight_mb
                        } else {
                            avg_layer_cost_mb * 0.35
                        };
                        attn_cost.max(96.0)
                    }
                } else {
                    avg_layer_cost_mb
                };
            let max_layers = if all_master_attn_fits_in_dgpu && dev.is_discrete {
                planned_master_layers
            } else if low_vram_large_moe && dgpu_moe_assist && dev.is_discrete {
                if safe_mb > 0.0 {
                    (safe_mb / effective_gpu_layer_cost_mb)
                        .floor()
                        .clamp(1.0, 8.0) as u32
                } else {
                    0
                }
            } else {
                (safe_mb / avg_layer_cost_mb).floor().max(0.0) as u32
            };
            master_gpu_caps.push((dev, max_layers, safe_mb));
        }

        let active_master_gpus = master_gpu_caps
            .iter()
            .filter(|(_, cap, _)| *cap > 0)
            .count();
        let master_tier_count = (active_master_gpus + 1) as u32;
        let equal_master_share =
            ((master_layers as f64) / (master_tier_count.max(1) as f64)).ceil() as u32;
        let mut master_gpu_layers = vec![0u32; master_gpu_caps.len()];
        let mut rem_master = master_layers;

        if let Some(manual_ngl) = cfg.gpu_offload_layers {
            let mut target_offload = manual_ngl.min(master_layers);
            for (i, (_, cap_layers, _)) in master_gpu_caps.iter().enumerate() {
                let take = target_offload.min(*cap_layers);
                master_gpu_layers[i] = take;
                target_offload -= take;
                rem_master = rem_master.saturating_sub(take);
            }
        } else {
            // Pass 1: give discrete GPUs up to their safe VRAM capacity (or equal share when multiple active GPU tiers).
            for (i, (dev, cap_layers, _)) in master_gpu_caps.iter().enumerate() {
                if !dev.is_discrete || rem_master == 0 || *cap_layers == 0 {
                    continue;
                }
                let target_dgpu = if low_vram_large_moe {
                    *cap_layers
                } else {
                    equal_master_share.min(*cap_layers)
                };
                let take = target_dgpu.min(*cap_layers).min(rem_master);
                master_gpu_layers[i] = take;
                rem_master -= take;
            }
            // Pass 2: split remaining Master layers equally between eligible iGPU(s) and Master CPU.
            let active_igpus = master_gpu_caps
                .iter()
                .filter(|(d, cap, _)| !d.is_discrete && *cap > 0)
                .count() as u32;
            let rem_tiers = active_igpus + 1;
            let igpu_equal = ((rem_master as f64) / (rem_tiers.max(1) as f64)).ceil() as u32;
            for (i, (dev, cap_layers, _)) in master_gpu_caps.iter().enumerate() {
                if dev.is_discrete || rem_master == 0 || *cap_layers == 0 {
                    continue;
                }
                let take = igpu_equal.min(*cap_layers).min(rem_master);
                master_gpu_layers[i] = take;
                rem_master -= take;
            }
        }
        let master_cpu_layers = rem_master;

        // Collect offload device targets in exact priority order:
        // Master dGPU -> Master iGPU -> Worker GPU(s) -> Worker CPU(s).
        struct OffloadTarget {
            tier_id: String,
            node_id: String,
            label: String,
            dev_id: String,
            role: String,
            layers: u32,
            alloc_mb: f64,
            safe_cap_mb: f64,
            rpc_endpoint: Option<String>,
        }
        let mut offload_targets: Vec<OffloadTarget> = Vec::new();
        for (i, ((dev, _, safe_mb), &layers)) in master_gpu_caps
            .iter()
            .zip(master_gpu_layers.iter())
            .enumerate()
        {
            if layers == 0 {
                continue;
            }
            offload_targets.push(OffloadTarget {
                tier_id: format!("master-gpu-{}", i),
                node_id: evaluated[master_idx].0.node_id.clone(),
                label: format!(
                    "Master {} ({})",
                    if dev.is_discrete { "dGPU" } else { "iGPU" },
                    dev.name
                ),
                dev_id: dev.dev_id.clone(),
                role: if dev.is_discrete { "dgpu" } else { "igpu" }.to_string(),
                layers,
                alloc_mb: layers as f64 * avg_layer_cost_mb,
                safe_cap_mb: *safe_mb,
                rpc_endpoint: None,
            });
        }

        let reserved_primary_eps: HashSet<String> = worker_indices
            .iter()
            .filter_map(|&idx| {
                let alloc = &allocations[idx];
                if alloc.pruned || alloc.layer_count == 0 {
                    return None;
                }
                let node = evaluated[idx].0;
                Some(alloc.rpc_addr.clone().unwrap_or_else(|| {
                    format!(
                        "{}:{}",
                        node.ip,
                        node.ggml_rpc_port.unwrap_or(node.rpc_port)
                    )
                }))
            })
            .collect();
        let mut seen_rpc_eps: HashSet<String> = HashSet::new();
        let mut next_rpc_idx = 0usize;
        for &idx in worker_indices {
            let alloc = &allocations[idx];
            if alloc.pruned || alloc.layer_count == 0 {
                continue;
            }
            let node = evaluated[idx].0;
            let primary_ep = alloc.rpc_addr.clone().unwrap_or_else(|| {
                format!(
                    "{}:{}",
                    node.ip,
                    node.ggml_rpc_port.unwrap_or(node.rpc_port)
                )
            });
            if !seen_rpc_eps.insert(primary_ep.clone()) {
                continue;
            }
            let is_gpu_worker = node.vram_total_mb > 0.0;
            let is_loopback_worker = node.ip == "127.0.0.1" || node.ip == "::1";
            let can_use_secondary_cpu = !is_loopback_worker
                && alloc.layer_count >= 2
                && is_gpu_worker
                && alloc.secondary_cpu_rpc_addr.as_ref().is_some_and(|cpu_ep| {
                    !reserved_primary_eps.contains(cpu_ep) && !seen_rpc_eps.contains(cpu_ep)
                });
            let max_cpu_by_cap = if node.secondary_cpu_safe_cap_mb > 0.0 && avg_layer_cost_mb > 0.0
            {
                ((node.secondary_cpu_safe_cap_mb / avg_layer_cost_mb).floor() as u32)
                    .min(alloc.layer_count.saturating_sub(1))
            } else {
                alloc.layer_count / 2
            };
            let cpu_layers = (alloc.layer_count / 2).min(max_cpu_by_cap);
            if can_use_secondary_cpu && cpu_layers > 0 {
                let cpu_ep = alloc.secondary_cpu_rpc_addr.clone().unwrap();
                seen_rpc_eps.insert(cpu_ep.clone());
                let gpu_layers = alloc.layer_count - cpu_layers;
                let gpu_mb = gpu_layers as f64 * avg_layer_cost_mb;
                let cpu_mb = cpu_layers as f64 * avg_layer_cost_mb;

                offload_targets.push(OffloadTarget {
                    tier_id: format!("{}-gpu", alloc.node_id),
                    node_id: alloc.node_id.clone(),
                    label: format!("{} (GPU)", alloc.label),
                    dev_id: format!("RPC{}", next_rpc_idx),
                    role: "worker_gpu".to_string(),
                    layers: gpu_layers,
                    alloc_mb: gpu_mb,
                    safe_cap_mb: (alloc.safe_cap_mb + alloc.vram_safe_mb
                        - node.secondary_cpu_safe_cap_mb)
                        .max(gpu_mb),
                    rpc_endpoint: Some(primary_ep),
                });
                next_rpc_idx += 1;

                offload_targets.push(OffloadTarget {
                    tier_id: format!("{}-cpu", alloc.node_id),
                    node_id: alloc.node_id.clone(),
                    label: format!("{} (CPU)", alloc.label),
                    dev_id: format!("RPC{}", next_rpc_idx),
                    role: "worker_cpu".to_string(),
                    layers: cpu_layers,
                    alloc_mb: cpu_mb,
                    safe_cap_mb: node.secondary_cpu_safe_cap_mb.max(cpu_mb),
                    rpc_endpoint: Some(cpu_ep),
                });
                next_rpc_idx += 1;
            } else {
                offload_targets.push(OffloadTarget {
                    tier_id: alloc.node_id.clone(),
                    node_id: alloc.node_id.clone(),
                    label: format!(
                        "{} ({})",
                        alloc.label,
                        if is_gpu_worker { "GPU" } else { "CPU" }
                    ),
                    dev_id: format!("RPC{}", next_rpc_idx),
                    role: if is_gpu_worker {
                        "worker_gpu"
                    } else {
                        "worker_cpu"
                    }
                    .to_string(),
                    layers: alloc.layer_count,
                    alloc_mb: alloc.alloc_mb,
                    safe_cap_mb: alloc.safe_cap_mb + alloc.vram_safe_mb,
                    rpc_endpoint: Some(primary_ep),
                });
                next_rpc_idx += 1;
            }
        }

        final_rpc_endpoints = offload_targets
            .iter()
            .filter_map(|t| t.rpc_endpoint.clone())
            .collect();
        let rpc_csv_final = if final_rpc_endpoints.is_empty() {
            None
        } else {
            Some(final_rpc_endpoints.join(","))
        };
        if let Some(ref rpc_csv) = rpc_csv_final {
            cli_args.push("--rpc".to_string());
            cli_args.push(rpc_csv.clone());
        }

        let total_offload_layers: u32 = offload_targets.iter().map(|t| t.layers).sum();
        if total_offload_layers > 0 && !offload_targets.is_empty() {
            let dev_arg = offload_targets
                .iter()
                .map(|t| t.dev_id.clone())
                .collect::<Vec<_>>()
                .join(",");
            device_list_arg = Some(dev_arg.clone());
            cli_args.push("-dev".to_string());
            cli_args.push(dev_arg);
            if offload_targets.len() > 1 {
                cli_args.push("-sm".to_string());
                cli_args.push("layer".to_string());
                let manual_weights = cfg.manual_tensor_split.as_ref().filter(|m| {
                    m.len() == offload_targets.len()
                        && m.iter().all(|v| v.is_finite() && *v >= 0.0)
                        && m.iter().sum::<f64>() > 0.0
                });
                let weights: Vec<f64> = if let Some(manual) = manual_weights {
                    manual.clone()
                } else {
                    offload_targets
                        .iter()
                        .map(|t| t.alloc_mb.max(1.0))
                        .collect()
                };
                let w_sum: f64 = weights.iter().sum::<f64>().max(1e-6);
                let ts_csv = weights
                    .iter()
                    .map(|w| format!("{:.1}", (w / w_sum * 100.0).max(0.1)))
                    .collect::<Vec<_>>()
                    .join(",");
                cli_args.push("--tensor-split".to_string());
                cli_args.push(ts_csv);
            }
            cli_args.push("-ngl".to_string());
            cli_args.push(total_offload_layers.min(card.block_count).to_string());
        } else {
            device_list_arg = Some("none".to_string());
            cli_args.push("-ngl".to_string());
            cli_args.push("0".to_string());
            cli_args.push("-dev".to_string());
            cli_args.push("none".to_string());
        }

        // Record tier_allocations across all 5 roles for telemetry & UI.
        let total_alloc_layers = card.block_count.max(1) as f64;
        let mut cursor_layer = master_start;
        for t in offload_targets
            .iter()
            .filter(|t| t.node_id == evaluated[master_idx].0.node_id)
        {
            let end_l = cursor_layer + t.layers - 1;
            tier_allocations.push(TierAllocation {
                tier_id: t.tier_id.clone(),
                node_id: t.node_id.clone(),
                label: t.label.clone(),
                dev_id: t.dev_id.clone(),
                role: t.role.clone(),
                layer_count: t.layers,
                layer_start: Some(cursor_layer),
                layer_end: Some(end_l),
                alloc_mb: t.alloc_mb,
                safe_cap_mb: t.safe_cap_mb,
                tensor_split_pct: (t.layers as f64 / total_alloc_layers * 100.0 * 10.0).round()
                    / 10.0,
            });
            cursor_layer += t.layers;
        }
        if master_cpu_layers > 0 {
            let cpu_end = cursor_layer + master_cpu_layers - 1;
            let cpu_alloc_mb =
                (master_cpu_layers as f64 * avg_layer_cost_mb) + effective_pinned_overhead_mb;
            tier_allocations.push(TierAllocation {
                tier_id: "master-cpu".to_string(),
                node_id: evaluated[master_idx].0.node_id.clone(),
                label: "Master CPU".to_string(),
                dev_id: "CPU".to_string(),
                role: "cpu".to_string(),
                layer_count: master_cpu_layers,
                layer_start: Some(cursor_layer),
                layer_end: Some(cpu_end),
                alloc_mb: cpu_alloc_mb,
                safe_cap_mb: allocations[master_idx].safe_cap_mb,
                tensor_split_pct: (master_cpu_layers as f64 / total_alloc_layers * 100.0 * 10.0)
                    .round()
                    / 10.0,
            });
            cursor_layer += master_cpu_layers;
        }
        for t in offload_targets
            .iter()
            .filter(|t| t.node_id != evaluated[master_idx].0.node_id)
        {
            let end_l = cursor_layer + t.layers - 1;
            tier_allocations.push(TierAllocation {
                tier_id: t.tier_id.clone(),
                node_id: t.node_id.clone(),
                label: t.label.clone(),
                dev_id: t.dev_id.clone(),
                role: t.role.clone(),
                layer_count: t.layers,
                layer_start: Some(cursor_layer),
                layer_end: Some(end_l),
                alloc_mb: t.alloc_mb,
                safe_cap_mb: t.safe_cap_mb,
                tensor_split_pct: (t.layers as f64 / total_alloc_layers * 100.0 * 10.0).round()
                    / 10.0,
            });
            cursor_layer += t.layers;
        }
    } else {
        // Legacy path when no `--list-devices` GPUs were enumerated.
        let cli_tensor_split_csv =
            if ngl > 0 && rpc_endpoints_csv.is_some() && worker_allocated_layers > 0 {
                if cfg.manual_tensor_split.is_some() {
                    tensor_split_csv.to_string()
                } else {
                    let weights: Vec<f64> = ordered_indices
                        .iter()
                        .map(|&idx| {
                            if allocations[idx].is_master {
                                master_vram_safe.max(1.0)
                            } else {
                                allocations[idx].alloc_mb.max(1.0)
                            }
                        })
                        .collect();
                    let w_sum = weights.iter().sum::<f64>().max(1e-6);
                    weights
                        .iter()
                        .map(|w| format!("{:.1}", (w / w_sum * 100.0).max(0.1)))
                        .collect::<Vec<_>>()
                        .join(",")
                }
            } else {
                tensor_split_csv.to_string()
            };

        let rpc_ep_count = rpc_endpoints_csv
            .as_deref()
            .map(|csv| csv.split(',').filter(|s| !s.trim().is_empty()).count())
            .unwrap_or(0);
        let emit_rpc_only_split = ngl == 0 && rpc_ep_count >= 2 && worker_allocated_layers > 0;
        if let Some(ref rpc_csv) = rpc_endpoints_csv {
            cli_args.push("--rpc".to_string());
            cli_args.push(rpc_csv.clone());
            final_rpc_endpoints = rpc_csv.split(',').map(ToOwned::to_owned).collect();
        }
        if emit_rpc_only_split {
            let worker_weights: Vec<f64> = ordered_indices
                .iter()
                .copied()
                .filter(|&idx| {
                    !allocations[idx].is_master
                        && !allocations[idx].pruned
                        && allocations[idx].layer_count > 0
                        && allocations[idx].rpc_addr.is_some()
                })
                .map(|idx| allocations[idx].alloc_mb.max(1.0))
                .collect();
            let w_sum = worker_weights.iter().sum::<f64>().max(1e-6);
            let rpc_ts_csv = worker_weights
                .iter()
                .map(|w| format!("{:.1}", (w / w_sum * 100.0).max(0.1)))
                .collect::<Vec<_>>()
                .join(",");
            if worker_weights.len() >= 2 {
                cli_args.push("--tensor-split".to_string());
                cli_args.push(rpc_ts_csv);
            }
        } else if tensor_split.len() > 1
            && !(ngl == 0 && rpc_endpoints_csv.is_some() && worker_allocated_layers > 0)
        {
            cli_args.push("--tensor-split".to_string());
            cli_args.push(cli_tensor_split_csv);
        }

        if ngl == 0 {
            if let Some(ref rpc_csv) = rpc_endpoints_csv {
                if worker_allocated_layers > 0 {
                    let rpc_devs: Vec<String> = rpc_csv
                        .split(',')
                        .enumerate()
                        .map(|(i, _)| format!("RPC{}", i))
                        .collect();
                    let dev_str = rpc_devs.join(",");
                    device_list_arg = Some(dev_str.clone());
                    cli_args.push("-ngl".to_string());
                    cli_args.push(worker_allocated_layers.min(card.block_count).to_string());
                    cli_args.push("-dev".to_string());
                    cli_args.push(dev_str);
                } else {
                    device_list_arg = Some("none".to_string());
                    cli_args.push("-ngl".to_string());
                    cli_args.push("0".to_string());
                    cli_args.push("-dev".to_string());
                    cli_args.push("none".to_string());
                }
            } else {
                device_list_arg = Some("none".to_string());
                cli_args.push("-ngl".to_string());
                cli_args.push("0".to_string());
                cli_args.push("-dev".to_string());
                cli_args.push("none".to_string());
            }
        } else {
            let total_ngl = if rpc_endpoints_csv.is_some() {
                (ngl + worker_allocated_layers).min(card.block_count)
            } else {
                ngl
            };
            cli_args.push("-ngl".to_string());
            cli_args.push(total_ngl.to_string());
        }
    }

    let rpc_endpoints_csv = if final_rpc_endpoints.is_empty() {
        None
    } else {
        Some(final_rpc_endpoints.join(","))
    };
    DeviceTierCliOutput {
        tier_allocations,
        device_list_arg,
        rpc_endpoints_csv,
    }
}
