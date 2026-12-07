import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { isWebGpuSupported, probeWebGpu, webGpuHonestyBadge } from '../webGpuProbe';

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


describe('webGpuHonestyBadge', () => {
  it('marks adapter-available as advertised', () => {
    const badge = webGpuHonestyBadge({
      supported: true,
      adapterAvailable: true,
      info: null,
      maxBufferSize: null,
      reason: 'WebGPU adapter available',
    });
    assert.equal(badge.tone, 'ok');
    assert.match(badge.label, /advertised/);
  });

  it('marks supported-but-unavailable as not advertised', () => {
    const badge = webGpuHonestyBadge({
      supported: true,
      adapterAvailable: false,
      info: null,
      maxBufferSize: null,
      reason: 'WebGPU supported but no adapter available',
    });
    assert.equal(badge.tone, 'warn');
    assert.match(badge.label, /not advertised/);
  });

  it('marks unsupported as neutral', () => {
    const badge = webGpuHonestyBadge({
      supported: false,
      adapterAvailable: false,
      info: null,
      maxBufferSize: null,
      reason: 'WebGPU not supported in this browser',
    });
    assert.equal(badge.tone, 'neutral');
  });
});
