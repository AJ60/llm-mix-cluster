import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import net, { type Server } from 'node:net';
import { startClusterd, type ClusterdHarness } from './helpers/clusterdHarness.ts';
import { decodeV11Request, encodeV11Reply } from '../domain/clusterAuth.ts';

const SECRET = 'clusterd-default-hmac-key';

function makeV11Listener(): Promise<{ server: Server; port: number; sockets: Set<net.Socket> }> {
  return new Promise((resolve) => {
    const sockets = new Set<net.Socket>();
    const server: Server = net.createServer((socket) => {
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket));
      socket.on('error', () => {});
      socket.setTimeout(10_000, () => socket.destroy());
      socket.on('end', () => socket.destroy());
      let pending = Buffer.alloc(0);
      socket.on('data', (chunk: Buffer) => {
        pending = Buffer.concat([pending, chunk]);
        while (pending.length >= 32 && pending.subarray(0, 4).toString('ascii') === 'N11C') {
          const nonce = decodeV11Request(SECRET, new Uint8Array(pending.subarray(0, 32)));
          if (!nonce) {
            socket.end();
            return;
          }
          socket.write(Buffer.from(encodeV11Reply(SECRET, nonce, 2048, 4, 0, 0)));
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
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (!address || typeof address === 'string') throw new Error('no port');
      resolve({ server, port: address.port, sockets });
    });
  });
}

async function registerWorker(baseUrl: string, id: string, rpcPort: number) {
  const res = await fetch(`${baseUrl}/api/cluster/nodes/register`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      id,
      label: `Smoke worker ${id}`,
      osType: 'android',
      ip: '127.0.0.1',
      rpcPort,
      linkType: 'USB-C Tunnel',
      totalRamMb: 8192,
      availableRamMb: 4096,
    }),
  });
  const text = await res.text();
  assert.equal(res.status, 200, `register ${id} failed: ${text}`);
  const body = JSON.parse(text);
  assert.equal(body.ok, true);
  return body;
}

describe('cluster smoke: plan, heartbeat, reload', () => {
  let harness: ClusterdHarness;

  before(async () => {
    harness = await startClusterd();
  });

  after(async () => {
    await harness.stop();
  });

  it('serves a cluster state with a plan field', async () => {
    const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
    assert.ok(Object.prototype.hasOwnProperty.call(state, 'plan'));

    assert.equal(Array.isArray(state.connectedWorkers), true);
    assert.equal(state.connectedWorkers.length, 0);
  });

  it('registers one worker and reflects it in hardware state', async () => {
    const listener = await makeV11Listener();
    try {
      await registerWorker(harness.baseUrl, 'smoke-node', listener.port);
      const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
      const ids = (hw.connectedDevices as Array<{ id: string }>).map((d) => d.id);
      assert.ok(ids.includes('smoke-node'));
      const verified = (hw.verifiedWorkers as Array<{ node_id: string }>).map((w) => w.node_id);
      assert.ok(verified.includes('smoke-node'));
      const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
      assert.ok(Object.prototype.hasOwnProperty.call(state, 'plan'));
    } finally {
      for (const socket of listener.sockets) socket.destroy();
      await new Promise<void>((resolve) => listener.server.close(() => resolve()));
    }
  });

  it('runs a reload job to a terminal state', async () => {
    const res = await fetch(`${harness.baseUrl}/api/engine/reload`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ modelPath: '/nonexistent/model.gguf' }),
    });
    assert.equal(res.status, 200);
    const started = await res.json();
    assert.equal(started.ok, true);
    assert.equal(started.status, 'running');
    assert.ok(started.jobId);

    const deadline = Date.now() + 15_000;
    let job: { status: string; pct: number; phase: string } | null = null;
    while (Date.now() < deadline) {
      const jr = await fetch(`${harness.baseUrl}/api/engine/jobs/${started.jobId}`);
      assert.equal(jr.status, 200);
      const body = await jr.json();
      assert.equal(body.ok, true);
      job = body.job as { status: string; pct: number; phase: string };
      if (job.status !== 'running') break;
      await new Promise((r) => setTimeout(r, 150));
    }
    assert.ok(job);
    const finalJob = job as { status: string; pct: number; phase: string };
    assert.notEqual(finalJob.status, 'running');
    assert.equal(finalJob.pct, 100);
    assert.ok(['ok', 'error'].includes(finalJob.status));
  });

  it('keeps cluster state consistent after reload', async () => {
    const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
    assert.equal(state.engineStatus.running, false);
    const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
    const verified = (hw.verifiedWorkers as Array<{ node_id: string }>).map((w) => w.node_id);
    assert.ok(verified.includes('smoke-node'));
  });
});
