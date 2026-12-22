use crate::state::*;
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let left = a.get(i).copied().unwrap_or(0);
        let right = b.get(i).copied().unwrap_or(0);
        diff |= (left ^ right) as usize;
    }
    diff == 0
}

fn is_allowed_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if trimmed.matches(':').count() == 1 {
        trimmed.split(':').next().unwrap_or("")
    } else {
        trimmed.as_str()
    };
    matches!(host_only, "127.0.0.1" | "localhost" | "::1")
}

fn extract_bearer_token(header_val: &str) -> Option<&str> {
    let trimmed = header_val.trim();
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
        Some(trimmed[7..].trim())
    } else {
        None
    }
}

pub async fn auth_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    // DNS-rebinding defense for unauthenticated loopback binds: reject browser/HTTP
    // requests whose Host header is not loopback when the master binds loopback only.
    if state.api_token.is_none() && is_allowed_loopback_host(&state.bind_host) {
        if let Some(host_val) = request
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
        {
            if !is_allowed_loopback_host(host_val) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({ "ok": false, "error": "Invalid Host header for loopback master" })),
                )
                    .into_response();
            }
        }
    }
    if let Some(expected) = state.api_token {
        let path = request.uri().path().to_string();
        let public = path == "/health"
            || path == "/api/cluster/beacon"
            || path == "/api/pairing/claim"
            || (!path.starts_with("/api") && !path.starts_with("/v1"));
        let authorized = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(extract_bearer_token)
            .map(|token| constant_time_eq(token, &expected))
            .unwrap_or(false);
        if !public && !authorized {
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "ok": false, "error": "Bearer token required" })),
            )
                .into_response();
        }
    }
    next.run(request).await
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

    #[test]
    fn host_allowlist_and_bearer_parser_handle_edge_cases() {
        assert!(is_allowed_loopback_host("127.0.0.1:3000"));
        assert!(is_allowed_loopback_host("localhost:3000"));
        assert!(is_allowed_loopback_host("[::1]:3000"));
        assert!(is_allowed_loopback_host("127.0.0.1"));
        assert!(!is_allowed_loopback_host("evil.com:3000"));
        assert!(!is_allowed_loopback_host("127.0.0.1.evil.com:3000"));
        assert_eq!(extract_bearer_token("bearer abc123 "), Some("abc123"));
        assert_eq!(extract_bearer_token("Bearer xyz"), Some("xyz"));
        assert_eq!(extract_bearer_token("Basic abc"), None);
    }
}
