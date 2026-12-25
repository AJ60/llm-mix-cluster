use crate::chat_sessions::{self, ChatSessionStore};
use crate::dto::*;
use crate::history::{self, ClusterHistoryStore, RunObservation};
use crate::routes::engine::urlencoding;
use crate::routes::ops::chrono_like_now;
use crate::state::*;
use crate::tools;
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use futures_util::StreamExt;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub async fn record_live_chat_ema_observation(
    state: AppState,
    observed_tps: f64,
    observed_prompt_tps: Option<f64>,
    observed_ttft_ms: f64,
) {
    if state.models.active_card.read().await.is_none() {
        return;
    }
    let cfg = state.models.load_config.read().await.clone();
    let entry = build_snapshot_reusing_stale(&state, Duration::from_secs(30)).await;
    let plan = &entry.value["plan"];
    let Some(model_fingerprint) = plan["modelFingerprint"].as_str() else {
        return;
    };
    let topology_fingerprint = plan["topologyFingerprint"].as_str().unwrap_or("");
    let profile_key = history::profile_key_for_plan(model_fingerprint, topology_fingerprint);
    let active_nodes: Vec<(String, f64)> = plan["nodes"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter(|n| !n["pruned"].as_bool().unwrap_or(false))
                .filter(|n| n["allocatedLayers"].as_u64().unwrap_or(0) > 0)
                .filter_map(|n| {
                    Some((
                        n["nodeId"].as_str()?.to_string(),
                        n["estimatedTokPerSec"].as_f64().unwrap_or(1.0),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let est_cluster_tps = plan["estimatedClusterTokPerSec"]
        .as_f64()
        .unwrap_or(0.1)
        .max(0.1);
    let ratio = (observed_tps / est_cluster_tps).clamp(0.25, 2.0);
    let mut node_eff = std::collections::HashMap::new();
    if active_nodes.len() == 1 {
        node_eff.insert(active_nodes[0].0.clone(), ratio);
    } else {
        let total_stage_ms: f64 = active_nodes
            .iter()
            .map(|(_, tps)| 1000.0 / tps.max(0.1))
            .sum::<f64>()
            .max(1e-6);
        for (node_id, estimated_tps) in &active_nodes {
            let share = (1000.0 / estimated_tps.max(0.1)) / total_stage_ms;
            // Weight efficiency update toward the bottleneck stage rather than penalizing fast stages.
            let weighted = 1.0 + (ratio - 1.0) * share.clamp(0.1, 1.0);
            node_eff.insert(node_id.clone(), weighted.clamp(0.25, 2.0));
        }
    }
    let used_nkvo = plan["autoNkvo"].as_bool().unwrap_or(false);
    let now_s = chrono_like_now();
    let hw = cached_hardware(&state).await;
    let obs = RunObservation {
        profile_key,
        observed_tok_per_sec: observed_tps,
        observed_prompt_tok_per_sec: observed_prompt_tps,
        observed_ttft_ms,
        peak_vram_mb: (hw.vram_total_mb - hw.vram_free_mb).max(0.0),
        observed_link_bandwidth_mbps: None,
        observed_link_rtt_ms: None,
        batch_size: cfg.batch_size,
        ubatch_size: cfg.ubatch_size,
        used_nkvo,
        throttled: false,
        oom_or_fail: false,
        node_observed_efficiency: node_eff,
        timestamp_epoch_s: now_s,
    };
    let snapshot_to_save = {
        let mut store = state.learning.history.write().await;
        if store.profiles.len() >= 256 {
            if let Some(key) = store.profiles.keys().next().cloned() {
                store.profiles.remove(&key);
            }
        }
        store.record_run(obs);
        let last_save = state
            .learning
            .last_history_save_epoch_s
            .load(Ordering::Acquire);
        if now_s.saturating_sub(last_save) >= 30
            && state
                .learning
                .last_history_save_epoch_s
                .compare_exchange(last_save, now_s, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            Some(store.clone())
        } else {
            None
        }
    };
    if let Some(snapshot) = snapshot_to_save {
        let save_lock = state.learning.history_save_lock.clone();
        let last_save_epoch = state.learning.last_history_save_epoch_s.clone();
        let path = ClusterHistoryStore::default_path();
        tokio::spawn(async move {
            let _guard = save_lock.lock().await;
            let saved = tokio::task::spawn_blocking(move || snapshot.save(&path))
                .await
                .map_err(|e| format!("History save task failed: {}", e))
                .and_then(|result| result);
            if let Err(error) = saved {
                tracing::warn!("Background cluster_history.json save failed: {}", error);
                let _ =
                    last_save_epoch.compare_exchange(now_s, 0, Ordering::AcqRel, Ordering::Acquire);
            }
        });
    }
}

pub const MAX_FETCH_URL_BODY_BYTES: usize = 128 * 1024;

pub async fn fetch_url_tool_handler(
    State(_state): State<AppState>,
    Json(req): Json<FetchUrlRequest>,
) -> impl IntoResponse {
    let target = match tools::resolve_and_validate_public_url(&req.url).await {
        Ok(t) => t,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e })),
            );
        }
    };

    let client = match reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(&target.bare_host, &target.pinned_addrs)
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
    match client.get(target.url).send().await {
        Ok(mut resp) => {
            let status = resp.status().as_u16();
            let mut buf = Vec::with_capacity(16 * 1024);
            while let Ok(Some(chunk)) = resp.chunk().await {
                let remaining = MAX_FETCH_URL_BODY_BYTES.saturating_sub(buf.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                buf.extend_from_slice(&chunk[..take]);
                if buf.len() >= MAX_FETCH_URL_BODY_BYTES {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buf);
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

pub fn build_upstream_request(
    client: &reqwest::Client,
    upstream: &str,
    supervised_upstream: Option<&str>,
    headers: &HeaderMap,
    payload: &serde_json::Value,
    timeout_secs: Option<u64>,
) -> reqwest::RequestBuilder {
    let target = format!("{}/v1/chat/completions", upstream.trim_end_matches('/'));
    let mut builder = client
        .post(&target)
        .header(header::CONTENT_TYPE, "application/json")
        .json(payload);
    if let Some(secs) = timeout_secs {
        builder = builder.timeout(Duration::from_secs(secs));
    }
    // Only forward the caller's Authorization header to the supervised engine's
    // own loopback host:port so CLUSTER_API_TOKEN can never leak to external hosts
    // or arbitrary loopback replica ports.
    let matches_supervised_loopback = (|| {
        let up = reqwest::Url::parse(upstream).ok()?;
        let sup = reqwest::Url::parse(supervised_upstream?).ok()?;
        let up_host = up.host_str()?.to_ascii_lowercase();
        let sup_host = sup.host_str()?.to_ascii_lowercase();
        let is_loopback = matches!(
            up_host.as_str(),
            "127.0.0.1" | "localhost" | "::1" | "[::1]"
        );
        Some(
            is_loopback
                && up.scheme().eq_ignore_ascii_case(sup.scheme())
                && up_host == sup_host
                && up.port_or_known_default() == sup.port_or_known_default(),
        )
    })()
    .unwrap_or(false);
    if matches_supervised_loopback {
        if let Some(auth) = headers.get(header::AUTHORIZATION) {
            if let Ok(value) = auth.to_str() {
                builder = builder.header(header::AUTHORIZATION, value.to_string());
            }
        }
    }
    builder
}

pub async fn chat_completions_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    if state.routing.upstream_pool.is_empty().await {
        sync_upstream_pool_from_state(&state).await;
    }
    let req_profile = classify_chat_request(&payload);
    let is_stream = payload
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let Some((first_backend, first_replica_guard)) = state
        .routing
        .upstream_pool
        .select_backend_for_request(&[], Some(&req_profile))
        .await
    else {
        let status = state.engine.status().await;
        if status.upstream_url.is_none() {
            let allow_browser = std::env::var("CLUSTER_ALLOW_BROWSER_WORKERS")
                .map(|v| v == "1")
                .unwrap_or(false);
            if !is_stream && allow_browser {
                let has_browser_worker =
                    state
                        .registry
                        .active_verified_workers()
                        .await
                        .iter()
                        .any(|w| {
                            w.os == crate::planner::NodeOs::WebGPU
                                || w.label.to_ascii_lowercase().contains("webgpu")
                        });
                if has_browser_worker {
                    if let Ok(content) = state
                        .webgpu_queue
                        .dispatch(payload.clone(), Duration::from_secs(30))
                        .await
                    {
                        return Json(serde_json::json!({
                            "id": "chatcmpl-webgpu",
                            "object": "chat.completion",
                            "model": "webgpu-replica",
                            "choices": [{
                                "index": 0,
                                "message": { "role": "assistant", "content": content },
                                "finish_reason": "stop"
                            }]
                        }))
                        .into_response();
                    }
                }
            }
            let is_loading = state.reload.active_job.read().await.is_some();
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
        }
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": {
                    "message": "All upstream replicas are currently unhealthy.",
                    "code": "UPSTREAM_UNAVAILABLE"
                },
                "recovery": "Reload the model or check healthy replicas."
            })),
        )
            .into_response();
    };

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
        let supervised_upstream = state.engine.upstream_url().await;
        let mut active_backend = first_backend;
        let mut _active_replica_guard = first_replica_guard;
        let non_stream_started = std::time::Instant::now();
        for attempt in 0..2 {
            let req_builder = build_upstream_request(
                &state.http_client,
                &active_backend.url,
                supervised_upstream.as_deref(),
                &headers,
                &payload,
                Some(1800),
            );
            match req_builder.send().await {
                Ok(resp) => {
                    let raw_status = resp.status().as_u16();
                    if (raw_status == 502 || raw_status == 503) && attempt == 0 {
                        state
                            .routing
                            .upstream_pool
                            .mark_unhealthy(&active_backend.url)
                            .await;
                        if let Some((next_backend, next_guard)) = state
                            .routing
                            .upstream_pool
                            .select_backend_for_request(
                                &[active_backend.url.clone()],
                                Some(&req_profile),
                            )
                            .await
                        {
                            active_backend = next_backend;
                            _active_replica_guard = next_guard;
                            continue;
                        }
                    }
                    let code = StatusCode::from_u16(raw_status).unwrap_or(StatusCode::BAD_GATEWAY);
                    let body = resp.text().await.unwrap_or_default();
                    if code.is_success() {
                        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body) {
                            let pred_n = parsed
                                .get("timings")
                                .and_then(|t| t.get("predicted_n"))
                                .and_then(|x| x.as_u64())
                                .or_else(|| {
                                    parsed
                                        .get("usage")
                                        .and_then(|u| u.get("completion_tokens"))
                                        .and_then(|x| x.as_u64())
                                })
                                .unwrap_or(0);
                            if pred_n >= 16 {
                                let wall_ms = non_stream_started.elapsed().as_secs_f64() * 1000.0;
                                let ttft_ms = parsed
                                    .get("timings")
                                    .and_then(|t| t.get("prompt_ms"))
                                    .and_then(|x| x.as_f64())
                                    .filter(|x| x.is_finite() && *x > 0.0)
                                    .unwrap_or((wall_ms * 0.25).max(1.0));
                                let obs_tps = parsed
                                    .get("timings")
                                    .and_then(|t| t.get("predicted_per_second"))
                                    .and_then(|x| x.as_f64())
                                    .filter(|x| x.is_finite() && *x > 0.0)
                                    .unwrap_or_else(|| {
                                        (pred_n as f64) * 1000.0 / (wall_ms - ttft_ms).max(50.0)
                                    })
                                    .clamp(0.05, 500.0);
                                let obs_prompt_tps = parsed
                                    .get("timings")
                                    .and_then(|t| t.get("prompt_per_second"))
                                    .and_then(|x| x.as_f64())
                                    .filter(|x| x.is_finite() && *x > 0.0);
                                let st_clone = state.clone();
                                let backend_url = active_backend.url.clone();
                                tokio::spawn(async move {
                                    st_clone
                                        .routing
                                        .upstream_pool
                                        .update_ema_split(&backend_url, obs_tps, obs_prompt_tps)
                                        .await;
                                    record_live_chat_ema_observation(
                                        st_clone,
                                        obs_tps,
                                        obs_prompt_tps,
                                        ttft_ms,
                                    )
                                    .await;
                                });
                            }
                        }
                    }
                    return (code, [(header::CONTENT_TYPE, "application/json")], body)
                        .into_response();
                }
                Err(e) => {
                    if attempt == 0 {
                        state
                            .routing
                            .upstream_pool
                            .mark_unhealthy(&active_backend.url)
                            .await;
                        if let Some((next_backend, next_guard)) = state
                            .routing
                            .upstream_pool
                            .select_backend_for_request(
                                &[active_backend.url.clone()],
                                Some(&req_profile),
                            )
                            .await
                        {
                            active_backend = next_backend;
                            _active_replica_guard = next_guard;
                            continue;
                        }
                    }
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({
                            "error": {
                                "message": format!("Upstream engine unreachable: {}", e),
                                "code": "UPSTREAM_UNREACHABLE"
                            },
                            "recovery": "Verify llama-server is running or reload the model."
                        })),
                    )
                        .into_response();
                }
            }
        }
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": {
                    "message": "Upstream replica retry exhausted",
                    "code": "UPSTREAM_UNAVAILABLE"
                }
            })),
        )
            .into_response();
    }

    // Streaming SSE response with 10-second `: keepalive\n\n` heartbeat during long prefills.
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(32);
    let turns = state.engine.turns.clone();
    let feedback_state = state.clone();
    let req_profile_stream = req_profile.clone();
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

        let mut selected_backend = first_backend;
        let mut _selected_guard = first_replica_guard;
        let mut excluded: Vec<String> = Vec::new();
        let mut chosen_resp: Option<reqwest::Response> = None;

        let supervised_upstream = feedback_state.engine.upstream_url().await;
        for attempt in 0..2 {
            let req_builder = build_upstream_request(
                &feedback_state.stream_http_client,
                &selected_backend.url,
                supervised_upstream.as_deref(),
                &headers,
                &payload,
                None,
            );
            let send_fut = req_builder.send();
            tokio::pin!(send_fut);

            let send_result = loop {
                tokio::select! {
                    res = &mut send_fut => break Ok(res),
                    _ = keepalive.tick() => {
                        if tx.send(Ok(bytes::Bytes::from_static(b": keepalive\n\n"))).await.is_err() {
                            break Err(());
                        }
                    }
                }
            };
            let Ok(res) = send_result else {
                return;
            };
            match res {
                Ok(r) => {
                    let st = r.status().as_u16();
                    if (st == 502 || st == 503) && attempt == 0 {
                        feedback_state
                            .routing
                            .upstream_pool
                            .mark_unhealthy(&selected_backend.url)
                            .await;
                        excluded.push(selected_backend.url.clone());
                        if let Some((next_b, next_g)) = feedback_state
                            .routing
                            .upstream_pool
                            .select_backend_for_request(&excluded, Some(&req_profile_stream))
                            .await
                        {
                            selected_backend = next_b;
                            _selected_guard = next_g;
                            continue;
                        }
                    }
                    chosen_resp = Some(r);
                    break;
                }
                Err(e) => {
                    if attempt == 0 {
                        feedback_state
                            .routing
                            .upstream_pool
                            .mark_unhealthy(&selected_backend.url)
                            .await;
                        excluded.push(selected_backend.url.clone());
                        if let Some((next_b, next_g)) = feedback_state
                            .routing
                            .upstream_pool
                            .select_backend_for_request(&excluded, Some(&req_profile_stream))
                            .await
                        {
                            selected_backend = next_b;
                            _selected_guard = next_g;
                            continue;
                        }
                    }
                    let err_payload = serde_json::json!({
                        "error": {
                            "message": format!("Upstream stream error: {}", e),
                            "code": "UPSTREAM_UNREACHABLE"
                        }
                    });
                    let err_chunk = format!("data: {}\n\ndata: [DONE]\n\n", err_payload);
                    let _ = tx.send(Ok(bytes::Bytes::from(err_chunk))).await;
                    return;
                }
            }
        }

        let Some(resp) = chosen_resp else {
            return;
        };

        let mut byte_stream = resp.bytes_stream();
        let idle_timeout_secs = std::env::var("CLUSTER_STREAM_IDLE_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let mut last_upstream_activity = tokio::time::Instant::now();
        let stream_started = std::time::Instant::now();
        let mut first_token_ms: Option<f64> = None;
        let mut observed_gen_tokens: u32 = 0;
        let mut observed_tps: Option<f64> = None;
        let mut observed_prompt_tps: Option<f64> = None;
        let mut observed_ttft_ms: Option<f64> = None;
        let mut sse_line_buf: Vec<u8> = Vec::new();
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
                    // Relay bytes downstream before scanning SSE metrics so per-token
                    // JSON parsing never sits on the client TTFT / inter-token path.
                    if tx.send(Ok(chunk.clone())).await.is_err() {
                        break;
                    }
                    // Buffer raw bytes until newline so multi-byte UTF-8 characters and
                    // `[DONE]` markers split across TCP chunks are never corrupted/missed.
                    sse_line_buf.extend_from_slice(&chunk);
                    while let Some(nl) = sse_line_buf.iter().position(|&b| b == b'\n') {
                        let raw_line: Vec<u8> = sse_line_buf.drain(..=nl).collect();
                        let line_str = String::from_utf8_lossy(&raw_line);
                        let line = line_str.trim();
                        if let Some(raw_json) = line.strip_prefix("data:").map(str::trim) {
                            if raw_json == "[DONE]" {
                                saw_done = true;
                            } else if !raw_json.is_empty()
                                && (first_token_ms.is_none()
                                    || raw_json.contains("\"usage\"")
                                    || raw_json.contains("\"timings\""))
                            {
                                if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw_json) {
                                    if first_token_ms.is_none()
                                        && v.get("choices")
                                            .and_then(|c| c.get(0))
                                            .and_then(|c| c.get("delta"))
                                            .and_then(|d| {
                                                d.get("content")
                                                    .or_else(|| d.get("reasoning_content"))
                                            })
                                            .and_then(|s| s.as_str())
                                            .is_some_and(|s| !s.is_empty())
                                    {
                                        first_token_ms =
                                            Some(stream_started.elapsed().as_secs_f64() * 1000.0);
                                    }
                                    if let Some(usage) = v.get("usage") {
                                        if let Some(ct) =
                                            usage.get("completion_tokens").and_then(|x| x.as_u64())
                                        {
                                            observed_gen_tokens =
                                                observed_gen_tokens.max(ct as u32);
                                        }
                                    }
                                    if let Some(timings) = v.get("timings") {
                                        if let Some(pn) =
                                            timings.get("predicted_n").and_then(|x| x.as_u64())
                                        {
                                            observed_gen_tokens =
                                                observed_gen_tokens.max(pn as u32);
                                        }
                                        if let Some(pps) = timings
                                            .get("predicted_per_second")
                                            .and_then(|x| x.as_f64())
                                            .filter(|x| x.is_finite() && *x > 0.0)
                                        {
                                            observed_tps = Some(pps);
                                        }
                                        if let Some(pms) = timings
                                            .get("prompt_ms")
                                            .and_then(|x| x.as_f64())
                                            .filter(|x| x.is_finite() && *x > 0.0)
                                        {
                                            observed_ttft_ms = Some(pms);
                                        }
                                        if let Some(prps) = timings
                                            .get("prompt_per_second")
                                            .and_then(|x| x.as_f64())
                                            .filter(|x| x.is_finite() && *x > 0.0)
                                        {
                                            observed_prompt_tps = Some(prps);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Some(Err(e)) => {
                    if !saw_done {
                        let err_payload = serde_json::json!({
                            "error": {
                                "message": format!("Upstream stream error: {}", e),
                                "code": "UPSTREAM_STREAM_ABORTED"
                            }
                        });
                        let err_chunk = format!("data: {}\n\ndata: [DONE]\n\n", err_payload);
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
        if !aborted && observed_gen_tokens >= 16 {
            let wall_ms = stream_started.elapsed().as_secs_f64() * 1000.0;
            let ttft_ms = observed_ttft_ms
                .or(first_token_ms)
                .unwrap_or(wall_ms * 0.25)
                .max(1.0);
            let decode_ms = (wall_ms - ttft_ms).max(50.0);
            let final_tps = observed_tps
                .unwrap_or_else(|| (observed_gen_tokens as f64) * 1000.0 / decode_ms)
                .clamp(0.05, 500.0);
            let selected_url = selected_backend.url.clone();
            tokio::spawn(async move {
                feedback_state
                    .routing
                    .upstream_pool
                    .update_ema_split(&selected_url, final_tps, observed_prompt_tps)
                    .await;
                record_live_chat_ema_observation(
                    feedback_state,
                    final_tps,
                    observed_prompt_tps,
                    ttft_ms,
                )
                .await;
            });
        }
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

pub fn parse_chat_turns(value: Option<&serde_json::Value>) -> Vec<chat_sessions::ChatTurn> {
    let Some(array) = value.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|turn| serde_json::from_value(turn.clone()).ok())
        .collect()
}

pub async fn persist_chat_sessions(snapshot: ChatSessionStore) -> Result<(), String> {
    tokio::task::spawn_blocking(move || snapshot.save(&chat_sessions::default_path()))
        .await
        .map_err(|e| format!("Chat session save task failed: {}", e))?
}

pub async fn chat_sessions_list_handler(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let model_id = params.get("modelId").map(|value| value.as_str());
    let store = state.learning.chat_sessions.read().await;
    Json(serde_json::json!({ "sessions": store.list_summaries(model_id) }))
}

pub async fn chat_sessions_create_handler(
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
    let _save_guard = state.learning.chat_sessions_save_lock.lock().await;
    let (session, snapshot) = {
        let mut store = state.learning.chat_sessions.write().await;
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

pub async fn chat_sessions_get_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let store = state.learning.chat_sessions.read().await;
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

pub async fn chat_sessions_update_handler(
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
    let _save_guard = state.learning.chat_sessions_save_lock.lock().await;
    let updated = {
        let mut store = state.learning.chat_sessions.write().await;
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

pub async fn chat_sessions_delete_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let _save_guard = state.learning.chat_sessions_save_lock.lock().await;
    let snapshot_if_removed = {
        let mut store = state.learning.chat_sessions.write().await;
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

pub async fn v1_models_handler(State(state): State<AppState>) -> impl IntoResponse {
    let data = match state.models.active_card.read().await.as_ref() {
        Some(card) => vec![serde_json::json!({
            "id": card.basename,
            "object": "model",
            "owned_by": "silica-cluster",
        })],
        None => Vec::new(),
    };
    Json(serde_json::json!({ "object": "list", "data": data }))
}

pub async fn tools_cluster_status_handler(State(state): State<AppState>) -> impl IntoResponse {
    let eng = state.engine.status().await;
    let workers = state.registry.active_verified_workers().await;
    let card = state.models.active_card.read().await.clone();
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

pub async fn tools_web_search_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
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
    let resp = match state
        .http_client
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
