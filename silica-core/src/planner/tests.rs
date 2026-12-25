use super::partition::{quant_cost_class, QuantCostClass};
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
        profiled_kv_quant: None,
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
    let cfg: ModelLoadConfig = serde_json::from_value(value).expect("UI config should deserialize");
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
        lazy_measured.estimated_cluster_tok_per_sec < lazy_unknown.estimated_cluster_tok_per_sec,
        "measured streaming I/O must add cost only to lazy-engram stages"
    );

    let lazy_mixed = compute_cluster_plan(&lazy_card, &[measured_master, worker], &lazy_cfg, None);
    assert_eq!(
        lazy_unknown.estimated_cluster_tok_per_sec, lazy_mixed.estimated_cluster_tok_per_sec,
        "one unknown node must preserve the fallback for the whole plan"
    );
}

#[test]
fn quant_cost_model_preserves_measured_defaults_and_unknown_fallbacks() {
    let eff_eta = |node: &LiveNodeInput, quant: &str| {
        let (bw, _) = super::hardware::node_effective_stage_params(
            node,
            ThermalState::Cool,
            quant,
            4096.0,
            None,
        );
        bw / node.mem_bw_gbps
    };
    let mut android = android_worker("android", 8192.0, LinkTransport::UsbC, 2.0, 32.0);
    for quant in ["Q4_0", "Q8_0", "F16", "F32"] {
        assert_eq!(quant_cost_class(quant), QuantCostClass::KleidiAiAccelerated);
        assert!((eff_eta(&android, quant) - 0.30).abs() < 1e-9);
    }
    for quant in ["Q4_K_M", "IQ4_XS", "IQ2_XXS", "Q2_0", "TQ1_0", "UNKNOWN"] {
        assert_eq!(quant_cost_class(quant), QuantCostClass::GenericNeon);
        assert!((eff_eta(&android, quant) - 0.12).abs() < 1e-9);
    }
    android.compute_tflops = 0.5;
    assert!((eff_eta(&android, "Q4_0") - 0.12).abs() < 1e-9);

    let mut linux = android.clone();
    linux.os = NodeOs::Linux;
    assert!((eff_eta(&linux, "IQ4_XS") - 0.35).abs() < 1e-9);

    let master = master_node(16384.0, 8192.0);
    assert!((eff_eta(&master, "IQ4_XS") - 0.65).abs() < 1e-9);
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
    dflash_cfg.draft_model_path = Some("C:/models/dflash-Qwen4-35B-A3B-Q4_K_M.gguf".to_string());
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
    // Measured on RTX 3050 4 GB + Qwen4-35B CPU-offloaded MoE: disabling MTP improves decode
    // from 17.87 tok/s (n=3) to 21.93 tok/s (+22.7%) by avoiding 3-5x RAM expert reads per step.
    assert!(!plan
        .cli_args
        .windows(2)
        .any(|w| w[0] == "--spec-type" && w[1] == "draft-mtp"));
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
    // Low-VRAM CPU-offloaded MoE keeps MTP off by default for faster decode (+22.7% measured).
    assert!(!auto_plan
        .cli_args
        .windows(2)
        .any(|w| w[0] == "--spec-type" && w[1] == "draft-mtp"));
    assert!(auto_plan
        .cli_args
        .windows(2)
        .any(|w| w[0] == "-lzm" && w[1] == "on"));

    let mut sharded_cfg = cfg;
    sharded_cfg.execution_topology = ExecutionTopology::ShardedRpcLayer;
    let sharded_plan = compute_cluster_plan(&card, &[master, samsung, redmi], &sharded_cfg, None);
    assert!(!sharded_plan.worker_endpoints.is_empty());
}

#[test]
fn qwen4_auto_prunes_tiny_cpu_rpc_tail_to_preserve_flash_attention() {
    // 29.8 GB 40-layer MoE on a 32 GB RAM + 4 GB RTX 3050 host where available RAM
    // is below 85% of the model size (so solo_mmap_nvme_beats_usb pool gate alone
    // wouldn't fire), yet offloading only 1-2 layers to a phone CPU breaks Flash Attention.
    let mut card = sample_card(40, 29840.0, ModelArchMode::MoE, None);
    card.has_native_mtp = false;
    card.lazy_engram_mb = 0.0;
    let mut master = master_node(32094.0, 4096.0);
    master.available_ram_mb = 19500.0;
    master.vram_free_mb = 3962.0;
    master.local_gpus = vec![crate::hardware::LocalGpuDevice {
        dev_id: "CUDA0".to_string(),
        name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
        is_discrete: true,
        total_mb: 4096.0,
        free_mb: 3962.0,
    }];
    let mut redmi = android_worker("redmi", 3548.0, LinkTransport::UsbC, 8.7, 115.6);
    redmi.available_ram_mb = 1800.0;
    redmi.reported_safe_cap_mb = 1050.0;
    redmi.ggml_rpc_port = Some(51056);

    let cfg = ModelLoadConfig::for_card(&card);
    let auto_plan = compute_cluster_plan(&card, &[master.clone(), redmi.clone()], &cfg, None);
    assert!(
        auto_plan.worker_endpoints.is_empty(),
        "Auto should prune tiny CPU-RPC tail to keep Flash Attention & -ncmoe: workers={:?}, args={:?}",
        auto_plan.worker_endpoints,
        auto_plan.cli_args
    );
    assert!(auto_plan
        .nodes
        .iter()
        .filter(|n| !n.is_master)
        .all(|n| n.pruned));
}

#[test]
fn single_dgpu_saturates_all_layers_instead_of_splitting_50_50_with_cpu() {
    let mut card = sample_card(22, 90.0, ModelArchMode::Dense, None);
    card.file_size_mb = 1980.0;
    card.profiled_context = 8192;
    card.profiled_kv_quant = Some("f16".to_string());
    let mut master = master_node(32094.0, 4096.0);
    master.os = NodeOs::Windows;
    master.vram_free_mb = 3305.0;
    master.local_gpus = vec![crate::hardware::LocalGpuDevice {
        dev_id: "CUDA0".to_string(),
        name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
        is_discrete: true,
        total_mb: 4095.0,
        free_mb: 3305.0,
    }];
    let cfg = ModelLoadConfig::for_card(&card);
    let plan = compute_cluster_plan(&card, &[master], &cfg, None);
    let ngl: u32 = plan
        .cli_args
        .windows(2)
        .find(|w| w[0] == "-ngl")
        .expect("-ngl flag")[1]
        .parse()
        .expect("numeric ngl");
    assert_eq!(
        ngl, card.block_count,
        "22-layer dense model fitting in 3.3 GB VRAM must offload fully to CUDA0, got -ngl {ngl}"
    );
    assert!(
        plan.tier_allocations.iter().all(|t| t.role != "cpu"),
        "expected no CPU spill when single dGPU fits all layers: {:?}",
        plan.tier_allocations
    );
}

#[test]
fn stale_learned_ubatch_and_nkvo_do_not_degrade_pure_cuda_large_moe() {
    let mut card = sample_card(41, 270.0, ModelArchMode::MoE, None);
    card.file_size_mb = 11081.0;
    card.lazy_engram_mb = 10986.6;
    card.lazy_engram_external = true;
    card.has_native_mtp = true;
    card.estimated_params_b = 39.9;
    card.active_params_b = 5.88;
    for prof in &mut card.per_layer_profiles {
        prof.attention_weight_mb = 24.0;
        prof.ffn_or_expert_weight_mb = 246.0;
        prof.total_weight_mb = 270.0;
        prof.kv_cache_mb = 3.6;
    }
    let mut master = master_node(32094.0, 4096.0);
    master.vram_free_mb = 3962.0;
    master.disk_read_rnd_mbps = Some(400.0);
    master.disk_read_seq_mbps = Some(2000.0);
    master.local_gpus = vec![crate::hardware::LocalGpuDevice {
        dev_id: "CUDA0".to_string(),
        name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
        is_discrete: true,
        total_mb: 4095.0,
        free_mb: 3305.0,
    }];
    let cfg = ModelLoadConfig::for_card(&card);
    let stale = LearnedProfile {
        runs: 1,
        ema_tok_per_sec: 14.0,
        ema_prompt_tok_per_sec: 17.0,
        ema_decode_tok_per_sec: 14.0,
        ema_ttft_ms: 2000.0,
        ema_peak_vram_mb: 3783.0,
        ema_link_bandwidth_mbps: 0.0,
        ema_link_rtt_ms: 0.0,
        measured_samples: 0,
        recommended_batch: 2048,
        recommended_ubatch: 64,
        learned_kv_offload: true,
        node_efficiency: std::collections::HashMap::new(),
        throttle_events: 0,
        oom_events: 0,
        last_updated_epoch_s: 0,
    };
    let plan = compute_cluster_plan(&card, &[master], &cfg, Some(&stale));
    let ub = plan
        .cli_args
        .windows(2)
        .find(|w| w[0] == "-ub")
        .expect("-ub flag")[1]
        .as_str();
    assert_eq!(ub, "512", "pure CUDA large MoE must stay at -ub 512");
    assert!(
        !plan.cli_args.iter().any(|a| a == "-nkvo"),
        "stale non-OOM learned_kv_offload must not force -nkvo on pure CUDA"
    );
    assert!(
        plan.estimated_cluster_tok_per_sec > 5.0,
        "sparse lazy engram + MTP estimate must not collapse below 5 tok/s, got {}",
        plan.estimated_cluster_tok_per_sec
    );
}

#[test]
fn live_node_input_legacy_json_defaults_new_hardware_fields() {
    let mut value = serde_json::to_value(master_node(16384.0, 4096.0)).unwrap();
    if let Some(obj) = value.as_object_mut() {
        for key in [
            "backend_type",
            "handshake_flags",
            "calibration_score",
            "vram_shared_ram",
            "cpu_compute_tflops",
        ] {
            obj.remove(key);
        }
    }
    let node: LiveNodeInput = serde_json::from_value(value).expect("legacy JSON must deserialize");
    assert_eq!(node.backend_type, None);
    assert_eq!(node.handshake_flags, 0);
    assert_eq!(node.calibration_score, None);
    assert!(!node.vram_shared_ram);
    assert_eq!(node.cpu_compute_tflops, None);
}

#[test]
fn thermal_scaling_keeps_desktop_estimates_realistic_and_android_safe() {
    let mut desktop = master_node(32094.0, 4096.0);
    desktop.os = NodeOs::Windows;
    let (cool_bw, _) = super::hardware::node_effective_stage_params(
        &desktop,
        ThermalState::Cool,
        "IQ4_XS",
        4096.0,
        None,
    );
    let (hot_bw, _) = super::hardware::node_effective_stage_params(
        &desktop,
        ThermalState::EmergencyOffload,
        "IQ4_XS",
        4096.0,
        None,
    );
    let ratio = hot_bw / cool_bw;
    assert!(
        (ratio - 0.60).abs() < 1e-6,
        "desktop EmergencyOffload should scale to 0.60, got {ratio}"
    );

    let android = android_worker("android-hot", 8192.0, LinkTransport::UsbC, 5.0, 32.0);
    let (a_cool, _) = super::hardware::node_effective_stage_params(
        &android,
        ThermalState::Cool,
        "Q4_0",
        4096.0,
        None,
    );
    let (a_hot, _) = super::hardware::node_effective_stage_params(
        &android,
        ThermalState::EmergencyOffload,
        "Q4_0",
        4096.0,
        None,
    );
    let a_ratio = a_hot / a_cool;
    assert!(
        (a_ratio - 0.05).abs() < 1e-6,
        "android EmergencyOffload must stay at strict 0.05 floor, got {a_ratio}"
    );
}

#[test]
fn dgpu_master_fitting_solo_keeps_cpu_only_usb_workers_on_standby() {
    let card = sample_card(22, 90.0, ModelArchMode::Dense, None);
    let mut master = master_node(32094.0, 4096.0);
    master.local_gpus = vec![crate::hardware::LocalGpuDevice {
        dev_id: "CUDA0".to_string(),
        name: "NVIDIA GeForce RTX 3050 Laptop GPU".to_string(),
        is_discrete: true,
        total_mb: 4095.0,
        free_mb: 3305.0,
    }];
    let worker = android_worker("phone-cpu", 8192.0, LinkTransport::UsbC, 8.0, 24.0);
    let cfg = ModelLoadConfig::for_card(&card);
    let plan = compute_cluster_plan(&card, &[master, worker], &cfg, None);
    let master_alloc = plan.nodes.iter().find(|n| n.is_master).expect("master");
    let worker_alloc = plan.nodes.iter().find(|n| !n.is_master).expect("worker");
    assert_eq!(master_alloc.layer_count, card.block_count);
    assert_eq!(
        worker_alloc.layer_count, 0,
        "dGPU master fitting solo should keep slow CPU-only USB worker at 0 layers in Auto mode"
    );
}

#[test]
fn merge_load_config_preserves_auto_vulkan_ubatch_marker_when_ubatch_omitted() {
    let base = ModelLoadConfig {
        ubatch_size: 16,
        ubatch_size_auto_vulkan: true,
        ..Default::default()
    };

    let patched_omit = crate::state::merge_load_config(
        &base,
        &serde_json::json!({ "kvCacheQuant": "q4_0", "reasoningMode": "off" }),
    );
    assert!(patched_omit.ubatch_size_auto_vulkan);
    assert_eq!(patched_omit.ubatch_size, 16);

    let patched_explicit = crate::state::merge_load_config(
        &base,
        &serde_json::json!({ "ubatchSize": 16, "kvCacheQuant": "q4_0" }),
    );
    assert!(
        !patched_explicit.ubatch_size_auto_vulkan,
        "explicit ubatchSize patch must clear auto-Vulkan promotion marker"
    );
}
