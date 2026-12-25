use crate::dto::*;
use crate::gguf::{inspect_gguf_file, GgufModelCard};
use crate::history::{self};
use crate::planner::{
    self, compute_cluster_plan, validate_lora_adapters_for_emission,
    validate_model_node_compatibility, LiveNodeInput, ModelLoadConfig,
};
use crate::routes::cluster::{is_worker_load_ready, query_worker_control_status};
use crate::speculative::{
    resolve_draft_spec_type, validate_draft_spec_compatibility, validate_draft_vocab,
    SpeculativeMode,
};
use crate::state::*;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::StreamExt;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

pub async fn inspect_gguf_handler(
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
            let mut cfg = state.models.load_config.read().await.clone();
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
            register_indexed_model_blob(&state, &card).await;
            *state.models.active_card.write().await = Some(card.clone());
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

#[allow(clippy::too_many_arguments)]
async fn record_worker_control_failure(
    state: &AppState,
    node: &LiveNodeInput,
    epoch: u64,
    plan: &planner::ClusterPlanOutput,
    card: &GgufModelCard,
    layer_start: i32,
    layer_end: i32,
    assigned_layers: u32,
    stage_label: &str,
    err: Box<(String, String, Option<planner::WorkerLoadState>)>,
    invalidate_cache: bool,
) -> (String, String) {
    let (code, msg, maybe_ls) = *err;
    let fail_ls = maybe_ls.unwrap_or_else(|| planner::WorkerLoadState {
        assignment_epoch: epoch,
        model_fingerprint: plan.model_fingerprint.clone(),
        engine_fingerprint: plan.engine_fingerprint.clone(),
        model_id: card.basename.clone(),
        phase: planner::WorkerLoadPhase::Failed,
        layer_start,
        layer_end,
        assigned_layers,
        resident_shard_mb: 0.0,
        disk_cache_mb: 0.0,
        resident_layers_verified: false,
        native_rpc_ready: node.native_rpc_ready,
        verification_status: Some("failed".to_string()),
        compute_latency_ms: None,
        compute_checksum: None,
        error_code: Some(code),
        error_detail: Some(msg.clone()),
        updated_at_ms: 0,
    });
    state
        .registry
        .set_worker_load_state(&node.node_id, fail_ls)
        .await;
    if invalidate_cache {
        invalidate_snapshot_cache(state).await;
    }
    (
        node.node_id.clone(),
        format!("Worker {} {} failed: {}", node.node_id, stage_label, msg),
    )
}

pub async fn post_worker_control(
    state: &AppState,
    node_id: &str,
    ip: &str,
    ctrl_port: u16,
    endpoint: &str,
    payload: &serde_json::Value,
    timeout: Duration,
) -> Result<planner::WorkerLoadState, Box<(String, String, Option<planner::WorkerLoadState>)>> {
    let url = format!("http://{}:{}{}", ip, ctrl_port, endpoint);
    // Present the per-device worker-control token (never the master's global
    // admin bearer token). A missing token means the worker is unpaired/legacy;
    // send no Authorization header so fail-closed workers reject it cleanly.
    let worker_token = state
        .device_tokens
        .worker_control_token_for_node(node_id)
        .await;
    if worker_token.is_none() {
        tracing::debug!(
            "No worker-control token bound for node {}; sending {} without worker-control auth",
            node_id,
            endpoint
        );
    }
    // ADB reverse/forward tunnels and the Android control listener can briefly disappear
    // during a reload. Retry transport failures instead of dropping the worker and falling
    // back to master-only inference on a single transient connection error.
    let mut last_send_error = None;
    let mut resp = None;
    for attempt in 0..3u32 {
        let mut req = state.http_client.post(&url).timeout(timeout).json(payload);
        if let Some(ref token) = worker_token {
            req = req.bearer_auth(token);
        }
        match req.send().await {
            Ok(response) => {
                resp = Some(response);
                break;
            }
            Err(error) => {
                last_send_error = Some(error);
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
                }
            }
        }
    }
    let resp = resp.ok_or_else(|| {
        (
            "WORKER_UNREACHABLE".to_string(),
            format!(
                "{} unreachable after 3 attempts: {}",
                url,
                last_send_error
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "unknown transport error".to_string())
            ),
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
        return Err(Box::new((err_code, err_msg, load_state)));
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
            return Err(Box::new(("VERIFY_FAILED".to_string(), err_msg, load_state)));
        }
    }
    load_state.ok_or_else(|| {
        Box::new((
            "WORKER_INVALID_RESPONSE".to_string(),
            format!("{} omitted loadState", endpoint),
            None,
        ))
    })
}

pub async fn rollback_worker_allocations(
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
            &node.node_id,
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

pub fn reload_event(state: &AppState, phase: &str, pct: u8, message: &str) {
    let event_seq = state.reload.event_seq.fetch_add(1, Ordering::Relaxed);
    let event = serde_json::json!({
        "type": "reload",
        "phase": phase,
        "pct": pct,
        "message": message,
        "seq": event_seq,
    });
    let _ = state.engine.events_tx.send(event.to_string());
}

pub async fn set_reload_job(
    state: &AppState,
    id: &str,
    status: &str,
    pct: u8,
    phase: &str,
    message: &str,
) {
    let mut jobs = state.reload.jobs.write().await;
    if let Some(job) = jobs.get_mut(id) {
        job.status = status.to_string();
        job.pct = pct;
        job.phase = phase.to_string();
        job.message = message.to_string();
    }
}

pub async fn report_reload_progress(
    state: &AppState,
    id: Option<&str>,
    phase: &str,
    pct: u8,
    message: &str,
) {
    reload_event(state, phase, pct, message);
    let job_id = match id {
        Some(id) => Some(id.to_string()),
        None => state.reload.active_job.read().await.clone(),
    };
    if let Some(id) = job_id {
        set_reload_job(state, &id, "running", pct, phase, message).await;
    }
}

struct ActiveJobGuard {
    active_job: Arc<tokio::sync::RwLock<Option<String>>>,
    job_id: String,
    disarmed: bool,
}

impl ActiveJobGuard {
    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let active_job = Arc::clone(&self.active_job);
        let job_id = self.job_id.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let mut active = active_job.write().await;
                if active.as_deref() == Some(job_id.as_str()) {
                    *active = None;
                }
            });
        }
    }
}

async fn clear_active_job(state: &AppState, job_id: &str) {
    let mut active = state.reload.active_job.write().await;
    if active.as_deref() == Some(job_id) {
        *active = None;
    }
}

async fn is_reload_cancelled(state: &AppState, job_id: Option<&str>) -> bool {
    let Some(id) = job_id else {
        return false;
    };
    let active_matches = state.reload.active_job.read().await.as_deref() == Some(id);
    if !active_matches {
        return true;
    }
    state
        .reload
        .jobs
        .read()
        .await
        .get(id)
        .is_some_and(|job| job.phase == "stopped")
}

pub async fn reload_model_handler(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    Json(req): Json<ReloadModelRequest>,
) -> Response {
    let wait = params
        .get("wait")
        .map(|value| value == "true")
        .unwrap_or(false);

    // Atomically check-and-reserve `active_job` under a single write lock so
    // concurrent async and `?wait=true` reloads can never collide.
    let job_seq = state.reload.job_seq.fetch_add(1, Ordering::Relaxed);
    let id = format!("reload-{}", job_seq);
    {
        let mut active = state.reload.active_job.write().await;
        if let Some(active_id) = active.clone() {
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
        *active = Some(id.clone());
    }
    let mut job_guard = ActiveJobGuard {
        active_job: Arc::clone(&state.reload.active_job),
        job_id: id.clone(),
        disarmed: false,
    };

    {
        let mut jobs = state.reload.jobs.write().await;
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

    if wait {
        let (status, Json(body)) = perform_reload_for_job(state.clone(), req, Some(&id)).await;
        let ok = status.is_success();
        let message = body
            .get("message")
            .or_else(|| body.get("error"))
            .and_then(|value| value.as_str())
            .unwrap_or("Reload finished")
            .to_string();
        let cancelled = is_reload_cancelled(&state, Some(&id)).await;
        if !cancelled {
            let (phase, pct, job_status) = if ok {
                ("ready", 100u8, "ok")
            } else {
                ("error", 100u8, "error")
            };
            set_reload_job(&state, &id, job_status, pct, phase, &message).await;
            reload_event(&state, phase, pct, &message);
        }
        clear_active_job(&state, &id).await;
        job_guard.disarm();
        return (status, Json(body)).into_response();
    }

    // Ownership transfers into the spawned task's drop guard.
    job_guard.disarm();
    let background_state = state.clone();
    let background_job_id = id.clone();
    tokio::spawn(async move {
        let mut bg_guard = ActiveJobGuard {
            active_job: Arc::clone(&background_state.reload.active_job),
            job_id: background_job_id.clone(),
            disarmed: false,
        };
        let (status, Json(body)) =
            perform_reload_for_job(background_state.clone(), req, Some(&background_job_id)).await;
        let ok = status.is_success();
        let message = body
            .get("message")
            .or_else(|| body.get("error"))
            .and_then(|value| value.as_str())
            .unwrap_or("Reload finished")
            .to_string();
        if !is_reload_cancelled(&background_state, Some(&background_job_id)).await {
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
        }
        clear_active_job(&background_state, &background_job_id).await;
        bg_guard.disarm();
    });

    Json(serde_json::json!({ "ok": true, "jobId": id, "status": "running" })).into_response()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GgufCacheKey {
    path: String,
    file_len: u64,
    modified_ns: u128,
    context_length: u32,
    kv_cache_quant: String,
}

fn gguf_cache() -> &'static std::sync::Mutex<std::collections::HashMap<GgufCacheKey, GgufModelCard>>
{
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<GgufCacheKey, GgufModelCard>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn gguf_cache_key(
    path: &std::path::Path,
    context_length: u32,
    kv_cache_quant: &str,
) -> Option<GgufCacheKey> {
    let meta = std::fs::metadata(path).ok()?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(GgufCacheKey {
        path: path.to_string_lossy().into_owned(),
        file_len: meta.len(),
        modified_ns,
        context_length,
        kv_cache_quant: kv_cache_quant.to_ascii_lowercase(),
    })
}

pub async fn inspect_gguf_async(
    path: PathBuf,
    context_length: u32,
    kv_cache_quant: String,
) -> Result<GgufModelCard, String> {
    if let Some(key) = gguf_cache_key(&path, context_length, &kv_cache_quant) {
        if let Some(cached) = gguf_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .cloned()
        {
            return Ok(cached);
        }
        let card = tokio::task::spawn_blocking(move || {
            inspect_gguf_file(&path, context_length, &kv_cache_quant)
        })
        .await
        .map_err(|e| format!("GGUF inspect task failed: {}", e))??;
        let mut map = gguf_cache().lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= 64 {
            map.clear();
        }
        map.insert(key, card.clone());
        return Ok(card);
    }
    tokio::task::spawn_blocking(move || inspect_gguf_file(&path, context_length, &kv_cache_quant))
        .await
        .map_err(|e| format!("GGUF inspect task failed: {}", e))?
}

pub(super) async fn validate_load_config_for_card(
    card: &GgufModelCard,
    cfg: &ModelLoadConfig,
) -> Result<(), String> {
    let draft_type = resolve_draft_spec_type(
        cfg.draft_spec_type.as_deref(),
        cfg.draft_model_path.as_deref(),
    )?;
    if cfg.speculative_mode == SpeculativeMode::ExternalDraft {
        if let Some(draft_path) = cfg
            .draft_model_path
            .as_deref()
            .filter(|path| !path.trim().is_empty())
        {
            let draft_card =
                inspect_gguf_async(PathBuf::from(draft_path), 4096, "q8_0".to_string())
                    .await
                    .map_err(|error| format!("Draft GGUF inspect failed: {}", error))?;
            let check = validate_draft_vocab(card, &draft_card);
            if !check.compatible {
                return Err(check.reason);
            }
            validate_draft_spec_compatibility(draft_type, &draft_card.architecture)?;
        }
    }
    validate_lora_adapters_for_emission(&cfg.lora_adapters)?;
    for adapter in &cfg.lora_adapters {
        let path = adapter.path.trim();
        if !PathBuf::from(path).is_file() {
            return Err(format!("LoRA adapter is not an existing file: {}", path));
        }
    }
    Ok(())
}

async fn perform_reload_for_job(
    state: AppState,
    req: ReloadModelRequest,
    job_id: Option<&str>,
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
    let current_cfg = state.models.load_config.read().await.clone();
    let (cfg, card): (ModelLoadConfig, GgufModelCard) = match req.config {
        Some(patch) => {
            let merged = merge_load_config(&current_cfg, &patch);
            let card = match inspect_gguf_async(
                PathBuf::from(&model_path),
                merged.context_length,
                merged.kv_cache_quant.clone(),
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
            (merged, card)
        }
        None => {
            // Inspect GGUF once; `compute_cluster_plan` rescales KV cache footprints
            // from `card.profiled_context` / `card.profiled_kv_quant` automatically.
            let (ctx, kvq) = inspect_context(&state).await;
            let card = match inspect_gguf_async(PathBuf::from(&model_path), ctx, kvq).await {
                Ok(c) => c,
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({ "ok": false, "error": e })),
                    );
                }
            };
            let derived = ModelLoadConfig::for_card(&card);
            (derived, card)
        }
    };
    report_reload_progress(&state, job_id, "inspecting", 15, "GGUF header inspected").await;

    let enforce_fit = req.enforce_fit.unwrap_or(false);
    let reload_started = std::time::Instant::now();
    let result = execute_transactional_reload_for_job(state, card, cfg, enforce_fit, job_id).await;
    crate::metrics::reloads_total_inc();
    crate::metrics::reload_duration_observe(reload_started.elapsed().as_secs_f64());
    result
}

pub async fn lookup_learned_profile(
    state: &AppState,
    card: &GgufModelCard,
    nodes: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
) -> Option<history::LearnedProfile> {
    if state.learning.history.read().await.profiles.is_empty() {
        return None;
    }
    let probe_plan = compute_cluster_plan(card, nodes, cfg, None);
    let fp_key = history::profile_key_for_plan(
        &probe_plan.model_fingerprint,
        &probe_plan.topology_fingerprint,
    );
    let legacy_key = format!("{}:{}nodes", card.architecture, nodes.len());
    let guard = state.learning.history.read().await;
    guard
        .profiles
        .get(&fp_key)
        .or_else(|| guard.profiles.get(&legacy_key))
        .cloned()
}

pub async fn execute_transactional_reload(
    state: AppState,
    card: GgufModelCard,
    cfg: ModelLoadConfig,
    enforce_fit: bool,
) -> (StatusCode, Json<serde_json::Value>) {
    execute_transactional_reload_for_job(state, card, cfg, enforce_fit, None).await
}

async fn execute_transactional_reload_for_job(
    state: AppState,
    card: GgufModelCard,
    cfg: ModelLoadConfig,
    enforce_fit: bool,
    job_id: Option<&str>,
) -> (StatusCode, Json<serde_json::Value>) {
    if let Err(error) = validate_load_config_for_card(&card, &cfg).await {
        report_reload_progress(&state, None, "error", 100, &error).await;
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "ok": false, "error": error })),
        );
    }
    if let Some(directory) = PathBuf::from(&card.path).parent() {
        crate::hardware::schedule_disk_read_probe(directory);
    }
    let mut nodes = collect_nodes(&state).await;
    // collect_nodes reads the previously active card. Use the reload target's filesystem instead;
    // a pending first probe yields None and preserves the pre-disk-cost fallback for this reload.
    let disk_read_estimate = PathBuf::from(&card.path)
        .parent()
        .map(crate::hardware::cached_disk_read_estimate)
        .unwrap_or_default();
    if let Some(master) = nodes.iter_mut().find(|node| node.is_master) {
        master.disk_read_seq_mbps = disk_read_estimate.sequential_mbps;
        master.disk_read_rnd_mbps = disk_read_estimate.random_mbps;
    }
    let learned = lookup_learned_profile(&state, &card, &nodes, &cfg).await;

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

    struct ReloadInProgressGuard {
        flag: Arc<std::sync::atomic::AtomicBool>,
    }
    impl Drop for ReloadInProgressGuard {
        fn drop(&mut self) {
            self.flag.store(false, Ordering::Release);
        }
    }
    state.reload.in_progress.store(true, Ordering::Release);
    let _reload_guard = ReloadInProgressGuard {
        flag: Arc::clone(&state.reload.in_progress),
    };

    let binary = crate::hardware::resolve_llama_server_binary(
        cfg.binary_path.as_deref(),
        Some(&cfg.windows_accelerator),
    );
    // Advisory CUDA validation: when the configured accelerator requests CUDA but
    // the resolved binary does not report CUDA/cuBLAS in `--version`, warn loudly
    // instead of silently degrading to CPU/Vulkan inference. Non-fatal: dynamic
    // backend builds may legitimately omit the marker, so this is telemetry, not
    // a hard gate.
    let accelerator_requests_cuda = cfg
        .windows_accelerator
        .to_ascii_uppercase()
        .contains("CUDA")
        || cfg.linux_accelerator.to_ascii_uppercase().contains("CUDA");
    if accelerator_requests_cuda {
        let bin_for_check = binary.clone();
        let has_cuda = tokio::task::spawn_blocking(move || {
            crate::hardware::binary_has_cuda_support(&bin_for_check)
        })
        .await
        .unwrap_or(false);
        if !has_cuda {
            let msg = format!(
                "Configured accelerator requests CUDA but `{binary}` does not report CUDA/cuBLAS support; \
                 inference will fall back to Vulkan/CPU. Install a CUDA-enabled llama-server build or set \
                 binaryPath to one."
            );
            tracing::warn!("{msg}");
            report_reload_progress(&state, None, "planning", 45, &msg).await;
        }
    }
    let epoch = state.reload.assignment_epoch.fetch_add(1, Ordering::AcqRel) + 1;
    report_reload_progress(&state, None, "planning", 45, "Layer placement planned").await;
    register_indexed_model_blob(&state, &card).await;
    unload_auto_deployed_replicas(&state).await;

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
    let control_targets: Vec<(LiveNodeInput, planner::PlannedNodeAllocation, u16)> =
        assigned_control_workers
            .iter()
            .filter_map(|(node, alloc)| {
                let ctrl_port = node.control_port.filter(|p| *p > 0)?;
                Some((node.clone(), alloc.clone(), ctrl_port))
            })
            .collect();
    if !control_targets.is_empty() {
        report_reload_progress(
            &state,
            None,
            "workers",
            55,
            "Preparing and loading distributed worker shards",
        )
        .await;
        // Track every worker entering staging so rollback covers all in-flight allocations.
        for (node, alloc, _) in &control_targets {
            prepared_workers.push((node.clone(), alloc.clone()));
        }
        // Stage all workers concurrently (`prepare -> load -> verify -> status`) so a
        // multi-worker reload completes in max(t_i) instead of sum(t_i), abort remaining
        // stages promptly when any peer fails or the job is cancelled, and invalidate
        // the snapshot cache once when the batch finishes instead of 3x per worker.
        let stage_aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stage_futs = control_targets.into_iter().map(|(node, alloc, ctrl_port)| {
            let state = state.clone();
            let plan = plan.clone();
            let card = card.clone();
            let stage_aborted = stage_aborted.clone();
            async move {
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

                let prep_res = post_worker_control(
                    &state,
                    &node.node_id,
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
                    Err(err) => {
                        stage_aborted.store(true, Ordering::Release);
                        return Err(record_worker_control_failure(
                            &state,
                            &node,
                            epoch,
                            &plan,
                            &card,
                            layer_start,
                            layer_end,
                            alloc.layer_count,
                            "prepare",
                            err,
                            false,
                        )
                        .await);
                    }
                }

                if stage_aborted.load(Ordering::Acquire)
                    || is_reload_cancelled(&state, job_id).await
                {
                    return Err((
                        node.node_id.clone(),
                        format!(
                            "Aborted staging {} before load due to peer failure or cancellation",
                            node.node_id
                        ),
                    ));
                }

                let load_res = post_worker_control(
                    &state,
                    &node.node_id,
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
                    }
                    Err(err) => {
                        stage_aborted.store(true, Ordering::Release);
                        return Err(record_worker_control_failure(
                            &state,
                            &node,
                            epoch,
                            &plan,
                            &card,
                            layer_start,
                            layer_end,
                            alloc.layer_count,
                            "load",
                            err,
                            false,
                        )
                        .await);
                    }
                }

                if stage_aborted.load(Ordering::Acquire)
                    || is_reload_cancelled(&state, job_id).await
                {
                    return Err((
                        node.node_id.clone(),
                        format!(
                            "Aborted staging {} before verify due to peer failure or cancellation",
                            node.node_id
                        ),
                    ));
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
                    &node.node_id,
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
                    }
                    Err(err) => {
                        stage_aborted.store(true, Ordering::Release);
                        return Err(record_worker_control_failure(
                            &state,
                            &node,
                            epoch,
                            &plan,
                            &card,
                            layer_start,
                            layer_end,
                            alloc.layer_count,
                            "compute verify",
                            err,
                            false,
                        )
                        .await);
                    }
                }

                let verified_ls = query_worker_control_status(&state, &node).await;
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
                }
                if !valid {
                    stage_aborted.store(true, Ordering::Release);
                    return Err((
                        node.node_id.clone(),
                        format!(
                            "Worker {} failed readiness verification for epoch {} / {}",
                            node.node_id, epoch, plan.model_fingerprint
                        ),
                    ));
                }
                Ok(())
            }
        });
        let stage_results = futures_util::future::join_all(stage_futs).await;
        invalidate_snapshot_cache(&state).await;
        let mut errors: Vec<(String, String)> =
            stage_results.into_iter().filter_map(Result::err).collect();
        if !errors.is_empty() {
            if errors.len() > 1 {
                tracing::warn!(
                    count = errors.len(),
                    workers = ?errors.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                    "Multiple workers failed during parallel reload staging"
                );
            }
            worker_failure = Some(errors.remove(0));
        }
    }

    if is_reload_cancelled(&state, job_id).await {
        rollback_worker_allocations(
            &state,
            &prepared_workers,
            &card,
            &plan,
            epoch,
            None,
            "reload_cancelled_by_stop",
        )
        .await;
        invalidate_snapshot_cache(&state).await;
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "cancelled": true,
                "error": "Reload cancelled by engine stop",
            })),
        );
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
        let drain_grace = Duration::from_secs(
            std::env::var("SILICA_ENGINE_RELOAD_DRAIN_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|secs| *secs > 0)
                .unwrap_or(2),
        );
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
                    drain_grace,
                    Some(reason.clone()),
                    // Master-only degraded fallback: no RPC workers to wait on,
                    // so the engine's env ready-timeout floor applies.
                    None,
                )
                .await
            {
                *state.models.active_card.write().await = Some(card.clone());
                *state.models.load_config.write().await = cfg;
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

    if is_reload_cancelled(&state, job_id).await {
        rollback_worker_allocations(
            &state,
            &prepared_workers,
            &card,
            &plan,
            epoch,
            None,
            "reload_cancelled_by_stop",
        )
        .await;
        invalidate_snapshot_cache(&state).await;
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "ok": false,
                "cancelled": true,
                "error": "Reload cancelled by engine stop",
            })),
        );
    }

    report_reload_progress(&state, job_id, "spawning", 65, "Starting llama-server").await;
    let drain_grace = Duration::from_secs(
        std::env::var("SILICA_ENGINE_RELOAD_DRAIN_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|secs| *secs > 0)
            .unwrap_or(2),
    );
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
    let reload_res = if cfg.router_mode {
        if let Some(ref dir) = cfg.models_dir {
            if !dir.trim().is_empty() && rpc_worker_count == 0 {
                state
                    .engine
                    .hot_reload_router_mode(
                        &binary,
                        dir.trim(),
                        2,
                        plan.effective_context,
                        drain_grace,
                        Some(startup_timeout),
                    )
                    .await
            } else {
                state
                    .engine
                    .hot_reload_llama_server(
                        &binary,
                        plan.cli_args.clone(),
                        card.name.clone(),
                        card.mmproj_path.is_some(),
                        drain_grace,
                        Some(startup_timeout),
                    )
                    .await
            }
        } else {
            state
                .engine
                .hot_reload_llama_server(
                    &binary,
                    plan.cli_args.clone(),
                    card.name.clone(),
                    card.mmproj_path.is_some(),
                    drain_grace,
                    Some(startup_timeout),
                )
                .await
        }
    } else {
        state
            .engine
            .hot_reload_llama_server(
                &binary,
                plan.cli_args.clone(),
                card.name.clone(),
                card.mmproj_path.is_some(),
                drain_grace,
                Some(startup_timeout),
            )
            .await
    };
    match reload_res {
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
            *state.models.active_card.write().await = Some(card.clone());
            *state.models.load_config.write().await = cfg.clone();
            if cfg.execution_topology == planner::ExecutionTopology::ReplicaPool
                && !status.rpc_fallback_active
            {
                deploy_replicas_for_pool(&state, &card, &nodes, &cfg, &plan).await;
            }
            sync_upstream_pool_from_state(&state).await;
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

pub async fn reload_job_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let job = state.reload.jobs.read().await.get(&id).cloned();
    match job {
        Some(job) => Json(serde_json::json!({ "ok": true, "job": job })).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Reload job not found" })),
        )
            .into_response(),
    }
}

pub async fn engine_events_sse(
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

pub async fn models_list_handler(State(state): State<AppState>) -> impl IntoResponse {
    let models = match state.models.active_card.read().await.as_ref() {
        Some(card) => vec![model_card_to_preset(card)],
        None => Vec::new(),
    };
    let active_id = state
        .models
        .active_card
        .read()
        .await
        .as_ref()
        .map(|c| c.basename.clone());
    Json(serde_json::json!({ "models": models, "activeId": active_id }))
}

fn is_secondary_split_gguf_shard(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".gguf") || lower.len() < 18 {
        return false;
    }
    let stem = &lower[..lower.len() - 5];
    let Some(of_pos) = stem.rfind("-of-") else {
        return false;
    };
    let total_str = &stem[of_pos + 4..];
    if of_pos < 6 || stem.as_bytes()[of_pos - 6] != b'-' {
        return false;
    }
    let idx_str = &stem[of_pos - 5..of_pos];
    if !idx_str.bytes().all(|b| b.is_ascii_digit())
        || !total_str.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(idx) = idx_str.parse::<u32>() else {
        return false;
    };
    let Ok(total) = total_str.parse::<u32>() else {
        return false;
    };
    total > 1 && idx > 1
}

fn collect_local_gguf_paths(
    root: &std::path::Path,
    max_depth: usize,
    max_files: usize,
) -> Vec<PathBuf> {
    const SKIP_DIRS: &[&str] = &[
        "node_modules",
        "target",
        "dist",
        "build",
        "engram",
        "__pycache__",
    ];
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten().take(512) {
            let file = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if depth < max_depth {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                        stack.push((file, depth + 1));
                    }
                }
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let is_gguf = file
                .extension()
                .and_then(|e| e.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("gguf"))
                .unwrap_or(false);
            if !is_gguf {
                continue;
            }
            let fname = entry.file_name().to_string_lossy().to_string();
            let lower = fname.to_ascii_lowercase();
            if lower.contains("mmproj")
                || lower.starts_with("ggml-vocab-")
                || is_secondary_split_gguf_shard(&lower)
            {
                continue;
            }
            found.push(file);
            if found.len() >= max_files {
                return found;
            }
        }
    }
    found.sort();
    found
}

pub async fn local_models_handler(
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
        let mut cards = Vec::new();
        for file in collect_local_gguf_paths(&path, 4, 256) {
            if let Ok(card) = inspect_gguf_file(&file, ctx, &kvq) {
                cards.push(card);
            }
        }
        cards
    })
    .await;
    let cards = scanned.unwrap_or_default();
    for card in &cards {
        register_indexed_model_blob(&state, card).await;
    }
    let models: Vec<serde_json::Value> = cards.iter().map(model_card_to_preset).collect();
    Json(serde_json::json!({ "directory": expanded, "models": models, "count": models.len() }))
}

pub async fn models_activate_handler(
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
            register_indexed_model_blob(&state, &card).await;
            let defaults = ModelLoadConfig::for_card(&card);
            *state.models.load_config.write().await = defaults;
            *state.models.active_card.write().await = Some(card);
            state
                .reload
                .assignment_epoch
                .fetch_add(1, Ordering::Relaxed);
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

pub async fn engine_stop_handler(State(state): State<AppState>) -> impl IntoResponse {
    match state.engine.stop().await {
        Ok(status) => {
            if let Some(active_id) = state.reload.active_job.write().await.take() {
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
            state.caches.invalidate_hardware().await;
            unload_auto_deployed_replicas(&state).await;
            sync_upstream_pool_from_state(&state).await;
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

fn quote_posix_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=,@+".contains(c))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn quote_powershell_arg(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:\\=,@+".contains(c))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "''"))
    }
}

pub async fn backends_script_handler(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let os = params
        .get("os")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| std::env::consts::OS.to_string());
    let cfg = state.models.load_config.read().await.clone();
    let card = state.models.active_card.read().await.clone();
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
    let (script_os, file_name, launch_command, script) = if os == "windows" {
        let escaped: Vec<String> = args.iter().map(|a| quote_powershell_arg(a)).collect();
        let cmd = if escaped.is_empty() {
            "llama-server.exe".to_string()
        } else {
            format!("llama-server.exe {}", escaped.join(" "))
        };
        let body = format!(
            "$ErrorActionPreference = 'Stop'\n# Silica Cluster tuned backend (Windows)\n& {}\n",
            cmd
        );
        ("windows", "run-silica-win.ps1", cmd, body)
    } else {
        let label = if os == "macos" || os == "darwin" {
            "macos"
        } else {
            "linux"
        };
        let escaped: Vec<String> = args.iter().map(|a| quote_posix_arg(a)).collect();
        let cmd = if escaped.is_empty() {
            "llama-server".to_string()
        } else {
            format!("llama-server {}", escaped.join(" "))
        };
        let body = format!(
            "#!/usr/bin/env bash\nset -euo pipefail\n# Silica Cluster tuned backend ({})\nexec {}\n",
            label, cmd
        );
        (label, "run-silica-linux.sh", cmd, body)
    };
    Json(serde_json::json!({
        "os": script_os,
        "scriptFileName": file_name,
        "scriptContent": script,
        "cliFlags": args,
        "launchCommand": launch_command,
    }))
}

pub async fn hf_models_handler(
    State(state): State<AppState>,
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
    let response = match state
        .http_client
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

pub fn urlencoding(value: &str) -> String {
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

pub fn infer_params_from_name(name: &str) -> f64 {
    let lower = name.to_ascii_lowercase();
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
    7.0
}

pub fn infer_layers_from_name(name: &str, params_b: f64) -> u32 {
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

pub fn cache_root() -> PathBuf {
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

pub fn sanitize_cache_id(id: &str) -> String {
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

pub async fn cache_stats_handler() -> impl IntoResponse {
    let dir = cache_root();
    let dir_clone = dir.clone();
    let (files, layers, bytes) = tokio::task::spawn_blocking(move || {
        if let Ok(entries) = std::fs::read_dir(&dir_clone) {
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
        }
    })
    .await
    .unwrap_or((0, 0, 0));
    Json(serde_json::json!({
        "dir": dir.to_string_lossy(), "totalFiles": files, "layerCount": layers,
        "totalBytes": bytes, "totalMb": bytes as f64 / 1048576.0, "hitCount": 0,
        "bandwidthSavedMb": 0.0, "statusLabel": "ready"
    }))
}

pub const MAX_CACHE_VERIFY_SPAN: u64 = 4096;

pub fn parse_cache_verify_range(payload: &serde_json::Value) -> Result<(u64, u64), String> {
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

pub async fn cache_verify_handler(Json(payload): Json<serde_json::Value>) -> Response {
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

pub async fn cache_store_layer_handler(
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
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
    let path = dir.join(format!("{}.layer{}.bin", sanitize_cache_id(model), layer));
    let write_res = tokio::task::spawn_blocking(move || -> Result<u64, String> {
        std::fs::create_dir_all(&dir).map_err(|_| "cache dir".to_string())?;
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok(path.metadata().map(|m| m.len()).unwrap_or(0))
    })
    .await;
    match write_res {
        Ok(Ok(len)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "bytes": len })),
        ),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": e })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(
                serde_json::json!({ "ok": false, "error": format!("cache write task failed: {}", e) }),
            ),
        ),
    }
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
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

pub async fn cache_clear_handler() -> impl IntoResponse {
    let dir = cache_root();
    let removed = tokio::task::spawn_blocking(move || {
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map(|_| true).unwrap_or(false)
        } else {
            false
        }
    })
    .await
    .unwrap_or(false);
    Json(serde_json::json!({ "ok": true, "removed": removed }))
}

pub async fn get_replicas_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "backends": state.routing.upstream_pool.snapshot_json().await
    }))
}

fn is_blocked_upstream_v4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    // Permit loopback & RFC1918 LAN replicas; block link-local (IMDS 169.254.169.254,
    // ECS metadata 169.254.170.2), unspecified, multicast, broadcast, and reserved ranges.
    v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_multicast()
        || v4.is_broadcast()
        || o[0] == 0
        || o[0] >= 240
}

fn is_blocked_upstream_v6(v6: std::net::Ipv6Addr) -> bool {
    // Unwrap IPv4-mapped (::ffff:a.b.c.d) and IPv4-compatible (::a.b.c.d).
    if let Some(v4) = v6.to_ipv4_mapped().or_else(|| v6.to_ipv4()) {
        return is_blocked_upstream_v4(v4);
    }
    let segs = v6.segments();
    // NAT64 well-known prefix 64:ff9b::/96 may embed a metadata/link-local IPv4.
    let is_nat64_blocked = segs[0] == 0x0064
        && segs[1] == 0xff9b
        && segs[2] == 0
        && segs[3] == 0
        && segs[4] == 0
        && segs[5] == 0
        && is_blocked_upstream_v4(std::net::Ipv4Addr::from(
            ((segs[6] as u32) << 16) | (segs[7] as u32),
        ));
    let is_aws_imds_v6 = segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254];
    let is_discard = segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0;
    let seg0 = segs[0];
    v6.is_unspecified()
        || v6.is_multicast()
        || is_aws_imds_v6
        || is_nat64_blocked
        || is_discard
        || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (seg0 & 0xffc0) == 0xfec0 // deprecated site-local fec0::/10
}

fn validate_upstream_endpoint_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("Invalid upstream URL '{}': {}", trimmed, e))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "Unsupported URL scheme '{}' (must be http/https)",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Upstream URL must not embed credentials".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Upstream URL missing host".to_string())?
        .to_ascii_lowercase();
    if host == "169.254.169.254" || host == "169.254.170.2" || host == "metadata.google.internal" {
        return Err("Refusing link-local metadata endpoint".to_string());
    }
    if let Ok(ip) = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<std::net::IpAddr>()
    {
        let is_blocked = match ip {
            std::net::IpAddr::V4(v4) => is_blocked_upstream_v4(v4),
            std::net::IpAddr::V6(v6) => is_blocked_upstream_v6(v6),
        };
        if is_blocked {
            return Err("Refusing link-local, metadata, or reserved upstream IP".to_string());
        }
    }
    Ok(trimmed.to_string())
}

pub async fn post_replicas_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let mut list: Vec<(String, String, f64)> = Vec::new();
    if let Some(arr) = payload.get("replicas").and_then(|v| v.as_array()) {
        for (i, item) in arr.iter().enumerate() {
            if let Some(url) = item.as_str() {
                match validate_upstream_endpoint_url(url) {
                    Ok(valid_url) => list.push((valid_url, format!("replica-{}", i + 1), 10.0)),
                    Err(err) => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({ "ok": false, "error": err })),
                        )
                            .into_response();
                    }
                }
            } else if let Some(obj) = item.as_object() {
                if let Some(url) = obj.get("url").and_then(|v| v.as_str()) {
                    let valid_url = match validate_upstream_endpoint_url(url) {
                        Ok(u) => u,
                        Err(err) => {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(serde_json::json!({ "ok": false, "error": err })),
                            )
                                .into_response();
                        }
                    };
                    let node_id = obj
                        .get("nodeId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("replica")
                        .to_string();
                    let tps = obj
                        .get("emaTokPerSec")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(10.0);
                    list.push((valid_url, node_id, tps));
                }
            }
        }
    }
    *state.routing.registered_replicas.write().await = list;
    sync_upstream_pool_from_state(&state).await;
    Json(serde_json::json!({
        "ok": true,
        "backends": state.routing.upstream_pool.snapshot_json().await
    }))
    .into_response()
}

pub async fn failover_config_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    let url = match payload.get("failoverMasterUrl").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => match validate_upstream_endpoint_url(raw) {
            Ok(u) => Some(u),
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "ok": false, "error": err })),
                )
                    .into_response();
            }
        },
        _ => None,
    };
    *state.routing.failover_url.write().await = url.clone();
    sync_upstream_pool_from_state(&state).await;
    Json(serde_json::json!({ "ok": true, "failoverMasterUrl": url })).into_response()
}

pub async fn engine_binaries_handler() -> impl IntoResponse {
    let binary = crate::hardware::resolve_llama_server_binary(None, None);
    Json(serde_json::json!({ "binaries": [binary] }))
}

pub async fn local_models_add_handler(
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
            register_indexed_model_blob(&state, &card).await;
            *state.models.active_card.write().await = Some(card.clone());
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

pub async fn register_indexed_model_blob(state: &AppState, card: &GgufModelCard) {
    let fp = planner::compute_model_fingerprint(card);
    state
        .models
        .indexed_model_blobs
        .write()
        .await
        .insert(fp, PathBuf::from(&card.path));
}

async fn resolve_indexed_blob_path(state: &AppState, fingerprint: &str) -> Option<PathBuf> {
    if let Some(p) = state
        .models
        .indexed_model_blobs
        .read()
        .await
        .get(fingerprint)
        .cloned()
    {
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(ref active) = *state.models.active_card.read().await {
        if planner::compute_model_fingerprint(active) == fingerprint {
            let p = PathBuf::from(&active.path);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn parse_single_byte_range(header_val: &str, file_len: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = header_val.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || file_len == 0 {
        return Some(Err(()));
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = match end_s.parse() {
            Ok(v) if v > 0 => v,
            _ => return Some(Err(())),
        };
        let len = suffix.min(file_len);
        return Some(Ok((file_len - len, file_len - 1)));
    }
    let start: u64 = match start_s.parse() {
        Ok(v) => v,
        Err(_) => return Some(Err(())),
    };
    if start >= file_len {
        return Some(Err(()));
    }
    let end = if end_s.is_empty() {
        file_len - 1
    } else {
        match end_s.parse::<u64>() {
            Ok(v) if v >= start => v.min(file_len - 1),
            _ => return Some(Err(())),
        }
    };
    Some(Ok((start, end)))
}

/// Bearer-protected, index-scoped, Range-resumable GGUF weight streamer for ReplicaPool workers.
pub async fn model_blob_handler(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let Some(path) = resolve_indexed_blob_path(&state, &fingerprint).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Indexed GGUF blob not found" })),
        )
            .into_response();
    };
    if path.extension().and_then(|e| e.to_str()) != Some("gguf") {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "ok": false, "error": "Only indexed GGUF files are downloadable" })),
        )
            .into_response();
    }

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let file_len = match file.metadata().await {
        Ok(m) => m.len(),
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let range_hdr = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok());
    let (status, start, end) = match range_hdr.and_then(|r| parse_single_byte_range(r, file_len)) {
        Some(Ok((s, e))) => (StatusCode::PARTIAL_CONTENT, s, e),
        Some(Err(())) => {
            let mut resp = Response::new(axum::body::Body::empty());
            *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            if let Ok(val) = axum::http::HeaderValue::from_str(&format!("bytes */{}", file_len)) {
                resp.headers_mut()
                    .insert(axum::http::header::CONTENT_RANGE, val);
            }
            return resp;
        }
        None => {
            if file_len == 0 {
                return (
                    StatusCode::OK,
                    [
                        (axum::http::header::ACCEPT_RANGES, "bytes"),
                        (axum::http::header::CONTENT_TYPE, "application/octet-stream"),
                    ],
                    Vec::<u8>::new(),
                )
                    .into_response();
            }
            (StatusCode::OK, 0, file_len - 1)
        }
    };

    if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let content_len = end - start + 1;
    let stream =
        futures_util::stream::unfold((file, content_len), |(mut f, remaining)| async move {
            if remaining == 0 {
                return None;
            }
            let to_read = (remaining.min(64 * 1024)) as usize;
            let mut buf = vec![0u8; to_read];
            match f.read(&mut buf).await {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((
                        Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(buf)),
                        (f, remaining - n as u64),
                    ))
                }
                Err(e) => Some((Err(e), (f, 0))),
            }
        });

    let mut builder = axum::http::Response::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, "application/octet-stream")
        .header(axum::http::header::ACCEPT_RANGES, "bytes")
        .header(axum::http::header::CONTENT_LENGTH, content_len.to_string())
        .header(
            axum::http::header::ETAG,
            format!("\"{}-{}\"", fingerprint, file_len),
        );
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            axum::http::header::CONTENT_RANGE,
            format!("bytes {}-{}/{}", start, end, file_len),
        );
    }
    builder
        .body(axum::body::Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn cached_blob_sha256(state: &AppState, fp: &str, path: &std::path::Path) -> Option<String> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    let file_len = meta.len();
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    let cache_key = format!("{}:{}:{}", fp, mtime_secs, mtime_nanos);
    if let Some((cached_len, hex)) = state
        .models
        .blob_sha256_cache
        .read()
        .await
        .get(&cache_key)
        .cloned()
    {
        if cached_len == file_len {
            return Some(hex);
        }
    }
    let p_clone = path.to_path_buf();
    let hex = tokio::task::spawn_blocking(move || crate::protocol::sha256_file_hex(&p_clone))
        .await
        .ok()?
        .ok()?;
    let prefix = format!("{}:", fp);
    let mut cache = state.models.blob_sha256_cache.write().await;
    cache.retain(|k, _| k != fp && !k.starts_with(&prefix));
    cache.insert(cache_key, (file_len, hex.clone()));
    Some(hex)
}

pub async fn unload_auto_deployed_replicas(state: &AppState) {
    let previous = {
        let mut guard = state.routing.auto_deployed_replicas.write().await;
        std::mem::take(&mut *guard)
    };
    for rep in previous {
        let url = format!(
            "http://{}:{}/worker/replica/unload",
            rep.ip, rep.control_port
        );
        let mut req = state
            .http_client
            .post(&url)
            .timeout(Duration::from_secs(5))
            .json(&serde_json::json!({}));
        if let Some(token) = state
            .device_tokens
            .worker_control_token_for_node(&rep.node_id)
            .await
        {
            req = req.bearer_auth(token);
        }
        let _ = req.send().await;
    }
}

async fn deploy_replicas_for_pool(
    state: &AppState,
    card: &GgufModelCard,
    nodes: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
    plan: &planner::ClusterPlanOutput,
) {
    let needed_mb = card.file_size_mb + plan.kv_cache_total_mb;
    let eligible: Vec<&LiveNodeInput> = nodes
        .iter()
        .filter(|n| {
            !n.is_master
                && n.os != planner::NodeOs::Android
                && n.control_port.is_some_and(|p| p > 0)
                && (n.vram_free_mb.max(0.0) + n.available_ram_mb.max(0.0)) >= needed_mb * 1.05
        })
        .collect();
    if eligible.is_empty() {
        return;
    }

    let model_path = PathBuf::from(&card.path);
    let expected_sha = cached_blob_sha256(state, &plan.model_fingerprint, &model_path).await;
    let lan_host = crate::auth::resolve_lan_ipv4().unwrap_or_else(|| state.bind_host.clone());
    let mut deployed = Vec::new();

    for node in eligible {
        let Some(ctrl_port) = node.control_port.filter(|p| *p > 0) else {
            continue;
        };
        let master_host =
            if node.ip.starts_with("127.") || node.ip == "::1" || node.ip == "localhost" {
                "127.0.0.1"
            } else {
                lan_host.as_str()
            };
        let blob_url = format!(
            "http://{}:{}/api/models/{}/blob",
            master_host, state.port, plan.model_fingerprint
        );
        let payload = serde_json::json!({
            "modelFingerprint": plan.model_fingerprint,
            "modelId": card.basename,
            "blobUrl": blob_url,
            "localModelPath": card.path,
            "expectedSha256": expected_sha,
            "contextLength": plan.effective_context,
            "kvCacheQuant": cfg.kv_cache_quant,
            "kvCacheQuantV": cfg.kv_cache_quant_v,
            "flashAttn": cfg.flash_attn,
            "batchSize": cfg.batch_size,
            "ubatchSize": cfg.ubatch_size,
        });
        let url = format!("http://{}:{}/worker/replica/load", node.ip, ctrl_port);
        let mut req = state
            .http_client
            .post(&url)
            .timeout(Duration::from_secs(120))
            .json(&payload);
        if let Some(token) = state
            .device_tokens
            .worker_control_token_for_node(&node.node_id)
            .await
        {
            req = req.bearer_auth(token);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(json) = resp.json::<serde_json::Value>().await {
                    if let Some(rep_url) = json.get("url").and_then(|v| v.as_str()) {
                        deployed.push(AutoDeployedReplica {
                            node_id: node.node_id.clone(),
                            ip: node.ip.clone(),
                            control_port: ctrl_port,
                            replica_url: rep_url.to_string(),
                        });
                    }
                }
            }
            Ok(resp) => {
                tracing::warn!(
                    "ReplicaPool deploy on {} returned HTTP {}",
                    node.node_id,
                    resp.status()
                );
            }
            Err(e) => {
                tracing::warn!("ReplicaPool deploy on {} failed: {}", node.node_id, e);
            }
        }
    }

    *state.routing.auto_deployed_replicas.write().await = deployed;
}

#[cfg(test)]
mod replica_blob_tests {
    use super::*;
    use crate::discovery::WorkerRegistry;
    use axum::http::{header, StatusCode};
    use http_body_util::BodyExt;
    use tokio::sync::RwLock;

    #[tokio::test]
    async fn model_blob_endpoint_serves_range_and_rejects_unindexed_fingerprint() {
        let dir = std::env::temp_dir().join("silica_blob_test");
        let _ = std::fs::create_dir_all(&dir);
        let model_file = dir.join("tiny-model.gguf");
        let raw = b"GGUF-BLOB-STREAM-0123456789abcdefghijklmnopqrstuvwxyz".to_vec();
        std::fs::write(&model_file, &raw).unwrap();

        let state = AppState {
            registry: WorkerRegistry::new("test-secret".to_string()),
            engine: Arc::new(crate::engine::EngineSupervisor::new()),
            routing: RoutingState::new(),
            models: ModelState::new(),
            webgpu_queue: WebGpuTaskQueue::default(),
            learning: LearningState::default(),
            cluster_mode: Arc::new(RwLock::new("LIVE_CLUSTER".to_string())),
            http_client: reqwest::Client::new(),
            stream_http_client: reqwest::Client::new(),
            api_token: None,
            caches: CacheStore::new(),
            reload: ReloadState::new(),
            pairing_codes: Arc::new(RwLock::new(std::collections::HashMap::new())),
            device_tokens: crate::device_tokens::DeviceTokenStore::in_memory(),
            cluster_secret: "test-secret".to_string(),
            boot_id: generate_boot_id(),
            bind_host: "127.0.0.1".to_string(),
            port: 3000,
        };
        state
            .models
            .indexed_model_blobs
            .write()
            .await
            .insert("fp-ok".to_string(), model_file.clone());

        let missing = model_blob_handler(
            State(state.clone()),
            Path("fp-missing".to_string()),
            axum::http::HeaderMap::new(),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::RANGE, "bytes=5-15".parse().unwrap());
        let ranged = model_blob_handler(State(state), Path("fp-ok".to_string()), headers).await;
        assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            ranged.headers().get(header::CONTENT_RANGE).unwrap(),
            &format!("bytes 5-15/{}", raw.len())
        );
        let body = ranged.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], &raw[5..=15]);

        let _ = std::fs::remove_file(&model_file);
    }

    #[tokio::test]
    async fn worker_control_uses_per_device_token_never_master_admin_token() {
        use std::sync::{Arc as StdArc, Mutex as StdMutex};

        use axum::{
            routing::{get, post},
            Router,
        };
        type SeenLog = StdArc<StdMutex<Vec<(String, Option<String>)>>>;
        let seen: SeenLog = StdArc::default();
        let prepare_seen = seen.clone();
        let status_seen = seen.clone();
        let app = Router::new()
            .route(
                "/worker/prepare",
                post(
                    move |headers: axum::http::HeaderMap, Json(_): Json<serde_json::Value>| {
                        let seen = prepare_seen.clone();
                        async move {
                            let auth = headers
                                .get(header::AUTHORIZATION)
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string);
                            seen.lock().unwrap().push(("prepare".to_string(), auth));
                            let load_state = planner::WorkerLoadState::default();
                            (
                                StatusCode::OK,
                                Json(serde_json::json!({
                                    "ok": true,
                                    "loadState": load_state
                                })),
                            )
                        }
                    },
                ),
            )
            .route(
                "/worker/status",
                get(move |headers: axum::http::HeaderMap| {
                    let seen = status_seen.clone();
                    async move {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        seen.lock().unwrap().push(("status".to_string(), auth));
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "ok": true,
                                "loadState": planner::WorkerLoadState::default()
                            })),
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture worker");
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let state = AppState {
            registry: WorkerRegistry::new("test-secret".to_string()),
            engine: Arc::new(crate::engine::EngineSupervisor::new()),
            routing: RoutingState::new(),
            models: ModelState::new(),
            webgpu_queue: WebGpuTaskQueue::default(),
            learning: LearningState::default(),
            cluster_mode: Arc::new(RwLock::new("LIVE_CLUSTER".to_string())),
            http_client: reqwest::Client::new(),
            stream_http_client: reqwest::Client::new(),
            api_token: Some("master-admin-token".to_string()),
            caches: CacheStore::new(),
            reload: ReloadState::new(),
            pairing_codes: Arc::new(RwLock::new(std::collections::HashMap::new())),
            device_tokens: crate::device_tokens::DeviceTokenStore::in_memory(),
            cluster_secret: "test-secret".to_string(),
            boot_id: generate_boot_id(),
            bind_host: "127.0.0.1".to_string(),
            port: 3000,
        };
        let issued = state
            .device_tokens
            .issue(
                "phone",
                crate::device_tokens::DEVICE_SCOPE,
                Some("node-ctrl"),
            )
            .await
            .expect("issue device tokens");
        let expected_worker_token = issued.worker_control_token.clone();
        assert_ne!(expected_worker_token, "master-admin-token");

        let prepared = post_worker_control(
            &state,
            "node-ctrl",
            "127.0.0.1",
            port,
            "/worker/prepare",
            &serde_json::json!({}),
            Duration::from_secs(2),
        )
        .await
        .expect("prepare control call");
        assert_eq!(prepared.phase, planner::WorkerLoadPhase::Idle);

        let worker = LiveNodeInput {
            node_id: "node-ctrl".to_string(),
            ip: "127.0.0.1".to_string(),
            control_port: Some(port),
            ..Default::default()
        };
        let status = query_worker_control_status(&state, &worker)
            .await
            .expect("status control call");
        assert_eq!(status.phase, planner::WorkerLoadPhase::Idle);

        // A node with no paired device token sends no bearer at all (never the
        // master admin token).
        post_worker_control(
            &state,
            "node-unbound",
            "127.0.0.1",
            port,
            "/worker/prepare",
            &serde_json::json!({}),
            Duration::from_secs(2),
        )
        .await
        .expect("unbound prepare control call");

        let captured = seen.lock().unwrap().clone();
        assert_eq!(captured.len(), 3);
        let expected_bearer = Some(format!("Bearer {}", expected_worker_token));
        assert_eq!(
            captured[0],
            ("prepare".to_string(), expected_bearer.clone())
        );
        assert_eq!(captured[1], ("status".to_string(), expected_bearer));
        assert_eq!(captured[2], ("prepare".to_string(), None));
        assert!(captured
            .iter()
            .all(|(_, auth)| auth.as_deref() != Some("Bearer master-admin-token")));
    }

    #[test]
    fn collect_local_gguf_paths_finds_nested_and_skips_secondary_shards() {
        let base = std::env::temp_dir().join(format!(
            "silica-local-scan-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let nested = base.join("Org").join("Qwen4-GGUF");
        let engram_dir = nested.join("engram");
        std::fs::create_dir_all(&engram_dir).unwrap();
        let top_model = base.join("top.gguf");
        let nested_split_1 = nested.join("Model-00001-of-00002.gguf");
        let nested_split_2 = nested.join("Model-00002-of-00002.gguf");
        let mmproj = nested.join("mmproj-f16.gguf");
        let engram_blob = engram_dir.join("engram-ple.gguf");
        for f in [
            &top_model,
            &nested_split_1,
            &nested_split_2,
            &mmproj,
            &engram_blob,
        ] {
            std::fs::write(f, b"GGUF").unwrap();
        }

        let found = collect_local_gguf_paths(&base, 4, 64);
        assert!(found.contains(&top_model));
        assert!(found.contains(&nested_split_1));
        assert!(!found.contains(&nested_split_2));
        assert!(!found.contains(&mmproj));
        assert!(!found.contains(&engram_blob));

        let _ = std::fs::remove_dir_all(&base);
    }
}
