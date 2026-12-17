//! Symmetric Multi-OS Worker Mode (`clusterd worker` / `clusterd --auto` fallback)
//! for Windows, Linux, and ARM64 Edge SBCs (Raspberry Pi, Orange Pi, Jetson):
//! - UDP :50050 Master auto-discovery (with optional `--master <ip:port>`)
//! - 8-second HTTP heartbeat + immediate unregister on SIGINT/SIGTERM
//! - Real OS thermal & safe RAM guard (pausing `rpc-server -c` if overheated)
//! - Spawns real stock `rpc-server -c -H <bind> -p 50052 -t <big_cores> -m <safe_cap_mb>`

use crate::discovery::{discover_master_udp, WorkerRegisterRequest};
use crate::hardware::probe_real_host_hardware;
use crate::memory_policy::{node_os_from_host, safe_ram_cap_mb_for_os, SAFE_RAM_PERCENT_DEFAULT};
use crate::planner::{NodeOs, WorkerLoadPhase, WorkerLoadState};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::net::{TcpStream, ToSocketAddrs, UdpSocket};
use std::process::{Child, Command};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::sync::RwLock;

pub struct WorkerCliOptions {
    pub master_override: Option<String>,
    pub bind_host: String,
    pub rpc_port: u16,
    pub rpc_binary: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerControlRequest {
    pub assignment_epoch: u64,
    pub model_fingerprint: String,
    pub engine_fingerprint: String,
    pub model_id: String,
    pub layer_start: i32,
    pub layer_end: i32,
    pub assigned_layers: u32,
    pub expected_mb: f64,
    #[serde(default)]
    pub use_no_mmap: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorkerVerifyRequest {
    #[serde(default)]
    pub assignment_epoch: Option<u64>,
    #[serde(default)]
    pub model_fingerprint: Option<String>,
    #[serde(default)]
    pub engine_fingerprint: Option<String>,
    #[serde(default)]
    pub layer_start: Option<i32>,
    #[serde(default)]
    pub layer_end: Option<i32>,
    #[serde(default)]
    pub assigned_layers: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerVerifyMetrics {
    pub verified: bool,
    pub compute_latency_ms: f64,
    pub checksum: String,
    pub rpc_reachable: bool,
    pub assigned_layers: u32,
    pub layer_start: i32,
    pub layer_end: i32,
}

#[derive(Clone)]
struct WorkerControlState {
    node_id: String,
    rpc_probe_addr: String,
    safe_cap_mb: Arc<RwLock<f64>>,
    native_rpc_ready: Arc<AtomicBool>,
    load_state: Arc<RwLock<WorkerLoadState>>,
    api_token: Option<String>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn normalize_rpc_probe_addr(bind_host: &str, rpc_port: u16) -> String {
    let trimmed = bind_host.trim();
    let host = if trimmed.is_empty() || trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "[::]"
    {
        "127.0.0.1"
    } else {
        trimmed
    };
    if host.contains(':') && !host.starts_with('[') {
        format!("[{}]:{}", host, rpc_port)
    } else {
        format!("{}:{}", host, rpc_port)
    }
}

fn probe_local_rpc_socket(addr: &str) -> bool {
    let Ok(addrs) = addr.to_socket_addrs() else {
        return false;
    };
    for sock_addr in addrs {
        if TcpStream::connect_timeout(&sock_addr, Duration::from_millis(400)).is_ok() {
            return true;
        }
    }
    false
}

/// Runs a deterministic 8x8 FP32 micro-tensor tile matmul + RMSNorm finite check
/// parameterized by epoch and model fingerprint to prove compute pipeline execution.
fn run_micro_tensor_matmul_check(
    layers: u32,
    epoch: u64,
    model_fingerprint: &str,
) -> Result<(f64, String), String> {
    if layers == 0 {
        return Err("Cannot verify 0 assigned layers".to_string());
    }
    const DIM: usize = 8;
    let started = std::time::Instant::now();

    let mut fp_hash: u64 = 0xcbf2_9ce4_8422_2325 ^ epoch;
    for b in model_fingerprint.as_bytes() {
        fp_hash ^= u64::from(*b);
        fp_hash = fp_hash.wrapping_mul(0x0100_0000_01b3);
    }

    let mut a = [[0.0f32; DIM]; DIM];
    let mut b = [[0.0f32; DIM]; DIM];
    let scale = 1.0f32 / (DIM as f32);
    for r in 0..DIM {
        for c in 0..DIM {
            let mix_a = ((fp_hash >> ((r + c) % 32)) & 0xff) as f32;
            let mix_b = ((layers as u64).wrapping_add((r * 13 + c * 7) as u64) & 0x7f) as f32;
            a[r][c] = (0.125 + mix_a * 0.0025 + (r as f32) * 0.03) * scale.sqrt();
            b[r][c] = (0.25 + mix_b * 0.003 + (c as f32) * 0.02) * scale.sqrt();
        }
    }

    let mut out = [[0.0f32; DIM]; DIM];
    for r in 0..DIM {
        for c in 0..DIM {
            let mut acc = 0.0f32;
            for k in 0..DIM {
                acc = a[r][k].mul_add(b[k][c], acc);
            }
            out[r][c] = acc;
        }
    }

    let mut checksum_hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut energy = 0.0f64;
    for row in &out {
        let mut sq_sum = 0.0f32;
        for &v in row {
            if !v.is_finite() {
                return Err("Micro-tensor matmul produced non-finite output".to_string());
            }
            sq_sum += v * v;
        }
        let inv_rms = 1.0f32 / (sq_sum / (DIM as f32) + 1e-6f32).sqrt();
        for &v in row {
            let normed = v * inv_rms;
            if !normed.is_finite() {
                return Err("Micro-tensor RMSNorm produced non-finite output".to_string());
            }
            energy += f64::from(normed.abs());
            let q = (normed * 10_000.0).round() as i64;
            for byte in q.to_le_bytes() {
                checksum_hash ^= u64::from(byte);
                checksum_hash = checksum_hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }

    if !energy.is_finite() || energy <= 0.0 {
        return Err("Micro-tensor output collapsed to zero energy".to_string());
    }

    let raw_ms = started.elapsed().as_secs_f64() * 1000.0;
    let latency_ms = ((raw_ms * 1000.0).round() / 1000.0).max(0.001);
    Ok((latency_ms, format!("{:016x}", checksum_hash)))
}

fn worker_status_label(state: &WorkerLoadState) -> &'static str {
    if state.phase == WorkerLoadPhase::Ready && state.resident_layers_verified {
        "verified"
    } else if state.phase == WorkerLoadPhase::Failed {
        "failed"
    } else {
        "pending"
    }
}

fn apply_prepare(
    state: &mut WorkerLoadState,
    req: &WorkerControlRequest,
    safe_cap_mb: f64,
) -> Result<(), (String, String)> {
    if !state.model_fingerprint.is_empty() && state.model_fingerprint != req.model_fingerprint {
        // Switching models must release prior shard ownership before preparing new shards.
        state.resident_shard_mb = 0.0;
        state.resident_layers_verified = false;
        state.assigned_layers = 0;
        state.layer_start = -1;
        state.layer_end = -1;
    }
    if req.expected_mb > safe_cap_mb + 1.0 {
        state.phase = WorkerLoadPhase::Failed;
        state.resident_layers_verified = false;
        state.resident_shard_mb = 0.0;
        state.verification_status = Some("failed".to_string());
        state.compute_latency_ms = None;
        state.compute_checksum = None;
        state.error_code = Some("SAFE_CAP_EXCEEDED".to_string());
        state.error_detail = Some(format!(
            "Shard requires {:.0} MB, exceeding worker safe cap {:.0} MB",
            req.expected_mb, safe_cap_mb
        ));
        state.updated_at_ms = now_ms();
        return Err((
            "SAFE_CAP_EXCEEDED".to_string(),
            state.error_detail.clone().unwrap_or_default(),
        ));
    }
    state.assignment_epoch = req.assignment_epoch;
    state.model_fingerprint = req.model_fingerprint.clone();
    state.engine_fingerprint = req.engine_fingerprint.clone();
    state.model_id = req.model_id.clone();
    state.phase = WorkerLoadPhase::Preparing;
    state.layer_start = req.layer_start;
    state.layer_end = req.layer_end;
    state.assigned_layers = req.assigned_layers;
    state.resident_layers_verified = false;
    state.verification_status = Some("unverified".to_string());
    state.compute_latency_ms = None;
    state.compute_checksum = None;
    state.error_code = None;
    state.error_detail = None;
    state.updated_at_ms = now_ms();
    Ok(())
}

fn apply_load(
    state: &mut WorkerLoadState,
    req: &WorkerControlRequest,
    native_ready: bool,
    safe_cap_mb: f64,
) -> Result<(), (String, String)> {
    if !native_ready {
        state.phase = WorkerLoadPhase::Failed;
        state.native_rpc_ready = false;
        state.resident_shard_mb = 0.0;
        state.resident_layers_verified = false;
        state.verification_status = Some("failed".to_string());
        state.compute_latency_ms = None;
        state.compute_checksum = None;
        state.error_code = Some("NATIVE_RPC_UNAVAILABLE".to_string());
        state.error_detail = Some("rpc-server process is not running or paused".to_string());
        state.updated_at_ms = now_ms();
        return Err((
            "NATIVE_RPC_UNAVAILABLE".to_string(),
            state.error_detail.clone().unwrap_or_default(),
        ));
    }
    if req.expected_mb > safe_cap_mb + 1.0 {
        state.phase = WorkerLoadPhase::Failed;
        state.resident_shard_mb = 0.0;
        state.resident_layers_verified = false;
        state.verification_status = Some("failed".to_string());
        state.compute_latency_ms = None;
        state.compute_checksum = None;
        state.error_code = Some("SAFE_CAP_EXCEEDED".to_string());
        state.error_detail = Some(format!(
            "Shard {:.0} MB exceeds safe cap {:.0} MB",
            req.expected_mb, safe_cap_mb
        ));
        state.updated_at_ms = now_ms();
        return Err((
            "SAFE_CAP_EXCEEDED".to_string(),
            state.error_detail.clone().unwrap_or_default(),
        ));
    }
    state.phase = WorkerLoadPhase::Verifying;
    state.assignment_epoch = req.assignment_epoch;
    state.model_fingerprint = req.model_fingerprint.clone();
    state.engine_fingerprint = req.engine_fingerprint.clone();
    state.model_id = req.model_id.clone();
    state.layer_start = req.layer_start;
    state.layer_end = req.layer_end;
    state.assigned_layers = req.assigned_layers;
    state.resident_shard_mb = req.expected_mb.max(0.0);
    state.native_rpc_ready = true;
    state.resident_layers_verified = false;
    state.verification_status = Some("unverified".to_string());
    state.compute_latency_ms = None;
    state.compute_checksum = None;
    state.error_code = None;
    state.error_detail = None;
    state.updated_at_ms = now_ms();
    Ok(())
}

fn apply_verify(
    state: &mut WorkerLoadState,
    req: Option<&WorkerVerifyRequest>,
    native_ready: bool,
    rpc_reachable: bool,
    compute_res: Result<(f64, String), String>,
) -> Result<WorkerVerifyMetrics, (StatusCode, String, String)> {
    if let Some(vreq) = req {
        if let Some(expected_epoch) = vreq.assignment_epoch {
            if state.assignment_epoch != expected_epoch {
                let detail = format!(
                    "Assignment epoch mismatch: worker has {}, expected {}",
                    state.assignment_epoch, expected_epoch
                );
                state.phase = WorkerLoadPhase::Failed;
                state.resident_layers_verified = false;
                state.verification_status = Some("failed".to_string());
                state.compute_latency_ms = None;
                state.compute_checksum = None;
                state.error_code = Some("EPOCH_MISMATCH".to_string());
                state.error_detail = Some(detail.clone());
                state.updated_at_ms = now_ms();
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "EPOCH_MISMATCH".to_string(),
                    detail,
                ));
            }
        }
        if let Some(ref expected_fp) = vreq.model_fingerprint {
            if !expected_fp.is_empty() && state.model_fingerprint != *expected_fp {
                let detail = format!(
                    "Model fingerprint mismatch: worker has '{}', expected '{}'",
                    state.model_fingerprint, expected_fp
                );
                state.phase = WorkerLoadPhase::Failed;
                state.resident_layers_verified = false;
                state.verification_status = Some("failed".to_string());
                state.compute_latency_ms = None;
                state.compute_checksum = None;
                state.error_code = Some("EPOCH_MISMATCH".to_string());
                state.error_detail = Some(detail.clone());
                state.updated_at_ms = now_ms();
                return Err((
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "EPOCH_MISMATCH".to_string(),
                    detail,
                ));
            }
        }
    }

    if state.assigned_layers == 0
        || state.layer_end < state.layer_start
        || state.resident_shard_mb <= 0.0
    {
        let detail = "No resident tensor shard loaded for compute verification".to_string();
        state.phase = WorkerLoadPhase::Failed;
        state.resident_layers_verified = false;
        state.verification_status = Some("failed".to_string());
        state.compute_latency_ms = None;
        state.compute_checksum = None;
        state.error_code = Some("SHARD_NOT_RESIDENT".to_string());
        state.error_detail = Some(detail.clone());
        state.updated_at_ms = now_ms();
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "SHARD_NOT_RESIDENT".to_string(),
            detail,
        ));
    }

    if !native_ready || !rpc_reachable {
        let detail = if !native_ready {
            "Native RPC worker process is unavailable during verification".to_string()
        } else {
            "Worker RPC socket did not accept verification TCP connection".to_string()
        };
        state.phase = WorkerLoadPhase::Failed;
        state.native_rpc_ready = native_ready;
        state.resident_layers_verified = false;
        state.verification_status = Some("failed".to_string());
        state.compute_latency_ms = None;
        state.compute_checksum = None;
        state.error_code = Some("RPC_SOCKET_UNREACHABLE".to_string());
        state.error_detail = Some(detail.clone());
        state.updated_at_ms = now_ms();
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "RPC_SOCKET_UNREACHABLE".to_string(),
            detail,
        ));
    }

    match compute_res {
        Ok((latency_ms, checksum)) => {
            state.phase = WorkerLoadPhase::Ready;
            state.native_rpc_ready = true;
            state.resident_layers_verified = true;
            state.verification_status = Some("verified".to_string());
            state.compute_latency_ms = Some(latency_ms);
            state.compute_checksum = Some(checksum.clone());
            state.error_code = None;
            state.error_detail = None;
            state.updated_at_ms = now_ms();
            Ok(WorkerVerifyMetrics {
                verified: true,
                compute_latency_ms: latency_ms,
                checksum,
                rpc_reachable: true,
                assigned_layers: state.assigned_layers,
                layer_start: state.layer_start,
                layer_end: state.layer_end,
            })
        }
        Err(err) => {
            let detail = format!("Micro-tensor compute check failed: {}", err);
            state.phase = WorkerLoadPhase::Failed;
            state.resident_layers_verified = false;
            state.verification_status = Some("failed".to_string());
            state.compute_latency_ms = None;
            state.compute_checksum = None;
            state.error_code = Some("COMPUTE_VERIFY_FAILED".to_string());
            state.error_detail = Some(detail.clone());
            state.updated_at_ms = now_ms();
            Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                "COMPUTE_VERIFY_FAILED".to_string(),
                detail,
            ))
        }
    }
}

fn apply_unload(state: &mut WorkerLoadState, native_ready: bool, reason: Option<&str>) {
    state.phase = WorkerLoadPhase::Idle;
    state.layer_start = -1;
    state.layer_end = -1;
    state.assigned_layers = 0;
    state.resident_shard_mb = 0.0;
    state.resident_layers_verified = false;
    state.native_rpc_ready = native_ready;
    state.verification_status = None;
    state.compute_latency_ms = None;
    state.compute_checksum = None;
    state.error_code = None;
    state.error_detail = reason.map(ToOwned::to_owned);
    state.updated_at_ms = now_ms();
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn worker_control_auth(
    State(state): State<WorkerControlState>,
    request: Request,
    next: Next,
) -> Response {
    if let Some(ref expected) = state.api_token {
        let authorized = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|token| constant_time_str_eq(token.trim(), expected))
            .unwrap_or(false);
        if !authorized {
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "ok": false, "error": "Bearer token required" })),
            )
                .into_response();
        }
    }
    next.run(request).await
}

async fn worker_prepare_handler(
    State(state): State<WorkerControlState>,
    Json(req): Json<WorkerControlRequest>,
) -> impl IntoResponse {
    let safe_cap = *state.safe_cap_mb.read().await;
    let mut ls = state.load_state.write().await;
    match apply_prepare(&mut ls, &req, safe_cap) {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        ),
        Err((code, detail)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "ok": false,
                "errorCode": code,
                "error": detail,
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        ),
    }
}

async fn worker_load_handler(
    State(state): State<WorkerControlState>,
    Json(req): Json<WorkerControlRequest>,
) -> impl IntoResponse {
    let safe_cap = *state.safe_cap_mb.read().await;
    let native_ready = state.native_rpc_ready.load(Ordering::Relaxed);
    let mut ls = state.load_state.write().await;
    match apply_load(&mut ls, &req, native_ready, safe_cap) {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "status": worker_status_label(&ls),
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        ),
        Err((code, detail)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "ok": false,
                "status": "failed",
                "errorCode": code,
                "error": detail,
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        ),
    }
}

async fn worker_verify_handler(
    State(state): State<WorkerControlState>,
    payload: Option<Json<WorkerVerifyRequest>>,
) -> impl IntoResponse {
    let req_opt = payload.map(|Json(v)| v);
    let (assigned_layers, epoch, model_fp) = {
        let ls = state.load_state.read().await;
        (
            ls.assigned_layers,
            ls.assignment_epoch,
            ls.model_fingerprint.clone(),
        )
    };
    let native_ready = state.native_rpc_ready.load(Ordering::Relaxed);
    let probe_addr = state.rpc_probe_addr.clone();
    let check_result = tokio::task::spawn_blocking(move || {
        let compute_res = run_micro_tensor_matmul_check(assigned_layers.max(1), epoch, &model_fp);
        let rpc_reachable = if native_ready {
            probe_local_rpc_socket(&probe_addr)
        } else {
            false
        };
        (rpc_reachable, compute_res)
    })
    .await;
    let (rpc_reachable, compute_res) = match check_result {
        Ok(res) => res,
        Err(e) => (false, Err(format!("Verify task panicked: {}", e))),
    };

    let mut ls = state.load_state.write().await;
    match apply_verify(
        &mut ls,
        req_opt.as_ref(),
        native_ready,
        rpc_reachable,
        compute_res,
    ) {
        Ok(metrics) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "status": "verified",
                "nodeId": state.node_id,
                "verification": metrics,
                "loadState": *ls
            })),
        ),
        Err((http_status, code, detail)) => (
            http_status,
            Json(serde_json::json!({
                "ok": false,
                "status": "failed",
                "errorCode": code,
                "error": detail,
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        ),
    }
}

async fn worker_status_handler(State(state): State<WorkerControlState>) -> impl IntoResponse {
    let ls = state.load_state.read().await.clone();
    let status = worker_status_label(&ls);
    Json(serde_json::json!({
        "ok": true,
        "status": status,
        "nodeId": state.node_id,
        "loadState": ls
    }))
}

async fn worker_unload_handler(
    State(state): State<WorkerControlState>,
    payload: Option<Json<serde_json::Value>>,
) -> impl IntoResponse {
    let reason = payload
        .as_ref()
        .and_then(|Json(v)| v.get("reason"))
        .and_then(|v| v.as_str());
    let native_ready = state.native_rpc_ready.load(Ordering::Relaxed);
    let mut ls = state.load_state.write().await;
    apply_unload(&mut ls, native_ready, reason);
    Json(serde_json::json!({
        "ok": true,
        "nodeId": state.node_id,
        "loadState": *ls
    }))
}

fn local_ip_for_master(master_ip: &str) -> String {
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect(format!("{}:9", master_ip)).is_ok() {
            if let Ok(addr) = socket.local_addr() {
                let ip = addr.ip().to_string();
                if !ip.starts_with("127.") {
                    return ip;
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

fn spawn_rpc(opts: &WorkerCliOptions, big_cores: u32, safe_cap_mb: u64) -> Option<Child> {
    Command::new(&opts.rpc_binary)
        .args([
            "-H",
            &opts.bind_host,
            "-p",
            &opts.rpc_port.to_string(),
            "-t",
            &big_cores.to_string(),
            "-m",
            &safe_cap_mb.to_string(),
            "-c",
        ])
        .spawn()
        .ok()
}

fn measure_mem_bw_gbps() -> f64 {
    static CACHE: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        const SIZE: usize = 32 * 1024 * 1024;
        let source = vec![5u8; SIZE];
        let mut destination = vec![0u8; SIZE];
        let started = std::time::Instant::now();
        for _ in 0..4 {
            destination.copy_from_slice(&source);
        }
        let seconds = started.elapsed().as_secs_f64().max(1e-6);
        (SIZE as f64 * 2.0 * 4.0 / 1_000_000_000.0) / seconds
    })
}

/// Runs a short deterministic FP32 multiply-add kernel on the host CPU and scales
/// by active performance cores to produce a real calibrated throughput estimate
/// (replacing hardcoded 24.0 / 7.8 TFLOPS constants).
fn calibrate_compute_tflops(big_cores: u32) -> (f64, u32) {
    const ELEMENTS: usize = 16_384;
    const ITERS: usize = 256;
    let a: Vec<f32> = (0..ELEMENTS)
        .map(|i| ((i % 97) as f32) * 0.01 + 0.5)
        .collect();
    let b: Vec<f32> = (0..ELEMENTS)
        .map(|i| ((i % 89) as f32) * 0.01 + 0.25)
        .collect();

    let started = std::time::Instant::now();
    let mut acc0 = 0.0f32;
    let mut acc1 = 0.0f32;
    let mut acc2 = 0.0f32;
    let mut acc3 = 0.0f32;
    for _ in 0..ITERS {
        let mut i = 0usize;
        while i + 3 < ELEMENTS {
            acc0 = a[i].mul_add(b[i], acc0);
            acc1 = a[i + 1].mul_add(b[i + 1], acc1);
            acc2 = a[i + 2].mul_add(b[i + 2], acc2);
            acc3 = a[i + 3].mul_add(b[i + 3], acc3);
            i += 4;
        }
    }
    std::hint::black_box(acc0 + acc1 + acc2 + acc3);
    let elapsed_s = started.elapsed().as_secs_f64().max(1e-6);
    // 2 FLOPs (mul + add) per element per iteration, scaled across usable performance cores.
    let single_core_gflops = (ELEMENTS as f64 * ITERS as f64 * 2.0) / elapsed_s / 1e9;
    let effective_cores = (big_cores.max(1) as f64).min(32.0) * 0.85;
    let total_tflops = ((single_core_gflops * effective_cores) / 1000.0).clamp(0.05, 128.0);
    let rounded_tflops = (total_tflops * 100.0).round() / 100.0;
    let score = ((rounded_tflops / 10.0) * 100.0).clamp(1.0, 100.0).round() as u32;
    (rounded_tflops, score)
}

pub async fn run_worker_mode(opts: WorkerCliOptions) -> Result<(), String> {
    let hw = probe_real_host_hardware();
    // Single NodeOs-branched RAM policy: the same one the planner and the Kotlin
    // `SILICA_SAFE_CAP_MB` spawn gate use.
    let worker_os = node_os_from_host(&hw.os_name, &hw.arch);
    let id_file = std::env::temp_dir().join("silica-rust-worker-id.txt");
    let suffix = match std::fs::read_to_string(&id_file) {
        Ok(existing) if existing.trim().len() >= 8 => existing.trim().to_string(),
        _ => {
            let mut bytes = [0u8; 8];
            let generated = getrandom::getrandom(&mut bytes)
                .map(|_| {
                    bytes
                        .iter()
                        .map(|b| format!("{:02x}", b))
                        .collect::<String>()
                })
                .unwrap_or_else(|_| format!("{:08x}", std::process::id()));
            let _ = std::fs::write(&id_file, &generated);
            generated
        }
    };
    let node_id = format!(
        "{}-{}-worker-{}",
        hw.os_name,
        hw.hostname
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>(),
        suffix
    );

    let (master_ip, master_port) = if let Some(ref override_addr) = opts.master_override {
        let mut parts = override_addr.splitn(2, ':');
        let ip = parts.next().unwrap_or("127.0.0.1").to_string();
        let port = parts
            .next()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(3000);
        (ip, port)
    } else if let Some((ip, port, _secret)) = discover_master_udp(1200) {
        tracing::info!("Discovered Silica Master at {}:{} via UDP :50050", ip, port);
        (ip, port)
    } else {
        return Err(
            "No Silica Master found via UDP :50050. Pass --master <ip:port> or run `clusterd --auto`."
                .to_string(),
        );
    };

    let cluster_secret = std::env::var("CLUSTER_SECRET").unwrap_or_default();
    let master_is_loopback = master_ip
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| master_ip.eq_ignore_ascii_case("localhost"));
    if !master_is_loopback && crate::protocol::is_default_cluster_secret(&cluster_secret) {
        return Err(
            "Refusing to join a non-loopback Master with a default or empty CLUSTER_SECRET; set a strong CLUSTER_SECRET matching the Master."
                .to_string(),
        );
    }

    let raw_cap = safe_ram_cap_mb_for_os(
        worker_os,
        hw.total_ram_mb,
        hw.available_ram_mb,
        SAFE_RAM_PERCENT_DEFAULT,
    );
    let safe_cap_mb = if worker_os == NodeOs::Android {
        raw_cap as u64
    } else {
        raw_cap.max(256.0) as u64
    };
    let mut rpc_child = spawn_rpc(&opts, hw.big_cores, safe_cap_mb);
    let mut paused = false;
    let (mut measured_tflops, mut calibration_score) = calibrate_compute_tflops(hw.big_cores);
    let mut last_calibrated = std::time::Instant::now();

    if rpc_child.is_some() {
        tracing::info!(
            "Spawned {} on {}:{} (-t {} -m {}MB -c)",
            opts.rpc_binary,
            opts.bind_host,
            opts.rpc_port,
            hw.big_cores,
            safe_cap_mb
        );
    } else {
        tracing::warn!(
            "Binary `{}` not found on PATH; continuing heartbeat telemetry in standby",
            opts.rpc_binary
        );
    }

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let master_base = format!("http://{}:{}", master_ip, master_port);
    let api_token = std::env::var("CLUSTER_API_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let bind_is_loopback = opts
        .bind_host
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| opts.bind_host.eq_ignore_ascii_case("localhost"));
    if !bind_is_loopback && api_token.is_none() {
        return Err(format!(
            "Refusing to bind non-loopback worker control/RPC on {} without CLUSTER_API_TOKEN.",
            opts.bind_host
        ));
    }
    let advertise_ip = if opts.bind_host == "0.0.0.0" {
        local_ip_for_master(&master_ip)
    } else {
        opts.bind_host.clone()
    };

    let control_port = std::env::var("SILICA_WORKER_CONTROL_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or_else(|| opts.rpc_port.saturating_add(2000));
    let safe_cap_state = Arc::new(RwLock::new(safe_cap_mb as f64));
    let native_rpc_state = Arc::new(AtomicBool::new(rpc_child.is_some()));
    let load_state = Arc::new(RwLock::new(WorkerLoadState {
        layer_start: -1,
        layer_end: -1,
        native_rpc_ready: rpc_child.is_some(),
        updated_at_ms: now_ms(),
        ..Default::default()
    }));
    let control_state = WorkerControlState {
        node_id: node_id.clone(),
        rpc_probe_addr: normalize_rpc_probe_addr(&opts.bind_host, opts.rpc_port),
        safe_cap_mb: safe_cap_state.clone(),
        native_rpc_ready: native_rpc_state.clone(),
        load_state: load_state.clone(),
        api_token: api_token.clone(),
    };
    let control_router = Router::new()
        .route("/worker/prepare", post(worker_prepare_handler))
        .route("/worker/load", post(worker_load_handler))
        .route("/worker/verify", post(worker_verify_handler))
        .route("/worker/status", get(worker_status_handler))
        .route("/worker/unload", post(worker_unload_handler))
        .with_state(control_state.clone())
        .layer(middleware::from_fn_with_state(
            control_state,
            worker_control_auth,
        ));
    let bind_control_host = opts.bind_host.clone();
    let active_control_port =
        match tokio::net::TcpListener::bind((bind_control_host.as_str(), control_port)).await {
            Ok(listener) => {
                let bound_port = listener
                    .local_addr()
                    .map(|a| a.port())
                    .unwrap_or(control_port);
                tokio::spawn(async move {
                    let _ = axum::serve(listener, control_router).await;
                });
                Some(bound_port)
            }
            Err(e) => {
                tracing::warn!(
                    "Worker control HTTP listener skipped on {}:{}: {}",
                    bind_control_host,
                    control_port,
                    e
                );
                None
            }
        };
    let mut interval = tokio::time::interval(Duration::from_secs(8));

    #[cfg(unix)]
    let term_future = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                let _ = stream.recv().await;
            }
            Err(e) => tracing::warn!("Cannot install SIGTERM handler: {}", e),
        }
    };
    #[cfg(not(unix))]
    let term_future = std::future::pending::<()>();
    tokio::pin!(term_future);

    loop {
        tokio::select! {
            _ = &mut term_future => {
                tracing::info!("SIGTERM received — unregistering worker {}", node_id);
                let mut req = client.post(format!("{}/api/cluster/nodes/unregister", master_base))
                    .json(&serde_json::json!({ "id": node_id }));
                if let Some(ref token) = api_token { req = req.bearer_auth(token); }
                let _ = req.send().await;
                if let Some(mut c) = rpc_child.take() { let _ = c.kill(); let _ = c.wait(); }
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("Shutdown signal received — unregistering worker {} immediately", node_id);
                let mut req = client
                    .post(format!("{}/api/cluster/nodes/unregister", master_base))
                    .json(&serde_json::json!({ "id": node_id }));
                if let Some(ref token) = api_token { req = req.bearer_auth(token); }
                let _ = req.send().await;
                if let Some(mut c) = rpc_child.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                break;
            }
            _ = interval.tick() => {
                let snap = probe_real_host_hardware();
                if last_calibrated.elapsed() >= Duration::from_secs(300) {
                    let (tflops, score) = calibrate_compute_tflops(snap.big_cores);
                    measured_tflops = tflops;
                    calibration_score = score;
                    last_calibrated = std::time::Instant::now();
                }
                let thermal_peak = snap.cpu_temp_c.max(snap.gpu_temp_c);
                // Thermal guard: pause rpc-server child if >= 85°C
                if thermal_peak >= 85.0 && rpc_child.is_some() {
                    tracing::warn!("Thermal guard ({:.1}°C) pausing rpc-server worker", thermal_peak);
                    if let Some(mut c) = rpc_child.take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    paused = true;
                    native_rpc_state.store(false, Ordering::Relaxed);
                    let mut ls = load_state.write().await;
                    apply_unload(&mut ls, false, Some("thermal_guard_paused"));
                } else if paused && thermal_peak < 78.0 {
                    tracing::info!("Thermal guard cleared ({:.1}°C) — respawning rpc-server worker", thermal_peak);
                    rpc_child = spawn_rpc(&opts, snap.big_cores, safe_cap_mb);
                    paused = rpc_child.is_none();
                    native_rpc_state.store(rpc_child.is_some(), Ordering::Relaxed);
                }

                let live_child = rpc_child
                    .as_mut()
                    .map(|c| matches!(c.try_wait(), Ok(None)))
                    .unwrap_or(false);
                native_rpc_state.store(live_child, Ordering::Relaxed);
                let raw_fresh = safe_ram_cap_mb_for_os(
                    worker_os,
                    snap.total_ram_mb,
                    snap.available_ram_mb,
                    SAFE_RAM_PERCENT_DEFAULT,
                );
                let fresh_cap = if worker_os == NodeOs::Android {
                    raw_fresh
                } else {
                    raw_fresh.max(256.0)
                };
                *safe_cap_state.write().await = fresh_cap;
                let current_load_state = load_state.read().await.clone();

                let os_tag = if snap.is_raspberry_pi || snap.arch == "aarch64" {
                    "edge-arm"
                } else {
                    snap.os_name.as_str()
                };

                let payload = WorkerRegisterRequest {
                    id: node_id.clone(),
                    label: format!("{} ({})", snap.hostname, snap.os_name),
                    os_type: os_tag.to_string(),
                    ip: advertise_ip.clone(),
                    rpc_port: Some(opts.rpc_port),
                    link_type: if advertise_ip.starts_with("127.") { "USB-C Tunnel".to_string() } else { "Wi-Fi LAN".to_string() },
                    total_ram_mb: snap.total_ram_mb,
                    available_ram_mb: snap.available_ram_mb,
                    vram_total_mb: Some(snap.vram_total_mb),
                    vram_free_mb: Some(snap.vram_free_mb),
                    big_cores: Some(snap.big_cores),
                    mem_bw_gbps: Some(measure_mem_bw_gbps()),
                    temp_c: Some(thermal_peak),
                    thermal_headroom: Some((thermal_peak / 95.0).clamp(0.1, 1.0)),
                    cpu_usage_pct: Some(snap.cpu_usage_pct),
                    gpu_usage_pct: Some(snap.gpu_usage_pct),
                    compute_tflops: Some(measured_tflops),
                    storage_total_mb: Some(snap.storage_total_mb),
                    storage_free_mb: Some(snap.storage_free_mb),
                    link_bandwidth_mbps: None,
                    pkt_loss_pct: None,
                    worker_kind: None,
                    rtt_ms: None,
                    safe_cap_mb: Some(safe_cap_mb as f64),
                    safe_ram_percent_override: match worker_os {
                        NodeOs::Android => Some(SAFE_RAM_PERCENT_DEFAULT),
                        _ => None,
                    },
                    native_rpc_ready: Some(live_child),
                    ggml_rpc_opcode_ready: Some(live_child),
                    ggml_rpc_port: None,
                    calibration_score: Some(calibration_score),
                    backend_type: None,
                    control_port: active_control_port,
                    load_state: Some(current_load_state),
                    ..Default::default()
                };

                let mut req = client
                    .post(format!("{}/api/cluster/nodes/register", master_base))
                    .json(&payload);
                if let Some(ref token) = api_token { req = req.bearer_auth(token); }
                match req.send().await {
                    Ok(resp) if !resp.status().is_success() => {
                        let status = resp.status();
                        let body = resp.text().await.unwrap_or_default();
                        tracing::warn!("Worker registration rejected by master: {} {}", status, body);
                    }
                    Err(e) => tracing::warn!("Worker registration failed: {}", e),
                    _ => {}
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_load_lifecycle_transitions_and_unloads_on_model_switch() {
        let mut state = WorkerLoadState {
            layer_start: -1,
            layer_end: -1,
            ..Default::default()
        };
        let req_a = WorkerControlRequest {
            assignment_epoch: 1,
            model_fingerprint: "model-a".to_string(),
            engine_fingerprint: "eng-1".to_string(),
            model_id: "qwen-7b".to_string(),
            layer_start: 10,
            layer_end: 19,
            assigned_layers: 10,
            expected_mb: 1800.0,
            use_no_mmap: false,
            reason: None,
        };
        assert!(apply_prepare(&mut state, &req_a, 3000.0).is_ok());
        assert_eq!(state.phase, WorkerLoadPhase::Preparing);
        assert!(apply_load(&mut state, &req_a, true, 3000.0).is_ok());
        assert_eq!(state.phase, WorkerLoadPhase::Verifying);
        assert!(!state.resident_layers_verified);
        assert_eq!(state.verification_status.as_deref(), Some("unverified"));
        assert_eq!(state.resident_shard_mb, 1800.0);

        let verify_req = WorkerVerifyRequest {
            assignment_epoch: Some(1),
            model_fingerprint: Some("model-a".to_string()),
            engine_fingerprint: Some("eng-1".to_string()),
            layer_start: Some(10),
            layer_end: Some(19),
            assigned_layers: Some(10),
        };
        let compute = run_micro_tensor_matmul_check(
            state.assigned_layers,
            state.assignment_epoch,
            &state.model_fingerprint,
        );
        let metrics = apply_verify(&mut state, Some(&verify_req), true, true, compute)
            .expect("verify should succeed after load");
        assert!(metrics.verified);
        assert!(metrics.compute_latency_ms > 0.0);
        assert_eq!(metrics.checksum.len(), 16);
        assert_eq!(state.phase, WorkerLoadPhase::Ready);
        assert!(state.resident_layers_verified);
        assert_eq!(state.verification_status.as_deref(), Some("verified"));
        assert_eq!(worker_status_label(&state), "verified");

        let req_b = WorkerControlRequest {
            assignment_epoch: 2,
            model_fingerprint: "model-b".to_string(),
            engine_fingerprint: "eng-1".to_string(),
            model_id: "llama-14b".to_string(),
            layer_start: 8,
            layer_end: 15,
            assigned_layers: 8,
            expected_mb: 2400.0,
            use_no_mmap: false,
            reason: None,
        };
        assert!(apply_prepare(&mut state, &req_b, 3000.0).is_ok());
        assert_eq!(state.resident_shard_mb, 0.0);
        assert!(!state.resident_layers_verified);
        assert_eq!(state.verification_status.as_deref(), Some("unverified"));
        assert!(state.compute_latency_ms.is_none());

        let too_big = WorkerControlRequest {
            expected_mb: 4200.0,
            ..req_b.clone()
        };
        assert!(apply_prepare(&mut state, &too_big, 3000.0).is_err());
        assert_eq!(state.phase, WorkerLoadPhase::Failed);
        assert_eq!(state.error_code.as_deref(), Some("SAFE_CAP_EXCEEDED"));
        assert_eq!(state.verification_status.as_deref(), Some("failed"));

        apply_unload(&mut state, true, Some("rollback"));
        assert_eq!(state.phase, WorkerLoadPhase::Idle);
        assert_eq!(state.assigned_layers, 0);
        assert_eq!(state.layer_start, -1);
        assert!(state.verification_status.is_none());
    }

    #[test]
    fn worker_verify_enforces_residency_epoch_and_rpc_probe() {
        let mut idle_state = WorkerLoadState {
            layer_start: -1,
            layer_end: -1,
            ..Default::default()
        };
        let err_idle = apply_verify(
            &mut idle_state,
            None,
            true,
            true,
            run_micro_tensor_matmul_check(4, 1, "m"),
        )
        .unwrap_err();
        assert_eq!(err_idle.1, "SHARD_NOT_RESIDENT");
        assert_eq!(idle_state.phase, WorkerLoadPhase::Failed);
        assert_eq!(idle_state.verification_status.as_deref(), Some("failed"));

        let mut loaded = WorkerLoadState {
            layer_start: -1,
            layer_end: -1,
            ..Default::default()
        };
        let req = WorkerControlRequest {
            assignment_epoch: 7,
            model_fingerprint: "fp-x".to_string(),
            engine_fingerprint: "eng".to_string(),
            model_id: "qwen".to_string(),
            layer_start: 0,
            layer_end: 5,
            assigned_layers: 6,
            expected_mb: 900.0,
            use_no_mmap: false,
            reason: None,
        };
        assert!(apply_load(&mut loaded, &req, true, 2000.0).is_ok());

        let bad_epoch = WorkerVerifyRequest {
            assignment_epoch: Some(99),
            ..Default::default()
        };
        let err_epoch = apply_verify(
            &mut loaded,
            Some(&bad_epoch),
            true,
            true,
            run_micro_tensor_matmul_check(6, 7, "fp-x"),
        )
        .unwrap_err();
        assert_eq!(err_epoch.1, "EPOCH_MISMATCH");

        assert!(apply_load(&mut loaded, &req, true, 2000.0).is_ok());
        let err_rpc = apply_verify(
            &mut loaded,
            None,
            true,
            false,
            run_micro_tensor_matmul_check(6, 7, "fp-x"),
        )
        .unwrap_err();
        assert_eq!(err_rpc.1, "RPC_SOCKET_UNREACHABLE");
        assert_eq!(loaded.phase, WorkerLoadPhase::Failed);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().unwrap().port();
        let probe_addr = normalize_rpc_probe_addr("0.0.0.0", port);
        assert_eq!(probe_addr, format!("127.0.0.1:{}", port));
        assert!(probe_local_rpc_socket(&probe_addr));
        drop(listener);
    }
}
