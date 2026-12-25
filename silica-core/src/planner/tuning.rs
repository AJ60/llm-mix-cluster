//! Tuning & performance CLI emission: the stock `llama.cpp` flags that depend on
//! model class, device tier, and config — `-ub` safety clamps (Vulkan large-MoE /
//! pure-CUDA promotion), thread counts, Jinja/reasoning/flash-attn/cont-batching,
//! KV-unified + cache flags, load-mode/lazy-mode, the strata MoE/MTP VRAM ladder,
//! speculative decoding (ngram-mod / MTP / external draft), LoRA adapters, and the
//! ngram-mod match clamp. Pure code motion from `compute_cluster_plan`; flag order
//! is preserved exactly (tests assert flag adjacency).

use super::config::{validate_lora_adapters_for_emission, ExecutionTopology, ModelLoadConfig};
use crate::gguf::{GgufModelCard, ModelArchMode};
use crate::speculative::{resolve_draft_spec_type, DraftSpecType, SpeculativeMode};

/// Read-only slice of the plan state consumed by [`emit_tuning_cli`].
pub(super) struct TuningCliCtx<'a> {
    pub(super) card: &'a GgufModelCard,
    pub(super) cfg: &'a ModelLoadConfig,
    pub(super) master_big_cores: u32,
    pub(super) device_list_arg: Option<&'a str>,
    pub(super) rpc_endpoints_csv: Option<&'a str>,
    pub(super) kv_v_quant: &'a str,
    pub(super) auto_nkvo: bool,
    pub(super) use_no_mmap: bool,
    pub(super) lazy_mode_effective: Option<String>,
    pub(super) effective_context: u32,
    pub(super) master_vram_total: f64,
    pub(super) master_vram_safe: f64,
    pub(super) avg_layer_weight_mb: f64,
    pub(super) full_attn_vram_need_mb: f64,
    pub(super) best_dgpu_free_budget_mb: f64,
    pub(super) master_local_gpus: &'a [crate::hardware::LocalGpuDevice],
}

/// Appends the tuning/performance flags to `cli_args` in the historical order and
/// returns `(effective_threads, effective_batch, effective_ubatch)` for engine fingerprinting.
pub(super) fn emit_tuning_cli(
    TuningCliCtx {
        card,
        cfg,
        master_big_cores,
        device_list_arg,
        rpc_endpoints_csv,
        kv_v_quant,
        auto_nkvo,
        use_no_mmap,
        lazy_mode_effective,
        effective_context,
        master_vram_total,
        master_vram_safe,
        avg_layer_weight_mb,
        full_attn_vram_need_mb,
        best_dgpu_free_budget_mb,
        master_local_gpus,
    }: TuningCliCtx<'_>,
    cli_args: &mut Vec<String>,
) -> (Option<u32>, u32, u32) {
    let active_dev_str = device_list_arg.unwrap_or("");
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
        && cfg.ubatch_size_auto_vulkan
    {
        // Promote Vulkan's -ub 16 safety default to -ub 512 on pure CUDA dGPU where FlashAttention
        // handles full microbatches cleanly (measured 90-144 tok/s prefill vs -ub 16 stalls).
        // Explicit user `ubatch_size == 16` overrides leave `ubatch_size_auto_vulkan == false`.
        if let Some(pos) = cli_args.iter().position(|a| a == "-ub") {
            if let Some(val) = cli_args.get_mut(pos + 1) {
                if val.parse::<u32>().ok().is_some_and(|u| u < 256) {
                    *val = "512".to_string();
                }
            }
        }
    } else if pure_cuda_dgpu
        && rpc_endpoints_csv.is_none()
        && card.arch_mode == ModelArchMode::MoE
        && card.file_size_mb >= 9000.0
    {
        if let Some(val) = cli_args
            .windows(2)
            .find(|w| w[0] == "-ub")
            .and_then(|w| w[1].parse::<u32>().ok())
            .filter(|&u| u <= 16)
        {
            tracing::debug!(
                ubatch = val,
                "Preserving explicit small -ub override on pure CUDA large MoE"
            );
        }
    }
    let effective_batch = cli_args
        .windows(2)
        .find(|w| w[0] == "-b")
        .and_then(|w| w[1].parse::<u32>().ok())
        .unwrap_or(cfg.batch_size);
    let effective_ubatch = cli_args
        .windows(2)
        .find(|w| w[0] == "-ub")
        .and_then(|w| w[1].parse::<u32>().ok())
        .unwrap_or(cfg.ubatch_size);

    let effective_threads = cfg.threads.or_else(|| {
        let cores = master_big_cores;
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
    // On low-VRAM (<=4 GB) GPUs running CPU-offloaded MoE experts (`-ot .ffn_.*_exps.=CPU`),
    // verifying drafted MTP tokens multiplies RAM expert reads 3-5x per step: measured
    // 21.93 tok/s (MTP off) vs 17.87 tok/s (MTP n=3) vs 13.51 tok/s (MTP n=5) on Qwen4-35B.
    let low_vram_cpu_moe = pure_cuda_dgpu
        && master_vram_total <= 4300.0
        && card.arch_mode == ModelArchMode::MoE
        && cfg.moe_cpu_offload;
    let effective_mtp_active = cfg.speculative_mode == SpeculativeMode::NativeMtp
        && rpc_endpoints_csv.is_none()
        && !low_vram_cpu_moe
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

    let master_only_or_low_vram_moe =
        rpc_endpoints_csv.is_none() || (master_vram_total > 0.0 && master_vram_total <= 4300.0);
    if cfg.moe_cpu_offload && card.arch_mode == ModelArchMode::MoE && master_only_or_low_vram_moe {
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

    (effective_threads, effective_batch, effective_ubatch)
}
