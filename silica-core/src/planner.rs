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
pub use crate::memory_policy::{
    android_safe_ram_cap_mb, clamp_safe_ram_percent, desktop_safe_ram_cap_mb,
    effective_available_ram_mb, SAFE_RAM_PERCENT_DEFAULT,
};
use crate::speculative::{resolve_draft_spec_type, DraftSpecType, SpeculativeMode};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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
}

fn serialize_manual_tensor_split<S>(
    value: &Option<Vec<f64>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(parts) if !parts.is_empty() => serializer.serialize_str(
            &parts
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(","),
        ),
        _ => serializer.serialize_str(""),
    }
}

fn deserialize_manual_tensor_split<'de, D>(deserializer: D) -> Result<Option<Vec<f64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Split {
        List(Vec<f64>),
        Text(String),
    }
    let value = Option::<Split>::deserialize(deserializer)?;
    Ok(match value {
        Some(Split::List(list)) => Some(list),
        Some(Split::Text(text)) => {
            let parts: Vec<f64> = text
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter_map(|p| p.trim().parse::<f64>().ok())
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts)
            }
        }
        None => None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionTopology {
    #[default]
    Auto,
    SoloMaster,
    ShardedRpcLayer,
    ReplicaPool,
}

fn default_lora_scale() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LoraAdapterConfig {
    pub path: String,
    #[serde(default = "default_lora_scale")]
    pub scale: f32,
}

pub fn validate_lora_adapters_for_emission(adapters: &[LoraAdapterConfig]) -> Result<(), String> {
    for adapter in adapters {
        let path = adapter.path.trim();
        if path.is_empty() {
            return Err("LoRA adapter path must not be empty".to_string());
        }
        if !adapter.scale.is_finite() || adapter.scale <= 0.0 {
            return Err(format!(
                "LoRA adapter '{}' scale must be finite and greater than zero",
                path
            ));
        }
        if path.contains(',') {
            return Err(format!(
                "LoRA adapter path '{}' contains a comma, which llama.cpp cannot parse",
                path
            ));
        }
        if adapter.scale != 1.0 && path.contains(':') {
            return Err(format!(
                "Scaled LoRA path '{}' contains ':'; use scale 1.0 or a relative path without a drive letter",
                path
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelLoadConfig {
    pub windows_accelerator: String,
    pub linux_accelerator: String,
    pub windows_no_mmap: bool,
    pub linux_mlock: bool,
    pub linux_numa_interleave: bool,
    pub enable_context_shift: bool,
    pub mmproj_path: Option<String>,
    #[serde(default, alias = "binaryPath")]
    pub binary_path: Option<String>,
    #[serde(alias = "contextLength")]
    pub context_length: u32,
    #[serde(alias = "kvCacheQuant")]
    pub kv_cache_quant: String, // "f16" | "q8_0" | "q4_0"
    #[serde(alias = "gpuOffloadLayers")]
    pub gpu_offload_layers: Option<u32>,
    #[serde(
        default,
        serialize_with = "serialize_manual_tensor_split",
        deserialize_with = "deserialize_manual_tensor_split"
    )]
    pub manual_tensor_split: Option<Vec<f64>>,
    #[serde(alias = "moeCpuOffload")]
    pub moe_cpu_offload: bool,
    #[serde(default, alias = "gpuAssist")]
    pub gpu_assist: bool,
    #[serde(alias = "speculativeMode")]
    pub speculative_mode: SpeculativeMode,
    #[serde(alias = "draftModelPath")]
    pub draft_model_path: Option<String>,
    #[serde(default, alias = "draftSpecType")]
    pub draft_spec_type: Option<String>,
    #[serde(default, alias = "specNgramModNMatch")]
    pub spec_ngram_mod_n_match: Option<u32>,
    #[serde(alias = "draftMaxTokens")]
    pub draft_max_tokens: u32,
    #[serde(rename = "enableFlashAttn", alias = "flashAttn")]
    pub flash_attn: bool,
    #[serde(alias = "contBatching")]
    pub cont_batching: bool,
    #[serde(default, alias = "reasoningMode")]
    pub reasoning_mode: Option<String>, // "auto" | "off" | "on"
    #[serde(alias = "cacheReuse")]
    pub cache_reuse: u32,
    #[serde(alias = "kvUnified")]
    pub kv_unified: bool,
    #[serde(alias = "noKvOffload")]
    pub no_kv_offload: Option<bool>,
    #[serde(alias = "slotSavePath")]
    pub slot_save_path: Option<String>,
    #[serde(alias = "forceNoMmap")]
    pub force_no_mmap: Option<bool>,
    #[serde(alias = "threads")]
    pub threads: Option<u32>,
    #[serde(alias = "batchSize")]
    pub batch_size: u32,
    #[serde(alias = "ubatchSize")]
    pub ubatch_size: u32,
    #[serde(alias = "enableJinja")]
    pub enable_jinja: bool,
    #[serde(default, alias = "executionTopology")]
    pub execution_topology: ExecutionTopology,
    #[serde(default, alias = "routerMode")]
    pub router_mode: bool,
    #[serde(default, alias = "modelsDir")]
    pub models_dir: Option<String>,
    #[serde(default, alias = "lazyMode")]
    pub lazy_mode: Option<String>,
    #[serde(default, alias = "moeCacheMib")]
    pub moe_cache_mib: Option<u32>,
    #[serde(default, alias = "moeCacheCpuShare")]
    pub moe_cache_cpu_share: Option<f64>,
    #[serde(default, alias = "threadsBatch")]
    pub threads_batch: Option<u32>,
    #[serde(default, alias = "specStackNgramMod")]
    pub spec_stack_ngram_mod: bool,
    #[serde(default, alias = "specDraftPMin")]
    pub spec_draft_p_min: Option<f32>,
    #[serde(default, alias = "loraAdapters")]
    pub lora_adapters: Vec<LoraAdapterConfig>,
    #[serde(default, alias = "kvCacheQuantV")]
    pub kv_cache_quant_v: Option<String>,
}

impl ModelLoadConfig {
    /// Rust port of `createDefaultBackendTuningConfig` in src/domain/backendTuner.ts.
    pub fn for_card(card: &crate::gguf::GgufModelCard) -> Self {
        let mut cfg = Self::default();
        let native_ternary = card.quant_label.starts_with("TQ");
        let name_lower = card.name.to_ascii_lowercase();
        let path_lower = card.path.to_ascii_lowercase();
        let quant_upper = card.quant_label.to_ascii_uppercase();
        let is_q2_or_27b_class = quant_upper.starts_with("Q2")
            || quant_upper.starts_with("IQ2")
            || name_lower.contains("ternary")
            || name_lower.contains("bonsai")
            || name_lower.contains("27b")
            || path_lower.contains("q2_0")
            || path_lower.contains("27b");
        cfg.context_length = if card.lazy_engram_mb > 0.0
            && card.arch_mode == crate::gguf::ModelArchMode::MoE
        {
            card.context_length.clamp(2048, 8192)
        } else if card.arch_mode == crate::gguf::ModelArchMode::Ternary
            || is_q2_or_27b_class
            || (card.arch_mode == crate::gguf::ModelArchMode::MoE && card.file_size_mb >= 9000.0)
            || card.estimated_params_b >= 20.0
        {
            card.context_length.clamp(2048, 4096)
        } else {
            card.context_length.clamp(2048, 8192)
        };
        let use_q8_kv =
            card.file_size_mb > 12000.0 || card.estimated_params_b >= 13.0 || is_q2_or_27b_class;
        cfg.kv_cache_quant = if use_q8_kv { "q8_0" } else { "f16" }.to_string();
        cfg.flash_attn = !native_ternary;
        cfg.moe_cpu_offload = card.arch_mode == crate::gguf::ModelArchMode::MoE;
        cfg.windows_no_mmap = card.lazy_engram_mb <= 0.0 && card.file_size_mb <= 20000.0;
        if card.lazy_engram_mb > 0.0 {
            cfg.lazy_mode = Some("on".to_string());
        }
        if card.has_native_mtp {
            cfg.speculative_mode = SpeculativeMode::NativeMtp;
            cfg.draft_max_tokens = 3;
        }
        cfg.batch_size = if card.lazy_engram_mb > 0.0 {
            2048
        } else if card.arch_mode == crate::gguf::ModelArchMode::Ternary
            || is_q2_or_27b_class
            || card.file_size_mb >= 10000.0
        {
            512
        } else {
            1024
        };
        if card.arch_mode == crate::gguf::ModelArchMode::MoE && card.file_size_mb >= 9000.0 {
            // Windows/Vulkan ggml-vulkan compute buffer allocation for 24L+ 64-expert MoE
            // requires -ub 16 on Vulkan; pure CUDA promotes this back to 512 during planning.
            cfg.ubatch_size = 16;
        }
        cfg.mmproj_path = card.mmproj_path.clone();
        cfg
    }
}

impl Default for ModelLoadConfig {
    fn default() -> Self {
        Self {
            windows_accelerator: "CUDA 12.6".to_string(),
            linux_accelerator: "CUDA 12.6".to_string(),
            windows_no_mmap: true,
            linux_mlock: false,
            linux_numa_interleave: true,
            enable_context_shift: true,
            mmproj_path: None,
            binary_path: None,
            context_length: 16384,
            kv_cache_quant: "q8_0".to_string(),
            gpu_offload_layers: None,
            manual_tensor_split: None,
            moe_cpu_offload: true,
            gpu_assist: false,
            speculative_mode: SpeculativeMode::Off,
            draft_model_path: None,
            draft_spec_type: None,
            spec_ngram_mod_n_match: None,
            draft_max_tokens: 8,
            flash_attn: true,
            cont_batching: true,
            reasoning_mode: None,
            cache_reuse: 256,
            kv_unified: true,
            no_kv_offload: None,
            slot_save_path: Some("./.silica-kv-cache".to_string()),
            force_no_mmap: None,
            threads: None,
            batch_size: 1024,
            ubatch_size: 256,
            enable_jinja: true,
            execution_topology: ExecutionTopology::Auto,
            router_mode: false,
            models_dir: None,
            lazy_mode: None,
            moe_cache_mib: None,
            moe_cache_cpu_share: None,
            threads_batch: None,
            spec_stack_ngram_mod: false,
            spec_draft_p_min: None,
            lora_adapters: Vec::new(),
            kv_cache_quant_v: None,
        }
    }
}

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
            (ram_cap, vram_cap)
        }
        NodeOs::Linux | NodeOs::EdgeArm | NodeOs::WebGPU => {
            let ram_cap = desktop_safe_ram_cap_mb(node.os, node.total_ram_mb, eff_avail_mb);
            let vram_cap = if node.vram_free_mb > 0.0 {
                let vram_reserve = (node.vram_total_mb * 0.08).max(256.0);
                (node.vram_free_mb - vram_reserve).max(0.0)
            } else {
                0.0
            };
            (ram_cap, vram_cap)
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

/// Strict stock `llama.cpp v1.0.0` CLI flag allowlist validator.
pub fn validate_stock_llama_cpp_flags(args: &[String]) -> Result<(), String> {
    let allowed: HashSet<&'static str> = [
        "-m",
        "--mmproj",
        "--host",
        "--port",
        "-c",
        "-ngl",
        "--tensor-split",
        "-sm",
        "--rpc",
        "--jinja",
        "-fa",
        "-ctk",
        "-ctv",
        "--kv-unified",
        "-nkvo",
        "--slot-save-path",
        "-ot",
        "--override-tensor",
        "-ncmoe",
        "--n-cpu-moe",
        "-t",
        "-b",
        "-ub",
        "--cont-batching",
        "--cache-reuse",
        "--cache-ram",
        "-cram",
        "-lm",
        "--load-mode",
        "-lzm",
        "--lazy-mode",
        "--moe-cache-mib",
        "--moe-cache-cpu-share",
        "-dev",
        "--spec-type",
        "--spec-draft-n-max",
        "--spec-draft-n-min",
        "--spec-draft-p-min",
        "--spec-ngram-simple-size-m",
        "--spec-ngram-mod-n-max",
        "--spec-ngram-mod-n-min",
        "--spec-ngram-mod-n-match",
        "-ngld",
        "--spec-draft-ngl",
        "-devd",
        "--spec-draft-device",
        "--model-draft",
        "--lora",
        "--lora-scaled",
        "--lookup-cache-static",
        "-no-kvu",
        "--no-kv-unified",
        "-np",
        "--parallel",
        "--models-dir",
        "--models-max",
        "-tb",
        "--threads-batch",
        "--reasoning-budget",
        "--no-reasoning-preserve",
    ]
    .into_iter()
    .collect();

    for arg in args {
        if arg.starts_with('-') && !allowed.contains(arg.as_str()) {
            return Err(format!(
                "Disallowed / non-stock llama.cpp v1.0.0 flag: {}",
                arg
            ));
        }
    }
    Ok(())
}

fn activation_transfer_mb(card: &GgufModelCard) -> f64 {
    card.embedding_length as f64 * 2.0 / (1024.0 * 1024.0)
}

fn link_cost(a: &LiveNodeInput, b: &LiveNodeInput, activation_mb: f64) -> f64 {
    let bandwidth = a.bandwidth_mbps.min(b.bandwidth_mbps).max(1.0);
    let transfer_ms = activation_mb * 8.0 * 1000.0 / bandwidth;
    let rtt = (a.rtt_p95_ms + b.rtt_p95_ms) * 0.5;
    let loss = (a.pkt_loss_pct + b.pkt_loss_pct) * 0.5;
    transfer_ms + rtt * 2.0 + loss * 20.0
}

fn node_score(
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

fn ordered_worker_chain(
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
enum QuantCostClass {
    KleidiAiAccelerated,
    GenericNeon,
}

fn quant_cost_class(quant_label: &str) -> QuantCostClass {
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

fn base_node_eta(node: &LiveNodeInput, quant_label: &str) -> f64 {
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
fn node_stage_params(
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
    };
    (eff_bw_gbps, remote_fixed_ms)
}

struct PartitionNodeSpec {
    pinned: f64,
    cap: f64,
    target_layers: u32,
    eff_bw_gbps: f64,
    remote_fixed_ms: f64,
}

/// Halda/EdgeShard-style exact 1D Dynamic Programming solver for non-uniform contiguous layer placement.
///
/// Minimizes predicted sequential token latency (stage byte bandwidth + per-hop RPC RTT/transfer)
/// with capability-share regularization under exact `prefix_cost(end) - prefix_cost(start) + pinned <= cap`,
/// automatically assigning `0` layers to high-RTT/slow nodes whenever faster nodes can absorb the slack.
fn solve_optimal_contiguous_partition(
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
fn fallback_counts(layer_costs: &[f64], pinned: &[f64], caps: &[f64]) -> Vec<u32> {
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

/// Computes the complete zero-OOM, cap-bounded, non-uniform cluster plan and stock CLI arguments.
pub fn compute_cluster_plan(
    card: &GgufModelCard,
    nodes_input: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
    learned: Option<&LearnedProfile>,
) -> ClusterPlanOutput {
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
                            | LinkTransport::Wifi5G
                    ))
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
    let kv_per_context_mb = card
        .per_layer_profiles
        .iter()
        .map(|l| l.kv_cache_mb)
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
    let kv_scale = effective_context as f64 / base_context as f64;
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
    let asym_kv_ratio = {
        let kb = crate::gguf::kv_bytes_per_elem(&cfg.kv_cache_quant).max(0.125);
        let vb = crate::gguf::kv_bytes_per_elem(kv_v_quant).max(0.125);
        ((kb + vb) * 0.5) / kb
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
        let learned_flag = learned.map(|l| l.learned_kv_offload).unwrap_or(false);
        low_vram_long_ctx || low_vram_quantized_kv || learned_flag
    });

    let total_safe_pool_mb: f64 = active_indices
        .iter()
        .map(|&i| allocations[i].safe_cap_mb + allocations[i].vram_safe_mb)
        .sum();

    let master_idx = active_indices.first().copied().unwrap_or(0);
    let activation_mb = activation_transfer_mb(card);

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
    let total_layers = profiles.len() as u32;

    // Master gets the prefix; workers get contiguous subsequent slices.
    let worker_indices = ordered_worker_chain(
        evaluated[master_idx].0,
        &active_indices
            .iter()
            .copied()
            .filter(|&i| i != master_idx)
            .collect::<Vec<_>>(),
        &evaluated,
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
    } else if master_local_gpus.len() >= 2 && worker_tier_count > 0 {
        let master_tiers = master_local_gpus.len() + 1;
        (worker_tier_count as f64 / (master_tiers + worker_tier_count) as f64).clamp(0.35, 0.60)
    } else {
        0.60
    };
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
    targets[0] = total_layers.saturating_sub(worker_target_sum).max(1);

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

    // Compute exact non-uniform byte allocation from the final spans. This is never
    // clamped: an over-cap value is a real signal that the model does not fit (the
    // master prefix streams via mmap), not something to hide behind a 100% gauge.
    for &idx in &active_indices {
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

    let active_alloc_sum: f64 = ordered_indices
        .iter()
        .map(|&i| allocations[i].alloc_mb)
        .sum();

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

    for &idx in &active_indices {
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
            (card.active_params_b * 0.55).max(0.5)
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
        for &idx in &ordered_indices {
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
                (card.lazy_engram_mb * f_i / disk_mbps.max(0.01)) * 1000.0
            } else {
                0.0
            };
            let node_ms = (compute_ms + remote_ms + streaming_ms).max(0.5);
            total_ms += node_ms;
            stage_tps[idx] = ((1000.0 / node_ms) * 100.0).round() / 100.0;
        }
        let cluster_tps = if total_ms > 0.0 {
            (1000.0 / total_ms).clamp(0.1, 120.0)
        } else {
            0.1
        };
        (((cluster_tps * 100.0).round() / 100.0), stage_tps)
    };

    let (mut estimated_cluster_tok_per_sec, mut stage_tps) = estimate_pipeline(&allocations);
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
        let master_total_phys_mb = evaluated[master_idx].0.total_ram_mb + master_vram_total;
        let solo_small_fits =
            master_fast_tier_mb >= total_model_need_mb * 1.15 && card.file_size_mb <= 3500.0;
        let solo_mmap_nvme_beats_usb = !use_no_mmap
            && has_discrete_gpu
            && (all_workers_cpu_only || low_vram_large_moe_master)
            && master_total_phys_mb >= total_model_need_mb * 1.05
            && master_pool_mb >= total_model_need_mb * 0.85;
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
            for &wi in &worker_indices {
                solo_allocs[wi].layer_count = 0;
                solo_allocs[wi].layer_start = None;
                solo_allocs[wi].layer_end = None;
                solo_allocs[wi].alloc_mb = 0.0;
                solo_allocs[wi].kv_cache_mb = 0.0;
                solo_allocs[wi].handoff_count = 0;
                solo_allocs[wi].estimated_handoff_ms = 0.0;
                solo_allocs[wi].tensor_split_pct = 0.0;
                solo_allocs[wi].prune_reason = Some(if solo_small_fits {
                    "Auto-pruned for speed (Master fast tier fits solo)".to_string()
                } else {
                    "Auto-pruned slow CPU RPC workers (Master CUDA+mmap streams faster; select ShardedRpcLayer to force split)".to_string()
                });
            }
            let (solo_tps, solo_stage) = estimate_pipeline(&solo_allocs);
            let speedup_gate = if solo_small_fits {
                estimated_cluster_tok_per_sec < solo_tps * 0.95
            } else {
                estimated_cluster_tok_per_sec * 2.0 < solo_tps
            };
            if speedup_gate {
                allocations = solo_allocs;
                tensor_split.clear();
                for &idx in &ordered_indices {
                    tensor_split.push(allocations[idx].tensor_split_pct);
                }
                estimated_cluster_tok_per_sec = solo_tps;
                stage_tps = solo_stage;
                auto_pruned_for_speed = true;
            }
        }
    }
    for &idx in &ordered_indices {
        allocations[idx].estimated_tok_per_sec = stage_tps[idx];
    }
    let estimated_handoff_ms: f64 = ordered_indices
        .iter()
        .map(|&i| allocations[i].estimated_handoff_ms)
        .sum();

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
            .map(|l| l.recommended_ubatch)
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
        for &idx in &worker_indices {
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
            if can_use_secondary_cpu {
                let cpu_ep = alloc.secondary_cpu_rpc_addr.clone().unwrap();
                seen_rpc_eps.insert(cpu_ep.clone());
                let gpu_layers = alloc.layer_count.div_ceil(2);
                let cpu_layers = alloc.layer_count - gpu_layers;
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
                let w_sum: f64 = offload_targets
                    .iter()
                    .map(|t| (t.layers as f64).max(0.1))
                    .sum::<f64>()
                    .max(1e-6);
                let ts_csv = offload_targets
                    .iter()
                    .map(|t| format!("{:.1}", (t.layers as f64 / w_sum * 100.0).max(0.1)))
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
                    tensor_split_csv.clone()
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
                tensor_split_csv.clone()
            };

        if let Some(ref rpc_csv) = rpc_endpoints_csv {
            cli_args.push("--rpc".to_string());
            cli_args.push(rpc_csv.clone());
            final_rpc_endpoints = rpc_csv.split(',').map(ToOwned::to_owned).collect();
        }
        if tensor_split.len() > 1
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

    let active_dev_str = device_list_arg.as_deref().unwrap_or("");
    let pure_cuda_dgpu = !active_dev_str.is_empty()
        && active_dev_str.starts_with("CUDA")
        && !active_dev_str.contains("Vulkan")
        && !active_dev_str.contains("RPC");
    if card.arch_mode == ModelArchMode::MoE
        && card.file_size_mb >= 9000.0
        && active_dev_str.contains("Vulkan")
    {
        let max_ub = 16;
        if let Some(pos) = cli_args.iter().position(|a| a == "-ub") {
            if let Some(val) = cli_args.get_mut(pos + 1) {
                let parsed = val.parse::<u32>().unwrap_or(256);
                if parsed > max_ub {
                    *val = max_ub.to_string();
                }
            }
        }
    } else if pure_cuda_dgpu
        && rpc_endpoints_csv.is_none()
        && card.arch_mode == ModelArchMode::MoE
        && card.file_size_mb >= 9000.0
    {
        // Promote Vulkan's -ub 16 safety default to -ub 512 on pure CUDA dGPU where FlashAttention
        // handles full microbatches cleanly (measured 90-144 tok/s prefill vs -ub 16 stalls).
        if let Some(pos) = cli_args.iter().position(|a| a == "-ub") {
            if let Some(val) = cli_args.get_mut(pos + 1) {
                if val.as_str() == "16" {
                    *val = "512".to_string();
                }
            }
        }
    }

    let effective_threads = cfg.threads.or_else(|| {
        let cores = evaluated[master_idx].0.big_cores;
        if cores > 0 {
            Some(cores.clamp(2, 16))
        } else {
            None
        }
    });
    if let Some(t) = effective_threads {
        cli_args.push("-t".to_string());
        cli_args.push(t.to_string());
        if let Some(tb) = cfg.threads_batch.or_else(|| {
            if pure_cuda_dgpu || card.lazy_engram_mb > 0.0 {
                Some(t.saturating_mul(2).min(16).max(t))
            } else {
                None
            }
        }) {
            cli_args.push("-tb".to_string());
            cli_args.push(tb.to_string());
        }
    } else if let Some(tb) = cfg.threads_batch {
        cli_args.push("-tb".to_string());
        cli_args.push(tb.to_string());
    }

    if cfg.enable_jinja {
        cli_args.push("--jinja".to_string());
    }
    if cfg.reasoning_mode.as_deref() == Some("off") {
        cli_args.push("--reasoning-budget".to_string());
        cli_args.push("0".to_string());
        cli_args.push("--no-reasoning-preserve".to_string());
    }
    if cfg.flash_attn {
        cli_args.push("-fa".to_string());
        cli_args.push("on".to_string());
    }
    if cfg.cont_batching {
        cli_args.push("--cont-batching".to_string());
    }
    // `--cache-ram 0` (below, for RPC plans) disables prompt caching, and llama-server
    // documents `--cache-reuse` as requiring prompt caching. Do not emit a dead flag.
    let prompt_cache_disabled = rpc_endpoints_csv.is_some();
    if cfg.cache_reuse > 0 && !prompt_cache_disabled {
        cli_args.push("--cache-reuse".to_string());
        cli_args.push(cfg.cache_reuse.to_string());
    }
    let asymmetric_q4_kv =
        kv_v_quant.eq_ignore_ascii_case("q4_0") || cfg.kv_cache_quant.eq_ignore_ascii_case("q4_0");
    if cfg.kv_unified && !asymmetric_q4_kv {
        cli_args.push("--kv-unified".to_string());
        cli_args.push("-np".to_string());
        cli_args.push("1".to_string());
    } else {
        cli_args.push("--no-kv-unified".to_string());
        cli_args.push("-np".to_string());
        cli_args.push("1".to_string());
    }
    if prompt_cache_disabled {
        // Upstream llama.cpp Issue #26128: prompt RAM caching with RPC backends can crash
        // on idle-slot save/load (`GGML_ASSERT(tensor->data != NULL)`).
        cli_args.push("--cache-ram".to_string());
        cli_args.push("0".to_string());
    }
    if auto_nkvo {
        cli_args.push("-nkvo".to_string());
    }
    if let Some(ref slot_dir) = cfg.slot_save_path {
        if !slot_dir.is_empty() {
            cli_args.push("--slot-save-path".to_string());
            cli_args.push(slot_dir.clone());
        }
    }
    if use_no_mmap {
        cli_args.push("-lm".to_string());
        cli_args.push("none".to_string());
    } else if let Some(ref lm_mode) = lazy_mode_effective {
        // Explicit `-lm mmap` enables on-demand NVMe streaming via `--lazy-mode`.
        cli_args.push("-lm".to_string());
        cli_args.push("mmap".to_string());
        cli_args.push("-lzm".to_string());
        cli_args.push(lm_mode.clone());
    }

    // Strata hierarchical VRAM allocation above attention + KV + compute buffer:
    // 1. Prioritize Native MTP speculative decoding on CUDA if free VRAM headroom >= 750 MB;
    // 2. Auto-enable `--moe-cache-mib` ONLY on >= 8 GB GPUs (empirical A/B proved <= 768 MiB
    //    caches on 4 GB cards degrade 256-expert MoE decode by 20-59%);
    // 3. Otherwise promote 1-4 hot MoE layers to VRAM via `-ncmoe` when large surplus remains
    //    without MTP, or keep `-ot .ffn_.*_exps.=CPU`.
    let strata_spare_vram_mb = if pure_cuda_dgpu {
        (best_dgpu_free_budget_mb - full_attn_vram_need_mb).max(0.0)
    } else {
        0.0
    };
    let mtp_vram_budget_mb = best_dgpu_free_budget_mb.max(master_vram_total * 0.88);
    let mtp_spare_vram_mb = if pure_cuda_dgpu {
        (mtp_vram_budget_mb - full_attn_vram_need_mb).max(0.0)
    } else {
        0.0
    };
    let effective_mtp_active = cfg.speculative_mode == SpeculativeMode::NativeMtp
        && rpc_endpoints_csv.is_none()
        && !(pure_cuda_dgpu
            && master_vram_total <= 4300.0
            && best_dgpu_free_budget_mb > 0.0
            && mtp_spare_vram_mb < 750.0);
    let strata_moe_cache_mib: Option<u32> =
        if !cfg.moe_cpu_offload || card.arch_mode != ModelArchMode::MoE {
            None
        } else if let Some(explicit) = cfg.moe_cache_mib {
            (explicit > 0).then_some(explicit)
        } else if pure_cuda_dgpu
            && rpc_endpoints_csv.is_none()
            && master_vram_total >= 7500.0
            && strata_spare_vram_mb >= 2048.0
        {
            Some(((strata_spare_vram_mb * 0.60) as u32).clamp(1024, 4096))
        } else {
            None
        };

    if cfg.moe_cpu_offload && card.arch_mode == ModelArchMode::MoE {
        let hot_moe_layers = if pure_cuda_dgpu
            && rpc_endpoints_csv.is_none()
            && !effective_mtp_active
            && strata_moe_cache_mib.is_none()
            && avg_layer_weight_mb > 0.0
            && strata_spare_vram_mb >= (avg_layer_weight_mb * 2.2).max(950.0)
        {
            ((strata_spare_vram_mb * 0.70) / avg_layer_weight_mb)
                .floor()
                .clamp(1.0, 4.0) as u32
        } else {
            0
        };
        if hot_moe_layers > 0 && card.block_count > hot_moe_layers {
            cli_args.push("-ncmoe".to_string());
            cli_args.push((card.block_count - hot_moe_layers).to_string());
        } else {
            cli_args.push("-ot".to_string());
            cli_args.push(".ffn_.*_exps.=CPU".to_string());
        }
        if let Some(cache_mib) = strata_moe_cache_mib {
            cli_args.push("--moe-cache-mib".to_string());
            cli_args.push(cache_mib.to_string());
            if let Some(share) = cfg.moe_cache_cpu_share {
                cli_args.push("--moe-cache-cpu-share".to_string());
                cli_args.push(format!("{:.2}", share.clamp(0.0, 1.0)));
            }
        }
    }
    let best_master_gpu_dev = master_local_gpus
        .iter()
        .find(|g| g.is_discrete)
        .or_else(|| master_local_gpus.first())
        .map(|g| g.dev_id.as_str());
    match cfg.speculative_mode {
        SpeculativeMode::Off => {
            // Amortize distributed RPC network round-trips with zero extra VRAM via host-RAM ngram-mod
            // when requested explicitly or running long-context RPC sharding.
            if cfg.spec_stack_ngram_mod
                || (rpc_endpoints_csv.is_some()
                    && effective_context >= 8192
                    && cfg.execution_topology != ExecutionTopology::ReplicaPool)
            {
                cli_args.push("--spec-type".to_string());
                cli_args.push("ngram-mod".to_string());
                cli_args.push("--spec-ngram-mod-n-max".to_string());
                cli_args.push(cfg.draft_max_tokens.clamp(4, 16).to_string());
            }
        }
        SpeculativeMode::NativeMtp => {
            if effective_mtp_active {
                cli_args.push("--spec-type".to_string());
                cli_args.push(if cfg.spec_stack_ngram_mod {
                    "draft-mtp,ngram-mod".to_string()
                } else {
                    "draft-mtp".to_string()
                });
                cli_args.push("--spec-draft-n-max".to_string());
                cli_args.push(cfg.draft_max_tokens.clamp(1, 8).to_string());
                if let Some(p_min) = cfg.spec_draft_p_min.filter(|p| p.is_finite() && *p > 0.0) {
                    cli_args.push("--spec-draft-p-min".to_string());
                    cli_args.push(format!("{:.2}", p_min.clamp(0.05, 0.95)));
                }
            } else if cfg.spec_stack_ngram_mod {
                cli_args.push("--spec-type".to_string());
                cli_args.push("ngram-mod".to_string());
                cli_args.push("--spec-ngram-mod-n-max".to_string());
                cli_args.push(cfg.draft_max_tokens.clamp(4, 16).to_string());
            }
        }
        SpeculativeMode::PromptLookupNgram => {
            cli_args.push("--spec-type".to_string());
            cli_args.push("ngram-mod".to_string());
            cli_args.push("--spec-ngram-mod-n-min".to_string());
            cli_args.push("1".to_string());
            cli_args.push("--spec-ngram-mod-n-max".to_string());
            cli_args.push(cfg.draft_max_tokens.clamp(1, 128).to_string());
        }
        SpeculativeMode::ExternalDraft => {
            if let Some(ref draft) = cfg
                .draft_model_path
                .as_ref()
                .filter(|path| !path.trim().is_empty())
            {
                cli_args.push("--model-draft".to_string());
                cli_args.push(draft.to_string());
                let draft_type = resolve_draft_spec_type(
                    cfg.draft_spec_type.as_deref(),
                    Some(draft.as_str()),
                )
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "Invalid draftSpecType; preserving llama.cpp auto-detection");
                    DraftSpecType::ServerAuto
                });
                match (draft_type, cfg.spec_stack_ngram_mod) {
                    (DraftSpecType::ServerAuto, false) => {}
                    (DraftSpecType::ServerAuto, true) => {
                        cli_args.push("--spec-type".to_string());
                        cli_args.push("draft-simple,ngram-mod".to_string());
                    }
                    (draft_type, stack_ngram) => {
                        let base = draft_type
                            .as_llama_spec_type()
                            .expect("explicit draft type has a llama.cpp spelling");
                        cli_args.push("--spec-type".to_string());
                        cli_args.push(if stack_ngram {
                            format!("{},ngram-mod", base)
                        } else {
                            base.to_string()
                        });
                    }
                }
                cli_args.push("--spec-draft-n-max".to_string());
                cli_args.push(cfg.draft_max_tokens.clamp(1, 32).to_string());
                if let Some(p_min) = cfg.spec_draft_p_min.filter(|p| p.is_finite() && *p > 0.0) {
                    cli_args.push("--spec-draft-p-min".to_string());
                    cli_args.push(format!("{:.2}", p_min.clamp(0.05, 0.95)));
                }
                if let Some(dev_id) = best_master_gpu_dev {
                    // Pin small draft models to Master's fast GPU (zero RPC hops while verifying over --rpc).
                    cli_args.push("-ngld".to_string());
                    cli_args.push("99".to_string());
                    cli_args.push("-devd".to_string());
                    cli_args.push(dev_id.to_string());
                } else if master_vram_safe > 0.0 && rpc_endpoints_csv.is_some() {
                    cli_args.push("-ngld".to_string());
                    cli_args.push("99".to_string());
                }
            }
        }
    }
    if !cfg.lora_adapters.is_empty() {
        if let Err(error) = validate_lora_adapters_for_emission(&cfg.lora_adapters) {
            tracing::warn!(%error, "Invalid LoRA adapter configuration; omitting LoRA flags");
        } else {
            for adapter in &cfg.lora_adapters {
                let path = adapter.path.trim();
                if adapter.scale == 1.0 {
                    cli_args.push("--lora".to_string());
                    cli_args.push(path.to_string());
                } else {
                    cli_args.push("--lora-scaled".to_string());
                    cli_args.push(format!("{}:{}", path, adapter.scale));
                }
            }
        }
    }
    if let Some(n_match) = cfg.spec_ngram_mod_n_match {
        let ngram_mod_active = cli_args.windows(2).any(|args| {
            args[0] == "--spec-type" && args[1].split(',').any(|spec_type| spec_type == "ngram-mod")
        });
        if ngram_mod_active {
            cli_args.push("--spec-ngram-mod-n-match".to_string());
            cli_args.push(n_match.clamp(1, 1024).to_string());
        }
    }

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
        cfg.batch_size,
        cfg.ubatch_size,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::LayerFootprint;

    fn sample_card(
        layers: u32,
        layer_mb: f64,
        mode: ModelArchMode,
        mmproj: Option<&str>,
    ) -> GgufModelCard {
        let per_layer_profiles = (0..layers)
            .map(|i| LayerFootprint {
                layer_index: i,
                attention_weight_mb: layer_mb * 0.3,
                ffn_or_expert_weight_mb: layer_mb * 0.7,
                total_weight_mb: layer_mb,
                kv_cache_mb: 16.0,
                is_moe_layer: mode == ModelArchMode::MoE,
            })
            .collect();
        GgufModelCard {
            path: "/models/test.gguf".into(),
            file_size_mb: layers as f64 * layer_mb + 600.0,
            gguf_version: 3,
            name: "TestModel".into(),
            basename: "TestModel".into(),
            architecture: "qwen3".into(),
            arch_mode: mode,
            quant_label: "Q4_K_M".into(),
            block_count: layers,
            embedding_length: 4096,
            feed_forward_length: 11008,
            head_count: 32,
            head_count_kv: 8,
            expert_count: if mode == ModelArchMode::MoE { 64 } else { 0 },
            expert_used_count: if mode == ModelArchMode::MoE { 8 } else { 0 },
            context_length: 131072,
            profiled_context: 16384,
            has_chat_template: true,
            has_native_mtp: false,
            vocab_size: 151936,
            vocab_hash: "abcd1234abcd1234".into(),
            mmproj_path: mmproj.map(|s| s.to_string()),
            mmproj_size_mb: if mmproj.is_some() { 550.0 } else { 0.0 },
            master_pinned_overhead_mb: if mmproj.is_some() { 950.0 } else { 400.0 },
            lazy_engram_mb: 0.0,
            lazy_engram_external: false,
            per_layer_profiles,
            estimated_params_b: 14.0,
            active_params_b: if mode == ModelArchMode::MoE {
                3.0
            } else {
                14.0
            },
        }
    }

    fn master_node(ram_mb: f64, vram_mb: f64) -> LiveNodeInput {
        LiveNodeInput {
            node_id: "master".into(),
            label: "Desktop Master".into(),
            is_master: true,
            os: NodeOs::Windows,
            ip: "127.0.0.1".into(),
            rpc_port: 50052,
            transport: LinkTransport::Local,
            total_ram_mb: ram_mb,
            available_ram_mb: ram_mb * 0.78,
            vram_total_mb: vram_mb,
            vram_free_mb: vram_mb * 0.92,
            mem_bw_gbps: 240.0,
            big_cores: 8,
            rtt_p95_ms: 0.2,
            bandwidth_mbps: 10000.0,
            pkt_loss_pct: 0.0,
            temp_c: 52.0,
            thermal_headroom: 0.2,
            cpu_usage_pct: 12.0,
            gpu_usage_pct: 8.0,
            storage_total_mb: 512000.0,
            storage_free_mb: 128000.0,
            compute_tflops: 24.0,
            handshake_verified: true,
            native_rpc_ready: true,
            ggml_rpc_port: None,
            heartbeat_age_s: 0,
            ..Default::default()
        }
    }

    fn android_worker(
        id: &str,
        ram_mb: f64,
        transport: LinkTransport,
        rtt: f64,
        temp: f64,
    ) -> LiveNodeInput {
        LiveNodeInput {
            node_id: id.into(),
            label: format!("Android {}", id),
            is_master: false,
            os: NodeOs::Android,
            ip: "192.168.1.42".into(),
            rpc_port: 50052,
            transport,
            total_ram_mb: ram_mb,
            available_ram_mb: ram_mb * 0.65,
            vram_total_mb: 0.0,
            vram_free_mb: 0.0,
            mem_bw_gbps: 34.0,
            big_cores: 4,
            rtt_p95_ms: rtt,
            bandwidth_mbps: if transport == LinkTransport::UsbC {
                480.0
            } else {
                180.0
            },
            pkt_loss_pct: if rtt > 45.0 { 2.5 } else { 0.0 },
            temp_c: temp,
            thermal_headroom: if temp >= 48.0 { 0.96 } else { 0.3 },
            cpu_usage_pct: 18.0,
            gpu_usage_pct: 0.0,
            storage_total_mb: 128000.0,
            storage_free_mb: 32000.0,
            compute_tflops: 2.2,
            handshake_verified: true,
            native_rpc_ready: true,
            ggml_rpc_port: None,
            heartbeat_age_s: 3,
            ..Default::default()
        }
    }

    #[test]
    fn enforces_zero_oom_50pct_android_cap_and_tensor_split_sum_100() {
        let card = sample_card(36, 300.0, ModelArchMode::MoE, Some("/models/mmproj.gguf"));
        let nodes = vec![
            master_node(16384.0, 4096.0),
            android_worker("phone-usb", 8192.0, LinkTransport::UsbC, 1.4, 34.0),
        ];
        let cfg = ModelLoadConfig {
            context_length: 65536,
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);

        // Zero OOM invariant on every node
        for n in &plan.nodes {
            assert!(
                n.alloc_mb <= n.safe_cap_mb + n.vram_safe_mb + 1e-6,
                "Node {} exceeded safe cap: {} > {}",
                n.node_id,
                n.alloc_mb,
                n.safe_cap_mb + n.vram_safe_mb
            );
        }

        // Android safe cap uses full available RAM minus OS safety reserve (never exceeding MemTotal)
        let phone = plan
            .nodes
            .iter()
            .find(|n| n.node_id == "phone-usb")
            .unwrap();
        assert!(phone.safe_cap_mb <= 8192.0 + 1e-6);

        // Normalized --tensor-split sums cleanly to 100.0
        let split_sum: f64 = plan.tensor_split.iter().sum();
        assert!(
            (split_sum - 100.0).abs() < 0.05,
            "split sum = {}",
            split_sum
        );

        // Auto -nkvo triggers on 4 GB GPU at 65K context + mmproj + jinja + stock flags only
        assert!(plan.auto_nkvo);
        assert!(plan.cli_args.contains(&"-nkvo".to_string()));
        assert!(plan.cli_args.contains(&"--kv-unified".to_string()));
        assert!(plan.cli_args.contains(&"--jinja".to_string()));
        assert!(plan.cli_args.contains(&"--mmproj".to_string()));
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());
    }

    #[test]
    fn android_worker_reported_spawn_cap_bounds_planned_shard() {
        // The device rejects `expectedMb > min(requested, localMaxSafeCapMb)`. A planner that
        // only recomputes from live MemAvailable can over-allocate and force a master-only
        // fallback, so the reported spawn cap must bound the plan.
        let card = sample_card(40, 150.0, ModelArchMode::Dense, None);
        let mut redmi = android_worker("redmi", 4096.0, LinkTransport::UsbC, 2.0, 31.0);
        redmi.available_ram_mb = 3000.0;
        redmi.reported_safe_cap_mb = 1289.0;
        let plan = compute_cluster_plan(
            &card,
            &[master_node(8_000.0, 0.0), redmi],
            &ModelLoadConfig::default(),
            None,
        );
        let redmi_alloc = plan.nodes.iter().find(|n| n.node_id == "redmi").unwrap();
        assert!(
            redmi_alloc.safe_cap_mb <= 1289.0 + 1e-6,
            "reported spawn cap ignored: {}",
            redmi_alloc.safe_cap_mb
        );
        assert!(
            redmi_alloc.alloc_mb <= redmi_alloc.safe_cap_mb + redmi_alloc.vram_safe_mb + 1e-6,
            "planned shard {} exceeds reported cap {}",
            redmi_alloc.alloc_mb,
            redmi_alloc.safe_cap_mb + redmi_alloc.vram_safe_mb
        );
        assert!(validate_plan_invariants(&plan, card.block_count).is_ok());
    }

    #[test]
    fn workers_with_capacity_receive_multiple_layers_not_one() {
        // Two Android workers with 2.4 GB safe cap and ~700 MB per layer (weight + KV)
        // have room for three layers each. They must not be starved to one layer just
        // because the master has a much larger memory pool in the score denominator.
        let card = sample_card(48, 684.0, ModelArchMode::Dense, None);
        let nodes = vec![
            master_node(16384.0, 4096.0),
            android_worker("worker-a", 4800.0, LinkTransport::UsbC, 1.2, 32.0),
            android_worker("worker-b", 4800.0, LinkTransport::UsbC, 1.3, 33.0),
        ];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
        for id in ["worker-a", "worker-b"] {
            let worker = plan.nodes.iter().find(|n| n.node_id == id).unwrap();
            assert!(
                worker.layer_count >= 2,
                "{} only received {} layer(s) despite a {:.0} MB cap and {:.0} MB/layer",
                id,
                worker.layer_count,
                worker.safe_cap_mb + worker.vram_safe_mb,
                700.0
            );
        }
        let master = plan.nodes.iter().find(|n| n.is_master).unwrap();
        assert!(master.layer_count >= 1);
        let split_sum: f64 = plan.tensor_split.iter().sum();
        assert!((split_sum - 100.0).abs() < 0.05);
    }

    #[test]
    fn workers_never_exceed_safe_cap_with_actual_costs() {
        // Even when the whole model cannot fit the cluster, worker spans must stay
        // within their safe caps; only the master prefix may overflow (mmap streaming).
        let card = sample_card(48, 684.0, ModelArchMode::Dense, None);
        let nodes = vec![
            master_node(16384.0, 4096.0),
            android_worker("worker-a", 4800.0, LinkTransport::UsbC, 1.2, 32.0),
            android_worker("worker-b", 4800.0, LinkTransport::UsbC, 1.3, 33.0),
        ];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
        for n in &plan.nodes {
            if n.pruned || n.is_master {
                continue;
            }
            let cap = n.safe_cap_mb + n.vram_safe_mb;
            assert!(
                n.alloc_mb <= cap + 1e-6,
                "{} allocated {:.0} MB over cap {:.0} MB",
                n.node_id,
                n.alloc_mb,
                cap
            );
        }
        let mut covered = vec![0u8; card.block_count as usize];
        for n in &plan.nodes {
            if let (Some(start), Some(end)) = (n.layer_start, n.layer_end) {
                assert_eq!(end - start + 1, n.layer_count);
                for layer in start..=end {
                    covered[layer as usize] += 1;
                }
            } else {
                assert_eq!(n.layer_count, 0);
            }
        }
        assert!(
            covered.iter().all(|&count| count == 1),
            "layers must be assigned exactly once, got {:?}",
            covered
        );
    }

    #[test]
    fn all_active_nodes_fit_when_model_fits_pool() {
        let card = sample_card(24, 200.0, ModelArchMode::Dense, None);
        let nodes = vec![
            master_node(16384.0, 8192.0),
            android_worker("worker-a", 4800.0, LinkTransport::UsbC, 1.2, 32.0),
        ];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
        for n in &plan.nodes {
            if n.pruned {
                continue;
            }
            let cap = n.safe_cap_mb + n.vram_safe_mb;
            assert!(
                n.alloc_mb <= cap + 1e-6,
                "{} allocated {:.0} MB over cap {:.0} MB",
                n.node_id,
                n.alloc_mb,
                cap
            );
        }
        assert!(
            plan.nodes
                .iter()
                .any(|n| !n.is_master && !n.pruned && n.layer_count > 0),
            "a fitting model must offload layers to the worker"
        );
        // mmap is the safe default even when the pool fits.
        assert!(plan.mmap_streaming);
        assert!(!plan.cli_args.contains(&"-lm".to_string()));
        let split_sum: f64 = plan.tensor_split.iter().sum();
        assert!((split_sum - 100.0).abs() < 0.05);
    }

    #[test]
    fn handshake_only_worker_is_pruned_and_receives_no_layers() {
        let card = sample_card(24, 200.0, ModelArchMode::Dense, None);
        let mut worker = android_worker("worker-a", 4800.0, LinkTransport::UsbC, 1.2, 32.0);
        worker.native_rpc_ready = false;
        let nodes = vec![master_node(16384.0, 8192.0), worker];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
        let worker_plan = plan.nodes.iter().find(|n| n.node_id == "worker-a").unwrap();
        assert!(worker_plan.pruned);
        assert_eq!(worker_plan.layer_count, 0);
        assert!(!worker_plan.native_rpc_ready);
        assert!(worker_plan
            .prune_reason
            .as_deref()
            .unwrap_or("")
            .contains("Handshake-only"));
        let split_sum: f64 = plan.tensor_split.iter().sum();
        assert!((split_sum - 100.0).abs() < 0.05);
    }

    #[test]
    fn prunes_slow_wifi_and_sheds_overheated_workers() {
        let card = sample_card(24, 120.0, ModelArchMode::Dense, None);
        let nodes = vec![
            master_node(16384.0, 8192.0),
            android_worker("slow-wifi", 6144.0, LinkTransport::WifiLan, 68.0, 35.0),
            android_worker("hot-phone", 8192.0, LinkTransport::UsbC, 1.2, 49.0),
        ];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);

        let slow = plan
            .nodes
            .iter()
            .find(|n| n.node_id == "slow-wifi")
            .unwrap();
        let hot = plan
            .nodes
            .iter()
            .find(|n| n.node_id == "hot-phone")
            .unwrap();
        assert!(slow.pruned);
        assert!(hot.pruned);
        assert_eq!(hot.thermal_state, ThermalState::EmergencyOffload);
        // mmap is the default now; no-mmap must be explicitly forced.
        assert!(!plan.use_no_mmap);
        assert!(!plan.cli_args.contains(&"-lm".to_string()));
    }

    #[test]
    fn no_mmap_only_when_forced() {
        let card = sample_card(24, 120.0, ModelArchMode::Dense, None);
        let nodes = vec![master_node(16384.0, 8192.0)];
        let cfg = ModelLoadConfig {
            force_no_mmap: Some(true),
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        assert!(plan.use_no_mmap);
        assert!(plan.cli_args.contains(&"-lm".to_string()));
    }

    #[test]
    fn low_vram_quantized_kv_forces_cpu_kv_offload() {
        let card = sample_card(24, 120.0, ModelArchMode::Dense, None);
        let nodes = vec![master_node(16384.0, 4096.0)];
        let cfg = ModelLoadConfig {
            kv_cache_quant: "q8_0".to_string(),
            context_length: 8192,
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        assert!(
            plan.auto_nkvo,
            "4 GB GPU + quantized KV must offload KV to CPU"
        );
        assert!(plan.cli_args.contains(&"-nkvo".to_string()));
    }

    #[test]
    fn switches_to_mmap_streaming_when_pool_below_115pct() {
        let card = sample_card(40, 420.0, ModelArchMode::Dense, None);
        let nodes = vec![master_node(16384.0, 4096.0)];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
        assert!(!plan.use_no_mmap);
        assert!(plan.mmap_streaming);
        assert!(!plan.cli_args.contains(&"-lm".to_string()));
    }

    #[test]
    fn accepts_ui_camel_case_config_with_string_tensor_split() {
        let value = serde_json::json!({
            "contextLength": 8192,
            "kvCacheQuant": "q8_0",
            "enableFlashAttn": true,
            "moeCpuOffload": false,
            "speculativeMode": "off",
            "manualTensorSplit": "",
            "gpuOffloadLayers": null,
            "threads": null,
            "batchSize": 512,
            "ubatchSize": 256
        });
        let cfg: ModelLoadConfig =
            serde_json::from_value(value).expect("UI config should deserialize");
        assert_eq!(cfg.context_length, 8192);
        assert_eq!(cfg.batch_size, 512);
        assert!(cfg.manual_tensor_split.is_none());
        assert!(!cfg.moe_cpu_offload);
        let emitted = serde_json::to_value(&cfg).expect("serialize");
        assert!(emitted.get("contextLength").is_some());
        assert!(emitted.get("manualTensorSplit").is_some());
    }

    #[test]
    fn chain_places_fastest_link_adjacent_to_master() {
        let card = sample_card(36, 120.0, ModelArchMode::Dense, None);
        let master = master_node(8192.0, 4096.0);
        let mut usb = android_worker("usb", 8192.0, LinkTransport::UsbC, 1.0, 34.0);
        usb.bandwidth_mbps = 480.0;
        let mut wifi = android_worker("wifi", 8192.0, LinkTransport::WifiLan, 60.0, 34.0);
        wifi.bandwidth_mbps = 80.0;
        let nodes = [master.clone(), usb.clone(), wifi.clone()];
        let evaluated: Vec<(&LiveNodeInput, f64, f64, ThermalState)> = nodes
            .iter()
            .map(|node| {
                let (ram, vram, thermal) = compute_safe_caps(node);
                (node, ram, vram, thermal)
            })
            .collect();
        let activation = activation_transfer_mb(&card);
        assert!(link_cost(&master, &usb, activation) < link_cost(&master, &wifi, activation));
        let chain = ordered_worker_chain(&master, &[1usize, 2usize], &evaluated, activation);
        assert_eq!(chain.len(), 2);
        let first_cost = link_cost(&master, evaluated[chain[0]].0, activation);
        let last_cost = link_cost(evaluated[*chain.last().unwrap()].0, &master, activation);
        let best_boundary = link_cost(&master, &usb, activation);
        assert!(first_cost <= best_boundary + 1e-6 || last_cost <= best_boundary + 1e-6);
    }

    #[test]
    fn effective_context_shrinks_to_fit_pool() {
        let card = sample_card(36, 120.0, ModelArchMode::Dense, None);
        let nodes = vec![master_node(4096.0, 0.0)];
        let cfg = ModelLoadConfig {
            context_length: 131072,
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        assert!(plan.effective_context >= 4096);
        assert!(plan.effective_context < 131072);
        assert!(plan.kv_cache_total_mb > 0.0);
        let ctx_flag = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "-c")
            .expect("-c flag");
        assert_eq!(ctx_flag[1], plan.effective_context.to_string());
    }

    #[test]
    fn opcode_ready_worker_rpc_endpoint_uses_ggml_port() {
        let card = sample_card(48, 684.0, ModelArchMode::Dense, None);
        let mut worker = android_worker("ggml", 4800.0, LinkTransport::UsbC, 1.2, 32.0);
        worker.ggml_rpc_port = Some(50555);
        let plan = compute_cluster_plan(
            &card,
            &[master_node(16384.0, 4096.0), worker],
            &ModelLoadConfig::default(),
            None,
        );
        let rpc = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "--rpc")
            .expect("--rpc flag");
        assert!(rpc[1].contains("192.168.1.42:50555"));
    }

    #[test]
    fn large_moe_on_4gb_vram_disables_gpu_offload() {
        let card = sample_card(24, 575.0, ModelArchMode::MoE, None);
        let plan = compute_cluster_plan(
            &card,
            &[master_node(32768.0, 4096.0)],
            &ModelLoadConfig::default(),
            None,
        );
        let ngl = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "-ngl")
            .expect("-ngl flag");
        assert_eq!(ngl[1], "0");
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-dev" && pair[1] == "none"));
    }

    #[test]
    fn low_vram_large_moe_cpu_offload_does_not_imply_vulkan_assist() {
        // Hardware A/B: CPU-only + CPU-offloaded experts 7.24 tok/s vs partial Vulkan
        // 4.96-5.24 tok/s on a 4 GB RTX 3050. `moe_cpu_offload` alone must not turn on
        // GPU assist for a large low-VRAM MoE.
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: AMD Radeon(TM) Graphics (16302 MiB, 15486 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        let card = sample_card(24, 599.2, ModelArchMode::MoE, None);
        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;
        let cfg = ModelLoadConfig::for_card(&card);
        assert!(cfg.moe_cpu_offload);
        assert!(!cfg.gpu_assist);
        let plan = compute_cluster_plan(&card, &[master], &cfg, None);
        let ngl = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "-ngl")
            .expect("-ngl flag");
        assert_eq!(ngl[1], "0", "large MoE must default to CPU-only");
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-dev" && pair[1] == "none"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-ot" && pair[1] == ".ffn_.*_exps.=CPU"));
    }

    #[test]
    fn gpu_assist_enables_conservative_partial_offload_for_large_moe() {
        let card = sample_card(24, 575.0, ModelArchMode::MoE, None);
        let config = ModelLoadConfig {
            gpu_assist: true,
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &[master_node(32768.0, 4096.0)], &config, None);
        let ngl = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "-ngl")
            .expect("-ngl flag");
        let layers: u32 = ngl[1].parse().expect("numeric ngl");
        assert!((1..=8).contains(&layers));
        assert!(!plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-dev" && pair[1] == "none"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-ot" && pair[1] == ".ffn_.*_exps.=CPU"));
    }

    #[test]
    fn heterogeneous_workers_get_capability_weighted_split() {
        let card = sample_card(36, 800.0, ModelArchMode::Dense, None);
        let mut fast = android_worker("fast", 8192.0, LinkTransport::UsbC, 2.0, 34.0);
        fast.compute_tflops = 32.0;
        fast.mem_bw_gbps = 240.0;
        fast.bandwidth_mbps = 900.0;
        let mut slow = android_worker("slow", 4096.0, LinkTransport::WifiLan, 45.0, 42.0);
        slow.compute_tflops = 2.0;
        slow.mem_bw_gbps = 25.0;
        slow.bandwidth_mbps = 80.0;

        let plan = compute_cluster_plan(
            &card,
            &[master_node(16384.0, 4096.0), fast, slow],
            &ModelLoadConfig::default(),
            None,
        );
        let fast_alloc = plan.nodes.iter().find(|n| n.node_id == "fast").unwrap();
        let slow_alloc = plan.nodes.iter().find(|n| n.node_id == "slow").unwrap();
        assert!(!fast_alloc.pruned);
        assert!(!slow_alloc.pruned);
        assert!(fast_alloc.layer_count > slow_alloc.layer_count);
        assert!(fast_alloc.placement_score > slow_alloc.placement_score);
    }

    #[test]
    fn rpc_endpoint_order_matches_allocated_layer_order() {
        let card = sample_card(36, 800.0, ModelArchMode::Dense, None);
        let mut first = android_worker("first", 8192.0, LinkTransport::UsbC, 2.0, 34.0);
        first.compute_tflops = 24.0;
        first.mem_bw_gbps = 200.0;
        first.bandwidth_mbps = 800.0;
        let mut second = android_worker("second", 8192.0, LinkTransport::UsbC, 3.0, 35.0);
        second.compute_tflops = 8.0;
        second.mem_bw_gbps = 60.0;
        second.bandwidth_mbps = 300.0;
        let plan = compute_cluster_plan(
            &card,
            &[master_node(16384.0, 4096.0), first, second],
            &ModelLoadConfig::default(),
            None,
        );

        let mut ordered: Vec<(&str, u32)> = plan
            .nodes
            .iter()
            .filter(|n| !n.is_master && !n.pruned && n.layer_count > 0)
            .map(|n| (n.node_id.as_str(), n.layer_start.unwrap_or(0)))
            .collect();
        ordered.sort_by_key(|(_, start)| *start);

        let rpc_value = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "--rpc")
            .map(|pair| pair[1].as_str())
            .expect("--rpc flag");
        let rpc_ids: Vec<&str> = rpc_value
            .split(',')
            .filter_map(|endpoint| endpoint.rsplit(':').next())
            .collect();
        assert_eq!(ordered.len(), rpc_ids.len());
        for ((expected_id, _), rpc_port) in ordered.iter().zip(rpc_ids.iter()) {
            let node = plan
                .nodes
                .iter()
                .find(|n| n.node_id == *expected_id)
                .unwrap();
            assert_eq!(
                node.rpc_addr.as_deref().unwrap_or("").rsplit(':').next(),
                Some(*rpc_port)
            );
        }
    }

    #[test]
    fn rpc_workers_with_zero_local_vram_offload_to_rpc_devices() {
        let card = sample_card(24, 575.0, ModelArchMode::MoE, None);
        let worker = android_worker("samsung", 4096.0, LinkTransport::UsbC, 12.0, 25.0);
        let plan = compute_cluster_plan(
            &card,
            &[master_node(32768.0, 4096.0), worker],
            &ModelLoadConfig::default(),
            None,
        );
        let worker_layers: u32 = plan
            .nodes
            .iter()
            .filter(|n| !n.is_master && !n.pruned)
            .map(|n| n.layer_count)
            .sum();
        assert!(worker_layers > 0);
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-ngl" && w[1] == worker_layers.to_string()));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-dev" && w[1] == "RPC0"));
        assert!(!plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-dev" && w[1] == "none"));
    }

    #[test]
    fn rpc_workers_with_master_vram_offload_sum_to_master_plus_workers() {
        let card = sample_card(65, 160.0, ModelArchMode::Dense, None);
        let worker = android_worker("samsung", 4096.0, LinkTransport::UsbC, 12.0, 25.0);
        let plan = compute_cluster_plan(
            &card,
            &[master_node(16384.0, 4096.0), worker],
            &ModelLoadConfig::default(),
            None,
        );
        let worker_layers: u32 = plan
            .nodes
            .iter()
            .filter(|n| !n.is_master && !n.pruned)
            .map(|n| n.layer_count)
            .sum();
        assert!(worker_layers > 0);
        let ngl: u32 = plan
            .cli_args
            .windows(2)
            .find(|w| w[0] == "-ngl")
            .expect("-ngl flag")[1]
            .parse()
            .expect("numeric ngl");
        assert!(
            ngl > worker_layers,
            "expected master VRAM + worker layers, got {ngl} <= {worker_layers}"
        );
    }

    #[test]
    fn excludes_reconnecting_worker_from_rpc_while_keeping_healthy_workers() {
        let card = sample_card(32, 300.0, ModelArchMode::Dense, None);
        let healthy = android_worker("healthy", 6144.0, LinkTransport::UsbC, 5.0, 30.0);
        let mut stale = android_worker("stale", 6144.0, LinkTransport::WifiLan, 20.0, 30.0);
        stale.heartbeat_age_s = 27;
        let plan = compute_cluster_plan(
            &card,
            &[master_node(8192.0, 2048.0), healthy, stale],
            &ModelLoadConfig::default(),
            None,
        );
        let stale_node = plan
            .nodes
            .iter()
            .find(|n| n.node_id.contains("stale"))
            .unwrap();
        let healthy_node = plan
            .nodes
            .iter()
            .find(|n| n.node_id.contains("healthy"))
            .unwrap();
        assert!(stale_node.pruned);
        assert!(!healthy_node.pruned);
        assert!(healthy_node.layer_count > 0);
    }

    #[test]
    fn distributes_layers_across_master_dgpu_igpu_cpu_and_worker_gpu_cpu_with_ram_boost() {
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: AMD Radeon(TM) Graphics (16302 MiB, 15486 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].dev_id, "Vulkan1");
        assert!(parsed[0].is_discrete);
        assert_eq!(parsed[1].dev_id, "Vulkan0");
        assert!(!parsed[1].is_discrete);

        let card = sample_card(65, 250.0, ModelArchMode::Dense, None);
        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;

        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::WifiLan, 20.0, 30.0);
        samsung.vram_total_mb = 7299.0;
        samsung.vram_free_mb = 3600.0;
        samsung.ggml_rpc_port = Some(51055);
        samsung.secondary_cpu_rpc_port = Some(51057);
        samsung.secondary_cpu_safe_cap_mb = 1200.0;
        samsung.ram_boost_enabled = true;
        samsung.ram_boost_bonus_mb = 1500.0;
        samsung.ram_boost_tier = Some("+4GB".into());

        let mut redmi = android_worker("redmi", 3549.0, LinkTransport::WifiLan, 25.0, 31.0);
        redmi.ggml_rpc_port = Some(51056);
        redmi.ram_boost_enabled = true;
        redmi.ram_boost_bonus_mb = 900.0;
        redmi.ram_boost_tier = Some("+2GB".into());

        let plan = compute_cluster_plan(
            &card,
            &[master.clone(), samsung.clone(), redmi.clone()],
            &ModelLoadConfig {
                gpu_assist: true,
                ..Default::default()
            },
            None,
        );

        let dev_flag = plan
            .cli_args
            .windows(2)
            .find(|w| w[0] == "-dev")
            .map(|w| w[1].clone())
            .expect("-dev flag");
        assert!(
            dev_flag.starts_with("Vulkan1,Vulkan0,RPC0"),
            "unexpected -dev: {dev_flag}"
        );
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-sm" && w[1] == "layer"));
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());

        // Master CPU must retain layers (< 65 offloaded via -ngl).
        let ngl: u32 = plan
            .cli_args
            .windows(2)
            .find(|w| w[0] == "-ngl")
            .expect("-ngl flag")[1]
            .parse()
            .expect("numeric ngl");
        assert!(
            ngl < card.block_count,
            "expected Master CPU remainder, got ngl={ngl}"
        );

        assert!(plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "dgpu" && t.layer_count > 0));
        assert!(plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "igpu" && t.layer_count > 0));
        assert!(plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "cpu" && t.layer_count > 0));
        assert!(plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "worker_gpu" && t.layer_count > 0));
        assert!(plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "worker_cpu" && t.layer_count > 0));

        let samsung_alloc = plan.nodes.iter().find(|n| n.node_id == "samsung").unwrap();
        assert!(!samsung_alloc.pruned);
        // RAM-Boost/zram stays telemetry: it must never inflate physical memory caps or layer placement.
        assert!(
            samsung_alloc.safe_cap_mb <= 7299.0 * 0.50 + 0.5,
            "Android safe cap {} must stay within the 50% physical ceiling",
            samsung_alloc.safe_cap_mb
        );
        let mut samsung_unboosted = samsung.clone();
        samsung_unboosted.ram_boost_enabled = false;
        samsung_unboosted.ram_boost_bonus_mb = 0.0;
        let mut redmi_unboosted = redmi.clone();
        redmi_unboosted.ram_boost_enabled = false;
        redmi_unboosted.ram_boost_bonus_mb = 0.0;
        let plan_unboosted = compute_cluster_plan(
            &card,
            &[master.clone(), samsung_unboosted, redmi_unboosted],
            &ModelLoadConfig {
                gpu_assist: true,
                ..Default::default()
            },
            None,
        );
        let samsung_unboosted_alloc = plan_unboosted
            .nodes
            .iter()
            .find(|n| n.node_id == "samsung")
            .unwrap();
        assert_eq!(
            samsung_alloc.safe_cap_mb, samsung_unboosted_alloc.safe_cap_mb,
            "RAM-Boost must not change the RAM safe cap"
        );
        assert_eq!(
            samsung_alloc.vram_safe_mb, samsung_unboosted_alloc.vram_safe_mb,
            "RAM-Boost must not change the VRAM safe cap"
        );
        assert_eq!(
            samsung_alloc.layer_count, samsung_unboosted_alloc.layer_count,
            "RAM-Boost must not alter worker layer count"
        );
        assert_eq!(
            samsung_alloc.layer_start, samsung_unboosted_alloc.layer_start,
            "RAM-Boost must not alter layer_start"
        );
        assert_eq!(
            samsung_alloc.layer_end, samsung_unboosted_alloc.layer_end,
            "RAM-Boost must not alter layer_end"
        );
    }

    #[test]
    fn usb_loopback_workers_never_emit_duplicate_rpc_endpoints_or_invalid_dev() {
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: AMD Radeon(TM) Graphics (16302 MiB, 15486 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        let card = sample_card(32, 220.0, ModelArchMode::Dense, None);
        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;

        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::UsbC, 2.0, 30.0);
        samsung.ip = "127.0.0.1".into();
        samsung.rpc_port = 50055;
        samsung.ggml_rpc_port = Some(51055);
        samsung.vram_total_mb = 7299.0;
        samsung.secondary_cpu_rpc_port = Some(51056);

        let mut redmi = android_worker("redmi", 3549.0, LinkTransport::UsbC, 2.0, 30.0);
        redmi.ip = "127.0.0.1".into();
        redmi.rpc_port = 50056;
        redmi.ggml_rpc_port = Some(51056);

        let plan = compute_cluster_plan(
            &card,
            &[master, samsung, redmi],
            &ModelLoadConfig::default(),
            None,
        );

        let rpc_arg = plan
            .cli_args
            .windows(2)
            .find(|w| w[0] == "--rpc")
            .expect("--rpc flag")[1]
            .clone();
        let rpc_list: Vec<&str> = rpc_arg.split(',').collect();
        let unique: std::collections::HashSet<&str> = rpc_list.iter().copied().collect();
        assert_eq!(
            rpc_list.len(),
            unique.len(),
            "duplicate --rpc endpoints: {rpc_arg}"
        );

        let dev_arg = plan
            .cli_args
            .windows(2)
            .find(|w| w[0] == "-dev")
            .expect("-dev flag")[1]
            .clone();
        let rpc_devs: Vec<&str> = dev_arg
            .split(',')
            .filter(|d| d.starts_with("RPC"))
            .collect();
        assert_eq!(
            rpc_devs.len(),
            rpc_list.len(),
            "-dev RPC count ({dev_arg}) must match --rpc count ({rpc_arg})"
        );
    }

    #[test]
    fn large_moe_skips_shared_ram_igpu_even_with_gpu_assist() {
        let mut card = sample_card(24, 599.2, ModelArchMode::MoE, None);
        card.file_size_mb = 14381.0;
        let mut master = master_node(32768.0, 4096.0);
        master.local_gpus = vec![crate::hardware::LocalGpuDevice {
            dev_id: "Vulkan0".to_string(),
            name: "AMD Radeon(TM) Graphics".to_string(),
            total_mb: 16302.0,
            free_mb: 15486.0,
            is_discrete: false,
        }];
        // Without gpu_assist, iGPU-only Vulkan0 is skipped on low_vram_large_moe so shared RAM isn't wasted.
        let default_plan =
            compute_cluster_plan(&card, &[master.clone()], &ModelLoadConfig::default(), None);
        assert_eq!(default_plan.device_list_arg.as_deref(), Some("none"));

        // Even with explicit gpu_assist, a shared-RAM iGPU stays off for a large MoE:
        // the RAM is needed for CPU-offloaded experts, and there is no dedicated VRAM tier.
        let cfg = ModelLoadConfig {
            ubatch_size: 512,
            gpu_assist: true,
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &[master], &cfg, None);
        assert_eq!(plan.device_list_arg.as_deref(), Some("none"));
        let ub = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "-ub")
            .expect("-ub flag");
        assert_eq!(ub[1], "512");
    }

    #[test]
    fn large_moe_selects_rtx_3050_vulkan1_skips_amd_igpu_vulkan0_and_emits_np1_t8_ub16() {
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: AMD Radeon(TM) Graphics (16302 MiB, 15486 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        let mut card = sample_card(24, 599.2, ModelArchMode::MoE, None);
        card.file_size_mb = 14381.0;
        card.estimated_params_b = 26.0;
        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;

        let mut redmi = android_worker("redmi", 3549.0, LinkTransport::UsbC, 2.0, 31.0);
        redmi.ip = "127.0.0.1".into();
        redmi.rpc_port = 50055;
        redmi.ggml_rpc_port = Some(51055);
        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::UsbC, 2.0, 30.0);
        samsung.ip = "127.0.0.1".into();
        samsung.rpc_port = 50056;
        samsung.ggml_rpc_port = Some(51056);

        let mut cfg = ModelLoadConfig::for_card(&card);
        assert_eq!(cfg.context_length, 4096);
        assert_eq!(cfg.ubatch_size, 16);
        // Partial Vulkan offload for a 14.4 GB MoE is opt-in: CPU-only measured faster.
        cfg.gpu_assist = true;

        let plan = compute_cluster_plan(&card, &[master, redmi, samsung], &cfg, None);
        // Vulkan1 (RTX 3050 dGPU) must be selected and Vulkan0 (AMD Radeon iGPU) must be skipped.
        assert_eq!(plan.device_list_arg.as_deref(), Some("Vulkan1"));
        assert!(!plan.cli_args.iter().any(|a| a.contains("Vulkan0")));
        assert!(!plan.cli_args.contains(&"--rpc".to_string()));

        let ngl: u32 = plan
            .cli_args
            .windows(2)
            .find(|pair| pair[0] == "-ngl")
            .expect("-ngl flag")[1]
            .parse()
            .expect("numeric ngl");
        assert!(
            (1..=8).contains(&ngl),
            "expected 1..=8 RTX 3050 layers, got {ngl}"
        );

        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-np" && pair[1] == "1"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-t" && pair[1] == "8"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-c" && pair[1] == "4096"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-ub" && pair[1] == "16"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-ot" && pair[1] == ".ffn_.*_exps.=CPU"));
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());
    }

    #[test]
    fn q2_0_27b_model_defaults_to_4096_ctx_q8_0_kv_and_keeps_cpu_only_usb_worker_on_standby() {
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: AMD Radeon(TM) Graphics (16302 MiB, 15486 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        let mut card = sample_card(64, 115.0, ModelArchMode::Dense, None);
        card.name = "Ternary-Bonsai-2.5-27B-Q2_0-mtp".to_string();
        card.path = "D:\\Models\\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf".to_string();
        card.quant_label = "Q2_0".to_string();
        card.file_size_mb = 7370.0;
        card.estimated_params_b = 13.3;

        let cfg = ModelLoadConfig::for_card(&card);
        assert_eq!(cfg.context_length, 4096);
        assert_eq!(cfg.kv_cache_quant, "q8_0");
        assert_eq!(cfg.batch_size, 512);

        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;
        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::UsbC, 5.4, 30.0);
        samsung.ip = "127.0.0.1".into();
        samsung.rpc_port = 50055;
        samsung.ggml_rpc_port = Some(51055);
        samsung.vram_total_mb = 0.0;

        let plan = compute_cluster_plan(&card, &[master.clone(), samsung], &cfg, None);
        assert!(!plan.cli_args.contains(&"--rpc".to_string()));
        assert_eq!(plan.device_list_arg.as_deref(), Some("Vulkan1"));
        assert!(!plan.cli_args.iter().any(|a| a.contains("Vulkan0")));

        let assist_cfg = ModelLoadConfig {
            gpu_assist: true,
            ..cfg
        };
        let assist_plan = compute_cluster_plan(&card, &[master], &assist_cfg, None);
        assert_eq!(
            assist_plan.device_list_arg.as_deref(),
            Some("Vulkan1,Vulkan0")
        );
    }

    #[test]
    fn discrete_gpu_skips_igpu_unless_gpu_assist_enabled() {
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: AMD Radeon(TM) Graphics (16302 MiB, 15486 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        let card = sample_card(32, 220.0, ModelArchMode::Dense, None);
        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;

        let default_plan =
            compute_cluster_plan(&card, &[master.clone()], &ModelLoadConfig::default(), None);
        assert_eq!(default_plan.device_list_arg.as_deref(), Some("Vulkan1"));
        assert!(!default_plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "igpu" && t.layer_count > 0));

        let assist_plan = compute_cluster_plan(
            &card,
            &[master],
            &ModelLoadConfig {
                gpu_assist: true,
                ..Default::default()
            },
            None,
        );
        assert_eq!(
            assist_plan.device_list_arg.as_deref(),
            Some("Vulkan1,Vulkan0")
        );
        assert!(assist_plan
            .tier_allocations
            .iter()
            .any(|t| t.role == "igpu" && t.layer_count > 0));
    }

    #[test]
    fn android_safe_cap_enforces_50pct_total_and_80pct_available_ram() {
        let mut sm_g990e = android_worker("samsung", 7299.0, LinkTransport::UsbC, 2.0, 30.0);
        sm_g990e.available_ram_mb = 4186.0;
        sm_g990e.vram_total_mb = 0.0;
        sm_g990e.vram_free_mb = 0.0;

        let (ram_cap, vram_cap, _) = compute_safe_caps(&sm_g990e);
        assert_eq!(vram_cap, 0.0);
        assert!(ram_cap <= 7299.0 * 0.50 + 1e-6);
        assert!(ram_cap <= 4186.0 * 0.80 + 1e-6);
        assert!((ram_cap - (4186.0 * 0.80 - 256.0)).abs() < 1e-6);

        let mut high_avail = android_worker("high-avail", 6000.0, LinkTransport::UsbC, 2.0, 30.0);
        high_avail.available_ram_mb = 5800.0;
        let (ram_cap2, _, _) = compute_safe_caps(&high_avail);
        // Default ceiling is 45% of physical MemTotal.
        assert!((ram_cap2 - 2700.0).abs() < 1e-6);

        // The worker-reported override is clamped to 25..=50, never trusted raw.
        high_avail.safe_ram_percent_override = Some(50);
        assert!((compute_safe_caps(&high_avail).0 - 3000.0).abs() < 1e-6);
        high_avail.safe_ram_percent_override = Some(95);
        assert!((compute_safe_caps(&high_avail).0 - 3000.0).abs() < 1e-6);
        high_avail.safe_ram_percent_override = Some(20);
        assert!((compute_safe_caps(&high_avail).0 - 1500.0).abs() < 1e-6);
    }

    #[test]
    fn android_unified_ram_is_not_double_counted_between_ram_and_vram() {
        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::UsbC, 2.0, 30.0);
        samsung.available_ram_mb = 3100.0;
        samsung.vram_total_mb = 7299.0;
        samsung.vram_free_mb = 3100.0;

        let (ram_cap, vram_cap, _) = compute_safe_caps(&samsung);
        let expected_total = (3100.0_f64 * 0.80 - 256.0).min(7299.0 * 0.50);
        assert!(vram_cap > 0.0);
        assert!(
            (ram_cap + vram_cap - expected_total).abs() < 1e-6,
            "Android unified RAM double-counted: ram={ram_cap}, vram={vram_cap}, expected={expected_total}"
        );
    }

    #[test]
    fn tight_available_ram_prevents_400mb_shed_loop_and_live_replan_credits_resident_shard() {
        for avail in [600.0, 768.0, 800.0, 900.0, 1000.0, 1100.0] {
            let mut worker = android_worker("redmi", 4096.0, LinkTransport::WifiLan, 12.0, 31.0);
            worker.available_ram_mb = avail;
            worker.vram_total_mb = 0.0;
            worker.vram_free_mb = 0.0;
            worker.safe_ram_percent_override = Some(50);
            let (ram_cap, vram_cap, _) = compute_safe_caps(&worker);
            let total_cap = ram_cap + vram_cap;
            if avail <= 768.0 {
                assert_eq!(total_cap, 0.0, "avail={avail} must defer allocation");
            } else {
                assert!(
                    avail - total_cap >= 512.0 - 1e-6,
                    "avail={avail} left only {} MB post-load (< 512 MB reserve)",
                    avail - total_cap
                );
            }
        }

        // Loaded worker with 1500 MB resident keeps stable safe cap on subsequent heartbeats.
        let mut loaded = android_worker("samsung", 7299.0, LinkTransport::UsbC, 2.0, 31.0);
        loaded.vram_total_mb = 7299.0;
        loaded.vram_free_mb = 3100.0;
        loaded.available_ram_mb = 3100.0;
        let (pre_ram, pre_vram, _) = compute_safe_caps(&loaded);

        loaded.available_ram_mb = 1600.0;
        loaded.vram_free_mb = 1600.0;
        loaded.load_state = Some(WorkerLoadState {
            phase: WorkerLoadPhase::Ready,
            resident_shard_mb: 1500.0,
            ..Default::default()
        });
        let (post_ram, post_vram, _) = compute_safe_caps(&loaded);
        assert!((post_ram - pre_ram).abs() < 1e-6);
        assert!((post_vram - pre_vram).abs() < 1e-6);
    }

    #[test]
    fn moe_plan_keeps_cpu_expert_override_even_with_rpc_worker() {
        let mut card = sample_card(24, 599.2, ModelArchMode::MoE, None);
        card.file_size_mb = 14381.0;
        let master = master_node(12288.0, 4096.0);
        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::UsbC, 2.0, 30.0);
        samsung.vram_total_mb = 7299.0;
        samsung.vram_free_mb = 3500.0;
        samsung.ggml_rpc_port = Some(51055);

        let cfg = ModelLoadConfig::default();
        let plan = compute_cluster_plan(&card, &[master, samsung], &cfg, None);
        assert!(plan.cli_args.contains(&"--rpc".to_string()));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-ot" && pair[1] == ".ffn_.*_exps.=CPU"));
    }

    #[test]
    fn moe_without_cpu_offload_omits_ot_and_uses_full_layer_cost() {
        let parsed = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan1: NVIDIA GeForce RTX 3050 Laptop GPU (3962 MiB, 3367 MiB free)\n",
            32093.0,
        );
        let mut card = sample_card(24, 599.2, ModelArchMode::MoE, None);
        card.file_size_mb = 14381.0;

        let mut master = master_node(32093.0, 4096.0);
        master.local_gpus = parsed;

        let on_cfg = ModelLoadConfig {
            gpu_assist: true,
            moe_cpu_offload: true,
            ..Default::default()
        };
        let off_cfg = ModelLoadConfig {
            gpu_assist: true,
            moe_cpu_offload: false,
            ..Default::default()
        };

        let on_plan = compute_cluster_plan(&card, std::slice::from_ref(&master), &on_cfg, None);
        let off_plan = compute_cluster_plan(&card, &[master], &off_cfg, None);

        assert!(on_plan
            .cli_args
            .windows(2)
            .any(|pair| pair[0] == "-ot" && pair[1] == ".ffn_.*_exps.=CPU"));
        assert!(!off_plan.cli_args.iter().any(|arg| arg == "-ot"));

        let ngl_of = |args: &[String]| -> u32 {
            args.windows(2)
                .find(|pair| pair[0] == "-ngl")
                .and_then(|pair| pair[1].parse::<u32>().ok())
                .unwrap_or(0)
        };
        let on_ngl = ngl_of(&on_plan.cli_args);
        let off_ngl = ngl_of(&off_plan.cli_args);
        assert!(off_ngl > 0, "expected partial dGPU offload, got 0");
        assert!(
            off_ngl < on_ngl,
            "expected full-layer cost ({off_ngl}) < attention-only cost ({on_ngl})"
        );
    }

    #[test]
    fn overflowing_model_flags_fits_safely_false_and_validates_invariants() {
        let card = sample_card(48, 800.0, ModelArchMode::Dense, None);
        let nodes = vec![master_node(8192.0, 2048.0)];
        let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
        assert!(!plan.fits_safely);
        assert!(plan.overflow_mb > 0.0);
        assert!(plan.does_not_fit_reason.is_some());
        assert!(
            plan.invariant_errors.is_empty(),
            "{:?}",
            plan.invariant_errors
        );
        assert!(!plan.model_fingerprint.is_empty());
        assert!(!plan.engine_fingerprint.is_empty());
        assert!(!plan.topology_fingerprint.is_empty());
    }

    #[test]
    fn validate_compatibility_flags_ternary_flash_attn_and_missing_mmproj() {
        let mut card = sample_card(
            24,
            200.0,
            ModelArchMode::Ternary,
            Some("/missing/mmproj.gguf"),
        );
        card.quant_label = "TQ1_0".to_string();
        let nodes = vec![master_node(16384.0, 8192.0)];
        let cfg = ModelLoadConfig {
            flash_attn: true,
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        let report = validate_model_node_compatibility(&card, &nodes, &cfg, &plan, true);
        assert!(!report.compatible);
        assert!(report
            .blockers
            .iter()
            .any(|b| b.code == "TERNARY_FLASH_ATTN"));
        assert!(report.blockers.iter().any(|b| b.code == "MMPROJ_NOT_FOUND"));
    }

    #[test]
    fn plan_explanation_is_populated_and_honest() {
        let card = sample_card(20, 100.0, ModelArchMode::Dense, None);
        let nodes = vec![master_node(16384.0, 8192.0)];
        let cfg = ModelLoadConfig::default();
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        assert!(!plan.plan_explanation.is_empty());
        assert!(plan.plan_explanation.contains("Safe pool"));
        assert!(plan.plan_explanation.contains("effective context"));
    }

    #[test]
    fn per_layer_kv_cache_never_over_commits_node_fast_tier_pool() {
        // KV cache is per-layer and charged to the node that owns the layer. Even when the
        // whole model does not fit (weights streamed via mmap), no node's KV ownership may
        // exceed its fast-tier pool.
        for (layers, layer_mb, ram, vram) in [
            (48u32, 800.0f64, 8192.0f64, 2048.0f64),
            (24, 200.0, 16384.0, 8192.0),
            (36, 300.0, 16384.0, 4096.0),
        ] {
            let card = sample_card(layers, layer_mb, ModelArchMode::Dense, None);
            let nodes = vec![master_node(ram, vram)];
            let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
            for n in &plan.nodes {
                let cap = n.safe_cap_mb + n.vram_safe_mb;
                assert!(
                    n.kv_cache_mb <= cap + 1e-6,
                    "{} KV {:.1} MB over-commits fast-tier pool {:.1} MB",
                    n.node_id,
                    n.kv_cache_mb,
                    cap
                );
                // kv_cache_mb must be populated (not left at zero) for assigned layers.
                if n.layer_count > 0 {
                    assert!(n.kv_cache_mb > 0.0, "{} has layers but zero KV", n.node_id);
                }
            }
            // Worker nodes too, when present.
            let card = sample_card(24, 200.0, ModelArchMode::Dense, None);
            let nodes = vec![
                master_node(16384.0, 8192.0),
                android_worker("w", 4800.0, LinkTransport::UsbC, 1.2, 32.0),
            ];
            let plan = compute_cluster_plan(&card, &nodes, &ModelLoadConfig::default(), None);
            for n in &plan.nodes {
                if n.pruned {
                    continue;
                }
                let cap = n.safe_cap_mb + n.vram_safe_mb;
                assert!(
                    n.kv_cache_mb <= cap + 1e-6,
                    "{} KV {:.1} MB over-commits fast-tier pool {:.1} MB",
                    n.node_id,
                    n.kv_cache_mb,
                    cap
                );
            }
        }
    }

    #[test]
    fn manual_tensor_split_allocates_worker_rpc_layers_within_safe_caps() {
        let card = sample_card(24, 150.0, ModelArchMode::Dense, None);
        let w1 = android_worker("w1", 4096.0, LinkTransport::UsbC, 3.0, 34.0);
        let mut w2 = android_worker("w2", 4096.0, LinkTransport::WifiLan, 12.0, 35.0);
        w2.ip = "192.168.1.43".into();
        w2.rpc_port = 50053;
        let nodes = vec![master_node(16384.0, 4096.0), w1, w2];
        let cfg = ModelLoadConfig {
            manual_tensor_split: Some(vec![70.0, 15.0, 15.0]),
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        assert!(plan.fits_safely);
        assert!(plan.rpc_endpoints_csv.is_some());
        let summary: Vec<_> = plan
            .nodes
            .iter()
            .map(|n| {
                (
                    n.node_id.clone(),
                    n.pruned,
                    n.prune_reason.clone(),
                    n.layer_count,
                    n.safe_cap_mb,
                )
            })
            .collect();
        assert!(
            plan.nodes
                .iter()
                .filter(|n| !n.is_master)
                .all(|n| n.layer_count >= 1),
            "expected all non-master workers to receive layers with manual_tensor_split; nodes={:?}, rpc={:?}",
            summary,
            plan.rpc_endpoints_csv
        );
    }

    #[test]
    fn additive_latency_model_and_auto_prune_prevent_slowdown_predictions() {
        // 1. 27B ternary / Q2_0 (7.37 GB) across RTX 3050 + 2 ADB phones must stay realistic (< 1.0 tok/s)
        let mut ternary = sample_card(64, 115.0, ModelArchMode::Dense, None);
        ternary.file_size_mb = 7370.0;
        ternary.quant_label = "Q2_0".to_string();
        let mut master = master_node(32093.0, 4096.0);
        master.mem_bw_gbps = 180.0;
        let mut p1 = android_worker("phone-1", 8192.0, LinkTransport::UsbC, 22.0, 32.0);
        p1.mem_bw_gbps = 28.0;
        let mut p2 = android_worker("phone-2", 4096.0, LinkTransport::UsbC, 25.0, 32.0);
        p2.mem_bw_gbps = 22.0;
        let sharded_plan = compute_cluster_plan(
            &ternary,
            &[master.clone(), p1.clone(), p2.clone()],
            &ModelLoadConfig {
                execution_topology: ExecutionTopology::ShardedRpcLayer,
                ..Default::default()
            },
            None,
        );
        assert!(
            sharded_plan.estimated_cluster_tok_per_sec < 1.0,
            "27B 3-node ADB pipeline must not over-predict: {}",
            sharded_plan.estimated_cluster_tok_per_sec
        );

        // 2. Small 1.5B model on 4 GB VRAM Master auto-prunes slow ADB workers in Auto mode
        let small = sample_card(24, 50.0, ModelArchMode::Dense, None);
        let auto_plan =
            compute_cluster_plan(&small, &[master, p1, p2], &ModelLoadConfig::default(), None);
        assert!(auto_plan.worker_endpoints.is_empty());
        assert!(!auto_plan.cli_args.iter().any(|a| a == "--rpc"));
        assert!(auto_plan.plan_explanation.contains("ReplicaPool"));
    }

    #[test]
    fn disk_estimates_only_affect_fully_measured_lazy_streaming_plans() {
        let card = sample_card(24, 100.0, ModelArchMode::Dense, None);
        let master = master_node(32768.0, 8192.0);
        let worker = android_worker("w1", 8192.0, LinkTransport::UsbC, 2.0, 32.0);
        let cfg = ModelLoadConfig {
            execution_topology: ExecutionTopology::ShardedRpcLayer,
            ..Default::default()
        };
        let resident_baseline =
            compute_cluster_plan(&card, &[master.clone(), worker.clone()], &cfg, None);
        let mut measured_master = master.clone();
        measured_master.disk_read_seq_mbps = Some(800.0);
        measured_master.disk_read_rnd_mbps = Some(400.0);
        let mut measured_worker = worker.clone();
        measured_worker.disk_read_seq_mbps = Some(300.0);
        measured_worker.disk_read_rnd_mbps = Some(150.0);
        let resident_measured = compute_cluster_plan(
            &card,
            &[measured_master.clone(), measured_worker.clone()],
            &cfg,
            None,
        );
        assert_eq!(
            resident_baseline.estimated_cluster_tok_per_sec,
            resident_measured.estimated_cluster_tok_per_sec
        );
        assert_eq!(
            resident_baseline
                .nodes
                .iter()
                .map(|node| node.layer_count)
                .collect::<Vec<_>>(),
            resident_measured
                .nodes
                .iter()
                .map(|node| node.layer_count)
                .collect::<Vec<_>>()
        );

        let mut lazy_card = card.clone();
        lazy_card.file_size_mb = 4096.0;
        lazy_card.lazy_engram_mb = 2048.0;
        lazy_card.lazy_engram_external = true;
        let lazy_cfg = ModelLoadConfig {
            lazy_mode: Some("on".to_string()),
            ..cfg
        };
        let lazy_unknown = compute_cluster_plan(
            &lazy_card,
            &[master.clone(), worker.clone()],
            &lazy_cfg,
            None,
        );
        let lazy_measured = compute_cluster_plan(
            &lazy_card,
            &[measured_master.clone(), measured_worker.clone()],
            &lazy_cfg,
            None,
        );
        assert!(
            lazy_measured.estimated_cluster_tok_per_sec
                < lazy_unknown.estimated_cluster_tok_per_sec,
            "measured streaming I/O must add cost only to lazy-engram stages"
        );

        let lazy_mixed =
            compute_cluster_plan(&lazy_card, &[measured_master, worker], &lazy_cfg, None);
        assert_eq!(
            lazy_unknown.estimated_cluster_tok_per_sec, lazy_mixed.estimated_cluster_tok_per_sec,
            "one unknown node must preserve the fallback for the whole plan"
        );
    }

    #[test]
    fn quant_cost_model_preserves_measured_defaults_and_unknown_fallbacks() {
        let mut android = android_worker("android", 8192.0, LinkTransport::UsbC, 2.0, 32.0);
        for quant in ["Q4_0", "Q8_0", "F16", "F32"] {
            assert_eq!(quant_cost_class(quant), QuantCostClass::KleidiAiAccelerated);
            assert_eq!(base_node_eta(&android, quant), 0.30);
        }
        for quant in ["Q4_K_M", "IQ4_XS", "IQ2_XXS", "Q2_0", "TQ1_0", "UNKNOWN"] {
            assert_eq!(quant_cost_class(quant), QuantCostClass::GenericNeon);
            assert_eq!(base_node_eta(&android, quant), 0.12);
        }
        android.compute_tflops = 0.5;
        assert_eq!(base_node_eta(&android, "Q4_0"), 0.12);

        let mut linux = android.clone();
        linux.os = NodeOs::Linux;
        assert_eq!(base_node_eta(&linux, "IQ4_XS"), 0.35);

        let master = master_node(16384.0, 8192.0);
        assert_eq!(base_node_eta(&master, "IQ4_XS"), 0.65);
    }

    #[test]
    fn speculative_modes_emit_valid_stock_llama_cpp_flags() {
        let card = sample_card(24, 100.0, ModelArchMode::Dense, None);
        let master = master_node(16384.0, 8192.0);
        for mode in [
            SpeculativeMode::Off,
            SpeculativeMode::NativeMtp,
            SpeculativeMode::PromptLookupNgram,
            SpeculativeMode::ExternalDraft,
        ] {
            let cfg = ModelLoadConfig {
                speculative_mode: mode,
                draft_model_path: if mode == SpeculativeMode::ExternalDraft {
                    Some("draft.gguf".to_string())
                } else {
                    None
                },
                ..Default::default()
            };
            let plan = compute_cluster_plan(&card, std::slice::from_ref(&master), &cfg, None);
            assert!(
                validate_stock_llama_cpp_flags(&plan.cli_args).is_ok(),
                "mode {:?} produced invalid flags: {:?}",
                mode,
                plan.cli_args
            );
            assert!(
                !plan
                    .cli_args
                    .windows(2)
                    .any(|w| w[0] == "-sm" && (w[1] == "mtp" || w[1] == "ngram")),
                "invalid -sm speculative flag emitted"
            );
            if mode == SpeculativeMode::ExternalDraft {
                assert!(
                    !plan.cli_args.iter().any(|arg| arg == "--spec-type"),
                    "ordinary auto drafts must preserve llama.cpp metadata detection"
                );
            }
        }

        // Distributed RPC auto-enables zero-VRAM ngram-mod RTT amortization and pins external drafts locally.
        let big_card = sample_card(48, 250.0, ModelArchMode::Dense, None);
        let mut master_with_gpu = master.clone();
        master_with_gpu.local_gpus = crate::hardware::parse_llama_list_devices(
            "Available devices:\n  Vulkan0: NVIDIA GeForce RTX 3050 Laptop GPU (8192 MiB, 7500 MiB free)\n",
            16384.0,
        );
        let worker = android_worker("w1", 8192.0, LinkTransport::UsbC, 2.0, 32.0);
        let mut ext_cfg = ModelLoadConfig {
            speculative_mode: SpeculativeMode::ExternalDraft,
            draft_model_path: Some("tiny-draft.gguf".to_string()),
            spec_stack_ngram_mod: true,
            spec_draft_p_min: Some(0.65),
            spec_ngram_mod_n_match: Some(0),
            ..Default::default()
        };
        ext_cfg.execution_topology = ExecutionTopology::ShardedRpcLayer;
        let rpc_ext = compute_cluster_plan(
            &big_card,
            &[master_with_gpu.clone(), worker.clone()],
            &ext_cfg,
            None,
        );
        assert!(validate_stock_llama_cpp_flags(&rpc_ext.cli_args).is_ok());
        assert!(rpc_ext
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--spec-type" && w[1] == "draft-simple,ngram-mod"));
        assert!(rpc_ext.cli_args.iter().any(|a| a == "-devd"));
        assert!(rpc_ext.cli_args.iter().any(|a| a == "-ngld"));
        assert!(rpc_ext
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--spec-ngram-mod-n-match" && w[1] == "1"));

        let mut dflash_cfg = ext_cfg.clone();
        dflash_cfg.draft_model_path =
            Some("C:/models/dflash-Qwen4-35B-A3B-Q4_K_M.gguf".to_string());
        dflash_cfg.spec_ngram_mod_n_match = Some(1025);
        let dflash_plan = compute_cluster_plan(
            &big_card,
            &[master_with_gpu.clone(), worker.clone()],
            &dflash_cfg,
            None,
        );
        assert!(dflash_plan
            .cli_args
            .windows(2)
            .any(|w| { w[0] == "--spec-type" && w[1] == "draft-dflash,ngram-mod" }));
        assert_eq!(
            dflash_plan
                .cli_args
                .iter()
                .filter(|arg| *arg == "--spec-ngram-mod-n-match")
                .count(),
            1
        );
        assert!(dflash_plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--spec-ngram-mod-n-match" && w[1] == "1024"));
        assert!(validate_stock_llama_cpp_flags(&dflash_plan.cli_args).is_ok());

        let no_ngram_cfg = ModelLoadConfig {
            spec_ngram_mod_n_match: Some(16),
            ..Default::default()
        };
        let no_ngram_plan = compute_cluster_plan(&card, &[master], &no_ngram_cfg, None);
        assert!(!no_ngram_plan
            .cli_args
            .iter()
            .any(|arg| arg == "--spec-ngram-mod-n-match"));
    }

    #[test]
    fn lora_adapters_emit_valid_flags_and_reject_unparseable_paths() {
        let card = sample_card(24, 100.0, ModelArchMode::Dense, None);
        let master = master_node(16384.0, 8192.0);
        let cfg = ModelLoadConfig {
            lora_adapters: vec![
                LoraAdapterConfig {
                    path: "C:/models/first.gguf".to_string(),
                    scale: 1.0,
                },
                LoraAdapterConfig {
                    path: "models/second.gguf".to_string(),
                    scale: 1.0,
                },
                LoraAdapterConfig {
                    path: "models/scaled.gguf".to_string(),
                    scale: 0.5,
                },
            ],
            ..Default::default()
        };
        let plan = compute_cluster_plan(&card, &[master], &cfg, None);
        let lora_paths: Vec<&str> = plan
            .cli_args
            .windows(2)
            .filter(|args| args[0] == "--lora")
            .map(|args| args[1].as_str())
            .collect();
        assert_eq!(
            lora_paths,
            vec!["C:/models/first.gguf", "models/second.gguf"]
        );
        assert!(plan
            .cli_args
            .windows(2)
            .any(|args| args[0] == "--lora-scaled" && args[1] == "models/scaled.gguf:0.5"));
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());

        for invalid in [
            LoraAdapterConfig {
                path: "C:/models/scaled.gguf".to_string(),
                scale: 0.5,
            },
            LoraAdapterConfig {
                path: "models/a,b.gguf".to_string(),
                scale: 1.0,
            },
            LoraAdapterConfig {
                path: "models/zero.gguf".to_string(),
                scale: 0.0,
            },
            LoraAdapterConfig {
                path: " ".to_string(),
                scale: 1.0,
            },
        ] {
            assert!(validate_lora_adapters_for_emission(&[invalid]).is_err());
        }
    }

    #[test]
    fn general_moe_promotes_hot_layers_on_spare_cuda_vram_and_supports_asymmetric_kv() {
        let mut card = sample_card(32, 320.0, ModelArchMode::MoE, None);
        card.file_size_mb = 12_800.0;
        card.lazy_engram_mb = 0.0;
        for prof in &mut card.per_layer_profiles {
            prof.attention_weight_mb = 32.0;
            prof.ffn_or_expert_weight_mb = 288.0;
            prof.kv_cache_mb = 8.0;
        }
        let mut master = master_node(32_768.0, 6_144.0);
        master.local_gpus = vec![crate::hardware::LocalGpuDevice {
            dev_id: "CUDA0".to_string(),
            name: "NVIDIA GeForce RTX 3060 6GB".to_string(),
            is_discrete: true,
            total_mb: 6_144.0,
            free_mb: 5_600.0,
        }];
        let mut cfg = ModelLoadConfig::for_card(&card);
        cfg.kv_cache_quant_v = Some("q4_0".to_string());
        let plan = compute_cluster_plan(&card, &[master], &cfg, None);
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());
        assert!(
            plan.cli_args.iter().any(|a| a == "-ncmoe"),
            "spare CUDA VRAM should promote hot MoE layers via -ncmoe even when lazy_engram_mb == 0: {:?}",
            plan.cli_args
        );
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-ctk" && w[1] == "q8_0"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-ctv" && w[1] == "q4_0"));
        assert!(
            plan.cli_args.iter().any(|a| a == "--no-kv-unified"),
            "q4_0 quantized V cache on -np 1 should disable --kv-unified: {:?}",
            plan.cli_args
        );
    }

    #[test]
    fn dp_partition_solver_handles_skewed_moe_and_drops_slow_worker() {
        // Skewed layers: prefix layers heavy (600 MB), tail layers lighter (120 MB)
        let mut costs = Vec::with_capacity(24);
        for i in 0..24 {
            costs.push(if i < 12 { 600.0 } else { 120.0 });
        }
        let dp_nodes = [
            PartitionNodeSpec {
                pinned: 500.0,
                cap: 10_000.0,
                target_layers: 12,
                eff_bw_gbps: 150.0,
                remote_fixed_ms: 0.0,
            },
            PartitionNodeSpec {
                pinned: 0.0,
                cap: 4_000.0,
                target_layers: 6,
                eff_bw_gbps: 14.0,
                remote_fixed_ms: 4.0,
            },
            PartitionNodeSpec {
                pinned: 0.0,
                cap: 4_000.0,
                target_layers: 6,
                eff_bw_gbps: 2.0,
                remote_fixed_ms: 180.0,
            },
        ];

        let counts = solve_optimal_contiguous_partition(&costs, &dp_nodes, true, 1)
            .expect("skewed partition should fit");
        assert_eq!(counts.iter().sum::<u32>(), 24);
        assert!(
            counts[0] >= 12,
            "fast Master should hold heavy prefix layers: {:?}",
            counts
        );
        assert_eq!(
            counts[2], 0,
            "high-RTT slow worker should receive 0 layers: {:?}",
            counts
        );
    }

    #[test]
    fn rpc_plan_disables_prompt_ram_cache_to_avoid_issue_26128() {
        let card = sample_card(40, 150.0, ModelArchMode::Dense, None);
        let nodes = vec![
            master_node(8_000.0, 0.0),
            android_worker("w1", 8_192.0, LinkTransport::UsbC, 2.0, 32.0),
        ];

        let cfg = ModelLoadConfig {
            kv_unified: false,
            ..Default::default()
        };
        let rpc_plan = compute_cluster_plan(&card, &nodes, &cfg, None);
        assert!(rpc_plan.rpc_endpoints_csv.is_some());
        assert!(rpc_plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--cache-ram" && w[1] == "0"));
        assert!(
            !rpc_plan.cli_args.iter().any(|a| a == "--cache-reuse"),
            "cache-reuse is inert when cache-ram=0"
        );
        assert!(validate_stock_llama_cpp_flags(&rpc_plan.cli_args).is_ok());

        let local_only = compute_cluster_plan(&card, &[master_node(8_000.0, 0.0)], &cfg, None);
        assert!(local_only.rpc_endpoints_csv.is_none());
        assert!(!local_only.cli_args.iter().any(|a| a == "--cache-ram"));
    }

    #[test]
    fn large_moe_offloads_full_attention_on_cuda_4gb_dgpu_without_nkvo() {
        let mut card = sample_card(40, 764.0, ModelArchMode::MoE, None);
        card.file_size_mb = 30552.0;
        card.expert_count = 256;
        card.expert_used_count = 8;
        for prof in &mut card.per_layer_profiles {
            prof.attention_weight_mb = 42.0;
            prof.ffn_or_expert_weight_mb = 722.0;
            prof.kv_cache_mb = 8.0;
        }
        let mut master = master_node(32094.0, 4095.0);
        master.local_gpus = vec![crate::hardware::LocalGpuDevice {
            dev_id: "CUDA0".to_string(),
            name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
            is_discrete: true,
            total_mb: 4095.0,
            free_mb: 3305.0,
        }];
        let cfg = ModelLoadConfig::for_card(&card);
        let plan = compute_cluster_plan(&card, &[master], &cfg, None);
        assert!(!plan.auto_nkvo, "CUDA 4 GB dGPU must keep KV in VRAM");
        assert_eq!(plan.device_list_arg.as_deref(), Some("CUDA0"));
        assert!(
            plan.cli_args
                .windows(2)
                .any(|w| w[0] == "-ngl" && w[1] == "40"),
            "all 40 attention layers fit in CUDA0 VRAM: {:?}",
            plan.cli_args
        );
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-ot" && w[1] == ".ffn_.*_exps.=CPU"));
    }

    #[test]
    fn qwen4_nvme_engram_and_strata_mtp_fits_master_with_lazy_mmap_on() {
        let mut card = sample_card(40, 480.0, ModelArchMode::MoE, None);
        card.file_size_mb = 30552.0;
        card.lazy_engram_mb = 10986.6;
        card.master_pinned_overhead_mb = 520.0;
        card.has_native_mtp = true;
        card.expert_count = 256;
        card.expert_used_count = 8;
        for prof in &mut card.per_layer_profiles {
            prof.attention_weight_mb = 42.0;
            prof.ffn_or_expert_weight_mb = 438.0;
            prof.total_weight_mb = 480.0;
            prof.kv_cache_mb = 4.0;
        }
        let mut master = master_node(32094.0, 4096.0);
        master.local_gpus = vec![crate::hardware::LocalGpuDevice {
            dev_id: "CUDA0".to_string(),
            name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
            is_discrete: true,
            total_mb: 4096.0,
            free_mb: 3962.0,
        }];
        let mut worker = android_worker("s21fe", 7299.0, LinkTransport::UsbC, 2.5, 32.0);
        worker.native_rpc_ready = true;
        worker.ggml_rpc_port = Some(51055);

        let cfg = ModelLoadConfig::for_card(&card);
        assert_eq!(cfg.lazy_mode.as_deref(), Some("on"));
        assert_eq!(cfg.speculative_mode, SpeculativeMode::NativeMtp);
        assert_eq!(cfg.draft_max_tokens, 3);
        assert_eq!(cfg.context_length, 8192);

        let plan = compute_cluster_plan(&card, &[master, worker], &cfg, None);
        assert!(
            plan.fits_safely,
            "30.5 GB model with 11 GB NVMe lazy engram must fit 32 GB Master cleanly: {:?}",
            plan.does_not_fit_reason
        );
        assert_eq!(plan.overflow_mb, 0.0);
        assert!(
            plan.worker_endpoints.is_empty(),
            "Auto topology should keep slow ADB worker on standby when Master fits solo"
        );
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-lm" && w[1] == "mmap"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-lzm" && w[1] == "on"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--spec-type" && w[1] == "draft-mtp"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--spec-draft-n-max" && w[1] == "3"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-ub" && w[1] == "512"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-tb" && w[1] == "16"));
        // 4 GB GPUs must NOT auto-enable --moe-cache-mib (A/B benchmark showed -20%..-59%)
        assert!(!plan.cli_args.iter().any(|a| a == "--moe-cache-mib"));
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());

        // 8 GB CUDA GPU with large surplus VRAM auto-enables Strata --moe-cache-mib cleanly
        let mut master_8gb = master_node(32094.0, 8192.0);
        master_8gb.local_gpus = vec![crate::hardware::LocalGpuDevice {
            dev_id: "CUDA0".to_string(),
            name: "NVIDIA RTX 4060".to_string(),
            is_discrete: true,
            total_mb: 8192.0,
            free_mb: 7600.0,
        }];
        let plan_8gb = compute_cluster_plan(&card, &[master_8gb], &cfg, None);
        assert!(plan_8gb.cli_args.iter().any(|a| a == "--moe-cache-mib"));
        assert!(validate_stock_llama_cpp_flags(&plan_8gb.cli_args).is_ok());
    }

    #[test]
    fn explicit_threads_above_16_do_not_panic_during_batch_thread_planning() {
        let mut card = sample_card(4, 512.0, ModelArchMode::Dense, None);
        card.lazy_engram_mb = 512.0;
        let master = master_node(32768.0, 0.0);
        let mut cfg = ModelLoadConfig::for_card(&card);
        cfg.threads = Some(32);
        let plan = compute_cluster_plan(&card, &[master], &cfg, None);
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-t" && w[1] == "32"));
        assert!(plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-tb" && w[1] == "32"));
        assert!(validate_stock_llama_cpp_flags(&plan.cli_args).is_ok());
    }

    #[test]
    fn forced_no_mmap_keeps_engram_resident_and_never_emits_lazy_mode() {
        let mut card = sample_card(40, 480.0, ModelArchMode::MoE, None);
        card.file_size_mb = 20000.0;
        card.lazy_engram_mb = 2000.0;
        card.master_pinned_overhead_mb = 500.0;
        let master = master_node(65536.0, 0.0);
        let mut cfg = ModelLoadConfig::for_card(&card);
        cfg.lazy_mode = Some("on".to_string());

        let streamed = compute_cluster_plan(&card, &[master_node(65536.0, 0.0)], &cfg, None);
        cfg.force_no_mmap = Some(true);
        let no_mmap = compute_cluster_plan(&card, &[master], &cfg, None);
        assert!(no_mmap.use_no_mmap);
        assert!(no_mmap
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-lm" && w[1] == "none"));
        assert!(!no_mmap.cli_args.iter().any(|a| a == "-lzm"));
        assert!(
            (no_mmap.total_model_need_mb - streamed.total_model_need_mb - 2000.0).abs() < 0.5,
            "no_mmap={} streamed={} delta={}",
            no_mmap.total_model_need_mb,
            streamed.total_model_need_mb,
            no_mmap.total_model_need_mb - streamed.total_model_need_mb
        );
        assert!(validate_stock_llama_cpp_flags(&no_mmap.cli_args).is_ok());
    }

    #[test]
    fn auto_lazy_mode_below_4gib_is_accounted_as_resident() {
        let mut card = sample_card(40, 480.0, ModelArchMode::MoE, None);
        card.file_size_mb = 20000.0;
        card.lazy_engram_mb = 512.0;
        card.master_pinned_overhead_mb = 500.0;
        let master = master_node(65536.0, 0.0);
        let mut cfg = ModelLoadConfig::for_card(&card);
        cfg.lazy_mode = Some("on".to_string());
        let on_plan = compute_cluster_plan(&card, std::slice::from_ref(&master), &cfg, None);
        cfg.lazy_mode = Some("auto".to_string());
        let auto_plan = compute_cluster_plan(&card, &[master], &cfg, None);
        assert!((auto_plan.total_model_need_mb - on_plan.total_model_need_mb - 512.0).abs() < 0.5);
        assert!(validate_stock_llama_cpp_flags(&auto_plan.cli_args).is_ok());
    }

    #[test]
    fn qwen4_auto_topology_prefers_nvme_streaming_solo_over_slow_usb_when_94pct_fits() {
        let mut card = sample_card(41, 460.0, ModelArchMode::MoE, None);
        card.file_size_mb = 30552.0;
        card.lazy_engram_mb = 10986.6;
        card.master_pinned_overhead_mb = 735.0;
        card.has_native_mtp = true;
        card.expert_count = 256;
        card.expert_used_count = 8;
        for (i, prof) in card.per_layer_profiles.iter_mut().enumerate() {
            prof.attention_weight_mb = 32.0;
            prof.ffn_or_expert_weight_mb = 425.0;
            prof.total_weight_mb = 457.0;
            prof.kv_cache_mb = if (i + 1) % 4 == 0 { 8.5 } else { 2.0 };
        }
        let mut master = master_node(32094.0, 4095.0);
        master.available_ram_mb = 19971.0;
        master.vram_free_mb = 2111.0;
        master.temp_c = 75.5;
        master.local_gpus = vec![crate::hardware::LocalGpuDevice {
            dev_id: "CUDA0".to_string(),
            name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
            is_discrete: true,
            total_mb: 4095.0,
            free_mb: 3305.0,
        }];
        let mut samsung = android_worker("samsung", 7299.0, LinkTransport::UsbC, 5.4, 25.5);
        samsung.ggml_rpc_port = Some(51055);
        let mut redmi = android_worker("redmi", 3548.0, LinkTransport::UsbC, 5.6, 24.1);
        redmi.ggml_rpc_port = Some(51062);

        let cfg = ModelLoadConfig::for_card(&card);
        let auto_plan = compute_cluster_plan(
            &card,
            &[master.clone(), samsung.clone(), redmi.clone()],
            &cfg,
            None,
        );
        assert!(
            auto_plan.worker_endpoints.is_empty(),
            "Auto topology should avoid slow USB slowdown when 94% fits Master mmap+NVMe: workers={:?}",
            auto_plan.worker_endpoints
        );
        assert!(auto_plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "--spec-type" && w[1] == "draft-mtp"));
        assert!(auto_plan
            .cli_args
            .windows(2)
            .any(|w| w[0] == "-lzm" && w[1] == "on"));

        let mut sharded_cfg = cfg;
        sharded_cfg.execution_topology = ExecutionTopology::ShardedRpcLayer;
        let sharded_plan =
            compute_cluster_plan(&card, &[master, samsung, redmi], &sharded_cfg, None);
        assert!(!sharded_plan.worker_endpoints.is_empty());
    }
}
