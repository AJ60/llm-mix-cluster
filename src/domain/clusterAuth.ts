/**
 * Bit-exact TypeScript mirror of Rust `silica-core::protocol::compute_cluster_auth_token`
 * and Android Kotlin `RpcService.computeClusterAuthToken` for 32-byte keyed GGUF/RPC v10 legacy handshakes
 * (live negotiation uses v11 HMAC-SHA256 below).
 */

export const HANDSHAKE_CHALLENGE = new TextEncoder().encode('GGUF_PROBE_V10');
export const REPLY_CHALLENGE = new TextEncoder().encode('GGUF_REPLY_V10');
export const HANDSHAKE_MAGIC_V10 = new TextEncoder().encode('NONC');
export const RPC_PROTOCOL_VERSION = 10;

const MASK_64 = (1n << 64n) - 1n;

function rotl64(x: bigint, k: bigint): bigint {
  return (((x << k) & MASK_64) | (x >> (64n - k))) & MASK_64;
}

function rotr64(x: bigint, k: bigint): bigint {
  return ((x >> k) | ((x << (64n - k)) & MASK_64)) & MASK_64;
}

export function computeClusterAuthToken(
  secret: string,
  challenge: Uint8Array = HANDSHAKE_CHALLENGE
): Uint8Array {
  const state = [
    0x6a09e667f3bcc908n,
    0xbb67ae8584caa73bn,
    0x3c6ef372fe94f82bn,
    0xa54ff53a5f1d36f1n,
  ];
  const secretBytes = new TextEncoder().encode(secret);
  const totalLen = secretBytes.length + challenge.length;

  for (let i = 0; i < totalLen; i++) {
    const b = BigInt(i < secretBytes.length ? secretBytes[i] : challenge[i - secretBytes.length]);
    const lane = i & 3;
    const nextLane = (lane + 1) & 3;
    const mixed = rotl64((state[lane] + ((b * 0x9e3779b97f4a7c15n) & MASK_64)) & MASK_64, 13n);
    state[lane] = (mixed ^ state[nextLane]) & MASK_64;
  }

  for (let round = 0n; round < 8n; round++) {
    for (let lane = 0; lane < 4; lane++) {
      const mul = (state[lane] * 0xbf58476d1ce4e5b9n) & MASK_64;
      state[lane] = rotr64((mul + round) & MASK_64, 17n);
    }
  }

  const out = new Uint8Array(32);
  const view = new DataView(out.buffer);
  for (let idx = 0; idx < 4; idx++) {
    view.setBigUint64(idx * 8, state[idx], true);
  }
  return out;
}

export function verifyClusterAuthToken(secret: string, received: Uint8Array): boolean {
  if (received.length < 32) return false;
  const expected = computeClusterAuthToken(secret, HANDSHAKE_CHALLENGE);
  let diff = 0;
  for (let i = 0; i < 32; i++) {
    diff |= expected[i] ^ received[i];
  }
  return diff === 0;
}

export interface DecodedGgufHandshake {
  rpcVersion: number;
  versionTag: string;
  safeCapMb: number;
  bigCores: number;
  flags: number;
  status: 'READY' | 'THROTTLED' | 'SHED_LAYERS';
}

export function decodeGgufHandshakeFrame(buf: Uint8Array): DecodedGgufHandshake | null {
  if (buf.length < 32) return null;
  if (buf[0] !== 0x47 || buf[1] !== 0x47 || buf[2] !== 0x55 || buf[3] !== 0x46) return null;
  const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const rpcVersion = view.getUint32(4, true);
  if (rpcVersion !== RPC_PROTOCOL_VERSION) return null;
  const versionTag = new TextDecoder()
    .decode(buf.subarray(8, 16))
    .replace(/\0+$/, '');
  const safeCapMb = view.getUint32(16, true);
  const bigCores = view.getUint32(20, true);
  const flags = view.getUint32(24, true);
  const rawStatus = view.getUint32(28, true);
  const status = rawStatus === 0 ? 'READY' : rawStatus === 1 ? 'THROTTLED' : 'SHED_LAYERS';
  return { rpcVersion, versionTag, safeCapMb, bigCores, flags, status };
}

function concatBytes(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

function equalBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) diff |= a[i] ^ b[i];
  return diff === 0;
}

export function encodeV10Request(secret: string, nonce: Uint8Array): Uint8Array {
  const token = computeClusterAuthToken(secret, concatBytes(HANDSHAKE_CHALLENGE, nonce));
  return concatBytes(HANDSHAKE_MAGIC_V10, nonce, token.subarray(0, 20));
}

export function decodeV10Request(secret: string, frame: Uint8Array): Uint8Array | null {
  if (frame.length < 32 || !equalBytes(frame.subarray(0, 4), HANDSHAKE_MAGIC_V10)) return null;
  const nonce = frame.slice(4, 12);
  const expected = encodeV10Request(secret, nonce);
  return equalBytes(frame.subarray(12, 32), expected.subarray(12, 32)) ? nonce : null;
}

function replyMac(secret: string, nonce: Uint8Array, cap: number, cores: number, flags: number, status: number): Uint8Array {
  const data = concatBytes(
    REPLY_CHALLENGE,
    nonce,
    new Uint8Array(new Uint32Array([cap]).buffer),
    new Uint8Array([cores]),
    new Uint8Array(new Uint16Array([flags]).buffer),
    new Uint8Array([status])
  );
  const token = computeClusterAuthToken(secret, data);
  return new Uint8Array([
    token[8] ^ token[24], token[9] ^ token[25], token[10] ^ token[26], token[11] ^ token[27],
    token[12] ^ token[28], token[13] ^ token[29], token[14] ^ token[30], token[15] ^ token[31],
  ]);
}

export function encodeV10Reply(
  secret: string,
  nonce: Uint8Array,
  safeCapMb: number,
  bigCores: number,
  flags: number,
  status: number
): Uint8Array {
  const out = new Uint8Array(32);
  out.set(new TextEncoder().encode('GGUF'), 0);
  new DataView(out.buffer).setUint32(4, 10, true);
  out.set(nonce, 8);
  out.set(replyMac(secret, nonce, safeCapMb, bigCores, flags, status), 16);
  new DataView(out.buffer).setUint32(24, safeCapMb, true);
  const packed = (status & 0xff) | ((flags & 0xffff) << 8) | ((bigCores & 0xff) << 24);
  new DataView(out.buffer).setUint32(28, packed >>> 0, true);
  return out;
}

export function verifyV10Reply(secret: string, frame: Uint8Array, nonce: Uint8Array): boolean {
  if (frame.length < 32 || new TextDecoder().decode(frame.subarray(0, 4)) !== 'GGUF') return false;
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  if (view.getUint32(4, true) !== 10) return false;
  if (!equalBytes(frame.subarray(8, 16), nonce)) return false;
  const cap = view.getUint32(24, true);
  const packed = view.getUint32(28, true);
  const expected = replyMac(secret, nonce, cap, (packed >>> 24) & 0xff, (packed >>> 8) & 0xffff, packed & 0xff);
  return equalBytes(frame.subarray(16, 24), expected);
}

// ---------------------------------------------------------------------------
// GGUF_PROBE_V11 — Standard RFC 2104 HMAC-SHA256 (v11 is the only negotiated version)
// ---------------------------------------------------------------------------

export const HANDSHAKE_CHALLENGE_V11 = new TextEncoder().encode('GGUF_PROBE_V11');
export const REPLY_CHALLENGE_V11 = new TextEncoder().encode('GGUF_REPLY_V11');
export const HANDSHAKE_MAGIC_V11 = new TextEncoder().encode('N11C');
export const RPC_PROTOCOL_VERSION_V11 = 11;

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function rotr32(x: number, n: number): number {
  return ((x >>> n) | (x << (32 - n))) >>> 0;
}

export function sha256Bytes(data: Uint8Array): Uint8Array {
  const bitLenHi = Math.floor((data.length * 8) / 0x100000000);
  const bitLenLo = (data.length * 8) >>> 0;
  const paddedLen = Math.ceil((data.length + 9) / 64) * 64;
  const padded = new Uint8Array(paddedLen);
  padded.set(data, 0);
  padded[data.length] = 0x80;
  const lenView = new DataView(padded.buffer);
  lenView.setUint32(paddedLen - 8, bitLenHi, false);
  lenView.setUint32(paddedLen - 4, bitLenLo, false);

  let h0 = 0x6a09e667;
  let h1 = 0xbb67ae85;
  let h2 = 0x3c6ef372;
  let h3 = 0xa54ff53a;
  let h4 = 0x510e527f;
  let h5 = 0x9b05688c;
  let h6 = 0x1f83d9ab;
  let h7 = 0x5be0cd19;

  const w = new Uint32Array(64);
  for (let offset = 0; offset < paddedLen; offset += 64) {
    for (let i = 0; i < 16; i += 1) {
      w[i] = lenView.getUint32(offset + i * 4, false);
    }
    for (let i = 16; i < 64; i += 1) {
      const s0 = rotr32(w[i - 15], 7) ^ rotr32(w[i - 15], 18) ^ (w[i - 15] >>> 3);
      const s1 = rotr32(w[i - 2], 17) ^ rotr32(w[i - 2], 19) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }

    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;

    for (let i = 0; i < 64; i += 1) {
      const S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
      const ch = (e & f) ^ (~e & g);
      const temp1 = (h + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
      const S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (S0 + maj) >>> 0;

      h = g;
      g = f;
      f = e;
      e = (d + temp1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) >>> 0;
    }

    h0 = (h0 + a) >>> 0;
    h1 = (h1 + b) >>> 0;
    h2 = (h2 + c) >>> 0;
    h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0;
    h5 = (h5 + f) >>> 0;
    h6 = (h6 + g) >>> 0;
    h7 = (h7 + h) >>> 0;
  }

  const out = new Uint8Array(32);
  const outView = new DataView(out.buffer);
  outView.setUint32(0, h0, false);
  outView.setUint32(4, h1, false);
  outView.setUint32(8, h2, false);
  outView.setUint32(12, h3, false);
  outView.setUint32(16, h4, false);
  outView.setUint32(20, h5, false);
  outView.setUint32(24, h6, false);
  outView.setUint32(28, h7, false);
  return out;
}

export function hmacSha256Bytes(secret: string | Uint8Array, message: Uint8Array): Uint8Array {
  let key = typeof secret === 'string' ? new TextEncoder().encode(secret) : secret;
  if (key.length > 64) {
    key = sha256Bytes(key);
  }
  const keyBlock = new Uint8Array(64);
  keyBlock.set(key, 0);

  const ipad = new Uint8Array(64);
  const opad = new Uint8Array(64);
  for (let i = 0; i < 64; i += 1) {
    ipad[i] = keyBlock[i] ^ 0x36;
    opad[i] = keyBlock[i] ^ 0x5c;
  }
  const inner = sha256Bytes(concatBytes(ipad, message));
  return sha256Bytes(concatBytes(opad, inner));
}

export function encodeV11Request(secret: string, nonce: Uint8Array): Uint8Array {
  const mac = hmacSha256Bytes(secret, concatBytes(HANDSHAKE_CHALLENGE_V11, nonce));
  return concatBytes(HANDSHAKE_MAGIC_V11, nonce, mac.subarray(0, 20));
}

export function decodeV11Request(secret: string, frame: Uint8Array): Uint8Array | null {
  if (frame.length < 32 || !equalBytes(frame.subarray(0, 4), HANDSHAKE_MAGIC_V11)) return null;
  const nonce = frame.slice(4, 12);
  const expected = encodeV11Request(secret, nonce);
  return equalBytes(frame.subarray(12, 32), expected.subarray(12, 32)) ? nonce : null;
}

function replyMacV11(
  secret: string,
  nonce: Uint8Array,
  cap: number,
  cores: number,
  flags: number,
  status: number
): Uint8Array {
  const data = concatBytes(
    REPLY_CHALLENGE_V11,
    nonce,
    new Uint8Array(new Uint32Array([cap]).buffer),
    new Uint8Array([cores]),
    new Uint8Array(new Uint16Array([flags]).buffer),
    new Uint8Array([status])
  );
  return hmacSha256Bytes(secret, data).subarray(0, 8);
}

export function encodeV11Reply(
  secret: string,
  nonce: Uint8Array,
  safeCapMb: number,
  bigCores: number,
  flags: number,
  status: number
): Uint8Array {
  const out = new Uint8Array(32);
  out.set(new TextEncoder().encode('GGUF'), 0);
  new DataView(out.buffer).setUint32(4, RPC_PROTOCOL_VERSION_V11, true);
  out.set(nonce, 8);
  out.set(replyMacV11(secret, nonce, safeCapMb, bigCores, flags, status), 16);
  new DataView(out.buffer).setUint32(24, safeCapMb, true);
  const packed = (status & 0xff) | ((flags & 0xffff) << 8) | ((bigCores & 0xff) << 24);
  new DataView(out.buffer).setUint32(28, packed >>> 0, true);
  return out;
}

export function verifyV11Reply(secret: string, frame: Uint8Array, nonce: Uint8Array): boolean {
  if (frame.length < 32 || new TextDecoder().decode(frame.subarray(0, 4)) !== 'GGUF') return false;
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  if (view.getUint32(4, true) !== RPC_PROTOCOL_VERSION_V11) return false;
  if (!equalBytes(frame.subarray(8, 16), nonce)) return false;
  const cap = view.getUint32(24, true);
  const packed = view.getUint32(28, true);
  const expected = replyMacV11(
    secret,
    nonce,
    cap,
    (packed >>> 24) & 0xff,
    (packed >>> 8) & 0xffff,
    packed & 0xff
  );
  return equalBytes(frame.subarray(16, 24), expected);
}
