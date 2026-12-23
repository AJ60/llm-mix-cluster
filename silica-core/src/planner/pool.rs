//! Pool assessment: live-node filtering, per-node safe-cap evaluation, the
//! fast-tier memory pool, the first-pass context selection, and the pruning
//! loop that decides which workers actually receive layers. Pure code motion
//! from `compute_cluster_plan` (planner decomposition increment 2): the block
//! is self-contained over `nodes_input` / `card` / `cfg`, and everything it
//! produces that the downstream stages still need is returned in
//! [`PoolAssessment`]. The first-pass context, KV totals, and `fast_tier_fits`
//! only feed the pruning decision, so they stay local to this module.

use super::config::ModelLoadConfig;
// Use the root re-export (`pub use caps::compute_safe_caps`) so the re-export
// stays referenced; pool assessment is its only non-test consumer now.
use super::{
    compute_safe_caps, LinkTransport, LiveNodeInput, NodeOs, PlannedNodeAllocation, ThermalState,
};
use crate::gguf::{GgufModelCard, LayerFootprint};

/// Everything the pool-assessment block produces that the downstream planner
/// stages still consume. `evaluated` borrows the input node slice (the caller's
/// `nodes_input` outlives the plan), so the struct carries that lifetime; the
/// remaining fields are owned. `fast_tier_pool_mb` / `fast_tier_fits` / the
/// first-pass context are deliberately NOT returned — they only drive the
/// pruning decision computed here.
pub(super) struct PoolAssessment<'a> {
    pub(super) evaluated: Vec<(&'a LiveNodeInput, f64, f64, ThermalState)>,
    pub(super) master_vram_total: f64,
    pub(super) active_indices: Vec<usize>,
    pub(super) allocations: Vec<PlannedNodeAllocation>,
    pub(super) effective_pinned_overhead_mb: f64,
    /// First-pass model need (pre-pruning context). The targeting stage reads
    /// this value; the post-pruning DP section recomputes its own later.
    pub(super) total_model_need_mb: f64,
    pub(super) lazy_mode_effective: Option<String>,
    pub(super) lazy_engram_streamed: bool,
    pub(super) use_no_mmap: bool,
    pub(super) base_context: u32,
    pub(super) requested_context: u32,
}

/// Filters to live nodes, sizes each against its safe caps, computes the
/// fast-tier pool, picks a first-pass context, and runs the pruning loop that
/// builds the initial per-node allocations.
pub(super) fn assess_pool<'a>(
    nodes_input: &'a [LiveNodeInput],
    card: &GgufModelCard,
    cfg: &ModelLoadConfig,
) -> PoolAssessment<'a> {
    // Only consider Master + verified ONLINE workers with active heartbeat (<30s TTL).
    let live_nodes: Vec<&LiveNodeInput> = nodes_input
        .iter()
        .filter(|n| n.is_master || (n.handshake_verified && n.heartbeat_age_s < 30))
        .collect();

    let master_vram_total = live_nodes
        .iter()
        .find(|n| n.is_master)
        .map(|n| n.vram_total_mb)
        .unwrap_or(0.0);

    let mut evaluated: Vec<(&LiveNodeInput, f64, f64, ThermalState)> = live_nodes
        .iter()
        .map(|n| {
            let (ram_cap, vram_cap, tstate) = compute_safe_caps(n);
            (*n, ram_cap, vram_cap, tstate)
        })
        .collect();

    evaluated.sort_by_key(|(n, _, _, _)| if n.is_master { 0 } else { 1 });

    let fast_tier_pool_mb: f64 = evaluated
        .iter()
        .filter(|(n, _, _, t)| {
            *t != ThermalState::EmergencyOffload
                && (n.is_master
                    || matches!(
                        n.transport,
                        LinkTransport::Thunderbolt4
                            | LinkTransport::Ethernet10G
                            | LinkTransport::Ethernet25G
                            | LinkTransport::Ethernet1G
                            | LinkTransport::UsbC32
                            | LinkTransport::UsbC
                            | LinkTransport::UsbRndis
                    )
                    || (n.transport == LinkTransport::Wifi5G
                        && n.rtt_p95_ms <= 40.0
                        && n.pkt_loss_pct <= 1.5))
        })
        .map(|(_, ram, vram, _)| ram + vram)
        .sum();

    let layer_weight_mb: f64 = card
        .per_layer_profiles
        .iter()
        .map(|l| l.total_weight_mb)
        .sum();
    let base_context = card.profiled_context.max(4096);
    let requested_context = cfg
        .context_length
        .max(4096)
        .min(card.context_length.max(4096));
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
    let kv_per_context_mb = card
        .per_layer_profiles
        .iter()
        .map(|l| l.kv_cache_mb * asym_kv_ratio)
        .sum::<f64>()
        / base_context as f64;
    let use_no_mmap = cfg.force_no_mmap.unwrap_or(false);
    let requested_lazy = cfg
        .lazy_mode
        .as_deref()
        .map(|m| m.trim().to_ascii_lowercase());
    let lazy_mode_effective: Option<String> = if use_no_mmap {
        None
    } else {
        match requested_lazy.as_deref() {
            Some("on") | Some("auto") | Some("off") => requested_lazy.clone(),
            _ if card.lazy_engram_mb > 0.0 => Some("on".to_string()),
            _ => None,
        }
    };
    let lazy_engram_streamed = card.lazy_engram_mb > 0.0
        && matches!(lazy_mode_effective.as_deref(), Some("on") | Some("auto"))
        && (lazy_mode_effective.as_deref() != Some("auto") || card.lazy_engram_mb > 4096.0);
    let effective_pinned_overhead_mb = card.master_pinned_overhead_mb
        + if card.lazy_engram_mb > 0.0 && !lazy_engram_streamed {
            card.lazy_engram_mb
        } else {
            0.0
        };

    let available_for_kv =
        (fast_tier_pool_mb - effective_pinned_overhead_mb - layer_weight_mb).max(0.0) * 0.50;
    let max_context_by_memory = (available_for_kv / kv_per_context_mb.max(1e-6)).floor() as u32;
    let effective_context = [4096u32, 8192, 16384, 32768, 65536, 131072, 262144]
        .iter()
        .rev()
        .copied()
        .find(|&c| c <= requested_context && c <= max_context_by_memory.max(4096))
        .unwrap_or(4096);
    let kv_scale = (effective_context as f64 / base_context as f64) * asym_kv_ratio;
    let profiles: Vec<LayerFootprint> = card
        .per_layer_profiles
        .iter()
        .map(|profile| LayerFootprint {
            kv_cache_mb: profile.kv_cache_mb * kv_scale,
            ..profile.clone()
        })
        .collect();

    let total_layer_weights_mb: f64 = profiles.iter().map(|l| l.total_weight_mb).sum();
    let total_kv_mb: f64 = profiles.iter().map(|l| l.kv_cache_mb).sum();
    let total_model_need_mb = effective_pinned_overhead_mb + total_layer_weights_mb + total_kv_mb;
    let fast_tier_fits = fast_tier_pool_mb >= total_model_need_mb * 1.05;

    let mut active_indices = Vec::new();
    let mut allocations: Vec<PlannedNodeAllocation> = Vec::with_capacity(evaluated.len());

    for (idx, (node, safe_cap_mb, vram_safe_mb, thermal_state)) in evaluated.iter().enumerate() {
        let mut pruned = false;
        let mut prune_reason = None;

        if !node.is_master {
            if node.os == NodeOs::WebGPU {
                pruned = true;
                prune_reason =
                    Some("Browser WebGPU worker cannot serve llama.cpp RPC layers".to_string());
            } else if !node.native_rpc_ready {
                pruned = true;
                prune_reason = Some(
                    "Handshake-only listener — native ggml RPC opcode dispatch unavailable; 0 layers assigned"
                        .to_string(),
                );
            } else if node.heartbeat_age_s >= 25 {
                pruned = true;
                prune_reason = Some(format!(
                    "Worker reconnecting (heartbeat {}s old) — excluded from RPC until fresh",
                    node.heartbeat_age_s
                ));
            } else if *thermal_state == ThermalState::EmergencyOffload
                || (*safe_cap_mb + *vram_safe_mb) < 256.0
            {
                pruned = true;
                prune_reason = Some("Thermal offload or insufficient safe RAM cap".to_string());
            } else if fast_tier_fits
                && cfg.manual_tensor_split.is_none()
                && (node.os == NodeOs::EdgeArm
                    || matches!(node.transport, LinkTransport::Wifi24G)
                    || ((node.transport == LinkTransport::WifiLan
                        || node.transport == LinkTransport::Wifi5G)
                        && (node.rtt_p95_ms > 40.0 || node.pkt_loss_pct > 1.5)))
            {
                pruned = true;
                prune_reason = Some(format!(
                    "Pruned slow/lossy link (p95 {:.1}ms, loss {:.1}%) — Master+Wired/5GHz already fits model",
                    node.rtt_p95_ms, node.pkt_loss_pct
                ));
            }
        }

        if !pruned {
            active_indices.push(idx);
        }

        allocations.push(PlannedNodeAllocation {
            node_id: node.node_id.clone(),
            label: node.label.clone(),
            is_master: node.is_master,
            ip: node.ip.clone(),
            rpc_addr: if node.is_master {
                None
            } else {
                Some(format!(
                    "{}:{}",
                    node.ip,
                    node.ggml_rpc_port.unwrap_or(node.rpc_port)
                ))
            },
            transport: node.transport,
            safe_cap_mb: *safe_cap_mb,
            vram_safe_mb: *vram_safe_mb,
            alloc_mb: 0.0,
            kv_cache_mb: 0.0,
            layer_start: None,
            layer_end: None,
            layer_count: 0,
            tensor_split_pct: 0.0,
            thermal_state: *thermal_state,
            pruned,
            prune_reason,
            estimated_tok_per_sec: 0.0,
            placement_score: 0.0,
            handoff_count: 0,
            estimated_handoff_ms: 0.0,
            native_rpc_ready: node.native_rpc_ready,
            ram_boost_tier: node.ram_boost_tier.clone(),
            secondary_cpu_rpc_addr: node
                .secondary_cpu_rpc_port
                .filter(|&p| p > 0)
                .map(|p| format!("{}:{}", node.ip, p)),
            negotiated_protocol: node.negotiated_protocol.clone(),
            bandwidth_measured: node.bandwidth_measured || node.is_master,
            control_port: node.control_port,
            load_state: node.load_state.clone(),
        });
    }

    PoolAssessment {
        evaluated,
        master_vram_total,
        active_indices,
        allocations,
        effective_pinned_overhead_mb,
        total_model_need_mb,
        lazy_mode_effective,
        lazy_engram_streamed,
        use_no_mmap,
        base_context,
        requested_context,
    }
}
