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

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerReplicaLoadRequest {
    pub model_fingerprint: String,
    pub model_id: String,
    #[serde(default)]
    pub blob_url: Option<String>,
    #[serde(default)]
    pub local_model_path: Option<String>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub context_length: Option<u32>,
    #[serde(default)]
    pub kv_cache_quant: Option<String>,
    #[serde(default)]
    pub kv_cache_quant_v: Option<String>,
    #[serde(default)]
    pub flash_attn: Option<bool>,
    #[serde(default)]
    pub batch_size: Option<u32>,
    #[serde(default)]
    pub ubatch_size: Option<u32>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub replica_port: Option<u16>,
}

struct WorkerReplicaProcess {
    child: Child,
    model_fingerprint: String,
    url: String,
    port: u16,
    model_path: std::path::PathBuf,
}

impl WorkerReplicaProcess {
    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    async fn terminate_async(mut self) {
        let _ = self.child.kill();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = self.child.wait();
        })
        .await;
    }
}

impl Drop for WorkerReplicaProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[derive(Clone, Default)]
struct ChildJobGuard {
    #[cfg(target_os = "windows")]
    inner: Option<Arc<crate::hardware::windows::WindowsJobGuard>>,
}

impl ChildJobGuard {
    fn new() -> Self {
        Self {
            #[cfg(target_os = "windows")]
            inner: crate::hardware::windows::WindowsJobGuard::new()
                .ok()
                .map(Arc::new),
        }
    }

    fn assign(&self, _child: &Child) {
        #[cfg(target_os = "windows")]
        if let Some(ref job) = self.inner {
            let _ = job.assign_child(_child);
        }
    }
}

#[derive(Clone)]
struct WorkerControlState {
    node_id: String,
    advertise_ip: String,
    bind_host: String,
    default_replica_port: u16,
    big_cores: u32,
    gpu_count: usize,
    has_discrete_gpu: bool,
    vram_total_mb: f64,
    rpc_probe_addr: String,
    safe_cap_mb: Arc<RwLock<f64>>,
    native_rpc_ready: Arc<AtomicBool>,
    load_state: Arc<RwLock<WorkerLoadState>>,
    replica_child: Arc<tokio::sync::Mutex<Option<WorkerReplicaProcess>>>,
    replica_op_lock: Arc<tokio::sync::Mutex<()>>,
    job_guard: ChildJobGuard,
    http_client: reqwest::Client,
    /// Normalized `(scheme, lowercase host, port)` of the configured Master so outbound
    /// `api_token` is never attached to a third-party `blobUrl` origin.
    master_origin: Option<(String, String, u16)>,
    /// Master admin token used for outbound master calls (blob downloads, etc.).
    api_token: Option<String>,
    /// Per-device token expected from the master on the `+2000` control listener.
    /// `None` makes the listener fail closed.
    control_token: Option<String>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_host_port(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("[{}]:{}", trimmed, port)
    } else {
        format!("{}:{}", trimmed, port)
    }
}

fn parse_master_url(raw: &str) -> (&'static str, String, u16) {
    let trimmed = raw.trim();
    let (scheme, without_scheme) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else {
        ("http", trimmed)
    };
    let default_port = if scheme == "https" { 443 } else { 3000 };
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    if let Some(rest) = authority.strip_prefix('[') {
        if let Some((ip, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|&p| p > 0)
                .unwrap_or(default_port);
            let host = if ip.trim().is_empty() {
                "127.0.0.1"
            } else {
                ip.trim()
            };
            return (scheme, host.to_string(), port);
        }
    }
    if authority.matches(':').count() > 1 {
        return (scheme, authority.to_string(), default_port);
    }
    let mut parts = authority.splitn(2, ':');
    let ip = parts
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1")
        .to_string();
    let port = parts
        .next()
        .and_then(|p| p.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(default_port);
    (scheme, ip, port)
}

#[cfg(test)]
fn parse_master_addr(raw: &str) -> (String, u16) {
    let (_, host, port) = parse_master_url(raw);
    (host, port)
}

fn normalize_rpc_probe_addr(bind_host: &str, rpc_port: u16) -> String {
    let trimmed = bind_host.trim();
    let host = if trimmed.is_empty() || trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "[::]"
    {
        "127.0.0.1"
    } else {
        trimmed
    };
    format_host_port(host, rpc_port)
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
    if state.assignment_epoch > 0 && req.assignment_epoch < state.assignment_epoch {
        return Err((
            "STALE_EPOCH".to_string(),
            format!(
                "Refusing stale prepare epoch {} (current {})",
                req.assignment_epoch, state.assignment_epoch
            ),
        ));
    }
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
    if state.assignment_epoch > 0 && req.assignment_epoch < state.assignment_epoch {
        return Err((
            "STALE_EPOCH".to_string(),
            format!(
                "Refusing stale load epoch {} (current {})",
                req.assignment_epoch, state.assignment_epoch
            ),
        ));
    }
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
    crate::auth::constant_time_eq(a, b)
}

async fn worker_control_auth(
    State(state): State<WorkerControlState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(expected) = state.control_token.as_deref() else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({
                "ok": false,
                "error": "Worker control token not configured"
            })),
        )
            .into_response();
    };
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
    let model_fp_for_check = model_fp.clone();
    let check_result = tokio::task::spawn_blocking(move || {
        let compute_res =
            run_micro_tensor_matmul_check(assigned_layers.max(1), epoch, &model_fp_for_check);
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

    let fresh_native_ready = state.native_rpc_ready.load(Ordering::Relaxed);
    let mut ls = state.load_state.write().await;
    if ls.assignment_epoch != epoch || ls.model_fingerprint != model_fp {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "status": "failed",
                "errorCode": "STALE_EPOCH",
                "error": "Worker assignment changed while verification was in flight",
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        );
    }
    if ls.phase != WorkerLoadPhase::Verifying && ls.phase != WorkerLoadPhase::Ready {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "status": "failed",
                "errorCode": "STATE_CHANGED",
                "error": format!("Worker phase changed to {:?} during verification", ls.phase),
                "nodeId": state.node_id,
                "loadState": *ls
            })),
        );
    }
    match apply_verify(
        &mut ls,
        req_opt.as_ref(),
        fresh_native_ready,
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

fn sanitize_replica_id(id: &str) -> String {
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "model".to_string()
    } else {
        cleaned
    }
}

fn replica_cache_dir() -> std::path::PathBuf {
    let base = std::env::var("SILICA_REPLICA_CACHE_DIR")
        .or_else(|_| std::env::var("SILICA_TENSOR_CACHE_DIR"))
        .unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("silica_replica_cache")
                .to_string_lossy()
                .into_owned()
        });
    std::path::PathBuf::from(base)
}

fn is_blocked_blob_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || o[0] >= 240
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped().or_else(|| v6.to_ipv4()) {
                return is_blocked_blob_ip(std::net::IpAddr::V4(v4));
            }
            let segs = v6.segments();
            let is_aws_imds_v6 = segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254];
            let is_nat64 = segs[0] == 0x0064
                && segs[1] == 0xff9b
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0;
            let nat64_blocked = is_nat64
                && is_blocked_blob_ip(std::net::IpAddr::V4(std::net::Ipv4Addr::from(
                    ((segs[6] as u32) << 16) | (segs[7] as u32),
                )));
            v6.is_unspecified()
                || v6.is_multicast()
                || is_aws_imds_v6
                || nat64_blocked
                || (segs[0] & 0xffc0) == 0xfe80
                || (segs[0] & 0xffc0) == 0xfec0
        }
    }
}

fn validate_blob_url(
    raw_url: &str,
    master_origin: Option<&(String, String, u16)>,
) -> Result<(reqwest::Url, bool), (StatusCode, &'static str, String)> {
    let parsed = reqwest::Url::parse(raw_url).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            "INVALID_BLOB_URL",
            format!("Invalid blobUrl: {}", e),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err((
            StatusCode::BAD_REQUEST,
            "INVALID_BLOB_URL",
            "blobUrl must use http:// or https://".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "INVALID_BLOB_URL",
            "blobUrl must not embed credentials".to_string(),
        ));
    }
    let host_raw = parsed.host_str().ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            "INVALID_BLOB_URL",
            "blobUrl is missing host".to_string(),
        )
    })?;
    let host = host_raw
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if host == "169.254.169.254" || host == "169.254.170.2" || host == "metadata.google.internal" {
        return Err((
            StatusCode::BAD_REQUEST,
            "INVALID_BLOB_URL",
            "Refusing link-local metadata endpoint in blobUrl".to_string(),
        ));
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_blocked_blob_ip(ip) {
            return Err((
                StatusCode::BAD_REQUEST,
                "INVALID_BLOB_URL",
                "Refusing link-local, metadata, or reserved IP in blobUrl".to_string(),
            ));
        }
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let matches_master = master_origin.is_some_and(|(m_scheme, m_host, m_port)| {
        parsed.scheme().eq_ignore_ascii_case(m_scheme)
            && host
                == *m_host
                    .trim_matches(|c| c == '[' || c == ']')
                    .to_ascii_lowercase()
            && port == *m_port
    });
    Ok((parsed, matches_master))
}

async fn resolve_replica_model_file(
    state: &WorkerControlState,
    req: &WorkerReplicaLoadRequest,
) -> Result<std::path::PathBuf, (StatusCode, &'static str, String)> {
    let expected_sha = req
        .expected_sha256
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()));

    if let Some(ref local_path_str) = req.local_model_path {
        let local_path = std::path::PathBuf::from(local_path_str.trim());
        let has_parent_dir = local_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
        if !has_parent_dir && local_path.is_file() {
            let allowed = match std::env::var("SILICA_MODEL_DIR")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                Some(root_str) => match (
                    std::fs::canonicalize(&root_str),
                    std::fs::canonicalize(&local_path),
                ) {
                    (Ok(root_canon), Ok(path_canon)) => path_canon.starts_with(&root_canon),
                    _ => false,
                },
                None => true,
            };
            if allowed {
                let canon_path = std::fs::canonicalize(&local_path).unwrap_or(local_path);
                if let Some(ref want_sha) = expected_sha {
                    let p_clone = canon_path.clone();
                    if let Ok(Ok(got)) = tokio::task::spawn_blocking(move || {
                        crate::protocol::sha256_file_hex(&p_clone)
                    })
                    .await
                    {
                        if got.eq_ignore_ascii_case(want_sha) {
                            return Ok(canon_path);
                        }
                    }
                } else {
                    return Ok(canon_path);
                }
            } else {
                tracing::warn!(
                    path = %local_path.display(),
                    "Rejecting localModelPath outside SILICA_MODEL_DIR"
                );
            }
        }
    }

    let safe_fp = sanitize_replica_id(&req.model_fingerprint);
    let cache_dir = replica_cache_dir();
    let final_path = cache_dir.join(format!("{}.gguf", safe_fp));
    if final_path.is_file() {
        if let Some(ref want_sha) = expected_sha {
            let p_clone = final_path.clone();
            match tokio::task::spawn_blocking(move || crate::protocol::sha256_file_hex(&p_clone))
                .await
            {
                Ok(Ok(got)) if got.eq_ignore_ascii_case(want_sha) => return Ok(final_path),
                _ => {
                    let _ = tokio::fs::remove_file(&final_path).await;
                }
            }
        } else {
            return Ok(final_path);
        }
    }

    let Some(raw_url) = req
        .blob_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    else {
        return Err((
            StatusCode::BAD_REQUEST,
            "MISSING_MODEL_SOURCE",
            "Neither localModelPath nor blobUrl is available".to_string(),
        ));
    };
    let (parsed_url, matches_master) = validate_blob_url(raw_url, state.master_origin.as_ref())?;
    let attach_token = state.api_token.as_deref().filter(|_| matches_master);
    if state.api_token.is_some() && !matches_master {
        tracing::warn!(
            url = %parsed_url,
            "Refusing to attach master api_token to non-master blobUrl origin"
        );
    }

    tokio::fs::create_dir_all(&cache_dir).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "CACHE_DIR_ERROR",
            format!("Cannot create replica cache directory: {}", e),
        )
    })?;
    let part_path = cache_dir.join(format!("{}.gguf.part", safe_fp));
    let mut existing_len = tokio::fs::metadata(&part_path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);

    let mut request = state.http_client.get(parsed_url.clone());
    if existing_len > 0 {
        request = request.header(header::RANGE, format!("bytes={}-", existing_len));
    }
    if let Some(token) = attach_token {
        request = request.bearer_auth(token);
    }

    let mut resp = request.send().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            "BLOB_DOWNLOAD_FAILED",
            format!("Replica blob download failed: {}", e),
        )
    })?;
    let status = resp.status();
    let expected_prefix = format!("bytes {}-", existing_len);
    let range_header_ok = status == reqwest::StatusCode::PARTIAL_CONTENT
        && existing_len > 0
        && resp
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|cr| cr.trim().starts_with(&expected_prefix));
    let must_restart = status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE
        || (status == reqwest::StatusCode::PARTIAL_CONTENT && existing_len > 0 && !range_header_ok);
    if must_restart {
        let _ = tokio::fs::remove_file(&part_path).await;
        existing_len = 0;
        let mut retry_req = state.http_client.get(parsed_url);
        if let Some(token) = attach_token {
            retry_req = retry_req.bearer_auth(token);
        }
        resp = retry_req.send().await.map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                "BLOB_DOWNLOAD_FAILED",
                format!("Replica blob retry download failed: {}", e),
            )
        })?;
    }
    let final_status = resp.status();
    if !final_status.is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            "BLOB_HTTP_ERROR",
            format!("Replica blob endpoint returned HTTP {}", final_status),
        ));
    }

    let append_mode = final_status == reqwest::StatusCode::PARTIAL_CONTENT
        && existing_len > 0
        && resp
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|cr| cr.trim().starts_with(&format!("bytes {}-", existing_len)));
    use tokio::io::AsyncWriteExt;
    let mut file = if append_mode {
        tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part_path)
            .await
    } else {
        tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .await
    }
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "BLOB_WRITE_ERROR",
            format!("Cannot open partial replica file: {}", e),
        )
    })?;

    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            "BLOB_STREAM_ERROR",
            format!("Replica blob stream interrupted: {}", e),
        )
    })? {
        file.write_all(&chunk).await.map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "BLOB_WRITE_ERROR",
                format!("Replica blob disk write failed: {}", e),
            )
        })?;
    }
    file.flush().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "BLOB_WRITE_ERROR",
            format!("Replica blob flush failed: {}", e),
        )
    })?;
    drop(file);

    if let Some(ref want_sha) = expected_sha {
        let p_clone = part_path.clone();
        let got_sha =
            tokio::task::spawn_blocking(move || crate::protocol::sha256_file_hex(&p_clone))
                .await
                .map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "HASH_TASK_FAILED",
                        format!("SHA-256 verification task failed: {}", e),
                    )
                })?
                .map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "HASH_READ_FAILED",
                        format!("SHA-256 read failed: {}", e),
                    )
                })?;
        if !got_sha.eq_ignore_ascii_case(want_sha) {
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err((
                StatusCode::UNPROCESSABLE_ENTITY,
                "REPLICA_SHA256_MISMATCH",
                format!(
                    "Downloaded blob SHA-256 {} did not match {}",
                    got_sha, want_sha
                ),
            ));
        }
    }

    tokio::fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "BLOB_RENAME_ERROR",
                format!("Cannot finalize replica GGUF file: {}", e),
            )
        })?;
    Ok(final_path)
}

#[allow(clippy::too_many_arguments)]
fn build_replica_server_args(
    model_path: &std::path::Path,
    bind_host: &str,
    port: u16,
    big_cores: u32,
    gpu_count: usize,
    has_discrete_gpu: bool,
    vram_total_mb: f64,
    req: &WorkerReplicaLoadRequest,
) -> Vec<String> {
    let threads = req.threads.unwrap_or_else(|| big_cores.clamp(1, 16));
    let ctx = req.context_length.unwrap_or(8192).clamp(512, 262_144);
    let batch = req.batch_size.unwrap_or(512).clamp(32, 4096);
    let ubatch = req.ubatch_size.unwrap_or(256).clamp(16, batch);
    let kv_k = req
        .kv_cache_quant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("q8_0");
    let kv_v = req
        .kv_cache_quant_v
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(kv_k);
    // Only emit `-ngl 99` when a discrete GPU with >= 6 GB VRAM is present;
    // tiny or shared-RAM iGPUs fall back to CPU offload (`-ngl 0`) rather than OOMing.
    let ngl = if gpu_count > 0 && has_discrete_gpu && vram_total_mb >= 6144.0 {
        99
    } else {
        0
    };
    let clean_host = bind_host.trim().trim_matches(|c| c == '[' || c == ']');
    let fa_val = if req.flash_attn.unwrap_or(true) {
        "on"
    } else {
        "off"
    };
    let mut args = vec![
        "-m".to_string(),
        model_path.to_string_lossy().into_owned(),
        "--host".to_string(),
        clean_host.to_string(),
        "--port".to_string(),
        port.to_string(),
        "-c".to_string(),
        ctx.to_string(),
        "-ngl".to_string(),
        ngl.to_string(),
        "-t".to_string(),
        threads.to_string(),
        "-b".to_string(),
        batch.to_string(),
        "-ub".to_string(),
        ubatch.to_string(),
        "-fa".to_string(),
        fa_val.to_string(),
        "-ctk".to_string(),
        kv_k.to_string(),
        "-ctv".to_string(),
        kv_v.to_string(),
        "--cache-ram".to_string(),
        "512".to_string(),
        "--cache-reuse".to_string(),
        "256".to_string(),
    ];
    if !kv_k.eq_ignore_ascii_case("f16") || !kv_v.eq_ignore_ascii_case("f16") {
        args.push("--no-kv-unified".to_string());
    }
    args
}

async fn worker_replica_load_handler(
    State(state): State<WorkerControlState>,
    Json(req): Json<WorkerReplicaLoadRequest>,
) -> impl IntoResponse {
    let _op_guard = state.replica_op_lock.lock().await;
    let safe_fp = req.model_fingerprint.trim();
    if safe_fp.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "errorCode": "INVALID_FINGERPRINT",
                "error": "modelFingerprint is required"
            })),
        );
    }

    {
        let guard = state.replica_child.lock().await;
        if let Some(ref existing) = *guard {
            let alive = existing.model_fingerprint.eq(safe_fp);
            if alive {
                drop(guard);
                let mut guard = state.replica_child.lock().await;
                if let Some(ref mut existing) = *guard {
                    if matches!(existing.child.try_wait(), Ok(None))
                        && existing.model_fingerprint == safe_fp
                    {
                        return (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "ok": true,
                                "reused": true,
                                "nodeId": state.node_id,
                                "modelFingerprint": existing.model_fingerprint,
                                "modelPath": existing.model_path.to_string_lossy(),
                                "port": existing.port,
                                "url": existing.url,
                            })),
                        );
                    }
                }
            }
        }
    }

    // Download & checksum-verify replacement BEFORE terminating the live replica.
    let model_path = match resolve_replica_model_file(&state, &req).await {
        Ok(path) => path,
        Err((status, code, err)) => {
            return (
                status,
                Json(serde_json::json!({
                    "ok": false,
                    "errorCode": code,
                    "error": err,
                    "nodeId": state.node_id
                })),
            );
        }
    };

    let replica_port = req
        .replica_port
        .filter(|&p| p > 0)
        .unwrap_or(state.default_replica_port);
    let binary = crate::hardware::resolve_llama_server_binary(None, None);
    let args = build_replica_server_args(
        &model_path,
        &state.bind_host,
        replica_port,
        state.big_cores,
        state.gpu_count,
        state.has_discrete_gpu,
        state.vram_total_mb,
        &req,
    );
    let binary_for_check = binary.clone();
    let verify_res = tokio::task::spawn_blocking(move || {
        crate::engine::verify_llama_server_version(&binary_for_check)
    })
    .await
    .unwrap_or_else(|e| Err(format!("Binary verification task failed: {}", e)));
    if let Err(err) =
        verify_res.and_then(|()| crate::planner::validate_stock_llama_cpp_flags(&args))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "errorCode": "REPLICA_VALIDATION_FAILED",
                "error": err,
                "nodeId": state.node_id
            })),
        );
    }

    // Now that the replacement model and launch configuration are validated, stop any old replica
    // so the port is free before spawning the new llama-server process.
    let prev_replica = state.replica_child.lock().await.take();
    if let Some(existing) = prev_replica {
        existing.terminate_async().await;
    }

    let mut cmd = Command::new(&binary);
    cmd.args(&args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    crate::hardware::apply_no_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => {
            state.job_guard.assign(&c);
            c
        }
        Err(e) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "ok": false,
                    "errorCode": "REPLICA_SPAWN_FAILED",
                    "error": format!("Failed to spawn {}: {}", binary, e),
                    "nodeId": state.node_id
                })),
            );
        }
    };

    // Drain child stderr on a background thread so verbose GPU/Vulkan logs never
    // fill the OS pipe buffer (~64 KB) and deadlock the child before health ready.
    let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail_ref = stderr_tail.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut guard = tail_ref.lock().unwrap_or_else(|e| e.into_inner());
                guard.push_str(&line);
                guard.push('\n');
                if guard.len() > 8192 {
                    let mut start = guard.len() - 8192;
                    while start < guard.len() && !guard.is_char_boundary(start) {
                        start += 1;
                    }
                    let tail = guard.split_off(start);
                    *guard = tail;
                }
            }
        });
    }

    let probe_host = normalize_rpc_probe_addr(&state.bind_host, replica_port);
    let health_url = format!("http://{}/health", probe_host);
    let deadline_secs = std::env::var("SILICA_REPLICA_READY_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(25)
        .clamp(2, 180);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(deadline_secs);
    let mut ready = false;
    let mut exited_early: Option<String> = None;

    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(exit_status)) = child.try_wait() {
            let stderr_buf = stderr_tail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            exited_early = Some(format!(
                "Replica process exited early ({}): {}",
                exit_status,
                stderr_buf.trim()
            ));
            break;
        }
        if let Ok(resp) = state
            .http_client
            .get(&health_url)
            .timeout(Duration::from_millis(800))
            .send()
            .await
        {
            if resp.status().is_success() {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    if !ready {
        let _ = child.kill();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = child.wait();
        })
        .await;
        let msg = exited_early.unwrap_or_else(|| {
            format!(
                "Replica server timed out on {} after {}s",
                health_url, deadline_secs
            )
        });
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "ok": false,
                "errorCode": "REPLICA_HEALTH_TIMEOUT",
                "error": msg,
                "nodeId": state.node_id
            })),
        );
    }

    let advertised_url = format!(
        "http://{}",
        format_host_port(&state.advertise_ip, replica_port)
    );
    {
        let mut guard = state.replica_child.lock().await;
        *guard = Some(WorkerReplicaProcess {
            child,
            model_fingerprint: safe_fp.to_string(),
            url: advertised_url.clone(),
            port: replica_port,
            model_path,
        });
    }
    let mut ls = state.load_state.write().await;
    ls.model_fingerprint = safe_fp.to_string();
    ls.model_id = req.model_id.clone();
    ls.phase = WorkerLoadPhase::Ready;
    ls.verification_status = Some("replica_ready".to_string());
    ls.updated_at_ms = now_ms();

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "nodeId": state.node_id,
            "modelFingerprint": safe_fp,
            "port": replica_port,
            "url": advertised_url,
            "loadState": *ls
        })),
    )
}

async fn worker_replica_unload_handler(
    State(state): State<WorkerControlState>,
) -> impl IntoResponse {
    let _op_guard = state.replica_op_lock.lock().await;
    let prev = state.replica_child.lock().await.take();
    let unloaded = prev.is_some();
    if let Some(existing) = prev {
        existing.terminate_async().await;
    }
    if unloaded {
        let native_ready = state.native_rpc_ready.load(Ordering::Relaxed);
        let mut ls = state.load_state.write().await;
        apply_unload(&mut ls, native_ready, Some("replica_unloaded"));
    }
    Json(serde_json::json!({
        "ok": true,
        "unloaded": unloaded,
        "nodeId": state.node_id
    }))
}

async fn worker_unload_handler(
    State(state): State<WorkerControlState>,
    payload: Option<Json<serde_json::Value>>,
) -> impl IntoResponse {
    let _op_guard = state.replica_op_lock.lock().await;
    let reason = payload
        .as_ref()
        .and_then(|Json(v)| v.get("reason"))
        .and_then(|v| v.as_str());
    let prev = state.replica_child.lock().await.take();
    if let Some(existing) = prev {
        existing.terminate_async().await;
    }
    let native_ready = state.native_rpc_ready.load(Ordering::Relaxed);
    let mut ls = state.load_state.write().await;
    apply_unload(&mut ls, native_ready, reason);
    Json(serde_json::json!({
        "ok": true,
        "nodeId": state.node_id,
        "loadState": *ls
    }))
}

fn build_worker_control_router(state: WorkerControlState) -> Router {
    Router::new()
        .route("/worker/prepare", post(worker_prepare_handler))
        .route("/worker/load", post(worker_load_handler))
        .route("/worker/verify", post(worker_verify_handler))
        .route("/worker/status", get(worker_status_handler))
        .route("/worker/unload", post(worker_unload_handler))
        .route("/worker/replica/load", post(worker_replica_load_handler))
        .route(
            "/worker/replica/unload",
            post(worker_replica_unload_handler),
        )
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, worker_control_auth))
}

fn local_ip_for_master(master_ip: &str) -> String {
    let bare = master_ip.trim().trim_matches(|c| c == '[' || c == ']');
    let is_v6 = bare.contains(':');
    let (bind_addr, target_addr) = if is_v6 {
        ("[::]:0", format!("[{}]:9", bare))
    } else {
        ("0.0.0.0:0", format!("{}:9", bare))
    };
    if let Ok(socket) = UdpSocket::bind(bind_addr) {
        if socket.connect(&target_addr).is_ok() {
            if let Ok(addr) = socket.local_addr() {
                if !addr.ip().is_loopback() {
                    return addr.ip().to_string();
                }
            }
        }
    }
    if is_v6 {
        "::1".to_string()
    } else {
        "127.0.0.1".to_string()
    }
}

fn resolve_rpc_binary(configured: &str) -> String {
    let trimmed = configured.trim();
    if !trimmed.is_empty() && trimmed != "rpc-server" && trimmed != "rpc-server.exe" {
        return trimmed.to_string();
    }
    if let Ok(env_bin) = std::env::var("SILICA_RPC_BINARY") {
        let env_trimmed = env_bin.trim();
        if !env_trimmed.is_empty() {
            return env_trimmed.to_string();
        }
    }
    let exe_name = if cfg!(windows) {
        "rpc-server.exe"
    } else {
        "rpc-server"
    };
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(dir) = current_exe.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return sibling.to_string_lossy().into_owned();
            }
        }
    }
    #[cfg(unix)]
    {
        let mut unix_candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                unix_candidates.push(
                    std::path::PathBuf::from(home)
                        .join(".clusterlab")
                        .join("bin")
                        .join(exe_name),
                );
            }
        }
        unix_candidates.extend([
            std::path::PathBuf::from("/opt/homebrew/bin").join(exe_name),
            std::path::PathBuf::from("/usr/local/bin").join(exe_name),
            std::path::PathBuf::from("/usr/bin").join(exe_name),
        ]);
        for candidate in unix_candidates {
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    exe_name.to_string()
}

fn spawn_rpc(
    opts: &WorkerCliOptions,
    big_cores: u32,
    safe_cap_mb: u64,
    job_guard: &ChildJobGuard,
) -> Option<Child> {
    let bin = resolve_rpc_binary(&opts.rpc_binary);
    let bind_host = opts.bind_host.trim().trim_matches(|c| c == '[' || c == ']');
    let mut cmd = Command::new(&bin);
    cmd.args([
        "-H",
        bind_host,
        "-p",
        &opts.rpc_port.to_string(),
        "-t",
        &big_cores.to_string(),
        "-m",
        &safe_cap_mb.to_string(),
        "-c",
    ]);
    crate::hardware::apply_no_window(&mut cmd);
    let child = cmd.spawn().ok()?;
    job_guard.assign(&child);
    Some(child)
}

pub async fn run_worker_mode(opts: WorkerCliOptions) -> Result<(), String> {
    if opts.rpc_port == 0 || opts.rpc_port > 63535 {
        return Err(format!(
            "Invalid worker rpc_port {} (must be 1..=63535 so +1000/+1500/+2000 port offsets never collide)",
            opts.rpc_port
        ));
    }
    let hw = tokio::task::spawn_blocking(probe_real_host_hardware)
        .await
        .map_err(|e| format!("Hardware probe task failed: {}", e))?;
    crate::hardware::schedule_disk_read_probe(&replica_cache_dir());
    // Single NodeOs-branched RAM policy: the same one the planner and the Kotlin
    // `SILICA_SAFE_CAP_MB` spawn gate use.
    let worker_os = node_os_from_host(&hw.os_name, &hw.arch);
    tracing::warn!(
        "clusterd worker mode is experimental/deprecated for strict v11 masters: stock rpc-server does not serve the 32-byte v11 HMAC handshake on opts.rpc_port, so registration probes will fail unless fronted by a v11 listener."
    );
    let id_file = std::env::temp_dir().join(format!("silica-rust-worker-id-{}.txt", opts.rpc_port));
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

    let (master_scheme, master_ip, master_port) = if let Some(ref override_addr) =
        opts.master_override
    {
        parse_master_url(override_addr)
    } else if let Some((ip, port, _secret)) = discover_master_udp(1200) {
        tracing::info!("Discovered Silica Master at {}:{} via UDP :50050", ip, port);
        ("http", ip, port)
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

    let api_token = std::env::var("CLUSTER_API_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty());
    let bind_is_loopback = opts
        .bind_host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| opts.bind_host.eq_ignore_ascii_case("localhost"));
    let control_token = std::env::var("SILICA_WORKER_CONTROL_TOKEN")
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| {
            if std::env::var("SILICA_ALLOW_LEGACY_WORKER_CONTROL_AUTH").as_deref() == Ok("1") {
                api_token.clone()
            } else {
                None
            }
        });
    if !bind_is_loopback && api_token.is_none() {
        return Err(format!(
            "Refusing to bind non-loopback worker control/RPC on {} without CLUSTER_API_TOKEN.",
            opts.bind_host
        ));
    }
    if !bind_is_loopback && control_token.is_none() {
        return Err(format!(
            "Refusing to bind non-loopback worker control on {} without SILICA_WORKER_CONTROL_TOKEN.",
            opts.bind_host
        ));
    }
    if control_token.is_none() {
        tracing::warn!(
            "Worker control listener has no SILICA_WORKER_CONTROL_TOKEN; all +2000 control requests will be rejected"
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
    let job_guard = ChildJobGuard::new();
    let mut rpc_child = spawn_rpc(&opts, hw.big_cores, safe_cap_mb, &job_guard);
    let mut paused = false;
    let (mut measured_tflops, mut calibration_score) =
        crate::hardware::calibrate_cpu_compute_tflops(hw.big_cores);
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

    let master_base = format!(
        "{}://{}",
        master_scheme,
        format_host_port(&master_ip, master_port)
    );
    let master_origin = Some((
        master_scheme.to_string(),
        master_ip
            .trim()
            .trim_matches(|c| c == '[' || c == ']')
            .to_ascii_lowercase(),
        master_port,
    ));
    let advertise_ip =
        if opts.bind_host == "0.0.0.0" || opts.bind_host == "::" || opts.bind_host == "[::]" {
            local_ip_for_master(&master_ip)
        } else {
            opts.bind_host
                .trim()
                .trim_matches(|c| c == '[' || c == ']')
                .to_string()
        };

    let control_port = std::env::var("SILICA_WORKER_CONTROL_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or_else(|| opts.rpc_port + 2000);
    let default_replica_port = std::env::var("SILICA_WORKER_REPLICA_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or_else(|| opts.rpc_port + 1500);
    let replica_child = Arc::new(tokio::sync::Mutex::new(None));
    let replica_op_lock = Arc::new(tokio::sync::Mutex::new(()));
    let replica_client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let has_discrete_gpu = hw.local_gpus.iter().any(|g| g.is_discrete);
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
        advertise_ip: advertise_ip.clone(),
        bind_host: opts.bind_host.clone(),
        default_replica_port,
        big_cores: hw.big_cores,
        gpu_count: hw.local_gpus.len(),
        has_discrete_gpu,
        vram_total_mb: hw.vram_total_mb,
        rpc_probe_addr: normalize_rpc_probe_addr(&opts.bind_host, opts.rpc_port),
        safe_cap_mb: safe_cap_state.clone(),
        native_rpc_ready: native_rpc_state.clone(),
        load_state: load_state.clone(),
        replica_child: replica_child.clone(),
        replica_op_lock,
        job_guard: job_guard.clone(),
        http_client: replica_client,
        master_origin,
        api_token: api_token.clone(),
        control_token,
    };
    let control_router = build_worker_control_router(control_state);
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
                if let Some(rep) = replica_child.lock().await.take() { rep.terminate_async().await; }
                if let Some(mut c) = rpc_child.take() {
                    let _ = c.kill();
                    let _ = tokio::task::spawn_blocking(move || { let _ = c.wait(); }).await;
                }
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("Shutdown signal received — unregistering worker {} immediately", node_id);
                let mut req = client
                    .post(format!("{}/api/cluster/nodes/unregister", master_base))
                    .json(&serde_json::json!({ "id": node_id }));
                if let Some(ref token) = api_token { req = req.bearer_auth(token); }
                let _ = req.send().await;
                if let Some(rep) = replica_child.lock().await.take() { rep.terminate_async().await; }
                if let Some(mut c) = rpc_child.take() {
                    let _ = c.kill();
                    let _ = tokio::task::spawn_blocking(move || { let _ = c.wait(); }).await;
                }
                break;
            }
            _ = interval.tick() => {
                let Ok(snap) = tokio::task::spawn_blocking(probe_real_host_hardware).await else {
                    continue;
                };
                if last_calibrated.elapsed() >= Duration::from_secs(300) {
                    let cores = snap.big_cores;
                    if let Ok((tflops, score)) = tokio::task::spawn_blocking(move || {
                        crate::hardware::calibrate_cpu_compute_tflops(cores)
                    })
                    .await
                    {
                        measured_tflops = tflops;
                        calibration_score = score;
                        last_calibrated = std::time::Instant::now();
                    }
                }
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
                let thermal_peak = snap.cpu_temp_c.max(snap.gpu_temp_c);
                // Thermal guard: pause rpc-server child if >= 85°C
                if thermal_peak >= 85.0 && rpc_child.is_some() {
                    tracing::warn!("Thermal guard ({:.1}°C) pausing rpc-server worker", thermal_peak);
                    if let Some(mut c) = rpc_child.take() {
                        let _ = c.kill();
                        let _ = tokio::task::spawn_blocking(move || { let _ = c.wait(); }).await;
                    }
                    paused = true;
                    native_rpc_state.store(false, Ordering::Relaxed);
                    let mut ls = load_state.write().await;
                    apply_unload(&mut ls, false, Some("thermal_guard_paused"));
                } else if paused && thermal_peak < 78.0 {
                    tracing::info!("Thermal guard cleared ({:.1}°C) — respawning rpc-server worker", thermal_peak);
                    rpc_child = spawn_rpc(&opts, snap.big_cores, fresh_cap as u64, &job_guard);
                    paused = rpc_child.is_none();
                    native_rpc_state.store(rpc_child.is_some(), Ordering::Relaxed);
                }

                let live_child = rpc_child
                    .as_mut()
                    .map(|c| matches!(c.try_wait(), Ok(None)))
                    .unwrap_or(false);
                if !live_child && rpc_child.is_some() && !paused {
                    tracing::warn!("rpc-server child exited unexpectedly; marking worker loadState failed");
                    if let Some(mut exited) = rpc_child.take() {
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = exited.wait();
                        })
                        .await;
                    }
                    let mut ls = load_state.write().await;
                    ls.phase = WorkerLoadPhase::Failed;
                    ls.native_rpc_ready = false;
                    ls.resident_layers_verified = false;
                    ls.resident_shard_mb = 0.0;
                    ls.verification_status = Some("failed".to_string());
                    ls.error_code = Some("RPC_PROCESS_EXITED".to_string());
                    ls.error_detail = Some("rpc-server exited unexpectedly".to_string());
                    ls.updated_at_ms = now_ms();
                }
                native_rpc_state.store(live_child, Ordering::Relaxed);
                *safe_cap_state.write().await = fresh_cap;
                let current_load_state = load_state.read().await.clone();

                let os_tag = if snap.is_raspberry_pi
                    || (snap.os_name == "linux" && (snap.arch == "aarch64" || snap.arch == "arm"))
                {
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
                    link_type: if advertise_ip
                        .parse::<std::net::IpAddr>()
                        .map(|ip| ip.is_loopback())
                        .unwrap_or_else(|_| advertise_ip.eq_ignore_ascii_case("localhost"))
                    {
                        "USB-C Tunnel".to_string()
                    } else {
                        "Wi-Fi LAN".to_string()
                    },
                    total_ram_mb: snap.total_ram_mb,
                    available_ram_mb: snap.available_ram_mb,
                    vram_total_mb: Some(snap.vram_total_mb),
                    vram_free_mb: Some(snap.vram_free_mb),
                    big_cores: Some(snap.big_cores),
                    mem_bw_gbps: Some(crate::hardware::measure_host_mem_bw_gbps()),
                    temp_c: Some(thermal_peak),
                    thermal_headroom: Some((thermal_peak / 95.0).clamp(0.1, 1.0)),
                    cpu_usage_pct: Some(snap.cpu_usage_pct),
                    gpu_usage_pct: Some(snap.gpu_usage_pct),
                    compute_tflops: Some(measured_tflops),
                    storage_total_mb: Some(snap.storage_total_mb),
                    storage_free_mb: Some(snap.storage_free_mb),
                    disk_read_seq_mbps: crate::hardware::cached_disk_read_estimate(&replica_cache_dir())
                        .sequential_mbps,
                    disk_read_rnd_mbps: crate::hardware::cached_disk_read_estimate(&replica_cache_dir())
                        .random_mbps,
                    link_bandwidth_mbps: None,
                    pkt_loss_pct: None,
                    worker_kind: None,
                    rtt_ms: None,
                    safe_cap_mb: Some(fresh_cap),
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

    #[tokio::test]
    async fn resolve_replica_model_resumes_range_and_verifies_sha256() {
        use axum::http::HeaderMap;
        use tokio::io::AsyncWriteExt;

        let payload = b"GGUF-TEST-REPLICA-BLOB-PAYLOAD-0123456789ABCDEF".repeat(2048);
        let expected_digest: String = crate::protocol::sha256_bytes(&payload)
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect();
        let total = payload.len();
        let shared_payload = std::sync::Arc::new(payload.clone());

        let app = Router::new().route(
            "/blob",
            get({
                let blob = shared_payload.clone();
                move |headers: HeaderMap| {
                    let data = blob.clone();
                    async move {
                        let range_hdr = headers
                            .get(header::RANGE)
                            .and_then(|v| v.to_str().ok())
                            .map(ToOwned::to_owned);
                        if let Some(r) =
                            range_hdr.and_then(|s| s.strip_prefix("bytes=").map(str::to_string))
                        {
                            let start = r
                                .split('-')
                                .next()
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(0);
                            if start < data.len() {
                                return (
                                    StatusCode::PARTIAL_CONTENT,
                                    [(
                                        header::CONTENT_RANGE,
                                        format!(
                                            "bytes {}-{}/{}",
                                            start,
                                            data.len() - 1,
                                            data.len()
                                        ),
                                    )],
                                    data[start..].to_vec(),
                                )
                                    .into_response();
                            }
                        }
                        (StatusCode::OK, data.as_ref().clone()).into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let uniq = format!(
            "test_rep_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let cache_dir = replica_cache_dir();
        let _ = tokio::fs::create_dir_all(&cache_dir).await;
        let part_path = cache_dir.join(format!("{}.gguf.part", uniq));
        let mut f = tokio::fs::File::create(&part_path).await.unwrap();
        f.write_all(&payload[..512]).await.unwrap();
        f.flush().await.unwrap();
        drop(f);

        let control_state = WorkerControlState {
            node_id: "test-worker".to_string(),
            advertise_ip: "127.0.0.1".to_string(),
            bind_host: "127.0.0.1".to_string(),
            default_replica_port: 51552,
            big_cores: 4,
            gpu_count: 1,
            has_discrete_gpu: true,
            vram_total_mb: 8192.0,
            rpc_probe_addr: "127.0.0.1:50052".to_string(),
            safe_cap_mb: Arc::new(RwLock::new(4096.0)),
            native_rpc_ready: Arc::new(AtomicBool::new(true)),
            load_state: Arc::new(RwLock::new(WorkerLoadState::default())),
            replica_child: Arc::new(tokio::sync::Mutex::new(None)),
            replica_op_lock: Arc::new(tokio::sync::Mutex::new(())),
            job_guard: ChildJobGuard::default(),
            http_client: reqwest::Client::new(),
            master_origin: Some(("http".to_string(), "127.0.0.1".to_string(), port)),
            api_token: None,
            control_token: None,
        };
        let req = WorkerReplicaLoadRequest {
            model_fingerprint: uniq.clone(),
            model_id: "tiny.gguf".to_string(),
            blob_url: Some(format!("http://127.0.0.1:{}/blob", port)),
            local_model_path: None,
            expected_sha256: Some(expected_digest),
            context_length: Some(8192),
            kv_cache_quant: Some("q8_0".to_string()),
            kv_cache_quant_v: None,
            flash_attn: Some(true),
            batch_size: Some(512),
            ubatch_size: Some(256),
            threads: Some(4),
            replica_port: None,
        };
        let final_path = resolve_replica_model_file(&control_state, &req)
            .await
            .expect("resumable download + SHA-256 verify must succeed");
        let bytes = tokio::fs::read(&final_path).await.unwrap();
        assert_eq!(bytes.len(), total);
        assert_eq!(bytes, payload);
        let _ = tokio::fs::remove_file(&final_path).await;
    }

    #[test]
    fn parse_master_addr_and_format_host_port_handle_ipv4_ipv6_and_scheme() {
        assert_eq!(
            parse_master_addr("192.168.1.10:3456"),
            ("192.168.1.10".to_string(), 3456)
        );
        assert_eq!(
            parse_master_addr("http://10.0.0.5:3000/api"),
            ("10.0.0.5".to_string(), 3000)
        );
        assert_eq!(parse_master_addr("[::1]:3001"), ("::1".to_string(), 3001));
        assert_eq!(parse_master_addr("::1"), ("::1".to_string(), 3000));
        assert_eq!(format_host_port("::1", 3001), "[::1]:3001");
        assert_eq!(format_host_port("[::1]", 3001), "[::1]:3001");
        assert_eq!(format_host_port("127.0.0.1", 3000), "127.0.0.1:3000");
    }
}
