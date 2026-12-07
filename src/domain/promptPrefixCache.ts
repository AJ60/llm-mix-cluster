/**
 * Prompt / prefix caching for the chat inference path.
 *
 * Caches the (conceptual) KV state of a stable prompt prefix — typically the
 * system prompt plus a small number of few-shot turns — so that subsequent
 * requests sharing that prefix reuse the cached state instead of recomputing
 * the prefill for those tokens. On a cache miss or invalidation the caller
 * falls back to a full recompute.
 *
 * This module is the bookkeeping/planning layer: it does NOT alter the request
 * payload sent upstream, so generation output stays byte-identical between a
 * cached and an uncached run (the upstream engine simply skips already-cached
 * prefix tokens internally). It only reports how much prefill work can be
 * avoided and manages cache keys/invalidation.
 */

export interface PrefixCacheMessage {
  role: string;
  content: string;
}

export interface PrefixCacheConfig {
  /** Model identity (id or path). Part of the cache key. */
  modelId: string;
  /** Backend serving inference (e.g. "cpu", "vulkan", "rpc"). Part of key. */
  backend: string;
  /** KV cache quantization (e.g. "f16", "q8_0"). Part of key. */
  kvQuant: string;
  /** Optional context length; part of key when provided. */
  contextLength?: number;
  /** Optional inference slot id; when provided, cache reuse is slot-scoped. */
  slotId?: string;
  /** Whether the honesty/advertise gate currently advertises GPU. */
  gpuAdvertised?: boolean;
}

export interface PrefixCacheOptions {
  /** Max number of leading user/assistant few-shot pairs to include in prefix. */
  fewShotPairs?: number;
  /** Include system messages in the prefix (default true). */
  includeSystem?: boolean;
  /** Tokenizer override; defaults to whitespace-word estimate. */
  tokenize?: (text: string) => number;
  /** Milliseconds per token used for TTFT estimates. */
  msPerToken?: number;
  /** Overhead (ms) added on a cache hit (slot restore). */
  hitOverheadMs?: number;
  /** Optional tool/function definitions to include in the stable prefix. */
  tools?: any[];
}

interface PrefixCacheEntry {
  key: string;
  modelId: string;
  backend: string;
  kvQuant: string;
  contextLength?: number;
  slotId?: string;
  prefixText: string;
  prefixTokens: number;
  createdAt: number;
  hits: number;
  lastUsedAt: number;
}

export interface PrefillPlan {
  /** True when a cached prefix was reused. */
  cacheHit: boolean;
  /** Stable key for this prefix/config combination. */
  cacheKey: string;
  /** Tokens contained in the cached prefix (0 on miss). */
  cachedPrefixTokens: number;
  /** Tokens that must actually be prefilled this request. */
  tokensToPrefill: number;
  /** Total tokens in the full prompt. */
  totalTokens: number;
  /** Estimated time-to-first-token (ms) for this request. */
  estimatedTtftMs: number;
  /** Baseline (uncached) estimated TTFT for comparison. */
  baselineTtftMs: number;
  /** Prefill work avoided vs baseline (tokens). */
  prefillTokensAvoided: number;
  /** Whether an existing entry was invalidated (and removed) this call. */
  invalidated: boolean;
  /** Reason for invalidation, if any. */
  invalidationReason?: string;
  /** Whether the request is honest w.r.t. the advertise gate. */
  honest: boolean;
}

// ---------------------------------------------------------------------------
// In-memory store (process-local; reset via resetPrefixCache)
// ---------------------------------------------------------------------------
const DEFAULT_MS_PER_TOKEN = 12;

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

// ---------------------------------------------------------------------------
// In-memory store (process-local; reset via resetPrefixCache)
// ---------------------------------------------------------------------------
const STORAGE_KEY = 'silica.prefixCache.v2';
const STORAGE_VERSION = 2;
const MAX_PERSISTED_ENTRIES = 16;
const MAX_PERSISTED_CHARS = 256_000;

function storageAvailable(): boolean {
  try {
    return typeof globalThis.localStorage !== 'undefined' && globalThis.localStorage !== null;
  } catch {
    return false;
  }
}

function resolveStorage(storage?: StorageLike | null): StorageLike | null {
  if (storage !== undefined) return storage;
  return storageAvailable() ? (globalThis.localStorage as unknown as StorageLike) : null;
}

function entrySize(entry: PrefixCacheEntry): number {
  return (entry.prefixText?.length ?? 0) + 64;
}

export function savePrefixCache(storage?: StorageLike | null): void {
  const target = resolveStorage(storage);
  if (!target) return;
  const candidates = Array.from(store.values())
    .filter((e) => entrySize(e) <= MAX_PERSISTED_CHARS)
    .sort((a, b) => (b.lastUsedAt ?? 0) - (a.lastUsedAt ?? 0));
  const selected: PrefixCacheEntry[] = [];
  let chars = 0;
  for (const entry of candidates) {
    if (selected.length >= MAX_PERSISTED_ENTRIES) break;
    const size = entrySize(entry);
    if (selected.length > 0 && chars + size > MAX_PERSISTED_CHARS) break;
    selected.push(entry);
    chars += size;
  }
  try {
    target.setItem(
      STORAGE_KEY,
      JSON.stringify({ version: STORAGE_VERSION, entries: selected })
    );
  } catch {
    // ignore quota/errors
  }
}

export function loadPrefixCache(storage?: StorageLike | null): void {
  const target = resolveStorage(storage);
  if (!target) return;
  try {
    const raw = target.getItem(STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw);
    if (!parsed || parsed.version !== STORAGE_VERSION || !Array.isArray(parsed.entries)) {
      target.removeItem(STORAGE_KEY);
      return;
    }
    Map.prototype.clear.call(store);
    for (const e of parsed.entries) {
      if (e && typeof e.key === 'string') {
        Map.prototype.set.call(store, e.key, e as PrefixCacheEntry);
      }
    }
  } catch {
    try { target.removeItem(STORAGE_KEY); } catch { /* ignore */ }
  }
}

class PersistedPrefixCacheStore extends Map<string, PrefixCacheEntry> {
  override set(key: string, value: PrefixCacheEntry): this {
    const r = super.set(key, value);
    savePrefixCache();
    return r;
  }
  override delete(key: string): boolean {
    const r = super.delete(key);
    if (r) savePrefixCache();
    return r;
  }
  override clear(): void {
    super.clear();
    const target = resolveStorage();
    if (target) {
      try { target.removeItem(STORAGE_KEY); } catch { /* ignore */ }
    }
  }
}

const store = new PersistedPrefixCacheStore();

// Hydrate on module load when storage is available.
loadPrefixCache();

// Aggregate telemetry
let sessionHits = 0;
let sessionMisses = 0;
let sessionTokensAvoided = 0;

// Calibrated ms/token from real measured TTFT (null = use heuristic default).
let calibratedMsPerToken: number | null = null;
// Measurement counter to ignore the first (cold-start) sample.
let ttftMeasurementCount = 0;
// Recent samples for a robust (outlier-resistant) running average.
const TTFT_SAMPLE_WINDOW = 5;
const ttftSamples: number[] = [];

export function resetPrefixCache(options?: { clearStorage?: boolean }): void {
  if (options?.clearStorage === false) {
    Map.prototype.clear.call(store);
  } else {
    store.clear();
  }
  sessionHits = 0;
  sessionMisses = 0;
  sessionTokensAvoided = 0;
  calibratedMsPerToken = null;
  ttftMeasurementCount = 0;
  ttftSamples.length = 0;
}

/**
 * Feed a real measured TTFT (ms) back into the estimator so subsequent plans
 * use the observed ms/token instead of the heuristic default. `totalTokens` is
 * the number of tokens in the measured request's full prompt.
 *
 * Robust to cold starts: the first measurement is treated as a warm-up and
 * ignored for calibration; subsequent samples are averaged over a small rolling
 * window and obvious outliers (e.g. a second cold start) are dropped.
 */
export function recordMeasuredTtft(ttftMs: number, totalTokens: number): number {
  if (!Number.isFinite(ttftMs) || ttftMs <= 0) return calibratedMsPerToken ?? DEFAULT_MS_PER_TOKEN;
  if (!Number.isFinite(totalTokens) || totalTokens <= 0) return calibratedMsPerToken ?? DEFAULT_MS_PER_TOKEN;
  const msPerToken = ttftMs / totalTokens;
  const clamped = Math.min(100, Math.max(1, msPerToken));

  ttftMeasurementCount++;
  // Cold start: ignore the first sample entirely.
  if (ttftMeasurementCount === 1) {
    return calibratedMsPerToken ?? DEFAULT_MS_PER_TOKEN;
  }
  // Outlier guard: drop samples more than 3x the current calibration (if any).
  if (calibratedMsPerToken !== null && clamped > calibratedMsPerToken * 3) {
    return calibratedMsPerToken;
  }
  ttftSamples.push(clamped);
  if (ttftSamples.length > TTFT_SAMPLE_WINDOW) ttftSamples.shift();
  const avg = ttftSamples.reduce((a, b) => a + b, 0) / ttftSamples.length;
  calibratedMsPerToken = Math.min(100, Math.max(1, avg));
  return calibratedMsPerToken;
}

export function getCalibratedMsPerToken(): number | null {
  return calibratedMsPerToken;
}

export function getPrefixCacheTelemetry(): {
  hits: number;
  misses: number;
  tokensAvoided: number;
  entries: number;
} {
  return {
    hits: sessionHits,
    misses: sessionMisses,
    tokensAvoided: sessionTokensAvoided,
    entries: store.size,
  };
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function defaultTokenize(text: string): number {
  if (!text) return 0;
  // Rough but deterministic: ~1.3 tokens per whitespace word, min 1 per non-empty.
  const words = text.split(/\s+/).filter((w) => w.length > 0).length;
  return Math.max(1, Math.round(words * 1.3));
}

function hashString(input: string): string {
  // Deterministic, dependency-free hash (FNV-1a 32-bit, hex).
  let h = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0).toString(16).padStart(8, '0');
}

function normalizeRole(role: string): string {
  return (role || '').trim().toLowerCase();
}

/**
 * Extracts the stable prefix messages from a conversation.
 * Default: all leading system messages + up to `fewShotPairs` leading
 * user/assistant pairs. Stops at the first message that breaks the pattern.
 */
export function extractStablePrefixMessages(
  messages: PrefixCacheMessage[],
  options: PrefixCacheOptions = {}
): PrefixCacheMessage[] {
  const fewShotPairs = Math.max(0, options.fewShotPairs ?? 2);
  const includeSystem = options.includeSystem !== false;

  const prefix: PrefixCacheMessage[] = [];
  let i = 0;

  // Leading system messages
  if (includeSystem) {
    while (i < messages.length && normalizeRole(messages[i].role) === 'system') {
      prefix.push(messages[i]);
      i++;
    }
  }

  // Leading few-shot user/assistant pairs
  let pairs = 0;
  while (pairs < fewShotPairs && i < messages.length) {
    const u = messages[i];
    const a = messages[i + 1];
    if (!u || normalizeRole(u.role) !== 'user') break;
    if (!a || normalizeRole(a.role) !== 'assistant') break;
    prefix.push(u);
    prefix.push(a);
    i += 2;
    pairs++;
  }

  return prefix;
}

/** Renders a list of messages (+ optional tool definitions) into a canonical prefix string. */
function renderPrefixText(messages: PrefixCacheMessage[], tools?: any[]): string {
  const msgText = messages
    .map((m) => `${normalizeRole(m.role)}: ${m.content ?? ''}`)
    .join('\n');
  if (!tools || tools.length === 0) return msgText;
  return msgText + '\nTOOLS: ' + JSON.stringify(tools);
}

/** Total token estimate for a list of messages. */
function estimateTokens(
  messages: PrefixCacheMessage[],
  tokenize: (text: string) => number = defaultTokenize
): number {
  const text = messages.map((m) => m.content ?? '').join(' ');
  return tokenize(text);
}

/** Builds the stable cache key for a prefix + config. */
export function buildPrefixCacheKey(
  config: PrefixCacheConfig,
  prefixText: string
): string {
  const parts = [
    config.modelId || '',
    config.backend || '',
    config.kvQuant || '',
    config.contextLength != null ? String(config.contextLength) : '',
    config.slotId ? `slot:${config.slotId}` : '',
    hashString(prefixText),
  ];
  return parts.join('::');
}

/**
 * Honesty check: a GPU backend must not be advertised unless the gate says so.
 * Returns true when the combination is honest.
 */
export function isPrefixCacheHonest(config: PrefixCacheConfig): boolean {
  const backend = (config.backend || '').toLowerCase();
  const gpuBackend = backend.includes('vulkan') || backend.includes('gpu') || backend.includes('cuda');
  if (gpuBackend && config.gpuAdvertised !== true) {
    return false;
  }
  return true;
}

// ---------------------------------------------------------------------------
// Core API
// ---------------------------------------------------------------------------

export interface PreparePrefixCacheInput {
  config: PrefixCacheConfig;
  messages: PrefixCacheMessage[];
  options?: PrefixCacheOptions;
  /** If true, force a full recompute (bypass cache read), but still update cache. */
  forceRecompute?: boolean;
}

/**
 * Prepares a prefill plan. On a hit, reports reduced prefill work; on a miss,
 * records the prefix for future reuse. Invalidates stale entries when the
 * config (model/backend/quant/context) changes.
 */
export function preparePrefixCache(
  input: PreparePrefixCacheInput
): PrefillPlan {
  const { config, messages, options = {}, forceRecompute = false } = input;
  const tokenize = options.tokenize ?? defaultTokenize;
  const msPerToken = options.msPerToken ?? calibratedMsPerToken ?? DEFAULT_MS_PER_TOKEN;
  const hitOverheadMs = options.hitOverheadMs ?? 8;

  const honest = isPrefixCacheHonest(config);

  const tools = options.tools;
  const prefixMessages = extractStablePrefixMessages(messages, options);
  const prefixText = renderPrefixText(prefixMessages, tools);
  const toolTokens = tools && tools.length ? tokenize(JSON.stringify(tools)) : 0;
  const totalTokens = estimateTokens(messages, tokenize) + toolTokens;
  const prefixTokens = prefixText ? tokenize(prefixText) : 0;
  const key = buildPrefixCacheKey(config, prefixText);

  // Invalidation: if an entry exists under this key but its config fingerprint
  // differs, remove it. (Key already encodes config, so this mainly guards
  // against stale in-memory entries after a config change that kept the same
  // prefix text but changed model/backend/quant — those produce a new key, so
  // the old entry simply becomes orphaned; we sweep orphans lazily.)
  let invalidated = false;
  let invalidationReason: string | undefined;

  // Eagerly invalidate stale entries on real config changes: model switch,
  // backend/quant change, or context-length change. Key already encodes these,
  // but orphaned entries would otherwise linger and waste memory.
  for (const [k, entry] of store) {
    if (entry.modelId !== config.modelId) {
      store.delete(k);
      invalidated = true;
      invalidationReason = 'model_changed';
      continue;
    }
    if (entry.backend !== config.backend || entry.kvQuant !== config.kvQuant) {
      store.delete(k);
      invalidated = true;
      invalidationReason = invalidationReason ?? 'backend_or_quant_changed';
      continue;
    }
    if (
      config.contextLength != null &&
      entry.contextLength != null &&
      entry.contextLength !== config.contextLength
    ) {
      store.delete(k);
      invalidated = true;
      invalidationReason = invalidationReason ?? 'context_changed';
    }
  }

  const baselineTtftMs = Math.round(totalTokens * msPerToken);

  // Force recompute path: skip read, but refresh entry.
  if (forceRecompute) {
    sessionMisses++;
    const entry: PrefixCacheEntry = {
      key,
      modelId: config.modelId,
      backend: config.backend,
      kvQuant: config.kvQuant,
      contextLength: config.contextLength,
      slotId: config.slotId,
      prefixText,
      prefixTokens,
      createdAt: Date.now(),
      hits: 0,
      lastUsedAt: Date.now(),
    };
    if (prefixText) store.set(key, entry);
    const tokensToPrefill = totalTokens;
    return {
      cacheHit: false,
      cacheKey: key,
      cachedPrefixTokens: 0,
      tokensToPrefill,
      totalTokens,
      estimatedTtftMs: baselineTtftMs,
      baselineTtftMs,
      prefillTokensAvoided: 0,
      invalidated,
      invalidationReason,
      honest,
    };
  }

  const existing = store.get(key);
  if (existing && prefixText) {
    // Cache hit: reuse prefix KV state.
    sessionHits++;
    sessionTokensAvoided += existing.prefixTokens;
    existing.hits++;
    existing.lastUsedAt = Date.now();
    const tokensToPrefill = Math.max(0, totalTokens - existing.prefixTokens);
    const estimatedTtftMs = Math.round(tokensToPrefill * msPerToken + hitOverheadMs);
    return {
      cacheHit: true,
      cacheKey: key,
      cachedPrefixTokens: existing.prefixTokens,
      tokensToPrefill,
      totalTokens,
      estimatedTtftMs,
      baselineTtftMs,
      prefillTokensAvoided: existing.prefixTokens,
      invalidated,
      invalidationReason,
      honest,
    };
  }

  // Cache miss: record for future reuse.
  sessionMisses++;
  if (prefixText) {
    const entry: PrefixCacheEntry = {
      key,
      modelId: config.modelId,
      backend: config.backend,
      kvQuant: config.kvQuant,
      contextLength: config.contextLength,
      slotId: config.slotId,
      prefixText,
      prefixTokens,
      createdAt: Date.now(),
      hits: 0,
      lastUsedAt: Date.now(),
    };
    store.set(key, entry);
  }
  const tokensToPrefill = totalTokens;
  return {
    cacheHit: false,
    cacheKey: key,
    cachedPrefixTokens: 0,
    tokensToPrefill,
    totalTokens,
    estimatedTtftMs: baselineTtftMs,
    baselineTtftMs,
    prefillTokensAvoided: 0,
    invalidated,
    invalidationReason,
    honest,
  };
}

/** Invalidate (remove) a specific prefix cache entry. */
export function invalidatePrefixCache(key: string): boolean {
  return store.delete(key); // store auto-persists
}

/** Invalidate all entries for a given model. */
export function invalidatePrefixCacheForModel(modelId: string): number {
  let removed = 0;
  for (const [k, entry] of store) {
    if (entry.modelId === modelId) {
      store.delete(k); // auto-persists
      removed++;
    }
  }
  return removed;
}

/** Invalidate all entries for a given backend. */
export function invalidatePrefixCacheForBackend(backend: string): number {
  let removed = 0;
  for (const [k, entry] of store) {
    if (entry.backend === backend) {
      store.delete(k); // auto-persists
      removed++;
    }
  }
  return removed;
}

/** Invalidate all entries scoped to a given slot. */
export function invalidatePrefixCacheForSlot(slotId: string): number {
  let removed = 0;
  for (const [k, entry] of store) {
    if (entry.slotId === slotId) {
      store.delete(k); // auto-persists
      removed++;
    }
  }
  return removed;
}

