import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import net, { type Server } from 'node:net';
import { startClusterd, type ClusterdHarness } from './helpers/clusterdHarness.ts';
import {
  decodeV10Request,
  encodeV10Reply,
  decodeV11Request,
  encodeV11Reply,
} from '../domain/clusterAuth.ts';
import { evaluateHealthBootTransition } from '../service/devHealthReloader.ts';

describe('clusterd canonical HTTP API', () => {
  let harness: ClusterdHarness;

  before(async () => {
    harness = await startClusterd();
  });

  after(async () => {
    await harness.stop();
  });

  it('reports health, beacon and a camelCase state snapshot', async () => {
    const health = await (await fetch(`${harness.baseUrl}/health`)).json();
    assert.equal(health.status, 'ok');
    assert.equal(health.runtime, 'rust-clusterd');
    assert.ok(typeof health.bootId === 'string' && health.bootId.length > 0);
    const secondHealth = await (await fetch(`${harness.baseUrl}/health`)).json();
    assert.equal(secondHealth.bootId, health.bootId);
    const sameBoot = evaluateHealthBootTransition(health.bootId, secondHealth.bootId);
    assert.equal(sameBoot.shouldReload, false);
    const restarted = evaluateHealthBootTransition(health.bootId, `${health.bootId}-restarted`);
    assert.equal(restarted.shouldReload, true);
    const version = await (await fetch(`${harness.baseUrl}/api/version`)).json();
    assert.equal(version.runtime, 'rust-clusterd');
    assert.ok(version.version);
    const beacon = await (await fetch(`${harness.baseUrl}/api/cluster/beacon`)).json();
    assert.equal(beacon.protocolVersion, 11);
    assert.equal(beacon.handshakeVersion, 11);
    assert.equal(beacon.secret, undefined);
    const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
    assert.ok('activeModel' in state && 'plan' in state && 'tuningConfig' in state);
    assert.ok('contextLength' in state.tuningConfig);
  });

  it('stores, verifies and clears tensor cache layers', async () => {
    const base = `${harness.baseUrl}/api/cache`;
    const store = await (
      await fetch(`${base}/store-layer`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ modelId: 'test-model', layer: 0, dataB64: 'AQIDBA==' }),
      })
    ).json();
    assert.equal(store.ok, true);
    const verify = await (
      await fetch(`${base}/verify`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ modelId: 'test-model', start: 0, end: 1 }),
      })
    ).json();
    assert.deepEqual(verify.cached, [0]);
    assert.deepEqual(verify.missing, [1]);
    const stats = await (await fetch(`${base}/stats`)).json();
    assert.ok(stats.totalFiles >= 1);
    const clear = await (await fetch(`${base}/clear`, { method: 'POST' })).json();
    assert.equal(clear.ok, true);
  });

  it('records benchmarks and runs an offline benchmark', async () => {
    const run = await (
      await fetch(`${harness.baseUrl}/api/benchmarks/run`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ modelId: 'test-model', maxTokens: 16 }),
      })
    ).json();
    assert.equal(run.ok, true);
    assert.equal(run.result.generatedTokens, 16);
    const list = await (
      await fetch(`${harness.baseUrl}/api/benchmarks?modelId=test-model`)
    ).json();
    assert.ok(list.history.length >= 1);
  });

  it('exposes the 6-check diagnostic sentinel and scannable single-use QR pairing', async () => {
    const sentinel = await (await fetch(`${harness.baseUrl}/api/diagnostics/sentinel`)).json();
    assert.equal(sentinel.totalChecks, 6);
    const qr = await (await fetch(`${harness.baseUrl}/api/network/wifi-direct/qr`)).json();
    const matrix = qr.qr.matrix ?? qr.qr.matrix21x21;
    assert.ok(Array.isArray(matrix) && matrix.length >= 21);
    assert.equal(matrix.length, matrix[0].length);
    assert.equal(String(qr.qr.rawPayload).includes('apiToken='), false);
    assert.ok(qr.qr.pairingCode && qr.qr.singleUse === true);

    const claim1 = await fetch(`${harness.baseUrl}/api/pairing/claim`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code: qr.qr.pairingCode }),
    });
    assert.equal(claim1.status, 200);
    const claim1Body = await claim1.json();
    assert.equal(claim1Body.ok, true);
    assert.equal(claim1Body.singleUseConsumed, true);

    const claim2 = await fetch(`${harness.baseUrl}/api/pairing/claim`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code: qr.qr.pairingCode }),
    });
    assert.equal(claim2.status, 410);

    const connect = await (
      await fetch(`${harness.baseUrl}/api/network/wifi-direct/connect`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ rawPayload: qr.qr.rawPayload, crc8Hex: qr.qr.crc8Hex }),
      })
    ).json();
    assert.equal(connect.ok, true);
    const rejected = await (
      await fetch(`${harness.baseUrl}/api/network/wifi-direct/connect`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ rawPayload: qr.qr.rawPayload, crc8Hex: 'FF' }),
      })
    ).json();
    assert.equal(rejected.ok, false);
  });

  it('persists per-model chat sessions', async () => {
    const base = `${harness.baseUrl}/api/chat/sessions`;
    const modelId = 'session-test-model';
    const created = await (
      await fetch(base, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          modelId,
          title: 'First chat',
          messages: [{ id: 'u-1', role: 'user', content: 'hello cluster' }],
        }),
      })
    ).json();
    assert.equal(created.ok, true);
    assert.equal(created.session.messageCount, 1);
    assert.equal(created.session.messages[0].content, 'hello cluster');

    const listed = await (
      await fetch(`${base}?modelId=${encodeURIComponent(modelId)}`)
    ).json();
    assert.equal(listed.sessions.length, 1);
    assert.equal(listed.sessions[0].title, 'First chat');

    const otherModel = await (
      await fetch(`${base}?modelId=other-model`)
    ).json();
    assert.equal(otherModel.sessions.length, 0);

    const updated = await (
      await fetch(`${base}/${created.session.id}`, {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          messages: [
            { id: 'u-1', role: 'user', content: 'hello cluster' },
            { id: 'a-1', role: 'assistant', content: 'PONG' },
          ],
        }),
      })
    ).json();
    assert.equal(updated.ok, true);
    assert.equal(updated.session.messageCount, 2);

    const fetched = await (
      await fetch(`${base}/${created.session.id}`)
    ).json();
    assert.equal(fetched.session.messages.length, 2);

    const deleted = await (
      await fetch(`${base}/${created.session.id}`, { method: 'DELETE' })
    ).json();
    assert.equal(deleted.removed, true);
    const afterDelete = await (
      await fetch(`${base}?modelId=${encodeURIComponent(modelId)}`)
    ).json();
    assert.equal(afterDelete.sessions.length, 0);
  });

  it('returns a JSON 404 for unknown API endpoints on any method', async () => {
    const res = await fetch(`${harness.baseUrl}/api/not-a-route`, { method: 'POST' });
    assert.equal(res.status, 404);
    const body = await res.json();
    assert.equal(body.ok, false);
  });

  it('verifies a 32-byte handshake and registers a live worker', async () => {
    console.log('TEST handshake start');
    const sockets = new Set<net.Socket>();
    const listener: Server = net.createServer((socket) => {
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket));
      socket.on('error', () => {});
      socket.setTimeout(10_000, () => socket.destroy());
      socket.on('end', () => socket.destroy());
      let pending = Buffer.alloc(0);
      socket.on('data', (chunk: Buffer) => {
        pending = Buffer.concat([pending, chunk]);
        while (pending.length >= 32 && pending.subarray(0, 4).toString('ascii') === 'N11C') {
          const nonce = decodeV11Request('clusterd-default-hmac-key', new Uint8Array(pending.subarray(0, 32)));
          if (!nonce) {
            socket.end();
            return;
          }
          socket.write(Buffer.from(encodeV11Reply('clusterd-default-hmac-key', nonce, 2048, 4, 0, 0)));
          pending = pending.subarray(32);
        }
        while (pending.length >= 8 && pending.subarray(0, 4).toString('ascii') === 'BWPR') {
          const length = pending.readUInt32LE(4);
          if (pending.length < 8 + length) return;
          const header = Buffer.alloc(8);
          header.write('BWOK', 0, 'ascii');
          header.writeUInt32LE(length, 4);
          socket.write(Buffer.concat([header, pending.subarray(8, 8 + length)]));
          pending = pending.subarray(8 + length);
        }
      });
    });
    await new Promise<void>((resolve) => listener.listen(0, '127.0.0.1', resolve));
    const address = listener.address();
    if (!address || typeof address === 'string') throw new Error('no port');
    try {
      const res = await fetch(`${harness.baseUrl}/api/cluster/nodes/register`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          id: 'node-test',
          label: 'Test Worker',
          osType: 'android',
          ip: '127.0.0.1',
          rpcPort: address.port,
          linkType: 'USB-C Tunnel',
          totalRamMb: 4096,
          availableRamMb: 2048,
        }),
      });
      console.log('TEST handshake fetch done', res.status);
      assert.equal(res.status, 200);
      const body = await res.json();
      console.log('TEST handshake json done');
      assert.equal(body.ok, true);
      assert.equal(body.nodeId, 'node-test');
      assert.equal(body.handshakeVerified, true);
      assert.equal(typeof body.probeRttMs, 'number');
      assert.ok(
        typeof body.probeBwMbps === 'number' && body.probeBwMbps > 0,
        'register response must report positive probeBwMbps'
      );
      assert.ok('assignedLayers' in body);
      assert.ok(body.recommendedConfig, 'register response must carry Rust worker advice');
      assert.equal(typeof body.recommendedConfig.recommendedThreads, 'number');
      assert.equal(typeof body.recommendedConfig.adaptiveLoadFactor, 'number');
      assert.ok(
        body.snapshot.plan === null ||
          (typeof body.snapshot.plan.effectiveContext === 'number' &&
            typeof body.snapshot.plan.planExplanation === 'string'),
        'plan must be null without a model or carry effective context and explanation'
      );
      console.log('TEST handshake assertions done');
      const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
      console.log('TEST handshake hardware done');
      const registered = hw.connectedDevices.find((d: { id: string }) => d.id === 'node-test');
      assert.ok(registered);
      assert.equal(typeof registered.bandwidthMbps, 'number');
      assert.equal(typeof registered.storageTotalMb, 'number');
      assert.equal(typeof registered.rttMs, 'number');
    } finally {
      console.log('TEST handshake finally', sockets.size);
      for (const socket of sockets) socket.destroy();
      await new Promise<void>((resolve) => listener.close(() => resolve()));
      console.log('TEST handshake closed');
    }
  });

  it('keeps two workers that share a loopback endpoint', async () => {
    const sockets = new Set<net.Socket>();
    const listener: Server = net.createServer((socket) => {
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket));
      socket.on('error', () => {});
      socket.setTimeout(10_000, () => socket.destroy());
      socket.on('end', () => socket.destroy());
      let pending = Buffer.alloc(0);
      socket.on('data', (chunk: Buffer) => {
        pending = Buffer.concat([pending, chunk]);
        while (pending.length >= 32 && pending.subarray(0, 4).toString('ascii') === 'N11C') {
          const nonce = decodeV11Request(
            'clusterd-default-hmac-key',
            new Uint8Array(pending.subarray(0, 32))
          );
          if (!nonce) {
            socket.end();
            return;
          }
          socket.write(
            Buffer.from(
              encodeV11Reply('clusterd-default-hmac-key', nonce, 2048, 4, 0, 0)
            )
          );
          pending = pending.subarray(32);
        }
        while (pending.length >= 8 && pending.subarray(0, 4).toString('ascii') === 'BWPR') {
          const length = pending.readUInt32LE(4);
          if (pending.length < 8 + length) return;
          const header = Buffer.alloc(8);
          header.write('BWOK', 0, 'ascii');
          header.writeUInt32LE(length, 4);
          socket.write(Buffer.concat([header, pending.subarray(8, 8 + length)]));
          pending = pending.subarray(8 + length);
        }
      });
    });
    await new Promise<void>((resolve) => listener.listen(0, '127.0.0.1', resolve));
    const address = listener.address();
    if (!address || typeof address === 'string') throw new Error('no port');
    try {
      const register = async (id: string) => {
        const res = await fetch(`${harness.baseUrl}/api/cluster/nodes/register`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            id,
            label: id,
            osType: 'android',
            ip: '127.0.0.1',
            rpcPort: address.port,
            linkType: 'USB-C Tunnel',
            totalRamMb: 4096,
            availableRamMb: 2048,
          }),
        });
        assert.equal(res.status, 200);
      };
      await register('node-a');
      await register('node-b');
      const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
      const ids = (state.connectedWorkers as Array<{ nodeId: string }>)
        .map((worker) => worker.nodeId)
        .filter((id) => id === 'node-a' || id === 'node-b')
        .sort();
      assert.deepEqual(ids, ['node-a', 'node-b']);
    } finally {
      for (const socket of sockets) socket.destroy();
      await new Promise<void>((resolve) => listener.close(() => resolve()));
    }
  });

  it('rejects browser WebGPU worker registration by default', async () => {
    console.log('TEST browser start');
    const res = await fetch(`${harness.baseUrl}/api/cluster/nodes/register`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        workerId: 'browser-test',
        label: 'Browser WebGPU Worker',
        osType: 'webgpu',
        workerKind: 'browser',
        linkType: 'WebGPU Browser',
        ip: '127.0.0.1',
        rpcPort: 0,
        totalRamMb: 4096,
        availableRamMb: 4096,
        vramFreeMb: 1024,
        vramTotalMb: 1024,
        computeTflops: 2.5,
        rttMs: 2.4,
        linkBandwidthMbps: 900,
      }),
    });
    assert.equal(res.status, 403);
    const body = await res.json();
    assert.equal(body.ok, false);
    assert.match(body.error, /disabled/);
  });

  it('never lists browser workers after rejected registrations', async () => {
    console.log('TEST browser unique start');
    const register = async (workerId: string) => {
      const res = await fetch(`${harness.baseUrl}/api/cluster/nodes/register`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          workerId,
          label: `${workerId} label`,
          osType: 'webgpu',
          workerKind: 'browser',
          linkType: 'WebGPU Browser',
          ip: '127.0.0.1',
          rpcPort: 0,
          totalRamMb: 4096,
          availableRamMb: 4096,
          vramFreeMb: 1024,
          vramTotalMb: 1024,
          computeTflops: 2.5,
          rttMs: 2.4,
        }),
      });
      assert.equal(res.status, 403);
    };
    await register('browser-z');
    await register('browser-a');
    const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
    const ids = (hw.verifiedWorkers as Array<{ node_id: string }>)
      .map((worker) => worker.node_id)
      .filter((id) => id === 'browser-z' || id === 'browser-a');
    assert.deepEqual(ids, []);
  });

  it('negotiates V11 HMAC-SHA256 and rejects a v10-only worker without fallback', async () => {
    const startRpcResponder = async (mode: 'v11' | 'v10_only') => {
      const sockets = new Set<net.Socket>();
      const server = net.createServer((socket) => {
        sockets.add(socket);
        socket.on('close', () => sockets.delete(socket));
        socket.on('error', () => {});
        socket.setTimeout(10_000, () => socket.destroy());
        socket.on('end', () => socket.destroy());
        let pending = Buffer.alloc(0);
        socket.on('data', (chunk: Buffer) => {
          pending = Buffer.concat([pending, chunk]);
          while (pending.length >= 4) {
            const magic = pending.subarray(0, 4).toString('ascii');
            if (magic === 'N11C') {
              if (pending.length < 32) return;
              if (mode === 'v10_only') {
                socket.end();
                return;
              }
              const nonce = decodeV11Request(
                'clusterd-default-hmac-key',
                new Uint8Array(pending.subarray(0, 32))
              );
              if (!nonce) {
                socket.end();
                return;
              }
              socket.write(
                Buffer.from(encodeV11Reply('clusterd-default-hmac-key', nonce, 4096, 8, 0, 0))
              );
              pending = pending.subarray(32);
            } else if (magic === 'NONC') {
              if (pending.length < 32) return;
              const nonce = decodeV10Request(
                'clusterd-default-hmac-key',
                new Uint8Array(pending.subarray(0, 32))
              );
              if (!nonce) {
                socket.end();
                return;
              }
              socket.write(
                Buffer.from(encodeV10Reply('clusterd-default-hmac-key', nonce, 3072, 6, 0, 0))
              );
              pending = pending.subarray(32);
            } else if (magic === 'BWPR') {
              if (pending.length < 8) return;
              const length = pending.readUInt32LE(4);
              if (pending.length < 8 + length) return;
              const header = Buffer.alloc(8);
              header.write('BWOK', 0, 'ascii');
              header.writeUInt32LE(length, 4);
              socket.write(Buffer.concat([header, pending.subarray(8, 8 + length)]));
              pending = pending.subarray(8 + length);
            } else {
              socket.end();
              return;
            }
          }
        });
      });
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
      const addr = server.address();
      if (!addr || typeof addr === 'string') throw new Error('no rpc port');
      return {
        port: addr.port,
        close: async () => {
          for (const s of sockets) s.destroy();
          await new Promise<void>((resolve) => server.close(() => resolve()));
        },
      };
    };

    const v11Rpc = await startRpcResponder('v11');
    const v10Rpc = await startRpcResponder('v10_only');
    try {
      const regV11 = await (
        await fetch(`${harness.baseUrl}/api/cluster/nodes/register`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            id: 'worker-v11-test',
            label: 'Worker V11',
            osType: 'linux',
            ip: '127.0.0.1',
            rpcPort: v11Rpc.port,
            linkType: 'Ethernet 1G',
            totalRamMb: 8192,
            availableRamMb: 4096,
          }),
        })
      ).json();
      assert.equal(regV11.ok, true);
      assert.equal(regV11.handshakeVerified, true);
      assert.equal(regV11.negotiatedProtocol, 'v11_hmac');

      const v10Res = await fetch(`${harness.baseUrl}/api/cluster/nodes/register`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          id: 'worker-v10-only-test',
          label: 'Worker V10 Legacy',
          osType: 'android',
          ip: '127.0.0.1',
          rpcPort: v10Rpc.port,
          linkType: 'USB-C Tunnel',
          totalRamMb: 6144,
          availableRamMb: 3072,
        }),
      });
      assert.equal(v10Res.status, 502);
      const regV10 = await v10Res.json();
      assert.equal(regV10.ok, false);
      assert.match(String(regV10.error), /v11/i);
    } finally {
      await v11Rpc.close();
      await v10Rpc.close();
    }
  });

  it('serves CSP and browser hardening headers for the embedded UI', async () => {
    const ui = await fetch(`${harness.baseUrl}/`);
    assert.equal(ui.status, 200);
    const csp = ui.headers.get('content-security-policy') || '';
    assert.match(csp, /default-src 'self'/);
    assert.match(csp, /script-src 'self'/);
    assert.match(csp, /frame-ancestors 'none'/);
    assert.equal(ui.headers.get('x-content-type-options'), 'nosniff');
    assert.equal(ui.headers.get('x-frame-options'), 'DENY');
    assert.equal(ui.headers.get('referrer-policy'), 'no-referrer');
    const html = await ui.text();
    assert.ok(
      !/<script(?![^>]*\bsrc=)[^>]*>/.test(html),
      'index.html must not contain inline scripts under CSP',
    );
    const theme = await fetch(`${harness.baseUrl}/theme-init.js`);
    assert.equal(theme.status, 200);
  });
});

describe('clusterd pairing tokens and scoped auth', () => {
  const adminToken = 'admin-e2e-token';
  let harness: ClusterdHarness;
  const auth = (token: string) => ({ Authorization: `Bearer ${token}` });

  before(async () => {
    harness = await startClusterd({ CLUSTER_API_TOKEN: adminToken });
  });

  after(async () => {
    await harness.stop();
  });

  it('issues per-device tokens and enforces scopes, rotation and revocation', async () => {
    const unauthState = await fetch(`${harness.baseUrl}/api/cluster/state`);
    assert.equal(unauthState.status, 401);
    const unauthMgmt = await fetch(`${harness.baseUrl}/api/pairing/devices`);
    assert.equal(unauthMgmt.status, 401);

    const emptyList = await (
      await fetch(`${harness.baseUrl}/api/pairing/devices`, { headers: auth(adminToken) })
    ).json();
    assert.equal(emptyList.ok, true);
    assert.deepEqual(emptyList.devices, []);

    const qr = await (
      await fetch(`${harness.baseUrl}/api/network/wifi-direct/qr`, { headers: auth(adminToken) })
    ).json();
    assert.ok(qr.qr.pairingCode);
    const claimRes = await fetch(`${harness.baseUrl}/api/pairing/claim`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code: qr.qr.pairingCode, label: 'E2E Phone' }),
    });
    assert.equal(claimRes.status, 200);
    const claim = await claimRes.json();
    assert.equal(claim.ok, true);
    assert.match(String(claim.deviceToken), /^sil_dev_/);
    assert.equal(claim.scope, 'device');
    assert.equal(claim.label, 'E2E Phone');
    assert.equal(claim.apiToken, undefined);
    assert.equal(claim.clusterSecret, undefined);

    const deviceToken = String(claim.deviceToken);
    // Device token reaches the narrow worker data-plane surface...
    assert.equal(
      (await fetch(`${harness.baseUrl}/api/cluster/hardware`, { headers: auth(deviceToken) })).status,
      200,
    );
    // ...but not cluster-wide admin/read surface, and not device management.
    assert.equal(
      (await fetch(`${harness.baseUrl}/api/cluster/state`, { headers: auth(deviceToken) })).status,
      403,
    );
    assert.equal(
      (await fetch(`${harness.baseUrl}/api/pairing/devices`, { headers: auth(deviceToken) })).status,
      403,
    );

    const list = await (
      await fetch(`${harness.baseUrl}/api/pairing/devices`, { headers: auth(adminToken) })
    ).json();
    assert.equal(list.devices.length, 1);
    assert.equal(list.devices[0].deviceId, claim.deviceId);
    assert.equal(list.devices[0].label, 'E2E Phone');
    assert.equal(list.devices[0].tokenHash, undefined);

    const rotated = await (
      await fetch(`${harness.baseUrl}/api/pairing/devices/${claim.deviceId}/rotate`, {
        method: 'POST',
        headers: auth(adminToken),
      })
    ).json();
    assert.equal(rotated.ok, true);
    assert.match(String(rotated.deviceToken), /^sil_dev_/);
    assert.notEqual(rotated.deviceToken, deviceToken);
    assert.equal(
      (await fetch(`${harness.baseUrl}/api/cluster/state`, { headers: auth(deviceToken) })).status,
      401,
    );
    const newToken = String(rotated.deviceToken);
    assert.equal(
      (await fetch(`${harness.baseUrl}/api/cluster/state`, { headers: auth(newToken) })).status,
      403,
    );

    const revoked = await (
      await fetch(`${harness.baseUrl}/api/pairing/devices/${claim.deviceId}/revoke`, {
        method: 'POST',
        headers: auth(adminToken),
      })
    ).json();
    assert.equal(revoked.ok, true);
    assert.equal(
      (await fetch(`${harness.baseUrl}/api/cluster/state`, { headers: auth(newToken) })).status,
      401,
    );
  });
});
