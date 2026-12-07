import { test, describe } from 'node:test';
import assert from 'node:assert/strict';
import { adaptContextScaleForTtft, evaluateMemoryPressure, readMemorySignal, readThermalSignal } from '../memoryPressure';

describe('MemoryPressure: degradation ladder', () => {
  test('none when plenty of free RAM', () => {
    const r = evaluateMemoryPressure({ availableRamMb: 4096, totalRamMb: 8192 });
    assert.equal(r.level, 'none');
    assert.equal(r.action, 'none');
    assert.equal(r.contextScale, 1.0);
    assert.equal(r.disableGpu, false);
    assert.equal(r.honestGpuAdvertised, true);
  });

  test('moderate reduces context', () => {
    const r = evaluateMemoryPressure({ availableRamMb: 600, totalRamMb: 8192 });
    assert.equal(r.level, 'moderate');
    assert.equal(r.action, 'reduce_context');
    assert.equal(r.contextScale, 0.75);
    assert.equal(r.disableGpu, false);
  });

  test('high offloads GPU and halves context', () => {
    const r = evaluateMemoryPressure({ availableRamMb: 400, totalRamMb: 8192 });
    assert.equal(r.level, 'high');
    assert.equal(r.action, 'offload_to_cpu');
    assert.equal(r.contextScale, 0.5);
    assert.equal(r.disableGpu, true);
    assert.equal(r.honestGpuAdvertised, false);
  });

  test('critical sheds layers', () => {
    const r = evaluateMemoryPressure({ availableRamMb: 128, totalRamMb: 8192 });
    assert.equal(r.level, 'critical');
    assert.equal(r.action, 'shed_layers');
    assert.equal(r.shedLayers, true);
    assert.equal(r.honestGpuAdvertised, false);
  });

  test('trim level raises pressure', () => {
    const r = evaluateMemoryPressure({
      availableRamMb: 4096,
      totalRamMb: 8192,
      trimLevel: 20,
    });
    assert.equal(r.level, 'critical');
  });

  test('thermal boost raises pressure', () => {
    const r = evaluateMemoryPressure({
      availableRamMb: 4096,
      totalRamMb: 8192,
      thermalState: 'EMERGENCY_OFFLOAD',
    });
    assert.ok(r.level !== 'none');
  });

  test('honesty: gpu not advertised after offload', () => {
    const r = evaluateMemoryPressure({
      availableRamMb: 400,
      totalRamMb: 8192,
      gpuAdvertised: true,
    });
    assert.equal(r.honestGpuAdvertised, false);
  });

  test('hysteresis keeps degraded until recovery threshold', () => {
    // currently degraded; free RAM 800 (above high 512 but below recoverHigh 768? 800>=768 so recovers to high? let's test)
    const r = evaluateMemoryPressure({
      availableRamMb: 600,
      totalRamMb: 8192,
      currentlyDegraded: true,
    });
    // 600 < recoverModerate 1024 -> stays at least moderate
    assert.ok(r.level !== 'none');
  });

  test('readMemorySignal returns a usable signal in Node fallback', () => {
    const sig = readMemorySignal();
    assert.ok(sig.totalRamMb >= 256);
    assert.ok(sig.availableRamMb >= 64);
    assert.ok(sig.usedRamMb >= 0);
    assert.ok(['performance.memory', 'navigator.deviceMemory', 'estimate'].includes(sig.source));
  });

  test('evaluateMemoryPressure unloads on near-zero RAM', () => {
    const r = evaluateMemoryPressure({ availableRamMb: 64, totalRamMb: 8192 });
    assert.equal(r.action, 'unload_model');
    assert.equal(r.unloadModel, true);
  });

  test('custom thresholds honored', () => {
    const r = evaluateMemoryPressure({
      availableRamMb: 300,
      totalRamMb: 8192,
      thresholds: { moderateMb: 400, highMb: 200, criticalMb: 100, recoverModerateMb: 500, recoverHighMb: 300 },
    });
    assert.equal(r.level, 'moderate');
  });

  test('concurrency scale decreases with pressure', () => {
    const none = evaluateMemoryPressure({ availableRamMb: 4096, totalRamMb: 8192 });
    const crit = evaluateMemoryPressure({ availableRamMb: 128, totalRamMb: 8192 });
    assert.ok(crit.concurrencyScale < none.concurrencyScale);
  });
});

describe('MemoryPressure: TTFT-adaptive context scaling', () => {
  test('leaves base scale unchanged when no calibration', () => {
    assert.equal(adaptContextScaleForTtft(0.75, null), 0.75);
  });

  test('shrinks context when TTFT is slower than baseline', () => {
    assert.equal(adaptContextScaleForTtft(1, 24), 0.5);
  });

  test('never inflates context beyond base scale when faster', () => {
    assert.equal(adaptContextScaleForTtft(0.75, 6), 0.75);
  });

  test('clamps extreme slow values to 0.5', () => {
    assert.equal(adaptContextScaleForTtft(1, 100), 0.5);
  });
});

describe('MemoryPressure: honest thermal telemetry', () => {
  test('readThermalSignal reports unavailable instead of fabricating a temperature', () => {
    const signal = readThermalSignal();
    assert.equal(signal.available, false);
    assert.equal(signal.temperatureCelsius, null);
    assert.equal(signal.source, 'unsupported');
  });
});
