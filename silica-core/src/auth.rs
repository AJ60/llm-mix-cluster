use crate::device_tokens::{DeviceTokenStore, ADMIN_SCOPE};
use crate::metrics::auth_failures_total_inc;
use crate::state::*;
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};

use sha2::{Digest, Sha256};

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ha = Sha256::digest(a.as_bytes());
    let hb = Sha256::digest(b.as_bytes());
    let mut diff = 0u8;
    for (&x, &y) in ha.iter().zip(hb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_allowed_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((addr, suffix)) = rest.split_once(']') else {
            return false;
        };
        let suffix_ok = suffix.is_empty()
            || suffix
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
        return suffix_ok && addr == "::1";
    }
    if trimmed == "::1" {
        return true;
    }
    let host_only = if let Some((addr, port)) = trimmed.split_once(':') {
        if port.contains(':') || port.is_empty() || port.parse::<u16>().is_err() {
            return false;
        }
        addr
    } else {
        trimmed.as_str()
    };
    matches!(host_only, "127.0.0.1" | "localhost")
}

fn extract_bearer_token(header_val: &str) -> Option<&str> {
    let trimmed = header_val.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
        Some(trimmed[7..].trim())
    } else {
        None
    }
}

/// Public endpoints that work without a bearer token (static assets plus the
/// unauthenticated health/beacon/pairing-claim discovery surface).
pub fn is_public_path(path: &str) -> bool {
    path == "/health"
        || path == "/api/cluster/beacon"
        || path == "/api/pairing/claim"
        || (!path.starts_with("/api") && !path.starts_with("/v1") && path != "/metrics")
}

/// Device-management endpoints require an admin credential (the static
/// `CLUSTER_API_TOKEN` or a device record explicitly scoped `admin`).
pub fn is_admin_path(path: &str) -> bool {
    path == "/api/pairing/devices" || path.starts_with("/api/pairing/devices/")
}

/// Narrow surface a paired device token may touch on the master's HTTP API.
/// Everything else non-public requires Admin scope. Worker control (`+2000`)
/// uses `sil_wctl_` tokens on the worker side, not this HTTP API.
pub fn is_worker_allowed_path(path: &str) -> bool {
    path == "/api/cluster/nodes/register"
        || path == "/api/cluster/nodes/unregister"
        || path == "/api/worker/webgpu/poll"
        || path == "/api/worker/webgpu/result"
        || path == "/api/cluster/hardware"
        || (path.starts_with("/api/models/") && path.ends_with("/blob"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthGrant {
    Admin,
    Device,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthRejection {
    /// Missing or unknown token.
    Unauthorized,
    /// Valid device token, but the endpoint requires admin scope.
    Forbidden,
}

/// Authenticated caller metadata attached to each request by `auth_middleware`.
/// `authenticated` is false for public paths and no-token loopback dev mode.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AuthIdentity {
    pub authenticated: bool,
    pub grant: AuthGrant,
    pub device_id: Option<String>,
}

impl Default for AuthIdentity {
    fn default() -> Self {
        Self {
            authenticated: false,
            grant: AuthGrant::Device,
            device_id: None,
        }
    }
}

/// Resolve a bearer token against the static admin credential and the
/// per-device token registry, retaining the device id when a device token was
/// used. Revoked/unknown tokens are unauthorized; valid non-admin device tokens
/// are forbidden from admin-only endpoints.
pub async fn authenticate_bearer(
    device_tokens: &DeviceTokenStore,
    admin_token: &str,
    path: &str,
    bearer: Option<&str>,
) -> Result<AuthIdentity, AuthRejection> {
    let Some(token) = bearer.map(str::trim).filter(|t| !t.is_empty()) else {
        return Err(AuthRejection::Unauthorized);
    };
    if constant_time_eq(token, admin_token) {
        return Ok(AuthIdentity {
            authenticated: true,
            grant: AuthGrant::Admin,
            device_id: None,
        });
    }
    let Some(record) = device_tokens.verify(token).await else {
        return Err(AuthRejection::Unauthorized);
    };
    let admin_scope = record.scope.eq_ignore_ascii_case(ADMIN_SCOPE);
    if is_admin_path(path) && !admin_scope {
        return Err(AuthRejection::Forbidden);
    }
    // Device tokens are limited to the narrow worker data-plane surface;
    // admin tokens (CLUSTER_API_TOKEN or admin-scoped device records) reach
    // every non-public endpoint.
    if !admin_scope && !is_worker_allowed_path(path) {
        return Err(AuthRejection::Forbidden);
    }
    Ok(AuthIdentity {
        authenticated: true,
        grant: if admin_scope {
            AuthGrant::Admin
        } else {
            AuthGrant::Device
        },
        device_id: Some(record.device_id),
    })
}

/// Resolve a bearer token to its authorization grant (without identity details).
#[allow(dead_code)]
pub async fn authorize_bearer(
    device_tokens: &DeviceTokenStore,
    admin_token: &str,
    path: &str,
    bearer: Option<&str>,
) -> Result<AuthGrant, AuthRejection> {
    authenticate_bearer(device_tokens, admin_token, path, bearer)
        .await
        .map(|identity| identity.grant)
}

/// Legacy rollout escape hatch: when set to `1`, `/api/pairing/claim` keeps
/// returning the global `apiToken`/`clusterSecret` fields for old clients.
pub fn pairing_legacy_secrets_enabled() -> bool {
    std::env::var("SILICA_PAIRING_LEGACY_SECRETS")
        .map(|value| value == "1")
        .unwrap_or(false)
}

pub async fn auth_middleware(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let mut identity = AuthIdentity::default();
    // DNS-rebinding defense for unauthenticated loopback binds: reject browser/HTTP
    // requests with a missing, duplicate, non-UTF-8, or non-loopback Host header.
    if state.api_token.is_none() && is_allowed_loopback_host(&state.bind_host) {
        let mut hosts = request.headers().get_all(header::HOST).iter();
        let valid_host = match (hosts.next(), hosts.next()) {
            (Some(val), None) => val.to_str().ok().is_some_and(is_allowed_loopback_host),
            _ => false,
        };
        if !valid_host {
            auth_failures_total_inc();
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "ok": false, "error": "Invalid Host header for loopback master" })),
            )
                .into_response();
        }
    }
    if let Some(expected) = state.api_token.as_deref() {
        let path = request.uri().path().to_string();
        if !is_public_path(&path) {
            let bearer = request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(extract_bearer_token);
            match authenticate_bearer(&state.device_tokens, expected, &path, bearer).await {
                Ok(auth) => identity = auth,
                Err(AuthRejection::Unauthorized) => {
                    auth_failures_total_inc();
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(serde_json::json!({ "ok": false, "error": "Bearer token required" })),
                    )
                        .into_response();
                }
                Err(AuthRejection::Forbidden) => {
                    auth_failures_total_inc();
                    return (
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({
                            "ok": false,
                            "error": "Insufficient scope for this endpoint"
                        })),
                    )
                        .into_response();
                }
            }
        }
    } else if let Some(bearer) = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(extract_bearer_token)
    {
        // Loopback dev mode (no CLUSTER_API_TOKEN): still resolve a presented
        // paired device token so handlers (e.g. worker registration) can look up
        // the device's per-device HMAC key.
        if let Some(record) = state.device_tokens.verify(bearer).await {
            let admin_scope = record.scope.eq_ignore_ascii_case(ADMIN_SCOPE);
            identity = AuthIdentity {
                authenticated: true,
                grant: if admin_scope {
                    AuthGrant::Admin
                } else {
                    AuthGrant::Device
                },
                device_id: Some(record.device_id),
            };
        }
    }
    request.extensions_mut().insert(identity);
    next.run(request).await
}

pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; frame-src 'none'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'";

const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), payment=()";

/// Attach baseline browser hardening headers to every response (embedded UI
/// assets and API JSON alike). HSTS is intentionally absent until TLS lands.
pub fn apply_security_headers(headers: &mut HeaderMap) {
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry(HeaderName::from_static("referrer-policy"))
        .or_insert(HeaderValue::from_static("no-referrer"));
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert(HeaderValue::from_static("DENY"));
    headers
        .entry(HeaderName::from_static("content-security-policy"))
        .or_insert(HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    headers
        .entry(HeaderName::from_static("permissions-policy"))
        .or_insert(HeaderValue::from_static(PERMISSIONS_POLICY));
}

pub async fn security_headers_middleware(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    apply_security_headers(response.headers_mut());
    response
}

/// Generates a 128-bit hex pairing code. Fails closed if the OS CSPRNG is
/// unavailable instead of falling back to a predictable timestamp seed.
pub fn generate_ephemeral_pairing_code() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes)
        .map_err(|e| format!("OS CSPRNG unavailable for pairing code: {}", e))?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    Ok(out)
}

pub fn pairing_payload_for_host(host: &str, port: u16, code: &str) -> String {
    format!(
        "clusterd://pair?master={}:{}&rpc=50055&code={}",
        host, port, code
    )
}

#[cfg(test)]
pub fn pairing_payload(port: u16, code: &str) -> String {
    pairing_payload_for_host("127.0.0.1", port, code)
}

pub fn is_tun_or_benchmark_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    // 198.18.0.0/15 (RFC 2544, commonly used by VPN/TUN fake-IP adapters like NetSwitch/Clash)
    // and 169.254.0.0/16 (link-local).
    (o[0] == 198 && (o[1] == 18 || o[1] == 19)) || (o[0] == 169 && o[1] == 254)
}

pub fn resolve_lan_ipv4() -> Option<String> {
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

pub fn crc8(data: &[u8]) -> u8 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_tokens::{DeviceTokenStore, ADMIN_SCOPE, DEVICE_SCOPE};

    #[test]
    fn host_allowlist_and_bearer_parser_handle_edge_cases() {
        assert!(is_allowed_loopback_host("127.0.0.1:3000"));
        assert!(is_allowed_loopback_host("localhost:3000"));
        assert!(is_allowed_loopback_host("[::1]:3000"));
        assert!(is_allowed_loopback_host("[::1]"));
        assert!(is_allowed_loopback_host("::1"));
        assert!(is_allowed_loopback_host("127.0.0.1"));
        assert!(!is_allowed_loopback_host("[::1]evil"));
        assert!(!is_allowed_loopback_host("[::1]:notaport"));
        assert!(!is_allowed_loopback_host("evil.com:3000"));
        assert!(!is_allowed_loopback_host("127.0.0.1.evil.com:3000"));
        assert_eq!(extract_bearer_token("bearer abc123 "), Some("abc123"));
        assert_eq!(extract_bearer_token("Bearer xyz"), Some("xyz"));
        assert_eq!(extract_bearer_token("Basic abc"), None);
    }

    #[test]
    fn public_and_admin_path_classification() {
        assert!(is_public_path("/health"));
        assert!(is_public_path("/api/cluster/beacon"));
        assert!(is_public_path("/api/pairing/claim"));
        assert!(is_public_path("/"));
        assert!(is_public_path("/assets/index.js"));
        assert!(!is_public_path("/metrics"));
        assert!(!is_public_path("/api/cluster/state"));
        assert!(!is_public_path("/v1/models"));
        assert!(is_admin_path("/api/pairing/devices"));
        assert!(is_admin_path("/api/pairing/devices/dev_1/revoke"));
        assert!(!is_admin_path("/api/pairing/claim"));
        assert!(!is_admin_path("/api/pairing/devicesX"));
    }

    #[tokio::test]
    async fn device_tokens_authorize_and_admin_endpoints_require_admin_scope() {
        let store = DeviceTokenStore::in_memory();
        let issued_device = store
            .issue("phone", DEVICE_SCOPE, Some("node-1"))
            .await
            .expect("issue");
        let device = issued_device.record;
        let device_token = issued_device.device_token;
        let issued_admin = store
            .issue("laptop", ADMIN_SCOPE, None)
            .await
            .expect("issue");
        let admin = issued_admin.record;
        let admin_device_token = issued_admin.device_token;

        // Static admin token grants admin everywhere.
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/cluster/state",
                Some("master-token")
            )
            .await,
            Ok(AuthGrant::Admin)
        );
        // Paired device token reaches only the narrow worker data-plane surface.
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/cluster/nodes/register",
                Some(&device_token)
            )
            .await,
            Ok(AuthGrant::Device)
        );
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/models/abc123/blob",
                Some(&device_token)
            )
            .await,
            Ok(AuthGrant::Device)
        );
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/cluster/hardware",
                Some(&device_token)
            )
            .await,
            Ok(AuthGrant::Device)
        );
        // ...but not cluster-wide admin or read surface.
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/cluster/state",
                Some(&device_token)
            )
            .await,
            Err(AuthRejection::Forbidden)
        );
        assert_eq!(
            authorize_bearer(&store, "master-token", "/v1/models", Some(&device_token)).await,
            Err(AuthRejection::Forbidden)
        );
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/engine/reload",
                Some(&device_token)
            )
            .await,
            Err(AuthRejection::Forbidden)
        );
        // ...but not device management.
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/pairing/devices",
                Some(&device_token)
            )
            .await,
            Err(AuthRejection::Forbidden)
        );
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/pairing/devices/abc/revoke",
                Some(&device_token)
            )
            .await,
            Err(AuthRejection::Forbidden)
        );
        // An admin-scoped device token can manage devices.
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/pairing/devices",
                Some(&admin_device_token)
            )
            .await,
            Ok(AuthGrant::Admin)
        );
        // Missing/unknown tokens are unauthorized.
        assert_eq!(
            authorize_bearer(&store, "master-token", "/api/cluster/state", None).await,
            Err(AuthRejection::Unauthorized)
        );
        assert_eq!(
            authorize_bearer(&store, "master-token", "/api/cluster/state", Some("bogus")).await,
            Err(AuthRejection::Unauthorized)
        );
        // Revocation takes effect immediately.
        assert!(store.revoke(&device.device_id).await.expect("revoke"));
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/cluster/state",
                Some(&device_token)
            )
            .await,
            Err(AuthRejection::Unauthorized)
        );
        // Rotation invalidates the previous token and keeps the admin scope intact.
        let rotated = store
            .rotate(&admin.device_id)
            .await
            .expect("rotate")
            .expect("record");
        let new_token = rotated.device_token;
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/pairing/devices",
                Some(&new_token)
            )
            .await,
            Ok(AuthGrant::Admin)
        );
        assert_eq!(
            authorize_bearer(
                &store,
                "master-token",
                "/api/pairing/devices",
                Some(&admin_device_token)
            )
            .await,
            Err(AuthRejection::Unauthorized)
        );
    }

    #[test]
    fn security_headers_are_applied_without_overwriting_existing_values() {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("permissions-policy"),
            HeaderValue::from_static("camera=(self)"),
        );
        apply_security_headers(&mut headers);
        assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
        assert_eq!(headers.get("referrer-policy").unwrap(), "no-referrer");
        assert_eq!(
            headers.get("content-security-policy").unwrap(),
            CONTENT_SECURITY_POLICY
        );
        assert_eq!(headers.get("permissions-policy").unwrap(), "camera=(self)");
    }
}
