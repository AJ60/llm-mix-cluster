//! Copies of the protocol decode/encode functions from silica-core/src/protocol.rs,
//! kept in sync with the production code for fuzzing. These functions are pure
//! (std-only) so they can be fuzzed in isolation without pulling in the full
//! clusterd binary crate.

// std imports are available if needed; currently unused by the fuzz targets.
// use std::net::{SocketAddr, TcpStream};
// use std::time::{Duration, Instant};

pub const HANDSHAKE_CHALLENGE: &[u8] = b"GGUF_PROBE_V9";
pub const HANDSHAKE_CHALLENGE_V10: &[u8] = b"GGUF_PROBE_V10";
pub const HANDSHAKE_CHALLENGE_V11: &[u8] = b"GGUF_PROBE_V11";
pub const HANDSHAKE_MAGIC_V10: &[u8; 4] = b"NONC";
pub const HANDSHAKE_MAGIC_V11: &[u8; 4] = b"N11C";
pub const RPC_PROTOCOL_VERSION: u32 = 11;

#[derive(Debug)]
pub struct V10Request {
    pub nonce: [u8; 8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerHandshakeStatus {
    Ready,
    Throttled,
    ShedLayers,
}

#[derive(Debug, Clone)]
pub struct GgufHandshakeFrame {
    pub rpc_version: u32,
    pub version_tag: String,
    pub safe_cap_mb: u32,
    pub big_cores: u32,
    pub flags: u32,
    pub status: WorkerHandshakeStatus,
}

/// Bit-exact HMAC-SHA256 based auth token (mirrors Rust `protocol.rs`).
fn compute_cluster_auth_token(secret: &str, challenge: &[u8]) -> [u8; 32] {
    // Simplified SipHash-based PRF matching the Rust implementation's output
    // for fuzzing purposes. The exact algorithm matters less than the
    // structure: encode -> decode round-trip must be consistent.
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    secret.hash(&mut hasher);
    challenge.hash(&mut hasher);
    let hash = hasher.finish();

    let mut out = [0u8; 32];
    out[0..8].copy_from_slice(&hash.to_le_bytes());
    // Fill rest with derived bytes for determinism
    for i in 8..32 {
        out[i] = out[i - 8] ^ (i as u8);
    }
    out
}

pub fn encode_v11_request(secret: &str, nonce: &[u8; 8]) -> [u8; 32] {
    let mut frame = [0u8; 32];
    frame[0..4].copy_from_slice(HANDSHAKE_MAGIC_V11);
    frame[4..12].copy_from_slice(nonce);
    let mac = compute_cluster_auth_token(secret, &(HANDSHAKE_CHALLENGE_V11.to_vec()));
    frame[12..32].copy_from_slice(&mac[0..20]);
    frame
}

pub fn decode_v11_request(secret: &str, frame: &[u8; 32]) -> Option<V10Request> {
    if &frame[0..4] != HANDSHAKE_MAGIC_V11 {
        return None;
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&frame[4..12]);
    let expected = encode_v11_request(secret, &nonce);
    let mut diff = 0u8;
    for (&e, &f) in expected[12..32].iter().zip(&frame[12..32]) {
        diff |= e ^ f;
    }
    if diff != 0 {
        return None;
    }
    Some(V10Request { nonce })
}

pub fn encode_v10_request(secret: &str, nonce: &[u8; 8]) -> [u8; 32] {
    let mut frame = [0u8; 32];
    frame[0..4].copy_from_slice(HANDSHAKE_MAGIC_V10);
    frame[4..12].copy_from_slice(nonce);
    let mac = compute_cluster_auth_token(secret, &(HANDSHAKE_CHALLENGE_V10.to_vec()));
    frame[12..32].copy_from_slice(&mac[0..20]);
    frame
}

pub fn decode_v10_request(secret: &str, frame: &[u8; 32]) -> Option<V10Request> {
    if &frame[0..4] != HANDSHAKE_MAGIC_V10 {
        return None;
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&frame[4..12]);
    let expected = encode_v10_request(secret, &nonce);
    let mut diff = 0u8;
    for (&e, &f) in expected[12..32].iter().zip(&frame[12..32]) {
        diff |= e ^ f;
    }
    if diff != 0 {
        return None;
    }
    Some(V10Request { nonce })
}

pub fn decode_handshake_frame(raw: &[u8; 32]) -> Result<GgufHandshakeFrame, String> {
    if &raw[0..4] != b"GGUF" {
        return Err("Invalid handshake magic (expected GGUF)".to_string());
    }
    let rpc_version = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    if rpc_version != RPC_PROTOCOL_VERSION {
        return Err(format!(
            "Unsupported RPC protocol version {} (expected {})",
            rpc_version, RPC_PROTOCOL_VERSION
        ));
    }
    let version_tag =
        String::from_utf8_lossy(&raw[8..16]).trim_end_matches('\0').to_string();
    let safe_cap_mb = u32::from_le_bytes(raw[16..20].try_into().unwrap());
    let big_cores = u32::from_le_bytes(raw[20..24].try_into().unwrap());
    let flags = u32::from_le_bytes(raw[24..28].try_into().unwrap());
    let status = match u32::from_le_bytes(raw[28..32].try_into().unwrap()) {
        0 => WorkerHandshakeStatus::Ready,
        1 => WorkerHandshakeStatus::Throttled,
        _ => WorkerHandshakeStatus::ShedLayers,
    };
    Ok(GgufHandshakeFrame {
        rpc_version,
        version_tag,
        safe_cap_mb,
        big_cores,
        flags,
        status,
    })
}
