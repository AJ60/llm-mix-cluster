//! Layer-placement math: activation/link costs, node scoring, worker chain
//! ordering, and the exact 1D dynamic-programming contiguous partition solver
//! (Halda/EdgeShard-style) with capability-share regularization.

use super::{LiveNodeInput, NodeOs, ThermalState};
use crate::gguf::GgufModelCard;

pub(super) fn activation_transfer_mb(card: &GgufModelCard) -> f64 {
    card.embedding_length as f64 * 2.0 / (1024.0 * 1024.0)
}

pub(super) fn link_cost(a: &LiveNodeInput, b: &LiveNodeInput, activation_mb: f64) -> f64 {
    let bandwidth = a.bandwidth_mbps.min(b.bandwidth_mbps).max(1.0);
    let transfer_ms = activation_mb * 8.0 * 1000.0 / bandwidth;
    let rtt = (a.rtt_p95_ms + b.rtt_p95_ms) * 0.5;
    let loss = (a.pkt_loss_pct + b.pkt_loss_pct) * 0.5;
    transfer_ms + rtt * 2.0 + loss * 20.0
}

pub(super) fn node_score(
    node: &LiveNodeInput,
    remaining_cap_mb: f64,
    ema_mult: f64,
    master_link_cost_ms: f64,
) -> f64 {
    let memory = remaining_cap_mb.max(1.0).powf(0.65);
    let memory_bandwidth = node.mem_bw_gbps.max(10.0).sqrt();
    let compute =
        node.compute_tflops.max(0.1).powf(0.30) * (node.big_cores.max(1) as f64).powf(0.15);
    let load_penalty = (1.0
        - node.cpu_usage_pct.clamp(0.0, 100.0) / 100.0 * 0.25
        - node.gpu_usage_pct.clamp(0.0, 100.0) / 100.0 * 0.25)
        .max(0.5);
    let thermal_factor = if node.temp_c >= 50.0 {
        0.20
    } else if node.temp_c >= 45.0 {
        0.60
    } else if node.temp_c >= 40.0 {
        0.85
    } else {
        1.0
    };
    let link_factor = 1.0 / (1.0 + master_link_cost_ms / 10.0);
    memory
        * memory_bandwidth
        * compute
        * ema_mult.max(0.25)
        * load_penalty
        * thermal_factor
        * link_factor
}

pub(super) fn ordered_worker_chain(
    master: &LiveNodeInput,
    workers: &[usize],
    evaluated: &[(&LiveNodeInput, f64, f64, ThermalState)],
    activation_mb: f64,
) -> Vec<usize> {
    let mut chain: Vec<usize> = Vec::with_capacity(workers.len());
    for &idx in workers {
        let node = evaluated[idx].0;
        let mut best_position = 0usize;
        let mut best_cost = f64::MAX;
        for position in 0..=chain.len() {
            let previous = if position == 0 {
                master
            } else {
                evaluated[chain[position - 1]].0
            };
            let next = if position == chain.len() {
                master
            } else {
                evaluated[chain[position]].0
            };
            let delta = link_cost(previous, node, activation_mb)
                + link_cost(node, next, activation_mb)
                - link_cost(previous, next, activation_mb);
            if delta < best_cost
                || (delta == best_cost
                    && best_position < chain.len()
                    && node.node_id < evaluated[chain[best_position]].0.node_id)
            {
                best_cost = delta;
                best_position = position;
            }
        }
        chain.insert(best_position, idx);
    }
    chain
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuantCostClass {
    KleidiAiAccelerated,
    GenericNeon,
}

pub(super) fn quant_cost_class(quant_label: &str) -> QuantCostClass {
    let q = quant_label.to_ascii_uppercase();
    if q.starts_with("Q4_0")
        || q.starts_with("Q8_0")
        || q.starts_with("F32")
        || q.starts_with("F16")
    {
        QuantCostClass::KleidiAiAccelerated
    } else {
        // Includes Q4_K, Q2_0, IQ*, Q3_K, and TQ* until device measurements justify
        // finer-grained costs. Do not infer i8mm/AVX2 support that is not in the DTO.
        QuantCostClass::GenericNeon
    }
}

pub(super) fn base_node_eta(node: &LiveNodeInput, quant_label: &str) -> f64 {
    if node.is_master && (node.vram_total_mb > 0.0 || node.local_gpus.iter().any(|g| g.is_discrete))
    {
        0.65
    } else if node.os == NodeOs::Android {
        if node.compute_tflops >= 1.0
            && quant_cost_class(quant_label) == QuantCostClass::KleidiAiAccelerated
        {
            0.30
        } else {
            0.12
        }
    } else {
        0.35
    }
}

/// Effective bandwidth (GB/s) and fixed remote handoff RTT/transfer latency (ms) for a node stage.
pub(super) fn node_stage_params(
    node: &LiveNodeInput,
    thermal_state: ThermalState,
    quant_label: &str,
    hidden_dim: f64,
    learned: Option<&crate::history::LearnedProfile>,
) -> (f64, f64) {
    let eta_base = base_node_eta(node, quant_label);
    let ema_mult = learned
        .and_then(|l| l.node_efficiency.get(&node.node_id).copied())
        .unwrap_or(1.0)
        .clamp(0.25, 2.0);
    let eta_i = (eta_base * ema_mult).clamp(0.05, 1.8);
    let tau_i = match thermal_state {
        ThermalState::Cool => 1.0,
        ThermalState::Warn => 0.85,
        ThermalState::Shed25 => 0.50,
        ThermalState::EmergencyOffload => 0.05,
    };
    let eff_bw_gbps = (node.mem_bw_gbps.max(10.0) * eta_i * tau_i).max(0.5);
    let remote_fixed_ms = if node.is_master {
        0.0
    } else {
        3.0 * node.rtt_p95_ms.max(0.1)
            + (2.0 * hidden_dim * 4.0 * 8.0) / (node.bandwidth_mbps.max(1.0) * 1000.0)
            + node.pkt_loss_pct.max(0.0) * 20.0
    };
    (eff_bw_gbps, remote_fixed_ms)
}

pub(super) struct PartitionNodeSpec {
    pub(super) pinned: f64,
    pub(super) cap: f64,
    pub(super) target_layers: u32,
    pub(super) eff_bw_gbps: f64,
    pub(super) remote_fixed_ms: f64,
}

/// Halda/EdgeShard-style exact 1D Dynamic Programming solver for non-uniform contiguous layer placement.
///
/// Minimizes predicted sequential token latency (stage byte bandwidth + per-hop RPC RTT/transfer)
/// with capability-share regularization under exact `prefix_cost(end) - prefix_cost(start) + pinned <= cap`,
/// automatically assigning `0` layers to high-RTT/slow nodes whenever faster nodes can absorb the slack.
pub(super) fn solve_optimal_contiguous_partition(
    layer_costs: &[f64],
    nodes: &[PartitionNodeSpec],
    allow_worker_prune: bool,
    min_first: u32,
) -> Option<Vec<u32>> {
    let n = nodes.len();
    let total = layer_costs.len();
    if n == 0 {
        return if total == 0 { Some(Vec::new()) } else { None };
    }
    let mut prefix = vec![0.0f64; total + 1];
    for k in 0..total {
        prefix[k + 1] = prefix[k] + layer_costs[k];
    }
    if nodes[0].target_layers == total as u32 && nodes.iter().skip(1).all(|s| s.target_layers == 0)
    {
        if prefix[total] + nodes[0].pinned <= nodes[0].cap + 1e-6 {
            return Some(nodes.iter().map(|s| s.target_layers).collect());
        }
        return None;
    }

    let total_layer_mb = prefix[total].max(1.0);
    let inf = f64::INFINITY;
    let mut dp = vec![vec![inf; total + 1]; n + 1];
    let mut choice = vec![vec![0usize; total + 1]; n + 1];
    dp[0][0] = 0.0;
    for (i, spec) in nodes.iter().enumerate() {
        let bw = spec.eff_bw_gbps.max(0.5);
        let target_layers = spec.target_layers as f64;
        let usable_cap = (spec.cap - spec.pinned).max(0.0);
        let desired_mb = ((target_layers / total.max(1) as f64) * total_layer_mb).min(usable_cap);
        let edge_ms = if i > 0 { spec.remote_fixed_ms } else { 0.0 };
        let high_rtt_worker = i > 0 && allow_worker_prune && edge_ms >= 120.0;
        let balance_weight = if allow_worker_prune { 0.35 } else { 2.5 };
        for b in 0..=total {
            if !dp[i][b].is_finite() {
                continue;
            }
            let min_end = if i == 0 {
                b.saturating_add(min_first as usize)
            } else {
                b
            };
            if min_end > total {
                continue;
            }
            for e in min_end..=total {
                let slice_mb = prefix[e] - prefix[b];
                if slice_mb + spec.pinned > spec.cap + 1e-6 {
                    break;
                }
                let compute_ms = ((slice_mb / 1024.0) / bw) * 1000.0;
                let hop_ms = if i > 0 && e > b { edge_ms } else { 0.0 };
                let dev_cost = if high_rtt_worker && e == b {
                    // Drop slow high-RTT remote nodes cleanly when faster nodes can absorb them.
                    0.0
                } else if i > 0 && e == b && target_layers > 0.0 {
                    // Keep active low-RTT workers participating instead of collapsing to 0 layers.
                    ((desired_mb / 1024.0) / bw) * 1000.0 * 2.5
                } else {
                    (((slice_mb - desired_mb).abs() / 1024.0) / bw) * 1000.0 * balance_weight
                };
                let candidate = dp[i][b] + compute_ms + hop_ms + dev_cost;
                if candidate < dp[i + 1][e] {
                    dp[i + 1][e] = candidate;
                    choice[i + 1][e] = b;
                }
            }
        }
    }
    if !dp[n][total].is_finite() {
        return None;
    }
    let mut counts = vec![0u32; n];
    let mut end = total;
    for i in (0..n).rev() {
        let start = choice[i + 1][end];
        counts[i] = (end - start) as u32;
        end = start;
    }
    Some(counts)
}

/// Last-resort placement when the whole model cannot fit even at minimum context:
/// fill workers from the tail of the layer sequence up to their exact caps, then give
/// the remaining prefix to the master (which can stream weights via mmap).
pub(super) fn fallback_counts(layer_costs: &[f64], pinned: &[f64], caps: &[f64]) -> Vec<u32> {
    let n = caps.len();
    let total = layer_costs.len();
    let mut counts = vec![0u32; n];
    if n == 0 {
        return counts;
    }
    let mut end = total;
    for pos in (1..n).rev() {
        let mut start = end;
        let mut cost = pinned[pos];
        while start > 0 {
            let next = layer_costs[start - 1];
            if cost + next > caps[pos] + 1e-6 {
                break;
            }
            cost += next;
            start -= 1;
        }
        counts[pos] = (end - start) as u32;
        end = start;
    }
    counts[0] = end as u32;
    if counts[0] == 0 && total > 0 {
        for pos in 1..n {
            if counts[pos] > 0 {
                counts[pos] -= 1;
                counts[0] = 1;
                break;
            }
        }
    }
    counts
}
