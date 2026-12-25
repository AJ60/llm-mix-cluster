#![recursion_limit = "256"]

//! Silica Cluster (`clusterd`) — Pure-Rust Symmetric Multi-OS Master & Worker Coordinator.

mod auth;
mod chat_sessions;
mod cli;
mod device_tokens;
mod discovery;
mod dto;
mod engine;
mod gguf;
mod hardware;
mod history;
mod memory_policy;
mod metrics;
mod planner;
mod protocol;
mod routes;
mod settings_store;
mod speculative;
mod state;
mod tools;
mod tuning_advisor;
mod worker;

use auth::{auth_middleware, security_headers_middleware};
use axum::{
    extract::Request,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chat_sessions::ChatSessionStore;
use discovery::{
    discover_master_udp, ensure_adb_connect_on_port, ensure_adb_tunnels_only, launch_adb_worker,
    list_adb_serials, spawn_udp_discovery_responder, AdbTunnelMapping, WorkerRegistry,
};
use engine::EngineSupervisor;
use gguf::inspect_gguf_file;
use history::ClusterHistoryStore;
use planner::ModelLoadConfig;
use routes::{chat::*, cluster::*, engine::*, ops::*};
use rust_embed::RustEmbed;
use state::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

#[derive(RustEmbed)]
#[folder = "../dist/"]
#[exclude = "server.js"]
struct EmbeddedWebAssets;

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

async fn metrics_middleware(request: Request, next: axum::middleware::Next) -> Response {
    let is_metrics = request.uri().path() == "/metrics";
    let start = std::time::Instant::now();
    let response = next.run(request).await;
    if !is_metrics {
        metrics::http_requests_total_inc();
        metrics::http_request_duration_observe(start.elapsed().as_secs_f64());
    }
    response
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = cli::maybe_run_subcommand(&args).await {
        std::process::exit(code);
    }

    // Structured JSON logging so logs are machine-parseable in production.
    tracing_subscriber::fmt()
        .json()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    // Prometheus metrics registry (exposed via /metrics).
    if let Err(err) = metrics::init() {
        tracing::warn!("Metrics initialization skipped: {}", err);
    }

    let mut mode = "master".to_string();
    let mut master_override: Option<String> = None;
    let mut bind_host = "127.0.0.1".to_string();
    let mut port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3000);
    let mut rpc_port: u16 = std::env::var("SILICA_RPC_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&p| p > 0)
        .unwrap_or(50052);
    let mut rpc_binary: String = std::env::var("SILICA_RPC_BINARY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "rpc-server".to_string());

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
            "--rpc-port" if i + 1 < args.len() => {
                i += 1;
                if let Ok(p) = args[i].parse::<u16>() {
                    if p > 0 {
                        rpc_port = p;
                    }
                }
            }
            "--rpc-binary" if i + 1 < args.len() => {
                i += 1;
                let trimmed = args[i].trim();
                if !trimmed.is_empty() {
                    rpc_binary = trimmed.to_string();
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
            master_override = Some(if ip.contains(':') && !ip.starts_with('[') {
                format!("[{}]:{}", ip, mport)
            } else {
                format!("{}:{}", ip, mport)
            });
        } else {
            tracing::info!("--auto found no Master on LAN -> promoting this host to Master");
            mode = "master".to_string();
        }
    }

    if mode == "worker" {
        if let Err(e) = worker::run_worker_mode(worker::WorkerCliOptions {
            master_override,
            bind_host,
            rpc_port,
            rpc_binary,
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
    if crate::protocol::is_default_cluster_secret(&cluster_secret) {
        // Loopback-only allowance: the default secret is a development convenience,
        // never a security boundary. Surface it loudly so a loopback master is not
        // mistaken for a hardened deployment.
        tracing::warn!(
            "CLUSTER_SECRET is the well-known development default; acceptable ONLY for loopback dev. \
             Set a strong CLUSTER_SECRET before exposing this master to any network."
        );
    }
    spawn_udp_discovery_responder(port, &bind_host);

    let history_store = ClusterHistoryStore::load_or_default(&ClusterHistoryStore::default_path());
    let chat_session_store = ChatSessionStore::load_or_default(&chat_sessions::default_path());
    let state = AppState {
        registry: WorkerRegistry::new(cluster_secret.clone()),
        engine: Arc::new(EngineSupervisor::new()),
        routing: RoutingState::new(),
        models: ModelState::new(),
        webgpu_queue: WebGpuTaskQueue::default(),
        learning: LearningState::with_stores(history_store, chat_session_store),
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
        caches: CacheStore::new(),
        reload: ReloadState::new(),
        pairing_codes: Arc::new(RwLock::new(std::collections::HashMap::new())),
        device_tokens: crate::device_tokens::DeviceTokenStore::load_or_default(
            crate::device_tokens::devices_path(),
        ),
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
        let secret = state.cluster_secret.clone();
        tokio::spawn(async move {
            let tunnels =
                tokio::task::spawn_blocking(move || ensure_adb_connect_on_port(port, &secret))
                    .await
                    .unwrap_or_default();
            connect_state.caches.set_adb_tunnels(tunnels).await;
            invalidate_snapshot_cache(&connect_state).await;
        });
    }

    if let Some(persisted) = load_cluster_state() {
        let persisted_cfg = serde_json::from_value::<ModelLoadConfig>(persisted.tuning_config).ok();
        let (context, kvq) = if let Some(ref cfg) = persisted_cfg {
            (cfg.context_length, cfg.kv_cache_quant.clone())
        } else {
            inspect_context(&state).await
        };
        if let Ok(card) = inspect_gguf_file(
            PathBuf::from(&persisted.active_model_path).as_path(),
            context,
            &kvq,
        ) {
            *state.models.active_card.write().await = Some(card);
            if let Some(config) = persisted_cfg {
                *state.models.load_config.write().await = config;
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
        .route(
            "/metrics",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "text/plain; version=0.0.4; charset=utf-8",
                    )],
                    metrics::gather_text(),
                )
            }),
        )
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
        .route("/api/pairing/devices", get(list_pairing_devices_handler))
        .route(
            "/api/pairing/devices/:id/revoke",
            post(revoke_pairing_device_handler),
        )
        .route(
            "/api/pairing/devices/:id/rotate",
            post(rotate_pairing_device_handler),
        )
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
        .route("/api/cluster/calibrate", post(cluster_calibrate_handler))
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
        .route("/api/worker/webgpu/poll", post(webgpu_worker_poll_handler))
        .route(
            "/api/worker/webgpu/result",
            post(webgpu_worker_result_handler),
        )
        .route("/api/models/inspect", post(inspect_gguf_handler))
        .route("/api/models/:fingerprint/blob", get(model_blob_handler))
        .route("/api/engine/reload", post(reload_model_handler))
        .route("/api/engine/jobs/:id", get(reload_job_handler))
        .route(
            "/api/settings",
            get(get_settings_handler).put(put_settings_handler),
        )
        .route("/api/engine/events", get(engine_events_sse))
        .route(
            "/api/engine/replicas",
            get(get_replicas_handler).post(post_replicas_handler),
        )
        .route("/api/history/record", post(history_record_handler))
        .route("/api/tools/fetch-url", post(fetch_url_tool_handler))
        .route("/v1/chat/completions", post(chat_completions_handler))
        .fallback(static_asset_handler)
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .layer(axum::middleware::from_fn(metrics_middleware))
        .layer(axum::middleware::from_fn(security_headers_middleware));

    if std::env::var("SILICA_DISABLE_ADB_AUTO_CONNECT").as_deref() != Ok("1") {
        let adb_state = state.clone();
        tokio::spawn(async move {
            const ADB_TICK: Duration = Duration::from_secs(5);
            const ADB_TUNNEL_REFRESH: Duration = Duration::from_secs(15);
            let mut last_launch: std::collections::HashMap<String, std::time::Instant> =
                std::collections::HashMap::new();
            let mut cached_tunnels: Vec<AdbTunnelMapping> = Vec::new();
            let mut cached_serials: Option<Vec<String>> = None;
            let mut last_ensure: Option<std::time::Instant> = None;
            loop {
                let serials = tokio::task::spawn_blocking(list_adb_serials)
                    .await
                    .unwrap_or_default();
                let serials_changed = cached_serials.as_ref() != Some(&serials);
                let busy_generating = adb_state.engine.turns.active_turns() > 0
                    || adb_state.reload.active_job.read().await.is_some();
                let due = last_ensure
                    .map(|ts| ts.elapsed() >= ADB_TUNNEL_REFRESH)
                    .unwrap_or(true);
                let should_ensure = !serials.is_empty()
                    && (serials_changed || cached_tunnels.is_empty() || (!busy_generating && due));
                if should_ensure {
                    if let Ok(tunnels) =
                        tokio::task::spawn_blocking(move || ensure_adb_tunnels_only(port)).await
                    {
                        let changed = tunnels != cached_tunnels;
                        cached_tunnels = tunnels;
                        cached_serials = Some(serials);
                        last_ensure = Some(std::time::Instant::now());
                        if changed {
                            adb_state
                                .caches
                                .set_adb_tunnels(cached_tunnels.clone())
                                .await;
                            invalidate_snapshot_cache(&adb_state).await;
                        }
                    }
                } else if serials.is_empty() && !cached_tunnels.is_empty() {
                    cached_tunnels.clear();
                    cached_serials = Some(serials);
                    adb_state.caches.set_adb_tunnels(Vec::new()).await;
                    invalidate_snapshot_cache(&adb_state).await;
                }
                if !busy_generating && !cached_tunnels.is_empty() {
                    let workers = adb_state.registry.active_verified_workers().await;
                    for tunnel in cached_tunnels.clone() {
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
                                last_launch
                                    .insert(tunnel.serial.clone(), std::time::Instant::now());
                                let serial = tunnel.serial.clone();
                                let control_port = tunnel.control_port;
                                let secret = adb_state.cluster_secret.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    launch_adb_worker(&serial, control_port, &secret);
                                })
                                .await;
                            }
                        }
                    }
                }
                tokio::time::sleep(ADB_TICK).await;
            }
        });
    }

    let listener = tokio::net::TcpListener::bind((bind_host.as_str(), port))
        .await
        .expect("Failed to bind clusterd HTTP listener");
    let display_host = if bind_host.contains(':') && !bind_host.starts_with('[') {
        format!("[{}]", bind_host)
    } else {
        bind_host.clone()
    };
    tracing::info!(
        "Silica Cluster pure-Rust Master running on http://{}:{}",
        display_host,
        port
    );
    let shutdown_state = state.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .expect("clusterd server error");
    tracing::info!("Shutdown signal received - stopping supervised llama-server cleanly");
    let _ = shutdown_state.engine.stop().await;
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                let _ = stream.recv().await;
            }
            Err(e) => {
                tracing::warn!("Cannot install SIGTERM handler: {}", e);
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{constant_time_eq, crc8, pairing_payload};
    use crate::gguf::GgufModelCard;
    use crate::planner::{LinkTransport, LiveNodeInput, NodeOs};
    use axum::extract::State;
    use axum::http::HeaderMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
    fn if_none_match_accepts_exact_weak_list_and_wildcard() {
        let etag = snapshot_etag(&serde_json::json!({ "a": 1 }));
        assert!(if_none_match_matches(Some(&etag), &etag));
        assert!(if_none_match_matches(Some(&format!("W/{}", etag)), &etag));
        assert!(if_none_match_matches(
            Some(&format!("\"other\", {}", etag)),
            &etag
        ));
        assert!(if_none_match_matches(Some("*"), &etag));
        assert!(!if_none_match_matches(Some("\"other\""), &etag));
        assert!(!if_none_match_matches(None, &etag));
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
    #[allow(clippy::await_holding_lock)]
    async fn pairing_claim_returns_credentials_once_and_rejects_replay() {
        use axum::http::StatusCode;
        use http_body_util::BodyExt;

        let test_secret = "test-qr-cluster-secret-42".to_string();
        let state = AppState {
            registry: WorkerRegistry::new(test_secret.clone()),
            engine: Arc::new(EngineSupervisor::new()),
            routing: RoutingState::new(),
            models: ModelState::new(),
            webgpu_queue: WebGpuTaskQueue::default(),
            learning: LearningState::default(),
            cluster_mode: Arc::new(RwLock::new("LIVE_CLUSTER".to_string())),
            http_client: reqwest::Client::new(),
            stream_http_client: reqwest::Client::new(),
            api_token: Some("lan-bearer-token-99".to_string()),
            caches: CacheStore::new(),
            reload: ReloadState::new(),
            pairing_codes: Arc::new(RwLock::new(std::collections::HashMap::new())),
            device_tokens: crate::device_tokens::DeviceTokenStore::in_memory(),
            cluster_secret: test_secret.clone(),
            boot_id: generate_boot_id(),
            bind_host: "127.0.0.1".to_string(),
            port: 3000,
        };

        let _rate_limit_guard = crate::routes::ops::lock_pairing_claim_tests();
        crate::routes::ops::reset_pairing_claim_rate_limiter();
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
            axum::extract::ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 41000))),
            Json(serde_json::json!({ "code": code })),
        )
        .await
        .into_response();
        assert_eq!(first.status(), StatusCode::OK);
        let first_bytes = first.into_body().collect().await.unwrap().to_bytes();
        let first_json: serde_json::Value = serde_json::from_slice(&first_bytes).unwrap();
        assert_eq!(first_json["singleUseConsumed"], true);
        assert!(first_json.get("apiToken").is_none());
        assert!(first_json.get("clusterSecret").is_none());
        let device_token = first_json["deviceToken"]
            .as_str()
            .expect("deviceToken issued")
            .to_string();
        assert!(device_token.starts_with(crate::device_tokens::DEVICE_TOKEN_PREFIX));
        let worker_control_token = first_json["workerControlToken"]
            .as_str()
            .expect("workerControlToken issued")
            .to_string();
        assert!(worker_control_token.starts_with(crate::device_tokens::WORKER_CONTROL_TOKEN_PREFIX));
        assert_ne!(worker_control_token, device_token);
        assert_eq!(first_json["scope"], "device");
        let device_id = first_json["deviceId"]
            .as_str()
            .expect("deviceId issued")
            .to_string();
        let verified = state
            .device_tokens
            .verify(&device_token)
            .await
            .expect("issued device token verifies");
        assert_eq!(verified.device_id, device_id);
        assert_eq!(
            verified.worker_control_token.as_deref(),
            Some(worker_control_token.as_str())
        );

        // The issued device token authorizes the narrow worker data-plane surface ...
        assert_eq!(
            crate::auth::authorize_bearer(
                &state.device_tokens,
                "lan-bearer-token-99",
                "/api/cluster/nodes/register",
                Some(&device_token),
            )
            .await,
            Ok(crate::auth::AuthGrant::Device)
        );
        // ... but not cluster-wide admin or read surface, and not device management.
        assert_eq!(
            crate::auth::authorize_bearer(
                &state.device_tokens,
                "lan-bearer-token-99",
                "/api/cluster/state",
                Some(&device_token),
            )
            .await,
            Err(crate::auth::AuthRejection::Forbidden)
        );
        assert_eq!(
            crate::auth::authorize_bearer(
                &state.device_tokens,
                "lan-bearer-token-99",
                "/api/pairing/devices",
                Some(&device_token),
            )
            .await,
            Err(crate::auth::AuthRejection::Forbidden)
        );

        let replay = pairing_claim_handler(
            State(state),
            axum::extract::ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 41000))),
            Json(serde_json::json!({ "code": code })),
        )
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
            profiled_kv_quant: None,
            has_chat_template: true,
            has_native_mtp: false,
            vocab_size: 151936,
            vocab_hash: "abcd1234abcd1234".to_string(),
            mmproj_path: None,
            mmproj_size_mb: 0.0,
            master_pinned_overhead_mb: 400.0,
            lazy_engram_mb: 0.0,
            lazy_engram_external: false,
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

        let payload = build_register_worker_payload(&worker, &snapshot, 7);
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
            "draftSpecType": "draft-dflash",
            "spec_ngram_mod_n_match": 12,
            "lora_adapters": [{ "path": "adapter.gguf" }],
        });
        let merged = merge_load_config(&base, &patch);
        assert_eq!(merged.context_length, 8192);
        assert!(!merged.flash_attn);
        assert_eq!(merged.reasoning_mode.as_deref(), Some("auto"));
        assert_eq!(merged.draft_spec_type.as_deref(), Some("draft-dflash"));
        assert_eq!(merged.spec_ngram_mod_n_match, Some(12));
        assert_eq!(merged.lora_adapters.len(), 1);
        assert_eq!(merged.lora_adapters[0].path, "adapter.gguf");
        assert_eq!(merged.lora_adapters[0].scale, 1.0);
        assert_eq!(
            merged.manual_tensor_split,
            Some(vec![70.0, 10.0, 10.0, 10.0])
        );
    }

    #[tokio::test]
    async fn upstream_pool_distributes_concurrent_requests_and_fails_over_on_503() {
        use axum::http::StatusCode;
        use http_body_util::BodyExt;

        async fn spawn_mock_replica(hits: Arc<AtomicUsize>, fail_503: bool) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock replica");
            let addr = listener.local_addr().unwrap();
            let app = Router::new().route(
                "/v1/chat/completions",
                post(move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::AcqRel);
                        if fail_503 {
                            return (StatusCode::SERVICE_UNAVAILABLE, "busy").into_response();
                        }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let body = concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                            "data: [DONE]\n\n"
                        );
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            body,
                        )
                            .into_response()
                    }
                }),
            );
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            format!("http://{}", addr)
        }

        let hits_r1 = Arc::new(AtomicUsize::new(0));
        let hits_r2 = Arc::new(AtomicUsize::new(0));
        let hits_r3 = Arc::new(AtomicUsize::new(0));
        let url1 = spawn_mock_replica(hits_r1.clone(), false).await;
        let url2 = spawn_mock_replica(hits_r2.clone(), true).await;
        let url3 = spawn_mock_replica(hits_r3.clone(), false).await;

        let state = AppState {
            registry: WorkerRegistry::new("test-secret".to_string()),
            engine: Arc::new(EngineSupervisor::new()),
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
            .routing
            .upstream_pool
            .sync_backends(vec![
                (url1, "r1".to_string(), 10.0),
                (url2, "r2".to_string(), 10.0),
                (url3, "r3".to_string(), 10.0),
            ])
            .await;

        let mut handles = Vec::new();
        for _ in 0..6 {
            let st = state.clone();
            handles.push(tokio::spawn(async move {
                let resp = chat_completions_handler(
                    State(st),
                    HeaderMap::new(),
                    Json(serde_json::json!({
                        "stream": true,
                        "messages": [{"role": "user", "content": "hi"}]
                    })),
                )
                .await;
                assert_eq!(resp.status(), StatusCode::OK);
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                let text = String::from_utf8_lossy(&bytes).to_string();
                assert!(text.contains("[DONE]"), "missing [DONE] in: {}", text);
                assert!(!text.contains("error"), "unexpected SSE error: {}", text);
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
        assert!(
            hits_r1.load(Ordering::Acquire) >= 2,
            "r1 should serve concurrent load"
        );
        assert!(
            hits_r3.load(Ordering::Acquire) >= 2,
            "r3 should serve concurrent load"
        );
        assert!(
            hits_r2.load(Ordering::Acquire) >= 1,
            "r2 should have been tried once before marking unhealthy"
        );
        let snap = state.routing.upstream_pool.snapshot_json().await;
        for entry in snap {
            assert_eq!(entry["activeTurns"], 0);
        }

        // Prefill-aware routing: heavy/vision prompts prefer master-host; WebGpuTaskQueue completes tasks.
        state
            .routing
            .upstream_pool
            .sync_backends(vec![
                (
                    "http://127.0.0.1:18080".to_string(),
                    "master-host".to_string(),
                    25.0,
                ),
                (
                    "http://127.0.0.1:18081".to_string(),
                    "replica-1".to_string(),
                    28.0,
                ),
            ])
            .await;
        state
            .routing
            .upstream_pool
            .update_ema_split("http://127.0.0.1:18080", 25.0, Some(600.0))
            .await;
        let heavy_req = serde_json::json!({
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA==" } },
                    { "type": "text", "text": "describe this" }
                ]
            }]
        });
        let heavy_profile = classify_chat_request(&heavy_req);
        assert!(heavy_profile.is_heavy_prefill());
        let (chosen_heavy, heavy_guard) = state
            .routing
            .upstream_pool
            .select_backend_for_request(&[], Some(&heavy_profile))
            .await
            .unwrap();
        assert_eq!(chosen_heavy.node_id, "master-host");
        let short_profile = classify_chat_request(&serde_json::json!({
            "messages": [{ "role": "user", "content": "hi" }]
        }));
        let (chosen_short, short_guard) = state
            .routing
            .upstream_pool
            .select_backend_for_request(&[], Some(&short_profile))
            .await
            .unwrap();
        assert_eq!(chosen_short.node_id, "replica-1");
        drop(short_guard);
        drop(heavy_guard);

        let q = state.webgpu_queue.clone();
        let dispatch_fut = tokio::spawn(async move {
            q.dispatch(
                serde_json::json!({ "prompt": "hi" }),
                Duration::from_secs(2),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let polled = state.webgpu_queue.poll_next().await.expect("task queued");
        assert!(
            state
                .webgpu_queue
                .complete(&polled.task_id, Ok("webgpu-ok".to_string()))
                .await
        );
        assert_eq!(dispatch_fut.await.unwrap().unwrap(), "webgpu-ok");
    }

    #[tokio::test]
    async fn calibrate_endpoint_probes_master_and_updates_verified_worker_link() {
        use crate::discovery::WorkerRegisterRequest;
        use crate::protocol::{decode_v11_request, encode_v11_reply, WorkerHandshakeStatus};
        use http_body_util::BodyExt;
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let secret = "calibrate-test-secret";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let port = listener.local_addr().expect("local addr").port();
        let server_secret = secret.to_string();
        let server = std::thread::spawn(move || {
            for _ in 0..24 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 32];
                if stream.read_exact(&mut buf).is_err() {
                    continue;
                }
                if let Some(req) = decode_v11_request(&server_secret, &buf) {
                    let reply = encode_v11_reply(
                        &server_secret,
                        &req.nonce,
                        2048,
                        4,
                        0,
                        WorkerHandshakeStatus::Ready,
                    );
                    if stream.write_all(&reply).is_err() || stream.flush().is_err() {
                        continue;
                    }
                    let mut magic = [0u8; 4];
                    if stream.read_exact(&mut magic).is_ok() && &magic == b"BWPR" {
                        let mut len_buf = [0u8; 4];
                        if stream.read_exact(&mut len_buf).is_ok() {
                            let len = u32::from_le_bytes(len_buf) as usize;
                            let mut payload = vec![0u8; len];
                            if stream.read_exact(&mut payload).is_ok() {
                                let _ = stream.write_all(b"BWOK");
                                let _ = stream.write_all(&len_buf);
                                let _ = stream.write_all(&payload);
                                let _ = stream.flush();
                            }
                        }
                    }
                }
            }
        });

        let state = AppState {
            registry: WorkerRegistry::new(secret.to_string()),
            engine: Arc::new(EngineSupervisor::new()),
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
            cluster_secret: secret.to_string(),
            boot_id: generate_boot_id(),
            bind_host: "127.0.0.1".to_string(),
            port: 3000,
        };

        let req = WorkerRegisterRequest {
            id: "mac-studio-worker".to_string(),
            label: "Workstation (macOS)".to_string(),
            os_type: "macos".to_string(),
            ip: "127.0.0.1".to_string(),
            rpc_port: Some(port),
            link_type: "Ethernet 1G Switch".to_string(),
            total_ram_mb: 32768.0,
            available_ram_mb: 24576.0,
            big_cores: Some(8),
            compute_tflops: Some(6.4),
            mem_bw_gbps: Some(200.0),
            native_rpc_ready: Some(true),
            ggml_rpc_opcode_ready: Some(true),
            ..Default::default()
        };
        let registered = state
            .registry
            .register_and_verify(req, None)
            .await
            .expect("register");
        assert_eq!(registered.os, NodeOs::Linux);

        let resp = cluster_calibrate_handler(State(state))
            .await
            .into_response();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(body["ok"], true);
        assert!(body["master"]["memBwGbps"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(body["master"]["cpuComputeTflops"].as_f64().unwrap_or(0.0) > 0.0);
        let cal = &body["calibratedWorkers"][0];
        assert_eq!(cal["nodeId"], "mac-studio-worker");
        assert_eq!(cal["ok"], true);
        assert!(cal["rttP95Ms"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(cal["bandwidthMbps"].as_f64().unwrap_or(0.0) > 0.0);
        drop(server);
    }
}
