//! True data-driven automatic model & non-uniform layer distribution planner.
//!
//! Hard Mathematical Invariants:
//! 1. Zero OOM: `alloc_mb[i] <= safe_cap_mb[i] + vram_safe_mb[i]` for every single node.
//! 2. Strict 50% Android physical RAM cap (ignoring zram).
//! 3. Cap-Bounded `--tensor-split`: normalized ratios summing cleanly to 100.0.
//! 4. Automatic pruning of slow/lossy Wi-Fi (>40ms p95 RTT or >1.5% loss) or Edge ARM SBC nodes
//!    when Master + USB-C nodes already fit the model with safety margin.
//! 5. `mmap` by default; emit `-lm none` ONLY when the user explicitly forces it.
//!    (Auto no-mmap on large models caused llama-server loads to stall and time out.)
//! 6. Automatic `-nkvo` (CPU KV offload) for <= 4 GB GPUs with long context or quantized KV.
//! 7. Master-pinned `--mmproj` vision projector + embedding/lm_head budget reservation.
//! 8. Strict stock `llama.cpp v1.0.0` CLI flag allowlist (zero hallucinated flags).

use crate::gguf::{GgufModelCard, LayerFootprint, ModelArchMode};
use crate::history::LearnedProfile;
// Re-exported for crate consumers (discovery.rs clamps the worker-reported RAM
// percent through this path); the cap math itself lives in `planner::caps`.
pub use crate::memory_policy::clamp_safe_ram_percent;
// Speculative emission moved to `planner::tuning`; the root only needs the mode
// enum for the test suite (config construction via glob import).
#[cfg(test)]
use crate::speculative::SpeculativeMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NodeOs {
    #[default]
    Windows,
    Linux,
    Android,
    EdgeArm,
    WebGPU,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LinkTransport {
    #[default]
    Local,
    Thunderbolt4,
    Ethernet10G,
    Ethernet25G,
    Ethernet1G,
    UsbC32,
    UsbC,
    UsbRndis,
    Wifi5G,
    WifiLan,
    Wifi24G,
    WebGPU,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThermalState {
    Cool,
    Warn,
    Shed25,
    EmergencyOffload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkerLoadPhase {
    #[default]
    Idle,
    Preparing,
    Loading,
    Verifying,
    Ready,
    Failed,
    Unloading,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorkerLoadState {
    pub assignment_epoch: u64,
    pub model_fingerprint: String,
    pub engine_fingerprint: String,
    pub model_id: String,
    pub phase: WorkerLoadPhase,
    pub layer_start: i32,
    pub layer_end: i32,
    pub assigned_layers: u32,
    pub resident_shard_mb: f64,
    pub disk_cache_mb: f64,
    pub resident_layers_verified: bool,
    pub native_rpc_ready: bool,
    #[serde(default)]
    pub verification_status: Option<String>,
    #[serde(default)]
    pub compute_latency_ms: Option<f64>,
    #[serde(default)]
    pub compute_checksum: Option<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LiveNodeInput {
    pub node_id: String,
    pub label: String,
    pub is_master: bool,
    pub os: NodeOs,
    pub ip: String,
    pub rpc_port: u16,
    pub transport: LinkTransport,
    pub total_ram_mb: f64,
    pub available_ram_mb: f64,
    pub vram_total_mb: f64,
    pub vram_free_mb: f64,
    pub mem_bw_gbps: f64,
    pub big_cores: u32,
    pub rtt_p95_ms: f64,
    pub bandwidth_mbps: f64,
    pub pkt_loss_pct: f64,
    pub temp_c: f64,
    pub thermal_headroom: f64,
    pub cpu_usage_pct: f64,
    pub gpu_usage_pct: f64,
    pub storage_total_mb: f64,
    pub storage_free_mb: f64,
    #[serde(default)]
    pub disk_read_seq_mbps: Option<f64>,
    #[serde(default)]
    pub disk_read_rnd_mbps: Option<f64>,
    pub compute_tflops: f64,
    pub handshake_verified: bool,
    pub native_rpc_ready: bool,
    pub ggml_rpc_port: Option<u16>,
    pub heartbeat_age_s: u64,
    #[serde(default)]
    pub local_gpus: Vec<crate::hardware::LocalGpuDevice>,
    #[serde(default)]
    pub hardware_warnings: Vec<String>,
    #[serde(default)]
    pub swap_total_mb: f64,
    #[serde(default)]
    pub swap_free_mb: f64,
    #[serde(default)]
    pub ram_boost_bonus_mb: f64,
    #[serde(default)]
    pub ram_boost_enabled: bool,
    #[serde(default)]
    pub ram_boost_tier: Option<String>,
    #[serde(default)]
    pub secondary_cpu_rpc_port: Option<u16>,
    #[serde(default)]
    pub secondary_cpu_safe_cap_mb: f64,
    #[serde(default)]
    pub negotiated_protocol: Option<String>,
    #[serde(default)]
    pub bandwidth_measured: bool,
    #[serde(default)]
    pub control_port: Option<u16>,
    #[serde(default)]
    pub load_state: Option<WorkerLoadState>,
    /// Worker-reported Android physical-RAM ceiling percent (clamped 25..=50 by the registry).
    #[serde(default)]
    pub safe_ram_percent_override: Option<u32>,
    #[serde(default)]
    pub worker_vm_swap_mb: f64,
    #[serde(default)]
    pub recent_lmk_kill: bool,
    /// Android worker's own spawn-gate cap (`localMaxSafeCapMb`). The planner must never
    /// plan a shard above it: `/worker/prepare` rejects `expectedMb > min(requested, local)`.
    #[serde(default)]
    pub reported_safe_cap_mb: f64,
    /// Worker-served backend label (`backendType` from registration, e.g. "Vulkan0 (...)"),
    /// or a master-side label. Optional; old clients omit it.
    #[serde(default)]
    pub backend_type: Option<String>,
    /// Raw protocol handshake flags (`FLAG_VULKAN_FP16`, `FLAG_ARM_DOTPROD`,
    /// `FLAG_ELF_16KB_ALIGNED`, ...) captured from the verified v11 handshake frame.
    #[serde(default)]
    pub handshake_flags: u32,
    /// Worker-reported calibration score (0..=100) used as a hardware prior.
    #[serde(default)]
    pub calibration_score: Option<u32>,
    /// True when GPU VRAM is carved from system RAM (Android/WebGPU/iGPU UMA hosts)
    /// so VRAM and host-RAM bandwidth/capacity are shared, not additive.
    #[serde(default)]
    pub vram_shared_ram: bool,
    /// CPU-only compute ceiling kept separate from the synthetic `compute_tflops`
    /// aggregate (master: cached CPU TFLOPS; worker: reported `computeTflops` if known).
    #[serde(default)]
    pub cpu_compute_tflops: Option<f64>,
}

mod caps;
mod compat;
mod config;
mod estimate;
mod finalize;
mod flags;
mod hardware;
mod partition;
mod pool;
mod targeting;
mod tiers;
mod tuning;

pub use caps::compute_safe_caps;
pub use compat::{validate_model_node_compatibility, validate_plan_invariants};
pub use config::{validate_lora_adapters_for_emission, ExecutionTopology, ModelLoadConfig};
pub use flags::validate_stock_llama_cpp_flags;
// `LoraAdapterConfig` is only named by the planner tests (the giant function
// reaches it through `ModelLoadConfig.lora_adapters`); a test-only binding keeps
// the non-test build free of an unused-import warning.
#[cfg(test)]
use config::LoraAdapterConfig;

// Helpers consumed directly by `compute_cluster_plan` below; test-only
// helpers (base_node_eta/quant_cost_class/QuantCostClass) are imported by
// `tests.rs` directly to avoid dead-code warnings in normal builds.
use partition::{
    activation_transfer_mb, fallback_counts, node_stage_params, solve_optimal_contiguous_partition,
    PartitionNodeSpec,
};
// Scoring/chain helpers moved to `planner::targeting`; the test suite still
// exercises them directly through the glob import.
#[cfg(test)]
use partition::{link_cost, ordered_worker_chain};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedNodeAllocation {
    pub node_id: String,
    pub label: String,
    pub is_master: bool,
    pub ip: String,
    pub rpc_addr: Option<String>,
    pub transport: LinkTransport,
    pub safe_cap_mb: f64,
    pub vram_safe_mb: f64,
    pub alloc_mb: f64,
    /// KV cache (MB) owned by this node's assigned layers at effective_context.
    /// Charged per-layer to the owning node; must never exceed the node's fast-tier pool,
    /// even when layer weights are streamed via mmap.
    pub kv_cache_mb: f64,
    pub layer_start: Option<u32>,
    pub layer_end: Option<u32>,
    pub layer_count: u32,
    pub tensor_split_pct: f64,
    pub thermal_state: ThermalState,
    pub pruned: bool,
    pub prune_reason: Option<String>,
    pub estimated_tok_per_sec: f64,
    pub placement_score: f64,
    pub handoff_count: u32,
    pub estimated_handoff_ms: f64,
    pub native_rpc_ready: bool,
    #[serde(default)]
    pub ram_boost_tier: Option<String>,
    #[serde(default)]
    pub secondary_cpu_rpc_addr: Option<String>,
    #[serde(default)]
    pub negotiated_protocol: Option<String>,
    #[serde(default)]
    pub bandwidth_measured: bool,
    #[serde(default)]
    pub control_port: Option<u16>,
    #[serde(default)]
    pub load_state: Option<WorkerLoadState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TierAllocation {
    pub tier_id: String,
    pub node_id: String,
    pub label: String,
    pub dev_id: String,
    pub role: String,
    pub layer_count: u32,
    pub layer_start: Option<u32>,
    pub layer_end: Option<u32>,
    pub alloc_mb: f64,
    pub safe_cap_mb: f64,
    pub tensor_split_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterPlanOutput {
    pub total_safe_pool_mb: f64,
    pub total_model_need_mb: f64,
    pub effective_context: u32,
    pub kv_cache_total_mb: f64,
    pub kv_per_layer_mb: f64,
    pub layer_weight_mb: f64,
    pub estimated_handoff_ms: f64,
    pub use_no_mmap: bool,
    pub mmap_streaming: bool,
    pub auto_nkvo: bool,
    pub master_mmproj_path: Option<String>,
    pub tensor_split: Vec<f64>,
    pub tensor_split_csv: String,
    pub rpc_endpoints_csv: Option<String>,
    #[serde(default)]
    pub device_list_arg: Option<String>,
    #[serde(default)]
    pub tier_allocations: Vec<TierAllocation>,
    #[serde(default)]
    pub fits_safely: bool,
    #[serde(default)]
    pub does_not_fit_reason: Option<String>,
    #[serde(default)]
    pub overflow_mb: f64,
    #[serde(default)]
    pub degraded_fallback: bool,
    #[serde(default)]
    pub degraded_reason: Option<String>,
    #[serde(default)]
    pub model_fingerprint: String,
    #[serde(default)]
    pub engine_fingerprint: String,
    #[serde(default)]
    pub topology_fingerprint: String,
    #[serde(default)]
    pub worker_endpoints: Vec<String>,
    #[serde(default)]
    pub invariant_errors: Vec<String>,
    #[serde(default)]
    pub estimated_cluster_tok_per_sec: f64,
    #[serde(default)]
    pub lazy_engram_mb: f64,
    pub nodes: Vec<PlannedNodeAllocation>,
    pub cli_args: Vec<String>,
    #[serde(default, rename = "planExplanation")]
    pub plan_explanation: String,
}

fn short_sha256_hex(input: &str) -> String {
    let digest = crate::protocol::sha256_bytes(input.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex
}

/// Stable short fingerprint identifying a GGUF model card on Master & ReplicaPool workers.
pub fn compute_model_fingerprint(card: &GgufModelCard) -> String {
    short_sha256_hex(&format!(
        "{}|{}|{}|{:.0}|{}|{}|{:?}|{}",
        card.basename,
        card.path,
        card.block_count,
        card.file_size_mb,
        card.quant_label,
        card.vocab_hash,
        card.arch_mode,
        card.mmproj_path.as_deref().unwrap_or("")
    ))
}

/// Computes the complete zero-OOM, cap-bounded, non-uniform cluster plan and stock CLI arguments.
pub fn compute_cluster_plan(
    card: &GgufModelCard,
    nodes_input: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
    learned: Option<&LearnedProfile>,
) -> ClusterPlanOutput {
    let pool::PoolAssessment {
        evaluated,
        master_vram_total,
        active_indices,
        mut allocations,
        effective_pinned_overhead_mb,
        total_model_need_mb,
        lazy_mode_effective,
        lazy_engram_streamed,
        use_no_mmap,
        base_context,
        requested_context,
    } = pool::assess_pool(nodes_input, card, cfg);

    if evaluated.is_empty() || active_indices.is_empty() {
        let msg = "No eligible live nodes available to host the model".to_string();
        let layer_weight_mb: f64 = card
            .per_layer_profiles
            .iter()
            .map(|l| l.total_weight_mb)
            .sum();
        return ClusterPlanOutput {
            total_safe_pool_mb: 0.0,
            total_model_need_mb,
            effective_context: base_context.min(requested_context).max(4096),
            kv_cache_total_mb: 0.0,
            kv_per_layer_mb: 0.0,
            layer_weight_mb,
            estimated_handoff_ms: 0.0,
            use_no_mmap,
            mmap_streaming: !use_no_mmap,
            auto_nkvo: false,
            master_mmproj_path: card.mmproj_path.clone(),
            tensor_split: Vec::new(),
            tensor_split_csv: String::new(),
            rpc_endpoints_csv: None,
            device_list_arg: None,
            tier_allocations: Vec::new(),
            fits_safely: false,
            does_not_fit_reason: Some(msg.clone()),
            overflow_mb: total_model_need_mb.round(),
            degraded_fallback: false,
            degraded_reason: None,
            model_fingerprint: compute_model_fingerprint(card),
            engine_fingerprint: String::new(),
            topology_fingerprint: String::new(),
            worker_endpoints: Vec::new(),
            invariant_errors: vec![msg.clone()],
            estimated_cluster_tok_per_sec: 0.0,
            lazy_engram_mb: card.lazy_engram_mb,
            nodes: allocations,
            cli_args: Vec::new(),
            plan_explanation: format!("Does Not Fit: {}", msg),
        };
    }

    // Re-clamp the effective context to the memory that survived pruning. Context is
    // selected before pruning above only to decide whether slow workers are needed;
    // the final KV footprint must fit the final active pool.
    let layer_weight_mb: f64 = card
        .per_layer_profiles
        .iter()
        .map(|l| l.total_weight_mb)
        .sum();
    let active_pool_mb: f64 = active_indices
        .iter()
        .map(|&i| evaluated[i].1 + evaluated[i].2)
        .sum();
    let available_for_kv =
        (active_pool_mb - effective_pinned_overhead_mb - layer_weight_mb).max(0.0) * 0.50;
    let kv_v_quant = cfg
        .kv_cache_quant_v
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && (cfg.flash_attn || s.eq_ignore_ascii_case("f16")))
        .unwrap_or(&cfg.kv_cache_quant);
    let profiled_kv_bpe = card
        .profiled_kv_quant
        .as_deref()
        .map(crate::gguf::kv_bytes_per_elem)
        .unwrap_or_else(|| crate::gguf::kv_bytes_per_elem(&cfg.kv_cache_quant))
        .max(0.125);
    let asym_kv_ratio = {
        let kb = crate::gguf::kv_bytes_per_elem(&cfg.kv_cache_quant).max(0.125);
        let vb = crate::gguf::kv_bytes_per_elem(kv_v_quant).max(0.125);
        ((kb + vb) * 0.5) / profiled_kv_bpe
    };
    let mut effective_context = 4096u32;
    for ctx in [4096u32, 8192, 16384, 32768, 65536, 131072, 262144]
        .iter()
        .rev()
        .copied()
    {
        if ctx > requested_context {
            continue;
        }
        let scale = (ctx as f64 / base_context as f64) * asym_kv_ratio;
        let kv_total: f64 = card
            .per_layer_profiles
            .iter()
            .map(|l| l.kv_cache_mb * scale)
            .sum();
        if kv_total <= available_for_kv || ctx == 4096 {
            effective_context = ctx;
            break;
        }
    }
    let kv_scale = (effective_context as f64 / base_context as f64) * asym_kv_ratio;
    let profiles: Vec<LayerFootprint> = card
        .per_layer_profiles
        .iter()
        .map(|profile| LayerFootprint {
            kv_cache_mb: profile.kv_cache_mb * kv_scale,
            ..profile.clone()
        })
        .collect();
    let low_vram_gpu = master_vram_total > 0.0 && master_vram_total <= 4300.0;
    let quantized_kv = cfg.kv_cache_quant != "f16"
        || cfg
            .kv_cache_quant_v
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("f16"));
    let has_cuda_dgpu = active_indices
        .first()
        .and_then(|&idx| evaluated.get(idx))
        .map(|(n, _, _, _)| {
            n.local_gpus
                .iter()
                .any(|g| g.is_discrete && g.dev_id.to_ascii_uppercase().starts_with("CUDA"))
        })
        .unwrap_or(false);
    let auto_nkvo = cfg.no_kv_offload.unwrap_or_else(|| {
        let low_vram_long_ctx = low_vram_gpu && effective_context >= 32768;
        // Quantized KV on a 4 GB Vulkan/non-CUDA GPU can stall llama-server at load time;
        // CUDA handles quantized KV cleanly in VRAM and `-nkvo` halves CUDA MoE decode speed.
        let low_vram_quantized_kv = low_vram_gpu && quantized_kv && !has_cuda_dgpu;
        let learned_flag = learned
            .filter(|l| !has_cuda_dgpu || l.oom_events > 0)
            .map(|l| l.learned_kv_offload)
            .unwrap_or(false);
        low_vram_long_ctx || low_vram_quantized_kv || learned_flag
    });

    let total_safe_pool_mb: f64 = active_indices
        .iter()
        .map(|&i| allocations[i].safe_cap_mb + allocations[i].vram_safe_mb)
        .sum();

    let master_idx = active_indices.first().copied().unwrap_or(0);
    let activation_mb = activation_transfer_mb(card);

    let total_layers = profiles.len() as u32;
    // Worker weights, chain ordering, tier caps, and per-node layer targets live in
    // `planner::targeting` (pure code motion from this function; the block is
    // read-only over the plan state).
    let targeting = targeting::compute_worker_targets(targeting::WorkerTargetingCtx {
        cfg,
        card,
        evaluated: &evaluated,
        allocations: &allocations,
        active_indices: &active_indices,
        learned,
        master_idx,
        activation_mb,
        effective_pinned_overhead_mb,
        master_vram_total,
        total_model_need_mb,
        total_layers,
    });
    let raw_weights = targeting.raw_weights;
    let weight_sum = targeting.weight_sum;
    let worker_indices = targeting.worker_indices;
    let ordered_indices = targeting.ordered_indices;
    let caps = targeting.caps;
    let pinned = targeting.pinned;
    let targets = targeting.targets;
    let has_discrete_gpu = targeting.has_discrete_gpu;
    let low_vram_large_moe_master = targeting.low_vram_large_moe_master;
    let all_workers_cpu_only = targeting.all_workers_cpu_only;
    let manual_override = targeting.manual_override;

    let hidden_dim = card.embedding_length.max(1024) as f64;
    let dp_nodes: Vec<PartitionNodeSpec> = ordered_indices
        .iter()
        .enumerate()
        .map(|(pos, &idx)| {
            let (eff_bw_gbps, remote_fixed_ms) = node_stage_params(
                evaluated[idx].0,
                evaluated[idx].3,
                &card.quant_label,
                hidden_dim,
                learned,
            );
            PartitionNodeSpec {
                pinned: pinned[pos],
                cap: caps[pos],
                target_layers: targets[pos],
                eff_bw_gbps,
                remote_fixed_ms,
            }
        })
        .collect();

    // Solve contiguous placement with exact byte costs and heterogeneous latency DP. If the selected
    // context cannot host every layer within caps, step the context down before falling back to streaming.
    let mut final_effective_context = effective_context;
    let mut final_profiles = profiles;
    let mut final_layer_costs: Vec<f64> = Vec::new();
    let mut counts: Option<Vec<u32>> = None;
    for ctx in [4096u32, 8192, 16384, 32768, 65536, 131072, 262144]
        .iter()
        .rev()
        .copied()
    {
        if ctx > requested_context || ctx > effective_context {
            continue;
        }
        let scale = (ctx as f64 / base_context as f64) * asym_kv_ratio;
        let profs: Vec<LayerFootprint> = card
            .per_layer_profiles
            .iter()
            .map(|profile| LayerFootprint {
                kv_cache_mb: profile.kv_cache_mb * scale,
                ..profile.clone()
            })
            .collect();
        let costs: Vec<f64> = profs
            .iter()
            .map(|p| p.total_weight_mb + p.kv_cache_mb)
            .collect();
        if let Some(c) = solve_optimal_contiguous_partition(
            &costs,
            &dp_nodes,
            cfg.execution_topology == ExecutionTopology::Auto && manual_override.is_none(),
            1,
        ) {
            final_effective_context = ctx;
            final_profiles = profs;
            final_layer_costs = costs;
            counts = Some(c);
            break;
        }
        if ctx == 4096 {
            final_effective_context = 4096;
            final_profiles = profs;
            final_layer_costs = costs;
        }
    }
    let effective_context = final_effective_context;
    let profiles = final_profiles;
    let total_kv_mb: f64 = profiles.iter().map(|l| l.kv_cache_mb).sum();
    let total_layer_weights_mb: f64 = profiles.iter().map(|l| l.total_weight_mb).sum();
    let total_model_need_mb = effective_pinned_overhead_mb + total_layer_weights_mb + total_kv_mb;
    let used_fallback_counts = counts.is_none();
    let counts = counts.unwrap_or_else(|| fallback_counts(&final_layer_costs, &pinned, &caps));

    finalize::assign_layer_spans(&mut allocations, &ordered_indices, &counts);
    finalize::compute_exact_alloc_mb(
        &mut allocations,
        &active_indices,
        &profiles,
        master_idx,
        effective_pinned_overhead_mb,
    );

    let active_alloc_sum: f64 = ordered_indices
        .iter()
        .map(|&i| allocations[i].alloc_mb)
        .sum();

    // Tensor-split normalization, placement scores, and handoff estimates live in
    // `planner::finalize` (pure code motion from this function).
    let mut tensor_split = finalize::finalize_split_and_scores(
        finalize::SplitScoreCtx {
            cfg,
            active_indices: &active_indices,
            ordered_indices: &ordered_indices,
            worker_indices: &worker_indices,
            active_alloc_sum,
            raw_weights: &raw_weights,
            weight_sum,
            evaluated: &evaluated,
            master_idx,
            activation_mb,
        },
        &mut allocations,
    );
    // Pipeline estimation + speed-driven auto-prune live in `planner::estimate`
    // (pure code motion from this function). They mutate the allocation state in
    // place (solo reassignment, tensor-split rebuild) and return the final
    // throughput/handoff summary.
    let estimate = estimate::estimate_and_auto_prune(
        estimate::EstimateCtx {
            cfg,
            card,
            evaluated: &evaluated,
            ordered_indices: &ordered_indices,
            worker_indices: &worker_indices,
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
            manual_override: manual_override.as_ref(),
        },
        &mut allocations,
        &mut tensor_split,
    );
    let estimated_cluster_tok_per_sec = estimate.estimated_cluster_tok_per_sec;
    let auto_pruned_for_speed = estimate.auto_pruned_for_speed;
    let estimated_handoff_ms = estimate.estimated_handoff_ms;

    let tensor_split_csv = tensor_split
        .iter()
        .map(|v| format!("{:.1}", v))
        .collect::<Vec<_>>()
        .join(",");

    let rpc_endpoints: Vec<String> = ordered_indices
        .iter()
        .copied()
        .filter(|&i| !allocations[i].pruned && allocations[i].layer_count > 0)
        .filter_map(|i| allocations[i].rpc_addr.clone())
        .collect();
    let rpc_endpoints_csv = if rpc_endpoints.is_empty() {
        None
    } else {
        Some(rpc_endpoints.join(","))
    };

    // Build verified stock llama.cpp v1.0.0 CLI args.
    let mut cli_args = vec![
        "-m".to_string(),
        card.path.clone(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        "8080".to_string(),
        "-c".to_string(),
        effective_context.to_string(),
        "-ctk".to_string(),
        cfg.kv_cache_quant.clone(),
        "-ctv".to_string(),
        kv_v_quant.to_string(),
        "-b".to_string(),
        learned
            .map(|l| l.recommended_batch)
            .unwrap_or(cfg.batch_size)
            .to_string(),
        "-ub".to_string(),
        learned
            .filter(|_| !cfg.ubatch_size_auto_vulkan)
            .map(|l| l.recommended_ubatch.max(cfg.ubatch_size.min(512)))
            .unwrap_or(cfg.ubatch_size)
            .to_string(),
    ];

    if let Some(ref mmproj) = card.mmproj_path {
        cli_args.push("--mmproj".to_string());
        cli_args.push(mmproj.clone());
    }

    let master_vram_safe = allocations[master_idx].vram_safe_mb;
    let avg_layer_weight_mb = if profiles.is_empty() {
        0.0
    } else {
        profiles.iter().map(|p| p.total_weight_mb).sum::<f64>() / profiles.len() as f64
    };
    let avg_attn_weight_mb = if profiles.is_empty() {
        0.0
    } else {
        profiles.iter().map(|p| p.attention_weight_mb).sum::<f64>() / profiles.len() as f64
    };
    let avg_layer_cost_mb = if profiles.is_empty() {
        1.0
    } else {
        profiles
            .iter()
            .map(|p| p.total_weight_mb + if auto_nkvo { 0.0 } else { p.kv_cache_mb })
            .sum::<f64>()
            / profiles.len() as f64
    }
    .max(1.0);
    let low_vram_large_moe = master_vram_total > 0.0
        && master_vram_total <= 4300.0
        && card.arch_mode == ModelArchMode::MoE
        && card.expert_count >= 32
        && card.file_size_mb >= 9000.0;
    let master_local_gpus = &evaluated[master_idx].0.local_gpus;
    let has_discrete_gpu = master_local_gpus.iter().any(|g| g.is_discrete);
    let planned_master_layers = allocations[master_idx].layer_count;
    let avg_kv_mb = if profiles.is_empty() {
        0.0
    } else {
        total_kv_mb / profiles.len() as f64
    };
    let master_attn_unit_mb = if avg_attn_weight_mb > 0.0 {
        avg_attn_weight_mb.max(48.0)
    } else {
        (avg_layer_weight_mb * 0.25).max(48.0)
    };
    let full_attn_vram_need_mb = (planned_master_layers as f64)
        * (master_attn_unit_mb + if auto_nkvo { 0.0 } else { avg_kv_mb })
        + 600.0;
    let best_dgpu_free_budget_mb = master_local_gpus
        .iter()
        .filter(|g| g.is_discrete)
        .map(|g| {
            if g.free_mb > 0.0 {
                g.free_mb
            } else {
                g.total_mb * 0.85
            }
        })
        .fold(0.0_f64, f64::max);
    // When `-ot .ffn_.*_exps.=CPU` keeps all routed MoE experts in RAM and ALL Master
    // attention + KV fits cleanly inside dGPU VRAM (no PCIe layer ping-pong), offloading
    // the full attention stack delivers 1.38x (Vulkan) to 2.01x (CUDA) measured speedups
    // over CPU-only without the slow partial-offload regression.
    let all_master_attn_fits_in_dgpu = low_vram_large_moe
        && cfg.moe_cpu_offload
        && has_discrete_gpu
        && planned_master_layers > 0
        && best_dgpu_free_budget_mb >= full_attn_vram_need_mb;
    let dgpu_moe_assist = cfg.gpu_assist
        || all_master_attn_fits_in_dgpu
        || (cfg.moe_cpu_offload && has_discrete_gpu && !low_vram_large_moe);
    let auto_ngl = if all_master_attn_fits_in_dgpu {
        planned_master_layers
    } else if low_vram_large_moe && dgpu_moe_assist {
        let moe_layer_mb = if cfg.moe_cpu_offload && avg_attn_weight_mb > 0.0 {
            avg_attn_weight_mb.max(96.0)
        } else {
            avg_layer_weight_mb
        };
        if master_vram_safe > 0.0 && moe_layer_mb > 0.0 {
            ((master_vram_safe * 0.65) / moe_layer_mb)
                .floor()
                .clamp(1.0, 8.0) as u32
        } else {
            0
        }
    } else if low_vram_large_moe {
        0
    } else if master_vram_safe > 0.0 && avg_layer_weight_mb > 0.0 {
        (master_vram_safe / avg_layer_weight_mb).floor() as u32
    } else {
        0
    };
    let ngl = cfg
        .gpu_offload_layers
        .unwrap_or(auto_ngl)
        .min(card.block_count);
    let worker_allocated_layers: u32 = allocations.iter().skip(1).map(|a| a.layer_count).sum();
    let disk_streaming_available = lazy_engram_streamed
        && card.lazy_engram_mb > 0.0
        && evaluated.iter().all(|(node, _, _, _)| {
            node.disk_read_rnd_mbps
                .or(node.disk_read_seq_mbps)
                .is_some_and(|mbps| mbps.is_finite() && mbps > 0.0)
        });
    let disk_mbps = disk_streaming_available.then(|| {
        evaluated
            .iter()
            .filter_map(|(node, _, _, _)| node.disk_read_rnd_mbps.or(node.disk_read_seq_mbps))
            .fold(f64::INFINITY, f64::min)
    });

    // Device-tier CLI emission lives in `planner::tiers` (multi-tier GPU path +
    // legacy RPC-endpoint path). The context is pure read-only plan state; the
    // function appends flags to `cli_args` in the historical order.
    let device_tier = tiers::emit_device_tier_cli(
        tiers::DeviceTierCliCtx {
            card,
            cfg,
            evaluated: &evaluated,
            profiles: &profiles,
            learned,
            lazy_stream: disk_streaming_available,
            disk_mbps,
            allocations: &allocations,
            ordered_indices: &ordered_indices,
            worker_indices: &worker_indices,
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
            rpc_endpoints_csv: rpc_endpoints_csv.clone(),
            tensor_split_csv: &tensor_split_csv,
            tensor_split: &tensor_split,
        },
        &mut cli_args,
    );
    let tier_allocations = device_tier.tier_allocations;
    let device_list_arg = device_tier.device_list_arg;
    let rpc_endpoints_csv = device_tier.rpc_endpoints_csv;

    // Tuning/performance flag emission lives in `planner::tuning` (ub clamps, threads,
    // KV-unified, cache/load-mode, strata MoE/MTP, speculative, LoRA, ngram-mod).
    // The context is read-only plan state; the function appends flags to `cli_args`
    // in the historical order and returns the effective thread count for the engine
    // fingerprint below.
    let (effective_threads, effective_batch, effective_ubatch) = tuning::emit_tuning_cli(
        tuning::TuningCliCtx {
            card,
            cfg,
            master_big_cores: evaluated[master_idx].0.big_cores,
            device_list_arg: device_list_arg.as_deref(),
            rpc_endpoints_csv: rpc_endpoints_csv.as_deref(),
            kv_v_quant,
            auto_nkvo,
            use_no_mmap,
            lazy_mode_effective: lazy_mode_effective.clone(),
            effective_context,
            master_vram_total,
            master_vram_safe,
            avg_layer_weight_mb,
            full_attn_vram_need_mb,
            best_dgpu_free_budget_mb,
            master_local_gpus,
        },
        &mut cli_args,
    );

    let model_fingerprint = compute_model_fingerprint(card);
    let engine_fingerprint = short_sha256_hex(&format!(
        "{}|{}:{}|{}|{}|{:?}|{:?}|{}|{}|{}",
        effective_context,
        cfg.kv_cache_quant,
        kv_v_quant,
        cfg.flash_attn,
        cfg.moe_cpu_offload,
        cfg.gpu_offload_layers,
        effective_threads,
        effective_batch,
        effective_ubatch,
        use_no_mmap
    ));
    let topology_fingerprint = short_sha256_hex(
        &allocations
            .iter()
            .map(|a| {
                format!(
                    "{}:{}:{:?}..{:?}:{:.0}",
                    a.node_id,
                    a.pruned,
                    a.layer_start,
                    a.layer_end,
                    a.safe_cap_mb + a.vram_safe_mb
                )
            })
            .collect::<Vec<_>>()
            .join(";"),
    );

    let worker_overflow_mb: f64 = allocations
        .iter()
        .filter(|a| !a.is_master && !a.pruned && a.layer_count > 0)
        .map(|a| (a.alloc_mb - (a.safe_cap_mb + a.vram_safe_mb)).max(0.0))
        .sum();
    let master_overflow_mb: f64 = (allocations[master_idx].alloc_mb
        - (allocations[master_idx].safe_cap_mb + allocations[master_idx].vram_safe_mb))
        .max(0.0);
    // alloc_mb already includes each node's KV cache (weight + kv + pinned), so the
    // overflow above already accounts for KV. Per-node kv_cache_mb invariant checks
    // (below) remain the enforcement for KV ownership.
    let overflow_mb = (master_overflow_mb + worker_overflow_mb)
        .max((total_model_need_mb - total_safe_pool_mb).max(0.0));
    let mut fits_safely = !used_fallback_counts && overflow_mb <= 1.0;
    let mut does_not_fit_reason = if fits_safely {
        None
    } else {
        Some(format!(
            "Cluster safe pool ({:.0} MB) cannot fit {:.0} MB model within safe caps ({:.0} MB deficit)",
            total_safe_pool_mb, total_model_need_mb, overflow_mb
        ))
    };

    let worker_endpoints: Vec<String> = allocations
        .iter()
        .filter(|a| !a.is_master && !a.pruned && a.layer_count > 0)
        .filter_map(|a| a.rpc_addr.clone())
        .collect();

    let mut plan = ClusterPlanOutput {
        total_safe_pool_mb,
        total_model_need_mb,
        effective_context,
        kv_cache_total_mb: total_kv_mb,
        kv_per_layer_mb: profiles.iter().map(|p| p.kv_cache_mb).sum::<f64>()
            / profiles.len().max(1) as f64,
        layer_weight_mb,
        estimated_handoff_ms,
        use_no_mmap,
        mmap_streaming: !use_no_mmap,
        auto_nkvo,
        master_mmproj_path: card.mmproj_path.clone(),
        tensor_split,
        tensor_split_csv,
        rpc_endpoints_csv,
        device_list_arg,
        tier_allocations,
        fits_safely,
        does_not_fit_reason: does_not_fit_reason.clone(),
        overflow_mb: overflow_mb.round(),
        degraded_fallback: false,
        degraded_reason: None,
        model_fingerprint,
        engine_fingerprint,
        topology_fingerprint,
        worker_endpoints,
        invariant_errors: Vec::new(),
        estimated_cluster_tok_per_sec,
        lazy_engram_mb: card.lazy_engram_mb,
        nodes: allocations,
        cli_args,
        plan_explanation: String::new(),
    };
    let engram_note = if lazy_engram_streamed {
        format!(
            " NVMe lazy engram active (-lm mmap -lzm {}, {:.1} GB streamed on demand).",
            lazy_mode_effective.as_deref().unwrap_or("on"),
            card.lazy_engram_mb / 1024.0
        )
    } else {
        String::new()
    };
    let standby_note = if auto_pruned_for_speed {
        " Auto-pruned slow RPC workers because Master fast tier fits solo; switch to ReplicaPool for parallel multi-client throughput."
    } else if cfg.execution_topology == ExecutionTopology::ReplicaPool {
        " ReplicaPool active: run independent parallel model replicas across qualifying nodes."
    } else {
        ""
    };
    if let Err(errors) = validate_plan_invariants(&plan, card.block_count) {
        fits_safely = false;
        if does_not_fit_reason.is_none() {
            does_not_fit_reason = Some(errors.join("; "));
        }
        plan.fits_safely = fits_safely;
        plan.does_not_fit_reason = does_not_fit_reason;
        plan.invariant_errors = errors;
    }
    let fit_verdict = if plan.degraded_fallback {
        "Degraded Fallback"
    } else if !plan.fits_safely || !plan.invariant_errors.is_empty() {
        "Does Not Fit"
    } else if plan.use_no_mmap {
        "Fast"
    } else if plan.total_safe_pool_mb >= plan.total_model_need_mb * 0.99 {
        "Best Fit"
    } else {
        "Streaming"
    };
    plan.plan_explanation = format!(
        "Safe pool {:.0} MB for {:.0} MB model need; effective context {} tokens; fit verdict {}; overflow {:.0} MB; est {:.2} tok/s; degraded fallback: {}.{engram_note}{standby_note}",
        plan.total_safe_pool_mb,
        plan.total_model_need_mb,
        plan.effective_context,
        fit_verdict,
        plan.overflow_mb,
        plan.estimated_cluster_tok_per_sec,
        plan.degraded_reason.as_deref().unwrap_or("none"),
    );
    plan
}

#[cfg(test)]
mod tests;
