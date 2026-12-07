import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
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
    assert.equal(beacon.protocolVersion, 9);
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

  it('executes worker prepare/load/status transaction, rolls back on worker failure into Degraded Fallback, enforces HTTP 422 compat gate, and records EMA link telemetry', async () => {
    // This transaction test asserts the Node bridge's synchronous, plan-only reload
    // semantics (no local llama-server spawn); the Rust engine intentionally runs
    // reloads as async jobs. Pin this isolated harness to the bridge.
    const isolated = await startClusterd({}, { forceBridge: true });
    interface ControlLog {
      prepareCalls: number;
      loadCalls: number;
      verifyCalls: number;
      statusCalls: number;
      unloadReasons: string[];
    }

    const startControlledWorker = async (
      failLoad: () => boolean,
      failVerify: () => boolean = () => false
    ) => {
      const rpcSockets = new Set<net.Socket>();
      const rpcServer = net.createServer((socket) => {
        rpcSockets.add(socket);
        socket.on('close', () => rpcSockets.delete(socket));
        socket.on('error', () => {});
        socket.setTimeout(10_000, () => socket.destroy());
        let pending = Buffer.alloc(0);
        socket.on('data', (chunk: Buffer) => {
          pending = Buffer.concat([pending, chunk]);
          while (pending.length >= 4) {
            const magic = pending.subarray(0, 4).toString('ascii');
            if (magic === 'N11C' && pending.length >= 32) {
              const nonce = decodeV11Request('clusterd-default-hmac-key', new Uint8Array(pending.subarray(0, 32)));
              if (!nonce) return socket.end();
              socket.write(Buffer.from(encodeV11Reply('clusterd-default-hmac-key', nonce, 4096, 8, 0, 0)));
              pending = pending.subarray(32);
            } else if (magic === 'NONC' && pending.length >= 32) {
              const nonce = decodeV10Request('clusterd-default-hmac-key', new Uint8Array(pending.subarray(0, 32)));
              if (!nonce) return socket.end();
              socket.write(Buffer.from(encodeV10Reply('clusterd-default-hmac-key', nonce, 4096, 8, 0, 0)));
              pending = pending.subarray(32);
            } else if (magic === 'BWPR' && pending.length >= 8) {
              const length = pending.readUInt32LE(4);
              if (pending.length < 8 + length) return;
              const header = Buffer.alloc(8);
              header.write('BWOK', 0, 'ascii');
              header.writeUInt32LE(length, 4);
              socket.write(Buffer.concat([header, pending.subarray(8, 8 + length)]));
              pending = pending.subarray(8 + length);
            } else {
              return;
            }
          }
        });
      });

      const log: ControlLog = {
        prepareCalls: 0,
        loadCalls: 0,
        verifyCalls: 0,
        statusCalls: 0,
        unloadReasons: [],
      };
      let loadState = {
        assignmentEpoch: 0,
        modelFingerprint: '',
        engineFingerprint: '',
        modelId: '',
        phase: 'idle',
        layerStart: 0,
        layerEnd: 0,
        assignedLayers: 0,
        residentShardMb: 0,
        diskCacheMb: 0,
        residentLayersVerified: false,
        nativeRpcReady: true,
        verificationStatus: null as string | null,
        computeLatencyMs: null as number | null,
        computeChecksum: null as string | null,
        errorCode: null as string | null,
        errorDetail: null as string | null,
        updatedAtMs: Date.now(),
      };

      const ctrlServer = http.createServer((req, res) => {
        const chunks: Buffer[] = [];
        req.on('data', (c: Buffer) => chunks.push(c));
        req.on('end', () => {
          const raw = Buffer.concat(chunks).toString('utf8');
          const body = raw ? JSON.parse(raw) : {};
          res.setHeader('Content-Type', 'application/json');
          if (req.method === 'POST' && req.url === '/worker/prepare') {
            log.prepareCalls += 1;
            loadState = {
              assignmentEpoch: body.assignmentEpoch,
              modelFingerprint: body.modelFingerprint,
              engineFingerprint: body.engineFingerprint,
              modelId: body.modelId,
              phase: 'preparing',
              layerStart: body.layerStart,
              layerEnd: body.layerEnd,
              assignedLayers: body.assignedLayers,
              residentShardMb: 0,
              diskCacheMb: 0,
              residentLayersVerified: false,
              nativeRpcReady: true,
              verificationStatus: 'unverified',
              computeLatencyMs: null,
              computeChecksum: null,
              errorCode: null,
              errorDetail: null,
              updatedAtMs: Date.now(),
            };
            res.end(JSON.stringify({ ok: true, loadState }));
            return;
          }
          if (req.method === 'POST' && req.url === '/worker/load') {
            log.loadCalls += 1;
            if (failLoad()) {
              loadState = {
                ...loadState,
                phase: 'failed',
                residentLayersVerified: false,
                verificationStatus: 'failed',
                computeLatencyMs: null,
                computeChecksum: null,
                errorCode: 'SYNTHETIC_OOM',
                errorDetail: 'Simulated shard load failure',
                updatedAtMs: Date.now(),
              };
              res.statusCode = 500;
              res.end(
                JSON.stringify({
                  ok: false,
                  status: 'failed',
                  error: 'Simulated shard load failure',
                  errorCode: 'SYNTHETIC_OOM',
                  loadState,
                })
              );
              return;
            }
            loadState = {
              ...loadState,
              phase: 'verifying',
              residentShardMb: Math.round(body.expectedMb || 256),
              diskCacheMb: Math.round(body.expectedMb || 256),
              residentLayersVerified: false,
              verificationStatus: 'unverified',
              computeLatencyMs: null,
              computeChecksum: null,
              updatedAtMs: Date.now(),
            };
            res.end(JSON.stringify({ ok: true, status: 'pending', loadState }));
            return;
          }
          if (req.method === 'POST' && req.url === '/worker/verify') {
            log.verifyCalls += 1;
            if (failVerify()) {
              loadState = {
                ...loadState,
                phase: 'failed',
                residentLayersVerified: false,
                verificationStatus: 'failed',
                computeLatencyMs: null,
                computeChecksum: null,
                errorCode: 'RPC_SOCKET_UNREACHABLE',
                errorDetail: 'Simulated compute/RPC verification failure',
                updatedAtMs: Date.now(),
              };
              res.statusCode = 503;
              res.end(
                JSON.stringify({
                  ok: false,
                  status: 'failed',
                  error: 'Simulated compute/RPC verification failure',
                  errorCode: 'RPC_SOCKET_UNREACHABLE',
                  loadState,
                })
              );
              return;
            }
            loadState = {
              ...loadState,
              phase: 'ready',
              residentLayersVerified: true,
              verificationStatus: 'verified',
              computeLatencyMs: 1.42,
              computeChecksum: 'deadbeef0000cafe',
              errorCode: null,
              errorDetail: null,
              updatedAtMs: Date.now(),
            };
            res.end(
              JSON.stringify({
                ok: true,
                status: 'verified',
                verification: {
                  verified: true,
                  computeLatencyMs: 1.42,
                  checksum: 'deadbeef0000cafe',
                  rpcReachable: true,
                  assignedLayers: loadState.assignedLayers,
                  layerStart: loadState.layerStart,
                  layerEnd: loadState.layerEnd,
                },
                loadState,
              })
            );
            return;
          }
          if (req.method === 'GET' && req.url === '/worker/status') {
            log.statusCalls += 1;
            const status =
              loadState.phase === 'ready' && loadState.residentLayersVerified
                ? 'verified'
                : loadState.phase === 'failed'
                  ? 'failed'
                  : 'pending';
            res.end(JSON.stringify({ ok: true, status, loadState }));
            return;
          }
          if (req.method === 'POST' && req.url === '/worker/unload') {
            log.unloadReasons.push(String(body.reason || 'manual'));
            loadState = {
              ...loadState,
              phase: 'idle',
              assignedLayers: 0,
              residentShardMb: 0,
              residentLayersVerified: false,
              verificationStatus: null,
              computeLatencyMs: null,
              computeChecksum: null,
              updatedAtMs: Date.now(),
            };
            res.end(JSON.stringify({ ok: true, loadState }));
            return;
          }
          res.statusCode = 404;
          res.end(JSON.stringify({ ok: false, error: 'not found' }));
        });
      });

      await new Promise<void>((r) => rpcServer.listen(0, '127.0.0.1', r));
      await new Promise<void>((r) => ctrlServer.listen(0, '127.0.0.1', r));
      const rpcAddr = rpcServer.address();
      const ctrlAddr = ctrlServer.address();
      if (!rpcAddr || typeof rpcAddr === 'string' || !ctrlAddr || typeof ctrlAddr === 'string') {
        throw new Error('no ports');
      }
      return {
        rpcPort: rpcAddr.port,
        controlPort: ctrlAddr.port,
        log,
        close: async () => {
          for (const s of rpcSockets) s.destroy();
          await new Promise<void>((r) => rpcServer.close(() => r()));
          await new Promise<void>((r) => ctrlServer.close(() => r()));
        },
      };
    };

    let failB = false;
    let failVerifyB = false;
    const workerA = await startControlledWorker(() => false, () => false);
    const workerB = await startControlledWorker(() => failB, () => failVerifyB);

    try {
      for (const [id, worker, totalRamMb, availableRamMb] of [
        ['txn-worker-a', workerA, 12288, 6144],
        ['txn-worker-b', workerB, 8192, 4096],
      ] as const) {
        const regRes = await fetch(`${isolated.baseUrl}/api/cluster/nodes/register`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            id,
            label: id,
            osType: 'android',
            ip: '127.0.0.1',
            rpcPort: worker.rpcPort,
            controlPort: worker.controlPort,
            linkType: 'USB-C Tunnel',
            totalRamMb,
            availableRamMb,
            rpcNativeReady: true,
          }),
        });
        assert.equal(regRes.status, 200);
      }

      const preflightBlocked = await fetch(`${isolated.baseUrl}/api/engine/reload`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          model: {
            id: 'tq1-blocker-test',
            name: 'Ternary TQ1 Test',
            quant: 'TQ1_0',
            architecture: 'Ternary',
            sizeMb: 1024,
            layers: 20,
            totalParamsB: 3,
            activeParamsB: 3,
            contextLengthDefault: 2048,
            hfRepo: 'test/tq1',
            hfUrl: 'https://example.com/tq1',
            summary: 'Test',
          },
          tuningConfig: {
            enableFlashAttn: true,
            kvCacheQuant: 'f16',
          },
        }),
      });
      assert.equal(preflightBlocked.status, 422);
      const blockedBody = await preflightBlocked.json();
      assert.equal(blockedBody.ok, false);
      assert.equal(blockedBody.compatibility?.compatible, false);

      const syntheticModel = {
        id: 'txn-test-3b-q4',
        name: 'Txn Test 3B',
        quant: 'Q4_K_M',
        architecture: 'Dense',
        sizeMb: 1024,
        layers: 20,
        totalParamsB: 3,
        activeParamsB: 3,
        contextLengthDefault: 2048,
        hfRepo: 'test/txn-3b',
        hfUrl: 'https://example.com/txn',
        summary: 'Test 3B',
      };

      const happyRes = await fetch(`${isolated.baseUrl}/api/engine/reload`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          model: syntheticModel,
          tuningConfig: {
            contextLength: 2048,
            manualTensorSplit: '40,30,30',
          },
        }),
      });
      const happyBody = await happyRes.json();
      assert.equal(happyRes.status, 200, `Expected 200, got ${happyRes.status}: ${JSON.stringify(happyBody)}`);
      assert.equal(happyBody.ok, true);
      assert.equal(happyBody.degradedFallback, false);
      assert.ok(
        workerA.log.prepareCalls >= 1 &&
          workerA.log.loadCalls >= 1 &&
          workerA.log.verifyCalls >= 1 &&
          workerA.log.statusCalls >= 1
      );
      assert.ok(
        workerB.log.prepareCalls >= 1 &&
          workerB.log.loadCalls >= 1 &&
          workerB.log.verifyCalls >= 1 &&
          workerB.log.statusCalls >= 1
      );

      const statusRes = await (await fetch(`${isolated.baseUrl}/api/cluster/workers/txn-worker-a/status`)).json();
      assert.equal(statusRes.ok, true);
      assert.equal(statusRes.status, 'verified');
      assert.equal(statusRes.verificationStatus, 'verified');
      assert.equal(statusRes.loadState?.residentLayersVerified, true);
      assert.equal(statusRes.loadState?.verificationStatus, 'verified');
      assert.equal(statusRes.loadState?.computeChecksum, 'deadbeef0000cafe');
      assert.equal(statusRes.loadState?.phase, 'ready');

      // Simulate worker B failing /worker/verify -> worker A must roll back via /worker/unload
      failVerifyB = true;
      const verifyFailRes = await fetch(`${isolated.baseUrl}/api/engine/reload`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          model: syntheticModel,
          tuningConfig: {
            contextLength: 2048,
            manualTensorSplit: '40,30,30',
          },
        }),
      });
      const verifyFailBody = await verifyFailRes.json();
      assert.equal(verifyFailRes.status, 200);
      assert.equal(verifyFailBody.ok, true);
      assert.equal(verifyFailBody.degradedFallback, true);
      assert.equal(verifyFailBody.rolledBack, true);
      assert.ok(
        workerA.log.unloadReasons.includes('reload_rollback'),
        `Expected reload_rollback on verify failure, got ${JSON.stringify(workerA.log.unloadReasons)}`
      );
      failVerifyB = false;

      // Recover distributed cluster cleanly before testing /worker/load failure rollback
      const recoverRes = await fetch(`${isolated.baseUrl}/api/engine/reload`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          model: syntheticModel,
          tuningConfig: {
            contextLength: 2048,
            manualTensorSplit: '40,30,30',
          },
        }),
      });
      const recoverBody = await recoverRes.json();
      assert.equal(recoverRes.status, 200);
      assert.equal(recoverBody.ok, true);
      assert.equal(recoverBody.degradedFallback, false);

      // Now simulate worker B failing /worker/load -> worker A must be rolled back via /worker/unload
      failB = true;
      const failRes = await fetch(`${isolated.baseUrl}/api/engine/reload`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          model: syntheticModel,
          tuningConfig: {
            contextLength: 2048,
            manualTensorSplit: '40,30,30',
          },
        }),
      });
      const failBody = await failRes.json();
      assert.equal(failRes.status, 200, `Expected 200 Degraded Fallback, got ${failRes.status}: ${JSON.stringify(failBody)}`);
      assert.equal(failBody.ok, true);
      assert.equal(failBody.degradedFallback, true);
      assert.equal(failBody.rolledBack, true);
      assert.equal(failBody.snapshot?.plan?.fitVerdict, 'Degraded Fallback');
      assert.equal(failBody.snapshot?.plan?.degradedFallback, true);
      // debug removed
      assert.ok(
        workerA.log.unloadReasons.filter((r) => r === 'reload_rollback').length >= 2,
        `Expected >= 2 reload_rollback unloads on worker A, got A=${JSON.stringify(workerA.log)} B=${JSON.stringify(workerB.log)} verifyReason=${JSON.stringify(verifyFailBody.degradedReason)} loadReason=${JSON.stringify(failBody.degradedReason)}`
      );

      const histRec = await fetch(`${isolated.baseUrl}/api/history/record`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          profileKey: `${syntheticModel.architecture}:1nodes`,
          observedTokPerSec: 18.5,
          observedTtftMs: 420,
          peakVramMb: 1200,
          observedLinkBandwidthMbps: 750,
          observedLinkRttMs: 3.2,
          batchSize: 512,
          ubatchSize: 256,
        }),
      });
      assert.equal(histRec.status, 200);
      const histJson = await histRec.json();
      assert.equal(histJson.ok, true);
      assert.equal(histJson.profile.measuredSamples, 1);
      assert.equal(histJson.profile.emaLinkBandwidthMbps, 750);
      assert.equal(histJson.profile.emaLinkRttMs, 3.2);

      const histList = await (await fetch(`${isolated.baseUrl}/api/history`)).json();
      assert.ok(histList.profiles[`${syntheticModel.architecture}:1nodes`]);
    } finally {
      await workerA.close();
      await workerB.close();
      await isolated.stop();
    }
  });
});
