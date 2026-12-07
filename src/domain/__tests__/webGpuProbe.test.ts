import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { isWebGpuSupported, probeWebGpu } from '../webGpuProbe';

describe('webGpuProbe', () => {
  it('reports unsupported when gpu is null', async () => {
    const r = await probeWebGpu(null);
    assert.equal(r.supported, false);
    assert.equal(r.adapterAvailable, false);
    assert.equal(r.reason, 'WebGPU not supported in this browser');
  });

  it('reports no adapter when requestAdapter returns null', async () => {
    const gpu = { requestAdapter: async () => null };
    const r = await probeWebGpu(gpu);
    assert.equal(r.supported, true);
    assert.equal(r.adapterAvailable, false);
    assert.equal(r.reason, 'WebGPU supported but no adapter available');
  });

  it('reports adapter available with info and limits', async () => {
    const gpu = {
      requestAdapter: async () => ({
        info: { vendor: 'Acme', architecture: 'ampere', device: 'GPU1', description: 'desc' },
        limits: { maxBufferSize: 1024 },
      }),
    };
    const r = await probeWebGpu(gpu);
    assert.equal(r.adapterAvailable, true);
    assert.equal(r.info?.vendor, 'Acme');
    assert.equal(r.maxBufferSize, 1024);
    assert.equal(r.reason, 'WebGPU adapter available');
  });

  it('handles requestAdapter throwing', async () => {
    const gpu = { requestAdapter: async () => { throw new Error('boom'); } };
    const r = await probeWebGpu(gpu);
    assert.equal(r.adapterAvailable, false);
    assert.equal(r.reason, 'WebGPU supported but no adapter available');
  });

  it('isWebGpuSupported checks function presence', () => {
    assert.equal(isWebGpuSupported(undefined), false);
    assert.equal(isWebGpuSupported({ requestAdapter: () => Promise.resolve(null) }), true);
  });
});