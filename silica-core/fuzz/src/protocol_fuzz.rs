//! Bit-exact mirrors of the protocol encode/decode/verify functions from
//! `silica-core/src/protocol.rs` (zero external crypto crates: pure RFC 6234
//! SHA-256 and RFC 2104 HMAC-SHA256) so they can be fuzzed in isolation without
//! pulling in the full `clusterd` binary crate.

pub const HANDSHAKE_CHALLENGE: &[u8] = b"GGUF_PROBE_V9";
pub const RPC_PROTOCOL_VERSION: u32 = 9;
pub const STOCK_VERSION_TAG: &[u8; 8] = b"v1.0.0\0\0";

pub const HANDSHAKE_CHALLENGE_V10: &[u8] = b"GGUF_PROBE_V10";
pub const REPLY_CHALLENGE_V10: &[u8] = b"GGUF_REPLY_V10";
pub const HANDSHAKE_MAGIC_V10: &[u8; 4] = b"NONC";
pub const HANDSHAKE_VERSION_V10: u32 = 10;

pub const HANDSHAKE_CHALLENGE_V11: &[u8] = b"GGUF_PROBE_V11";
pub const REPLY_CHALLENGE_V11: &[u8] = b"GGUF_REPLY_V11";
pub const HANDSHAKE_MAGIC_V11: &[u8; 4] = b"N11C";
pub const HANDSHAKE_VERSION_V11: u32 = 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerHandshakeStatus {
    Ready = 0,
    Throttled = 1,
    ShedLayers = 2,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufHandshakeFrame {
    pub rpc_version: u32,
    pub version_tag: String,
    pub safe_cap_mb: u32,
    pub big_cores: u32,
    pub flags: u32,
    pub status: WorkerHandshakeStatus,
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
        let chunks = data.chunks_exact(64);
        let tail = chunks.remainder();
        for block in chunks {
            Self::compress_block(&mut self.h, block);
        }
        if !tail.is_empty() {
            self.buf[..tail.len()].copy_from_slice(tail);
            self.buf_len = tail.len();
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

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

/// Pure RFC 2104 HMAC-SHA256 authenticator (exact mirror of `protocol.rs`).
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

/// Legacy v10 keyed auth token (exact mirror of `protocol.rs`).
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

fn challenge_with_nonce(prefix: &[u8], nonce: &[u8; 8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(prefix.len() + 8);
    data.extend_from_slice(prefix);
    data.extend_from_slice(nonce);
    data
}

pub fn encode_v10_request(secret: &str, nonce: &[u8; 8]) -> [u8; 32] {
    let token = compute_cluster_auth_token(secret, &challenge_with_nonce(HANDSHAKE_CHALLENGE_V10, nonce));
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

fn reply_mac_v10(
    secret: &str,
    nonce: &[u8; 8],
    safe_cap_mb: u32,
    big_cores: u8,
    flags: u16,
    status: WorkerHandshakeStatus,
) -> [u8; 8] {
    let mut data = challenge_with_nonce(REPLY_CHALLENGE_V10, nonce);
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
    out[16..24].copy_from_slice(&reply_mac_v10(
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
    let status = match packed & 0xff {
        0 => WorkerHandshakeStatus::Ready,
        1 => WorkerHandshakeStatus::Throttled,
        2 => WorkerHandshakeStatus::ShedLayers,
        _ => return ("REJECTED_BAD_STATUS", None),
    };
    let big_cores = ((packed >> 24) & 0xff) as u8;
    let flags = ((packed >> 8) & 0xffff) as u16;
    let expected_mac = reply_mac_v10(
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

pub fn encode_v11_request(secret: &str, nonce: &[u8; 8]) -> [u8; 32] {
    let mac = hmac_sha256_bytes(
        secret.as_bytes(),
        &challenge_with_nonce(HANDSHAKE_CHALLENGE_V11, nonce),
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
    let mut data = challenge_with_nonce(REPLY_CHALLENGE_V11, nonce);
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
    let status = match packed & 0xff {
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
