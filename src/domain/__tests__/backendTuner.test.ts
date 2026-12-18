import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildTunedOsBackendProfile,
  createDefaultBackendTuningConfig,
  estimateKvCacheMb,
  validateStockLlamaFlags,
} from '../backendTuner.ts';
import { GGUF_MODEL_PRESETS } from '../../types/starCluster.ts';
import {
  buildStarClusterNodes,
  planStarCluster,
} from '../starClusterPlanner.ts';
import { createInitialTelemetryState } from '../../service/nodeClusterService.ts';

describe('backendTuner', () => {
  const moeModel = GGUF_MODEL_PRESETS.find((m) => m.architecture === 'MoE')!;
  const ternaryModel = GGUF_MODEL_PRESETS.find((m) => m.architecture === 'Ternary')!;
  const denseModel = GGUF_MODEL_PRESETS.find((m) => m.architecture === 'Dense')!;

  it('creates default backend config tailored to model architecture', () => {
    const moeConfig = createDefaultBackendTuningConfig(moeModel);
    assert.equal(moeConfig.moeCpuOffload, true);
    assert.equal(moeConfig.enableFlashAttn, true);

    const ternaryConfig = createDefaultBackendTuningConfig(ternaryModel);
    assert.equal(ternaryConfig.enableFlashAttn, false);
    assert.equal(ternaryConfig.moeCpuOffload, false);

    const denseConfig = createDefaultBackendTuningConfig(denseModel);
    assert.equal(denseConfig.moeCpuOffload, false);
    assert.equal(denseConfig.enableFlashAttn, true);
  });

  it('accurately estimates KV cache size across context and quantization', () => {
    const kv16 = estimateKvCacheMb(48, 16384, 'f16', 30.5);
    const kvQ8 = estimateKvCacheMb(48, 16384, 'q8_0', 30.5);
    const kvQ4 = estimateKvCacheMb(48, 16384, 'q4_0', 30.5);

    assert.ok(kv16 > kvQ8, 'f16 KV cache must be larger than q8_0');
    assert.ok(kvQ8 > kvQ4, 'q8_0 KV cache must be larger than q4_0');
    assert.ok(kvQ4 >= 64, 'minimum KV cache floor must be respected');
  });

  it('generates hardened Windows PowerShell launcher with safety reserves and firewall rules', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const config = createDefaultBackendTuningConfig(moeModel);
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, moeModel, undefined, config);

    const profile = buildTunedOsBackendProfile('windows', moeModel, plan, config);

    assert.equal(profile.os, 'windows');
    assert.equal(profile.scriptFileName, 'run-silica-win.ps1');
    assert.ok(profile.vramSafetyReserveMb >= 450, 'WDDM safety reserve must be >= 450 MB');
    assert.ok(profile.scriptContent.includes('OMP_WAIT_POLICY'), 'Must set OMP_WAIT_POLICY');
    assert.ok(profile.scriptContent.includes('GGML_CUDA_NO_PINNED'), 'Must cap WDDM pinned host allocations');
    assert.ok(profile.cliFlags.some((f) => f.includes('-ot ".ffn_.*_exps.=CPU"')), 'Must offload MoE experts when enabled');
  });

  it('generates hardened Linux Bash launcher with kernel NUMA and memory safeguards', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const config = createDefaultBackendTuningConfig(moeModel);
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, moeModel, undefined, config);

    const profile = buildTunedOsBackendProfile('linux', moeModel, plan, config);

    assert.equal(profile.os, 'linux');
    assert.equal(profile.scriptFileName, 'run-silica-linux.sh');
    assert.ok(profile.scriptContent.includes('GGML_CUDA_ENABLE_UNIFIED_MEMORY="0"'), 'Must block unified memory thrashing');
    assert.ok(profile.scriptContent.includes('numactl --interleave=all'), 'Must interleave NUMA channels');
    assert.ok(profile.scriptContent.includes('MALLOC_ARENA_MAX'), 'Must cap glibc heap fragmentation');
  });

  it('disables prompt cache-ram on RPC plans and allows --cache-ram flag validation', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const config = createDefaultBackendTuningConfig(denseModel);
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, denseModel, undefined, config);

    const profile = buildTunedOsBackendProfile('windows', denseModel, plan, config);
    assert.ok(profile.cliFlags.includes('--cache-ram 0'), 'RPC profile must include --cache-ram 0');
    assert.ok(
      !profile.cliFlags.some((flag) => flag.startsWith('--cache-reuse')),
      'RPC profile must omit --cache-reuse when --cache-ram 0 disables prompt cache'
    );
    assert.equal(validateStockLlamaFlags(profile.cliFlags).ok, true);
  });

  it('does not emit lazy-mode flags for tuned no-mmap plans', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const lazyModel = {
      ...denseModel,
      sizeMb: 20000,
      lazyEngramMb: 2048,
    };
    const config = {
      ...createDefaultBackendTuningConfig(lazyModel),
      lazyMode: 'on' as const,
      forceNoMmap: true,
    };
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, lazyModel, undefined, config);
    const profile = buildTunedOsBackendProfile('windows', lazyModel, plan, config);

    assert.ok(profile.cliFlags.includes('-lm none'));
    assert.ok(!profile.cliFlags.some((f) => f.startsWith('-lzm')));
    assert.equal(validateStockLlamaFlags(profile.cliFlags).ok, true);
  });

  it('honors explicit batch thread tuning in generated profiles', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const config = {
      ...createDefaultBackendTuningConfig(moeModel),
      threads: 4,
      threadsBatch: 7,
    };
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, moeModel, undefined, config);
    const profile = buildTunedOsBackendProfile('windows', moeModel, plan, config);

    assert.ok(profile.cliFlags.includes('-t 4'));
    assert.ok(profile.cliFlags.includes('--threads-batch 7'));
  });

  it('preserves draft auto-detection and emits DFlash with stacked ngram controls', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const config = {
      ...createDefaultBackendTuningConfig(denseModel),
      speculativeMode: 'external_draft' as const,
      draftModelPath: 'tiny-draft.gguf',
      specNgramModNMatch: 16,
    };
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, denseModel, undefined, config);
    const autoProfile = buildTunedOsBackendProfile('windows', denseModel, plan, config);
    assert.ok(!autoProfile.cliFlags.some((flag) => flag.startsWith('--spec-type')));
    assert.ok(!autoProfile.cliFlags.some((flag) => flag.startsWith('--spec-ngram-mod-n-match')));

    const stackedConfig = {
      ...config,
      specStackNgramMod: true,
      specNgramModNMatch: 0,
    };
    const stackedProfile = buildTunedOsBackendProfile('windows', denseModel, plan, stackedConfig);
    assert.ok(stackedProfile.cliFlags.includes('--spec-type draft-simple,ngram-mod'));
    assert.ok(stackedProfile.cliFlags.includes('--spec-ngram-mod-n-match 1'));

    const dflashProfile = buildTunedOsBackendProfile('windows', denseModel, plan, {
      ...stackedConfig,
      draftModelPath: 'C:/models/dflash-Qwen4-35B-A3B-Q4_K_M.gguf',
      specNgramModNMatch: 1025,
    });
    assert.ok(dflashProfile.cliFlags.includes('--spec-type draft-dflash,ngram-mod'));
    assert.ok(dflashProfile.cliFlags.includes('--spec-ngram-mod-n-match 1024'));
    assert.equal(validateStockLlamaFlags(dflashProfile.cliFlags).ok, true);
  });

  it('emits independent LoRA flags and omits unparseable scaled paths', async () => {
    const telemetry = await createInitialTelemetryState(false);
    const config = {
      ...createDefaultBackendTuningConfig(denseModel),
      loraAdapters: [
        { path: 'C:/models/first.gguf', scale: 1 },
        { path: 'models/second.gguf', scale: 1 },
        { path: 'models/scaled.gguf', scale: 0.5 },
      ],
    };
    const nodes = buildStarClusterNodes(telemetry, 'VIRTUAL_4NODE', 0, config);
    const plan = planStarCluster(nodes, denseModel, undefined, config);
    const profile = buildTunedOsBackendProfile('windows', denseModel, plan, config);
    assert.ok(profile.cliFlags.includes('--lora "C:/models/first.gguf"'));
    assert.ok(profile.cliFlags.includes('--lora "models/second.gguf"'));
    assert.ok(profile.cliFlags.includes('--lora-scaled "models/scaled.gguf:0.5"'));
    assert.equal(validateStockLlamaFlags(profile.cliFlags).ok, true);

    const invalidProfile = buildTunedOsBackendProfile('windows', denseModel, plan, {
      ...config,
      loraAdapters: [{ path: 'C:/models/scaled.gguf', scale: 0.5 }],
    });
    assert.ok(!invalidProfile.cliFlags.some((flag) => flag.startsWith('--lora')));
  });
});
