//! Rust port of the client tuning advisor: adaptive load factor, health score and per-worker auto-config.
//! Kept dependency-free (serde_json only) so it can ride inside the existing /api/cluster/state JSON.

use crate::gguf::GgufModelCard;
use crate::planner::{LiveNodeInput, ModelLoadConfig};
use serde::Serialize;
use serde_json::{json, Value};

const TEMP_THRESHOLD_C: f64 = 40.0;
const HOT_THRESHOLD_C: f64 = 48.0;
const CRITICAL_THRESHOLD_C: f64 = 52.0;

/// Per-node tuning the master returns in the register reply's `recommendedConfig`.
///
/// Both producers (this advisor's `workerConfigs` and the register fallback in
/// `build_register_worker_payload`) build this struct, so the wire keys exist in
/// exactly one place. Optional fields are omitted rather than sent as `null`, so
/// a fallback config carries only the fields it can fill in.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRecommendedConfig {
    pub node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub recommended_threads: u32,
    pub recommended_safe_ram_pct: u32,
    pub recommended_context_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_allocation_scale: Option<f64>,
    pub adaptive_load_factor: f64,
    pub concurrency_cap: u32,
    pub concurrency_capped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_priority: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefer_gpu: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assigned_layers: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_start: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_end: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allocated_mb: Option<u32>,
    pub thermal_policy: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AdaptiveLoadFactor {
    pub factor: f64,
    pub effective_temp_c: f64,
    pub capped: bool,
    pub cap: u32,
    pub band: &'static str,
    pub reason: String,
}

pub fn calculate_adaptive_load_factor(
    temp_c: f64,
    headroom: f64,
    base_concurrency: u32,
) -> AdaptiveLoadFactor {
    let base = base_concurrency.max(1);
    let effective = if !temp_c.is_finite() {
        // Non-finite telemetry (NaN/Inf) indicates a broken sensor reading; throttle
        // conservatively rather than treating it as a cool 34C device.
        HOT_THRESHOLD_C + 1.0
    } else if temp_c > 0.0 {
        temp_c
    } else {
        34.0
    };
    let rounded = (effective * 10.0).round() / 10.0;

    if effective < TEMP_THRESHOLD_C {
        return AdaptiveLoadFactor {
            factor: 1.0,
            effective_temp_c: rounded,
            capped: false,
            cap: base,
            band: "nominal",
            reason: format!(
                "Device {:.1}C < 40C - Adaptive Load Factor 1.00 (uncapped {} threads)",
                effective, base
            ),
        };
    }
    if effective >= CRITICAL_THRESHOLD_C || (headroom >= 1.0 && effective >= HOT_THRESHOLD_C) {
        return AdaptiveLoadFactor {
            factor: 0.0,
            effective_temp_c: rounded,
            capped: true,
            cap: 1,
            band: "critical_shed",
            reason: format!(
                "Critical heat {:.1}C (>=52C) - Adaptive Load Factor 0.00 (capped to 1 thread)",
                effective
            ),
        };
    }
    if effective > HOT_THRESHOLD_C {
        let progress = (effective - HOT_THRESHOLD_C) / (CRITICAL_THRESHOLD_C - HOT_THRESHOLD_C);
        let raw = (0.45 - progress * 0.25).clamp(0.2, 0.45);
        let factor = (raw * 100.0).round() / 100.0;
        let computed = (base as f64 * factor).floor().max(1.0) as u32;
        let cap = computed.min(if effective >= 50.0 { 1 } else { 2 });
        return AdaptiveLoadFactor {
            factor,
            effective_temp_c: rounded,
            capped: true,
            cap,
            band: "hot_throttle",
            reason: format!("Internal heat {:.1}C (>48C) - Adaptive Load Factor {:.2} (concurrency capped {} -> {})", effective, factor, base, cap),
        };
    }
    let progress = (effective - TEMP_THRESHOLD_C) / (HOT_THRESHOLD_C - TEMP_THRESHOLD_C);
    let penalty = if headroom >= 0.85 { 0.1 } else { 0.0 };
    let raw = (0.9 - progress * 0.45 - penalty).clamp(0.45, 0.9);
    let factor = (raw * 100.0).round() / 100.0;
    let mut cap = (base as f64 * factor).floor().max(1.0) as u32;
    if base > 1 && cap >= base {
        cap = base.saturating_sub(1).max(1);
    }
    AdaptiveLoadFactor {
        factor,
        effective_temp_c: rounded,
        capped: true,
        cap,
        band: "warm_cap",
        reason: format!(
            "Device {:.1}C >= 40C - Adaptive Load Factor {:.2} (concurrency capped {} -> {})",
            effective, factor, base, cap
        ),
    }
}

fn as_f64(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(0.0)
}

fn as_u32(value: Option<&Value>, default: u32) -> u32 {
    value
        .and_then(Value::as_u64)
        .map(|v| u32::try_from(v).unwrap_or(u32::MAX))
        .unwrap_or(default)
}

fn push_item(
    items: &mut Vec<Value>,
    id: &str,
    severity: &str,
    title: impl Into<String>,
    detail: impl Into<String>,
    impact: &str,
) {
    items.push(json!({
        "id": id, "severity": severity, "title": title.into(), "detail": detail.into(), "impact": impact
    }));
}

pub fn analyze(
    plan: &Value,
    card: &GgufModelCard,
    cfg: &ModelLoadConfig,
    nodes: &[LiveNodeInput],
) -> Value {
    let plan_nodes = plan
        .get("nodes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let master_node = plan_nodes
        .iter()
        .find(|n| n.get("role").and_then(Value::as_str) == Some("Master"))
        .or_else(|| plan_nodes.first());
    let workers: Vec<&Value> = plan_nodes
        .iter()
        .filter(|n| n.get("role").and_then(Value::as_str) == Some("Worker"))
        .collect();

    let master_vram_mb = as_f64(master_node.and_then(|n| n.get("vramTotalMb")))
        .max(as_f64(master_node.and_then(|n| n.get("vramFreeMb"))));
    let master_cores = as_u32(master_node.and_then(|n| n.get("physicalCores")), 6).max(2);
    let is_ternary = card.quant_label.starts_with("TQ");
    let mut penalty = 0i32;
    let mut items: Vec<Value> = Vec::new();
    let mut patch = serde_json::Map::new();

    // 1. Context / TTFT bottleneck.
    if (card.arch_mode == crate::gguf::ModelArchMode::Ternary || card.estimated_params_b >= 20.0)
        && cfg.context_length > 4096
    {
        penalty += if master_vram_mb > 0.0 && master_vram_mb <= 4300.0 {
            28
        } else {
            16
        };
        patch.insert("contextLength".into(), json!(4096));
        push_item(
            &mut items,
            "reduce-context-ttft",
            if master_vram_mb > 0.0 && master_vram_mb <= 4300.0 { "critical" } else { "warning" },
            format!("Reduce Context (-c {} -> 4,096) for faster TTFT", cfg.context_length),
            format!(
                "{} ({:.1}B) at {} tokens needs {} MB KV cache; reducing context cuts TTFT and VRAM pressure.",
                card.name, card.estimated_params_b, cfg.context_length,
                as_f64(plan.get("kvCacheTotalMb"))
            ),
            "Faster TTFT and lower VRAM pressure",
        );
    }

    // 2. Explicit physical thread count.
    let master_os = master_node
        .and_then(|n| n.get("osType"))
        .and_then(Value::as_str)
        .unwrap_or("linux");
    let recommended_threads = master_cores.clamp(2, if master_os == "windows" { 12 } else { 16 });
    let cfg_threads = cfg.threads.unwrap_or(0);
    if cfg_threads == 0 || cfg_threads > master_cores * 3 / 2 || cfg_threads < 2 {
        penalty += 14;
        patch.insert("threads".into(), json!(recommended_threads));
        push_item(
            &mut items,
            "pin-physical-threads",
            "warning",
            format!("Pin CPU Threads (-t {}) to physical cores", recommended_threads),
            format!("Unpinned or oversubscribed threads cause SMT contention. Pinning to {} physical cores maximizes memory bandwidth.", recommended_threads),
            "+25-45% token generation on hybrid CPU+GPU layers",
        );
    }

    // 3. Ternary non-native flash attention / KV quant.
    if card.arch_mode == crate::gguf::ModelArchMode::Ternary
        && !is_ternary
        && !cfg.flash_attn
        && master_vram_mb > 0.0
    {
        penalty += 22;
        patch.insert("enableFlashAttn".into(), json!(true));
        patch.insert("kvCacheQuant".into(), json!("q8_0"));
        push_item(
            &mut items,
            "enable-ternary-fa",
            "critical",
            format!("Enable FlashAttention for {} Ternary GPU offload", card.quant_label),
            format!("{} uses standard {} weights, not native TQ1_0; FlashAttention unlocks quantized Q8_0 KV on CUDA.", card.name, card.quant_label),
            "Eliminates GPU stall and unlocks CUDA attention kernels",
        );
    }

    // 4. 4 GB VRAM headroom: manual ngl and batch size.
    if master_vram_mb > 0.0 && master_vram_mb <= 4300.0 {
        let safe_ngl = as_u32(master_node.and_then(|n| n.get("nglLayers")), 0);
        if let Some(manual) = cfg.gpu_offload_layers {
            if manual > safe_ngl {
                penalty += 30;
                patch.insert("gpuOffloadLayers".into(), Value::Null);
                push_item(
                    &mut items,
                    "clamp-vram-ngl",
                    "critical",
                    format!("Manual -ngl {} exceeds 4 GB VRAM ({}L safe max)", manual, safe_ngl),
                    "Exceeding dedicated VRAM spills weights into shared memory over PCIe, collapsing GPU utilization.",
                    "Prevents WDDM PCIe thrashing",
                );
            }
        }
        if cfg.batch_size > 512
            && (card.file_size_mb >= 8000.0
                || card.arch_mode == crate::gguf::ModelArchMode::Ternary)
        {
            penalty += 10;
            patch.insert("batchSize".into(), json!(512));
            patch.insert("ubatchSize".into(), json!(256));
            push_item(
                &mut items,
                "tune-batch-4gb",
                "warning",
                "Tune Prompt Batch (-b 512 -ub 256) for 4 GB VRAM scratch budget",
                "Lower batch scratch leaves VRAM room for extra GPU layers and avoids prompt-eval stalls.",
                "Smoother TTFT and lower peak VRAM",
            );
        }
    }

    // 5. Per-worker adaptive configs.
    let mut cluster_alf = 1.0f64;
    let mut worker_configs = serde_json::Map::new();
    for plan_node in &workers {
        let node_id = plan_node
            .get("nodeId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let label = plan_node
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&node_id)
            .to_string();
        let is_android = plan_node.get("osType").and_then(Value::as_str) == Some("android");
        let input = nodes.iter().find(|n| n.node_id == node_id);
        let plan_temp = as_f64(plan_node.get("tempC"));
        let input_temp = input.map(|n| n.temp_c).unwrap_or(0.0);
        let temp_c = if !plan_temp.is_finite() {
            plan_temp
        } else if !input_temp.is_finite() {
            input_temp
        } else {
            plan_temp.max(input_temp)
        };
        let headroom = input.map(|n| n.thermal_headroom).unwrap_or(0.0);
        let raw_cores = as_u32(plan_node.get("physicalCores"), 4).max(2);
        let base = if is_android {
            raw_cores.clamp(2, 6)
        } else {
            raw_cores.clamp(2, 12)
        };
        let alf = calculate_adaptive_load_factor(temp_c, headroom, base);
        cluster_alf = cluster_alf.min(alf.factor);

        let thermal_policy = if alf.effective_temp_c >= 41.5 {
            "cooldown"
        } else if alf.effective_temp_c >= 39.0 {
            "balanced"
        } else {
            "performance"
        };
        let over_hot = alf.effective_temp_c > HOT_THRESHOLD_C;
        let critical = alf.effective_temp_c >= CRITICAL_THRESHOLD_C;
        let allocated_layers = as_u32(plan_node.get("allocatedLayers"), 0);
        let (recommended_threads, safe_ram_pct, context_tokens, load_scale, priority, prefer_gpu) =
            if is_android {
                let policy_threads = if critical {
                    1
                } else if over_hot {
                    if alf.effective_temp_c >= 50.0 {
                        1
                    } else {
                        2
                    }
                } else {
                    match thermal_policy {
                        "cooldown" => 2,
                        "balanced" => base.saturating_sub(2).max(2),
                        _ => base,
                    }
                };
                let threads = if alf.capped {
                    policy_threads.min(alf.cap)
                } else {
                    policy_threads
                };
                let ram_pct = if as_u32(plan_node.get("totalRamMb"), 0) <= 2048 {
                    40
                } else if critical {
                    25
                } else if over_hot {
                    30
                } else {
                    match thermal_policy {
                        "cooldown" => 30,
                        "balanced" => 35,
                        _ => crate::memory_policy::SAFE_RAM_PERCENT_DEFAULT,
                    }
                };
                let ctx = if critical {
                    512
                } else if over_hot {
                    1024
                } else {
                    match thermal_policy {
                        "cooldown" => 2048,
                        "balanced" => 3072,
                        _ => {
                            if as_u32(plan_node.get("totalRamMb"), 0) <= 3072 {
                                2048
                            } else {
                                4096
                            }
                        }
                    }
                };
                let policy_scale: f64 = if critical {
                    0.0
                } else if over_hot {
                    if alf.effective_temp_c >= 50.0 {
                        0.25
                    } else {
                        0.5
                    }
                } else {
                    match thermal_policy {
                        "cooldown" => 0.7,
                        "balanced" => 0.85,
                        _ => 1.0,
                    }
                };
                let driver = plan_node
                    .get("backendDriver")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let gpu_ok = driver.contains("vulkan")
                    && !driver.contains("neon")
                    && !driver.contains("cpu");
                (
                    threads,
                    ram_pct,
                    ctx,
                    (policy_scale.min(alf.factor) * 100.0).round() / 100.0,
                    if alf.effective_temp_c < 40.0 && thermal_policy == "performance" {
                        "high"
                    } else if over_hot || thermal_policy == "cooldown" {
                        "low"
                    } else {
                        "normal"
                    },
                    thermal_policy != "cooldown" && !over_hot && gpu_ok,
                )
            } else {
                let threads = if alf.capped { base.min(alf.cap) } else { base };
                let floor = if alf.band == "critical_shed" {
                    25.0
                } else if alf.band == "hot_throttle" {
                    35.0
                } else {
                    50.0
                };
                let ram_pct = if alf.capped {
                    (75.0 * alf.factor).round().max(floor) as u32
                } else {
                    75
                };
                let ctx = if alf.band == "hot_throttle" || alf.band == "critical_shed" {
                    cfg.context_length.min(2048)
                } else {
                    cfg.context_length
                };
                (
                    threads,
                    ram_pct,
                    ctx,
                    alf.factor,
                    if alf.capped { "low" } else { "normal" },
                    as_f64(plan_node.get("vramTotalMb")) > 0.0 && alf.band != "critical_shed",
                )
            };

        if alf.capped {
            penalty += if over_hot {
                14
            } else if is_android {
                6
            } else {
                5
            };
            push_item(
                &mut items,
                &format!("adaptive-load-cap-{}", node_id),
                if over_hot { "critical" } else { "warning" },
                format!(
                    "{} Adaptive Load Factor {:.2} ({:.1}C >= 40C)",
                    label, alf.factor, alf.effective_temp_c
                ),
                alf.reason.clone(),
                &format!(
                    "Caps worker concurrency to {}/{} threads",
                    recommended_threads, base
                ),
            );
        } else if allocated_layers == 0 && !over_hot {
            let native_ready = plan_node
                .get("rpcNativeReady")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let pruned = plan_node
                .get("pruned")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if pruned || !native_ready {
                // Connection alone is not enough to run layers: without a native
                // ggml RPC backend the worker is intentionally pruned. Do not imply
                // it can take layers and do not penalize the cluster for it.
                push_item(
                    &mut items,
                    &format!("worker-no-native-{}", node_id),
                    "info",
                    format!("{} connected (master-only)", label),
                    "Worker is reachable but its native ggml RPC backend is not ready, so it cannot receive layers yet. Inference runs on the master until the worker is rebuilt with native RPC.",
                    "Explains why inference stays on the master",
                );
            } else {
                penalty += 15;
                push_item(
                    &mut items,
                    &format!("worker-idle-{}", node_id),
                    "warning",
                    format!("{} has 0L active in RAM Residency", label),
                    format!(
                        "Worker is connected but idle; auto-config can assign layers and {} threads.",
                        recommended_threads
                    ),
                    "Activates phone compute",
                );
            }
        }

        worker_configs.insert(
            node_id.clone(),
            json!(WorkerRecommendedConfig {
                node_id: node_id.clone(),
                label: Some(label),
                recommended_threads,
                recommended_safe_ram_pct: safe_ram_pct,
                recommended_context_tokens: context_tokens,
                load_allocation_scale: Some(load_scale),
                adaptive_load_factor: (alf.factor * 100.0).round() / 100.0,
                concurrency_cap: alf.cap,
                concurrency_capped: alf.capped,
                effective_temp_c: Some(alf.effective_temp_c),
                thread_priority: Some(priority.to_string()),
                prefer_gpu: Some(prefer_gpu),
                assigned_layers: Some(allocated_layers),
                layer_start: Some(as_u32(plan_node.get("layerStart"), 0)),
                layer_end: Some(as_u32(plan_node.get("layerEnd"), 0)),
                allocated_mb: Some(as_u32(plan_node.get("allocatedMb"), 0)),
                thermal_policy: thermal_policy.to_string(),
                reason: Some(alf.reason),
            }),
        );
    }

    if items.is_empty() {
        push_item(
            &mut items,
            "cluster-optimal",
            "optimal",
            "Cluster tuning is optimal for current hardware",
            format!(
                "Master ({}L GPU, -t {}, -c {}) and {} worker(s) are balanced within safe thermal & VRAM budgets (ALF {:.2}).",
                as_u32(master_node.and_then(|n| n.get("nglLayers")), 0),
                recommended_threads,
                cfg.context_length,
                workers.len(),
                cluster_alf
            ),
            "Peak sustained tok/s and fast TTFT",
        );
    }

    let health_score = (100 - penalty).clamp(15, 100);
    let has_actionable = !patch.is_empty();
    let summary = if has_actionable {
        format!(
            "Detected {} tuning bottleneck(s) - apply Auto-Tune to boost tok/s and cut TTFT.",
            items
                .iter()
                .filter(|i| i.get("severity").and_then(Value::as_str) != Some("optimal"))
                .count()
        )
    } else if cluster_alf < 1.0 {
        format!(
            "Adaptive Load Factor {:.2} active - capping warm worker concurrency above 40C.",
            cluster_alf
        )
    } else {
        "All VRAM, thread, context, and worker thermal parameters are tuned cleanly.".to_string()
    };

    json!({
        "healthScore": health_score,
        "summary": summary,
        "items": items,
        "autoTunePatch": Value::Object(patch),
        "workerConfigs": Value::Object(worker_configs),
        "clusterAdaptiveLoadFactor": (cluster_alf * 100.0).round() / 100.0,
        "hasActionableChanges": has_actionable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::{LayerFootprint, ModelArchMode};

    fn sample_card() -> GgufModelCard {
        let per_layer_profiles = (0..24)
            .map(|i| LayerFootprint {
                layer_index: i,
                attention_weight_mb: 120.0,
                ffn_or_expert_weight_mb: 280.0,
                total_weight_mb: 400.0,
                kv_cache_mb: 12.0,
                is_moe_layer: false,
            })
            .collect();
        GgufModelCard {
            path: "/models/test-24l.gguf".to_string(),
            file_size_mb: 10200.0,
            gguf_version: 3,
            name: "Test24L".to_string(),
            basename: "Test24L".to_string(),
            architecture: "qwen3".to_string(),
            arch_mode: ModelArchMode::Dense,
            quant_label: "Q4_K_M".to_string(),
            block_count: 24,
            embedding_length: 4096,
            feed_forward_length: 11008,
            head_count: 32,
            head_count_kv: 8,
            expert_count: 0,
            expert_used_count: 0,
            context_length: 32768,
            profiled_context: 8192,
            profiled_kv_quant: None,
            has_chat_template: true,
            has_native_mtp: false,
            vocab_size: 151936,
            vocab_hash: "abcd1234abcd1234".to_string(),
            mmproj_path: None,
            mmproj_size_mb: 0.0,
            master_pinned_overhead_mb: 400.0,
            lazy_engram_mb: 0.0,
            lazy_engram_external: false,
            per_layer_profiles,
            estimated_params_b: 14.0,
            active_params_b: 14.0,
        }
    }

    fn plan_with_android_worker() -> Value {
        json!({
            "nodes": [
                {
                    "role": "Master",
                    "nodeId": "master",
                    "label": "Master",
                    "totalRamMb": 32768.0,
                    "vramTotalMb": 8192.0,
                },
                {
                    "role": "Worker",
                    "nodeId": "phone",
                    "label": "Phone",
                    "osType": "android",
                    "physicalCores": 6,
                    "totalRamMb": 8192.0,
                    "tempC": 34.0,
                    "thermalHeadroom": 20.0,
                    "allocatedLayers": 12,
                    "layerStart": 12,
                    "layerEnd": 23,
                    "allocatedMb": 1400.0,
                    "rpcNativeReady": true,
                    "backendDriver": "vulkan",
                },
            ]
        })
    }

    /// The advisor's `recommendedConfig` is the register reply the Android worker
    /// reads; pin its exact key set and value types so a field that is dropped or
    /// left `None` cannot ship unobserved (the parity guard only sees the struct).
    #[test]
    fn worker_configs_pin_the_recommended_config_contract() {
        let card = sample_card();
        let advice = analyze(
            &plan_with_android_worker(),
            &card,
            &ModelLoadConfig::default(),
            &[],
        );
        let config = advice
            .get("workerConfigs")
            .and_then(|configs| configs.get("phone"))
            .expect("advisor emits a config for the android worker");
        let object = config.as_object().expect("config is a JSON object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "adaptiveLoadFactor",
                "allocatedMb",
                "assignedLayers",
                "concurrencyCap",
                "concurrencyCapped",
                "effectiveTempC",
                "label",
                "layerEnd",
                "layerStart",
                "loadAllocationScale",
                "nodeId",
                "preferGpu",
                "reason",
                "recommendedContextTokens",
                "recommendedSafeRamPct",
                "recommendedThreads",
                "thermalPolicy",
                "threadPriority",
            ]
        );
        assert_eq!(config["nodeId"], json!("phone"));
        assert!(config["recommendedThreads"].is_u64());
        assert!(config["threadPriority"].is_string());
        assert!(config["preferGpu"].is_boolean());
        assert_eq!(config["assignedLayers"], json!(12));
    }

    #[test]
    fn adaptive_load_factor_bands_match_ts() {
        let nominal = calculate_adaptive_load_factor(34.0, 0.0, 6);
        assert_eq!(nominal.factor, 1.0);
        assert!(!nominal.capped);
        let warm = calculate_adaptive_load_factor(44.0, 0.0, 6);
        assert!(warm.factor > 0.45 && warm.factor < 0.9);
        assert!(warm.capped);
        let hot = calculate_adaptive_load_factor(50.0, 0.0, 6);
        assert_eq!(hot.band, "hot_throttle");
        let critical = calculate_adaptive_load_factor(53.0, 0.0, 6);
        assert_eq!(critical.factor, 0.0);
        assert_eq!(critical.cap, 1);
    }
}
