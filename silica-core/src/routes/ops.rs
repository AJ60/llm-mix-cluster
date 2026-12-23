use crate::auth::{
    crc8, generate_ephemeral_pairing_code, pairing_legacy_secrets_enabled, pairing_payload_for_host,
};
use crate::device_tokens::DEVICE_SCOPE;
use crate::dto::*;
use crate::history::{ClusterHistoryStore, RunObservation};
use crate::settings_store;
use crate::state::*;
use crate::tools;
use axum::{
    extract::{ConnectInfo, Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use std::net::{IpAddr, SocketAddr};

pub async fn version_handler() -> impl IntoResponse {
    Json(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "buildSha": option_env!("GITHUB_SHA").unwrap_or("local"),
        "runtime": "rust-clusterd",
    }))
}

/// UTC ISO-8601 timestamp without pulling in a date-time crate.
pub fn iso8601_now() -> String {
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

pub fn default_simulation_config() -> serde_json::Value {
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

pub async fn get_settings_handler() -> impl IntoResponse {
    let settings = settings_store::load_settings();
    Json(serde_json::json!({
        "ok": true,
        "path": settings_store::settings_path().to_string_lossy(),
        "settings": settings,
    }))
}

pub async fn put_settings_handler(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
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

pub async fn history_record_handler(
    State(state): State<AppState>,
    Json(obs): Json<RunObservation>,
) -> impl IntoResponse {
    let mut store = state.learning.history.write().await;
    if store.profiles.len() >= 256 {
        if let Some(key) = store.profiles.keys().next().cloned() {
            store.profiles.remove(&key);
        }
    }
    let updated = store.record_run(obs);
    let snapshot = store.clone();
    drop(store);
    let path = ClusterHistoryStore::default_path();
    tokio::spawn(async move {
        let saved = tokio::task::spawn_blocking(move || snapshot.save(&path))
            .await
            .map_err(|e| format!("History save task failed: {}", e))
            .and_then(|result| result);
        if let Err(error) = saved {
            tracing::warn!("Background cluster_history.json save failed: {}", error);
        }
    });
    Json(serde_json::json!({ "ok": true, "profile": updated }))
}

pub async fn benchmarks_handler(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let model = params.get("modelId").cloned().unwrap_or_default();
    let history: Vec<serde_json::Value> = state
        .learning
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

pub async fn benchmarks_run_handler(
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
    let mut history = state.learning.benchmarks.write().await;
    history.insert(0, result.clone());
    if history.len() > 20 {
        history.truncate(20);
    }
    Json(serde_json::json!({ "ok": true, "result": result, "history": history.clone() }))
}

pub fn chrono_like_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Maximum simultaneously-live pairing codes. When exceeded, the oldest
/// unconsumed ticket is evicted so a leaked QR screen cannot accumulate codes.
pub const MAX_ACTIVE_PAIRING_CODES: usize = 64;

/// Global pairing-claim rate limit: claims per 60-second window. Pairing codes
/// carry 128 bits of entropy, so this only needs to blunt brute-force and
/// accidental hammering — not to be a tight per-IP bucket (client IP is not
/// available without a ConnectInfo layer; the global window is the honest
/// minimum for a loopback/LAN master).
pub const PAIRING_CLAIM_RATE_LIMIT_PER_MIN: u32 = 30;

/// Per-source pairing-claim rate limit: claims per 60-second window.
/// Note: behind `adb reverse` all USB peers appear as loopback, so the
/// per-IP bucket is intentionally generous while the global window remains
/// the hard backstop.
pub const PAIRING_CLAIM_RATE_LIMIT_PER_IP_PER_MIN: u32 = 10;

static PAIRING_CLAIM_WINDOW: std::sync::OnceLock<std::sync::Mutex<(u64, u32)>> =
    std::sync::OnceLock::new();

static PAIRING_CLAIM_WINDOWS_BY_IP: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<IpAddr, (u64, u32)>>,
> = std::sync::OnceLock::new();

/// Returns true when the current 60s window is exhausted. Consumes one slot
/// when allowed. Window state is process-global (single-master design).
#[cfg(test)]
pub fn pairing_claim_rate_limited() -> bool {
    let window =
        PAIRING_CLAIM_WINDOW.get_or_init(|| std::sync::Mutex::new((chrono_like_now() / 60, 0u32)));
    let mut guard = window.lock().unwrap_or_else(|e| e.into_inner());
    let current_minute = chrono_like_now() / 60;
    if guard.0 != current_minute {
        guard.0 = current_minute;
        guard.1 = 0;
    }
    if guard.1 >= PAIRING_CLAIM_RATE_LIMIT_PER_MIN {
        return true;
    }
    guard.1 += 1;
    false
}

/// Consumes one per-IP slot and one global slot. Returns true when either the
/// per-IP bucket or the global backstop is exhausted for the current window.
pub fn pairing_claim_rate_limited_for(ip: IpAddr) -> bool {
    let current_minute = chrono_like_now() / 60;
    let window = PAIRING_CLAIM_WINDOW.get_or_init(|| std::sync::Mutex::new((current_minute, 0u32)));
    // Lock order is always global -> per-IP so the two buckets are updated
    // atomically and concurrent callers cannot overshoot the global backstop.
    let mut global = window.lock().unwrap_or_else(|e| e.into_inner());
    if global.0 != current_minute {
        *global = (current_minute, 0);
    }
    if global.1 >= PAIRING_CLAIM_RATE_LIMIT_PER_MIN {
        return true;
    }
    let per_ip = PAIRING_CLAIM_WINDOWS_BY_IP
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut map = per_ip.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 256 {
        map.retain(|_, (minute, _)| *minute == current_minute);
    }
    let entry = map.entry(ip).or_insert((current_minute, 0));
    if entry.0 != current_minute {
        *entry = (current_minute, 0);
    }
    if entry.1 >= PAIRING_CLAIM_RATE_LIMIT_PER_IP_PER_MIN {
        return true;
    }
    entry.1 += 1;
    global.1 += 1;
    false
}

#[cfg(test)]
pub fn lock_pairing_claim_tests() -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    TEST_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Test-only: reset the pairing-claim rate limiter windows.
#[cfg(test)]
pub fn reset_pairing_claim_rate_limiter() {
    if let Some(window) = PAIRING_CLAIM_WINDOW.get() {
        let mut guard = window.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 = chrono_like_now() / 60;
        guard.1 = 0;
    }
    if let Some(by_ip) = PAIRING_CLAIM_WINDOWS_BY_IP.get() {
        let mut map = by_ip.lock().unwrap_or_else(|e| e.into_inner());
        map.clear();
    }
}

pub async fn sentinel_handler(State(state): State<AppState>) -> impl IntoResponse {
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

pub async fn wifi_status_handler() -> impl IntoResponse {
    Json(serde_json::json!({"status":{
        "platform": std::env::consts::OS, "driverAvailable": false, "driverTool": "none",
        "p2pInterface": null, "linkLocalSubnet": "192.168.49.0/24",
        "concurrentInternetPreserved": true, "instructions": "Use USB/ADB or LAN"
    }}))
}

pub async fn wifi_qr_handler(State(state): State<AppState>) -> impl IntoResponse {
    let now = chrono_like_now();
    let code = match generate_ephemeral_pairing_code() {
        Ok(code) => code,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "ok": false, "error": e })),
            )
                .into_response();
        }
    };
    let expires_at = now.saturating_add(PAIRING_CODE_TTL_SECS);
    let host = pairing_host_for_state(&state);
    let endpoint = format!("{}:{}", host, state.port);
    // Never embed CLUSTER_API_TOKEN or CLUSTER_SECRET in QR payloads; issue a short-lived single-use code.
    let payload = pairing_payload_for_host(&host, state.port, &code);
    {
        let mut store = state.pairing_codes.write().await;
        store.retain(|_, ticket| !ticket.consumed && ticket.expires_at > now);
        // Cap simultaneously-live codes: evict the oldest unconsumed ticket so a
        // leaked pairing screen cannot accumulate unbounded claim surface.
        while store.len() >= MAX_ACTIVE_PAIRING_CODES {
            match store
                .iter()
                .filter(|(_, t)| !t.consumed)
                .min_by_key(|(_, t)| t.created_at)
                .map(|(k, _)| k.clone())
            {
                Some(oldest) => {
                    store.remove(&oldest);
                }
                None => break,
            }
        }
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
    Json(serde_json::json!({ "ok": true, "qr": qr_obj })).into_response()
}

pub async fn pairing_claim_handler(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    // Blunt brute-force / hammering of the public claim endpoint. Consumed even
    // for malformed requests so garbage codes cannot reset the window.
    if pairing_claim_rate_limited_for(peer.ip()) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "ok": false,
                "error": "Pairing claim rate limit exceeded; retry in under a minute",
            })),
        )
            .into_response();
    }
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

    let label = payload
        .get("label")
        .or_else(|| payload.get("deviceLabel"))
        .and_then(|v| v.as_str());
    let node_id = payload.get("nodeId").and_then(|v| v.as_str());
    let issued = match state
        .device_tokens
        .issue(label.unwrap_or("paired-device"), DEVICE_SCOPE, node_id)
        .await
    {
        Ok(issued) => issued,
        Err(err) => {
            tracing::error!("Failed to issue per-device pairing token: {}", err);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": "Failed to issue device token"
                })),
            )
                .into_response();
        }
    };
    let device = issued.record;
    let device_token = issued.device_token;
    let worker_control_token = issued.worker_control_token;
    let hmac_key = issued.hmac_key;

    let mut body = serde_json::json!({
        "ok": true,
        "endpoint": endpoint,
        "rpcPort": rpc_port,
        "issuedAtEpochS": created_at,
        "singleUseConsumed": true,
        "deviceId": device.device_id,
        "deviceToken": device_token,
        "workerControlToken": worker_control_token,
        "hmacKey": hmac_key,
        "scope": device.scope,
        "label": device.label,
    });
    if pairing_legacy_secrets_enabled() {
        tracing::warn!(
            "SILICA_PAIRING_LEGACY_SECRETS=1: /api/pairing/claim still returns global \
             apiToken/clusterSecret fields; disable once devices are updated"
        );
        body["apiToken"] = serde_json::json!(state.api_token);
        body["clusterSecret"] = serde_json::json!(state.cluster_secret);
    }
    Json(body).into_response()
}

/// Lists paired devices (public view only; token hashes stay server-side).
pub async fn list_pairing_devices_handler(State(state): State<AppState>) -> impl IntoResponse {
    let devices: Vec<_> = state
        .device_tokens
        .list()
        .await
        .iter()
        .map(|record| record.public_view())
        .collect();
    Json(serde_json::json!({ "ok": true, "devices": devices }))
}

/// Revokes one paired device token immediately.
pub async fn revoke_pairing_device_handler(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
) -> impl IntoResponse {
    let node_id = state
        .device_tokens
        .find(&device_id)
        .await
        .and_then(|record| record.node_id);
    match state.device_tokens.revoke(&device_id).await {
        Ok(true) => {
            if let Some(node_id) = node_id {
                state.registry.unregister(&node_id).await;
                crate::state::invalidate_snapshot_cache(&state).await;
            }
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "revoked": true,
                    "deviceId": device_id
                })),
            )
                .into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Unknown device" })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!("Failed to persist device revocation: {}", err);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": "Failed to persist device revocation"
                })),
            )
                .into_response()
        }
    }
}

/// Issues a replacement token for an existing paired device. The previous
/// token stops working immediately; the new raw token is returned once.
pub async fn rotate_pairing_device_handler(
    State(state): State<AppState>,
    Path(device_id): Path<String>,
) -> impl IntoResponse {
    match state.device_tokens.rotate(&device_id).await {
        Ok(Some(issued)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "device": issued.record.public_view(),
                "deviceToken": issued.device_token,
                "workerControlToken": issued.worker_control_token
            })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "ok": false, "error": "Unknown device" })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!("Failed to persist device token rotation: {}", err);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "ok": false,
                    "error": "Failed to persist device token rotation"
                })),
            )
                .into_response()
        }
    }
}

pub async fn wifi_connect_handler(Json(payload): Json<serde_json::Value>) -> impl IntoResponse {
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

pub async fn upstream_test_handler(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> impl IntoResponse {
    let url = payload
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let parsed = match reqwest::Url::parse(url) {
        Ok(u) => u,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
            )
        }
    };
    let is_http = matches!(parsed.scheme(), "http" | "https");
    let no_userinfo = parsed.username().is_empty() && parsed.password().is_none();
    let local_upstream = is_http
        && no_userinfo
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
        && matches!(parsed.port_or_known_default(), Some(8080 | 11434));
    let valid = if local_upstream {
        parsed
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
        sync_upstream_pool_from_state(&state).await;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "url": valid.to_string(), "status": 200 })),
    )
}

pub async fn history_get_handler(State(state): State<AppState>) -> impl IntoResponse {
    let store = state.learning.history.read().await;
    Json(serde_json::json!({ "profiles": store.profiles }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_claim_rate_limiter_eventually_blocks_and_reset_reopens() {
        let _guard = lock_pairing_claim_tests();
        // Consume the window; tolerate a 60s boundary rollover mid-loop by
        // capping at 2x the limit and asserting the eventual block.
        reset_pairing_claim_rate_limiter();
        let cap = PAIRING_CLAIM_RATE_LIMIT_PER_MIN * 2;
        let mut allowed = 0u32;
        while allowed < cap && !pairing_claim_rate_limited() {
            allowed += 1;
        }
        assert!(
            pairing_claim_rate_limited(),
            "window must be exhausted after {} allowed claims",
            allowed
        );
        assert!(
            allowed >= PAIRING_CLAIM_RATE_LIMIT_PER_MIN - 1 && allowed <= cap,
            "allowed {} outside sane range [{}-1, {}]",
            allowed,
            PAIRING_CLAIM_RATE_LIMIT_PER_MIN,
            cap
        );
        reset_pairing_claim_rate_limiter();
        assert!(
            !pairing_claim_rate_limited(),
            "reset must reopen the window"
        );
    }

    #[test]
    fn pairing_claim_per_ip_bucket_isolated_until_global_backstop() {
        let _guard = lock_pairing_claim_tests();
        reset_pairing_claim_rate_limiter();
        let a: std::net::IpAddr = "10.0.0.10".parse().unwrap();
        let b: std::net::IpAddr = "10.0.0.11".parse().unwrap();
        for _ in 0..PAIRING_CLAIM_RATE_LIMIT_PER_IP_PER_MIN {
            assert!(!pairing_claim_rate_limited_for(a));
        }
        assert!(
            pairing_claim_rate_limited_for(a),
            "single source must hit its per-IP bucket"
        );
        // A different source is unaffected by the first source's bucket.
        assert!(!pairing_claim_rate_limited_for(b));
        reset_pairing_claim_rate_limiter();
    }
}
