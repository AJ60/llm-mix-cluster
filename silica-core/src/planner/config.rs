//! Model load configuration surface: `ModelLoadConfig` (UI/CLI-tunable fields,
//! per-card defaults), execution topology, LoRA adapter validation, and the
//! manual tensor-split serde bridge (list-or-CSV string).

use crate::speculative::SpeculativeMode;
use serde::{Deserialize, Serialize};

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
    match value {
        Some(Split::List(list)) => {
            if list.iter().any(|v| !v.is_finite() || *v < 0.0) {
                return Err(serde::de::Error::custom(
                    "manualTensorSplit values must be finite and non-negative",
                ));
            }
            if list.is_empty() {
                Ok(None)
            } else {
                Ok(Some(list))
            }
        }
        Some(Split::Text(text)) => {
            let mut parts = Vec::new();
            for raw in text.split(|c: char| c == ',' || c.is_whitespace()) {
                let token = raw.trim();
                if token.is_empty() {
                    continue;
                }
                let parsed = token.parse::<f64>().map_err(|_| {
                    serde::de::Error::custom(format!(
                        "Invalid number '{}' in manualTensorSplit",
                        token
                    ))
                })?;
                if !parsed.is_finite() || parsed < 0.0 {
                    return Err(serde::de::Error::custom(format!(
                        "manualTensorSplit value '{}' must be finite and non-negative",
                        token
                    )));
                }
                parts.push(parsed);
            }
            if parts.is_empty() {
                Ok(None)
            } else {
                Ok(Some(parts))
            }
        }
        None => Ok(None),
    }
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
    #[serde(skip)]
    pub ubatch_size_auto_vulkan: bool,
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
    #[serde(default, alias = "minLayersPerWorker")]
    pub min_layers_per_worker: Option<u32>,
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
            cfg.ubatch_size_auto_vulkan = true;
        } else if card.arch_mode == crate::gguf::ModelArchMode::Dense
            && card.file_size_mb <= 8000.0
            && !native_ternary
        {
            // Measured +21% decode / +6% prompt on RTX 3050 CUDA0 with Nanbeige4.3-3B (f16 KV, -fa on).
            cfg.ubatch_size = 512;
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
            ubatch_size_auto_vulkan: false,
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
            min_layers_per_worker: Some(2),
        }
    }
}
