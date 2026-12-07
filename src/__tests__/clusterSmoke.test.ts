import { describe, it, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { startClusterd, type ClusterdHarness } from './helpers/clusterdHarness.ts';
import { makeV11Listener, registerWorker } from './helpers/v11Worker.ts';

describe('cluster smoke: plan, heartbeat, reload', () => {
  let harness: ClusterdHarness;

  before(async () => {
    harness = await startClusterd();
  });

  after(async () => {
    await harness.stop();
  });

    it('serves an initial cluster state with no plan and no workers', async () => {
    const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
    assert.ok(Object.prototype.hasOwnProperty.call(state, 'plan'));
    assert.equal(state.plan, null);
    assert.equal(Array.isArray(state.connectedWorkers), true);
    assert.equal(state.connectedWorkers.length, 0);
    assert.equal(state.assignmentEpoch, 1);
  });

  it('registers one worker and reflects it in hardware state', async () => {
    const listener = await makeV11Listener();
    try {
      await registerWorker(harness.baseUrl, 'smoke-node', listener.port);
      await new Promise((r) => setTimeout(r, 1200));
      const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
      assert.equal(state.plan, null);
      assert.ok((state.connectedWorkers as Array<{ nodeId: string }>).some((w) => w.nodeId === 'smoke-node'));
      const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
      const ids = (hw.connectedDevices as Array<{ id: string }>).map((d) => d.id);
      assert.ok(ids.includes('smoke-node'));
      const verified = (hw.verifiedWorkers as Array<{ node_id: string }>).map((w) => w.node_id);
      assert.ok(verified.includes('smoke-node'));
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
    await new Promise((r) => setTimeout(r, 900));
    const state = await (await fetch(`${harness.baseUrl}/api/cluster/state`)).json();
    assert.equal(state.engineStatus.running, false);
    const hw = await (await fetch(`${harness.baseUrl}/api/cluster/hardware`)).json();
    const verified = (hw.verifiedWorkers as Array<{ node_id: string }>).map((w) => w.node_id);
    assert.ok(verified.includes('smoke-node'));
  });
});
