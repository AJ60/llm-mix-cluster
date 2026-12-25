use crate::discovery::{ensure_adb_connect_on_port, WorkerRegisterRequest};
use crate::dto::*;
use crate::memory_policy;
use crate::metrics::{worker_registrations_total_inc, workers_total_set};
use crate::planner::{self, LiveNodeInput, NodeOs};
use crate::routes::engine::execute_transactional_reload;
use crate::routes::ops::{default_simulation_config, iso8601_now};
use crate::state::*;
use crate::tools;
use crate::tuning_advisor;
use axum::{
    body::Body,
    extract::{Extension, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::sync::atomic::Ordering;
use std::time::Duration;

pub async fn health_handler(State(state): State<AppState>) -> impl IntoResponse {
    let eng = state.engine.status().await;
    let (workers, total_registered) = state.registry.active_verified_workers_and_total().await;
    let mut degraded_reasons: Vec<String> = Vec::new();
    if !eng.running {
        degraded_reasons.push("engine not running".to_string());
    }
    if eng.draining {
        degraded_reasons.push("engine draining".to_string());
    }
    if total_registered > 0 && workers.is_empty() {
        degraded_reasons.push("no verified workers".to_string());
    }
    // `status: "ok"` means the HTTP handler responds (process is up).
    // `ready` reflects whether the master can serve distributed requests.
    let ready = eng.running && !eng.draining;
    Json(serde_json::json!({
        "ok": true,
        "status": "ok",
        "ready": ready,
        "service": "Silica Cluster",
        "version": env!("CARGO_PKG_VERSION"),
        "runtime": "rust-clusterd",
        "rpcProtocolVersion": 11,
        "bootId": state.boot_id,
        "timestamp": iso8601_now(),
        "engineRunning": eng.running,
        "draining": eng.draining,
        "activeTurns": eng.active_turns,
        "verifiedWorkers": workers.len(),
        "degradedReasons": degraded_reasons,
    }))
}

pub async fn beacon_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "service": "Silica-Cluster-Master",
        "port": state.port,
        "masterPort": state.port,
        "rpcPort": 50052,
        // Honest protocol advertisement: the master speaks the v11 HMAC handshake
        // (and nothing else). The legacy value 9 was never consumed by any worker
        // (Android parses only masterPort/port) and misadvertised the wire version.
        "protocolVersion": crate::protocol::HANDSHAKE_VERSION_V11,
        "handshakeVersion": crate::protocol::HANDSHAKE_VERSION_V11,
        "authRequired": state.api_token.is_some(),
    }))
}

pub async fn cluster_connect_handler(State(state): State<AppState>) -> impl IntoResponse {
    let port = state.port;
    let secret = state.cluster_secret.clone();
    let tunnels = match tokio::task::spawn_blocking(move || {
        ensure_adb_connect_on_port(port, &secret)
    })
    .await
    {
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
    state.caches.set_adb_tunnels(tunnels.clone()).await;
    invalidate_snapshot_cache(&state).await;
    Json(serde_json::json!({
        "ok": true,
        "connectedDevices": tunnels.len(),
        "tunnels": tunnels,
    }))
    .into_response()
}

pub async fn cluster_calibrate_handler(State(state): State<AppState>) -> impl IntoResponse {
    state.caches.invalidate_hardware().await;
    let hw = cached_hardware(&state).await;
    let mem_bw_gbps = crate::hardware::measure_host_mem_bw_gbps();
    let (cpu_tflops, cpu_score) = crate::hardware::cached_cpu_compute_tflops(hw.big_cores);
    let calibrated_workers = state.registry.calibrate_workers().await;
    invalidate_snapshot_cache(&state).await;
    let snapshot = build_snapshot(&state).await;
    Json(serde_json::json!({
        "ok": true,
        "master": {
            "os": hw.os_name,
            "arch": hw.arch,
            "hostname": hw.hostname,
            "memBwGbps": (mem_bw_gbps * 100.0).round() / 100.0,
            "cpuComputeTflops": cpu_tflops,
            "cpuCalibrationScore": cpu_score,
            "vramTotalMb": hw.vram_total_mb,
            "vramFreeMb": hw.vram_free_mb,
            "gpuName": hw.gpu_name,
            "localGpus": hw.local_gpus,
        },
        "calibratedWorkers": calibrated_workers,
        "plan": snapshot.get("plan").cloned().unwrap_or(serde_json::Value::Null),
        "snapshot": snapshot,
    }))
}

pub async fn hardware_handler(
    State(state): State<AppState>,
    Extension(identity): Extension<crate::auth::AuthIdentity>,
) -> impl IntoResponse {
    let hw = cached_hardware(&state).await;
    let is_device_caller =
        identity.authenticated && identity.grant == crate::auth::AuthGrant::Device;
    let own_node_id = if is_device_caller {
        if let Some(dev_id) = identity.device_id.as_deref() {
            state
                .device_tokens
                .find(dev_id)
                .await
                .and_then(|rec| rec.node_id)
        } else {
            None
        }
    } else {
        None
    };
    let workers: Vec<LiveNodeInput> = if is_device_caller {
        state
            .registry
            .active_verified_workers()
            .await
            .into_iter()
            .filter(|n| own_node_id.as_deref() == Some(n.node_id.as_str()))
            .collect()
    } else {
        state.registry.active_verified_workers().await
    };
    let adb_tunnels = if is_device_caller {
        Vec::new()
    } else {
        cached_adb_tunnels(&state).await
    };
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

pub fn build_register_worker_payload(
    node: &LiveNodeInput,
    snapshot: &serde_json::Value,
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
                recommended_safe_ram_pct: memory_policy::SAFE_RAM_PERCENT_DEFAULT,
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
    let etag = snapshot_etag(snapshot);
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

fn same_load_state_plan(
    a: Option<&planner::WorkerLoadState>,
    b: Option<&planner::WorkerLoadState>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.assignment_epoch == b.assignment_epoch
                && a.model_fingerprint == b.model_fingerprint
                && a.engine_fingerprint == b.engine_fingerprint
                && a.model_id == b.model_id
                && a.phase == b.phase
                && a.layer_start == b.layer_start
                && a.layer_end == b.layer_end
                && a.assigned_layers == b.assigned_layers
                && a.resident_layers_verified == b.resident_layers_verified
                && a.native_rpc_ready == b.native_rpc_ready
                && a.verification_status == b.verification_status
                && a.error_code == b.error_code
        }
        _ => false,
    }
}

fn f64_delta_exceeds(a: f64, b: f64, tol: f64) -> bool {
    if a.is_finite() && b.is_finite() {
        (a - b).abs() >= tol
    } else {
        a.to_bits() != b.to_bits()
    }
}

fn opt_f64_delta_exceeds(a: Option<f64>, b: Option<f64>, tol: f64) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => f64_delta_exceeds(x, y, tol),
        (None, None) => false,
        _ => true,
    }
}

fn registration_changed_plan_inputs(prev: &LiveNodeInput, next: &LiveNodeInput) -> bool {
    prev.ip != next.ip
        || prev.rpc_port != next.rpc_port
        || prev.os != next.os
        || prev.transport != next.transport
        || prev.handshake_verified != next.handshake_verified
        || prev.native_rpc_ready != next.native_rpc_ready
        || prev.ggml_rpc_port != next.ggml_rpc_port
        || prev.control_port != next.control_port
        || prev.negotiated_protocol != next.negotiated_protocol
        || f64_delta_exceeds(prev.total_ram_mb, next.total_ram_mb, 1.0)
        || f64_delta_exceeds(prev.available_ram_mb, next.available_ram_mb, 64.0)
        || f64_delta_exceeds(prev.vram_total_mb, next.vram_total_mb, 1.0)
        || f64_delta_exceeds(prev.vram_free_mb, next.vram_free_mb, 64.0)
        || f64_delta_exceeds(prev.mem_bw_gbps, next.mem_bw_gbps, 0.5)
        || prev.big_cores != next.big_cores
        || f64_delta_exceeds(prev.rtt_p95_ms, next.rtt_p95_ms, 3.0)
        || f64_delta_exceeds(prev.bandwidth_mbps, next.bandwidth_mbps, 10.0)
        || f64_delta_exceeds(prev.pkt_loss_pct, next.pkt_loss_pct, 0.5)
        || f64_delta_exceeds(prev.temp_c, next.temp_c, 2.0)
        || f64_delta_exceeds(prev.thermal_headroom, next.thermal_headroom, 0.1)
        || f64_delta_exceeds(prev.cpu_usage_pct, next.cpu_usage_pct, 15.0)
        || f64_delta_exceeds(prev.gpu_usage_pct, next.gpu_usage_pct, 15.0)
        || f64_delta_exceeds(prev.storage_total_mb, next.storage_total_mb, 256.0)
        || f64_delta_exceeds(prev.storage_free_mb, next.storage_free_mb, 256.0)
        || opt_f64_delta_exceeds(prev.disk_read_seq_mbps, next.disk_read_seq_mbps, 25.0)
        || opt_f64_delta_exceeds(prev.disk_read_rnd_mbps, next.disk_read_rnd_mbps, 25.0)
        || f64_delta_exceeds(prev.compute_tflops, next.compute_tflops, 0.5)
        || prev.local_gpus != next.local_gpus
        || prev.hardware_warnings != next.hardware_warnings
        || f64_delta_exceeds(prev.swap_total_mb, next.swap_total_mb, 128.0)
        || f64_delta_exceeds(prev.swap_free_mb, next.swap_free_mb, 128.0)
        || f64_delta_exceeds(prev.ram_boost_bonus_mb, next.ram_boost_bonus_mb, 64.0)
        || prev.ram_boost_enabled != next.ram_boost_enabled
        || prev.ram_boost_tier != next.ram_boost_tier
        || prev.secondary_cpu_rpc_port != next.secondary_cpu_rpc_port
        || f64_delta_exceeds(
            prev.secondary_cpu_safe_cap_mb,
            next.secondary_cpu_safe_cap_mb,
            64.0,
        )
        || prev.bandwidth_measured != next.bandwidth_measured
        || prev.safe_ram_percent_override != next.safe_ram_percent_override
        || f64_delta_exceeds(prev.worker_vm_swap_mb, next.worker_vm_swap_mb, 16.0)
        || prev.recent_lmk_kill != next.recent_lmk_kill
        || f64_delta_exceeds(prev.reported_safe_cap_mb, next.reported_safe_cap_mb, 64.0)
        || !same_load_state_plan(prev.load_state.as_ref(), next.load_state.as_ref())
}

pub async fn register_worker_handler(
    State(state): State<AppState>,
    Extension(identity): Extension<crate::auth::AuthIdentity>,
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
    let requested_id = req.id.trim().to_string();
    if identity.authenticated && identity.grant == crate::auth::AuthGrant::Device {
        if let Some(owner_dev_id) = state
            .device_tokens
            .owner_device_id_for_node(&requested_id)
            .await
        {
            if Some(owner_dev_id.as_str()) != identity.device_id.as_deref() {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "ok": false,
                        "error": format!("Node id '{}' is already bound to another paired device", requested_id)
                    })),
                )
                    .into_response();
            }
        }
    }
    let previous = state.registry.get_worker(&requested_id).await;
    // Look up per-device HMAC key by device_id; falls back to CLUSTER_SECRET if
    // the device was paired before per-device HMAC keys were introduced.
    let hmac_key = if let Some(device_id) = identity.device_id.as_deref() {
        state.device_tokens.hmac_key_for_device(device_id).await
    } else {
        state.device_tokens.hmac_key_for_node(&requested_id).await
    };
    match state.registry.register_and_verify(req, hmac_key).await {
        Ok(node) => {
            // Associate the authenticated paired device token with this node id
            // so outbound worker-control calls can present the device's
            // worker-control token instead of the master admin token.
            if let Some(device_id) = identity.device_id.as_deref() {
                if let Err(err) = state
                    .device_tokens
                    .bind_node(device_id, &node.node_id)
                    .await
                {
                    tracing::warn!(
                        "Failed to bind paired device {} to node {}: {}",
                        device_id,
                        node.node_id,
                        err
                    );
                }
            }
            let plan_inputs_changed = previous
                .as_ref()
                .map(|prev| registration_changed_plan_inputs(prev, &node))
                .unwrap_or(true);
            if plan_inputs_changed {
                invalidate_snapshot_cache(&state).await;
            }
            let entry = build_snapshot_reusing_stale(&state, REGISTER_SNAPSHOT_MAX_AGE).await;
            let epoch = state.reload.assignment_epoch.load(Ordering::Relaxed);
            let payload = build_register_worker_payload(&node, &entry.value, epoch);
            worker_registrations_total_inc();
            let (_, total) = state.registry.active_verified_workers_and_total().await;
            workers_total_set(total as i64);
            (StatusCode::OK, Json(payload)).into_response()
        }
        Err(e) => {
            let status = if e.contains("Unsupported worker protocol version")
                || e.contains("must not be empty")
                || e.contains("Invalid worker IP")
                || e.contains("Refusing to probe non-local")
            {
                StatusCode::BAD_REQUEST
            } else if e.contains("Refusing to register non-loopback")
                || e.contains("already registered")
            {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_GATEWAY
            };
            tracing::warn!("Worker registration rejected (id={}): {}", requested_id, e);
            (status, Json(serde_json::json!({ "ok": false, "error": e }))).into_response()
        }
    }
}

pub async fn unregister_worker_handler(
    State(state): State<AppState>,
    Extension(identity): Extension<crate::auth::AuthIdentity>,
    Json(req): Json<UnregisterRequest>,
) -> Response {
    let target_id = req.id.trim();
    if identity.authenticated && identity.grant == crate::auth::AuthGrant::Device {
        let owner = state
            .device_tokens
            .owner_device_id_for_node(target_id)
            .await;
        if owner.is_none() || owner.as_deref() != identity.device_id.as_deref() {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "ok": false,
                    "error": "Device token may only unregister its own bound node"
                })),
            )
                .into_response();
        }
    }
    let removed = state.registry.unregister(target_id).await;
    let (_, total) = state.registry.active_verified_workers_and_total().await;
    workers_total_set(total as i64);
    invalidate_snapshot_cache(&state).await;
    Json(serde_json::json!({ "ok": true, "removed": removed })).into_response()
}

pub async fn query_worker_control_status(
    state: &AppState,
    worker: &LiveNodeInput,
) -> Option<planner::WorkerLoadState> {
    let ctrl_port = worker.control_port.filter(|p| *p > 0)?;
    let url = format!("http://{}:{}/worker/status", worker.ip, ctrl_port);
    let worker_token = state
        .device_tokens
        .worker_control_token_for_node(&worker.node_id)
        .await;
    let mut req = state
        .http_client
        .get(&url)
        .timeout(Duration::from_millis(1200));
    if let Some(token) = worker_token {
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

pub async fn worker_status_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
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

pub fn is_worker_load_ready(ls: &planner::WorkerLoadState) -> bool {
    ls.phase == planner::WorkerLoadPhase::Ready
        && ls.resident_layers_verified
        && ls.verification_status.as_deref() == Some("verified")
}

pub async fn cluster_state_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let entry = build_snapshot_entry(&state).await;
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok());
    let mut response_headers = HeaderMap::new();
    response_headers.insert(
        header::ETAG,
        HeaderValue::from_str(&entry.etag).unwrap_or_else(|_| HeaderValue::from_static("\"0\"")),
    );
    if if_none_match_matches(if_none_match, &entry.etag) {
        return (StatusCode::NOT_MODIFIED, response_headers).into_response();
    }
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (StatusCode::OK, response_headers, Body::from(entry.body)).into_response()
}

pub async fn cluster_state_post_handler(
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

pub async fn cluster_simulate_get_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "simulationConfig": default_simulation_config(),
        "snapshot": build_snapshot(&state).await
    }))
}

pub async fn cluster_simulate_post_handler(
    State(state): State<AppState>,
    Json(_body): Json<serde_json::Value>,
) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "simulationConfig": default_simulation_config(),
        "snapshot": build_snapshot(&state).await
    }))
}

pub async fn vm_lab_status_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "isolationMode": "os_subprocess",
        "processes": [],
        "lastVerificationReport": null,
        "snapshot": build_snapshot(&state).await
    }))
}

pub async fn vm_lab_verify_handler(State(state): State<AppState>) -> impl IntoResponse {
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

pub async fn tuning_auto_apply_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let mut cfg = state.models.load_config.read().await.clone();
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
        if let Some(card) = state.models.active_card.read().await.clone() {
            let (code, Json(mut body)) =
                execute_transactional_reload(state.clone(), card, cfg, false).await;
            if let Some(obj) = body.as_object_mut() {
                obj.insert("reloaded".to_string(), serde_json::json!(code.is_success()));
            }
            return (code, Json(body));
        }
    }

    if let Some(card) = state.models.active_card.read().await.clone() {
        if let Err(err) = crate::routes::engine::validate_load_config_for_card(&card, &cfg).await {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "reloaded": false, "error": err })),
            );
        }
    }

    *state.models.load_config.write().await = cfg;
    state
        .reload
        .assignment_epoch
        .fetch_add(1, Ordering::Relaxed);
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

pub async fn network_audit_handler(State(state): State<AppState>) -> impl IntoResponse {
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
                "keepAliveIntervalSec": 300,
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
        "RPC sockets enforce TCP_NODELAY with 300s 256 KB BWPR throughput verification."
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

pub async fn tuning_advice_handler(State(state): State<AppState>) -> impl IntoResponse {
    let snapshot = build_snapshot(&state).await;
    let advice = snapshot
        .get("tuningAdvice")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({ "healthScore": 50, "items": [] }));
    let cfg = state.models.load_config.read().await.clone();
    Json(serde_json::json!({ "ok": true, "advice": advice, "recommendedConfig": cfg }))
}

fn browser_workers_enabled() -> bool {
    std::env::var("CLUSTER_ALLOW_BROWSER_WORKERS")
        .map(|v| v == "1")
        .unwrap_or(false)
}

pub async fn webgpu_worker_poll_handler(
    State(state): State<AppState>,
    Extension(identity): Extension<crate::auth::AuthIdentity>,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    if !browser_workers_enabled() {
        return (
            StatusCode::FORBIDDEN,
            Json(
                serde_json::json!({ "ok": false, "error": "browser/WebGPU workers are disabled" }),
            ),
        )
            .into_response();
    }
    let node_id = payload
        .get("nodeId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if node_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "nodeId is required" })),
        )
            .into_response();
    }
    let owner = if identity.authenticated && identity.grant == crate::auth::AuthGrant::Device {
        identity.device_id.clone()
    } else {
        None
    };
    match state.webgpu_queue.poll_next_for(owner).await {
        Some(task) => Json(serde_json::json!({ "ok": true, "task": task })).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

pub async fn webgpu_worker_result_handler(
    State(state): State<AppState>,
    Extension(identity): Extension<crate::auth::AuthIdentity>,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    if !browser_workers_enabled() {
        return (
            StatusCode::FORBIDDEN,
            Json(
                serde_json::json!({ "ok": false, "error": "browser/WebGPU workers are disabled" }),
            ),
        )
            .into_response();
    }
    let task_id = payload
        .get("taskId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if task_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": "taskId is required" })),
        )
            .into_response();
    }
    let result = if let Some(err) = payload
        .get("error")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        Err(err.to_string())
    } else {
        Ok(payload
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string())
    };
    let caller = if identity.authenticated && identity.grant == crate::auth::AuthGrant::Device {
        identity.device_id.as_deref()
    } else {
        None
    };
    match state
        .webgpu_queue
        .complete_for(task_id, caller, result)
        .await
    {
        Ok(resolved) => {
            Json(serde_json::json!({ "ok": true, "resolved": resolved })).into_response()
        }
        Err(_) => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "ok": false,
                "error": "Task is owned by a different device"
            })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::LinkTransport;

    fn worker_input(temp_c: f64) -> LiveNodeInput {
        LiveNodeInput {
            node_id: "worker-1".to_string(),
            label: "Worker 1".to_string(),
            is_master: false,
            os: NodeOs::Android,
            ip: "127.0.0.1".to_string(),
            rpc_port: 50055,
            transport: LinkTransport::UsbC,
            total_ram_mb: 8192.0,
            available_ram_mb: 4096.0,
            vram_total_mb: 0.0,
            vram_free_mb: 0.0,
            mem_bw_gbps: 50.0,
            big_cores: 4,
            rtt_p95_ms: 5.0,
            bandwidth_mbps: 400.0,
            pkt_loss_pct: 0.0,
            temp_c,
            thermal_headroom: 0.2,
            cpu_usage_pct: 10.0,
            gpu_usage_pct: 0.0,
            storage_total_mb: 128_000.0,
            storage_free_mb: 64_000.0,
            disk_read_seq_mbps: Some(800.0),
            disk_read_rnd_mbps: Some(400.0),
            compute_tflops: 1.5,
            handshake_verified: true,
            native_rpc_ready: true,
            ggml_rpc_port: Some(51055),
            heartbeat_age_s: 0,
            local_gpus: Vec::new(),
            hardware_warnings: Vec::new(),
            swap_total_mb: 0.0,
            swap_free_mb: 0.0,
            ram_boost_bonus_mb: 0.0,
            ram_boost_enabled: false,
            ram_boost_tier: None,
            secondary_cpu_rpc_port: None,
            secondary_cpu_safe_cap_mb: 0.0,
            negotiated_protocol: Some("v11".to_string()),
            bandwidth_measured: true,
            control_port: Some(52055),
            load_state: None,
            safe_ram_percent_override: None,
            worker_vm_swap_mb: 0.0,
            recent_lmk_kill: false,
            reported_safe_cap_mb: 2048.0,
            backend_type: None,
            handshake_flags: 0,
            calibration_score: None,
            vram_shared_ram: false,
            cpu_compute_tflops: None,
        }
    }

    #[test]
    fn registration_telemetry_change_invalidates_cached_snapshot() {
        let cool = worker_input(36.0);
        let hot = worker_input(49.5);
        assert!(registration_changed_plan_inputs(&cool, &hot));
        assert!(!registration_changed_plan_inputs(&cool, &cool.clone()));
        // Minor heartbeat jitter must NOT defeat the 10s snapshot cache.
        let mut jitter = cool.clone();
        jitter.temp_c += 0.4;
        jitter.cpu_usage_pct += 4.0;
        jitter.available_ram_mb -= 16.0;
        jitter.rtt_p95_ms += 0.8;
        assert!(!registration_changed_plan_inputs(&cool, &jitter));
    }
}
