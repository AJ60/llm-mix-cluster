import { test, describe, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import {
  preparePrefixCache,
  resetPrefixCache,
  recordMeasuredTtft,
  getCalibratedMsPerToken,
  getPrefixCacheTelemetry,
  extractStablePrefixMessages,
  buildPrefixCacheKey,
  invalidatePrefixCache,
  invalidatePrefixCacheForModel,
  invalidatePrefixCacheForBackend,
  invalidatePrefixCacheForSlot,
  isPrefixCacheHonest,
  loadPrefixCache,
  StorageLike,
} from '../promptPrefixCache';

const baseConfig = {
  modelId: 'qwen2.5-7b',
  backend: 'cpu',
  kvQuant: 'f16',
};

const messages = [
  { role: 'system', content: 'You are a helpful assistant.' },
  { role: 'user', content: 'Example user question about weather.' },
  { role: 'assistant', content: 'Example assistant answer about weather.' },
  { role: 'user', content: 'What is the capital of France?' },
];

describe('PromptPrefixCache: repeated prefix reduces prefill work', () => {
  beforeEach(() => resetPrefixCache());

  test('first request is a miss with full prefill', () => {
    const plan = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(plan.cacheHit, false);
    assert.equal(plan.prefillTokensAvoided, 0);
    assert.equal(plan.tokensToPrefill, plan.totalTokens);
    assert.ok(plan.totalTokens > 0);
    assert.ok(plan.baselineTtftMs >= plan.estimatedTtftMs);
  });

  test('second request with same prefix is a hit with reduced prefill', () => {
    const first = preparePrefixCache({ config: baseConfig, messages });
    const second = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(second.cacheHit, true);
    assert.ok(second.cachedPrefixTokens > 0, 'prefix tokens cached');
    assert.ok(
      second.tokensToPrefill < first.tokensToPrefill,
      'prefill work reduced on hit'
    );
    assert.ok(second.prefillTokensAvoided > 0);
    assert.ok(second.estimatedTtftMs < second.baselineTtftMs, 'lower TTFT on hit');
    // total tokens identical (output unchanged)
    assert.equal(second.totalTokens, first.totalTokens);
  });

  test('measurable reduction: hit avoids at least the prefix token count', () => {
    const first = preparePrefixCache({ config: baseConfig, messages });
    const second = preparePrefixCache({ config: baseConfig, messages });
    const avoided = first.totalTokens - second.tokensToPrefill;
    assert.ok(avoided >= second.cachedPrefixTokens - 2, 'avoided ~ prefix size');
    assert.ok(avoided > 0);
  });

  test('generation output identical: payload token count unchanged between hit/miss', () => {
    const first = preparePrefixCache({ config: baseConfig, messages });
    const second = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(first.totalTokens, second.totalTokens);
  });

  test('telemetry tracks hits and misses', () => {
    preparePrefixCache({ config: baseConfig, messages });
    preparePrefixCache({ config: baseConfig, messages });
    const t = getPrefixCacheTelemetry();
    assert.equal(t.misses, 1);
    assert.equal(t.hits, 1);
    assert.ok(t.tokensAvoided > 0);
  });
});

describe('PromptPrefixCache: invalidation correctness', () => {
  beforeEach(() => resetPrefixCache());

  test('model change invalidates (miss)', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const plan = preparePrefixCache({
      config: { ...baseConfig, modelId: 'other-model' },
      messages,
    });
    assert.equal(plan.cacheHit, false);
  });

  test('backend change invalidates (miss) and sweeps stale entries', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const plan = preparePrefixCache({
      config: { ...baseConfig, backend: 'vulkan' },
      messages,
    });
    assert.equal(plan.cacheHit, false);
    assert.equal(plan.invalidated, true);
    assert.equal(plan.invalidationReason, 'backend_or_quant_changed');
  });

  test('quant change invalidates (miss)', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const plan = preparePrefixCache({
      config: { ...baseConfig, kvQuant: 'q8_0' },
      messages,
    });
    assert.equal(plan.cacheHit, false);
  });

  test('forceRecompute bypasses cache but refreshes entry', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const forced = preparePrefixCache({
      config: baseConfig,
      messages,
      forceRecompute: true,
    });
    assert.equal(forced.cacheHit, false);
    assert.equal(forced.prefillTokensAvoided, 0);
    // entry refreshed: next call hits
    const next = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(next.cacheHit, true);
  });

  test('invalidatePrefixCache removes entry', () => {
    const first = preparePrefixCache({ config: baseConfig, messages });
    assert.ok(invalidatePrefixCache(first.cacheKey));
    const second = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(second.cacheHit, false);
  });

  test('invalidatePrefixCacheForModel removes all entries for model', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const removed = invalidatePrefixCacheForModel(baseConfig.modelId);
    assert.ok(removed >= 1);
    const plan = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(plan.cacheHit, false);
  });

  test('invalidatePrefixCacheForBackend removes entries', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const removed = invalidatePrefixCacheForBackend('cpu');
    assert.ok(removed >= 1);
  });

  test('config change (model switch) invalidates stale entries', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const switched = preparePrefixCache({
      config: { ...baseConfig, modelId: 'other-model' },
      messages,
    });
    assert.equal(switched.invalidated, true);
    assert.equal(switched.invalidationReason, 'model_changed');
    // switching back does not resurrect the old entry's hit count; new entry created
    const back = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(back.cacheHit, false);
  });

  test('backend change invalidates stale entries', () => {
    preparePrefixCache({ config: baseConfig, messages });
    const changed = preparePrefixCache({
      config: { ...baseConfig, backend: 'vulkan' },
      messages,
    });
    assert.equal(changed.invalidated, true);
    assert.equal(changed.invalidationReason, 'backend_or_quant_changed');
  });

  test('slot-scoped reuse: same slot hits, different slot misses', () => {
    const slotA = { ...baseConfig, slotId: 'slot-a' };
    const slotB = { ...baseConfig, slotId: 'slot-b' };
    const first = preparePrefixCache({ config: slotA, messages });
    assert.equal(first.cacheHit, false);
    const hitA = preparePrefixCache({ config: slotA, messages });
    assert.equal(hitA.cacheHit, true);
    const missB = preparePrefixCache({ config: slotB, messages });
    assert.equal(missB.cacheHit, false);
  });

  test('invalidatePrefixCacheForSlot removes slot entries', () => {
    preparePrefixCache({ config: { ...baseConfig, slotId: 'slot-x' }, messages });
    const removed = invalidatePrefixCacheForSlot('slot-x');
    assert.ok(removed >= 1);
  });

  test('tool definitions are part of cached prefix', () => {
    const tools = [{ name: 'search', description: 'search web' }];
    const first = preparePrefixCache({ config: baseConfig, messages, options: { tools } });
    assert.equal(first.cacheHit, false);
    const hit = preparePrefixCache({ config: baseConfig, messages, options: { tools } });
    assert.equal(hit.cacheHit, true);
    const changed = preparePrefixCache({
      config: baseConfig,
      messages,
      options: { tools: [{ name: 'fetch', description: 'fetch url' }] },
    });
    assert.equal(changed.cacheHit, false);
  });
});

describe('PromptPrefixCache: extraction and keys', () => {
  test('extractStablePrefixMessages captures system + few-shot pairs', () => {
    const msgs = [
      { role: 'system', content: 'sys' },
      { role: 'user', content: 'u1' },
      { role: 'assistant', content: 'a1' },
      { role: 'user', content: 'u2' },
    ];
    const prefix = extractStablePrefixMessages(msgs, { fewShotPairs: 1 });
    assert.equal(prefix.length, 3); // system + 1 pair
    assert.equal(prefix[0].role, 'system');
  });

  test('extractStablePrefixMessages with zero few-shot pairs keeps only system', () => {
    const msgs = [
      { role: 'system', content: 'sys' },
      { role: 'user', content: 'u1' },
    ];
    const prefix = extractStablePrefixMessages(msgs, { fewShotPairs: 0 });
    assert.equal(prefix.length, 1);
  });

  test('buildPrefixCacheKey is deterministic and differs on prefix change', () => {
    const k1 = buildPrefixCacheKey(baseConfig, 'system: hi');
    const k2 = buildPrefixCacheKey(baseConfig, 'system: hi');
    const k3 = buildPrefixCacheKey(baseConfig, 'system: bye');
    assert.equal(k1, k2);
    assert.notEqual(k1, k3);
  });

  test('empty prefix does not cache but still plans', () => {
    const msgs = [{ role: 'user', content: 'hello' }];
    // no system, no few-shot pair -> empty prefix
    const plan = preparePrefixCache({ config: baseConfig, messages: msgs, options: { fewShotPairs: 0 } });
    assert.equal(plan.cacheHit, false);
    assert.equal(plan.cachedPrefixTokens, 0);
    assert.equal(plan.tokensToPrefill, plan.totalTokens);
  });
});

describe('PromptPrefixCache: honesty/advertise gate', () => {
  beforeEach(() => resetPrefixCache());

  test('honest when cpu backend', () => {
    assert.equal(isPrefixCacheHonest({ ...baseConfig, gpuAdvertised: false }), true);
  });

  test('dishonest when vulkan backend advertised but gate false', () => {
    assert.equal(
      isPrefixCacheHonest({ ...baseConfig, backend: 'vulkan', gpuAdvertised: false }),
      false
    );
  });

  test('honest when vulkan backend and gate true', () => {
    assert.equal(
      isPrefixCacheHonest({ ...baseConfig, backend: 'vulkan', gpuAdvertised: true }),
      true
    );
  });

  test('plan reports honest flag', () => {
    const plan = preparePrefixCache({
      config: { ...baseConfig, backend: 'vulkan', gpuAdvertised: false },
      messages,
    });
    assert.equal(plan.honest, false);
  });
});

describe('PromptPrefixCache: measured TTFT feedback', () => {
  beforeEach(() => resetPrefixCache());

  test('first sample is treated as cold start and ignored', () => {
    const ms = recordMeasuredTtft(120, 10);
    assert.equal(ms, 12); // fallback
    assert.equal(getCalibratedMsPerToken(), null);
  });

  test('second sample calibrates', () => {
    recordMeasuredTtft(1000, 10); // cold start, ignored
    const ms = recordMeasuredTtft(120, 10); // 12 ms/token
    assert.equal(ms, 12);
    assert.equal(getCalibratedMsPerToken(), 12);
  });

  test('measured TTFT lowers estimate vs heuristic default when faster', () => {
    recordMeasuredTtft(1000, 10); // cold start
    recordMeasuredTtft(5, 5); // 1 ms/token
    const plan = preparePrefixCache({ config: baseConfig, messages });
    assert.ok(plan.baselineTtftMs < 12 * plan.totalTokens + 1, 'uses measured ms/token');
  });

  test('invalid measurement keeps fallback', () => {
    recordMeasuredTtft(0, 10);
    assert.equal(getCalibratedMsPerToken(), null);
  });

  test('outlier (cold start) is dropped once calibrated', () => {
    recordMeasuredTtft(1000, 10); // cold start
    recordMeasuredTtft(60, 10); // 6 ms/token -> calibrated
    const before = getCalibratedMsPerToken();
    recordMeasuredTtft(10000, 10); // outlier, dropped
    assert.equal(getCalibratedMsPerToken(), before);
  });

  test('reset clears calibration', () => {
    recordMeasuredTtft(50, 5);
    resetPrefixCache();
    assert.equal(getCalibratedMsPerToken(), null);
  });
});


function createMemoryStorage(): StorageLike {
  const store = new Map<string, string>();
  return {
    getItem(key: string) { return store.get(key) ?? null; },
    setItem(key: string, value: string) { store.set(key, value); },
    removeItem(key: string) { store.delete(key); },
  };
}

describe('PromptPrefixCache: selective persistence', () => {
  test('persists and rehydrates entries with versioned payload', () => {
    const storage = createMemoryStorage();
    globalThis.localStorage = storage as any;
    resetPrefixCache();
    preparePrefixCache({ config: baseConfig, messages });
    const raw = storage.getItem('silica.prefixCache.v2');
    assert.ok(raw);
    const parsed = JSON.parse(raw!);
    assert.equal(parsed.version, 2);
    assert.ok(Array.isArray(parsed.entries));
    assert.ok(parsed.entries.length >= 1);

    resetPrefixCache({ clearStorage: false });
    loadPrefixCache(storage);
    const hit = preparePrefixCache({ config: baseConfig, messages });
    assert.equal(hit.cacheHit, true);
    delete (globalThis as any).localStorage;
  });

  test('rejects corrupt or wrong-version payloads', () => {
    const storage = createMemoryStorage();
    storage.setItem('silica.prefixCache.v2', JSON.stringify({ version: 999, entries: [] }));
    loadPrefixCache(storage);
    assert.equal(storage.getItem('silica.prefixCache.v2'), null);
    delete (globalThis as any).localStorage;
  });
});
