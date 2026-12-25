//! Native Rust CLI subcommands for `clusterd` (`doctor`, `status`, `cache`, `preflight`).
//!
//! Replaces the Node/`tsx` `bin/silica.ts` diagnostic/cache wrapper and
//! `scripts/preflight_local_hardware.py` with sub-10 ms native execution and
//! zero `libuv` / Python runtime dependencies.

use crate::hardware::resolve_llama_server_binary;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Dispatches native CLI subcommands when `args[1]` matches one of
/// `doctor`, `status`, `cache`, or `preflight`.
/// Returns `Some(exit_code)` when handled, or `None` to continue into server mode.
pub async fn maybe_run_subcommand(args: &[String]) -> Option<i32> {
    let cmd = args.get(1)?.as_str();
    let rest = &args[2..];
    match cmd {
        "doctor" => Some(cmd_doctor(rest).await),
        "status" => Some(cmd_status(rest).await),
        "cache" => Some(cmd_cache(rest)),
        "preflight" => Some(cmd_preflight(rest).await),
        "bench" => Some(cmd_bench(rest).await),
        "verify-fleet" => Some(cmd_verify_fleet(rest).await),
        _ => None,
    }
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == name {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn build_local_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn get_json(
    client: &reqwest::Client,
    base_url: &str,
    path: &str,
    token: Option<&str>,
) -> (u16, Value) {
    let url = format!("{}{}", base_url.trim_end_matches('/'), path);
    let mut req = client.get(&url).header("Accept", "application/json");
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        req = req.bearer_auth(tok.trim());
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let parsed =
                serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({ "raw": text }));
            (status, parsed)
        }
        Err(err) => (0, serde_json::json!({ "error": err.to_string() })),
    }
}

async fn get_text(
    client: &reqwest::Client,
    base_url: &str,
    path: &str,
    token: Option<&str>,
) -> (u16, String) {
    let url = format!("{}{}", base_url.trim_end_matches('/'), path);
    let mut req = client.get(&url);
    if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
        req = req.bearer_auth(tok.trim());
    }
    match req.send().await {
        Ok(resp) => (
            resp.status().as_u16(),
            resp.text().await.unwrap_or_default(),
        ),
        Err(err) => (0, err.to_string()),
    }
}

fn cache_dir() -> PathBuf {
    std::env::var("SILICA_CACHE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".silica-kv-cache"))
}

fn sanitize_model_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

fn collect_cache_stats(dir: &Path) -> (usize, u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut files = 0usize;
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            files += 1;
            bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
        } else if path.is_dir() {
            let (f, b) = collect_cache_stats(&path);
            files += f;
            bytes = bytes.saturating_add(b);
        }
    }
    (files, bytes)
}

fn cmd_cache(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("stats");
    let dir = cache_dir();
    match sub {
        "stats" => {
            let (files, bytes) = collect_cache_stats(&dir);
            let mb = bytes as f64 / (1024.0 * 1024.0);
            println!("Cache dir : {}", dir.display());
            println!("Entries   : {files} file(s)");
            println!("Disk used : {mb:.2} MB ({bytes} bytes)");
            0
        }
        "verify" => {
            let Some(model) = args.get(1) else {
                eprintln!("Usage: clusterd cache verify <model> <start> <end>");
                return 2;
            };
            let Some(start) = args.get(2).and_then(|s| s.parse::<u32>().ok()) else {
                eprintln!("Usage: clusterd cache verify <model> <start> <end>");
                return 2;
            };
            let Some(end) = args.get(3).and_then(|s| s.parse::<u32>().ok()) else {
                eprintln!("Usage: clusterd cache verify <model> <start> <end>");
                return 2;
            };
            if end < start {
                eprintln!("Invalid layer range: {start}..={end}");
                return 2;
            }
            let safe = sanitize_model_id(model);
            let mut cached = Vec::new();
            let mut missing = Vec::new();
            for layer in start..=end {
                let p1 = dir.join(format!("{safe}_layer_{layer}.bin"));
                let p2 = dir.join(format!("{safe}_L{layer}.bin"));
                let p3 = dir.join(format!("{safe}.layer_{layer}.gguf"));
                if p1.is_file() || p2.is_file() || p3.is_file() {
                    cached.push(layer);
                } else {
                    missing.push(layer);
                }
            }
            println!("Model   : {model} ({safe})");
            println!("Range   : L{start}..L{end}");
            println!("Cached  : {} layer(s)", cached.len());
            println!("Missing : {} layer(s)", missing.len());
            if missing.is_empty() {
                0
            } else {
                1
            }
        }
        "clear" => {
            if !dir.exists() {
                println!("Cache dir does not exist: {}", dir.display());
                return 0;
            }
            let mut removed = 0usize;
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let ok = if path.is_dir() {
                        fs::remove_dir_all(&path).is_ok()
                    } else {
                        fs::remove_file(&path).is_ok()
                    };
                    if ok {
                        removed += 1;
                    }
                }
            }
            println!("Cleared {removed} item(s) from {}", dir.display());
            0
        }
        other => {
            eprintln!("Unknown cache subcommand: {other}");
            eprintln!("Usage: clusterd cache <stats|verify <model> <start> <end>|clear>");
            2
        }
    }
}

async fn cmd_status(args: &[String]) -> i32 {
    let base_url = flag_value(args, "--url")
        .or_else(|| flag_value(args, "--master"))
        .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let token = flag_value(args, "--api-token")
        .or_else(|| std::env::var("CLUSTER_API_TOKEN").ok())
        .filter(|s| !s.trim().is_empty());
    let client = build_local_client(5);
    let (st_h, health) = get_json(&client, &base_url, "/health", token.as_deref()).await;
    if st_h != 200 {
        eprintln!("Master unreachable at {base_url} (HTTP {st_h}): {health}");
        return 1;
    }
    let (st_s, state) = get_json(&client, &base_url, "/api/cluster/state", token.as_deref()).await;
    println!("========================================================================");
    println!(" SILICA CLUSTER STATUS — {base_url}");
    println!("========================================================================");
    println!(
        "Runtime  : {} (v{}, protocol v{})",
        health["runtime"].as_str().unwrap_or("unknown"),
        health["version"].as_str().unwrap_or("unknown"),
        health["rpcProtocolVersion"].as_u64().unwrap_or(0)
    );
    println!(
        "Engine   : running={} ready={} draining={} workers={}",
        health["engineRunning"].as_bool().unwrap_or(false),
        health["ready"].as_bool().unwrap_or(false),
        health["draining"].as_bool().unwrap_or(false),
        health["verifiedWorkers"].as_u64().unwrap_or(0)
    );
    if st_s == 200 {
        if let Some(hw) = state.get("masterHardware") {
            let gpu = hw["gpuName"].as_str().unwrap_or("CPU-only");
            let ram = hw["totalRamMb"].as_f64().unwrap_or(0.0);
            let avail = hw["availableRamMb"].as_f64().unwrap_or(0.0);
            println!(
                "Master   : {} | RAM {avail:.0}/{ram:.0} MB avail | GPU: {gpu}",
                hw["hostname"].as_str().unwrap_or("localhost")
            );
        }
        if let Some(model) = state.get("activeModel").and_then(|m| m.as_object()) {
            println!(
                "Model    : {}",
                model
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
            );
        }
        if let Some(plan) = state.get("plan").and_then(|p| p.as_object()) {
            if let Some(tps) = plan
                .get("estimatedClusterTokPerSec")
                .and_then(|v| v.as_f64())
            {
                let ctx = plan
                    .get("effectiveContext")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                println!("Plan     : ctx={ctx} | est={tps:.2} tok/s");
            }
            if let Some(nodes) = plan.get("nodes").and_then(|n| n.as_array()) {
                for n in nodes {
                    println!(
                        "  - {:<30} {:>2}L  {:>7.1} MB  RTT {:>5.1} ms  BW {:>5.0} Mb/s",
                        n["label"].as_str().unwrap_or("node"),
                        n["allocatedLayers"].as_u64().unwrap_or(0),
                        n["allocatedMb"].as_f64().unwrap_or(0.0),
                        n["rttMs"].as_f64().unwrap_or(0.0),
                        n["bandwidthMbps"].as_f64().unwrap_or(0.0)
                    );
                }
            }
        }
    }
    println!("========================================================================");
    0
}

fn count_adb_devices() -> Option<Vec<String>> {
    let mut cmd = Command::new("adb");
    cmd.arg("devices");
    crate::hardware::apply_no_window(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let devs = text
        .lines()
        .skip(1)
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.ends_with("device") {
                trimmed.split_whitespace().next().map(ToOwned::to_owned)
            } else {
                None
            }
        })
        .collect();
    Some(devs)
}

async fn cmd_doctor(args: &[String]) -> i32 {
    let master = flag_value(args, "--master")
        .or_else(|| flag_value(args, "--url"))
        .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let full = has_flag(args, "--full");
    let token = flag_value(args, "--api-token")
        .or_else(|| std::env::var("CLUSTER_API_TOKEN").ok())
        .filter(|s| !s.trim().is_empty());

    println!();
    println!("========================================================================");
    println!(" SILICA DOCTOR - Cluster Health & Security Diagnostics (Rust)");
    println!(" Master: {master}");
    println!("========================================================================");
    println!();

    let mut passed = 0u32;
    let mut warned = 0u32;
    let mut failed = 0u32;
    let mut ok = |msg: &str| {
        passed += 1;
        println!("  [OK] {msg}");
    };
    let mut warn = |msg: &str| {
        warned += 1;
        println!("  [WARN] {msg}");
    };
    let mut fail = |msg: &str| {
        failed += 1;
        println!("  [FAIL] {msg}");
    };

    ok("clusterd binary running natively (zero Node/libuv dependency)");

    let client = build_local_client(5);
    let (st_h, health) = get_json(&client, &master, "/health", token.as_deref()).await;
    if st_h == 200 {
        ok("Master reachable (HTTP 200 /health)");
        if health["version"].as_str().is_some() {
            ok("Master version reported");
        } else {
            warn("Master version missing");
        }
        if health["runtime"].as_str() == Some("rust-clusterd") {
            ok("Master runtime is rust-clusterd");
        } else {
            warn("Master runtime is not rust-clusterd");
        }
        if health["rpcProtocolVersion"].as_u64() == Some(11) {
            ok("RPC protocol v11 advertised");
        } else {
            warn("Unexpected RPC protocol version");
        }
        if health.get("engineRunning").is_some() {
            ok("Engine status reported");
        }
        if health.get("draining").is_some() {
            ok("Draining state reported");
        }
        if health.get("ready").is_some() {
            ok("Readiness state reported");
        }
        if health.get("verifiedWorkers").is_some() {
            ok("Verified workers count reported");
        }
        if let Some(reasons) = health["degradedReasons"].as_array() {
            if !reasons.is_empty() {
                let joined: Vec<&str> = reasons.iter().filter_map(|v| v.as_str()).collect();
                warn(&format!(
                    "Master reports degraded reasons - {}",
                    joined.join(", ")
                ));
            }
        }
    } else {
        fail(&format!("Master unreachable at {master} (HTTP {st_h})"));
    }

    let (st_m, metrics) = get_text(&client, &master, "/metrics", token.as_deref()).await;
    if st_m == 200 && metrics.contains("silica_") {
        ok("/metrics endpoint available");
    } else if st_m == 401 {
        warn("/metrics requires Authorization Bearer token");
    } else {
        warn(&format!("/metrics unavailable (HTTP {st_m})"));
    }

    if token.is_some() {
        ok("CLUSTER_API_TOKEN configured");
    } else {
        println!("  [INFO] CLUSTER_API_TOKEN not set (allowed for loopback dev)");
    }

    let secret = std::env::var("CLUSTER_SECRET").unwrap_or_default();
    if secret.trim().is_empty() || crate::protocol::is_default_cluster_secret(&secret) {
        warn("CLUSTER_SECRET is default or empty - non-loopback binds will be refused");
    } else {
        ok("CLUSTER_SECRET customized");
    }

    if full {
        let llama = resolve_llama_server_binary(None, None);
        if Path::new(&llama).is_file() || Command::new(&llama).arg("--version").output().is_ok() {
            ok(&format!("llama-server binary found: {llama}"));
        } else {
            warn("llama-server binary not found");
        }
        match count_adb_devices() {
            Some(devs) => {
                println!(
                    "  [INFO] ADB devices attached: {} ({})",
                    devs.len(),
                    if devs.is_empty() {
                        "none".to_string()
                    } else {
                        devs.join(", ")
                    }
                );
            }
            None => println!("  [INFO] adb not available on PATH"),
        }
    }

    println!();
    println!("========================================================================");
    println!(" SUMMARY: {passed} passed, {warned} warned, {failed} failed");
    println!("========================================================================");
    println!();
    if failed > 0 {
        1
    } else {
        0
    }
}

async fn cmd_preflight(args: &[String]) -> i32 {
    let base_url = flag_value(args, "--base-url")
        .or_else(|| flag_value(args, "--master"))
        .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let token = flag_value(args, "--api-token")
        .or_else(|| std::env::var("CLUSTER_API_TOKEN").ok())
        .filter(|s| !s.trim().is_empty());
    let require_workers = flag_value(args, "--require-workers")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let strict = has_flag(args, "--strict");

    println!("==============================================================================");
    println!(" Silica Cluster — Local Hardware Pre-Flight Readiness Check (Rust)");
    println!(" Target Master : {base_url}");
    println!("==============================================================================");

    let client = build_local_client(5);
    let mut failures: Vec<String> = Vec::new();

    // 1. Health & Version
    let (st_h, health) = get_json(&client, &base_url, "/health", token.as_deref()).await;
    let (st_v, version) = get_json(&client, &base_url, "/api/version", token.as_deref()).await;
    if st_h != 200 || health["service"].as_str() != Some("Silica Cluster") {
        failures.push(format!("/health check failed: HTTP {st_h} {health}"));
    } else {
        let runtime = if st_v == 200 {
            version["runtime"]
                .as_str()
                .or_else(|| health["runtime"].as_str())
        } else {
            health["runtime"].as_str()
        }
        .unwrap_or("unknown");
        let proto = health["rpcProtocolVersion"].as_u64().unwrap_or(11);
        let ready = health["ready"].as_bool().unwrap_or(false);
        let verified_cnt = health["verifiedWorkers"].as_u64().unwrap_or(0);
        println!(
            "[PASS] Master Online       : Silica Cluster ({runtime}, protocol v{proto}, ready={ready}, verifiedWorkers={verified_cnt})"
        );
        if let Some(reasons) = health["degradedReasons"].as_array() {
            if !reasons.is_empty() {
                let joined: Vec<&str> = reasons.iter().filter_map(|v| v.as_str()).collect();
                println!("[INFO] Health Degraded     : {}", joined.join(", "));
            }
        }
    }

    // 2. Beacon v11
    let (st_b, beacon) =
        get_json(&client, &base_url, "/api/cluster/beacon", token.as_deref()).await;
    let proto_ver = beacon["protocolVersion"].as_u64();
    let hs_ver = beacon["handshakeVersion"].as_u64().or(proto_ver);
    if st_b != 200 || proto_ver != Some(11) || beacon["ok"].as_bool() != Some(true) {
        failures.push(format!(
            "/api/cluster/beacon invalid (expected protocolVersion=11): HTTP {st_b} {beacon}"
        ));
    } else {
        println!(
            "[PASS] Discovery Beacon    : RPC v{} (handshake v{}) on masterPort={}",
            proto_ver.unwrap_or(0),
            hs_ver.unwrap_or(0),
            beacon["masterPort"].as_u64().unwrap_or(0)
        );
    }

    // 3. Hardware & Simulation Guard
    let (st_hw, hw_payload) = get_json(
        &client,
        &base_url,
        "/api/cluster/hardware",
        token.as_deref(),
    )
    .await;
    let (st_s, state) = get_json(&client, &base_url, "/api/cluster/state", token.as_deref()).await;
    if st_hw != 200 || st_s != 200 {
        failures.push(format!(
            "Hardware/state query failed: /hardware={st_hw}, /state={st_s}"
        ));
    } else {
        if state["simulationConfig"]["enabled"].as_bool() == Some(true) {
            failures.push("Simulation mode is enabled (fake hardware reported).".to_string());
        } else {
            println!("[PASS] Simulation Guard    : Disabled (100% live hardware telemetry active)");
        }
        let mhw = &state["masterHardware"];
        let gpu_name = mhw["gpuName"]
            .as_str()
            .or_else(|| hw_payload["host"]["gpu_name"].as_str())
            .unwrap_or("CPU-only");
        let vram_mb = mhw["vramTotalMb"]
            .as_f64()
            .or_else(|| hw_payload["host"]["vram_total_mb"].as_f64())
            .unwrap_or(0.0);
        let ram_mb = mhw["totalRamMb"]
            .as_f64()
            .or_else(|| hw_payload["host"]["total_ram_mb"].as_f64())
            .unwrap_or(0.0);
        println!(
            "[PASS] Master Host Probe   : {} | RAM {ram_mb:.0} MB | GPU: {gpu_name} ({vram_mb:.0} MB VRAM)",
            mhw["hostname"].as_str().unwrap_or("localhost")
        );
        let local_gpus = mhw["localGpus"]
            .as_array()
            .or_else(|| hw_payload["host"]["local_gpus"].as_array());
        if let Some(gpus) = local_gpus {
            for g in gpus {
                let kind = if g["isDiscrete"].as_bool() == Some(true) {
                    "dGPU"
                } else {
                    "iGPU"
                };
                println!(
                    "       - {}: {} [{kind}] ({:.0} MB total, {:.0} MB free)",
                    g["devId"].as_str().unwrap_or("?"),
                    g["name"].as_str().unwrap_or("?"),
                    g["totalMb"].as_f64().unwrap_or(0.0),
                    g["freeMb"].as_f64().unwrap_or(0.0)
                );
            }
        }

        let workers = hw_payload["verifiedWorkers"]
            .as_array()
            .or_else(|| state["connectedWorkers"].as_array());
        let worker_count = workers.map_or(0, Vec::len);
        println!("[INFO] Verified Workers    : {worker_count} connected");
        if let Some(list) = workers {
            for w in list {
                let nid = w["node_id"]
                    .as_str()
                    .or_else(|| w["nodeId"].as_str())
                    .unwrap_or("unknown");
                let rport = w["rpc_port"]
                    .as_u64()
                    .or_else(|| w["rpcPort"].as_u64())
                    .unwrap_or(0);
                let gport = w["ggml_rpc_port"]
                    .as_u64()
                    .or_else(|| w["ggmlRpcPort"].as_u64())
                    .unwrap_or(0);
                let nready = w["native_rpc_ready"]
                    .as_bool()
                    .or_else(|| w["nativeRpcReady"].as_bool())
                    .unwrap_or(false);
                let rtt = w["rtt_p95_ms"]
                    .as_f64()
                    .or_else(|| w["rttMs"].as_f64())
                    .unwrap_or(0.0);
                let bw = w["bandwidth_mbps"]
                    .as_f64()
                    .or_else(|| w["bandwidthMbps"].as_f64())
                    .unwrap_or(0.0);
                let loss = w["pkt_loss_pct"]
                    .as_f64()
                    .or_else(|| w["pktLossPct"].as_f64())
                    .unwrap_or(0.0);
                let link = w["transport"]
                    .as_str()
                    .or_else(|| w["link_type"].as_str())
                    .or_else(|| w["linkType"].as_str())
                    .unwrap_or("");
                println!(
                    "       - {nid} (v11 :{rport}, ggml :{gport}, nativeRpcReady={nready}, RTT={rtt:.1}ms, BW={bw:.0}Mbps, loss={loss:.1}%)"
                );
                if strict {
                    let is_usb = link.to_ascii_lowercase().contains("usb")
                        || w["ip"].as_str().is_some_and(|ip| ip.starts_with("127."));
                    if !nready {
                        failures.push(format!(
                            "--strict: worker {nid} reported nativeRpcReady=false"
                        ));
                    }
                    if is_usb {
                        if rtt > 10.0 {
                            failures.push(format!(
                                "--strict: USB worker {nid} RTT p95 {rtt:.1} ms > 10.0 ms"
                            ));
                        }
                        if loss > 0.0 {
                            failures.push(format!(
                                "--strict: USB worker {nid} pkt loss {loss:.2}% > 0.0%"
                            ));
                        }
                        if bw < 80.0 {
                            failures.push(format!(
                                "--strict: USB worker {nid} bandwidth {bw:.0} Mbps < 80 Mbps"
                            ));
                        }
                    }
                }
            }
        }

        if worker_count < require_workers {
            failures.push(format!(
                "Expected at least {require_workers} verified workers, found {worker_count}"
            ));
        }
    }

    // 4. Network Audit
    let (st_a, audit) = get_json(
        &client,
        &base_url,
        "/api/cluster/network-audit",
        token.as_deref(),
    )
    .await;
    if st_a != 200 || audit.get("summary").is_none() {
        failures.push(format!(
            "/api/cluster/network-audit failed: HTTP {st_a} {audit}"
        ));
    } else {
        println!(
            "[PASS] Network Audit       : Rating={}, avgRtt={}ms",
            audit["summary"]["clusterRating"].as_str().unwrap_or("?"),
            audit["summary"]["avgRttMs"].as_f64().unwrap_or(0.0)
        );
    }

    // 5. Host tooling
    let llama = resolve_llama_server_binary(None, None);
    let llama_ok =
        Path::new(&llama).is_file() || Command::new(&llama).arg("--version").output().is_ok();
    if llama_ok {
        println!("[PASS] llama-server Binary : {llama}");
    } else {
        println!("[WARN] llama-server Binary : Not found");
        if strict {
            failures.push("--strict: llama-server missing".to_string());
        }
    }

    if let Some(devs) = count_adb_devices() {
        println!(
            "[INFO] Host ADB Devices    : {} attached ({})",
            devs.len(),
            if devs.is_empty() {
                "none".to_string()
            } else {
                devs.join(", ")
            }
        );
    }

    println!("==============================================================================");
    if !failures.is_empty() {
        for f in &failures {
            eprintln!("[FAIL] {f}");
        }
        return 1;
    }
    println!(" PRE-FLIGHT CHECK PASSED — READY FOR LOCAL HARDWARE DEPLOYMENT");
    println!("==============================================================================");
    0
}

#[derive(Debug, Clone, PartialEq)]
struct SampleStats {
    median: f64,
    min: f64,
    max: f64,
    stdev: f64,
}

fn compute_stats(samples: &[f64]) -> Option<SampleStats> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let median = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    };
    let min = sorted[0];
    let max = sorted[n - 1];
    let mean = sorted.iter().sum::<f64>() / n as f64;
    let variance = sorted.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64;
    Some(SampleStats {
        median,
        min,
        max,
        stdev: variance.sqrt(),
    })
}

fn parse_port_list(raw: &str) -> Vec<u16> {
    raw.split(',')
        .filter_map(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .collect()
}

async fn cmd_bench(args: &[String]) -> i32 {
    let base_url = flag_value(args, "--base-url")
        .or_else(|| flag_value(args, "--url"))
        .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let token = flag_value(args, "--api-token")
        .or_else(|| std::env::var("CLUSTER_API_TOKEN").ok())
        .filter(|s| !s.trim().is_empty());
    let runs: usize = flag_value(args, "--runs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(3)
        .clamp(1, 20);
    let max_tokens: u32 = flag_value(args, "--max-gen-tokens")
        .and_then(|s| s.parse().ok())
        .unwrap_or(128)
        .clamp(1, 4096);
    let prompt = flag_value(args, "--prompt").unwrap_or_else(|| {
        "Write a short concise paragraph explaining how distributed LLM layer sharding works."
            .to_string()
    });
    let skip_warmup = has_flag(args, "--no-warmup");
    let json_out = has_flag(args, "--json");

    let client = build_local_client(180);
    let (health_status, health) = get_json(&client, &base_url, "/health", token.as_deref()).await;
    if health_status != 200 {
        eprintln!("[FAIL] Master /health returned HTTP {health_status} at {base_url}");
        return 1;
    }
    let engine_ready = health
        .get("ready")
        .or_else(|| health.get("engineRunning"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !engine_ready {
        eprintln!(
            "[FAIL] Master engine is not ready (load a model before running `clusterd bench`)"
        );
        return 1;
    }

    let endpoint = format!("{}/v1/chat/completions", base_url.trim_end_matches('/'));
    let total_iters = if skip_warmup { runs } else { runs + 1 };
    let mut decode_rates = Vec::with_capacity(runs);
    let mut prompt_rates = Vec::with_capacity(runs);
    let mut wall_secs = Vec::with_capacity(runs);
    let mut completion_tokens_seen = 0u64;

    if !json_out {
        println!("========================================================================");
        println!(" SILICA BENCH — Native Rust Inference Benchmark ({base_url})");
        println!(
            " Runs: {runs} measured (+{} warmup) | max_tokens={max_tokens} | cache_prompt=false",
            if skip_warmup { 0 } else { 1 }
        );
        println!("========================================================================");
    }

    for iter in 0..total_iters {
        let is_warmup = !skip_warmup && iter == 0;
        let payload = serde_json::json!({
            "messages": [{ "role": "user", "content": prompt }],
            "max_tokens": max_tokens,
            "temperature": 0.0,
            "stream": false,
            "cache_prompt": false,
        });
        let mut req = client.post(&endpoint).json(&payload);
        if let Some(tok) = token.as_deref() {
            req = req.bearer_auth(tok);
        }
        let started = std::time::Instant::now();
        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                eprintln!("[FAIL] Request failed: {err}");
                return 1;
            }
        };
        let status = resp.status();
        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(err) => {
                eprintln!("[FAIL] Invalid JSON response (HTTP {status}): {err}");
                return 1;
            }
        };
        let elapsed = started.elapsed().as_secs_f64();
        if !status.is_success() {
            eprintln!("[FAIL] /v1/chat/completions returned HTTP {status}: {body}");
            return 1;
        }
        let timings = body.get("timings");
        let pred_per_s = timings
            .and_then(|t| t.get("predicted_per_second"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let prompt_per_s = timings
            .and_then(|t| t.get("prompt_per_second"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let pred_n = timings
            .and_then(|t| t.get("predicted_n"))
            .and_then(Value::as_u64)
            .or_else(|| {
                body.get("usage")
                    .and_then(|u| u.get("completion_tokens"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(0);

        if is_warmup {
            if !json_out {
                println!("  [warmup] {elapsed:.2}s | decode={pred_per_s:.2} tok/s | prompt={prompt_per_s:.2} tok/s | tokens={pred_n}");
            }
            continue;
        }
        decode_rates.push(pred_per_s);
        prompt_rates.push(prompt_per_s);
        wall_secs.push(elapsed);
        completion_tokens_seen = pred_n;
        if !json_out {
            let idx = decode_rates.len();
            println!("  [run {idx}/{runs}] {elapsed:.2}s | decode={pred_per_s:.2} tok/s | prompt={prompt_per_s:.2} tok/s | tokens={pred_n}");
        }
    }

    let Some(ds) = compute_stats(&decode_rates) else {
        return 1;
    };
    let ps = compute_stats(&prompt_rates).unwrap_or(SampleStats {
        median: 0.0,
        min: 0.0,
        max: 0.0,
        stdev: 0.0,
    });
    let ws = compute_stats(&wall_secs).unwrap_or(SampleStats {
        median: 0.0,
        min: 0.0,
        max: 0.0,
        stdev: 0.0,
    });

    if json_out {
        let report = serde_json::json!({
            "baseUrl": base_url,
            "runs": runs,
            "maxTokens": max_tokens,
            "completionTokens": completion_tokens_seen,
            "decodeTokPerSec": { "median": ds.median, "min": ds.min, "max": ds.max, "stdev": ds.stdev },
            "promptTokPerSec": { "median": ps.median, "min": ps.min, "max": ps.max, "stdev": ps.stdev },
            "wallSecs": { "median": ws.median, "min": ws.min, "max": ws.max, "stdev": ws.stdev },
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!("------------------------------------------------------------------------");
        println!(
            "  MEDIAN decode : {:.2} tok/s (min={:.2}, max={:.2}, stdev={:.2})",
            ds.median, ds.min, ds.max, ds.stdev
        );
        println!(
            "  MEDIAN prompt : {:.2} tok/s (min={:.2}, max={:.2}, stdev={:.2})",
            ps.median, ps.min, ps.max, ps.stdev
        );
        println!(
            "  MEDIAN wall   : {:.2} s     (min={:.2}, max={:.2}, stdev={:.2})",
            ws.median, ws.min, ws.max, ws.stdev
        );
        println!("========================================================================");
    }
    0
}

async fn cmd_verify_fleet(args: &[String]) -> i32 {
    let base_url = flag_value(args, "--base-url")
        .or_else(|| flag_value(args, "--url"))
        .unwrap_or_else(|| "http://127.0.0.1:3000".to_string());
    let token = flag_value(args, "--api-token")
        .or_else(|| std::env::var("CLUSTER_API_TOKEN").ok())
        .filter(|s| !s.trim().is_empty());
    let secret = flag_value(args, "--secret")
        .or_else(|| std::env::var("CLUSTER_SECRET").ok())
        .unwrap_or_else(|| crate::protocol::DEFAULT_CLUSTER_SECRET.to_string());
    let ports = flag_value(args, "--probe-ports")
        .or_else(|| flag_value(args, "--probe-port"))
        .map(|s| parse_port_list(&s))
        .unwrap_or_default();
    let bw_probe = has_flag(args, "--bw-probe");
    let require_workers: usize = flag_value(args, "--require-workers")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    println!("========================================================================");
    println!(" SILICA VERIFY-FLEET — Native Rust v11 Handshake & Readiness Check");
    println!(" Master: {base_url}");
    println!("========================================================================");

    let client = build_local_client(10);
    let mut failures = 0usize;

    let (health_status, health) = get_json(&client, &base_url, "/health", token.as_deref()).await;
    if health_status != 200 {
        println!("  [FAIL] Master /health returned HTTP {health_status}");
        failures += 1;
    } else {
        let verified = health
            .get("verifiedWorkers")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let proto = health
            .get("rpcProtocolVersion")
            .or_else(|| health.get("protocolVersion"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        println!("  [OK]   Master online (protocol v{proto}, verifiedWorkers={verified})");
        if require_workers > 0 && verified < require_workers {
            println!("  [FAIL] Expected >= {require_workers} verified workers, saw {verified}");
            failures += 1;
        }
    }

    let (state_status, state) =
        get_json(&client, &base_url, "/api/cluster/state", token.as_deref()).await;
    if state_status == 200 {
        let nodes = state
            .get("plan")
            .and_then(|p| p.get("nodes"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for w in &nodes {
            let node_id = w.get("nodeId").and_then(Value::as_str).unwrap_or("");
            if node_id == "master-host" {
                continue;
            }
            let name = w
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if node_id.is_empty() {
                    "worker"
                } else {
                    node_id
                });
            let native = w
                .get("nativeRpcReady")
                .or_else(|| w.get("loadState").and_then(|ls| ls.get("nativeRpcReady")))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rtt = w
                .get("rttP95Ms")
                .or_else(|| w.get("rttMs"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let bw = w
                .get("bandwidthMbps")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let layers = w
                .get("allocatedLayers")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            println!(
                "  [NODE] {name:<32} nativeRpcReady={native:<5} layers={layers:<3} rtt={rtt:.1} ms  bw={bw:.0} Mb/s"
            );
        }
    }

    for port in ports {
        let addr: std::net::SocketAddr = match format!("127.0.0.1:{port}").parse() {
            Ok(a) => a,
            Err(_) => {
                failures += 1;
                continue;
            }
        };
        match crate::protocol::probe_worker_handshake(addr, &secret, Duration::from_millis(2500)) {
            Ok((frame, rtt_ms)) => {
                println!(
                    "  [OK]   127.0.0.1:{port} v11 HMAC verified (cap={} MB, cores={}, rtt={rtt_ms:.1} ms)",
                    frame.safe_cap_mb, frame.big_cores
                );
                if bw_probe {
                    let bw_start = std::time::Instant::now();
                    match crate::protocol::probe_worker_bandwidth(
                        addr,
                        &secret,
                        Duration::from_millis(5000),
                    ) {
                        Ok(mbps) => {
                            let ms = bw_start.elapsed().as_secs_f64() * 1000.0;
                            println!("         BWPR echo: {mbps:.1} Mb/s ({ms:.1} ms)");
                        }
                        Err(err) => {
                            println!("         BWPR echo unavailable: {err}");
                        }
                    }
                }
            }
            Err(err) => {
                println!(
                    "  [FAIL] 127.0.0.1:{port} v11 handshake failed: {err} (pass --secret <device-hmacKey> for paired workers)"
                );
                failures += 1;
            }
        }
    }

    println!("========================================================================");
    if failures == 0 {
        println!(" FLEET VERIFICATION PASSED");
        0
    } else {
        println!(" FLEET VERIFICATION FAILED ({failures} error(s))");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_stats_handles_odd_even_and_empty() {
        assert_eq!(compute_stats(&[]), None);
        let odd = compute_stats(&[10.0, 2.0, 4.0]).unwrap();
        assert_eq!(odd.median, 4.0);
        assert_eq!(odd.min, 2.0);
        assert_eq!(odd.max, 10.0);
        let even = compute_stats(&[1.0, 5.0, 3.0, 7.0]).unwrap();
        assert_eq!(even.median, 4.0);
    }

    #[test]
    fn parse_port_list_filters_invalid_entries() {
        assert_eq!(
            parse_port_list("50055, 50056, bad, 0, 50057"),
            vec![50055, 50056, 50057]
        );
    }

    #[test]
    fn sanitize_model_id_replaces_non_alnum_chars() {
        assert_eq!(sanitize_model_id("qwen2.5/3b:q4"), "qwen2_5_3b_q4");
        assert_eq!(sanitize_model_id("my-model_v1"), "my-model_v1");
    }

    #[test]
    fn flag_helpers_parse_expected_values() {
        let args = vec![
            "--master".to_string(),
            "http://127.0.0.1:3000".to_string(),
            "--strict".to_string(),
        ];
        assert_eq!(
            flag_value(&args, "--master").as_deref(),
            Some("http://127.0.0.1:3000")
        );
        assert!(has_flag(&args, "--strict"));
        assert!(!has_flag(&args, "--full"));
        assert_eq!(flag_value(&args, "--missing"), None);
    }

    #[test]
    fn cache_stats_counts_files_and_bytes_recursively() {
        let dir = std::env::temp_dir().join(format!(
            "silica-cli-cache-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sub = dir.join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.join("a.bin"), vec![1u8; 100]).unwrap();
        fs::write(sub.join("b.bin"), vec![2u8; 250]).unwrap();
        let (files, bytes) = collect_cache_stats(&dir);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(files, 2);
        assert_eq!(bytes, 350);
    }
}
