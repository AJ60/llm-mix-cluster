import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { startClusterd, type ClusterdHarness } from './helpers/clusterdHarness.ts';
import { makeV11Listener, registerWorker } from './helpers/v11Worker.ts';
import { labelUnavailable } from '../domain/deterministicReplay.ts';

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

    // Bounded, deterministic polling: no wall-clock deadline drives success.
    const maxJobPolls = 100;
    let job: { status: string; pct: number; phase: string } | null = null;
    for (let poll = 0; poll < maxJobPolls; poll += 1) {
      const jr = await fetch(`${harness.baseUrl}/api/engine/jobs/${started.jobId}`);
      assert.equal(jr.status, 200);
      const body = await jr.json();
      assert.equal(body.ok, true);
      const current = body.job as { status: string; pct: number; phase: string };
      job = current;
      if (current.status !== 'running') break;
      await new Promise((r) => setTimeout(r, 150));
    }
    assert.ok(job, labelUnavailable('reload job result', 'not returned'));
    const finalJob = job as { status: string; pct: number; phase: string };
    assert.notEqual(finalJob.status, 'running', labelUnavailable('reload job terminal state', 'still running'));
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
