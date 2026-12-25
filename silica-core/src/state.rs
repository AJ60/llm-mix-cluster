use crate::auth::resolve_lan_ipv4;
use crate::chat_sessions::ChatSessionStore;
use crate::discovery::{self, read_adb_tunnels, AdbTunnelMapping, WorkerRegistry};
use crate::dto::*;
use crate::engine::EngineSupervisor;
use crate::gguf::{self, GgufModelCard};
use crate::hardware::{self, probe_real_host_hardware};
use crate::history::{self, ClusterHistoryStore};
use crate::planner::{
    self, compute_cluster_plan, LinkTransport, LiveNodeInput, ModelLoadConfig, NodeOs,
};
use crate::routes::engine::lookup_learned_profile;
use crate::routes::ops::{default_simulation_config, iso8601_now};
use crate::tuning_advisor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

pub const PAIRING_CODE_TTL_SECS: u64 = 300;

pub type HwCache = Arc<RwLock<Option<(std::time::Instant, hardware::HostHardwareSnapshot)>>>;

pub type AdbCache = Arc<RwLock<Option<(std::time::Instant, Vec<AdbTunnelMapping>)>>>;

#[derive(Clone)]
pub struct SnapshotEntry {
    pub created: Instant,
    pub value: Arc<serde_json::Value>,
    pub etag: String,
    pub body: bytes::Bytes,
}

pub type SnapshotCache = Arc<RwLock<Option<SnapshotEntry>>>;

/// Freshness window for the host-hardware probe and ADB-tunnel-scan caches.
const HARDWARE_CACHE_TTL: Duration = Duration::from_secs(5);
const ADB_CACHE_TTL: Duration = Duration::from_secs(5);

/// Grouped TTL caches owned by `AppState`: host-hardware probe, ADB tunnel
/// scan, and the UI cluster snapshot. Keeping the three
/// `Arc<RwLock<Option<(Instant, T)>>>` slots in one struct makes the cache
/// boundary explicit (AppState decomposition increment 1.1a) and gives future
/// domain-service extraction a natural home for cache behavior.
#[derive(Clone, Default)]
pub struct CacheStore {
    pub hw: HwCache,
    pub adb: AdbCache,
    pub snapshot: SnapshotCache,
    pub snapshot_build: Arc<tokio::sync::Mutex<()>>,
}

impl CacheStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop the cached UI snapshot so the next `build_snapshot` recomputes.
    pub async fn invalidate_snapshot(&self) {
        *self.snapshot.write().await = None;
    }

    /// Return the cached snapshot when it is no older than `max_age`.
    pub async fn cached_snapshot(&self, max_age: Duration) -> Option<SnapshotEntry> {
        let cache = self.snapshot.read().await;
        cache
            .as_ref()
            .filter(|entry| entry.created.elapsed() < max_age)
            .cloned()
    }

    /// Force a fresh host-hardware probe on the next `cached_hardware`.
    pub async fn invalidate_hardware(&self) {
        *self.hw.write().await = None;
    }

    /// Replace the cached ADB tunnel scan results (takes ownership).
    pub async fn set_adb_tunnels(&self, tunnels: Vec<AdbTunnelMapping>) {
        *self.adb.write().await = Some((std::time::Instant::now(), tunnels));
    }
}

#[derive(Clone, Debug)]
pub struct UpstreamBackend {
    pub url: String,
    pub node_id: String,
    pub active_turns: Arc<AtomicUsize>,
    pub ema_tok_per_sec: Arc<AtomicU64>,
    pub prompt_ema_tok_per_sec: Arc<AtomicU64>,
    pub healthy: Arc<AtomicBool>,
}

impl UpstreamBackend {
    pub fn new(url: String, node_id: String, initial_tps: f64) -> Self {
        let clamped_tps = if initial_tps.is_finite() && initial_tps > 0.0 {
            initial_tps
        } else {
            10.0
        };
        let initial_prompt = if node_id == "master-host" {
            (clamped_tps * 4.0).max(40.0)
        } else {
            (clamped_tps * 2.0).max(15.0)
        };
        Self {
            url,
            node_id,
            active_turns: Arc::new(AtomicUsize::new(0)),
            ema_tok_per_sec: Arc::new(AtomicU64::new(clamped_tps.to_bits())),
            prompt_ema_tok_per_sec: Arc::new(AtomicU64::new(initial_prompt.to_bits())),
            healthy: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn ema_tps(&self) -> f64 {
        let val = f64::from_bits(self.ema_tok_per_sec.load(Ordering::Acquire));
        if val.is_finite() && val > 0.0 {
            val
        } else {
            10.0
        }
    }

    pub fn prompt_ema_tps(&self) -> f64 {
        let val = f64::from_bits(self.prompt_ema_tok_per_sec.load(Ordering::Acquire));
        if val.is_finite() && val > 0.0 {
            val
        } else {
            self.ema_tps()
        }
    }

    pub fn update_ema_split(&self, decode_tps: f64, prompt_tps: Option<f64>) {
        if decode_tps.is_finite() && decode_tps > 0.0 {
            let prev = self.ema_tps();
            let next = (0.3 * decode_tps + 0.7 * prev).clamp(0.25, 500.0);
            self.ema_tok_per_sec
                .store(next.to_bits(), Ordering::Release);
        }
        if let Some(pps) = prompt_tps.filter(|v| v.is_finite() && *v > 0.0) {
            let prev = self.prompt_ema_tps();
            let next = (0.3 * pps + 0.7 * prev).clamp(0.5, 10_000.0);
            self.prompt_ema_tok_per_sec
                .store(next.to_bits(), Ordering::Release);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RequestProfile {
    pub estimated_prompt_chars: usize,
    pub has_vision: bool,
}

impl RequestProfile {
    pub fn is_heavy_prefill(&self) -> bool {
        self.has_vision || self.estimated_prompt_chars >= 6000
    }
}

pub fn classify_chat_request(payload: &serde_json::Value) -> RequestProfile {
    let mut profile = RequestProfile::default();
    if let Some(messages) = payload.get("messages").and_then(|v| v.as_array()) {
        for msg in messages {
            match msg.get("content") {
                Some(serde_json::Value::String(s)) => {
                    profile.estimated_prompt_chars =
                        profile.estimated_prompt_chars.saturating_add(s.len());
                }
                Some(serde_json::Value::Array(parts)) => {
                    for part in parts {
                        if part.get("type").and_then(|t| t.as_str()) == Some("image_url")
                            || part.get("image_url").is_some()
                        {
                            profile.has_vision = true;
                        }
                        if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                            profile.estimated_prompt_chars =
                                profile.estimated_prompt_chars.saturating_add(text.len());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    profile
}

pub struct ReplicaTurnGuard {
    pub active_turns: Arc<AtomicUsize>,
}

impl Drop for ReplicaTurnGuard {
    fn drop(&mut self) {
        self.active_turns.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone, Default)]
pub struct UpstreamPool {
    pub backends: Arc<RwLock<Vec<UpstreamBackend>>>,
}

impl UpstreamPool {
    pub async fn sync_backends(&self, entries: Vec<(String, String, f64)>) {
        let mut prev_map: std::collections::HashMap<String, UpstreamBackend> = {
            let current = self.backends.read().await;
            current.iter().map(|b| (b.url.clone(), b.clone())).collect()
        };
        let mut seen = std::collections::HashSet::new();
        let mut next = Vec::with_capacity(entries.len());
        for (raw_url, node_id, initial_tps) in entries {
            let url = raw_url.trim_end_matches('/').trim().to_string();
            if url.is_empty() || !seen.insert(url.clone()) {
                continue;
            }
            if let Some(existing) = prev_map.remove(&url) {
                existing.healthy.store(true, Ordering::Release);
                next.push(existing);
            } else {
                next.push(UpstreamBackend::new(url, node_id, initial_tps));
            }
        }
        *self.backends.write().await = next;
    }

    pub async fn is_empty(&self) -> bool {
        self.backends.read().await.is_empty()
    }

    pub async fn select_backend_for_request(
        &self,
        exclude_urls: &[String],
        profile: Option<&RequestProfile>,
    ) -> Option<(UpstreamBackend, ReplicaTurnGuard)> {
        let guard = self.backends.read().await;
        let heavy_prefill = profile.is_some_and(RequestProfile::is_heavy_prefill);
        let any_idle_replica = guard.iter().any(|b| {
            b.healthy.load(Ordering::Acquire)
                && !exclude_urls
                    .iter()
                    .any(|u| u.trim_end_matches('/') == b.url)
                && b.active_turns.load(Ordering::Acquire) == 0
        });
        let mut best_idx: Option<usize> = None;
        let mut best_score = f64::INFINITY;
        for (idx, backend) in guard.iter().enumerate() {
            if !backend.healthy.load(Ordering::Acquire) {
                continue;
            }
            if exclude_urls
                .iter()
                .any(|u| u.trim_end_matches('/') == backend.url)
            {
                continue;
            }
            let turns = backend.active_turns.load(Ordering::Acquire) as f64;
            let eff_tps = if heavy_prefill {
                backend.prompt_ema_tps().max(backend.ema_tps()).max(0.5)
            } else {
                backend.ema_tps().max(0.5)
            };
            let mut score = (turns + 1.0) / eff_tps;
            if heavy_prefill && backend.node_id == "master-host" {
                if turns < 2.0 || !any_idle_replica {
                    score *= 0.35;
                }
            } else if profile.is_some()
                && !heavy_prefill
                && backend.node_id != "master-host"
                && turns == 0.0
            {
                // Keep Master GPU slightly freer for heavy prefills when idle replicas exist.
                score *= 0.90;
            }
            if score < best_score {
                best_score = score;
                best_idx = Some(idx);
            }
        }
        let chosen = best_idx.map(|i| guard[i].clone())?;
        chosen.active_turns.fetch_add(1, Ordering::AcqRel);
        let turn_guard = ReplicaTurnGuard {
            active_turns: chosen.active_turns.clone(),
        };
        Some((chosen, turn_guard))
    }

    pub async fn mark_unhealthy(&self, url: &str) {
        let target = url.trim_end_matches('/');
        let guard = self.backends.read().await;
        for backend in guard.iter() {
            if backend.url == target {
                backend.healthy.store(false, Ordering::Release);
            }
        }
    }

    pub async fn update_ema_split(&self, url: &str, decode_tps: f64, prompt_tps: Option<f64>) {
        let target = url.trim_end_matches('/');
        let guard = self.backends.read().await;
        for backend in guard.iter() {
            if backend.url == target {
                backend.update_ema_split(decode_tps, prompt_tps);
                backend.healthy.store(true, Ordering::Release);
            }
        }
    }

    pub async fn snapshot_json(&self) -> Vec<serde_json::Value> {
        let guard = self.backends.read().await;
        guard
            .iter()
            .map(|b| {
                serde_json::json!({
                    "url": b.url,
                    "nodeId": b.node_id,
                    "activeTurns": b.active_turns.load(Ordering::Acquire),
                    "emaTokPerSec": round2(b.ema_tps()),
                    "promptEmaTokPerSec": round2(b.prompt_ema_tps()),
                    "healthy": b.healthy.load(Ordering::Acquire),
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct AutoDeployedReplica {
    pub node_id: String,
    pub ip: String,
    pub control_port: u16,
    pub replica_url: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebGpuQueuedTask {
    pub task_id: String,
    pub payload: serde_json::Value,
    #[serde(skip_serializing)]
    pub created_at: std::time::Instant,
}

type WebGpuReplyTx = tokio::sync::oneshot::Sender<Result<String, String>>;
type WebGpuPendingQueue =
    Arc<tokio::sync::Mutex<std::collections::VecDeque<(WebGpuQueuedTask, WebGpuReplyTx)>>>;
type WebGpuInflightMap =
    Arc<tokio::sync::Mutex<std::collections::HashMap<String, (Option<String>, WebGpuReplyTx)>>>;

#[derive(Clone, Default)]
pub struct WebGpuTaskQueue {
    pending: WebGpuPendingQueue,
    inflight: WebGpuInflightMap,
    next_id: Arc<AtomicU64>,
}

impl WebGpuTaskQueue {
    pub async fn dispatch(
        &self,
        payload: serde_json::Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let id_num = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let task_id = format!("wgpu-{}", id_num);
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut q = self.pending.lock().await;
            if q.len() >= 32 {
                return Err("WebGPU task queue full".to_string());
            }
            q.push_back((
                WebGpuQueuedTask {
                    task_id: task_id.clone(),
                    payload,
                    created_at: std::time::Instant::now(),
                },
                tx,
            ));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("WebGPU worker channel dropped".to_string()),
            Err(_) => {
                self.inflight.lock().await.remove(&task_id);
                Err("WebGPU worker task timed out".to_string())
            }
        }
    }

    pub async fn poll_next_for(&self, owner_device_id: Option<String>) -> Option<WebGpuQueuedTask> {
        let mut q = self.pending.lock().await;
        while let Some((task, tx)) = q.pop_front() {
            if task.created_at.elapsed() > Duration::from_secs(30) {
                let _ = tx.send(Err("WebGPU task expired before pickup".to_string()));
                continue;
            }
            self.inflight
                .lock()
                .await
                .insert(task.task_id.clone(), (owner_device_id, tx));
            return Some(task);
        }
        None
    }

    #[cfg(test)]
    pub async fn poll_next(&self) -> Option<WebGpuQueuedTask> {
        self.poll_next_for(None).await
    }

    pub async fn complete_for(
        &self,
        task_id: &str,
        caller_device_id: Option<&str>,
        result: Result<String, String>,
    ) -> Result<bool, &'static str> {
        let mut inflight = self.inflight.lock().await;
        if let Some(caller) = caller_device_id {
            if let Some((owner, _)) = inflight.get(task_id) {
                if owner.as_deref() != Some(caller) {
                    return Err("forbidden");
                }
            }
        }
        if let Some((_, tx)) = inflight.remove(task_id) {
            let _ = tx.send(result);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    #[cfg(test)]
    pub async fn complete(&self, task_id: &str, result: Result<String, String>) -> bool {
        self.complete_for(task_id, None, result)
            .await
            .unwrap_or(false)
    }
}

/// Grouped reload-orchestration state owned by `AppState` (decomposition
/// increment 1.1b): the job registry + active-job pointer + sequence counters +
/// assignment epoch + in-progress flag, plus the engine-stopped RAM/VRAM
/// headroom baselines that stabilize live replans during reloads. Owned by the
/// service so handlers address one cohesive unit (`state.reload.*`).
#[derive(Clone)]
pub struct ReloadState {
    pub jobs: Arc<RwLock<std::collections::HashMap<String, ReloadJob>>>,
    pub active_job: Arc<RwLock<Option<String>>>,
    pub job_seq: Arc<AtomicU64>,
    pub event_seq: Arc<AtomicU64>,
    pub assignment_epoch: Arc<AtomicU64>,
    pub in_progress: Arc<std::sync::atomic::AtomicBool>,
    pub baseline_master_vram_free_mb: Arc<RwLock<Option<f64>>>,
    pub baseline_master_ram_free_mb: Arc<RwLock<Option<f64>>>,
}

impl ReloadState {
    /// Sequence counters and the epoch start at 1 (never 0) to match the
    /// historical inline AppState construction.
    pub fn new() -> Self {
        Self {
            jobs: Arc::new(RwLock::new(std::collections::HashMap::new())),
            active_job: Arc::new(RwLock::new(None)),
            job_seq: Arc::new(AtomicU64::new(1)),
            event_seq: Arc::new(AtomicU64::new(1)),
            assignment_epoch: Arc::new(AtomicU64::new(1)),
            in_progress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            baseline_master_vram_free_mb: Arc::new(RwLock::new(None)),
            baseline_master_ram_free_mb: Arc::new(RwLock::new(None)),
        }
    }
}

/// Grouped routing/replica state owned by `AppState` (decomposition
/// increment 1.1c): upstream pool, registered replicas, auto-deployed
/// replicas, and failover URL. Handlers address one cohesive unit
/// (`state.routing.*`).
#[derive(Clone, Default)]
pub struct RoutingState {
    pub upstream_pool: UpstreamPool,
    pub registered_replicas: Arc<RwLock<Vec<(String, String, f64)>>>,
    pub auto_deployed_replicas: Arc<RwLock<Vec<AutoDeployedReplica>>>,
    pub failover_url: Arc<RwLock<Option<String>>>,
}

impl RoutingState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Grouped model state owned by `AppState` (decomposition increment 1.1d):
/// the active GGUF card, the tuning/load config, the fingerprint→path blob
/// index, and the fingerprint→(len, sha256) digest cache. Handlers address one
/// cohesive unit (`state.models.*`).
#[derive(Clone, Default)]
pub struct ModelState {
    pub active_card: Arc<RwLock<Option<GgufModelCard>>>,
    pub load_config: Arc<RwLock<ModelLoadConfig>>,
    pub indexed_model_blobs: Arc<RwLock<std::collections::HashMap<String, std::path::PathBuf>>>,
    pub blob_sha256_cache: Arc<RwLock<std::collections::HashMap<String, (u64, String)>>>,
}

impl ModelState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Grouped learning/persistence state owned by `AppState` (decomposition
/// increment 1.1e): the cluster history store + its throttled save epoch,
/// the chat session store, and the benchmark results buffer. Handlers address
/// one cohesive unit (`state.learning.*`).
#[derive(Clone, Default)]
pub struct LearningState {
    pub history: Arc<RwLock<ClusterHistoryStore>>,
    pub last_history_save_epoch_s: Arc<AtomicU64>,
    pub history_save_lock: Arc<tokio::sync::Mutex<()>>,
    pub chat_sessions: Arc<RwLock<ChatSessionStore>>,
    pub chat_sessions_save_lock: Arc<tokio::sync::Mutex<()>>,
    pub benchmarks: Arc<RwLock<Vec<serde_json::Value>>>,
}

impl LearningState {
    /// Construct from stores loaded from disk at startup (the load path owns
    /// persistence rehydration; everything else defaults). Test and default
    /// construction go through `LearningState::default()`.
    pub fn with_stores(history: ClusterHistoryStore, chat_sessions: ChatSessionStore) -> Self {
        Self {
            history: Arc::new(RwLock::new(history)),
            last_history_save_epoch_s: Arc::new(AtomicU64::new(0)),
            history_save_lock: Arc::new(tokio::sync::Mutex::new(())),
            chat_sessions: Arc::new(RwLock::new(chat_sessions)),
            chat_sessions_save_lock: Arc::new(tokio::sync::Mutex::new(())),
            benchmarks: Arc::new(RwLock::new(Vec::new())),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub registry: WorkerRegistry,
    pub engine: Arc<EngineSupervisor>,
    pub routing: RoutingState,
    pub models: ModelState,
    pub learning: LearningState,
    pub webgpu_queue: WebGpuTaskQueue,
    pub cluster_mode: Arc<RwLock<String>>,
    pub http_client: reqwest::Client,
    pub stream_http_client: reqwest::Client,
    pub api_token: Option<String>,
    pub caches: CacheStore,
    pub reload: ReloadState,
    pub pairing_codes: Arc<RwLock<std::collections::HashMap<String, PairingTicket>>>,
    /// Per-device bearer tokens issued by `/api/pairing/claim`; hashed at rest.
    pub device_tokens: crate::device_tokens::DeviceTokenStore,
    pub cluster_secret: String,
    pub boot_id: String,
    pub bind_host: String,
    pub port: u16,
}

pub fn generate_boot_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{:x}", std::process::id(), nanos)
}

pub fn resolve_model_path(value: &serde_json::Value) -> Result<String, String> {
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

pub fn cluster_state_path() -> PathBuf {
    PathBuf::from("cluster_state.json")
}

pub fn load_cluster_state() -> Option<PersistedClusterState> {
    let raw = std::fs::read_to_string(cluster_state_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub async fn save_cluster_state(state: &AppState) {
    let card = state.models.active_card.read().await.clone();
    let config = state.models.load_config.read().await.clone();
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
        static NEXT_STATE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT_STATE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let _ = tokio::task::spawn_blocking(move || {
            let path = cluster_state_path();
            let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
            if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_err() {
                if path.exists() {
                    let _ = std::fs::remove_file(&path);
                }
                if std::fs::rename(&tmp, &path).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        })
        .await;
    }
}

pub async fn cached_hardware(state: &AppState) -> hardware::HostHardwareSnapshot {
    let now = std::time::Instant::now();
    if let Some((timestamp, snapshot)) = state.caches.hw.read().await.as_ref() {
        if now.duration_since(*timestamp) < HARDWARE_CACHE_TTL {
            return snapshot.clone();
        }
    }
    // Single-flight lock prevents thundering-herd probes (powershell/nvidia-smi) on TTL expiry.
    static HW_PROBE_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let _probe_guard = HW_PROBE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let recheck = std::time::Instant::now();
    if let Some((timestamp, snapshot)) = state.caches.hw.read().await.as_ref() {
        if recheck.duration_since(*timestamp) < HARDWARE_CACHE_TTL {
            return snapshot.clone();
        }
    }
    let snapshot = tokio::task::spawn_blocking(probe_real_host_hardware)
        .await
        .unwrap_or_else(|_| probe_real_host_hardware());
    *state.caches.hw.write().await = Some((std::time::Instant::now(), snapshot.clone()));
    snapshot
}

pub async fn cached_adb_tunnels(state: &AppState) -> Vec<AdbTunnelMapping> {
    let now = std::time::Instant::now();
    if let Some((timestamp, tunnels)) = state.caches.adb.read().await.as_ref() {
        if now.duration_since(*timestamp) < ADB_CACHE_TTL {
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
    *state.caches.adb.write().await = Some((now, tunnels.clone()));
    tunnels
}

pub fn canonical_load_config_key(key: &str) -> &str {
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
        "draft_spec_type" => "draftSpecType",
        "spec_ngram_mod_n_match" => "specNgramModNMatch",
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
        "execution_topology" => "executionTopology",
        "router_mode" => "routerMode",
        "models_dir" => "modelsDir",
        "lazy_mode" => "lazyMode",
        "moe_cache_mib" => "moeCacheMib",
        "moe_cache_cpu_share" => "moeCacheCpuShare",
        "threads_batch" => "threadsBatch",
        "spec_stack_ngram_mod" => "specStackNgramMod",
        "spec_draft_p_min" => "specDraftPMin",
        "lora_adapters" => "loraAdapters",
        "kv_cache_quant_v" => "kvCacheQuantV",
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

pub fn merge_load_config(base: &ModelLoadConfig, patch: &serde_json::Value) -> ModelLoadConfig {
    let mut value = serde_json::to_value(base).unwrap_or_else(|_| serde_json::json!({}));
    if let (Some(target), Some(patch_object)) = (value.as_object_mut(), patch.as_object()) {
        let patch_touches_manual_split = patch_object
            .keys()
            .any(|k| matches!(canonical_load_config_key(k), "manualTensorSplit"));
        let patch_touches_ubatch = patch_object
            .keys()
            .any(|k| matches!(canonical_load_config_key(k), "ubatchSize"));
        let patch_sets_auto = patch_object
            .iter()
            .find(|(k, _)| canonical_load_config_key(k) == "executionTopology")
            .and_then(|(_, v)| v.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("auto"));
        for (key, item) in patch_object {
            let canonical = canonical_load_config_key(key);
            if canonical != key {
                target.remove(key);
            }
            target.insert(canonical.to_string(), item.clone());
        }
        // Switching back to Auto without supplying a manual split must clear any
        // leftover manualTensorSplit from an earlier ShardedRpcLayer reload.
        if patch_sets_auto && !patch_touches_manual_split {
            target.insert("manualTensorSplit".to_string(), serde_json::Value::Null);
        }
        let mut merged: ModelLoadConfig = serde_json::from_value(value).unwrap_or_else(|err| {
            tracing::warn!(error = %err, "Failed to deserialize merged ModelLoadConfig; retaining previous config");
            base.clone()
        });
        // Preserve the internal auto-Vulkan `-ub 16` marker across partial patches that do not
        // explicitly override `ubatchSize`, so pure-CUDA large MoE still promotes to `-ub 512`.
        if !patch_touches_ubatch {
            merged.ubatch_size_auto_vulkan = base.ubatch_size_auto_vulkan;
        }
        return merged;
    }
    serde_json::from_value(value).unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Failed to deserialize merged ModelLoadConfig; retaining previous config");
        base.clone()
    })
}

pub fn measured_mem_bw_gbps() -> f64 {
    hardware::measure_host_mem_bw_gbps()
}

pub async fn inspect_context(state: &AppState) -> (u32, String) {
    let config = state.models.load_config.read().await;
    (config.context_length, config.kv_cache_quant.clone())
}

/// OpenAI-compatible `/v1/chat/completions` proxy with:
/// - Honest HTTP 503 when no live `llama-server` / upstream engine is active
/// - Turn-boundary guard so reloads never sever active generation turns
/// - Full `image_url`, `tools`, `tool_choice`, `delta.tool_calls`, and `reasoning_content` passthrough
/// - 10-second SSE `: keepalive\n\n` heartbeats during long prompt prefills
pub async fn sync_upstream_pool_from_state(state: &AppState) {
    let status = state.engine.status().await;
    let failover = state.routing.failover_url.read().await.clone();
    let replicas = state.routing.registered_replicas.read().await.clone();
    let auto_replicas = state.routing.auto_deployed_replicas.read().await.clone();
    let mut entries: Vec<(String, String, f64)> = Vec::new();
    if let Some(url) = status.upstream_url {
        entries.push((url, "master-host".to_string(), 15.0));
    }
    for rep in auto_replicas {
        entries.push((rep.replica_url, rep.node_id, 10.0));
    }
    for rep in replicas {
        entries.push(rep);
    }
    if let Some(furl) = failover {
        entries.push((furl, "failover".to_string(), 5.0));
    }
    state.routing.upstream_pool.sync_backends(entries).await;
}

pub fn model_card_to_preset(card: &GgufModelCard) -> serde_json::Value {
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
        "lazyEngramMb": card.lazy_engram_mb,
        "lazyEngramExternal": card.lazy_engram_external,
        "suggestedDrafts": gguf::find_suggested_draft_paths(
            PathBuf::from(&card.path).as_path(),
            &card.vocab_hash,
            card.vocab_size,
        ),
        "perLayerProfiles": per_layer_profiles,
    })
}

pub async fn collect_nodes(state: &AppState) -> Vec<LiveNodeInput> {
    let hw = cached_hardware(state).await;
    let eng_running = state.engine.status().await.running;
    let reloading = state.reload.in_progress.load(Ordering::Acquire);
    let (effective_vram_free_mb, effective_ram_free_mb) = if !eng_running && !reloading {
        if *state.reload.baseline_master_vram_free_mb.read().await != Some(hw.vram_free_mb) {
            *state.reload.baseline_master_vram_free_mb.write().await = Some(hw.vram_free_mb);
        }
        if *state.reload.baseline_master_ram_free_mb.read().await != Some(hw.available_ram_mb) {
            *state.reload.baseline_master_ram_free_mb.write().await = Some(hw.available_ram_mb);
        }
        (hw.vram_free_mb, hw.available_ram_mb)
    } else {
        let base_vram = *state.reload.baseline_master_vram_free_mb.read().await;
        let base_ram = *state.reload.baseline_master_ram_free_mb.read().await;
        (
            base_vram.unwrap_or(hw.vram_free_mb).max(hw.vram_free_mb),
            base_ram
                .unwrap_or(hw.available_ram_mb)
                .max(hw.available_ram_mb),
        )
    };
    let master_os = match hw.os_name.as_str() {
        "windows" => NodeOs::Windows,
        _ => NodeOs::Linux,
    };
    let disk_read_estimate = state
        .models
        .active_card
        .read()
        .await
        .as_ref()
        .and_then(|card| PathBuf::from(&card.path).parent().map(|p| p.to_path_buf()))
        .map(|directory| hardware::cached_disk_read_estimate(&directory))
        .unwrap_or_default();
    let master_cpu_tflops = hardware::cached_cpu_compute_tflops(hw.big_cores).0;
    let master_vram_shared_ram = hw.vram_total_mb > 0.0
        && !hw.local_gpus.is_empty()
        && !hw.local_gpus.iter().any(|g| g.is_discrete);
    let mut nodes = vec![LiveNodeInput {
        node_id: "master-host".to_string(),
        label: format!("{} (Master)", hw.hostname),
        is_master: true,
        os: master_os,
        ip: "127.0.0.1".to_string(),
        rpc_port: 50052,
        transport: LinkTransport::Local,
        total_ram_mb: hw.total_ram_mb,
        available_ram_mb: effective_ram_free_mb,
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
        disk_read_seq_mbps: disk_read_estimate.sequential_mbps,
        disk_read_rnd_mbps: disk_read_estimate.random_mbps,
        compute_tflops: {
            let cpu_tflops = master_cpu_tflops;
            if hw.vram_total_mb > 0.0 {
                let has_discrete = hw.local_gpus.iter().any(|g| g.is_discrete);
                if has_discrete {
                    (cpu_tflops * 4.0).clamp(12.0, 64.0)
                } else {
                    (cpu_tflops * 2.0).clamp(6.0, 32.0)
                }
            } else {
                cpu_tflops
            }
        },
        cpu_compute_tflops: Some(master_cpu_tflops),
        vram_shared_ram: master_vram_shared_ram,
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
    let mut workers = state.registry.active_verified_workers_with_meta().await;
    workers.sort_by(|a, b| a.0.node_id.cmp(&b.0.node_id));
    for (mut worker, backend_meta) in workers {
        if !seen_nodes.insert(worker.node_id.clone()) {
            continue;
        }
        if let Some(backend) = backend_meta.filter(|s| !s.trim().is_empty()) {
            worker.backend_type = Some(backend);
        }
        if worker.os == NodeOs::Android && worker.vram_total_mb > 0.0 {
            worker.vram_shared_ram = true;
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

pub fn thermal_ui(state: planner::ThermalState) -> serde_json::Value {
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

pub fn plan_to_ui(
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
        "estimatedClusterTokPerSec": plan.estimated_cluster_tok_per_sec,
        "lazyEngramMb": plan.lazy_engram_mb,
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
            "Using {:.0} of {:.0} MB safe pool for {:.0} MB model (coverage {:.0}%); effective context {} tokens; fit verdict {}; overflow {:.0} MB; degraded fallback: {}; master-only coverage {:.0}% (solo fit: {}).",
            plan.nodes.iter().map(|n| n.alloc_mb).sum::<f64>(),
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

pub const SNAPSHOT_TTL: Duration = Duration::from_secs(3);
/// Worker heartbeats reuse a slightly stale snapshot so telemetry refreshes do not
/// trigger a full planner/tuning rebuild for every worker every 5 seconds.
pub const REGISTER_SNAPSHOT_MAX_AGE: Duration = Duration::from_secs(10);

pub async fn invalidate_snapshot_cache(state: &AppState) {
    state.caches.invalidate_snapshot().await;
}

fn snapshot_etag_bytes(bytes: &[u8]) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3u64);
    }
    format!("\"{:x}\"", hash)
}

pub fn snapshot_etag(value: &serde_json::Value) -> String {
    snapshot_etag_bytes(value.to_string().as_bytes())
}

pub fn if_none_match_matches(header_value: Option<&str>, etag: &str) -> bool {
    let Some(raw) = header_value else {
        return false;
    };
    raw.split(',').map(str::trim).any(|candidate| {
        candidate == "*"
            || candidate == etag
            || candidate
                .strip_prefix("W/")
                .map(|v| v == etag)
                .unwrap_or(false)
    })
}

pub fn compute_snapshot_plan(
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
            .unwrap_or("RPC fallback active - running master-only")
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

async fn compute_snapshot_value(state: &AppState) -> serde_json::Value {
    let eng = state.engine.status().await;
    let card = state.models.active_card.read().await.clone();
    let cfg = state.models.load_config.read().await.clone();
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
        let learned = lookup_learned_profile(state, card, &nodes, &cfg).await;
        learned_profile = learned
            .as_ref()
            .map(|p| serde_json::to_value(p).unwrap_or(serde_json::Value::Null))
            .unwrap_or(serde_json::Value::Null);
        let assignment_epoch = state.reload.assignment_epoch.load(Ordering::Relaxed);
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
                "workerVmSwapMb": node.worker_vm_swap_mb,
                "recentLmkKill": node.recent_lmk_kill,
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
            "detectedLlamaBin": hardware::resolve_llama_server_binary(
                cfg.binary_path.as_deref(),
                Some(&cfg.windows_accelerator),
            ),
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
        "assignmentEpoch": state.reload.assignment_epoch.load(Ordering::Relaxed),
        "simulationConfig": default_simulation_config(),
        "vmLabProcesses": [],
        "lastVmVerificationReport": serde_json::Value::Null,
        "updatedAt": iso8601_now(),
    });
    snapshot
}

async fn build_snapshot_entry_with_max_age(state: &AppState, max_age: Duration) -> SnapshotEntry {
    if let Some(entry) = state.caches.cached_snapshot(max_age).await {
        return entry;
    }
    let _build_guard = state.caches.snapshot_build.lock().await;
    if let Some(entry) = state.caches.cached_snapshot(max_age).await {
        return entry;
    }
    let value = compute_snapshot_value(state).await;
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let etag = snapshot_etag_bytes(&body);
    let entry = SnapshotEntry {
        created: Instant::now(),
        value: Arc::new(value),
        etag,
        body: bytes::Bytes::from(body),
    };
    *state.caches.snapshot.write().await = Some(entry.clone());
    entry
}

/// Build (or reuse a fresh) snapshot together with its precomputed ETag and JSON body.
pub async fn build_snapshot_entry(state: &AppState) -> SnapshotEntry {
    build_snapshot_entry_with_max_age(state, SNAPSHOT_TTL).await
}

/// Reuse a snapshot up to `max_age` old; used by worker heartbeats to avoid
/// rebuilding the full plan for every registration refresh.
pub async fn build_snapshot_reusing_stale(state: &AppState, max_age: Duration) -> SnapshotEntry {
    build_snapshot_entry_with_max_age(state, max_age).await
}

pub async fn build_snapshot(state: &AppState) -> serde_json::Value {
    (*build_snapshot_entry(state).await.value).clone()
}

pub fn pairing_host_for_state(state: &AppState) -> String {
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

pub fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Friendly link-type string used in plan/audit payloads; mirrors the TS `LinkTransport` mapping.
pub fn link_type_str(t: &LinkTransport) -> &'static str {
    match t {
        LinkTransport::Local => "Local",
        LinkTransport::Thunderbolt4 => "Thunderbolt 4 / USB4",
        LinkTransport::Ethernet10G => "Ethernet 10G",
        LinkTransport::Ethernet25G => "Ethernet 2.5G",
        LinkTransport::Ethernet1G => "Ethernet 1G Switch",
        LinkTransport::UsbC32 => "USB-C 3.2 SuperSpeed",
        LinkTransport::UsbC => "USB-C Tunnel",
        LinkTransport::UsbRndis => "USB RNDIS",
        LinkTransport::Wifi5G => "Wi-Fi 5GHz",
        LinkTransport::WifiLan => "Wi-Fi LAN",
        LinkTransport::Wifi24G => "Wi-Fi 2.4GHz Rescue",
        LinkTransport::WebGPU => "WebGPU Browser",
    }
}

/// Transport priority rank mirroring `getTransportPriorityRank` in starClusterPlanner.ts.
pub fn transport_priority_rank(link_type: &str) -> i64 {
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
pub fn network_link_grade(is_master: bool, rtt_p95_ms: f64, pkt_loss_pct: f64) -> &'static str {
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
