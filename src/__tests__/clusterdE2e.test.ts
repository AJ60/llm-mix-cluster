import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net, { type Server } from 'node:net';
import os from 'node:os';
import path from 'node:path';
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
      label: `Worker ${id}`,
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

describe('clusterd E2E: reload jobs, restart persistence, two-worker cluster', () => {
  let harness: ClusterdHarness;

  before(async () => {
    harness = await startClusterd();
  });

  after(async () => {
    await harness.stop();
  });

  it('runs an async reload job through to a terminal state', async () => {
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
      const current = body.job as { status: string; pct: number; phase: string };
      job = current;
      if (current.status !== 'running') break;
      await new Promise((r) => setTimeout(r, 150));
    }
    assert.ok(job, 'job poll returned nothing');
    const finalJob = job as { status: string; pct: number; phase: string };
    assert.notEqual(finalJob.status, 'running', 'job should reach a terminal state');
    assert.equal(finalJob.pct, 100);
    assert.ok(['ok', 'error'].includes(finalJob.status));
    assert.ok(['ready', 'error'].includes(finalJob.phase));
  });

  it('rejects a synchronous reload without a model path', async () => {
    const res = await fetch(`${harness.baseUrl}/api/engine/reload?wait=true`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ modelPath: '/nonexistent/model.gguf' }),
    });
    assert.equal(res.status, 400);
    const body = await res.json();
    assert.equal(body.ok, false);
  });

  it('registers two synthetic v11 workers and sees both in hardware state', async () => {
    const listener = await makeV11Listener();
    try {
      await registerWorker(harness.baseUrl, 'e2e-node-a', listener.port);
      await registerWorker(harness.baseUrl, 'e2e-node-b', listener.port);
      const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
      const ids = (hw.connectedDevices as Array<{ id: string }>).map((d) => d.id);
      assert.ok(ids.includes('e2e-node-a'), `node-a missing in ${JSON.stringify(ids)}`);
      assert.ok(ids.includes('e2e-node-b'), `node-b missing in ${JSON.stringify(ids)}`);
      const verifiedIds = (hw.verifiedWorkers as Array<{ node_id: string }>).map((w) => w.node_id);
      assert.ok(verifiedIds.includes('e2e-node-a'), `node-a missing in verifiedWorkers ${JSON.stringify(verifiedIds)}`);
      assert.ok(verifiedIds.includes('e2e-node-b'), `node-b missing in verifiedWorkers ${JSON.stringify(verifiedIds)}`);
    } finally {
      for (const socket of listener.sockets) socket.destroy();
      await new Promise<void>((resolve) => listener.server.close(() => resolve()));
    }
  });

  it('stores and returns engine-side settings via /api/settings', async () => {
    const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'silica-settings-api-test-'));
    let h: ClusterdHarness | null = null;
    try {
      h = await startClusterd({ SILICA_SETTINGS_PATH: path.join(cwd, 'settings.json') }, { cwd, keepCwd: true });
      const initial = await (await fetch(`${h.baseUrl}/api/settings`)).json();
      assert.equal(initial.ok, true);
      assert.deepEqual(initial.settings, {});

      const payload = { updateChannel: 'beta', engine: { defaultGpuAssist: true } };
      const put = await fetch(`${h.baseUrl}/api/settings`, {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ settings: payload }),
      });
      assert.equal(put.status, 200);
      assert.equal((await put.json()).ok, true);

      const after = await (await fetch(`${h.baseUrl}/api/settings`)).json();
      assert.equal(after.ok, true);
      assert.deepEqual(after.settings, payload);
      assert.ok(fs.existsSync(path.join(cwd, 'settings.json')));

      const bad = await fetch(`${h.baseUrl}/api/settings`, {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ settings: 42 }),
      });
      assert.equal(bad.status, 400);
      await h.stop();
      h = null;
    } finally {
      await h?.stop();
      fs.rmSync(cwd, { recursive: true, force: true });
    }
  });

  it('persists chat sessions to disk across a clusterd restart', async () => {
    const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'silica-restart-test-'));
    let first: ClusterdHarness | null = null;
    let second: ClusterdHarness | null = null;
    try {
      first = await startClusterd({}, { cwd, keepCwd: true });
      const modelId = 'restart-model';
      const created = await (
        await fetch(`${first.baseUrl}/api/chat/sessions`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            modelId,
            title: 'Survives restart',
            messages: [{ id: 'm-1', role: 'user', content: 'ping' }],
          }),
        })
      ).json();
      assert.equal(created.ok, true);
      const sessionId = created.session.id;
      assert.ok(fs.existsSync(path.join(cwd, 'chat_sessions.json')), 'sessions file must exist on disk');
      await first.stop();
      first = null;

      second = await startClusterd({}, { cwd, keepCwd: true });
      const listed = await (
        await fetch(`${second.baseUrl}/api/chat/sessions?modelId=${encodeURIComponent(modelId)}`)
      ).json();
      assert.equal(listed.sessions.length, 1);
      assert.equal(listed.sessions[0].id, sessionId);
      assert.equal(listed.sessions[0].title, 'Survives restart');
      await second.stop();
      second = null;
    } finally {
      await first?.stop();
      await second?.stop();
      fs.rmSync(cwd, { recursive: true, force: true });
    }
  });
});
