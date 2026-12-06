import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {
  decodeV10Request,
  decodeV11Request,
  encodeV10Reply,
  encodeV10Request,
  encodeV11Reply,
  encodeV11Request,
  hmacSha256Bytes,
  sha256Bytes,
  verifyV10Reply,
  verifyV11Reply,
} from '../clusterAuth.ts';

function hexToBytes(hex: string): Uint8Array {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('');
}

test('pure SHA-256 and HMAC-SHA256 match standard RFC 4231 test vector', () => {
  const abcHash = bytesToHex(sha256Bytes(new TextEncoder().encode('abc')));
  assert.equal(
    abcHash,
    'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
  );
  // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
  const mac = bytesToHex(
    hmacSha256Bytes(
      new TextEncoder().encode('Jefe'),
      new TextEncoder().encode('what do ya want for nothing?')
    )
  );
  assert.equal(mac, '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843');
});

test('v10 handshake matches tests/fixtures/handshake_v10_vectors.json', () => {
  const fixturePath = path.resolve(process.cwd(), 'tests/fixtures/handshake_v10_vectors.json');
  const fixture = JSON.parse(fs.readFileSync(fixturePath, 'utf-8')) as {
    vectors: Array<{
      secret: string;
      nonce_hex: string;
      request_hex: string;
      reply_hex: string;
    }>;
  };
  for (const vec of fixture.vectors) {
    const nonce = hexToBytes(vec.nonce_hex);
    const req = encodeV10Request(vec.secret, nonce);
    assert.equal(bytesToHex(req), vec.request_hex);
    const decodedNonce = decodeV10Request(vec.secret, req);
    assert.ok(decodedNonce);
    assert.equal(bytesToHex(decodedNonce), vec.nonce_hex);
    assert.equal(decodeV10Request('wrong-secret', req), null);

    const expectedReply = hexToBytes(vec.reply_hex);
    const view = new DataView(expectedReply.buffer);
    const cap = view.getUint32(24, true);
    const packed = view.getUint32(28, true);
    const cores = (packed >>> 24) & 0xff;
    const flags = (packed >>> 8) & 0xffff;
    const status = packed & 0xff;

    const reply = encodeV10Reply(vec.secret, nonce, cap, cores, flags, status);
    assert.equal(bytesToHex(reply), vec.reply_hex);
    assert.equal(verifyV10Reply(vec.secret, expectedReply, nonce), true);
    assert.equal(verifyV10Reply('wrong-secret', expectedReply, nonce), false);
  }
});

test('v11 HMAC-SHA256 handshake matches tests/fixtures/handshake_v11_vectors.json and rejects tampering', () => {
  const fixturePath = path.resolve(process.cwd(), 'tests/fixtures/handshake_v11_vectors.json');
  const fixture = JSON.parse(fs.readFileSync(fixturePath, 'utf-8')) as {
    vectors: Array<{
      secret: string;
      nonce_hex: string;
      request_hex: string;
      reply_hex: string;
    }>;
  };
  for (const vec of fixture.vectors) {
    const nonce = hexToBytes(vec.nonce_hex);
    const req = encodeV11Request(vec.secret, nonce);
    assert.equal(bytesToHex(req), vec.request_hex);
    const decodedNonce = decodeV11Request(vec.secret, req);
    assert.ok(decodedNonce);
    assert.equal(bytesToHex(decodedNonce), vec.nonce_hex);
    assert.equal(decodeV11Request('wrong-secret', req), null);

    const expectedReply = hexToBytes(vec.reply_hex);
    const view = new DataView(expectedReply.buffer);
    const cap = view.getUint32(24, true);
    const packed = view.getUint32(28, true);
    const cores = (packed >>> 24) & 0xff;
    const flags = (packed >>> 8) & 0xffff;
    const status = packed & 0xff;

    const reply = encodeV11Reply(vec.secret, nonce, cap, cores, flags, status);
    assert.equal(bytesToHex(reply), vec.reply_hex);
    assert.equal(verifyV11Reply(vec.secret, expectedReply, nonce), true);

    // Reject wrong nonce, wrong secret, and tampered capability payload
    const wrongNonce = new Uint8Array(nonce);
    wrongNonce[0] ^= 0xff;
    assert.equal(verifyV11Reply(vec.secret, expectedReply, wrongNonce), false);
    assert.equal(verifyV11Reply('wrong-secret', expectedReply, nonce), false);
    const tampered = new Uint8Array(expectedReply);
    tampered[24] ^= 0x01;
    assert.equal(verifyV11Reply(vec.secret, tampered, nonce), false);
  }
});
