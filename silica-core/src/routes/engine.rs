use crate::dto::*;
use crate::gguf::{inspect_gguf_file, GgufModelCard};
use crate::history::{self};
use crate::planner::{
    self, compute_cluster_plan, validate_model_node_compatibility, LiveNodeInput, ModelLoadConfig,
};
use crate::routes::cluster::{is_worker_load_ready, query_worker_control_status};
use crate::speculative::{validate_draft_vocab, SpeculativeMode};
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

pub async fn post_worker_control(
    state: &AppState,
    ip: &str,
    ctrl_port: u16,
    endpoint: &str,
    payload: &serde_json::Value,
    timeout: Duration,
) -> Result<planner::WorkerLoadState, (String, String, Option<planner::WorkerLoadState>)> {
    let url = format!("http://{}:{}{}", ip, ctrl_port, endpoint);
    // ADB reverse/forward tunnels and the Android control listener can briefly disappear
    // during a reload. Retry transport failures instead of dropping the worker and falling
    // back to master-only inference on a single transient connection error.
    let mut last_send_error = None;
    let mut resp = None;
    for attempt in 0..3u32 {
        let mut req = state.http_client.post(&url).timeout(timeout).json(payload);
        if let Some(ref token) = state.api_token {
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

pub async fn set_reload_job(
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
        None => state.reload_active_job.read().await.clone(),
    };
    if let Some(id) = job_id {
        set_reload_job(state, &id, "running", pct, phase, message).await;
    }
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

pub async fn inspect_gguf_async(
    path: PathBuf,
    context_length: u32,
    kv_cache_quant: String,
) -> Result<GgufModelCard, String> {
    tokio::task::spawn_blocking(move || inspect_gguf_file(&path, context_length, &kv_cache_quant))
        .await
        .map_err(|e| format!("GGUF inspect task failed: {}", e))?
}

pub async fn perform_reload(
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

pub async fn lookup_learned_profile(
    state: &AppState,
    card: &GgufModelCard,
    nodes: &[LiveNodeInput],
    cfg: &ModelLoadConfig,
) -> Option<history::LearnedProfile> {
    let probe_plan = compute_cluster_plan(card, nodes, cfg, None);
    let fp_key = history::profile_key_for_plan(
        &probe_plan.model_fingerprint,
        &probe_plan.topology_fingerprint,
    );
    let legacy_key = format!("{}:{}nodes", card.architecture, nodes.len());
    let guard = state.history.read().await;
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
    let nodes = collect_nodes(&state).await;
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
    state.reload_in_progress.store(true, Ordering::Release);
    let _reload_guard = ReloadInProgressGuard {
        flag: Arc::clone(&state.reload_in_progress),
    };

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
                        startup_timeout,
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
                        startup_timeout,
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
                    startup_timeout,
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
                startup_timeout,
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
            *state.active_card.write().await = Some(card.clone());
            *state.load_config.write().await = cfg;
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

pub async fn engine_stop_handler(State(state): State<AppState>) -> impl IntoResponse {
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
            *state.hw_cache.write().await = None;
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

pub async fn backends_script_handler(State(state): State<AppState>) -> impl IntoResponse {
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

pub async fn hf_models_handler(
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

pub fn state_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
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
    let removed = if dir.exists() {
        std::fs::remove_dir_all(&dir).map(|_| true).unwrap_or(false)
    } else {
        false
    };
    Json(serde_json::json!({ "ok": true, "removed": removed }))
}

pub async fn get_replicas_handler(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "backends": state.upstream_pool.snapshot_json().await
    }))
}

pub async fn post_replicas_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let mut list: Vec<(String, String, f64)> = Vec::new();
    if let Some(arr) = payload.get("replicas").and_then(|v| v.as_array()) {
        for (i, item) in arr.iter().enumerate() {
            if let Some(url) = item.as_str() {
                list.push((url.to_string(), format!("replica-{}", i + 1), 10.0));
            } else if let Some(obj) = item.as_object() {
                if let Some(url) = obj.get("url").and_then(|v| v.as_str()) {
                    let node_id = obj
                        .get("nodeId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("replica")
                        .to_string();
                    let tps = obj
                        .get("emaTokPerSec")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(10.0);
                    list.push((url.to_string(), node_id, tps));
                }
            }
        }
    }
    *state.registered_replicas.write().await = list;
    sync_upstream_pool_from_state(&state).await;
    Json(serde_json::json!({
        "ok": true,
        "backends": state.upstream_pool.snapshot_json().await
    }))
}

pub async fn failover_config_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let url = payload
        .get("failoverMasterUrl")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    *state.failover_url.write().await = url.clone();
    sync_upstream_pool_from_state(&state).await;
    Json(serde_json::json!({ "ok": true, "failoverMasterUrl": url }))
}

pub async fn engine_binaries_handler() -> impl IntoResponse {
    let binary =
        std::env::var("SILICA_LLAMA_SERVER_BINARY").unwrap_or_else(|_| "llama-server".to_string());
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
