use crate::state::*;
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.bytes().zip(b.bytes()) {
        diff |= left ^ right;
    }
    diff == 0
}

pub async fn auth_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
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
            .and_then(|v| v.strip_prefix("Bearer "))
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

pub fn generate_ephemeral_pairing_code() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes.copy_from_slice(&seed.to_le_bytes());
    }
    let mut out = String::with_capacity(32);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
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
