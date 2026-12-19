//! Placement invariant validation (zero-OOM caps, exact layer coverage, RPC
//! endpoint uniqueness) and model/node compatibility reporting (blockers vs
//! warnings) for the cluster plan.

use super::config::ModelLoadConfig;
use super::flags::validate_stock_llama_cpp_flags;
use super::{ClusterPlanOutput, LiveNodeInput, ThermalState};
use crate::gguf::{GgufModelCard, ModelArchMode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilitySeverity {
    Blocker,
    Warning,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityIssue {
    pub code: String,
    pub severity: CompatibilitySeverity,
    pub title: String,
    pub detail: String,
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub blockers: Vec<CompatibilityIssue>,
    pub warnings: Vec<CompatibilityIssue>,
    pub checked_at_ms: u64,
}

/// Verifies placement safety invariants across active spans, caps, RPC readiness, and CLI args.
pub fn validate_plan_invariants(
    plan: &ClusterPlanOutput,
    total_layers: u32,
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    if total_layers == 0 {
        errors.push("Model must declare at least 1 layer".to_string());
        return Err(errors);
    }
    if let Err(err) = validate_stock_llama_cpp_flags(&plan.cli_args) {
        errors.push(err);
    }

    let mut covered = vec![0u8; total_layers as usize];
    let mut active_endpoints = std::collections::HashSet::new();

    for node in &plan.nodes {
        if node.layer_count == 0 {
            if node.layer_start.is_some() || node.layer_end.is_some() {
                errors.push(format!(
                    "Node {} has layer_count=0 but non-empty layer span",
                    node.node_id
                ));
            }
            continue;
        }
        if node.pruned {
            errors.push(format!(
                "Pruned node {} cannot hold {} layers",
                node.node_id, node.layer_count
            ));
        }
        if !node.is_master {
            if !node.native_rpc_ready {
                errors.push(format!(
                    "Worker {} assigned layers without native_rpc_ready",
                    node.node_id
                ));
            }
            let cap = node.safe_cap_mb + node.vram_safe_mb;
            if node.alloc_mb > cap + 1.0 {
                errors.push(format!(
                    "Worker {} exceeds safe cap ({:.1} MB > {:.1} MB)",
                    node.node_id, node.alloc_mb, cap
                ));
            }
            // KV cache is per-layer and charged to the owning node; it must never
            // over-commit the node's fast-tier pool, even when weights stream via mmap.
            if node.kv_cache_mb > cap + 1.0 {
                errors.push(format!(
                    "Worker {} KV cache exceeds fast-tier pool ({:.1} MB > {:.1} MB)",
                    node.node_id, node.kv_cache_mb, cap
                ));
            }
            if let Some(ref ep) = node.rpc_addr {
                if !active_endpoints.insert(ep.clone()) {
                    errors.push(format!("Duplicate active worker RPC endpoint {}", ep));
                }
            }
        } else {
            let cap = node.safe_cap_mb + node.vram_safe_mb;
            if plan.fits_safely && node.alloc_mb > cap + 1.0 {
                errors.push(format!(
                    "Master {} exceeds safe cap ({:.1} MB > {:.1} MB)",
                    node.node_id, node.alloc_mb, cap
                ));
            }
            // KV cache is per-layer and charged to the owning node; it must never
            // over-commit the node's fast-tier pool, even when weights stream via mmap.
            if node.kv_cache_mb > cap + 1.0 {
                errors.push(format!(
                    "Master {} KV cache exceeds fast-tier pool ({:.1} MB > {:.1} MB)",
                    node.node_id, node.kv_cache_mb, cap
                ));
            }
        }

        match (node.layer_start, node.layer_end) {
            (Some(start), Some(end))
                if end >= start && (end - start + 1) == node.layer_count && end < total_layers =>
            {
                for layer in start..=end {
                    covered[layer as usize] = covered[layer as usize].saturating_add(1);
                }
            }
            _ => {
                errors.push(format!(
                    "Invalid contiguous layer span on {} ({:?}..{:?}, count={})",
                    node.node_id, node.layer_start, node.layer_end, node.layer_count
                ));
            }
        }
    }

    for (layer, &count) in covered.iter().enumerate() {
        if count != 1 {
            errors.push(format!(
                "Layer {} coverage count is {} (expected 1)",
                layer, count
            ));
            break;
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn validate_model_node_compatibility(
    card: &GgufModelCard,
    nodes: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
    plan: &ClusterPlanOutput,
    mmproj_missing: bool,
) -> CompatibilityReport {
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();

    if card.block_count == 0 {
        blockers.push(CompatibilityIssue {
            code: "INVALID_LAYER_COUNT".to_string(),
            severity: CompatibilitySeverity::Blocker,
            title: "Invalid model layer count".to_string(),
            detail: format!(
                "Model \"{}\" declares 0 layers; at least 1 transformer layer is required.",
                card.name
            ),
            node_id: None,
        });
    }
    if cfg.context_length == 0 {
        blockers.push(CompatibilityIssue {
            code: "INVALID_CONTEXT".to_string(),
            severity: CompatibilitySeverity::Blocker,
            title: "Invalid context window".to_string(),
            detail: "Requested context length must be greater than 0.".to_string(),
            node_id: None,
        });
    }
    if mmproj_missing {
        blockers.push(CompatibilityIssue {
            code: "MMPROJ_NOT_FOUND".to_string(),
            severity: CompatibilitySeverity::Blocker,
            title: "Missing multimodal projector file".to_string(),
            detail: format!(
                "Configured mmproj file \"{}\" does not exist on disk.",
                card.mmproj_path.as_deref().unwrap_or("")
            ),
            node_id: Some("master-host".to_string()),
        });
    }
    if card.quant_label.to_ascii_uppercase().starts_with("TQ") && cfg.flash_attn {
        blockers.push(CompatibilityIssue {
            code: "TERNARY_FLASH_ATTN".to_string(),
            severity: CompatibilitySeverity::Blocker,
            title: "Ternary quant incompatible with FlashAttention".to_string(),
            detail: format!(
                "Quantization {} cannot run with FlashAttention enabled (-fa on). Disable FlashAttention before loading.",
                card.quant_label
            ),
            node_id: Some("master-host".to_string()),
        });
    }

    let master_vram_total = nodes
        .iter()
        .find(|n| n.is_master)
        .map(|n| n.vram_total_mb)
        .unwrap_or(0.0);
    let gpu_offload_requested = cfg.gpu_offload_layers.unwrap_or(1) > 0;
    if card.arch_mode == ModelArchMode::MoE
        && master_vram_total > 0.0
        && master_vram_total <= 4300.0
        && !cfg.moe_cpu_offload
        && gpu_offload_requested
        && card.expert_count >= 32
        && card.file_size_mb >= 9000.0
    {
        blockers.push(CompatibilityIssue {
            code: "LEGACY_VULKAN_MOE_OFFLOAD".to_string(),
            severity: CompatibilitySeverity::Blocker,
            title: "4 GB GPU requires MoE expert CPU offload".to_string(),
            detail: format!(
                "Large MoE ({:.0} MB, {} experts) on <=4 GB VRAM without moeCpuOffload risks Vulkan allocation failure.",
                card.file_size_mb, card.expert_count
            ),
            node_id: Some("master-host".to_string()),
        });
    }
    if !plan.invariant_errors.is_empty() {
        blockers.push(CompatibilityIssue {
            code: "INVARIANT_VIOLATION".to_string(),
            severity: CompatibilitySeverity::Blocker,
            title: "Placement safety invariant failed".to_string(),
            detail: plan.invariant_errors.join("; "),
            node_id: None,
        });
    }

    for node in nodes.iter().filter(|n| !n.is_master) {
        if !node.native_rpc_ready {
            warnings.push(CompatibilityIssue {
                code: "WORKERS_NOT_NATIVE_READY".to_string(),
                severity: CompatibilitySeverity::Warning,
                title: "Handshake-only worker skipped for compute".to_string(),
                detail: format!(
                    "{} verified TCP/HMAC handshake but lacks native ggml RPC opcode support.",
                    node.label
                ),
                node_id: Some(node.node_id.clone()),
            });
        }
        if !node.bandwidth_measured {
            warnings.push(CompatibilityIssue {
                code: "ESTIMATED_LINK_BANDWIDTH".to_string(),
                severity: CompatibilitySeverity::Warning,
                title: "Estimated link bandwidth in use".to_string(),
                detail: format!(
                    "{} link throughput ({:.0} Mbps) is estimated from transport rather than live BWPR echo.",
                    node.label, node.bandwidth_mbps
                ),
                node_id: Some(node.node_id.clone()),
            });
        }
    }
    for alloc in &plan.nodes {
        if alloc.thermal_state != ThermalState::Cool {
            warnings.push(CompatibilityIssue {
                code: "THERMAL_THROTTLE_ACTIVE".to_string(),
                severity: CompatibilitySeverity::Warning,
                title: "Thermal throttling active".to_string(),
                detail: format!(
                    "{} is in {:?} thermal state.",
                    alloc.label, alloc.thermal_state
                ),
                node_id: Some(alloc.node_id.clone()),
            });
        }
    }

    let checked_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    CompatibilityReport {
        compatible: blockers.is_empty(),
        blockers,
        warnings,
        checked_at_ms,
    }
}
