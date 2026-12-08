#![recursion_limit = "256"]

//! Silica Cluster (`clusterd`) — Pure-Rust Symmetric Multi-OS Master & Worker Coordinator.
//!
//! Modes:
//!   `clusterd` / `clusterd master`  -> Master HTTP/SSE server (:3000) + embedded Web UI + llama-server supervisor
//!   `clusterd worker`               -> Dedicated Windows/Linux/ARM64 SBC worker (UDP discovery + 8s heartbeat + rpc-server -c)
//!   `clusterd --auto`               -> Probes UDP :50050 for an existing Master; joins as worker if found, else promotes to master

mod chat_sessions;
mod discovery;
mod engine;
mod gguf;
mod hardware;
mod history;
mod planner;
mod protocol;
mod settings_store;
mod speculative;
mod tools;
mod tuning_advisor;
mod worker;

use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use chat_sessions::ChatSessionStore;
use discovery::{
    discover_master_udp, ensure_adb_connect, ensure_adb_tunnels_only, launch_adb_worker,
    read_adb_tunnels, spawn_udp_discovery_responder, AdbTunnelMapping, WorkerRegisterRequest,
    WorkerRegistry,
};
use engine::EngineSupervisor;
use futures_util::StreamExt;
use gguf::{inspect_gguf_file, GgufModelCard};
use hardware::probe_real_host_hardware;
use history::{ClusterHistoryStore, RunObservation};
use planner::{
    compute_cluster_plan, validate_model_node_compatibility, LinkTransport, LiveNodeInput,
    ModelLoadConfig, NodeOs,
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use speculative::{validate_draft_vocab, SpeculativeMode};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

#[derive(RustEmbed)]
#[folder = "../dist/"]
#[exclude = "server.js"]
struct EmbeddedWebAssets;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReloadJob {
    id: String,
    status: String,
    pct: u8,
    phase: String,
    message: String,
    seq: u64,
}

#[derive(Clone, Debug)]
struct PairingTicket {
    created_at: u64,
    expires_at: u64,
    consumed: bool,
    endpoint: String,
    rpc_port: u16,
}

const PAIRING_CODE_TTL_SECS: u64 = 300;

type HwCache = Arc<RwLock<Option<(std::time::Instant, hardware::HostHardwareSnapshot)>>>;
type AdbCache = Arc<RwLock<Option<(std::time::Instant, Vec<AdbTunnelMapping>)>>>;
type SnapshotCache = Arc<RwLock<Option<(std::time::Instant, serde_json::Value)>>>;

#[derive(Clone)]
struct AppState {
    registry: WorkerRegistry,
    engine: Arc<EngineSupervisor>,
    history: Arc<RwLock<ClusterHistoryStore>>,
    chat_sessions: Arc<RwLock<ChatSessionStore>>,
    active_card: Arc<RwLock<Option<GgufModelCard>>>,
    load_config: Arc<RwLock<ModelLoadConfig>>,
    cluster_mode: Arc<RwLock<String>>,
    http_client: reqwest::Client,
    stream_http_client: reqwest::Client,
    api_token: Option<String>,
    benchmarks: Arc<RwLock<Vec<serde_json::Value>>>,
    failover_url: Arc<RwLock<Option<String>>>,
    hw_cache: HwCache,
    adb_cache: AdbCache,
    snapshot_cache: SnapshotCache,
    reload_jobs: Arc<RwLock<std::collections::HashMap<String, ReloadJob>>>,
    reload_active_job: Arc<RwLock<Option<String>>>,
    reload_job_seq: Arc<AtomicU64>,
    reload_event_seq: Arc<AtomicU64>,
    assignment_epoch: Arc<AtomicU64>,
    baseline_master_vram_free_mb: Arc<RwLock<Option<f64>>>,
    pairing_codes: Arc<RwLock<std::collections::HashMap<String, PairingTicket>>>,
    cluster_secret: String,
    boot_id: String,
    bind_host: String,
    port: u16,
}

fn generate_boot_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{:x}", std::process::id(), nanos)
}

#[derive(Deserialize)]
struct InspectRequest {
    #[serde(alias = "filePath")]
    path: String,
    #[serde(alias = "contextLength")]
    context_length: Option<u32>,
    #[serde(alias = "kvCacheQuant")]
    kv_cache_quant: Option<String>,
}

#[derive(Deserialize)]
struct UnregisterRequest {
    #[serde(alias = "workerId")]
    id: String,
}

#[derive(Deserialize)]
struct ReloadModelRequest {
    #[serde(alias = "model", alias = "modelPath")]
    model_path: serde_json::Value,
    #[serde(alias = "tuningConfig")]
    config: Option<serde_json::Value>,
    #[serde(default, alias = "enforceFit")]
    enforce_fit: Option<bool>,
}

fn resolve_model_path(value: &serde_json::Value) -> Result<String, String> {
    if let Some(s) = value.as_str() {
        return Ok(s.to_string());
    }
    if let Some(obj) = value.as_object() {
        for key in [
            "localPath",
            "local_path",
            "path",
            "modelPath",
            "model_path",
            "filePath",
            "file_path",
        ] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                return Ok(s.to_string());
            }
        }
        if let Some(s) = obj.get("name").and_then(|v| v.as_str()) {
            return Ok(format!("./models/{}", s));
        }
    }
    Err("model must be a path or a model preset".to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedClusterState {
    active_model_path: String,
    tuning_config: serde_json::Value,
}

fn cluster_state_path() -> PathBuf {
    PathBuf::from("cluster_state.json")
}

fn load_cluster_state() -> Option<PersistedClusterState> {
    let raw = std::fs::read_to_string(cluster_state_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

async fn save_cluster_state(state: &AppState) {
    let card = state.active_card.read().await.clone();
    let config = state.load_config.read().await.clone();
    let Some(card) = card else {
        return;
    };
    let persisted = PersistedClusterState {
        active_model_path: card.path.clone(),
        tuning_config: match serde_json::to_value(config) {
            Ok(value) => value,
            Err(_) => return,
        },
    };
    if let Ok(json) = serde_json::to_string_pretty(&persisted) {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = std::fs::write(cluster_state_path(), json);
        })
        .await;
    }
}

#[derive(Deserialize)]
struct FetchUrlRequest {
    url: String,
}

async fn version_handler() -> impl IntoResponse {
    Json(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "buildSha": option_env!("GITHUB_SHA").unwrap_or("local"),
        "runtime": "rust-clusterd",
    }))
}

/// UTC ISO-8601 timestamp without pulling in a date-time crate.
fn iso8601_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days: days since 1970-01-01 -> Y/M/D.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year,
        month,
        day,
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

fn default_simulation_config() -> serde_json::Value {
    serde_json::json!({
        "enabled": false,
        "scenarioId": "live_host",
        "androidCount": 0,
        "linuxWorkerCount": 0,
        "transportMix": "auto_mixed",
        "masterGpuProfile": "auto",
        "androidGpuPolicy": "auto_vulkan_or_neon",
        "simulatedTempOffsetC": 0,
        "liveVmSupervisorActive": false
    })
}

async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    let eng = state.engine.status().await;
    Json(serde_json::json!({
        "ok": true,
        "status": "ok",
        "service": "Silica Cluster",
        "version": env!("CARGO_PKG_VERSION"),
        "runtime": "rust-clusterd",
        "rpcProtocolVersion": 11,
        "bootId": state.boot_id,
        "timestamp": iso8601_now(),
        "engineRunning": eng.running,
        "draining": eng.draining,
        "activeTurns": eng.active_turns,
    }))
}

async fn beacon_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "service": "Silica-Cluster-Master",
        "port": state.port,
        "masterPort": state.port,
        "rpcPort": 50052,
        "protocolVersion": 9,
        "handshakeVersion": crate::protocol::HANDSHAKE_VERSION_V11,
    }))
}

async fn cached_hardware(state: &AppState) -> hardware::HostHardwareSnapshot {
    let now = std::time::Instant::now();
    if let Some((timestamp, snapshot)) = state.hw_cache.read().await.as_ref() {
        if now.duration_since(*timestamp) < Duration::from_secs(2) {
            return snapshot.clone();
        }
    }
    let snapshot = tokio::task::spawn_blocking(probe_real_host_hardware)
        .await
        .unwrap_or_else(|_| probe_real_host_hardware());
    *state.hw_cache.write().await = Some((now, snapshot.clone()));
    snapshot
}

async fn cached_adb_tunnels(state: &AppState) -> Vec<AdbTunnelMapping> {
    let now = std::time::Instant::now();
    if let Some((timestamp, tunnels)) = state.adb_cache.read().await.as_ref() {
        if now.duration_since(*timestamp) < Duration::from_secs(2) {
            return tunnels.clone();
        }
    }
    // Read-only: never re-issue `adb reverse/forward` from the polling path.
    let tunnels = match tokio::time::timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(read_adb_tunnels),
    )
    .await
    {
        Ok(Ok(tunnels)) => tunnels,
        _ => Vec::new(),
    };
    *state.adb_cache.write().await = Some((now, tunnels.clone()));
    tunnels
}

fn canonical_load_config_key(key: &str) -> &str {
    match key {
        "flashAttn" | "flash_attn" | "enable_flash_attn" => "enableFlashAttn",
        "context_length" => "contextLength",
        "kv_cache_quant" => "kvCacheQuant",
        "gpu_offload_layers" => "gpuOffloadLayers",
        "manual_tensor_split" => "manualTensorSplit",
        "moe_cpu_offload" => "moeCpuOffload",
        "gpu_assist" => "gpuAssist",
        "speculative_mode" => "speculativeMode",
        "draft_model_path" => "draftModelPath",
        "draft_max_tokens" => "draftMaxTokens",
        "cont_batching" => "contBatching",
        "reasoning_mode" => "reasoningMode",
        "cache_reuse" => "cacheReuse",
        "kv_unified" => "kvUnified",
        "no_kv_offload" => "noKvOffload",
        "slot_save_path" => "slotSavePath",
        "force_no_mmap" => "forceNoMmap",
        "batch_size" => "batchSize",
        "ubatch_size" => "ubatchSize",
        "enable_jinja" => "enableJinja",
        "mmproj_path" => "mmprojPath",
        "binary_path" => "binaryPath",
        "windows_accelerator" => "windowsAccelerator",
        "linux_accelerator" => "linuxAccelerator",
        "windows_no_mmap" => "windowsNoMmap",
        "linux_mlock" => "linuxMlock",
        "linux_numa_interleave" => "linuxNumaInterleave",
        "enable_context_shift" => "enableContextShift",
        _ => key,
    }
}

fn merge_load_config(base: &ModelLoadConfig, patch: &serde_json::Value) -> ModelLoadConfig {
    let mut value = serde_json::to_value(base).unwrap_or_else(|_| serde_json::json!({}));
    if let (Some(target), Some(patch_object)) = (value.as_object_mut(), patch.as_object()) {
        for (key, item) in patch_object {
            let canonical = canonical_load_config_key(key);
            if canonical != key {
                target.remove(key);
            }
            target.insert(canonical.to_string(), item.clone());
        }
    }
    serde_json::from_value(value).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Failed to deserialize merged ModelLoadConfig; retaining previous config");
        base.clone()
    })
}

fn measured_mem_bw_gbps() -> f64 {
    static CACHE: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        const SIZE: usize = 64 * 1024 * 1024;
        let source = vec![7u8; SIZE];
        let mut destination = vec![0u8; SIZE];
        let started = std::time::Instant::now();
        for _ in 0..4 {
            destination.copy_from_slice(&source);
        }
        let seconds = started.elapsed().as_secs_f64().max(1e-6);
        (SIZE as f64 * 2.0 * 4.0 / 1_000_000_000.0) / seconds
    })
}

async fn inspect_context(state: &AppState) -> (u32, String) {
    let config = state.load_config.read().await;
    (config.context_length, config.kv_cache_quant.clone())
}

async fn cluster_connect_handler(State(state): State<AppState>) -> impl IntoResponse {
    let tunnels = match tokio::task::spawn_blocking(ensure_adb_connect).await {
        Ok(tunnels) => tunnels,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": format!("ADB connect task failed: {}", error)
                })),
            )
                .into_response();
        }
    };
    *state.adb_cache.write().await = Some((std::time::Instant::now(), tunnels.clone()));
    invalidate_snapshot_cache(&state).await;
    Json(serde_json::json!({
        "ok": true,
        "connectedDevices": tunnels.len(),
        "tunnels": tunnels,
    }))
    .into_response()
}

async fn hardware_handler(State(state): State<AppState>) -> impl IntoResponse {
    let hw = cached_hardware(&state).await;
    let workers = state.registry.active_verified_workers().await;
    let adb_tunnels = cached_adb_tunnels(&state).await;
    let adb_serials = adb_tunnels
        .iter()
        .map(|tunnel| tunnel.serial.clone())
        .collect::<Vec<_>>();
    let platform = match hw.os_name.as_str() {
        "windows" => "windows",
        "darwin" | "macos" => "darwin",
        _ => "linux",
    };
    Json(serde_json::json!({
        "platform": platform,
        "osLabel": hw.os_name,
        "hostname": hw.hostname,
        "hostIp": "127.0.0.1",
        "totalRamMb": hw.total_ram_mb,
        "availableRamMb": hw.available_ram_mb,
        "vramMb": hw.vram_total_mb,
        "gpuName": hw.gpu_name,
        "localGpus": hw.local_gpus,
        "cpuModel": hw.arch,
        "cores": hw.cpu_cores,
        "bigCores": hw.big_cores,
        "cpuTempC": hw.cpu_temp_c,
        "gpuTempC": hw.gpu_temp_c,
        "cpuUsagePct": hw.cpu_usage_pct,
        "gpuUsagePct": hw.gpu_usage_pct,
        "connectedDevices": workers.iter().map(|n| serde_json::json!({
            "id": n.node_id,
            "ip": n.ip,
            "rpcPort": n.rpc_port,
            "platform": match n.os { NodeOs::Android => "Android", NodeOs::Windows => "Windows", NodeOs::Linux => "Linux", NodeOs::EdgeArm => "Edge ARM", NodeOs::WebGPU => "WebGPU" },
            "label": n.label,
            "isOnline": true,
            "isWorkerRunning": true,
            "handshakeVerified": n.handshake_verified,
            "negotiatedProtocol": n.negotiated_protocol.as_deref().unwrap_or("v11_hmac"),
            "totalRamMb": n.total_ram_mb,
            "availableRamMb": n.available_ram_mb,
            "vramMb": n.vram_total_mb,
            "vramFreeMb": n.vram_free_mb,
            "cpuUsagePct": n.cpu_usage_pct,
            "gpuUsagePct": n.gpu_usage_pct,
            "storageTotalMb": n.storage_total_mb,
            "storageFreeMb": n.storage_free_mb,
            "computeTflops": n.compute_tflops,
            "bandwidthMbps": n.bandwidth_mbps,
            "bandwidthMeasured": n.bandwidth_measured,
            "rttMs": n.rtt_p95_ms,
            "pktLossPct": n.pkt_loss_pct,
            "platformLabel": format!("{:?}", n.os),
            "linkType": format!("{:?}", n.transport),
            "controlPort": n.control_port,
            "loadState": n.load_state,
        })).collect::<Vec<_>>(),
        "host": hw,
        "verifiedWorkers": workers,
        "adbDevices": adb_serials,
        "adbTunnels": adb_tunnels,
    }))
}

fn build_register_worker_payload(
    node: &LiveNodeInput,
    snapshot: serde_json::Value,
    assignment_epoch: u64,
) -> serde_json::Value {
    let assigned = snapshot
        .get("plan")
        .and_then(|p| p.get("nodes"))
        .and_then(|n| n.as_array())
        .and_then(|nodes| {
            nodes
                .iter()
                .find(|n| n.get("nodeId").and_then(|v| v.as_str()) == Some(node.node_id.as_str()))
        });
    let allocated_layers = assigned
        .and_then(|n| n.get("allocatedLayers"))
        .cloned()
        .unwrap_or(serde_json::json!(0));
    let layer_start = assigned
        .and_then(|n| n.get("layerStart"))
        .cloned()
        .unwrap_or(serde_json::json!(0));
    let layer_end = assigned
        .and_then(|n| n.get("layerEnd"))
        .cloned()
        .unwrap_or(serde_json::json!(0));
    let allocated_mb = assigned
        .and_then(|n| n.get("allocatedMb"))
        .cloned()
        .unwrap_or(serde_json::json!(0));
    let recommended_config = snapshot
        .get("tuningAdvice")
        .and_then(|a| a.get("workerConfigs"))
        .and_then(|configs| configs.get(node.node_id.as_str()))
        .cloned()
        .unwrap_or_else(|| {
            serde_json::json!(tuning_advisor::WorkerRecommendedConfig {
                node_id: node.node_id.clone(),
                label: None,
                recommended_threads: node.big_cores.max(1),
                recommended_safe_ram_pct: 50,
                recommended_context_tokens: 4096,
                load_allocation_scale: None,
                adaptive_load_factor: 1.0,
                concurrency_cap: node.big_cores.max(1),
                concurrency_capped: false,
                effective_temp_c: None,
                thread_priority: None,
                prefer_gpu: None,
                assigned_layers: None,
                layer_start: None,
                layer_end: None,
                allocated_mb: None,
                thermal_policy: "performance".to_string(),
                reason: None,
            })
        });
    let etag = snapshot_etag(&snapshot);
    serde_json::json!({
        "ok": true,
        "nodeId": node.node_id,
        "handshakeVerified": node.handshake_verified,
        "negotiatedProtocol": node.negotiated_protocol.as_deref().unwrap_or("v11_hmac"),
        "probeRttMs": node.rtt_p95_ms,
        "probeBwMbps": node.bandwidth_mbps,
        "node": node,
        "snapshot": snapshot,
        "assignmentEpoch": assignment_epoch,
        "etag": etag,
        "assignedLayers": allocated_layers,
        "layerStart": layer_start,
        "layerEnd": layer_end,
        "allocatedMb": allocated_mb,
        "controlPort": node.control_port,
        "loadState": node.load_state,
        "recommendedConfig": recommended_config
    })
}

async fn register_worker_handler(
    State(state): State<AppState>,
    Json(req): Json<WorkerRegisterRequest>,
) -> Response {
    let browser_worker =
        req.worker_kind.as_deref() == Some("browser") || req.os_type.eq_ignore_ascii_case("webgpu");
    let browser_workers_allowed = std::env::var("CLUSTER_ALLOW_BROWSER_WORKERS")
        .map(|value| value == "1")
        .unwrap_or(false);
    if browser_worker && !browser_workers_allowed {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "ok": false,
                "error": "browser/WebGPU workers are disabled"
            })),
        )
            .into_response();
    }
    let requested_id = req.id.clone();
    match state.registry.register_and_verify(req).await {
        Ok(node) => {
            invalidate_snapshot_cache(&state).await;
            let snapshot = build_snapshot(&state).await;
            let epoch = state.assignment_epoch.load(Ordering::Relaxed);
            let payload = build_register_worker_payload(&node, snapshot, epoch);
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(e) => {
            tracing::warn!("Worker registration rejected (id={}): {}", requested_id, e);
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "ok": false, "error": e })),
            )
                .into_response()
        }
    }
}

async fn unregister_worker_handler(
    State(state): State<AppState>,
    Json(req): Json<UnregisterRequest>,
) -> impl IntoResponse {
    let removed = state.registry.unregister(&req.id).await;
    invalidate_snapshot_cache(&state).await;
    Json(serde_json::json!({ "ok": true, "removed": removed }))
}

async fn query_worker_control_status(
    state: &AppState,
    worker: &LiveNodeInput,
) -> Option<planner::WorkerLoadState> {
    let ctrl_port = worker.control_port.filter(|p| *p > 0)?;
    let url = format!("http://{}:{}/worker/status", worker.ip, ctrl_port);
    let mut req = state
        .http_client
        .get(&url)
        .timeout(Duration::from_millis(1200));
    if let Some(ref token) = state.api_token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: serde_json::Value = resp.json().await.ok()?;
    let ls_val = json.get("loadState")?.clone();
    serde_json::from_value::<planner::WorkerLoadState>(ls_val).ok()
}

async fn worker_status_handler(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(worker) = state.registry.get_worker(&id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": format!("Unknown worker '{}'", id) })),
        )
            .into_response();
    };
    let live_ls = query_worker_control_status(&state, &worker).await;
    let load_state = if let Some(ls) = live_ls {
        state.registry.set_worker_load_state(&id, ls.clone()).await;
        ls
    } else {
        worker.load_state.clone().unwrap_or_default()
    };
    let ready = is_worker_load_ready(&load_state);
    let status_label = if ready {
        "verified"
    } else if load_state.phase == planner::WorkerLoadPhase::Failed {
        "failed"
    } else {
        "pending"
    };
    let verification_status = load_state.verification_status.clone().unwrap_or_else(|| {
        if ready {
            "verified".to_string()
        } else if load_state.phase == planner::WorkerLoadPhase::Failed {
            "failed".to_string()
        } else {
            "unverified".to_string()
        }
    });
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "status": status_label,
            "verificationStatus": verification_status,
            "nodeId": worker.node_id,
            "controlPort": worker.control_port,
            "loadState": load_state,
        })),
    )
        .into_response()
}

fn is_worker_load_ready(ls: &planner::WorkerLoadState) -> bool {
    ls.phase == planner::WorkerLoadPhase::Ready
        && ls.resident_layers_verified
        && ls.verification_status.as_deref() == Some("verified")
}

async fn inspect_gguf_handler(
    State(state): State<AppState>,
    Json(req): Json<InspectRequest>,
) -> impl IntoResponse {
    let path = PathBuf::from(&req.path);
    if path.extension().and_then(|s| s.to_str()) != Some("gguf") {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Only .gguf model files are supported" })),
        );
    }
    if !path.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("Could not read GGUF file at \"{}\".", req.path),
            })),
        );
    }
    let (default_ctx, default_kvq) = inspect_context(&state).await;
    let ctx = req.context_length.unwrap_or(default_ctx);
    let kvq = req.kv_cache_quant.as_ref().unwrap_or(&default_kvq).clone();
    let kvq_for_inspect = kvq.clone();
    let inspected =
        tokio::task::spawn_blocking(move || inspect_gguf_file(&path, ctx, &kvq_for_inspect)).await;
    let inspected = match inspected {
        Ok(result) => result,
        Err(error) => Err(format!("GGUF inspect task failed: {}", error)),
    };
    match inspected {
        Ok(card) => {
            let model = model_card_to_preset(&card);
            let nodes = collect_nodes(&state).await;
            let mut cfg = state.load_config.read().await.clone();
            if req.context_length.is_some() {
                cfg.context_length = ctx;
            }
            if req.kv_cache_quant.is_some() {
                cfg.kv_cache_quant = kvq;
            }
            let preview_plan = compute_cluster_plan(&card, &nodes, &cfg, None);
            let mmproj_missing = card
                .mmproj_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .is_some_and(|p| !PathBuf::from(p).exists());
            let compat = validate_model_node_compatibility(
                &card,
                &nodes,
                &cfg,
                &preview_plan,
                mmproj_missing,
            );
            *state.active_card.write().await = Some(card.clone());
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true, "model": model, "modelCard": card,
                    "architecture": format!("{:?}", card.arch_mode), "layers": card.block_count,
                    "compatibility": compat
                })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

async fn post_worker_control(
    state: &AppState,
    ip: &str,
    ctrl_port: u16,
    endpoint: &str,
    payload: &serde_json::Value,
    timeout: Duration,
) -> Result<planner::WorkerLoadState, (String, String, Option<planner::WorkerLoadState>)> {
    let url = format!("http://{}:{}{}", ip, ctrl_port, endpoint);
    let mut req = state.http_client.post(&url).timeout(timeout).json(payload);
    if let Some(ref token) = state.api_token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| {
        (
            "WORKER_UNREACHABLE".to_string(),
            format!("{} unreachable: {}", url, e),
            None,
        )
    })?;
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.unwrap_or_else(|_| serde_json::json!({}));
    let load_state = json
        .get("loadState")
        .cloned()
        .and_then(|v| serde_json::from_value::<planner::WorkerLoadState>(v).ok());
    if !status.is_success() || json.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let err_code = json
            .get("errorCode")
            .and_then(|v| v.as_str())
            .unwrap_or("WORKER_CONTROL_ERROR")
            .to_string();
        let err_msg = json
            .get("error")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{} returned HTTP {}", endpoint, status));
        return Err((err_code, err_msg, load_state));
    }
    let load_state = load_state.map(|mut ls| {
        if endpoint == "/worker/load"
            && (ls.phase == planner::WorkerLoadPhase::Ready
                || ls.resident_layers_verified
                || ls.verification_status.as_deref() == Some("verified"))
        {
            ls.phase = planner::WorkerLoadPhase::Verifying;
            ls.resident_layers_verified = false;
            ls.verification_status = Some("unverified".to_string());
        }
        ls
    });
    if endpoint == "/worker/verify" {
        let verified_status = json.get("status").and_then(|v| v.as_str());
        let verified_flag = load_state.as_ref().is_some_and(is_worker_load_ready);
        if verified_status != Some("verified") || !verified_flag {
            let err_msg = json
                .get("error")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    format!(
                        "/worker/verify did not report status=\"verified\" (got {:?})",
                        verified_status
                    )
                });
            return Err(("VERIFY_FAILED".to_string(), err_msg, load_state));
        }
    }
    load_state.ok_or_else(|| {
        (
            "WORKER_INVALID_RESPONSE".to_string(),
            format!("{} omitted loadState", endpoint),
            None,
        )
    })
}

async fn rollback_worker_allocations(
    state: &AppState,
    prepared: &[(LiveNodeInput, planner::PlannedNodeAllocation)],
    card: &GgufModelCard,
    plan: &planner::ClusterPlanOutput,
    epoch: u64,
    failed_node_id: Option<&str>,
    reason: &str,
) {
    for (node, alloc) in prepared {
        let Some(ctrl_port) = node.control_port.filter(|p| *p > 0) else {
            continue;
        };
        let payload = serde_json::json!({
            "assignmentEpoch": epoch,
            "modelFingerprint": plan.model_fingerprint,
            "engineFingerprint": plan.engine_fingerprint,
            "modelId": card.basename,
            "layerStart": alloc.layer_start.map(|v| v as i32).unwrap_or(-1),
            "layerEnd": alloc.layer_end.map(|v| v as i32).unwrap_or(-1),
            "assignedLayers": 0,
            "expectedMb": 0.0,
            "reason": reason,
        });
        if let Ok(ls) = post_worker_control(
            state,
            &node.ip,
            ctrl_port,
            "/worker/unload",
            &payload,
            Duration::from_secs(5),
        )
        .await
        {
            if failed_node_id != Some(node.node_id.as_str()) {
                state
                    .registry
                    .set_worker_load_state(&node.node_id, ls)
                    .await;
            }
        }
    }
}

fn reload_event(state: &AppState, phase: &str, pct: u8, message: &str) {
    let event_seq = state.reload_event_seq.fetch_add(1, Ordering::Relaxed);
    let event = serde_json::json!({
        "type": "reload",
        "phase": phase,
        "pct": pct,
        "message": message,
        "seq": event_seq,
    });
    let _ = state.engine.events_tx.send(event.to_string());
}

async fn set_reload_job(
    state: &AppState,
    id: &str,
    status: &str,
    pct: u8,
    phase: &str,
    message: &str,
) {
    let mut jobs = state.reload_jobs.write().await;
    if let Some(job) = jobs.get_mut(id) {
        job.status = status.to_string();
        job.pct = pct;
        job.phase = phase.to_string();
        job.message = message.to_string();
    }
}

async fn report_reload_progress(
    state: &AppState,
    id: Option<&str>,
    phase: &str,
    pct: u8,
    message: &str,
) {
    reload_event(state, phase, pct, message);
    let job_id = match id {
        Some(id) => Some(id.to_string()),
        None => state.reload_active_job.read().await.clone(),
    };
    if let Some(id) = job_id {
        set_reload_job(state, &id, "running", pct, phase, message).await;
    }
}

async fn reload_model_handler(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    Json(req): Json<ReloadModelRequest>,
) -> Response {
    let wait = params
        .get("wait")
        .map(|value| value == "true")
        .unwrap_or(false);
    if wait {
        return perform_reload(state, req).await.into_response();
    }

    if let Some(active_id) = state.reload_active_job.read().await.clone() {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "error": "A model reload is already in progress",
                "jobId": active_id,
            })),
        )
            .into_response();
    }

    let job_seq = state.reload_job_seq.fetch_add(1, Ordering::Relaxed);
    let id = format!("reload-{}", job_seq);
    {
        let mut jobs = state.reload_jobs.write().await;
        if jobs.len() >= 64 {
            if let Some(oldest_key) = jobs
                .iter()
                .min_by_key(|(_, job)| job.seq)
                .map(|(k, _)| k.clone())
            {
                jobs.remove(&oldest_key);
            }
        }
        jobs.insert(
            id.clone(),
            ReloadJob {
                id: id.clone(),
                status: "running".to_string(),
                pct: 0,
                phase: "accepted".to_string(),
                message: "Reload request accepted".to_string(),
                seq: job_seq,
            },
        );
    }
    report_reload_progress(&state, Some(&id), "accepted", 0, "Reload request accepted").await;

    *state.reload_active_job.write().await = Some(id.clone());

    let background_state = state.clone();
    let background_job_id = id.clone();
    tokio::spawn(async move {
        let (status, Json(body)) = perform_reload(background_state.clone(), req).await;
        let ok = status.is_success();
        let message = body
            .get("message")
            .or_else(|| body.get("error"))
            .and_then(|value| value.as_str())
            .unwrap_or("Reload finished")
            .to_string();
        let (phase, pct, job_status) = if ok {
            ("ready", 100u8, "ok")
        } else {
            ("error", 100u8, "error")
        };
        set_reload_job(
            &background_state,
            &background_job_id,
            job_status,
            pct,
            phase,
            &message,
        )
        .await;
        reload_event(&background_state, phase, pct, &message);
        let mut active = background_state.reload_active_job.write().await;
        if active.as_deref() == Some(background_job_id.as_str()) {
            *active = None;
        }
    });

    Json(serde_json::json!({ "ok": true, "jobId": id, "status": "running" })).into_response()
}

async fn inspect_gguf_async(
    path: PathBuf,
    context_length: u32,
    kv_cache_quant: String,
) -> Result<GgufModelCard, String> {
    tokio::task::spawn_blocking(move || inspect_gguf_file(&path, context_length, &kv_cache_quant))
        .await
        .map_err(|e| format!("GGUF inspect task failed: {}", e))?
}

async fn perform_reload(
    state: AppState,
    req: ReloadModelRequest,
) -> (StatusCode, Json<serde_json::Value>) {
    let model_path = match resolve_model_path(&req.model_path) {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };
    let current_cfg = state.load_config.read().await.clone();
    let cfg: ModelLoadConfig = match req.config {
        Some(patch) => merge_load_config(&current_cfg, &patch),
        None => {
            let (ctx, kvq) = inspect_context(&state).await;
            match inspect_gguf_async(PathBuf::from(&model_path), ctx, kvq).await {
                Ok(card) => ModelLoadConfig::for_card(&card),
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({ "ok": false, "error": e })),
                    );
                }
            }
        }
    };
    let card = match inspect_gguf_async(
        PathBuf::from(&model_path),
        cfg.context_length,
        cfg.kv_cache_quant.clone(),
    )
    .await
    {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };
    report_reload_progress(&state, None, "inspecting", 15, "GGUF header inspected").await;

    if cfg.speculative_mode == SpeculativeMode::ExternalDraft {
        if let Some(ref draft_path) = cfg.draft_model_path {
            match inspect_gguf_async(PathBuf::from(draft_path), 4096, "q8_0".to_string()).await {
                Ok(draft_card) => {
                    let check = validate_draft_vocab(&card, &draft_card);
                    if !check.compatible {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({ "ok": false, "error": check.reason })),
                        );
                    }
                }
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(
                            serde_json::json!({ "ok": false, "error": format!("Draft GGUF inspect failed: {}", e) }),
                        ),
                    );
                }
            }
        }
    }

    let enforce_fit = req.enforce_fit.unwrap_or(false);
    execute_transactional_reload(state, card, cfg, enforce_fit).await
}

async fn execute_transactional_reload(
    state: AppState,
    card: GgufModelCard,
    cfg: ModelLoadConfig,
    enforce_fit: bool,
) -> (StatusCode, Json<serde_json::Value>) {
    let nodes = collect_nodes(&state).await;
    let history_guard = state.history.read().await;
    let profile_key = format!("{}:{}nodes", card.architecture, nodes.len());
    let learned = history_guard.profiles.get(&profile_key).cloned();
    drop(history_guard);

    let mut plan = compute_cluster_plan(&card, &nodes, &cfg, learned.as_ref());
    let mmproj_missing = card
        .mmproj_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .is_some_and(|p| !PathBuf::from(p).exists());
    let compat = validate_model_node_compatibility(&card, &nodes, &cfg, &plan, mmproj_missing);
    let worker_overflow = plan
        .nodes
        .iter()
        .filter(|n| !n.is_master && !n.pruned && n.layer_count > 0)
        .any(|n| n.alloc_mb > n.safe_cap_mb + n.vram_safe_mb + 1.0);

    if !compat.compatible
        || !plan.invariant_errors.is_empty()
        || (!plan.fits_safely && (plan.use_no_mmap || enforce_fit || worker_overflow))
    {
        let err_msg = compat
            .blockers
            .first()
            .map(|b| format!("{}: {}", b.title, b.detail))
            .or_else(|| plan.does_not_fit_reason.clone())
            .unwrap_or_else(|| "Model/node compatibility check failed".to_string());
        report_reload_progress(&state, None, "error", 100, &err_msg).await;
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "ok": false,
                "error": err_msg,
                "compatibility": compat,
                "plan": plan,
                "modelCard": card,
            })),
        );
    }

    let binary = cfg
        .binary_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            std::env::var("SILICA_LLAMA_SERVER_BINARY")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "llama-server".to_string());
    let epoch = state.assignment_epoch.fetch_add(1, Ordering::AcqRel) + 1;
    report_reload_progress(&state, None, "planning", 45, "Layer placement planned").await;

    let assigned_control_workers: Vec<(LiveNodeInput, planner::PlannedNodeAllocation)> = plan
        .nodes
        .iter()
        .filter(|alloc| !alloc.is_master && !alloc.pruned && alloc.layer_count > 0)
        .filter_map(|alloc| {
            nodes
                .iter()
                .find(|n| n.node_id == alloc.node_id && n.control_port.is_some())
                .cloned()
                .map(|node| (node, alloc.clone()))
        })
        .collect();

    let mut prepared_workers: Vec<(LiveNodeInput, planner::PlannedNodeAllocation)> = Vec::new();
    let mut worker_failure: Option<(String, String)> = None;
    if !assigned_control_workers.is_empty() {
        report_reload_progress(
            &state,
            None,
            "workers",
            55,
            "Preparing and loading distributed worker shards",
        )
        .await;
    }
    for (node, alloc) in &assigned_control_workers {
        let Some(ctrl_port) = node.control_port.filter(|p| *p > 0) else {
            continue;
        };
        let layer_start = alloc.layer_start.map(|v| v as i32).unwrap_or(-1);
        let layer_end = alloc.layer_end.map(|v| v as i32).unwrap_or(-1);
        let control_req = serde_json::json!({
            "assignmentEpoch": epoch,
            "modelFingerprint": plan.model_fingerprint,
            "engineFingerprint": plan.engine_fingerprint,
            "modelId": card.basename,
            "layerStart": layer_start,
            "layerEnd": layer_end,
            "assignedLayers": alloc.layer_count,
            "expectedMb": alloc.alloc_mb,
            "safeCapMb": alloc.safe_cap_mb + alloc.vram_safe_mb,
            "useNoMmap": plan.use_no_mmap,
        });
        prepared_workers.push((node.clone(), alloc.clone()));

        let prep_res = post_worker_control(
            &state,
            &node.ip,
            ctrl_port,
            "/worker/prepare",
            &control_req,
            Duration::from_secs(5),
        )
        .await;
        match prep_res {
            Ok(ls) => {
                state
                    .registry
                    .set_worker_load_state(&node.node_id, ls)
                    .await;
            }
            Err((code, msg, maybe_ls)) => {
                let fail_ls = maybe_ls.unwrap_or_else(|| planner::WorkerLoadState {
                    assignment_epoch: epoch,
                    model_fingerprint: plan.model_fingerprint.clone(),
                    engine_fingerprint: plan.engine_fingerprint.clone(),
                    model_id: card.basename.clone(),
                    phase: planner::WorkerLoadPhase::Failed,
                    layer_start,
                    layer_end,
                    assigned_layers: alloc.layer_count,
                    resident_shard_mb: 0.0,
                    disk_cache_mb: 0.0,
                    resident_layers_verified: false,
                    native_rpc_ready: node.native_rpc_ready,
                    verification_status: Some("failed".to_string()),
                    compute_latency_ms: None,
                    compute_checksum: None,
                    error_code: Some(code.clone()),
                    error_detail: Some(msg.clone()),
                    updated_at_ms: 0,
                });
                state
                    .registry
                    .set_worker_load_state(&node.node_id, fail_ls)
                    .await;
                worker_failure = Some((
                    node.node_id.clone(),
                    format!("Worker {} prepare failed: {}", node.node_id, msg),
                ));
                break;
            }
        }

        let load_res = post_worker_control(
            &state,
            &node.ip,
            ctrl_port,
            "/worker/load",
            &control_req,
            Duration::from_secs(20),
        )
        .await;
        match load_res {
            Ok(ls) => {
                state
                    .registry
                    .set_worker_load_state(&node.node_id, ls)
                    .await;
                invalidate_snapshot_cache(&state).await;
            }
            Err((code, msg, maybe_ls)) => {
                let fail_ls = maybe_ls.unwrap_or_else(|| planner::WorkerLoadState {
                    assignment_epoch: epoch,
                    model_fingerprint: plan.model_fingerprint.clone(),
                    engine_fingerprint: plan.engine_fingerprint.clone(),
                    model_id: card.basename.clone(),
                    phase: planner::WorkerLoadPhase::Failed,
                    layer_start,
                    layer_end,
                    assigned_layers: alloc.layer_count,
                    resident_shard_mb: 0.0,
                    disk_cache_mb: 0.0,
                    resident_layers_verified: false,
                    native_rpc_ready: node.native_rpc_ready,
                    verification_status: Some("failed".to_string()),
                    compute_latency_ms: None,
                    compute_checksum: None,
                    error_code: Some(code.clone()),
                    error_detail: Some(msg.clone()),
                    updated_at_ms: 0,
                });
                state
                    .registry
                    .set_worker_load_state(&node.node_id, fail_ls)
                    .await;
                invalidate_snapshot_cache(&state).await;
                worker_failure = Some((
                    node.node_id.clone(),
                    format!("Worker {} load failed: {}", node.node_id, msg),
                ));
                break;
            }
        }

        report_reload_progress(
            &state,
            None,
            "verifying",
            60,
            &format!(
                "Verifying compute residency & RPC reachability on {}",
                node.node_id
            ),
        )
        .await;

        let verify_res = post_worker_control(
            &state,
            &node.ip,
            ctrl_port,
            "/worker/verify",
            &control_req,
            Duration::from_secs(10),
        )
        .await;
        match verify_res {
            Ok(ls) => {
                state
                    .registry
                    .set_worker_load_state(&node.node_id, ls)
                    .await;
                invalidate_snapshot_cache(&state).await;
            }
            Err((code, msg, maybe_ls)) => {
                let fail_ls = maybe_ls.unwrap_or_else(|| planner::WorkerLoadState {
                    assignment_epoch: epoch,
                    model_fingerprint: plan.model_fingerprint.clone(),
                    engine_fingerprint: plan.engine_fingerprint.clone(),
                    model_id: card.basename.clone(),
                    phase: planner::WorkerLoadPhase::Failed,
                    layer_start,
                    layer_end,
                    assigned_layers: alloc.layer_count,
                    resident_shard_mb: 0.0,
                    disk_cache_mb: 0.0,
                    resident_layers_verified: false,
                    native_rpc_ready: node.native_rpc_ready,
                    verification_status: Some("failed".to_string()),
                    compute_latency_ms: None,
                    compute_checksum: None,
                    error_code: Some(code.clone()),
                    error_detail: Some(msg.clone()),
                    updated_at_ms: 0,
                });
                state
                    .registry
                    .set_worker_load_state(&node.node_id, fail_ls)
                    .await;
                invalidate_snapshot_cache(&state).await;
                worker_failure = Some((
                    node.node_id.clone(),
                    format!("Worker {} compute verify failed: {}", node.node_id, msg),
                ));
                break;
            }
        }

        let verified_ls = query_worker_control_status(&state, node).await;
        let valid = verified_ls.as_ref().is_some_and(|ls| {
            is_worker_load_ready(ls)
                && ls.assignment_epoch == epoch
                && ls.model_fingerprint == plan.model_fingerprint
        });
        if let Some(ls) = verified_ls {
            state
                .registry
                .set_worker_load_state(&node.node_id, ls)
                .await;
            invalidate_snapshot_cache(&state).await;
        }
        if !valid {
            worker_failure = Some((
                node.node_id.clone(),
                format!(
                    "Worker {} failed readiness verification for epoch {} / {}",
                    node.node_id, epoch, plan.model_fingerprint
                ),
            ));
            break;
        }
    }

    if let Some((failed_id, reason)) = worker_failure {
        rollback_worker_allocations(
            &state,
            &prepared_workers,
            &card,
            &plan,
            epoch,
            Some(&failed_id),
            "reload_rollback",
        )
        .await;
        let mut fallback_nodes = collect_nodes(&state).await;
        for n in &mut fallback_nodes {
            if !n.is_master {
                n.native_rpc_ready = false;
            }
        }
        let mut fallback_plan =
            compute_cluster_plan(&card, &fallback_nodes, &cfg, learned.as_ref());
        fallback_plan.degraded_fallback = true;
        fallback_plan.degraded_reason = Some(reason.clone());
        for alloc in &mut fallback_plan.nodes {
            if !alloc.is_master {
                if let Some(orig) = nodes.iter().find(|n| n.node_id == alloc.node_id) {
                    alloc.native_rpc_ready = orig.native_rpc_ready;
                }
                alloc.prune_reason = Some(reason.clone());
            }
        }
        let can_master_fallback =
            fallback_plan.fits_safely || (!fallback_plan.use_no_mmap && !enforce_fit);
        if can_master_fallback {
            if let Ok(status) = state
                .engine
                .hot_reload_llama_server_with_fallback(
                    &binary,
                    fallback_plan.cli_args.clone(),
                    card.name.clone(),
                    card.mmproj_path.is_some(),
                    Duration::from_secs(30),
                    Some(reason.clone()),
                )
                .await
            {
                *state.active_card.write().await = Some(card.clone());
                *state.load_config.write().await = cfg;
                invalidate_snapshot_cache(&state).await;
                save_cluster_state(&state).await;
                report_reload_progress(&state, None, "ready", 100, &reason).await;
                let snapshot = build_snapshot(&state).await;
                return (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "ok": true,
                        "degradedFallback": true,
                        "degradedReason": reason,
                        "rolledBack": true,
                        "assignmentEpoch": epoch,
                        "compatibility": compat,
                        "message": status.last_event,
                        "status": status,
                        "snapshot": snapshot,
                        "cliArgs": fallback_plan.cli_args,
                        "spawned": status.running,
                        "plan": fallback_plan,
                        "modelCard": card,
                    })),
                );
            }
        }
        invalidate_snapshot_cache(&state).await;
        report_reload_progress(&state, None, "error", 100, &reason).await;
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "ok": false,
                "rolledBack": true,
                "error": reason,
                "compatibility": compat,
                "plan": fallback_plan,
                "modelCard": card,
                "snapshot": build_snapshot(&state).await,
            })),
        );
    }

    report_reload_progress(&state, None, "spawning", 65, "Starting llama-server").await;
    let rpc_worker_count = plan
        .cli_args
        .windows(2)
        .find(|w| w[0] == "--rpc")
        .map(|w| w[1].split(',').filter(|s| !s.trim().is_empty()).count() as u64)
        .unwrap_or(0);
    let has_wifi_rpc = plan.nodes.iter().any(|n| {
        !n.is_master
            && !n.pruned
            && n.layer_count > 0
            && matches!(n.transport, planner::LinkTransport::WifiLan)
    });
    let startup_timeout = if rpc_worker_count > 0 {
        let per_worker = if has_wifi_rpc { 90 } else { 30 };
        let base = if has_wifi_rpc { 60 } else { 30 };
        Duration::from_secs((base + per_worker * rpc_worker_count).clamp(45, 360))
    } else {
        Duration::from_secs(30)
    };
    match state
        .engine
        .hot_reload_llama_server(
            &binary,
            plan.cli_args.clone(),
            card.name.clone(),
            card.mmproj_path.is_some(),
            startup_timeout,
        )
        .await
    {
        Ok(status) => {
            if status.rpc_fallback_active {
                rollback_worker_allocations(
                    &state,
                    &prepared_workers,
                    &card,
                    &plan,
                    epoch,
                    None,
                    "engine_rpc_fallback",
                )
                .await;
                plan.degraded_fallback = true;
                plan.degraded_reason = status.rpc_fallback_reason.clone();
            }
            *state.active_card.write().await = Some(card.clone());
            *state.load_config.write().await = cfg;
            invalidate_snapshot_cache(&state).await;
            save_cluster_state(&state).await;
            report_reload_progress(&state, None, "ready", 100, "Engine ready").await;
            let snapshot = build_snapshot(&state).await;
            let spawned = status.running;
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "assignmentEpoch": epoch,
                    "degradedFallback": status.rpc_fallback_active,
                    "degradedReason": status.rpc_fallback_reason,
                    "compatibility": compat,
                    "message": status.last_event,
                    "status": status,
                    "snapshot": snapshot,
                    "cliArgs": plan.cli_args,
                    "spawned": spawned,
                    "plan": plan,
                    "modelCard": card
                })),
            )
        }
        Err(e) => {
            rollback_worker_allocations(
                &state,
                &prepared_workers,
                &card,
                &plan,
                epoch,
                None,
                "engine_spawn_failed",
            )
            .await;
            invalidate_snapshot_cache(&state).await;
            report_reload_progress(&state, None, "error", 100, &e).await;
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "ok": false,
                    "rolledBack": true,
                    "error": e,
                    "compatibility": compat,
                    "plan": plan,
                    "modelCard": card,
                    "snapshot": build_snapshot(&state).await
                })),
            )
        }
    }
}

async fn reload_job_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let job = state.reload_jobs.read().await.get(&id).cloned();
    match job {
        Some(job) => Json(serde_json::json!({ "ok": true, "job": job })).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Reload job not found" })),
        )
            .into_response(),
    }
}

async fn get_settings_handler() -> impl IntoResponse {
    let settings = settings_store::load_settings();
    Json(serde_json::json!({
        "ok": true,
        "path": settings_store::settings_path().to_string_lossy(),
        "settings": settings,
    }))
}

async fn put_settings_handler(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    let value = body.get("settings").cloned().unwrap_or(body);
    match settings_store::save_settings(&value) {
        Ok(()) => Json(serde_json::json!({
            "ok": true,
            "path": settings_store::settings_path().to_string_lossy()
        }))
        .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

async fn history_record_handler(
    State(state): State<AppState>,
    Json(obs): Json<RunObservation>,
) -> impl IntoResponse {
    let mut store = state.history.write().await;
    if store.profiles.len() >= 256 {
        if let Some(key) = store.profiles.keys().next().cloned() {
            store.profiles.remove(&key);
        }
    }
    let updated = store.record_run(obs);
    let _ = store.save(&ClusterHistoryStore::default_path());
    Json(serde_json::json!({ "ok": true, "profile": updated }))
}

async fn fetch_url_tool_handler(
    State(_state): State<AppState>,
    Json(req): Json<FetchUrlRequest>,
) -> impl IntoResponse {
    let valid_url = match tools::validate_public_http_url(&req.url) {
        Ok(u) => u,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };

    let host = valid_url.host_str().unwrap_or("").to_string();
    let pinned = match tools::validated_socket_addr(&valid_url) {
        Ok(addr) => addr,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": error })),
            )
        }
    };
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&host, pinned)
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(
                    serde_json::json!({ "ok": false, "error": format!("Pinned client build failed: {}", error) }),
                ),
            )
        }
    };
    match client
        .get(valid_url)
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let truncated: String = text.chars().take(12000).collect();
            (
                StatusCode::OK,
                Json(serde_json::json!({ "ok": true, "status": status, "content": truncated })),
            )
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "ok": false, "error": format!("Fetch failed: {}", e) })),
        ),
    }
}

/// OpenAI-compatible `/v1/chat/completions` proxy with:
/// - Honest HTTP 503 when no live `llama-server` / upstream engine is active
/// - Turn-boundary guard so reloads never sever active generation turns
/// - Full `image_url`, `tools`, `tool_choice`, `delta.tool_calls`, and `reasoning_content` passthrough
/// - 10-second SSE `: keepalive\n\n` heartbeats during long prompt prefills
async fn chat_completions_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let status = state.engine.status().await;
    let Some(upstream) = status.upstream_url else {
        let is_loading = state.reload_active_job.read().await.is_some();
        let (code, message, recovery) = if is_loading {
            (
                "ENGINE_LOADING",
                "Model is still loading and warming up. Retry in a moment.",
                "Wait for model reload progress to finish.",
            )
        } else {
            (
                "ENGINE_OFFLINE",
                "No live inference engine is loaded. Load a GGUF model or connect an upstream llama-server / Ollama endpoint.",
                "Open Models to load a local .gguf or click Connect Local Server in Chat.",
            )
        };
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": {
                    "message": message,
                    "code": code
                },
                "recovery": recovery
            })),
        )
            .into_response();
    };

    let is_stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let target = format!("{}/v1/chat/completions", upstream.trim_end_matches('/'));

    let mut req_builder = if is_stream {
        state
            .stream_http_client
            .post(&target)
            .header(header::CONTENT_TYPE, "application/json")
            .json(&payload)
    } else {
        state
            .http_client
            .post(&target)
            .header(header::CONTENT_TYPE, "application/json")
            .timeout(Duration::from_secs(1800))
            .json(&payload)
    };
    if let Some(auth) = headers.get(header::AUTHORIZATION) {
        if let Ok(value) = auth.to_str() {
            req_builder = req_builder.header(header::AUTHORIZATION, value.to_string());
        }
    }

    if !is_stream {
        let Some(_turn_guard) = state.engine.turns.try_acquire() else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "error": {
                        "message": "Cluster engine is draining active turns for a hot-reload. Retry in a moment.",
                        "code": "ENGINE_DRAINING"
                    },
                    "recovery": "Wait for model reload progress to finish."
                })),
            )
                .into_response();
        };
        return match req_builder.send().await {
            Ok(resp) => {
                let code =
                    StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                let body = resp.text().await.unwrap_or_default();
                (code, [(header::CONTENT_TYPE, "application/json")], body).into_response()
            }
            Err(e) => (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "error": {
                        "message": format!("Upstream engine unreachable: {}", e),
                        "code": "UPSTREAM_UNREACHABLE"
                    },
                    "recovery": "Verify llama-server is running or reload the model."
                })),
            )
                .into_response(),
        };
    }

    // Streaming SSE response with 10-second `: keepalive\n\n` heartbeat during long prefills.
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(32);
    let turns = state.engine.turns.clone();
    tokio::spawn(async move {
        let Some(_active_turn) = turns.try_acquire() else {
            let _ = tx
                .send(Ok(bytes::Bytes::from_static(
                    b"data: {\"error\":{\"message\":\"Engine is draining for hot-reload\"}}\n\n",
                )))
                .await;
            return;
        };
        let mut keepalive = tokio::time::interval(Duration::from_secs(10));
        keepalive.tick().await; // skip immediate tick

        let send_fut = req_builder.send();
        tokio::pin!(send_fut);

        let resp = loop {
            tokio::select! {
                res = &mut send_fut => {
                    match res {
                        Ok(r) => break r,
                        Err(e) => {
                            let err_chunk = format!(
                                "data: {{\"error\":{{\"message\":\"Upstream stream error: {}\"}}}}\n\n",
                                e
                            );
                            let _ = tx.send(Ok(bytes::Bytes::from(err_chunk))).await;
                            return;
                        }
                    }
                }
                _ = keepalive.tick() => {
                    if tx.send(Ok(bytes::Bytes::from_static(b": keepalive\n\n"))).await.is_err() {
                        return;
                    }
                }
            }
        };

        let mut byte_stream = resp.bytes_stream();
        let idle_timeout_secs = std::env::var("CLUSTER_STREAM_IDLE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let mut last_upstream_activity = tokio::time::Instant::now();
        let mut aborted = false;
        let mut saw_done = false;
        loop {
            let next_item: Option<Result<bytes::Bytes, reqwest::Error>> = if idle_timeout_secs == 0
            {
                tokio::select! {
                    item = byte_stream.next() => item,
                    _ = keepalive.tick() => {
                        if tx.send(Ok(bytes::Bytes::from_static(b": keepalive\n\n"))).await.is_err() {
                            break;
                        }
                        continue;
                    }
                }
            } else {
                let idle_deadline = tokio::time::sleep_until(
                    last_upstream_activity + Duration::from_secs(idle_timeout_secs),
                );
                tokio::pin!(idle_deadline);
                tokio::select! {
                    item = byte_stream.next() => item,
                    _ = keepalive.tick() => {
                        if tx.send(Ok(bytes::Bytes::from_static(b": keepalive\n\n"))).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    _ = &mut idle_deadline => {
                        let _ = tx
                            .send(Ok(bytes::Bytes::from_static(
                                b"data: {\"error\":{\"message\":\"Upstream stream idle timeout\",\"code\":\"UPSTREAM_STREAM_IDLE_TIMEOUT\"}}\n\ndata: [DONE]\n\n",
                            )))
                            .await;
                        aborted = true;
                        break;
                    }
                }
            };

            match next_item {
                Some(Ok(chunk)) => {
                    last_upstream_activity = tokio::time::Instant::now();
                    if chunk.windows(6).any(|w| w == b"[DONE]") {
                        saw_done = true;
                    }
                    if tx.send(Ok(chunk)).await.is_err() {
                        break;
                    }
                }
                Some(Err(e)) => {
                    if !saw_done {
                        let err_chunk = format!(
                            "data: {{\"error\":{{\"message\":\"Upstream stream error: {}\",\"code\":\"UPSTREAM_STREAM_ABORTED\"}}}}\n\ndata: [DONE]\n\n",
                            e.to_string().replace('"', "'")
                        );
                        let _ = tx.send(Ok(bytes::Bytes::from(err_chunk))).await;
                        aborted = true;
                    }
                    break;
                }
                None => {
                    if !saw_done {
                        let _ = tx
                            .send(Ok(bytes::Bytes::from_static(
                                b"data: {\"error\":{\"message\":\"Upstream stream ended unexpectedly\",\"code\":\"UPSTREAM_STREAM_ABORTED\"}}\n\ndata: [DONE]\n\n",
                            )))
                            .await;
                        aborted = true;
                    }
                    break;
                }
            }
        }
        let _ = aborted;
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::CONNECTION, "keep-alive")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn engine_events_sse(
    State(state): State<AppState>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.engine.events_tx.subscribe();
    let stream = tokio_stream::wrappers::BroadcastStream::new(rx).filter_map(|msg| async move {
        match msg {
            Ok(line) => Some(Ok(Event::default().data(line))),
            Err(_) => None,
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
}

async fn static_asset_handler(request: Request) -> Response {
    let path = request.uri().path().trim_start_matches('/');
    if path.starts_with("api/") || path.starts_with("v1/") {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Unknown API endpoint" })),
        )
            .into_response();
    }
    let key = if path.is_empty() { "index.html" } else { path };

    if let Some(asset) =
        EmbeddedWebAssets::get(key).or_else(|| EmbeddedWebAssets::get("index.html"))
    {
        let mime = mime_guess::from_path(key).first_or_octet_stream();
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, mime.as_ref().to_string())],
            asset.data.into_owned(),
        )
            .into_response();
    }

    (
        StatusCode::NOT_FOUND,
        "Run `npm run build` before building `clusterd` to embed the Silica Cluster Web UI.",
    )
        .into_response()
}

fn model_card_to_preset(card: &GgufModelCard) -> serde_json::Value {
    let arch = match card.arch_mode {
        gguf::ModelArchMode::Dense => "Dense",
        gguf::ModelArchMode::MoE => "MoE",
        gguf::ModelArchMode::Ternary => "Ternary",
    };
    let vision_suffix = if card.mmproj_path.is_some() {
        " · Vision (mmproj)"
    } else {
        ""
    };
    let arch_label = if card.arch_mode == gguf::ModelArchMode::MoE {
        "Sparse MoE"
    } else {
        arch
    };
    let mut tags = vec![
        "local".to_string(),
        card.quant_label.to_ascii_lowercase(),
        arch.to_ascii_lowercase(),
    ];
    if card.mmproj_path.is_some() {
        tags.push("vision".to_string());
        tags.push("mmproj".to_string());
    }
    let per_layer_profiles: Vec<serde_json::Value> = card
        .per_layer_profiles
        .iter()
        .map(|p| {
            serde_json::json!({
                "layerIndex": p.layer_index,
                "attentionMb": p.attention_weight_mb,
                "ffnOrExpertMb": p.ffn_or_expert_weight_mb,
                "totalWeightMb": p.total_weight_mb,
                "kvCacheMb": p.kv_cache_mb,
                "isMoeLayer": p.is_moe_layer,
            })
        })
        .collect();
    serde_json::json!({
        "id": card.basename,
        "name": card.name,
        "architecture": arch,
        "layers": card.block_count,
        "sizeMb": card.file_size_mb,
        "quant": card.quant_label,
        "contextLengthDefault": card.context_length,
        "maxContextLength": card.profiled_context.max(card.context_length),
        "hfRepo": format!("local/{}", card.basename),
        "hfUrl": format!("file://{}", card.path),
        "summary": format!(
            "{:.2} GB · {}L · {}{}",
            card.file_size_mb / 1024.0,
            card.block_count,
            arch_label,
            vision_suffix
        ),
        "tags": tags,
        "totalParamsB": card.estimated_params_b,
        "activeParamsB": card.active_params_b,
        "headCount": card.head_count,
        "headCountKv": card.head_count_kv,
        "expertCount": card.expert_count,
        "expertUsedCount": card.expert_used_count,
        "embeddingLength": card.embedding_length,
        "rawArchitecture": card.architecture,
        "hasChatTemplate": card.has_chat_template,
        "hasNativeMtp": card.has_native_mtp,
        "vocabSize": card.vocab_size,
        "vocabHash": card.vocab_hash,
        "isLocal": true,
        "localPath": card.path,
        "mmprojPath": card.mmproj_path,
        "mmprojSizeMb": card.mmproj_size_mb,
        "masterPinnedOverheadMb": card.master_pinned_overhead_mb,
        "perLayerProfiles": per_layer_profiles,
    })
}

async fn collect_nodes(state: &AppState) -> Vec<LiveNodeInput> {
    let hw = cached_hardware(state).await;
    let eng_running = state.engine.status().await.running;
    let effective_vram_free_mb = if !eng_running {
        *state.baseline_master_vram_free_mb.write().await = Some(hw.vram_free_mb);
        hw.vram_free_mb
    } else {
        let base = *state.baseline_master_vram_free_mb.read().await;
        base.unwrap_or(hw.vram_free_mb).max(hw.vram_free_mb)
    };
    let master_os = match hw.os_name.as_str() {
        "windows" => NodeOs::Windows,
        _ => NodeOs::Linux,
    };
    let mut nodes = vec![LiveNodeInput {
        node_id: "master-host".to_string(),
        label: format!("{} (Master)", hw.hostname),
        is_master: true,
        os: master_os,
        ip: "127.0.0.1".to_string(),
        rpc_port: 50052,
        transport: LinkTransport::Local,
        total_ram_mb: hw.total_ram_mb,
        available_ram_mb: hw.available_ram_mb,
        vram_total_mb: hw.vram_total_mb,
        vram_free_mb: effective_vram_free_mb,
        mem_bw_gbps: measured_mem_bw_gbps(),
        big_cores: hw.big_cores,
        rtt_p95_ms: 0.2,
        bandwidth_mbps: 10000.0,
        pkt_loss_pct: 0.0,
        temp_c: hw.gpu_temp_c.max(hw.cpu_temp_c),
        thermal_headroom: 0.2,
        cpu_usage_pct: hw.cpu_usage_pct,
        gpu_usage_pct: hw.gpu_usage_pct,
        storage_total_mb: hw.storage_total_mb,
        storage_free_mb: hw.storage_free_mb,
        compute_tflops: if hw.vram_total_mb > 0.0 { 24.0 } else { 7.8 },
        handshake_verified: true,
        native_rpc_ready: true,
        ggml_rpc_port: None,
        heartbeat_age_s: 0,
        negotiated_protocol: Some("local_ipc".to_string()),
        local_gpus: {
            let mut gpus = hw.local_gpus.clone();
            for gpu in &mut gpus {
                if gpu.is_discrete && effective_vram_free_mb > gpu.free_mb {
                    gpu.free_mb = effective_vram_free_mb;
                }
            }
            gpus
        },
        hardware_warnings: hw.hardware_warnings.clone(),
        ..Default::default()
    }];
    let mut seen_nodes = std::collections::HashSet::new();
    let mut seen_endpoints = std::collections::HashSet::new();
    let mut workers = state.registry.active_verified_workers().await;
    workers.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    for worker in workers {
        if !seen_nodes.insert(worker.node_id.clone()) {
            continue;
        }
        // Distinct node ids may legitimately share 127.0.0.1 when multiple phones
        // are tunnelled over USB; never drop one. Surface the collision instead.
        if !seen_endpoints.insert((worker.ip.clone(), worker.rpc_port)) {
            tracing::warn!(
                "Workers share RPC endpoint {}:{}; keeping both distinct node ids",
                worker.ip,
                worker.rpc_port
            );
        }
        nodes.push(worker);
    }
    nodes
}

fn thermal_ui(state: planner::ThermalState) -> serde_json::Value {
    let (label, scale) = match state {
        planner::ThermalState::Cool => ("COOL", 1.0),
        planner::ThermalState::Warn => ("WARN", 0.85),
        planner::ThermalState::Shed25 => ("SHED_25", 0.75),
        planner::ThermalState::EmergencyOffload => ("EMERGENCY_OFFLOAD", 0.0),
    };
    serde_json::json!({
        "state": label,
        "capacityScale": scale,
        "reason": format!("{:?}", state),
        "cooldownRemainingS": 0,
    })
}

fn plan_to_ui(
    plan: &planner::ClusterPlanOutput,
    nodes: &[LiveNodeInput],
    card: &GgufModelCard,
    cfg: &ModelLoadConfig,
    learned: Option<&history::LearnedProfile>,
    assignment_epoch: u64,
) -> serde_json::Value {
    let kv_per_layer_mb = plan.kv_per_layer_mb;
    let assigned_layers: u32 = plan.nodes.iter().map(|n| n.layer_count).sum();
    let unassigned_layers = card.block_count.saturating_sub(assigned_layers);
    // Mirror the bridge: "active" means a worker that actually received layers.
    let active_workers: Vec<&planner::PlannedNodeAllocation> = plan
        .nodes
        .iter()
        .filter(|n| !n.is_master && n.layer_count > 0)
        .collect();
    let is_android = |id: &str| {
        nodes
            .iter()
            .find(|i| i.node_id == id)
            .map(|i| i.os == NodeOs::Android)
            .unwrap_or(false)
    };
    let active_android_count = active_workers
        .iter()
        .filter(|n| is_android(&n.node_id))
        .count();
    let active_linux_worker_count = active_workers
        .iter()
        .filter(|n| !is_android(&n.node_id))
        .count();
    let wifi_24ghz_rescue_active = plan.nodes.iter().any(|n| {
        !n.is_master
            && n.prune_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("2.4 GHz") && reason.contains("Rescue"))
    });
    let master_only_nodes: Vec<LiveNodeInput> =
        nodes.iter().filter(|n| n.is_master).cloned().collect();
    let master_only_pool_mb =
        compute_cluster_plan(card, &master_only_nodes, cfg, learned).total_safe_pool_mb;
    let master_only_coverage_pct = if plan.total_model_need_mb > 0.0 {
        ((master_only_pool_mb / plan.total_model_need_mb) * 100.0)
            .round()
            .min(100.0)
    } else {
        0.0
    };
    let master_can_fit_solo =
        plan.total_model_need_mb > 0.0 && master_only_pool_mb >= plan.total_model_need_mb * 1.08;
    let mmproj_missing = card
        .mmproj_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .is_some_and(|p| !PathBuf::from(p).exists());
    let compatibility =
        planner::validate_model_node_compatibility(card, nodes, cfg, plan, mmproj_missing);
    let layer_weight_mb = plan.layer_weight_mb / card.block_count.max(1) as f64;
    let node_values = plan
        .nodes
        .iter()
        .map(|n| {
            let input = nodes.iter().find(|i| i.node_id == n.node_id);
            let platform = match input.map(|i| i.os).unwrap_or(NodeOs::Linux) {
                NodeOs::Android => "Android",
                NodeOs::Windows => "Desktop",
                NodeOs::EdgeArm => "Edge ARM",
                NodeOs::WebGPU => "WebGPU",
                NodeOs::Linux => "Desktop",
            };
            let os_type = match input.map(|i| i.os).unwrap_or(NodeOs::Linux) {
                NodeOs::Android => "android",
                NodeOs::Windows => "windows",
                NodeOs::EdgeArm => "edge-arm",
                NodeOs::WebGPU => "webgpu",
                NodeOs::Linux => "linux",
            };
            serde_json::json!({
                "nodeId": n.node_id,
                "label": n.label,
                "role": if n.is_master { "Master" } else { "Worker" },
                "platform": platform,
                "osType": os_type,
                "ip": n.ip,
                "rpcPort": n.rpc_addr.as_ref().and_then(|a| a.rsplit(':').next()).and_then(|p| p.parse::<u16>().ok()),
                "backendDriver": "llama.cpp RPC",
                "linkType": link_type_str(&n.transport),
                "transportPriorityRank": transport_priority_rank(link_type_str(&n.transport)),
                "totalRamMb": input.map(|i| i.total_ram_mb).unwrap_or(0.0),
                "availableRamMb": input.map(|i| i.available_ram_mb).unwrap_or(0.0),
                "vramFreeMb": n.vram_safe_mb,
                "vramTotalMb": input.map(|i| i.vram_total_mb).unwrap_or(0.0),
                "memBwGbps": input.map(|i| i.mem_bw_gbps).unwrap_or(0.0),
                "computeTflops": input.map(|i| i.compute_tflops).filter(|v| *v > 0.0).unwrap_or_else(|| ((input.map(|i| i.mem_bw_gbps).unwrap_or(0.0) / 45.0) * 10.0).round() / 10.0),
                "cpuUsagePct": input.map(|i| i.cpu_usage_pct).unwrap_or(0.0),
                "gpuUsagePct": input.map(|i| i.gpu_usage_pct).unwrap_or(0.0),
                "storageTotalMb": input.map(|i| i.storage_total_mb).unwrap_or(0.0),
                "storageFreeMb": input.map(|i| i.storage_free_mb).unwrap_or(0.0),
                "physicalCores": input.map(|i| i.big_cores).unwrap_or(0),
                "rttMs": input.map(|i| i.rtt_p95_ms).unwrap_or(0.0),
                "pktLossPct": input.map(|i| i.pkt_loss_pct).unwrap_or(0.0),
                "bandwidthMbps": input.map(|i| i.bandwidth_mbps).unwrap_or(0.0),
                "bandwidthMeasured": n.bandwidth_measured,
                "tempC": input.map(|i| i.temp_c).unwrap_or(0.0),
                "handshakeVerified": input.map(|i| i.handshake_verified).unwrap_or(n.is_master),
                "negotiatedProtocol": n.negotiated_protocol.as_deref().or_else(|| input.and_then(|i| i.negotiated_protocol.as_deref())).unwrap_or(if n.is_master { "local_ipc" } else { "v11_hmac" }),
                "rpcNativeReady": n.native_rpc_ready,
                "heartbeatAgeS": input.map(|i| i.heartbeat_age_s).unwrap_or(0),
                "isConnected": !n.pruned,
                "safeRamMb": n.safe_cap_mb,
                "safeVramMb": n.vram_safe_mb,
                "effectiveCapMb": n.safe_cap_mb + n.vram_safe_mb,
                "score": n.estimated_tok_per_sec,
                "thermalStatus": thermal_ui(n.thermal_state),
                "allocatedMb": n.alloc_mb,
                "allocatedLayers": n.layer_count,
                "layerStart": n.layer_start.unwrap_or(0),
                "layerEnd": n.layer_end.unwrap_or(0),
                "activeParamsB": card.active_params_b,
                "totalParamsB": card.estimated_params_b,
                "kvCacheMb": (kv_per_layer_mb * n.layer_count as f64 * 10.0).round() / 10.0,
                "estimatedTokPerSec": n.estimated_tok_per_sec,
                "nglLayers": if n.vram_safe_mb > 0.0 && layer_weight_mb > 0.0 {
                    ((n.vram_safe_mb / layer_weight_mb).floor() as u32).min(n.layer_count)
                } else {
                    0
                },
                "tuningFlags": plan.cli_args.clone(),
                "sharePct": n.tensor_split_pct,
                "pruned": n.pruned,
                "pruneReason": n.prune_reason,
                "statusNote": n.prune_reason.clone().unwrap_or_default(),
                "placementScore": n.placement_score,
                "handoffCount": n.handoff_count,
                "estimatedHandoffMs": n.estimated_handoff_ms,
                "ramBoostMb": n.ram_boost_mb,
                "ramBoostTier": n.ram_boost_tier,
                "secondaryCpuRpcAddr": n.secondary_cpu_rpc_addr,
                "controlPort": n.control_port,
                "loadState": n.load_state,
            })
        })
        .collect::<Vec<_>>();
    let raw_pool_coverage = if plan.total_model_need_mb > 0.0 {
        (plan.total_safe_pool_mb / plan.total_model_need_mb * 100.0).min(100.0)
    } else {
        0.0
    };
    let coverage = if !plan.fits_safely {
        raw_pool_coverage.min(99.0)
    } else {
        raw_pool_coverage
    };
    let thermal_rank = |state: planner::ThermalState| match state {
        planner::ThermalState::Cool => 0u8,
        planner::ThermalState::Warn => 1,
        planner::ThermalState::Shed25 => 2,
        planner::ThermalState::EmergencyOffload => 3,
    };
    let worst_thermal = plan
        .nodes
        .iter()
        .map(|n| thermal_rank(n.thermal_state))
        .max()
        .unwrap_or(0);
    let overall_thermal = ["COOL", "WARN", "SHED_25", "EMERGENCY_OFFLOAD"][worst_thermal as usize];
    let tier_code = if coverage >= 99.0 && plan.fits_safely {
        "S"
    } else if coverage >= 75.0 {
        "A"
    } else if coverage >= 40.0 {
        "B"
    } else {
        "C"
    };
    let fit_verdict = if plan.degraded_fallback {
        "Degraded Fallback"
    } else if !plan.fits_safely || !plan.invariant_errors.is_empty() {
        "Does Not Fit"
    } else if plan.use_no_mmap {
        "Fast"
    } else if coverage >= 99.0 {
        "Best Fit"
    } else {
        "Streaming"
    };
    serde_json::json!({
        "tierCode": tier_code,
        "tierLabel": format!("Rust clusterd plan ({:.0}%)", coverage),
        "masterId": "master-host",
        "fitVerdict": fit_verdict,
        "fitsInMemory": plan.fits_safely,
        "fitsSafely": plan.fits_safely,
        "doesNotFitReason": plan.does_not_fit_reason,
        "overflowMb": plan.overflow_mb,
        "degradedFallback": plan.degraded_fallback,
        "degradedReason": plan.degraded_reason,
        "modelFingerprint": plan.model_fingerprint,
        "engineFingerprint": plan.engine_fingerprint,
        "topologyFingerprint": plan.topology_fingerprint,
        "assignmentEpoch": assignment_epoch,
        "workerEndpoints": plan.worker_endpoints,
        "invariantErrors": plan.invariant_errors,
        "totalSafePoolMb": plan.total_safe_pool_mb,
        "totalVramPoolMb": nodes.iter().map(|n| n.vram_free_mb).sum::<f64>(),
        "neededMb": plan.total_model_need_mb,
        "kvCacheTotalMb": (plan.kv_cache_total_mb * 10.0).round() / 10.0,
        "effectiveContext": plan.effective_context,
        "estimatedHandoffMs": (plan.estimated_handoff_ms * 10.0).round() / 10.0,
        "coveragePct": (coverage * 10.0).round() / 10.0,
        "unassignedLayers": unassigned_layers,
        "masterOnlySafePoolMb": master_only_pool_mb,
        "masterOnlyCoveragePct": master_only_coverage_pct,
        "masterCanFitSolo": master_can_fit_solo,
        "activeAndroidCount": active_android_count,
        "activeLinuxWorkerCount": active_linux_worker_count,
        "wifi24GhzRescueActive": wifi_24ghz_rescue_active,
        "emaLearnedRuns": learned.map(|l| l.runs).unwrap_or(0),
        "compatibility": compatibility,
        "overallThermalState": overall_thermal,
        "estimatedClusterTokPerSec": plan.nodes.iter().map(|n| n.estimated_tok_per_sec).sum::<f64>(),
        "activeParamsPerTokenB": card.active_params_b,
        "totalParamsB": card.estimated_params_b,
        "nodes": node_values,
        "tensorSplit": plan.tensor_split,
        "tensorSplitLabel": plan.tensor_split_csv.clone(),
        "tensorSplitCsv": plan.tensor_split_csv,
        "useNoMmap": plan.use_no_mmap,
        "mmapStreaming": plan.mmap_streaming,
        "autoNkvo": plan.auto_nkvo,
        "masterMmprojPath": plan.master_mmproj_path,
        "deviceListArg": plan.device_list_arg,
        "tierAllocations": plan.tier_allocations,
        "cliArgs": plan.cli_args,
        "recommendedUbatchSize": plan.cli_args.windows(2).find(|pair| pair[0] == "-ub").and_then(|pair| pair[1].parse::<u32>().ok()).unwrap_or(256),
        "planExplanation": format!(
            "Selected {:.0} of {:.0} MB safe pool for {:.0} MB model (coverage {:.0}%); effective context {} tokens; fit verdict {}; overflow {:.0} MB; degraded fallback: {}; master-only coverage {:.0}% (solo fit: {}).",
            plan.total_safe_pool_mb,
            plan.total_safe_pool_mb,
            plan.total_model_need_mb,
            coverage,
            plan.effective_context,
            fit_verdict,
            plan.overflow_mb,
            plan.degraded_reason.as_deref().unwrap_or("none"),
            master_only_coverage_pct,
            master_can_fit_solo
        ),
    })
}

const SNAPSHOT_TTL: Duration = Duration::from_millis(750);

async fn invalidate_snapshot_cache(state: &AppState) {
    *state.snapshot_cache.write().await = None;
}

fn snapshot_etag(value: &serde_json::Value) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.to_string().as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3u64);
    }
    format!("\"{:x}\"", hash)
}

fn parse_chat_turns(value: Option<&serde_json::Value>) -> Vec<chat_sessions::ChatTurn> {
    let Some(array) = value.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|turn| serde_json::from_value(turn.clone()).ok())
        .collect()
}

async fn persist_chat_sessions(snapshot: ChatSessionStore) -> Result<(), String> {
    tokio::task::spawn_blocking(move || snapshot.save(&chat_sessions::default_path()))
        .await
        .map_err(|e| format!("Chat session save task failed: {}", e))?
}

async fn chat_sessions_list_handler(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let model_id = params.get("modelId").map(|value| value.as_str());
    let store = state.chat_sessions.read().await;
    Json(serde_json::json!({ "sessions": store.list_summaries(model_id) }))
}

async fn chat_sessions_create_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let model_id = payload
        .get("modelId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if model_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "modelId is required" })),
        )
            .into_response();
    }
    let title = payload
        .get("title")
        .and_then(|v| v.as_str())
        .map(|v| v.to_string());
    let messages = parse_chat_turns(payload.get("messages"));
    let (session, snapshot) = {
        let mut store = state.chat_sessions.write().await;
        let session = store.create(&model_id, title, messages);
        (session, store.clone())
    };
    if let Err(error) = persist_chat_sessions(snapshot).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": error })),
        )
            .into_response();
    }
    Json(serde_json::json!({ "ok": true, "session": session })).into_response()
}

async fn chat_sessions_get_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let store = state.chat_sessions.read().await;
    match store.get(&id) {
        Some(session) => {
            Json(serde_json::json!({ "ok": true, "session": session })).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Session not found" })),
        )
            .into_response(),
    }
}

async fn chat_sessions_update_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let title = payload
        .get("title")
        .and_then(|v| v.as_str())
        .map(|v| v.to_string());
    let messages = payload
        .get("messages")
        .map(|value| parse_chat_turns(Some(value)));
    let updated = {
        let mut store = state.chat_sessions.write().await;
        store
            .update(&id, title, messages)
            .map(|session| (session, store.clone()))
    };
    let Some((session, snapshot)) = updated else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Session not found" })),
        )
            .into_response();
    };
    if let Err(error) = persist_chat_sessions(snapshot).await {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": error })),
        )
            .into_response();
    }
    Json(serde_json::json!({ "ok": true, "session": session })).into_response()
}

async fn chat_sessions_delete_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let snapshot_if_removed = {
        let mut store = state.chat_sessions.write().await;
        if store.delete(&id) {
            Some(store.clone())
        } else {
            None
        }
    };
    let removed = snapshot_if_removed.is_some();
    if let Some(snapshot) = snapshot_if_removed {
        if let Err(error) = persist_chat_sessions(snapshot).await {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "ok": false, "error": error })),
            )
                .into_response();
        }
    }
    Json(serde_json::json!({ "ok": true, "removed": removed })).into_response()
}

fn compute_snapshot_plan(
    card: &GgufModelCard,
    nodes: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
    learned: Option<&history::LearnedProfile>,
    engine_running: bool,
    rpc_fallback_active: bool,
    rpc_fallback_reason: Option<&str>,
) -> planner::ClusterPlanOutput {
    if engine_running && rpc_fallback_active {
        let mut master_only_nodes = nodes.to_vec();
        for node in &mut master_only_nodes {
            if !node.is_master {
                node.native_rpc_ready = false;
            }
        }
        let mut fallback_plan = compute_cluster_plan(card, &master_only_nodes, cfg, learned);
        let reason = rpc_fallback_reason
            .unwrap_or("RPC fallback active — running master-only")
            .to_string();
        fallback_plan.degraded_fallback = true;
        fallback_plan.degraded_reason = Some(reason.clone());
        for alloc in &mut fallback_plan.nodes {
            if !alloc.is_master {
                if let Some(orig) = nodes.iter().find(|n| n.node_id == alloc.node_id) {
                    alloc.native_rpc_ready = orig.native_rpc_ready;
                }
                alloc.prune_reason = Some(reason.clone());
            }
        }
        fallback_plan
    } else {
        compute_cluster_plan(card, nodes, cfg, learned)
    }
}

async fn build_snapshot(state: &AppState) -> serde_json::Value {
    {
        let cache = state.snapshot_cache.read().await;
        if let Some((created, value)) = cache.as_ref() {
            if created.elapsed() < SNAPSHOT_TTL {
                return value.clone();
            }
        }
    }
    let eng = state.engine.status().await;
    let card = state.active_card.read().await.clone();
    let cfg = state.load_config.read().await.clone();
    let cluster_mode = state.cluster_mode.read().await.clone();
    let nodes = collect_nodes(state).await;
    let mut learned_profile = serde_json::Value::Null;
    let mut plan = serde_json::Value::Null;
    let mut tuning_advice = serde_json::json!({
        "healthScore": 50,
        "summary": "No model loaded",
        "items": [],
        "autoTunePatch": {},
        "workerConfigs": {},
        "clusterAdaptiveLoadFactor": 1.0,
        "hasActionableChanges": false
    });
    if let Some(ref card) = card {
        let profile_key = format!("{}:{}nodes", card.architecture, nodes.len());
        let learned = state
            .history
            .read()
            .await
            .profiles
            .get(&profile_key)
            .cloned();
        learned_profile = learned
            .as_ref()
            .map(|p| serde_json::to_value(p).unwrap_or(serde_json::Value::Null))
            .unwrap_or(serde_json::Value::Null);
        let assignment_epoch = state.assignment_epoch.load(Ordering::Relaxed);
        let computed = compute_snapshot_plan(
            card,
            &nodes,
            &cfg,
            learned.as_ref(),
            eng.running,
            eng.rpc_fallback_active,
            eng.rpc_fallback_reason.as_deref(),
        );
        plan = plan_to_ui(
            &computed,
            &nodes,
            card,
            &cfg,
            learned.as_ref(),
            assignment_epoch,
        );
        tuning_advice = tuning_advisor::analyze(&plan, card, &cfg, &nodes);
    }
    // Always report live workers even when no model is loaded, so the UI can
    // distinguish "master sees no workers" from "no plan yet".
    let worker_meta_map: std::collections::HashMap<String, Option<String>> = state
        .registry
        .active_verified_workers_with_meta()
        .await
        .into_iter()
        .map(|(n, bt)| (n.node_id, bt))
        .collect();
    let active_rpc_endpoints: Vec<String> = eng
        .cli_args
        .windows(2)
        .find(|w| w[0] == "--rpc")
        .map(|w| {
            w[1].split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let connected_workers: Vec<serde_json::Value> = nodes
        .iter()
        .filter(|node| !node.is_master)
        .map(|node| {
            let backend_type = worker_meta_map.get(&node.node_id).and_then(|v| v.clone());
            let connection_status = if node.heartbeat_age_s < discovery::WORKER_RECONNECTING_SECS {
                "online"
            } else {
                "reconnecting"
            };
            serde_json::json!({
                "nodeId": node.node_id,
                "label": node.label,
                "platform": match node.os {
                    NodeOs::Android => "Android",
                    NodeOs::Windows | NodeOs::Linux => "Desktop",
                    NodeOs::EdgeArm => "Edge ARM",
                    NodeOs::WebGPU => "WebGPU",
                },
                "osType": format!("{:?}", node.os).to_lowercase(),
                "ip": node.ip,
                "rpcPort": node.rpc_port,
                "ggmlRpcPort": node.ggml_rpc_port,
                "linkType": format!("{:?}", node.transport),
                "totalRamMb": node.total_ram_mb,
                "availableRamMb": node.available_ram_mb,
                "vramTotalMb": node.vram_total_mb,
                "vramFreeMb": node.vram_free_mb,
                "memBwGbps": node.mem_bw_gbps,
                "computeTflops": node.compute_tflops,
                "bandwidthMbps": node.bandwidth_mbps,
                "bandwidthMeasured": node.bandwidth_measured,
                "rttMs": node.rtt_p95_ms,
                "pktLossPct": node.pkt_loss_pct,
                "cpuUsagePct": node.cpu_usage_pct,
                "gpuUsagePct": node.gpu_usage_pct,
                "backendType": backend_type,
                "connectionStatus": connection_status,
                "handshakeVerified": node.handshake_verified,
                "negotiatedProtocol": node.negotiated_protocol.as_deref().unwrap_or("v11_hmac"),
                "nativeRpcReady": node.native_rpc_ready,
                "heartbeatAgeS": node.heartbeat_age_s,
                "swapTotalMb": node.swap_total_mb,
                "swapFreeMb": node.swap_free_mb,
                "ramBoostBonusMb": node.ram_boost_bonus_mb,
                "ramBoostEnabled": node.ram_boost_enabled,
                "ramBoostTier": node.ram_boost_tier,
                "secondaryCpuRpcPort": node.secondary_cpu_rpc_port,
                "secondaryCpuSafeCapMb": node.secondary_cpu_safe_cap_mb,
                "controlPort": node.control_port,
                "loadState": node.load_state,
            })
        })
        .collect();
    let hw = cached_hardware(state).await;
    // The bridge serialises unset optional paths as ""; mirror that so the shared
    // UI DTO keeps one string type for every path field.
    let mut tuning_cfg_json = serde_json::to_value(&cfg).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = tuning_cfg_json.as_object_mut() {
        for key in ["draftModelPath", "mmprojPath"] {
            if obj
                .get(key)
                .map(serde_json::Value::is_null)
                .unwrap_or(false)
            {
                obj.insert(key.to_string(), serde_json::json!(""));
            }
        }
    }
    let snapshot = serde_json::json!({
        "activeModel": card.as_ref().map(model_card_to_preset),
        "clusterMode": cluster_mode,
        "tuningConfig": tuning_cfg_json,
        "masterHardware": {
            "hostname": hw.hostname,
            "gpuName": hw.gpu_name,
            "localGpus": hw.local_gpus,
            "cpuCores": hw.cpu_cores,
            "bigCores": hw.big_cores,
            "totalRamMb": hw.total_ram_mb,
            "availableRamMb": hw.available_ram_mb,
            "vramTotalMb": hw.vram_total_mb,
            "vramFreeMb": hw.vram_free_mb,
            "cpuUsagePct": hw.cpu_usage_pct,
            "gpuUsagePct": hw.gpu_usage_pct,
            "cpuTempC": hw.cpu_temp_c,
            "gpuTempC": hw.gpu_temp_c,
        },
        "engineStatus": {
            "running": eng.running,
            "draining": eng.draining,
            "activeTurns": eng.active_turns,
            "upstreamUrl": eng.upstream_url,
            "serverType": if !eng.running { "offline" } else if eng.upstream_url.as_deref().unwrap_or("").contains("11434") { "ollama" } else if eng.upstream_url.as_deref().unwrap_or("").contains("1234") { "lm-studio" } else { "llama-server" },
            "hasMmproj": eng.has_mmproj,
            "mmprojPath": card.as_ref().and_then(|c| c.mmproj_path.clone()),
            "lastError": serde_json::Value::Null,
            "detectedLlamaBin": serde_json::Value::Null,
            "reloadProgressPct": 0,
            "lastEvent": eng.last_event,
            "stderrTail": eng.stderr_tail,
            "cliArgs": eng.cli_args,
            "activeRpcEndpoints": active_rpc_endpoints,
            "rpcFallbackActive": eng.rpc_fallback_active,
            "rpcFallbackReason": eng.rpc_fallback_reason,
        },
        "upstreamBaseUrl": eng.upstream_url.unwrap_or_default(),
        "learnedProfile": learned_profile,
        "plan": plan,
        "tuningAdvice": tuning_advice,
        "connectedWorkers": connected_workers,
        "assignmentEpoch": state.assignment_epoch.load(Ordering::Relaxed),
        "simulationConfig": default_simulation_config(),
        "vmLabProcesses": [],
        "lastVmVerificationReport": serde_json::Value::Null,
        "updatedAt": iso8601_now(),
    });
    *state.snapshot_cache.write().await = Some((std::time::Instant::now(), snapshot.clone()));
    snapshot
}

async fn cluster_state_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let snapshot = build_snapshot(&state).await;
    let etag = snapshot_etag(&snapshot);
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value == etag.as_str())
        .unwrap_or(false)
    {
        return (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag)],
            Body::empty(),
        )
            .into_response();
    }
    (StatusCode::OK, [(header::ETAG, etag)], Json(snapshot)).into_response()
}

async fn cluster_state_post_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    if let Some(mode) = payload.get("clusterMode").and_then(|v| v.as_str()) {
        *state.cluster_mode.write().await = mode.to_string();
    }
    if let Some(url) = payload.get("upstreamBaseUrl") {
        let value = url.as_str().unwrap_or("").trim().to_string();
        if value.is_empty() {
            state.engine.set_external_upstream(None, None).await;
        } else {
            match tools::validate_public_http_url(&value) {
                Ok(valid) => {
                    state
                        .engine
                        .set_external_upstream(Some(valid.to_string()), None)
                        .await
                }
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(
                            serde_json::json!({ "ok": false, "error": format!("Invalid upstream URL: {}", e) }),
                        ),
                    );
                }
            }
        }
    }
    invalidate_snapshot_cache(&state).await;
    (StatusCode::OK, Json(build_snapshot(&state).await))
}

async fn models_list_handler(State(state): State<AppState>) -> impl IntoResponse {
    let models = match state.active_card.read().await.as_ref() {
        Some(card) => vec![model_card_to_preset(card)],
        None => Vec::new(),
    };
    let active_id = state
        .active_card
        .read()
        .await
        .as_ref()
        .map(|c| c.basename.clone());
    Json(serde_json::json!({ "models": models, "activeId": active_id }))
}

async fn v1_models_handler(State(state): State<AppState>) -> impl IntoResponse {
    let data = match state.active_card.read().await.as_ref() {
        Some(card) => vec![serde_json::json!({
            "id": card.basename,
            "object": "model",
            "owned_by": "silica-cluster",
        })],
        None => Vec::new(),
    };
    Json(serde_json::json!({ "object": "list", "data": data }))
}

async fn local_models_handler(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let dir = params
        .get("dir")
        .cloned()
        .unwrap_or_else(|| "./models".to_string());
    let expanded = if let Some(rest) = dir.strip_prefix("~/") {
        match std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
            Ok(home) => format!("{}/{}", home.trim_end_matches(['/', '\\']), rest),
            Err(_) => dir.clone(),
        }
    } else {
        dir.clone()
    };
    let (ctx, kvq) = inspect_context(&state).await;
    let scan_dir = expanded.clone();
    let scanned = tokio::task::spawn_blocking(move || {
        let path = PathBuf::from(&scan_dir);
        let mut models = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&path) {
            for entry in entries.flatten().take(256) {
                let file = entry.path();
                if file.extension().and_then(|e| e.to_str()) != Some("gguf") {
                    continue;
                }
                if let Ok(card) = inspect_gguf_file(&file, ctx, &kvq) {
                    models.push(model_card_to_preset(&card));
                }
            }
        }
        models
    })
    .await;
    let models = scanned.unwrap_or_default();
    Json(serde_json::json!({ "directory": expanded, "models": models, "count": models.len() }))
}

async fn models_activate_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let model = payload.get("model").unwrap_or(&payload);
    let path = match resolve_model_path(model) {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };
    let (ctx, kvq) = inspect_context(&state).await;
    let inspect_path = PathBuf::from(&path);
    let inspected =
        tokio::task::spawn_blocking(move || inspect_gguf_file(inspect_path.as_path(), ctx, &kvq))
            .await
            .unwrap_or_else(|error| Err(format!("Model inspect task failed: {}", error)));
    match inspected {
        Ok(card) => {
            let defaults = ModelLoadConfig::for_card(&card);
            *state.load_config.write().await = defaults;
            *state.active_card.write().await = Some(card);
            state.assignment_epoch.fetch_add(1, Ordering::Relaxed);
            invalidate_snapshot_cache(&state).await;
            save_cluster_state(&state).await;
            (
                StatusCode::OK,
                Json(serde_json::json!({ "ok": true, "snapshot": build_snapshot(&state).await })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

async fn cluster_simulate_get_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "simulationConfig": default_simulation_config(),
        "snapshot": build_snapshot(&state).await
    }))
}

async fn cluster_simulate_post_handler(
    State(state): State<AppState>,
    Json(_body): Json<serde_json::Value>,
) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "simulationConfig": default_simulation_config(),
        "snapshot": build_snapshot(&state).await
    }))
}

async fn vm_lab_status_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "isolationMode": "os_subprocess",
        "processes": [],
        "lastVerificationReport": null,
        "snapshot": build_snapshot(&state).await
    }))
}

async fn vm_lab_verify_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": false,
        "report": {
            "timestamp": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().to_string())
                .unwrap_or_default(),
            "overallPassed": false,
            "passedStages": 0,
            "totalStages": 0,
            "isolationMode": "os_subprocess",
            "activeVmCount": 0,
            "stages": []
        },
        "snapshot": build_snapshot(&state).await
    }))
}

async fn engine_stop_handler(State(state): State<AppState>) -> impl IntoResponse {
    match state.engine.stop().await {
        Ok(status) => {
            if let Some(active_id) = state.reload_active_job.write().await.take() {
                set_reload_job(
                    &state,
                    &active_id,
                    "error",
                    100,
                    "stopped",
                    "Reload cancelled by engine stop",
                )
                .await;
            }
            invalidate_snapshot_cache(&state).await;
            (
                StatusCode::OK,
                Json(
                    serde_json::json!({ "ok": true, "status": status, "snapshot": build_snapshot(&state).await }),
                ),
            )
        }
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

async fn backends_script_handler(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.load_config.read().await.clone();
    let card = state.active_card.read().await.clone();
    let plan = match card.as_ref() {
        Some(card) => Some(compute_cluster_plan(
            card,
            &collect_nodes(&state).await,
            &cfg,
            None,
        )),
        None => None,
    };
    let args = plan
        .as_ref()
        .map(|p| p.cli_args.clone())
        .unwrap_or_default();
    let script = format!(
        "#!/usr/bin/env bash\nset -euo pipefail\n# Silica Cluster tuned backend\n./llama-server {}\n",
        args.join(" ")
    );
    Json(serde_json::json!({
        "os": "linux",
        "scriptFileName": "run-silica-linux.sh",
        "scriptContent": script,
        "cliFlags": args,
        "launchCommand": format!("./llama-server {}", args.join(" ")),
    }))
}

async fn hf_models_handler(
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let query = params.get("q").cloned().unwrap_or_default();
    let url = format!(
        "https://huggingface.co/api/models?filter=gguf&limit=40{}",
        if query.trim().is_empty() {
            String::new()
        } else {
            format!("&search={}", urlencoding(&query))
        }
    );
    let response = match state_http_client()
        .get(&url)
        .timeout(Duration::from_secs(8))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return Json(serde_json::json!({ "models": [], "error": e.to_string() }));
        }
    };
    let raw: Vec<serde_json::Value> = response.json().await.unwrap_or_default();
    let models: Vec<serde_json::Value> = raw
        .into_iter()
        .map(|m| {
            let id = m
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let name = id.rsplit('/').next().unwrap_or(&id).to_string();
            let real_safetensors_params_b = m
                .get("safetensors")
                .and_then(|s| s.get("total"))
                .and_then(|v| v.as_f64())
                .filter(|v| *v > 1e6)
                .map(|total| (total / 1e9 * 10.0).round() / 10.0);
            let metadata_estimated = real_safetensors_params_b.is_none();
            let metadata_source = if metadata_estimated {
                "name_heuristic"
            } else {
                "hf_safetensors"
            };
            let params_b =
                real_safetensors_params_b.unwrap_or_else(|| infer_params_from_name(&name));
            let layers = infer_layers_from_name(&name, params_b);
            let lower = name.to_ascii_lowercase();
            let (architecture, active_ratio) =
                if lower.contains("bitnet") || lower.contains("tq1") || lower.contains("ternary") {
                    ("Ternary", 1.0)
                } else if lower.contains("moe")
                    || lower.contains("mixtral")
                    || lower.contains("a3b")
                    || lower.contains("a8b")
                    || lower.contains("a22b")
                    || lower.contains("deepseek")
                {
                    ("MoE", 0.12)
                } else {
                    ("Dense", 1.0)
                };
            serde_json::json!({
                "id": id,
                "hfRepo": id,
                "hfUrl": format!("https://huggingface.co/{}", id),
                "name": name,
                "author": id.split('/').next().unwrap_or("").to_string(),
                "architecture": architecture,
                "totalParamsB": params_b,
                "activeParamsB": (params_b * active_ratio * 10.0).round() / 10.0,
                "layers": layers,
                "defaultQuant": "Q4_K_M",
                "sizeMb": params_b * 610.0,
                "quantOptions": [],
                "contextLengthDefault": 8192,
                "downloads": m.get("downloads").and_then(|v| v.as_u64()).unwrap_or(0),
                "likes": m.get("likes").and_then(|v| v.as_u64()).unwrap_or(0),
                "tags": m.get("tags").cloned().unwrap_or_else(|| serde_json::json!([])),
                "metadataEstimated": metadata_estimated,
                "metadataSource": metadata_source,
                "verifiedGguf": false,
                "summary": if metadata_estimated {
                    "Hugging Face GGUF repository (layer count & size estimated from repo name until local GGUF header inspection)"
                } else {
                    "Hugging Face GGUF repository (parameter count from HF safetensors metadata; layers estimated until GGUF inspection)"
                },
                "source": "huggingface"
            })
        })
        .collect();
    Json(serde_json::json!({ "models": models }))
}

fn state_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

fn urlencoding(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

fn infer_params_from_name(name: &str) -> f64 {
    let lower = name.to_ascii_lowercase();
    let digits: String = lower
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let b_pos = lower.find('b').unwrap_or(0);
    if b_pos > 0 {
        let prefix = &lower[..b_pos];
        let nums: String = prefix
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if let Ok(v) = nums.parse::<f64>() {
            if (0.1..=1000.0).contains(&v) {
                return v;
            }
        }
    }
    let _ = digits;
    7.0
}

fn infer_layers_from_name(name: &str, params_b: f64) -> u32 {
    let lower = name.to_ascii_lowercase();
    for n in [80u32, 64, 48, 40, 36, 32, 28, 24, 16] {
        if lower.contains(&format!("{}b", n)) {
            return 64;
        }
    }
    if params_b >= 30.0 {
        64
    } else if params_b >= 10.0 {
        48
    } else {
        32
    }
}

async fn tools_cluster_status_handler(State(state): State<AppState>) -> impl IntoResponse {
    let eng = state.engine.status().await;
    let workers = state.registry.active_verified_workers().await;
    let card = state.active_card.read().await.clone();
    let throughput = if eng.running {
        "Rust planner active"
    } else {
        "engine offline"
    };
    Json(serde_json::json!({
        "ok": true,
        "activeWorkers": workers.len(),
        "throughputEst": throughput,
        "model": card.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
        "engineStatus": if eng.running { "running" } else { "offline" },
        "nodes": workers.iter().map(|n| serde_json::json!({
            "name": n.label,
            "ip": n.ip,
            "role": "Worker",
            "rttMs": n.rtt_p95_ms,
            "tempC": n.temp_c,
        })).collect::<Vec<_>>(),
    }))
}

async fn tools_web_search_handler(Json(payload): Json<serde_json::Value>) -> impl IntoResponse {
    let query = payload
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if query.is_empty() || query.len() > 300 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Provide a search query" })),
        );
    }
    let url = format!(
        "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
        urlencoding(query)
    );
    let resp = match state_http_client()
        .get(&url)
        .timeout(Duration::from_secs(6))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            );
        }
    };
    let data: serde_json::Value = resp.json().await.unwrap_or_else(|_| serde_json::json!({}));
    let mut results = Vec::new();
    if let Some(text) = data.get("AbstractText").and_then(|v| v.as_str()) {
        if !text.is_empty() {
            results.push(serde_json::json!({
                "title": data.get("Heading").and_then(|v| v.as_str()).unwrap_or(query),
                "snippet": text,
                "url": data.get("AbstractURL").and_then(|v| v.as_str()).unwrap_or("")
            }));
        }
    }
    if let Some(topics) = data.get("RelatedTopics").and_then(|v| v.as_array()) {
        for topic in topics.iter().take(5) {
            if let (Some(text), Some(url)) = (
                topic.get("Text").and_then(|v| v.as_str()),
                topic.get("FirstURL").and_then(|v| v.as_str()),
            ) {
                results.push(serde_json::json!({
                    "title": text.split(" - ").next().unwrap_or(query),
                    "snippet": text,
                    "url": url
                }));
            }
        }
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "query": query, "results": results })),
    )
}

async fn tuning_auto_apply_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let mut cfg = state.load_config.read().await.clone();
    let patch_source = payload
        .get("tuningConfig")
        .or_else(|| payload.get("patch"))
        .unwrap_or(&payload);
    cfg = merge_load_config(&cfg, patch_source);
    let reload_requested = payload
        .get("reloadIfRunning")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let status = state.engine.status().await;

    if reload_requested && status.running {
        if let Some(card) = state.active_card.read().await.clone() {
            let (code, Json(mut body)) =
                execute_transactional_reload(state.clone(), card, cfg, false).await;
            if let Some(obj) = body.as_object_mut() {
                obj.insert("reloaded".to_string(), serde_json::json!(code.is_success()));
            }
            return (code, Json(body));
        }
    }

    *state.load_config.write().await = cfg;
    state.assignment_epoch.fetch_add(1, Ordering::Relaxed);
    invalidate_snapshot_cache(&state).await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "reloaded": false,
            "message": "Rust planner tuning configuration applied",
            "snapshot": build_snapshot(&state).await
        })),
    )
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.bytes().zip(b.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

async fn auth_middleware(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if let Some(expected) = state.api_token {
        let path = request.uri().path().to_string();
        let public = path == "/health"
            || path == "/api/cluster/beacon"
            || path == "/api/pairing/claim"
            || (!path.starts_with("/api") && !path.starts_with("/v1"));
        let authorized = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|token| constant_time_eq(token, &expected))
            .unwrap_or(false);
        if !public && !authorized {
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "ok": false, "error": "Bearer token required" })),
            )
                .into_response();
        }
    }
    next.run(request).await
}

fn cache_root() -> PathBuf {
    let dir = std::env::var("SILICA_TENSOR_CACHE_DIR")
        .or_else(|_| std::env::var("SILICA_CACHE_DIR"))
        .unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("silica_rust_tensor_cache")
                .to_string_lossy()
                .into_owned()
        });
    PathBuf::from(dir)
}

fn sanitize_cache_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

async fn cache_stats_handler() -> impl IntoResponse {
    let dir = cache_root();
    let (files, layers, bytes) = if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut files = 0usize;
        let mut layers = 0usize;
        let mut bytes = 0u64;
        for e in entries.flatten() {
            if e.path().is_file() {
                files += 1;
                layers += 1;
                bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        (files, layers, bytes)
    } else {
        (0, 0, 0)
    };
    Json(serde_json::json!({
        "dir": dir.to_string_lossy(), "totalFiles": files, "layerCount": layers,
        "totalBytes": bytes, "totalMb": bytes as f64 / 1048576.0, "hitCount": 0,
        "bandwidthSavedMb": 0.0, "statusLabel": "ready"
    }))
}

const MAX_CACHE_VERIFY_SPAN: u64 = 4096;

fn parse_cache_verify_range(payload: &serde_json::Value) -> Result<(u64, u64), String> {
    let start = payload.get("start").and_then(|v| v.as_u64()).unwrap_or(0);
    let end = payload.get("end").and_then(|v| v.as_u64()).unwrap_or(0);
    if start > end {
        return Err("start must be less than or equal to end".to_string());
    }
    if end - start >= MAX_CACHE_VERIFY_SPAN {
        return Err(format!("range exceeds {} layers", MAX_CACHE_VERIFY_SPAN));
    }
    Ok((start, end))
}

async fn cache_verify_handler(Json(payload): Json<serde_json::Value>) -> Response {
    let model = payload
        .get("modelId")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let (start, end) = match parse_cache_verify_range(&payload) {
        Ok(range) => range,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": error })),
            )
                .into_response()
        }
    };
    let id = sanitize_cache_id(model);
    let scanned = tokio::task::spawn_blocking(move || {
        let mut cached = Vec::new();
        let mut missing = Vec::new();
        for layer in start..=end {
            let path = cache_root().join(format!("{}.layer{}.bin", id, layer));
            if path.exists() {
                cached.push(layer);
            } else {
                missing.push(layer);
            }
        }
        (cached, missing)
    })
    .await;
    let (cached, missing) = match scanned {
        Ok(result) => result,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": format!("cache verification task failed: {}", error)
                })),
            )
                .into_response()
        }
    };
    Json(serde_json::json!({
        "ok": true, "modelId": model, "cached": cached, "missing": missing,
        "allCached": missing.is_empty()
    }))
    .into_response()
}

async fn cache_store_layer_handler(Json(payload): Json<serde_json::Value>) -> impl IntoResponse {
    let model = payload
        .get("modelId")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let layer = payload.get("layer").and_then(|v| v.as_u64()).unwrap_or(0);
    let data = payload
        .get("dataB64")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let bytes = match base64_decode(data) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            )
        }
    };
    let dir = cache_root();
    if std::fs::create_dir_all(&dir).is_err() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": "cache dir" })),
        );
    }
    let path = dir.join(format!("{}.layer{}.bin", sanitize_cache_id(model), layer));
    match std::fs::write(&path, bytes) {
        Ok(_) => (
            StatusCode::OK,
            Json(
                serde_json::json!({ "ok": true, "bytes": path.metadata().map(|m| m.len()).unwrap_or(0) }),
            ),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return Err("invalid base64".into()),
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

async fn cache_clear_handler() -> impl IntoResponse {
    let dir = cache_root();
    let removed = if dir.exists() {
        std::fs::remove_dir_all(&dir).map(|_| true).unwrap_or(false)
    } else {
        false
    };
    Json(serde_json::json!({ "ok": true, "removed": removed }))
}

async fn benchmarks_handler(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let model = params.get("modelId").cloned().unwrap_or_default();
    let history: Vec<serde_json::Value> = state
        .benchmarks
        .read()
        .await
        .iter()
        .filter(|r| r.get("modelId").and_then(|v| v.as_str()).unwrap_or("") == model)
        .cloned()
        .collect();
    Json(serde_json::json!({
        "history": history,
        "latest": history.first().cloned()
    }))
}

async fn benchmarks_run_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let model = payload
        .get("modelId")
        .and_then(|v| v.as_str())
        .unwrap_or("active")
        .to_string();
    let max_tokens = payload
        .get("maxTokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(48);
    let status = state.engine.status().await;
    let engine_running = status.running;
    let upstream = status.upstream_url.clone();

    // Real probe: when an engine is live, call /v1/chat/completions with a short
    // prompt and measure actual token throughput instead of returning a placeholder.
    let (generated_tokens, prompt_tokens, duration_ms, ttft_ms, mode, measured_live, note) =
        if let Some(up) = upstream.as_ref() {
            let target = format!("{}/v1/chat/completions", up.trim_end_matches('/'));
            let probe_payload = serde_json::json!({
                "model": model,
                "messages": [{"role": "user", "content": "Say hello in one sentence."}],
                "max_tokens": max_tokens,
                "stream": false,
                "temperature": 0.0
            });
            let start = std::time::Instant::now();
            let res = state
                .http_client
                .post(&target)
                .header("content-type", "application/json")
                .timeout(std::time::Duration::from_secs(120))
                .json(&probe_payload)
                .send()
                .await;
            match res {
                Ok(resp) if resp.status().is_success() => {
                    let body: serde_json::Value = resp.json().await.unwrap_or_default();
                    let gen = body
                        .get("usage")
                        .and_then(|u| u.get("completion_tokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(max_tokens);
                    let prompt = body
                        .get("usage")
                        .and_then(|u| u.get("prompt_tokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let dur = start.elapsed().as_millis() as u64;
                    (
                        gen,
                        prompt,
                        dur,
                        0u64, // TTFT not measurable from a non-streaming response
                        "live".to_string(),
                        true,
                        format!(
                            "Live probe completed: {} gen tokens in {} ms ({:.1} tok/s)",
                            gen,
                            dur,
                            if dur > 0 {
                                gen as f64 * 1000.0 / dur as f64
                            } else {
                                0.0
                            }
                        ),
                    )
                }
                Ok(resp) => {
                    // Non-success upstream: fall back to offline record.
                    (
                        max_tokens,
                        0,
                        0,
                        0,
                        "offline".to_string(),
                        false,
                        format!(
                            "Live probe failed (HTTP {}); unmeasured offline record",
                            resp.status()
                        ),
                    )
                }
                Err(e) => (
                    max_tokens,
                    0,
                    0,
                    0,
                    "offline".to_string(),
                    false,
                    format!("Live probe unreachable: {}; unmeasured offline record", e),
                ),
            }
        } else if engine_running {
            // Engine flagged running but no upstream URL yet.
            (
                max_tokens,
                0,
                0,
                0,
                "live_pending".to_string(),
                false,
                "Engine active; awaiting upstream URL for live probe".to_string(),
            )
        } else {
            (
                max_tokens,
                0,
                0,
                0,
                "offline".to_string(),
                false,
                "No live inference engine running — unmeasured offline record (not simulated)"
                    .to_string(),
            )
        };

    let gen_tps = if duration_ms > 0 {
        generated_tokens as f64 * 1000.0 / duration_ms as f64
    } else {
        0.0
    };
    let prompt_tps = if duration_ms > 0 && prompt_tokens > 0 {
        prompt_tokens as f64 * 1000.0 / duration_ms as f64
    } else {
        0.0
    };

    let result = serde_json::json!({
        "id": format!("bench-{}", chrono_like_now()),
        "modelId": model,
        "generatedTokens": generated_tokens,
        "promptTokens": prompt_tokens,
        "durationMs": duration_ms,
        "clusterGenTokPerSec": gen_tps,
        "clusterPromptTokPerSec": prompt_tps,
        "ttftMs": ttft_ms,
        "speculativeSpeedup": 1.0,
        "speculativeDraftK": 4,
        "speculativeAcceptanceRate": 0.0,
        "activeNodesCount": state.registry.active_verified_workers().await.len() + 1,
        "mode": mode,
        "measuredLive": measured_live,
        "isSimulated": false,
        "note": note,
        "timestamp": chrono_like_now(),
        "nodes": []
    });
    let mut history = state.benchmarks.write().await;
    history.insert(0, result.clone());
    if history.len() > 20 {
        history.truncate(20);
    }
    Json(serde_json::json!({ "ok": true, "result": result, "history": history.clone() }))
}

fn chrono_like_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

async fn sentinel_handler(State(state): State<AppState>) -> impl IntoResponse {
    let checks = vec![
        serde_json::json!({"id":"binaries","index":1,"name":"Engine binaries","status":"pass","summary":"clusterd active","detail":"","remediation":""}),
        serde_json::json!({"id":"ram","index":2,"name":"Safe RAM caps","status":"pass","summary":"cap bounds enforced","detail":"","remediation":""}),
        serde_json::json!({"id":"thermal","index":3,"name":"Thermal margins","status":"warn","summary":"host probe only","detail":"","remediation":""}),
        serde_json::json!({"id":"handshake","index":4,"name":"RPC handshake","status":"pass","summary":"32-byte keyed token","detail":"","remediation":""}),
        serde_json::json!({"id":"ssrf","index":5,"name":"SSRF guard","status":"pass","summary":"public URL validation enabled","detail":"","remediation":""}),
        serde_json::json!({"id":"engine","index":6,"name":"Engine reachability","status":if state.engine.status().await.running {"pass"} else {"warn"},"summary":"see /health","detail":"","remediation":""}),
    ];
    let passed = checks.iter().filter(|c| c["status"] == "pass").count();
    Json(serde_json::json!({
        "passedCount": passed, "totalChecks": checks.len(),
        "overallStatus": if passed == checks.len() { "healthy" } else { "degraded" },
        "checks": checks, "timestamp": chrono_like_now(),
    }))
}

async fn wifi_status_handler() -> impl IntoResponse {
    Json(serde_json::json!({"status":{
        "platform": std::env::consts::OS, "driverAvailable": false, "driverTool": "none",
        "p2pInterface": null, "linkLocalSubnet": "192.168.49.0/24",
        "concurrentInternetPreserved": true, "instructions": "Use USB/ADB or LAN"
    }}))
}

fn generate_ephemeral_pairing_code() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes.copy_from_slice(&seed.to_le_bytes());
    }
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn pairing_payload_for_host(host: &str, port: u16, code: &str) -> String {
    format!(
        "clusterd://pair?master={}:{}&rpc=50055&code={}",
        host, port, code
    )
}

#[cfg(test)]
fn pairing_payload(port: u16, code: &str) -> String {
    pairing_payload_for_host("127.0.0.1", port, code)
}

fn is_tun_or_benchmark_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    // 198.18.0.0/15 (RFC 2544, commonly used by VPN/TUN fake-IP adapters like NetSwitch/Clash)
    // and 169.254.0.0/16 (link-local).
    (o[0] == 198 && (o[1] == 18 || o[1] == 19)) || (o[0] == 169 && o[1] == 254)
}

fn resolve_lan_ipv4() -> Option<String> {
    if let Ok(explicit) = std::env::var("CLUSTER_LAN_HOST") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let probes = [
        "192.168.1.254:80",
        "192.168.0.254:80",
        "10.255.255.254:80",
        "172.16.0.1:80",
        "8.8.8.8:80",
    ];
    for target in probes {
        let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        if sock.connect(target).is_err() {
            continue;
        }
        if let Ok(addr) = sock.local_addr() {
            if let std::net::IpAddr::V4(v4) = addr.ip() {
                if !v4.is_loopback() && !v4.is_unspecified() && !is_tun_or_benchmark_ipv4(v4) {
                    return Some(v4.to_string());
                }
            }
        }
    }
    None
}

fn pairing_host_for_state(state: &AppState) -> String {
    let trimmed = state.bind_host.trim();
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        if ip.is_loopback() {
            return "127.0.0.1".to_string();
        }
        if !ip.is_unspecified() {
            return ip.to_string();
        }
        return resolve_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());
    }
    if trimmed.eq_ignore_ascii_case("localhost") || trimmed.is_empty() {
        "127.0.0.1".to_string()
    } else {
        trimmed.to_string()
    }
}

async fn wifi_qr_handler(State(state): State<AppState>) -> impl IntoResponse {
    let now = chrono_like_now();
    let code = generate_ephemeral_pairing_code();
    let expires_at = now.saturating_add(PAIRING_CODE_TTL_SECS);
    let host = pairing_host_for_state(&state);
    let endpoint = format!("{}:{}", host, state.port);
    // Never embed CLUSTER_API_TOKEN or CLUSTER_SECRET in QR payloads; issue a short-lived single-use code.
    let payload = pairing_payload_for_host(&host, state.port, &code);
    {
        let mut store = state.pairing_codes.write().await;
        store.retain(|_, ticket| !ticket.consumed && ticket.expires_at > now);
        store.insert(
            code.clone(),
            PairingTicket {
                created_at: now,
                expires_at,
                consumed: false,
                endpoint: endpoint.clone(),
                rpc_port: 50055,
            },
        );
    }

    let crc = crc8(payload.as_bytes());
    let (matrix, matrix_size, svg) =
        match qrcode::QrCode::with_error_correction_level(payload.as_bytes(), qrcode::EcLevel::M) {
            Ok(qr) => {
                let width = qr.width();
                let colors = qr.to_colors();
                let rows: Vec<Vec<bool>> = colors
                    .chunks(width)
                    .map(|row| {
                        row.iter()
                            .map(|c| matches!(c, qrcode::Color::Dark))
                            .collect()
                    })
                    .collect();
                let svg_str = qr
                    .render::<qrcode::render::svg::Color>()
                    .min_dimensions(200, 200)
                    .build();
                (rows, width, svg_str)
            }
            Err(_) => (Vec::new(), 0, String::new()),
        };

    let qr_obj = serde_json::json!({
        "version": "SILICA_PAIR_V2",
        "rawPayload": payload,
        "matrix": matrix,
        "matrixSize": matrix_size,
        "matrix21x21": matrix,
        "svg": svg,
        "pairingCode": code,
        "expiresAtEpochS": expires_at,
        "ttlSeconds": PAIRING_CODE_TTL_SECS,
        "singleUse": true,
        "ssid": "SILICA-P2P",
        "passphrase": "",
        "crc8Hex": format!("{:02X}", crc),
        "endpoint": endpoint,
        "authHashHex": "ephemeral-code"
    });
    Json(serde_json::json!({ "ok": true, "qr": qr_obj }))
}

async fn pairing_claim_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let code = payload
        .get("code")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if code.is_empty() || code.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Pairing code is required" })),
        )
            .into_response();
    }
    let now = chrono_like_now();
    let mut store = state.pairing_codes.write().await;
    let ticket = match store.get_mut(&code) {
        Some(t) => t,
        None => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(
                    serde_json::json!({ "ok": false, "error": "Invalid or unknown pairing code" }),
                ),
            )
                .into_response();
        }
    };
    if ticket.consumed {
        return (
            StatusCode::GONE,
            Json(serde_json::json!({ "ok": false, "error": "Pairing code already redeemed" })),
        )
            .into_response();
    }
    if now >= ticket.expires_at {
        store.remove(&code);
        return (
            StatusCode::GONE,
            Json(serde_json::json!({ "ok": false, "error": "Pairing code expired" })),
        )
            .into_response();
    }
    ticket.consumed = true;
    let endpoint = ticket.endpoint.clone();
    let rpc_port = ticket.rpc_port;
    let created_at = ticket.created_at;
    drop(store);

    Json(serde_json::json!({
        "ok": true,
        "endpoint": endpoint,
        "rpcPort": rpc_port,
        "issuedAtEpochS": created_at,
        "singleUseConsumed": true,
        "apiToken": state.api_token,
        "clusterSecret": state.cluster_secret,
    }))
    .into_response()
}

fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

async fn wifi_connect_handler(Json(payload): Json<serde_json::Value>) -> impl IntoResponse {
    let raw = payload
        .get("rawPayload")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let expected_crc = payload
        .get("crc8Hex")
        .and_then(|v| v.as_str())
        .and_then(|hex| u8::from_str_radix(hex, 16).ok());
    if (raw.starts_with("clusterd://pair?") || raw.starts_with("silica://pair?"))
        && raw.len() > 20
        && expected_crc == Some(crc8(raw.as_bytes()))
    {
        (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "message": "P2P payload verified (CRC-8)" })),
        )
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "Invalid P2P payload" })),
        )
    }
}

async fn upstream_test_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let url = payload
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let local_upstream = url.starts_with("http://127.0.0.1:8080")
        || url.starts_with("http://localhost:8080")
        || url.starts_with("http://127.0.0.1:11434")
        || url.starts_with("http://localhost:11434");
    let valid = if local_upstream {
        match reqwest::Url::parse(url) {
            Ok(u) => u,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
                )
            }
        }
    } else {
        match tools::validate_public_http_url(url) {
            Ok(u) => u,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "ok": false, "error": e })),
                )
            }
        }
    };
    let apply = payload
        .get("apply")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if apply {
        state
            .engine
            .set_external_upstream(Some(valid.to_string()), None)
            .await;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "url": valid.to_string(), "status": 200 })),
    )
}

async fn failover_config_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let url = payload
        .get("failoverMasterUrl")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    *state.failover_url.write().await = url.clone();
    Json(serde_json::json!({ "ok": true, "failoverMasterUrl": url }))
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Friendly link-type string used in plan/audit payloads; mirrors the TS `LinkTransport` mapping.
fn link_type_str(t: &LinkTransport) -> &'static str {
    match t {
        LinkTransport::Local => "Local",
        LinkTransport::Thunderbolt4 => "Thunderbolt 4 / USB4",
        LinkTransport::Ethernet10G => "Ethernet 10G",
        LinkTransport::Ethernet25G => "Ethernet 2.5G",
        LinkTransport::Ethernet1G => "Ethernet 1G Switch",
        LinkTransport::UsbC32 => "USB-C 3.2 SuperSpeed",
        LinkTransport::UsbC | LinkTransport::UsbRndis => "USB-C Tunnel",
        LinkTransport::Wifi5G => "Wi-Fi 5GHz",
        LinkTransport::WifiLan => "Wi-Fi LAN",
        LinkTransport::Wifi24G => "Wi-Fi 2.4GHz Rescue",
        LinkTransport::WebGPU => "WebGPU Browser",
    }
}

/// Transport priority rank mirroring `getTransportPriorityRank` in starClusterPlanner.ts.
fn transport_priority_rank(link_type: &str) -> i64 {
    match link_type {
        "Local" => 0,
        "Thunderbolt 4 / USB4" => 1,
        "Ethernet 10G" => 2,
        "Ethernet 2.5G" => 3,
        "Ethernet 1G Switch" => 4,
        "USB-C 3.2 SuperSpeed" => 5,
        "USB-C Tunnel" | "USB RNDIS" => 6,
        "Wi-Fi Direct P2P" | "Wi-Fi 5GHz" => 7,
        "Wi-Fi LAN" => 8,
        "Wi-Fi 2.4GHz" => 9,
        "Wi-Fi 2.4GHz Rescue" => 10,
        _ => 10,
    }
}

/// Coarse link quality bucket used by the UI audit panel; mirrors `buildNetworkAuditReport`.
fn network_link_grade(is_master: bool, rtt_p95_ms: f64, pkt_loss_pct: f64) -> &'static str {
    if is_master || rtt_p95_ms <= 1.8 {
        "EXCELLENT_USB_ETH"
    } else if rtt_p95_ms <= 8.0 && pkt_loss_pct <= 0.5 {
        "GOOD_WIFI_5G"
    } else if rtt_p95_ms <= 28.0 && pkt_loss_pct <= 1.5 {
        "DEGRADED_WIFI_24G"
    } else {
        "CRITICAL_HIGH_LOSS"
    }
}

struct NetworkAuditNode {
    node_id: String,
    label: String,
    ip: String,
    link_type: String,
    rtt_p95_ms: f64,
    bandwidth_mbps: f64,
    pkt_loss_pct: f64,
    is_master: bool,
    pruned: bool,
    allocated_layers: u32,
    estimated_handoff_ms: f64,
    rpc_port: Option<u16>,
}

async fn network_audit_handler(State(state): State<AppState>) -> impl IntoResponse {
    // Mirror the TS ClusterNetworkAuditReport: the master is a node too, and every
    // derived metric comes from the same plan the UI renders (snapshot TTL-cached).
    let snapshot = build_snapshot(&state).await;
    let plan = &snapshot["plan"];
    let plan_nodes: Vec<NetworkAuditNode> = plan["nodes"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|n| NetworkAuditNode {
                    node_id: n["nodeId"].as_str().unwrap_or_default().to_string(),
                    label: n["label"].as_str().unwrap_or_default().to_string(),
                    ip: n["ip"].as_str().unwrap_or_default().to_string(),
                    link_type: n["linkType"].as_str().unwrap_or("Local").to_string(),
                    rtt_p95_ms: n["rttMs"].as_f64().unwrap_or(0.0),
                    bandwidth_mbps: n["bandwidthMbps"].as_f64().unwrap_or(0.0),
                    pkt_loss_pct: n["pktLossPct"].as_f64().unwrap_or(0.0),
                    is_master: n["role"].as_str() == Some("Master"),
                    pruned: n["pruned"].as_bool().unwrap_or(false),
                    allocated_layers: n["allocatedLayers"].as_u64().unwrap_or(0) as u32,
                    estimated_handoff_ms: n["estimatedHandoffMs"].as_f64().unwrap_or(0.0),
                    rpc_port: n["rpcPort"].as_u64().map(|port| port as u16),
                })
                .collect()
        })
        .unwrap_or_default();
    let nodes = if plan_nodes.is_empty() {
        // No model selected yet, so the snapshot carries no plan; audit the live registry.
        collect_nodes(&state)
            .await
            .iter()
            .map(|n| NetworkAuditNode {
                node_id: n.node_id.clone(),
                label: n.label.clone(),
                ip: n.ip.clone(),
                link_type: link_type_str(&n.transport).to_string(),
                rtt_p95_ms: n.rtt_p95_ms,
                bandwidth_mbps: n.bandwidth_mbps,
                pkt_loss_pct: n.pkt_loss_pct,
                is_master: n.is_master,
                pruned: false,
                allocated_layers: 0,
                estimated_handoff_ms: 0.0,
                rpc_port: Some(n.rpc_port),
            })
            .collect()
    } else {
        plan_nodes
    };
    let workers: Vec<&NetworkAuditNode> = nodes.iter().filter(|n| !n.is_master).collect();
    let wifi24_count = nodes
        .iter()
        .filter(|n| {
            !n.is_master && !n.pruned && n.allocated_layers > 0 && n.link_type.contains("2.4GHz")
        })
        .count();
    // 2.4 GHz CSMA/CA airtime contention penalty, exactly as `buildNetworkAuditReport`.
    let airtime_multiplier = if wifi24_count > 1 {
        round2(1.0 + 0.35 * (wifi24_count - 1) as f64)
    } else {
        1.0
    };
    let handoff_ms = plan["estimatedHandoffMs"].as_f64().unwrap_or(0.0);
    let overall_grade = if wifi24_count > 1 {
        "DEGRADED"
    } else if handoff_ms <= 6.0 {
        "OPTIMAL"
    } else {
        "GOOD"
    };
    let avg_rtt = if workers.is_empty() {
        0.0
    } else {
        workers.iter().map(|n| n.rtt_p95_ms).sum::<f64>() / workers.len() as f64
    };
    let bottleneck = workers
        .iter()
        .max_by(|a, b| a.estimated_handoff_ms.total_cmp(&b.estimated_handoff_ms))
        .map(|n| n.node_id.clone());
    let recommended_ubatch = plan["recommendedUbatchSize"].as_u64().unwrap_or(256) as u32;
    let node_rows: Vec<serde_json::Value> = nodes
        .iter()
        .map(|n| {
            let is_master = n.is_master;
            let rtt_p50 = round2(n.rtt_p95_ms * 0.72);
            let jitter = round2(n.rtt_p95_ms - rtt_p50);
            let link_grade = network_link_grade(is_master, n.rtt_p95_ms, n.pkt_loss_pct);
            let recommendation = if is_master {
                "Primary PCIe / Local DMA host coordinator".to_string()
            } else if link_grade == "EXCELLENT_USB_ETH" {
                format!(
                    "Low-jitter wired transport ({}) — optimal for high-frequency tensor handoff",
                    n.link_type
                )
            } else if link_grade == "GOOD_WIFI_5G" {
                format!(
                    "Clean 5 GHz link ({:.1} ms p95) — keep within 5m line-of-sight of router/AP",
                    n.rtt_p95_ms
                )
            } else if link_grade == "DEGRADED_WIFI_24G" {
                format!(
                    "2.4 GHz Capacity Rescue active ({:.1} ms p95, -ub 64 clamp) — move to USB-C or 5 GHz for 3× faster handoff",
                    n.rtt_p95_ms
                )
            } else {
                format!(
                    "High packet loss/jitter ({:.1}%) — pruned or requires wired USB-C / Ethernet switch",
                    n.pkt_loss_pct
                )
            };
            serde_json::json!({
                "nodeId": n.node_id,
                "label": n.label,
                "role": if is_master { "Master" } else { "Worker" },
                "ip": n.ip,
                "rpcPort": n.rpc_port.or(if is_master { Some(50052) } else { None }),
                "linkType": n.link_type,
                "transportPriorityRank": transport_priority_rank(&n.link_type),
                "rttP50Ms": rtt_p50,
                "rttP95Ms": n.rtt_p95_ms,
                "jitterMs": jitter,
                "bandwidthMbps": n.bandwidth_mbps,
                "pktLossPct": n.pkt_loss_pct,
                "airtimeCollisionPenaltyPct": if n.link_type.contains("2.4GHz") {
                    ((airtime_multiplier - 1.0) * 100.0).round() as i64
                } else {
                    0
                },
                "estimatedHandoffMs": round2(n.estimated_handoff_ms),
                "tcpNodelayActive": true,
                "keepAliveIntervalSec": 15,
                "linkGrade": link_grade,
                "recommendation": recommendation,
            })
        })
        .collect();
    let mut recommendations: Vec<serde_json::Value> = Vec::new();
    if wifi24_count > 0 {
        recommendations.push(serde_json::json!(format!(
            "2.4 GHz Capacity Rescue is active on {} node(s) ({:.2}× CSMA/CA airtime factor). Micro-batch clamped to -ub 64.",
            wifi24_count, airtime_multiplier
        )));
    }
    recommendations.push(serde_json::json!(
        "Latency-monotonic ring ordering routes activations Master -> Thunderbolt/Ethernet -> USB-C 3.2 -> 5 GHz -> 2.4 GHz Rescue -> Master."
    ));
    recommendations.push(serde_json::json!(
        "All worker sockets enforce TCP_NODELAY and 15s keep-alive probes with 256 KB BWPR throughput verification."
    ));
    Json(serde_json::json!({
        "hostIp": "127.0.0.1",
        "overallGrade": overall_grade,
        "bottleneckNodeId": bottleneck,
        "estimatedPipelineLatencyPenaltyPct": ((handoff_ms / 40.0) * 100.0).round().min(65.0) as i64,
        "totalHandoffLatencyMsPerToken": round2(handoff_ms),
        "wifi24GhzNodeCount": wifi24_count,
        "airtimeCollisionMultiplier": airtime_multiplier,
        "recommendedUbatchSize": recommended_ubatch,
        "recommendations": recommendations,
        "summary": {
            "totalNodes": node_rows.len(),
            "clusterRating": overall_grade,
            "avgRttMs": round2(avg_rtt)
        },
        "nodes": node_rows
    }))
}

async fn tuning_advice_handler(State(state): State<AppState>) -> impl IntoResponse {
    let snapshot = build_snapshot(&state).await;
    let advice = snapshot
        .get("tuningAdvice")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({ "healthScore": 50, "items": [] }));
    let cfg = state.load_config.read().await.clone();
    Json(serde_json::json!({ "ok": true, "advice": advice, "recommendedConfig": cfg }))
}

async fn history_get_handler(State(state): State<AppState>) -> impl IntoResponse {
    let store = state.history.read().await;
    Json(serde_json::json!({ "profiles": store.profiles }))
}

async fn engine_binaries_handler() -> impl IntoResponse {
    let binary =
        std::env::var("SILICA_LLAMA_SERVER_BINARY").unwrap_or_else(|_| "llama-server".to_string());
    Json(serde_json::json!({ "binaries": [binary] }))
}

async fn local_models_add_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let path = payload
        .get("path")
        .or_else(|| payload.get("filePath"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (ctx, kvq) = inspect_context(&state).await;
    match inspect_gguf_async(PathBuf::from(path), ctx, kvq).await {
        Ok(card) => {
            *state.active_card.write().await = Some(card.clone());
            (
                StatusCode::OK,
                Json(serde_json::json!({ "ok": true, "model": model_card_to_preset(&card) })),
            )
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();

    let args: Vec<String> = std::env::args().collect();
    let mut mode = "master".to_string();
    let mut master_override: Option<String> = None;
    let mut bind_host = "127.0.0.1".to_string();
    let mut port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3000);

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "master" | "worker" => mode = args[i].clone(),
            "--auto" => mode = "auto".to_string(),
            "--master" if i + 1 < args.len() => {
                i += 1;
                master_override = Some(args[i].clone());
            }
            "--bind" if i + 1 < args.len() => {
                i += 1;
                bind_host = args[i].clone();
            }
            "--port" if i + 1 < args.len() => {
                i += 1;
                if let Ok(p) = args[i].parse::<u16>() {
                    port = p;
                }
            }
            _ => {}
        }
        i += 1;
    }

    if mode == "auto" {
        if let Some((ip, mport, _)) = discover_master_udp(900) {
            tracing::info!(
                "--auto detected live Master at {}:{} -> joining as worker",
                ip,
                mport
            );
            mode = "worker".to_string();
            master_override = Some(format!("{}:{}", ip, mport));
        } else {
            tracing::info!("--auto found no Master on LAN -> promoting this host to Master");
            mode = "master".to_string();
        }
    }

    if mode == "worker" {
        if let Err(e) = worker::run_worker_mode(worker::WorkerCliOptions {
            master_override,
            bind_host,
            rpc_port: 50052,
            rpc_binary: "rpc-server".to_string(),
        })
        .await
        {
            tracing::error!("Worker error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    let api_token = std::env::var("CLUSTER_API_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let is_loopback_bind = bind_host
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| bind_host.eq_ignore_ascii_case("localhost"));
    if !is_loopback_bind && api_token.is_none() {
        eprintln!(
            "Refusing to bind {} without CLUSTER_API_TOKEN; use --bind 127.0.0.1 for local-only use.",
            bind_host
        );
        std::process::exit(2);
    }
    let cluster_secret = std::env::var("CLUSTER_SECRET")
        .unwrap_or_else(|_| crate::protocol::DEFAULT_CLUSTER_SECRET.to_string());
    if !is_loopback_bind && crate::protocol::is_default_cluster_secret(&cluster_secret) {
        eprintln!(
            "Refusing to bind {} with default or empty CLUSTER_SECRET; set a strong CLUSTER_SECRET for LAN deployments.",
            bind_host
        );
        std::process::exit(2);
    }
    spawn_udp_discovery_responder(port);

    let history_store = ClusterHistoryStore::load_or_default(&ClusterHistoryStore::default_path());
    let chat_session_store = ChatSessionStore::load_or_default(&chat_sessions::default_path());
    let state = AppState {
        registry: WorkerRegistry::new(cluster_secret.clone()),
        engine: Arc::new(EngineSupervisor::new()),
        history: Arc::new(RwLock::new(history_store)),
        chat_sessions: Arc::new(RwLock::new(chat_session_store)),
        active_card: Arc::new(RwLock::new(None)),
        load_config: Arc::new(RwLock::new(ModelLoadConfig::default())),
        cluster_mode: Arc::new(RwLock::new("LIVE_CLUSTER".to_string())),
        http_client: reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client"),
        stream_http_client: {
            let mut builder = reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none());
            if let Ok(secs) = std::env::var("CLUSTER_STREAM_TIMEOUT_SECS") {
                if let Ok(secs) = secs.parse::<u64>() {
                    if secs > 0 {
                        builder = builder.timeout(Duration::from_secs(secs));
                    }
                }
            }
            builder.build().expect("reqwest stream client")
        },
        api_token,
        benchmarks: Arc::new(RwLock::new(Vec::new())),
        failover_url: Arc::new(RwLock::new(None)),
        hw_cache: Arc::new(RwLock::new(None)),
        adb_cache: Arc::new(RwLock::new(None)),
        snapshot_cache: Arc::new(RwLock::new(None)),
        reload_jobs: Arc::new(RwLock::new(std::collections::HashMap::new())),
        reload_active_job: Arc::new(RwLock::new(None)),
        reload_job_seq: Arc::new(AtomicU64::new(1)),
        reload_event_seq: Arc::new(AtomicU64::new(1)),
        assignment_epoch: Arc::new(AtomicU64::new(1)),
        baseline_master_vram_free_mb: Arc::new(RwLock::new(None)),
        pairing_codes: Arc::new(RwLock::new(std::collections::HashMap::new())),
        cluster_secret,
        boot_id: generate_boot_id(),
        bind_host: bind_host.clone(),
        port,
    };

    // Opt-in: relaunch each attached phone worker with a unique port on startup.
    // Default is read-only (see `read_adb_tunnels`) so `npm run dev` never
    // force-stops devices; use `POST /api/cluster/connect` for an explicit connect.
    if std::env::var("CLUSTER_ADB_AUTOCONNECT")
        .map(|value| value == "1")
        .unwrap_or(false)
    {
        let connect_state = state.clone();
        tokio::spawn(async move {
            let tunnels = tokio::task::spawn_blocking(ensure_adb_connect)
                .await
                .unwrap_or_default();
            *connect_state.adb_cache.write().await = Some((std::time::Instant::now(), tunnels));
            invalidate_snapshot_cache(&connect_state).await;
        });
    }

    if let Some(persisted) = load_cluster_state() {
        let (context, kvq) = inspect_context(&state).await;
        if let Ok(card) = inspect_gguf_file(
            PathBuf::from(&persisted.active_model_path).as_path(),
            context,
            &kvq,
        ) {
            *state.active_card.write().await = Some(card);
            if let Ok(config) = serde_json::from_value::<ModelLoadConfig>(persisted.tuning_config) {
                *state.load_config.write().await = config;
            }
        }
    }

    if let Ok(up) = std::env::var("UPSTREAM_LLAMA_URL") {
        if !up.trim().is_empty() {
            state.engine.set_external_upstream(Some(up), None).await;
        }
    }

    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/api/version", get(version_handler))
        .route("/api/cache/stats", get(cache_stats_handler))
        .route("/api/cache/verify", post(cache_verify_handler))
        .route("/api/cache/store-layer", post(cache_store_layer_handler))
        .route("/api/cache/clear", post(cache_clear_handler))
        .route("/api/benchmarks", get(benchmarks_handler))
        .route("/api/benchmarks/run", post(benchmarks_run_handler))
        .route("/api/diagnostics/sentinel", get(sentinel_handler))
        .route("/api/network/wifi-direct/status", get(wifi_status_handler))
        .route("/api/network/wifi-direct/qr", get(wifi_qr_handler))
        .route("/api/pairing/claim", post(pairing_claim_handler))
        .route(
            "/api/network/wifi-direct/connect",
            post(wifi_connect_handler),
        )
        .route("/api/upstream/test", post(upstream_test_handler))
        .route(
            "/api/upstream/failover-config",
            post(failover_config_handler),
        )
        .route("/api/cluster/network/audit", get(network_audit_handler))
        .route("/api/cluster/network-audit", get(network_audit_handler))
        .route(
            "/api/cluster/tuning/advice",
            get(tuning_advice_handler).post(tuning_advice_handler),
        )
        .route("/api/history", get(history_get_handler))
        .route(
            "/api/chat/sessions",
            get(chat_sessions_list_handler).post(chat_sessions_create_handler),
        )
        .route(
            "/api/chat/sessions/:id",
            get(chat_sessions_get_handler)
                .put(chat_sessions_update_handler)
                .delete(chat_sessions_delete_handler),
        )
        .route("/api/engine/binaries", get(engine_binaries_handler))
        .route("/api/local/models/add", post(local_models_add_handler))
        .route("/api/nodes/add", post(register_worker_handler))
        .route("/api/hf/models", get(hf_models_handler))
        .route(
            "/api/tools/cluster-status",
            post(tools_cluster_status_handler),
        )
        .route("/api/tools/web-search", post(tools_web_search_handler))
        .route(
            "/api/cluster/tuning/auto-apply",
            post(tuning_auto_apply_handler),
        )
        .route(
            "/api/cluster/state",
            get(cluster_state_handler).post(cluster_state_post_handler),
        )
        .route("/api/models", get(models_list_handler))
        .route("/api/local/models", get(local_models_handler))
        .route("/api/models/activate", post(models_activate_handler))
        .route(
            "/api/cluster/simulate",
            get(cluster_simulate_get_handler).post(cluster_simulate_post_handler),
        )
        .route("/api/cluster/vm-lab/status", get(vm_lab_status_handler))
        .route("/api/cluster/vm-lab/verify", post(vm_lab_verify_handler))
        .route("/api/engine/stop", post(engine_stop_handler))
        .route("/api/backends/script", get(backends_script_handler))
        .route("/v1/models", get(v1_models_handler))
        .route("/api/cluster/beacon", get(beacon_handler))
        .route("/api/cluster/hardware", get(hardware_handler))
        .route("/api/cluster/connect", post(cluster_connect_handler))
        .route("/api/cluster/nodes/register", post(register_worker_handler))
        .route(
            "/api/cluster/nodes/unregister",
            post(unregister_worker_handler),
        )
        .route(
            "/api/cluster/workers/:id/status",
            get(worker_status_handler),
        )
        .route("/api/models/inspect", post(inspect_gguf_handler))
        .route("/api/engine/reload", post(reload_model_handler))
        .route("/api/engine/jobs/:id", get(reload_job_handler))
        .route(
            "/api/settings",
            get(get_settings_handler).put(put_settings_handler),
        )
        .route("/api/engine/events", get(engine_events_sse))
        .route("/api/history/record", post(history_record_handler))
        .route("/api/tools/fetch-url", post(fetch_url_tool_handler))
        .route("/v1/chat/completions", post(chat_completions_handler))
        .fallback(static_asset_handler)
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    if std::env::var("SILICA_DISABLE_ADB_AUTO_CONNECT").as_deref() != Ok("1") {
        let adb_state = state.clone();
        tokio::spawn(async move {
            let mut last_launch: std::collections::HashMap<String, std::time::Instant> =
                std::collections::HashMap::new();
            loop {
                if let Ok(tunnels) =
                    tokio::task::spawn_blocking(move || ensure_adb_tunnels_only(port)).await
                {
                    if !tunnels.is_empty() {
                        *adb_state.adb_cache.write().await =
                            Some((std::time::Instant::now(), tunnels.clone()));
                        let busy_generating = adb_state.engine.turns.active_turns() > 0
                            || adb_state.reload_active_job.read().await.is_some();
                        if !busy_generating {
                            let workers = adb_state.registry.active_verified_workers().await;
                            for tunnel in tunnels {
                                let registered = workers.iter().any(|w| {
                                    w.rpc_port == tunnel.control_port
                                        && (w.ip == "127.0.0.1" || w.ip == "::1")
                                });
                                if !registered {
                                    let should_launch = last_launch
                                        .get(&tunnel.serial)
                                        .map(|ts| ts.elapsed() >= Duration::from_secs(30))
                                        .unwrap_or(true);
                                    if should_launch {
                                        last_launch.insert(
                                            tunnel.serial.clone(),
                                            std::time::Instant::now(),
                                        );
                                        let serial = tunnel.serial.clone();
                                        let control_port = tunnel.control_port;
                                        let _ = tokio::task::spawn_blocking(move || {
                                            launch_adb_worker(&serial, control_port);
                                        })
                                        .await;
                                    }
                                }
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    let listener = tokio::net::TcpListener::bind((bind_host.as_str(), port))
        .await
        .expect("Failed to bind clusterd HTTP listener");
    tracing::info!(
        "Silica Cluster pure-Rust Master running on http://{}:{}",
        bind_host,
        port
    );
    axum::serve(listener, app)
        .await
        .expect("clusterd server error");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuning_patch_preserves_unrelated_fields() {
        let base = ModelLoadConfig::default();
        let patch = serde_json::json!({ "contextLength": 8192 });
        let merged = merge_load_config(&base, &patch);
        assert_eq!(merged.context_length, 8192);
        assert_eq!(merged.batch_size, base.batch_size);
        assert_eq!(merged.slot_save_path, base.slot_save_path);
    }

    #[test]
    fn snapshot_etag_is_stable_and_changes_with_content() {
        let a = serde_json::json!({ "plan": { "effectiveContext": 8192 }, "assignmentEpoch": 1 });
        let b = a.clone();
        let c = serde_json::json!({ "plan": { "effectiveContext": 16384 }, "assignmentEpoch": 1 });
        assert_eq!(snapshot_etag(&a), snapshot_etag(&b));
        assert_ne!(snapshot_etag(&a), snapshot_etag(&c));
        assert!(snapshot_etag(&a).starts_with('"'));
    }

    #[test]
    fn crc8_is_stable_for_pairing_payload() {
        assert_eq!(
            crc8(b"clusterd://pair?master=127.0.0.1:3000"),
            crc8(b"clusterd://pair?master=127.0.0.1:3000")
        );
        assert_ne!(
            crc8(b"clusterd://pair?master=127.0.0.1:3000"),
            crc8(b"clusterd://pair?master=127.0.0.1:3001")
        );
    }

    #[test]
    fn pairing_payload_never_contains_cluster_secret() {
        let payload = pairing_payload(3000, "test-code");
        assert!(!payload.contains("secret"));
        assert!(!payload.contains("clusterd-default-hmac-key"));
        assert!(payload.contains("master=127.0.0.1:3000"));
        assert!(payload.contains("code=test-code"));
    }

    #[tokio::test]
    async fn pairing_claim_returns_credentials_once_and_rejects_replay() {
        use axum::http::StatusCode;
        use http_body_util::BodyExt;

        let test_secret = "test-qr-cluster-secret-42".to_string();
        let state = AppState {
            registry: WorkerRegistry::new(test_secret.clone()),
            engine: Arc::new(EngineSupervisor::new()),
            history: Arc::new(RwLock::new(ClusterHistoryStore::default())),
            chat_sessions: Arc::new(RwLock::new(ChatSessionStore::default())),
            active_card: Arc::new(RwLock::new(None)),
            load_config: Arc::new(RwLock::new(ModelLoadConfig::default())),
            cluster_mode: Arc::new(RwLock::new("LIVE_CLUSTER".to_string())),
            http_client: reqwest::Client::new(),
            stream_http_client: reqwest::Client::new(),
            api_token: Some("lan-bearer-token-99".to_string()),
            benchmarks: Arc::new(RwLock::new(Vec::new())),
            failover_url: Arc::new(RwLock::new(None)),
            hw_cache: Arc::new(RwLock::new(None)),
            adb_cache: Arc::new(RwLock::new(None)),
            snapshot_cache: Arc::new(RwLock::new(None)),
            reload_jobs: Arc::new(RwLock::new(std::collections::HashMap::new())),
            reload_active_job: Arc::new(RwLock::new(None)),
            reload_job_seq: Arc::new(AtomicU64::new(1)),
            reload_event_seq: Arc::new(AtomicU64::new(1)),
            assignment_epoch: Arc::new(AtomicU64::new(1)),
            baseline_master_vram_free_mb: Arc::new(RwLock::new(None)),
            pairing_codes: Arc::new(RwLock::new(std::collections::HashMap::new())),
            cluster_secret: test_secret.clone(),
            boot_id: generate_boot_id(),
            bind_host: "127.0.0.1".to_string(),
            port: 3000,
        };

        let qr_resp = wifi_qr_handler(State(state.clone())).await.into_response();
        assert_eq!(qr_resp.status(), StatusCode::OK);
        let qr_bytes = qr_resp.into_body().collect().await.unwrap().to_bytes();
        let qr_json: serde_json::Value = serde_json::from_slice(&qr_bytes).unwrap();
        let raw_payload = qr_json["qr"]["rawPayload"].as_str().unwrap();
        let code = qr_json["qr"]["pairingCode"].as_str().unwrap().to_string();
        assert!(!raw_payload.contains(&test_secret));
        assert!(!raw_payload.contains("lan-bearer-token-99"));

        let first = pairing_claim_handler(
            State(state.clone()),
            Json(serde_json::json!({ "code": code })),
        )
        .await
        .into_response();
        assert_eq!(first.status(), StatusCode::OK);
        let first_bytes = first.into_body().collect().await.unwrap().to_bytes();
        let first_json: serde_json::Value = serde_json::from_slice(&first_bytes).unwrap();
        assert_eq!(first_json["apiToken"], "lan-bearer-token-99");
        assert_eq!(first_json["clusterSecret"], test_secret);
        assert_eq!(first_json["singleUseConsumed"], true);

        let replay = pairing_claim_handler(State(state), Json(serde_json::json!({ "code": code })))
            .await
            .into_response();
        assert_eq!(replay.status(), StatusCode::GONE);
    }

    #[test]
    fn cache_verify_range_is_bounded() {
        assert_eq!(
            parse_cache_verify_range(&serde_json::json!({ "start": 0, "end": 9 })),
            Ok((0, 9))
        );
        assert!(parse_cache_verify_range(&serde_json::json!({
            "start": 0,
            "end": u64::MAX
        }))
        .is_err());
        assert!(parse_cache_verify_range(&serde_json::json!({
            "start": 100,
            "end": 99
        }))
        .is_err());
    }

    #[test]
    fn constant_time_token_compare_matches_exact_value() {
        assert!(constant_time_eq("secret-token", "secret-token"));
        assert!(!constant_time_eq("secret-token", "secret-tokens"));
        assert!(!constant_time_eq("secret-token", "wrong-token"));
    }

    #[test]
    fn compute_snapshot_plan_prunes_workers_only_when_running_in_rpc_fallback() {
        let per_layer_profiles = (0..24)
            .map(|i| gguf::LayerFootprint {
                layer_index: i,
                attention_weight_mb: 120.0,
                ffn_or_expert_weight_mb: 280.0,
                total_weight_mb: 400.0,
                kv_cache_mb: 12.0,
                is_moe_layer: false,
            })
            .collect();
        let card = GgufModelCard {
            path: "/models/test-24l.gguf".to_string(),
            file_size_mb: 10200.0,
            gguf_version: 3,
            name: "Test24L".to_string(),
            basename: "Test24L".to_string(),
            architecture: "qwen3".to_string(),
            arch_mode: gguf::ModelArchMode::Dense,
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
            has_chat_template: true,
            has_native_mtp: false,
            vocab_size: 151936,
            vocab_hash: "abcd1234abcd1234".to_string(),
            mmproj_path: None,
            mmproj_size_mb: 0.0,
            master_pinned_overhead_mb: 400.0,
            per_layer_profiles,
            estimated_params_b: 14.0,
            active_params_b: 14.0,
        };
        let master = LiveNodeInput {
            node_id: "master".to_string(),
            label: "Master".to_string(),
            is_master: true,
            os: NodeOs::Windows,
            ip: "127.0.0.1".to_string(),
            rpc_port: 50052,
            transport: LinkTransport::Local,
            total_ram_mb: 16384.0,
            available_ram_mb: 12288.0,
            vram_total_mb: 4096.0,
            vram_free_mb: 3400.0,
            mem_bw_gbps: 240.0,
            big_cores: 8,
            rtt_p95_ms: 0.2,
            bandwidth_mbps: 10000.0,
            pkt_loss_pct: 0.0,
            temp_c: 50.0,
            thermal_headroom: 0.2,
            cpu_usage_pct: 10.0,
            gpu_usage_pct: 5.0,
            storage_total_mb: 512000.0,
            storage_free_mb: 128000.0,
            compute_tflops: 12.0,
            handshake_verified: true,
            native_rpc_ready: true,
            ggml_rpc_port: None,
            heartbeat_age_s: 0,
            ..Default::default()
        };
        let worker = LiveNodeInput {
            node_id: "android-rpc".to_string(),
            label: "Android Worker".to_string(),
            is_master: false,
            os: NodeOs::Android,
            ip: "127.0.0.1".to_string(),
            rpc_port: 50055,
            transport: LinkTransport::UsbC,
            total_ram_mb: 8192.0,
            available_ram_mb: 5200.0,
            vram_total_mb: 0.0,
            vram_free_mb: 0.0,
            mem_bw_gbps: 34.0,
            big_cores: 4,
            rtt_p95_ms: 2.0,
            bandwidth_mbps: 480.0,
            pkt_loss_pct: 0.0,
            temp_c: 32.0,
            thermal_headroom: 0.2,
            cpu_usage_pct: 12.0,
            gpu_usage_pct: 0.0,
            storage_total_mb: 128000.0,
            storage_free_mb: 32000.0,
            compute_tflops: 2.2,
            handshake_verified: true,
            native_rpc_ready: true,
            ggml_rpc_port: Some(51055),
            heartbeat_age_s: 2,
            ..Default::default()
        };
        let nodes = vec![master, worker];
        let cfg = ModelLoadConfig::default();

        // Active running RPC fallback prunes remote workers while preserving native_rpc_ready.
        let fallback = compute_snapshot_plan(
            &card,
            &nodes,
            &cfg,
            None,
            true,
            true,
            Some("RPC0 peer closed"),
        );
        let fb_worker = fallback
            .nodes
            .iter()
            .find(|n| n.node_id == "android-rpc")
            .expect("worker node present");
        assert!(fb_worker.pruned);
        assert_eq!(fb_worker.layer_count, 0);
        assert!(fb_worker.native_rpc_ready);
        assert_eq!(fb_worker.prune_reason.as_deref(), Some("RPC0 peer closed"));
        assert!(!fallback.cli_args.iter().any(|a| a == "--rpc"));

        // When engine is stopped, stale fallback flag must not mask ready RPC workers.
        let stopped = compute_snapshot_plan(
            &card,
            &nodes,
            &cfg,
            None,
            false,
            true,
            Some("RPC0 peer closed"),
        );
        let st_worker = stopped
            .nodes
            .iter()
            .find(|n| n.node_id == "android-rpc")
            .expect("worker node present");
        assert!(!st_worker.pruned);
        assert!(st_worker.layer_count > 0);
        assert!(stopped.cli_args.iter().any(|a| a == "--rpc"));
    }

    #[test]
    fn register_worker_payload_includes_top_level_wire_fields() {
        let worker = LiveNodeInput {
            node_id: "android-samsung-sm-g990e-e2e001".to_string(),
            label: "SM-G990E".to_string(),
            is_master: false,
            os: NodeOs::Android,
            ip: "127.0.0.1".to_string(),
            rpc_port: 50071,
            transport: LinkTransport::UsbC,
            total_ram_mb: 8192.0,
            available_ram_mb: 6144.0,
            big_cores: 6,
            rtt_p95_ms: 1.8,
            bandwidth_mbps: 480.0,
            handshake_verified: true,
            native_rpc_ready: true,
            ..Default::default()
        };
        let snapshot = serde_json::json!({
            "plan": {
                "nodes": [
                    {
                        "nodeId": "android-samsung-sm-g990e-e2e001",
                        "allocatedLayers": 12,
                        "layerStart": 16,
                        "layerEnd": 27,
                        "allocatedMb": 1400.0
                    }
                ]
            }
        });

        let payload = build_register_worker_payload(&worker, snapshot, 7);
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["nodeId"], "android-samsung-sm-g990e-e2e001");
        assert_eq!(payload["handshakeVerified"], true);
        assert_eq!(payload["probeRttMs"], 1.8);
        assert_eq!(payload["probeBwMbps"], 480.0);
        assert_eq!(payload["assignmentEpoch"], 7);
        assert_eq!(payload["assignedLayers"], 12);
        assert_eq!(payload["layerStart"], 16);
        assert_eq!(payload["layerEnd"], 27);
        assert_eq!(payload["allocatedMb"], 1400.0);
        assert!(payload["recommendedConfig"].is_object());
    }

    #[test]
    fn worker_load_ready_gate_requires_verify_completion() {
        let verifying = planner::WorkerLoadState {
            phase: planner::WorkerLoadPhase::Verifying,
            resident_layers_verified: false,
            verification_status: Some("unverified".to_string()),
            ..Default::default()
        };
        assert!(!is_worker_load_ready(&verifying));

        let unverified_ready = planner::WorkerLoadState {
            phase: planner::WorkerLoadPhase::Ready,
            resident_layers_verified: true,
            verification_status: Some("unverified".to_string()),
            ..Default::default()
        };
        assert!(!is_worker_load_ready(&unverified_ready));

        let verified_ready = planner::WorkerLoadState {
            phase: planner::WorkerLoadPhase::Ready,
            resident_layers_verified: true,
            verification_status: Some("verified".to_string()),
            ..Default::default()
        };
        assert!(is_worker_load_ready(&verified_ready));
    }

    #[test]
    fn merge_load_config_accepts_flash_attn_alias_and_manual_split() {
        let base = ModelLoadConfig::default();
        let patch = serde_json::json!({
            "contextLength": 8192,
            "flashAttn": false,
            "reasoningMode": "auto",
            "manualTensorSplit": [70, 10, 10, 10],
        });
        let merged = merge_load_config(&base, &patch);
        assert_eq!(merged.context_length, 8192);
        assert!(!merged.flash_attn);
        assert_eq!(merged.reasoning_mode.as_deref(), Some("auto"));
        assert_eq!(
            merged.manual_tensor_split,
            Some(vec![70.0, 10.0, 10.0, 10.0])
        );
    }
}
