#![allow(dead_code)]
//! Bit-exact 32-byte GGUF / RPC v9 / v1.0.0 handshake & keyed authentication protocol.
//! Matches Android Kotlin `RpcService.computeClusterAuthToken` and `build32ByteGgufHandshake`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

pub const HANDSHAKE_CHALLENGE: &[u8] = b"GGUF_PROBE_V9";
pub const RPC_PROTOCOL_VERSION: u32 = 9;
pub const STOCK_VERSION_TAG: &[u8; 8] = b"v1.0.0\0\0";

pub const FLAG_VULKAN_FP16: u32 = 1 << 0;
pub const FLAG_ARM_DOTPROD: u32 = 1 << 1;
pub const FLAG_ELF_16KB_ALIGNED: u32 = 1 << 2;
pub const FLAG_SBC_CORTEX_A72: u32 = 1 << 3;
pub const FLAG_PLATFORM_WINDOWS: u32 = 1 << 4;
pub const FLAG_PLATFORM_LINUX: u32 = 1 << 5;
pub const FLAG_PLATFORM_ANDROID: u32 = 1 << 6;
pub const FLAG_PLATFORM_MACOS: u32 = 1 << 7;
pub const FLAG_LEGACY_HARDWARE: u32 = 1 << 8;
pub const FLAG_LEGACY_GRAPHICS: u32 = 1 << 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerHandshakeStatus {
    Ready = 0,
    Throttled = 1,
    ShedLayers = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufHandshakeFrame {
    pub rpc_version: u32,
    pub version_tag: String,
    pub safe_cap_mb: u32,
    pub big_cores: u32,
    pub flags: u32,
    pub status: WorkerHandshakeStatus,
}

pub fn protocol_label(rpc_version: u32) -> &'static str {
    match rpc_version {
        HANDSHAKE_VERSION_V11 => "v11_hmac",
        HANDSHAKE_VERSION_V10 => "v10_legacy",
        9 => "v9_legacy",
        _ => "webgpu",
    }
}

impl GgufHandshakeFrame {
    pub fn negotiated_protocol(&self) -> &'static str {
        protocol_label(self.rpc_version)
    }
}

/// Bit-exact Rust reference implementation of the 32-byte keyed auth token.
pub fn compute_cluster_auth_token(secret: &str, challenge: &[u8]) -> [u8; 32] {
    let mut state: [u64; 4] = [
        0x6a09e667f3bcc908u64,
        0xbb67ae8584caa73bu64,
        0x3c6ef372fe94f82bu64,
        0xa54ff53a5f1d36f1u64,
    ];

    let secret_bytes = secret.as_bytes();
    let total_len = secret_bytes.len() + challenge.len();
    for i in 0..total_len {
        let b = if i < secret_bytes.len() {
            secret_bytes[i]
        } else {
            challenge[i - secret_bytes.len()]
        } as u64;
        let lane = i & 3;
        let next_lane = (lane + 1) & 3;
        let mixed = state[lane]
            .wrapping_add(b.wrapping_mul(0x9e3779b97f4a7c15u64))
            .rotate_left(13);
        state[lane] = mixed ^ state[next_lane];
    }

    for round in 0u64..8u64 {
        for slot in &mut state {
            *slot = slot
                .wrapping_mul(0xbf58476d1ce4e5b9u64)
                .wrapping_add(round)
                .rotate_right(17);
        }
    }

    let mut out = [0u8; 32];
    for (idx, word) in state.iter().enumerate() {
        out[idx * 8..(idx + 1) * 8].copy_from_slice(&word.to_le_bytes());
    }
    out
}

pub const HANDSHAKE_CHALLENGE_V10: &[u8] = b"GGUF_PROBE_V10";
pub const REPLY_CHALLENGE_V10: &[u8] = b"GGUF_REPLY_V10";
pub const HANDSHAKE_MAGIC_V10: &[u8; 4] = b"NONC";
pub const HANDSHAKE_VERSION_V10: u32 = 10;
pub const HANDSHAKE_CHALLENGE_V11: &[u8] = b"GGUF_PROBE_V11";
pub const REPLY_CHALLENGE_V11: &[u8] = b"GGUF_REPLY_V11";
pub const HANDSHAKE_MAGIC_V11: &[u8; 4] = b"N11C";
pub const HANDSHAKE_VERSION_V11: u32 = 11;
pub const BANDWIDTH_REQUEST_MAGIC: &[u8; 4] = b"BWPR";
pub const BANDWIDTH_REPLY_MAGIC: &[u8; 4] = b"BWOK";
pub const BANDWIDTH_PROBE_BYTES: usize = 256 * 1024;

/// Well-known fallback secret. Only acceptable for loopback-only development.
pub const DEFAULT_CLUSTER_SECRET: &str = "clusterd-default-hmac-key";

/// True when the secret is empty or the published default; such a secret must never
/// authenticate a non-loopback (LAN/Wi-Fi) peer.
pub fn is_default_cluster_secret(secret: &str) -> bool {
    let trimmed = secret.trim();
    trimmed.is_empty() || trimmed == DEFAULT_CLUSTER_SECRET
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Incremental RFC 6234 SHA-256 hasher (zero external crates).
pub struct Sha256Hasher {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress_block(h: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            *slot = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (i, &k) in SHA256_K.iter().enumerate() {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                Self::compress_block(&mut self.h, &self.buf);
                self.buf_len = 0;
            }
        }
        for block in data.as_chunks::<64>().0 {
            Self::compress_block(&mut self.h, block);
        }
        let rem = data.len() % 64;
        if rem > 0 {
            let tail = &data[data.len() - rem..];
            self.buf[..rem].copy_from_slice(tail);
            self.buf_len = rem;
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            Self::compress_block(&mut self.h, &self.buf);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress_block(&mut self.h, &self.buf);

        let mut out = [0u8; 32];
        for (idx, word) in self.h.iter().enumerate() {
            out[idx * 4..(idx + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// Pure RFC 6234 SHA-256 digest (zero external crates).
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

/// Streaming lowercase SHA-256 hex digest over any file in constant memory.
pub fn sha256_file_hex(path: &std::path::Path) -> Result<String, String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("open {} failed: {}", path.display(), e))?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read {} failed: {}", path.display(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{:02x}", b)).collect())
}

/// Pure RFC 2104 HMAC-SHA256 authenticator.
pub fn hmac_sha256_bytes(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256_bytes(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + message.len());
    for &b in &key_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(message);
    let inner_hash = sha256_bytes(&inner);

    let mut outer = [0u8; 96];
    for (idx, &b) in key_block.iter().enumerate() {
        outer[idx] = b ^ 0x5c;
    }
    outer[64..96].copy_from_slice(&inner_hash);
    sha256_bytes(&outer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V10Request {
    pub nonce: [u8; 8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V10Reply {
    pub nonce: [u8; 8],
    pub safe_cap_mb: u32,
    pub big_cores: u8,
    pub flags: u16,
    pub status: WorkerHandshakeStatus,
}

#[derive(Debug, Clone, Copy)]
pub struct LinkQuality {
    pub rtt_ms: f64,
    pub rtt_p95_ms: f64,
    pub bandwidth_mbps: f64,
    pub pkt_loss_pct: f64,
}

/// Generates an 8-byte handshake nonce. Fails closed if the OS CSPRNG is
/// unavailable instead of panicking inside request/worker paths.
pub fn random_nonce() -> Result<[u8; 8], String> {
    let mut nonce = [0u8; 8];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| format!("OS CSPRNG unavailable for protocol nonce: {e}"))?;
    Ok(nonce)
}

fn v10_challenge(prefix: &[u8], nonce: &[u8; 8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(prefix.len() + 8);
    data.extend_from_slice(prefix);
    data.extend_from_slice(nonce);
    data
}

pub fn encode_v10_request(secret: &str, nonce: &[u8; 8]) -> [u8; 32] {
    let token = compute_cluster_auth_token(secret, &v10_challenge(HANDSHAKE_CHALLENGE_V10, nonce));
    let mut out = [0u8; 32];
    out[0..4].copy_from_slice(HANDSHAKE_MAGIC_V10);
    out[4..12].copy_from_slice(nonce);
    out[12..32].copy_from_slice(&token[0..20]);
    out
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

fn reply_mac(
    secret: &str,
    nonce: &[u8; 8],
    safe_cap_mb: u32,
    big_cores: u8,
    flags: u16,
    status: WorkerHandshakeStatus,
) -> [u8; 8] {
    let mut data = v10_challenge(REPLY_CHALLENGE_V10, nonce);
    data.extend_from_slice(&safe_cap_mb.to_le_bytes());
    data.extend_from_slice(&[big_cores]);
    data.extend_from_slice(&flags.to_le_bytes());
    data.extend_from_slice(&[status as u8]);
    let token = compute_cluster_auth_token(secret, &data);
    let mut out = [0u8; 8];
    for (o, (&a, &b)) in out.iter_mut().zip(token[8..16].iter().zip(&token[24..32])) {
        *o = a ^ b;
    }
    out
}

pub fn encode_v10_reply(
    secret: &str,
    nonce: &[u8; 8],
    safe_cap_mb: u32,
    big_cores: u8,
    flags: u16,
    status: WorkerHandshakeStatus,
) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0..4].copy_from_slice(b"GGUF");
    out[4..8].copy_from_slice(&HANDSHAKE_VERSION_V10.to_le_bytes());
    out[8..16].copy_from_slice(nonce);
    out[16..24].copy_from_slice(&reply_mac(
        secret,
        nonce,
        safe_cap_mb,
        big_cores,
        flags,
        status,
    ));
    out[24..28].copy_from_slice(&safe_cap_mb.to_le_bytes());
    let packed = (status as u32) | ((flags as u32) << 8) | ((big_cores as u32) << 24);
    out[28..32].copy_from_slice(&packed.to_le_bytes());
    out
}

pub fn encode_v11_request(secret: &str, nonce: &[u8; 8]) -> [u8; 32] {
    let mac = hmac_sha256_bytes(
        secret.as_bytes(),
        &v10_challenge(HANDSHAKE_CHALLENGE_V11, nonce),
    );
    let mut out = [0u8; 32];
    out[0..4].copy_from_slice(HANDSHAKE_MAGIC_V11);
    out[4..12].copy_from_slice(nonce);
    out[12..32].copy_from_slice(&mac[0..20]);
    out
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

fn reply_mac_v11(
    secret: &str,
    nonce: &[u8; 8],
    safe_cap_mb: u32,
    big_cores: u8,
    flags: u16,
    status: WorkerHandshakeStatus,
) -> [u8; 8] {
    let mut data = v10_challenge(REPLY_CHALLENGE_V11, nonce);
    data.extend_from_slice(&safe_cap_mb.to_le_bytes());
    data.extend_from_slice(&[big_cores]);
    data.extend_from_slice(&flags.to_le_bytes());
    data.extend_from_slice(&[status as u8]);
    let mac = hmac_sha256_bytes(secret.as_bytes(), &data);
    let mut out = [0u8; 8];
    out.copy_from_slice(&mac[0..8]);
    out
}

pub fn encode_v11_reply(
    secret: &str,
    nonce: &[u8; 8],
    safe_cap_mb: u32,
    big_cores: u8,
    flags: u16,
    status: WorkerHandshakeStatus,
) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0..4].copy_from_slice(b"GGUF");
    out[4..8].copy_from_slice(&HANDSHAKE_VERSION_V11.to_le_bytes());
    out[8..16].copy_from_slice(nonce);
    out[16..24].copy_from_slice(&reply_mac_v11(
        secret,
        nonce,
        safe_cap_mb,
        big_cores,
        flags,
        status,
    ));
    out[24..28].copy_from_slice(&safe_cap_mb.to_le_bytes());
    let packed = (status as u32) | ((flags as u32) << 8) | ((big_cores as u32) << 24);
    out[28..32].copy_from_slice(&packed.to_le_bytes());
    out
}

pub fn inspect_v11_reply(
    secret: &str,
    frame: &[u8; 32],
    expected_nonce: &[u8; 8],
) -> (&'static str, Option<V10Reply>) {
    if &frame[0..4] != b"GGUF" {
        return ("REJECTED_BAD_MAGIC", None);
    }
    let version_bytes: [u8; 4] = [frame[4], frame[5], frame[6], frame[7]];
    if u32::from_le_bytes(version_bytes) != HANDSHAKE_VERSION_V11 {
        return ("REJECTED_BAD_VERSION", None);
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&frame[8..16]);
    if &nonce != expected_nonce {
        return ("REJECTED_NONCE_MISMATCH", None);
    }
    let safe_cap_mb = u32::from_le_bytes([frame[24], frame[25], frame[26], frame[27]]);
    let packed = u32::from_le_bytes([frame[28], frame[29], frame[30], frame[31]]);
    let status_bits = packed & 0xff;
    let status = match status_bits {
        0 => WorkerHandshakeStatus::Ready,
        1 => WorkerHandshakeStatus::Throttled,
        2 => WorkerHandshakeStatus::ShedLayers,
        _ => return ("REJECTED_BAD_STATUS", None),
    };
    let big_cores = ((packed >> 24) & 0xff) as u8;
    let flags = ((packed >> 8) & 0xffff) as u16;
    let expected_mac = reply_mac_v11(
        secret,
        expected_nonce,
        safe_cap_mb,
        big_cores,
        flags,
        status,
    );
    let mut diff = 0u8;
    for (&e, &f) in expected_mac.iter().zip(&frame[16..24]) {
        diff |= e ^ f;
    }
    if diff != 0 {
        return ("REJECTED_MAC_MISMATCH", None);
    }
    (
        "VERIFIED",
        Some(V10Reply {
            nonce,
            safe_cap_mb,
            big_cores,
            flags,
            status,
        }),
    )
}

pub fn verify_v11_reply(
    secret: &str,
    frame: &[u8; 32],
    expected_nonce: &[u8; 8],
) -> Option<V10Reply> {
    inspect_v11_reply(secret, frame, expected_nonce).1
}

pub fn is_handshake_debug_enabled() -> bool {
    std::env::var("SILICA_HANDSHAKE_DEBUG")
        .ok()
        .map(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn inspect_v10_reply(
    secret: &str,
    frame: &[u8; 32],
    expected_nonce: &[u8; 8],
) -> (&'static str, Option<V10Reply>) {
    if &frame[0..4] != b"GGUF" {
        return ("REJECTED_BAD_MAGIC", None);
    }
    let version_bytes: [u8; 4] = [frame[4], frame[5], frame[6], frame[7]];
    if u32::from_le_bytes(version_bytes) != HANDSHAKE_VERSION_V10 {
        return ("REJECTED_BAD_VERSION", None);
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&frame[8..16]);
    if &nonce != expected_nonce {
        return ("REJECTED_NONCE_MISMATCH", None);
    }
    let safe_cap_mb = u32::from_le_bytes([frame[24], frame[25], frame[26], frame[27]]);
    let packed = u32::from_le_bytes([frame[28], frame[29], frame[30], frame[31]]);
    let status_bits = packed & 0xff;
    let status = match status_bits {
        0 => WorkerHandshakeStatus::Ready,
        1 => WorkerHandshakeStatus::Throttled,
        2 => WorkerHandshakeStatus::ShedLayers,
        _ => return ("REJECTED_BAD_STATUS", None),
    };
    let big_cores = ((packed >> 24) & 0xff) as u8;
    let flags = ((packed >> 8) & 0xffff) as u16;
    let expected_mac = reply_mac(
        secret,
        expected_nonce,
        safe_cap_mb,
        big_cores,
        flags,
        status,
    );
    let mut diff = 0u8;
    for (&e, &f) in expected_mac.iter().zip(&frame[16..24]) {
        diff |= e ^ f;
    }
    if diff != 0 {
        return ("REJECTED_MAC_MISMATCH", None);
    }
    (
        "VERIFIED",
        Some(V10Reply {
            nonce,
            safe_cap_mb,
            big_cores,
            flags,
            status,
        }),
    )
}

pub fn format_v10_probe_debug_dump(
    addr: SocketAddr,
    request: &[u8; 32],
    reply: &[u8; 32],
    expected_nonce: &[u8; 8],
    verdict: &str,
    decoded: Option<&V10Reply>,
    rtt_ms: f64,
) -> String {
    let reply_version = u32::from_le_bytes([reply[4], reply[5], reply[6], reply[7]]);
    let negotiated = protocol_label(reply_version);
    let verified = decoded.is_some();
    let mut out = format!(
        "[silica-v10-handshake-debug] coordinator_probe addr={} result={} \
         handshakeVerified={} negotiated_protocol={} rtt_ms={:.2}\n\
         \x20 request.raw_hex={} nonce_hex={} mac_hex={}\n\
         \x20 reply.raw_hex={} rpc_version={} nonce_echo_hex={} cap_mac_hex={}",
        addr,
        verdict,
        verified,
        negotiated,
        rtt_ms,
        hex_bytes(request),
        hex_bytes(expected_nonce),
        hex_bytes(&request[12..32]),
        hex_bytes(reply),
        reply_version,
        hex_bytes(&reply[8..16]),
        hex_bytes(&reply[16..24]),
    );
    if let Some(d) = decoded {
        out.push_str(&format!(
            "\n  decoded.safe_cap_mb={} big_cores={} flags=0x{:04x} status={:?}",
            d.safe_cap_mb, d.big_cores, d.flags, d.status
        ));
    }
    out
}

pub fn verify_v10_reply(
    secret: &str,
    frame: &[u8; 32],
    expected_nonce: &[u8; 8],
) -> Option<V10Reply> {
    inspect_v10_reply(secret, frame, expected_nonce).1
}

/// Constant-time 32-byte verification.
pub fn verify_cluster_auth_token(secret: &str, received: &[u8]) -> bool {
    if received.len() < 32 {
        return false;
    }
    let expected = compute_cluster_auth_token(secret, HANDSHAKE_CHALLENGE);
    let mut diff: u8 = 0;
    for (&e, &r) in expected.iter().zip(&received[..32]) {
        diff |= e ^ r;
    }
    diff == 0
}

pub fn encode_handshake_frame(
    safe_cap_mb: u32,
    big_cores: u32,
    flags: u32,
    status: WorkerHandshakeStatus,
) -> [u8; 32] {
    let mut buf = [0u8; 32];
    buf[0..4].copy_from_slice(b"GGUF");
    buf[4..8].copy_from_slice(&RPC_PROTOCOL_VERSION.to_le_bytes());
    buf[8..16].copy_from_slice(STOCK_VERSION_TAG);
    buf[16..20].copy_from_slice(&safe_cap_mb.to_le_bytes());
    buf[20..24].copy_from_slice(&big_cores.to_le_bytes());
    buf[24..28].copy_from_slice(&flags.to_le_bytes());
    buf[28..32].copy_from_slice(&(status as u32).to_le_bytes());
    buf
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
    let version_tag = String::from_utf8_lossy(&raw[8..16])
        .trim_end_matches('\0')
        .to_string();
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

fn write_all_with_deadline(
    stream: &mut TcpStream,
    data: &[u8],
    deadline: Instant,
    label: &str,
) -> Result<(), String> {
    let mut written = 0usize;
    while written < data.len() {
        let rem = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("Deadline exceeded while writing {}", label))?;
        let _ = stream.set_write_timeout(Some(rem));
        match stream.write(&data[written..]) {
            Ok(0) => {
                return Err(format!("Peer closed connection while writing {}", label));
            }
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Failed writing {}: {}", label, e)),
        }
    }
    Ok(())
}

fn read_exact_with_deadline(
    stream: &mut TcpStream,
    buf: &mut [u8],
    deadline: Instant,
    label: &str,
) -> Result<(), String> {
    let mut read_len = 0usize;
    while read_len < buf.len() {
        let rem = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("Deadline exceeded while reading {}", label))?;
        let _ = stream.set_read_timeout(Some(rem));
        match stream.read(&mut buf[read_len..]) {
            Ok(0) => {
                return Err(format!("Unexpected EOF while reading {}", label));
            }
            Ok(n) => read_len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Failed reading {}: {}", label, e)),
        }
    }
    Ok(())
}

fn probe_worker_handshake_version(
    addr: SocketAddr,
    secret: &str,
    timeout: Duration,
    version: u32,
) -> Result<(GgufHandshakeFrame, f64), String> {
    let start = Instant::now();
    let deadline = start + timeout.saturating_mul(2) + Duration::from_secs(2);
    let nonce = random_nonce()?;
    let request = if version == HANDSHAKE_VERSION_V11 {
        encode_v11_request(secret, &nonce)
    } else {
        encode_v10_request(secret, &nonce)
    };
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("TCP connect failed to {}: {}", addr, e))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    write_all_with_deadline(
        &mut stream,
        &request,
        deadline,
        &format!("v{} handshake", version),
    )?;
    let _ = stream.flush();

    let mut reply = [0u8; 32];
    read_exact_with_deadline(
        &mut stream,
        &mut reply,
        deadline,
        &format!("v{} handshake reply", version),
    )?;
    let rtt_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (verdict, decoded_opt) = if version == HANDSHAKE_VERSION_V11 {
        inspect_v11_reply(secret, &reply, &nonce)
    } else {
        inspect_v10_reply(secret, &reply, &nonce)
    };
    if is_handshake_debug_enabled() {
        eprintln!(
            "{}",
            format_v10_probe_debug_dump(
                addr,
                &request,
                &reply,
                &nonce,
                verdict,
                decoded_opt.as_ref(),
                rtt_ms,
            )
        );
    }
    let decoded = decoded_opt.ok_or_else(|| {
        format!(
            "Worker replied with invalid or replayed v{} handshake frame",
            version
        )
    })?;
    Ok((
        GgufHandshakeFrame {
            rpc_version: version,
            version_tag: String::from_utf8_lossy(&STOCK_VERSION_TAG[0..6]).into_owned(),
            safe_cap_mb: decoded.safe_cap_mb,
            big_cores: decoded.big_cores as u32,
            flags: decoded.flags as u32,
            status: decoded.status,
        },
        rtt_ms,
    ))
}

/// Performs a live TCP + 32-byte keyed GGUF/RPC handshake probe against a worker.
/// Negotiates v11 (RFC 2104 HMAC-SHA256) only; legacy v10 is no longer attempted.
pub fn probe_worker_handshake(
    addr: SocketAddr,
    secret: &str,
    timeout: Duration,
) -> Result<(GgufHandshakeFrame, f64), String> {
    // v11 (RFC 2104 HMAC-SHA256) only. Legacy v10 primitives remain decode-only for
    // golden-vector compatibility, but are no longer negotiated with peers.
    probe_worker_handshake_version(addr, secret, timeout, HANDSHAKE_VERSION_V11)
}

fn open_authenticated_bandwidth_stream(
    addr: SocketAddr,
    secret: &str,
    timeout: Duration,
    version: u32,
) -> Result<TcpStream, String> {
    let deadline = Instant::now() + timeout.saturating_mul(2) + Duration::from_secs(2);
    let nonce = random_nonce()?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("TCP connect failed to {}: {}", addr, e))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = if version == HANDSHAKE_VERSION_V11 {
        encode_v11_request(secret, &nonce)
    } else {
        encode_v10_request(secret, &nonce)
    };
    write_all_with_deadline(
        &mut stream,
        &request,
        deadline,
        &format!("v{} handshake", version),
    )?;
    let mut reply = [0u8; 32];
    read_exact_with_deadline(
        &mut stream,
        &mut reply,
        deadline,
        &format!("v{} handshake reply", version),
    )?;
    let verified = if version == HANDSHAKE_VERSION_V11 {
        verify_v11_reply(secret, &reply, &nonce).is_some()
    } else {
        verify_v10_reply(secret, &reply, &nonce).is_some()
    };
    if !verified {
        return Err(format!(
            "Worker replied with invalid v{} handshake frame",
            version
        ));
    }
    Ok(stream)
}

pub fn probe_worker_bandwidth(
    addr: SocketAddr,
    secret: &str,
    timeout: Duration,
) -> Result<f64, String> {
    let mut stream =
        open_authenticated_bandwidth_stream(addr, secret, timeout, HANDSHAKE_VERSION_V11)
            .map_err(|error| format!("v11 handshake required for bandwidth probe: {}", error))?;

    let payload: Vec<u8> = (0..BANDWIDTH_PROBE_BYTES)
        .map(|i| (i % 251) as u8)
        .collect();
    let mut request = Vec::with_capacity(8 + payload.len());
    request.extend_from_slice(BANDWIDTH_REQUEST_MAGIC);
    request.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    request.extend_from_slice(&payload);

    let start = Instant::now();
    let deadline = start + timeout.saturating_mul(2) + Duration::from_secs(2);
    write_all_with_deadline(&mut stream, &request, deadline, "bandwidth probe")?;
    let _ = stream.flush();
    let mut magic = [0u8; 4];
    read_exact_with_deadline(&mut stream, &mut magic, deadline, "bandwidth reply")?;
    if &magic != BANDWIDTH_REPLY_MAGIC {
        return Err("Worker does not support bandwidth echo".to_string());
    }
    let mut len_buf = [0u8; 4];
    read_exact_with_deadline(&mut stream, &mut len_buf, deadline, "bandwidth length")?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len != payload.len() {
        return Err("Bandwidth echo length mismatch".to_string());
    }
    let mut echoed = vec![0u8; len];
    read_exact_with_deadline(&mut stream, &mut echoed, deadline, "bandwidth echo")?;
    if echoed != payload {
        return Err("Bandwidth echo payload mismatch".to_string());
    }
    let seconds = start.elapsed().as_secs_f64().max(1e-6);
    Ok(payload.len() as f64 * 8.0 / 1_000_000.0 / seconds)
}

pub fn probe_worker_link_quality(
    addr: SocketAddr,
    secret: &str,
    timeout: Duration,
) -> Result<(GgufHandshakeFrame, LinkQuality), String> {
    let mut frame: Option<GgufHandshakeFrame> = None;
    let mut rtts = Vec::new();
    let mut failures = 0usize;
    for _ in 0..3 {
        match probe_worker_handshake(addr, secret, timeout) {
            Ok((probe_frame, rtt_ms)) => {
                if frame.is_none() {
                    frame = Some(probe_frame);
                }
                rtts.push(rtt_ms);
            }
            Err(_) => failures += 1,
        }
    }
    let frame = frame.ok_or_else(|| "All v11 handshake samples failed".to_string())?;
    rtts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rtt_ms = rtts.iter().sum::<f64>() / rtts.len() as f64;
    let p95_index = (rtts.len() * 95 / 100).min(rtts.len() - 1);
    let bandwidth_mbps = probe_worker_bandwidth(addr, secret, timeout).unwrap_or(0.0);
    Ok((
        frame,
        LinkQuality {
            rtt_ms,
            rtt_p95_ms: rtts[p95_index],
            bandwidth_mbps,
            pkt_loss_pct: failures as f64 * 100.0 / 3.0,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn auth_token_is_deterministic_and_verifies() {
        let token_a = compute_cluster_auth_token("clusterd-default-hmac-key", HANDSHAKE_CHALLENGE);
        let token_b = compute_cluster_auth_token("clusterd-default-hmac-key", HANDSHAKE_CHALLENGE);
        assert_eq!(token_a, token_b);
        assert!(verify_cluster_auth_token(
            "clusterd-default-hmac-key",
            &token_a
        ));
        assert!(!verify_cluster_auth_token("wrong-secret", &token_a));
    }

    #[test]
    fn golden_v10_vectors_match_python_reference() {
        let path = Path::new("../../tests/fixtures/handshake_v10_vectors.json");
        let raw = std::fs::read_to_string(path).expect("golden vector fixture");
        let doc: serde_json::Value = serde_json::from_str(&raw).expect("valid fixture");
        for vector in doc
            .get("vectors")
            .and_then(|v| v.as_array())
            .expect("vectors")
        {
            let secret = vector["secret"].as_str().expect("secret");
            let nonce_hex = vector["nonce_hex"].as_str().expect("nonce");
            let nonce = hex_to_bytes(nonce_hex).expect("nonce bytes");
            let mut nonce_arr = [0u8; 8];
            nonce_arr.copy_from_slice(&nonce);
            let request = hex_to_bytes(vector["request_hex"].as_str().expect("request"))
                .expect("request bytes");
            let mut request_arr = [0u8; 32];
            request_arr.copy_from_slice(&request);
            assert_eq!(
                decode_v10_request(secret, &request_arr)
                    .expect("valid request")
                    .nonce,
                nonce_arr
            );
            assert_eq!(encode_v10_request(secret, &nonce_arr)[..], request_arr[..]);
            let reply =
                hex_to_bytes(vector["reply_hex"].as_str().expect("reply")).expect("reply bytes");
            let mut reply_arr = [0u8; 32];
            reply_arr.copy_from_slice(&reply);
            let decoded = verify_v10_reply(secret, &reply_arr, &nonce_arr).expect("valid reply");
            assert_eq!(decoded.safe_cap_mb, 4096);
            assert_eq!(decoded.big_cores, 8);
            assert_eq!(
                encode_v10_reply(secret, &nonce_arr, 4096, 8, decoded.flags, decoded.status)[..],
                reply_arr[..]
            );
        }
    }

    fn hex_to_bytes(value: &str) -> Option<Vec<u8>> {
        if !value.len().is_multiple_of(2) {
            return None;
        }
        (0..value.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&value[i..i + 2], 16).ok())
            .collect()
    }

    #[test]
    fn v10_roundtrip_and_replay_rejection() {
        let secret = "clusterd-default-hmac-key";
        let nonce = [7u8; 8];
        let request = encode_v10_request(secret, &nonce);
        assert_eq!(decode_v10_request(secret, &request).unwrap().nonce, nonce);
        assert!(decode_v10_request("wrong-secret", &request).is_none());

        let reply = encode_v10_reply(
            secret,
            &nonce,
            4096,
            8,
            FLAG_PLATFORM_ANDROID as u16,
            WorkerHandshakeStatus::Ready,
        );
        let decoded = verify_v10_reply(secret, &reply, &nonce).expect("valid reply");
        assert_eq!(decoded.safe_cap_mb, 4096);
        assert_eq!(decoded.big_cores, 8);
        assert_eq!(decoded.status, WorkerHandshakeStatus::Ready);
        assert!(verify_v10_reply(secret, &reply, &[9u8; 8]).is_none());
        assert!(verify_v10_reply("wrong-secret", &reply, &nonce).is_none());

        let mut tampered = reply;
        tampered[24] ^= 1;
        assert!(verify_v10_reply(secret, &tampered, &nonce).is_none());
    }

    #[test]
    fn handshake_frame_roundtrips() {
        let encoded = encode_handshake_frame(
            2048,
            4,
            FLAG_PLATFORM_ANDROID | FLAG_ARM_DOTPROD | FLAG_ELF_16KB_ALIGNED,
            WorkerHandshakeStatus::Ready,
        );
        let decoded = decode_handshake_frame(&encoded).expect("valid frame");
        assert_eq!(decoded.rpc_version, 9);
        assert_eq!(decoded.version_tag, "v1.0.0");
        assert_eq!(decoded.safe_cap_mb, 2048);
        assert_eq!(decoded.big_cores, 4);
        assert_eq!(decoded.status, WorkerHandshakeStatus::Ready);
    }

    #[test]
    fn bandwidth_probe_echoes_payload() {
        use std::net::TcpListener;
        use std::thread;

        let secret = "clusterd-default-hmac-key";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server_secret = secret.to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("timeout");
            let mut request = [0u8; 32];
            stream.read_exact(&mut request).expect("read request");
            let reply = if let Some(v11) = decode_v11_request(&server_secret, &request) {
                encode_v11_reply(
                    &server_secret,
                    &v11.nonce,
                    4096,
                    8,
                    0,
                    WorkerHandshakeStatus::Ready,
                )
            } else {
                let v10 = decode_v10_request(&server_secret, &request).expect("valid request");
                encode_v10_reply(
                    &server_secret,
                    &v10.nonce,
                    4096,
                    8,
                    0,
                    WorkerHandshakeStatus::Ready,
                )
            };
            stream.write_all(&reply).expect("write reply");
            let mut header = [0u8; 8];
            stream.read_exact(&mut header).expect("read header");
            assert_eq!(&header[0..4], BANDWIDTH_REQUEST_MAGIC);
            let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
            let mut payload = vec![0u8; len];
            stream.read_exact(&mut payload).expect("read payload");
            stream
                .write_all(BANDWIDTH_REPLY_MAGIC)
                .expect("write magic");
            stream
                .write_all(&(len as u32).to_le_bytes())
                .expect("write length");
            stream.write_all(&payload).expect("write payload");
        });
        let mbps = probe_worker_bandwidth(addr, secret, Duration::from_secs(2)).expect("bandwidth");
        assert!(mbps > 0.0);
        server.join().expect("server thread");
    }

    #[test]
    fn v10_handshake_debug_dump_formats_verdict_without_secret() {
        let secret = "super-secret-do-not-log-99";
        let nonce = [7u8; 8];
        let addr: SocketAddr = "127.0.0.1:50055".parse().expect("socket addr");
        let request = encode_v10_request(secret, &nonce);
        let reply = encode_v10_reply(
            secret,
            &nonce,
            4096,
            8,
            FLAG_PLATFORM_ANDROID as u16,
            WorkerHandshakeStatus::Ready,
        );

        let (ok_verdict, ok_decoded) = inspect_v10_reply(secret, &reply, &nonce);
        assert_eq!(ok_verdict, "VERIFIED");
        let ok_dump = format_v10_probe_debug_dump(
            addr,
            &request,
            &reply,
            &nonce,
            ok_verdict,
            ok_decoded.as_ref(),
            1.25,
        );
        assert!(ok_dump.contains("result=VERIFIED"));
        assert!(ok_dump.contains("handshakeVerified=true"));
        assert!(ok_dump.contains("decoded.safe_cap_mb=4096"));
        assert!(!ok_dump.contains(secret));

        let (bad_verdict, bad_decoded) = inspect_v10_reply("wrong-secret", &reply, &nonce);
        assert_eq!(bad_verdict, "REJECTED_MAC_MISMATCH");
        assert!(bad_decoded.is_none());
        let bad_dump = format_v10_probe_debug_dump(
            addr,
            &request,
            &reply,
            &nonce,
            bad_verdict,
            bad_decoded.as_ref(),
            2.5,
        );
        assert!(bad_dump.contains("result=REJECTED_MAC_MISMATCH"));
        assert!(bad_dump.contains("handshakeVerified=false"));
        assert!(!bad_dump.contains(secret));
    }

    #[test]
    fn golden_v11_vectors_match_python_reference() {
        let path = Path::new("../../tests/fixtures/handshake_v11_vectors.json");
        let raw = std::fs::read_to_string(path).expect("v11 golden vector fixture");
        let doc: serde_json::Value = serde_json::from_str(&raw).expect("valid v11 fixture");
        for vector in doc
            .get("vectors")
            .and_then(|v| v.as_array())
            .expect("v11 vectors")
        {
            let secret = vector["secret"].as_str().expect("secret");
            let nonce = hex_to_bytes(vector["nonce_hex"].as_str().expect("nonce")).expect("nonce");
            let mut nonce_arr = [0u8; 8];
            nonce_arr.copy_from_slice(&nonce);
            let request =
                hex_to_bytes(vector["request_hex"].as_str().expect("request")).expect("request");
            let mut request_arr = [0u8; 32];
            request_arr.copy_from_slice(&request);
            assert_eq!(
                decode_v11_request(secret, &request_arr)
                    .expect("valid v11 request")
                    .nonce,
                nonce_arr
            );
            assert_eq!(encode_v11_request(secret, &nonce_arr)[..], request_arr[..]);
            assert!(decode_v11_request("wrong-secret", &request_arr).is_none());

            let reply = hex_to_bytes(vector["reply_hex"].as_str().expect("reply")).expect("reply");
            let mut reply_arr = [0u8; 32];
            reply_arr.copy_from_slice(&reply);
            let decoded = verify_v11_reply(secret, &reply_arr, &nonce_arr).expect("valid reply");
            assert_eq!(decoded.safe_cap_mb, 4096);
            assert_eq!(decoded.big_cores, 8);
            assert_eq!(
                encode_v11_reply(secret, &nonce_arr, 4096, 8, decoded.flags, decoded.status)[..],
                reply_arr[..]
            );
            let mut tampered = reply_arr;
            tampered[24] ^= 1;
            assert!(verify_v11_reply(secret, &tampered, &nonce_arr).is_none());
        }
    }

    #[test]
    fn probe_rejects_v10_only_worker_without_fallback() {
        use std::net::TcpListener;
        use std::thread;

        let secret = "clusterd-default-hmac-key";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server_secret = secret.to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut frame = [0u8; 32];
            if stream.read_exact(&mut frame).is_ok() {
                // A legacy worker only understands v10; it cannot verify the v11 frame.
                if let Some(req) = decode_v10_request(&server_secret, &frame) {
                    let reply = encode_v10_reply(
                        &server_secret,
                        &req.nonce,
                        3072,
                        4,
                        FLAG_PLATFORM_ANDROID as u16,
                        WorkerHandshakeStatus::Ready,
                    );
                    let _ = stream.write_all(&reply);
                }
            }
        });

        assert!(probe_worker_handshake(addr, secret, Duration::from_secs(2)).is_err());
        server.join().expect("server");
    }

    #[test]
    fn default_cluster_secret_is_detected() {
        assert!(is_default_cluster_secret(""));
        assert!(is_default_cluster_secret("  "));
        assert!(is_default_cluster_secret(" clusterd-default-hmac-key "));
        assert!(!is_default_cluster_secret("strong-lan-secret"));
    }
}
