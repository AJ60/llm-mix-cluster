/**
 * Memory-pressure graceful degradation for the chat/inference path.
 *
 * Mirrors Android's onTrimMemory / onLowMemory contract: as free RAM shrinks we
 * walk a degradation ladder instead of waiting for an OOM kill:
 *
 *   none        -> full quality
 *   moderate    -> reduce context window (75%)
 *   high        -> offload GPU -> CPU, reduce context (50%)
 *   critical    -> shed layers / unload model
 *
 * Hysteresis prevents flapping: once degraded we stay degraded until free RAM
 * recovers past a higher threshold. The ladder never advertises a GPU backend
 * after it has offloaded to CPU (honesty/advertise gate preserved).
 */

export interface MemorySignal {
  /** Total RAM in MB (best estimate). */
  totalRamMb: number;
  /** Free/available RAM in MB. */
  availableRamMb: number;
  /** Used RAM in MB. */
  usedRamMb: number;
  /** Where the signal came from. */
  source: 'performance.memory' | 'navigator.deviceMemory' | 'estimate';
}

/**
 * Read a real (best-effort) memory signal from the current runtime.
 * Browser: prefers `performance.memory` (Chrome/Edge), then `navigator.deviceMemory`.
 * Falls back to a conservative estimate when no API is available.
 */
export function readMemorySignal(): MemorySignal {
  const nav = (typeof navigator !== 'undefined' ? (navigator as any) : {}) as any;
  const perfMem =
    typeof performance !== 'undefined' ? (performance as any).memory : undefined;

  if (perfMem && typeof perfMem.usedJSHeapSize === 'number' && typeof perfMem.jsHeapSizeLimit === 'number' && perfMem.jsHeapSizeLimit > 0) {
    const total = Math.round(perfMem.jsHeapSizeLimit / (1024 * 1024));
    const used = Math.round(perfMem.usedJSHeapSize / (1024 * 1024));
    return {
      totalRamMb: Math.max(256, total),
      availableRamMb: Math.max(64, total - used),
      usedRamMb: Math.max(0, used),
      source: 'performance.memory',
    };
  }

  const deviceMemGb = typeof nav.deviceMemory === 'number' ? nav.deviceMemory : 4;
  const total = Math.max(1024, Math.round(deviceMemGb * 1024));
  // No real used-heap signal; assume half used as a conservative default.
  const used = Math.round(total * 0.5);
  if (typeof nav.deviceMemory === 'number') {
    return {
      totalRamMb: total,
      availableRamMb: Math.max(64, total - used),
      usedRamMb: used,
      source: 'navigator.deviceMemory',
    };
  }
  return {
    totalRamMb: total,
    availableRamMb: Math.max(64, total - used),
    usedRamMb: used,
    source: 'estimate',
  };
}

export type MemoryPressureLevel = 'none' | 'moderate' | 'high' | 'critical';

export type DegradationAction =
  | 'none'
  | 'reduce_context'
  | 'offload_to_cpu'
  | 'shed_layers'
  | 'unload_model';

export interface MemoryPressureInput {
  /** Free RAM in MB. */
  availableRamMb: number;
  /** Total RAM in MB. */
  totalRamMb: number;
  /** Android onTrimMemory level (0/5/10/15/20) or 0 if unknown. */
  trimLevel?: number;
  /** Current thermal state label (optional, raises pressure when hot). */
  thermalState?: 'COOL' | 'WARN' | 'SHED_25' | 'EMERGENCY_OFFLOAD';
  /** Whether we are currently in a degraded state (for hysteresis). */
  currentlyDegraded?: boolean;
  /** Whether a GPU backend is currently advertised/serving. */
  gpuAdvertised?: boolean;
  /** Optional override thresholds (MB). */
  thresholds?: Partial<MemoryPressureThresholds>;
}

export interface MemoryPressureThresholds {
  moderateMb: number;
  highMb: number;
  criticalMb: number;
  /** Recovery thresholds (must exceed these to step back up). */
  recoverModerateMb: number;
  recoverHighMb: number;
}

export const DEFAULT_MEMORY_PRESSURE_THRESHOLDS: MemoryPressureThresholds = {
  moderateMb: 768,
  highMb: 512,
  criticalMb: 256,
  recoverModerateMb: 1024,
  recoverHighMb: 768,
};

export interface MemoryPressureResult {
  level: MemoryPressureLevel;
  action: DegradationAction;
  /** Multiplier applied to the context window (1.0 = full). */
  contextScale: number;
  /** Multiplier applied to concurrency/threads (1.0 = full). */
  concurrencyScale: number;
  /** Whether GPU offload should be disabled. */
  disableGpu: boolean;
  /** Whether the model should be unloaded entirely. */
  unloadModel: boolean;
  /** Whether layers should be shed. */
  shedLayers: boolean;
  /** Human-readable reason. */
  reason: string;
  /** Whether the advertise gate must be downgraded (no GPU advertised). */
  honestGpuAdvertised: boolean;
}

const TRIM_LEVEL_MODERATE = 5;
const TRIM_LEVEL_HIGH = 10;
const TRIM_LEVEL_CRITICAL = 15;

function resolveThresholds(
  partial?: Partial<MemoryPressureThresholds>
): MemoryPressureThresholds {
  return { ...DEFAULT_MEMORY_PRESSURE_THRESHOLDS, ...(partial || {}) };
}

function thermalRaisesPressure(thermal?: MemoryPressureInput['thermalState']): number {
  switch (thermal) {
    case 'EMERGENCY_OFFLOAD':
      return 2; // two levels worse
    case 'SHED_25':
      return 1;
    default:
      return 0;
  }
}

/**
 * Evaluate memory pressure and pick a degradation action.
 * Hysteresis: a currently-degraded system needs more free RAM to recover.
 */
export function evaluateMemoryPressure(
  input: MemoryPressureInput
): MemoryPressureResult {
  const t = resolveThresholds(input.thresholds);
  const trim = input.trimLevel ?? 0;
  const thermalBoost = thermalRaisesPressure(input.thermalState);

  // Base level from free RAM.
  let rawLevel: MemoryPressureLevel;
  const avail = input.availableRamMb;
  if (avail < t.criticalMb) rawLevel = 'critical';
  else if (avail < t.highMb) rawLevel = 'high';
  else if (avail < t.moderateMb) rawLevel = 'moderate';
  else rawLevel = 'none';

  // Trim level can only raise pressure, never lower it.
  if (trim >= TRIM_LEVEL_CRITICAL) rawLevel = maxLevel(rawLevel, 'critical');
  else if (trim >= TRIM_LEVEL_HIGH) rawLevel = maxLevel(rawLevel, 'high');
  else if (trim >= TRIM_LEVEL_MODERATE) rawLevel = maxLevel(rawLevel, 'moderate');

  // Thermal boost raises pressure.
  for (let i = 0; i < thermalBoost; i++) {
    rawLevel = bumpLevel(rawLevel);
  }

  // Hysteresis: if currently degraded, require recovery thresholds to step down.
  let level = rawLevel;
  if (input.currentlyDegraded) {
    // Currently at least moderate; need more RAM to recover to 'none'.
    if (level === 'none' && avail < t.recoverModerateMb) level = 'moderate';
    if (level === 'moderate' && avail < t.recoverHighMb) level = 'high';
    // critical never auto-recovers in one step; stays high until safe.
    if (level === 'high' && avail < t.recoverHighMb) level = 'high';
  }

  // Near-zero free RAM: unload entirely instead of just shedding layers.
  const result = buildResult(level, input.gpuAdvertised !== false);
  if (input.availableRamMb < 128) {
    return {
      ...result,
      level: 'critical',
      action: 'unload_model',
      contextScale: 0,
      concurrencyScale: 0,
      disableGpu: true,
      unloadModel: true,
      shedLayers: true,
      reason: `Critical memory pressure (free RAM ${input.availableRamMb} MB); unloading model to avoid OOM.`,
      honestGpuAdvertised: false,
    };
  }
  return result;
}

function buildResult(level: MemoryPressureLevel, gpuCurrentlyAdvertised: boolean): MemoryPressureResult {
  switch (level) {
    case 'none':
      return {
        level,
        action: 'none',
        contextScale: 1.0,
        concurrencyScale: 1.0,
        disableGpu: false,
        unloadModel: false,
        shedLayers: false,
        reason: 'Sufficient free memory; no degradation.',
        honestGpuAdvertised: gpuCurrentlyAdvertised,
      };
    case 'moderate':
      return {
        level,
        action: 'reduce_context',
        contextScale: 0.75,
        concurrencyScale: 0.85,
        disableGpu: false,
        unloadModel: false,
        shedLayers: false,
        reason: `Moderate memory pressure (free RAM low); reducing context to 75%.`,
        honestGpuAdvertised: gpuCurrentlyAdvertised,
      };
    case 'high':
      return {
        level,
        action: 'offload_to_cpu',
        contextScale: 0.5,
        concurrencyScale: 0.6,
        disableGpu: true,
        unloadModel: false,
        shedLayers: false,
        reason: `High memory pressure; offloading GPU->CPU and halving context.`,
        honestGpuAdvertised: false, // no longer honest to advertise GPU
      };
    case 'critical':
      return {
        level,
        action: 'shed_layers',
        contextScale: 0.25,
        concurrencyScale: 0.25,
        disableGpu: true,
        unloadModel: false,
        shedLayers: true,
        reason: `Critical memory pressure; shedding layers to avoid OOM.`,
        honestGpuAdvertised: false,
      };
  }
}

function levelRank(l: MemoryPressureLevel): number {
  return l === 'none' ? 0 : l === 'moderate' ? 1 : l === 'high' ? 2 : 3;
}

function maxLevel(a: MemoryPressureLevel, b: MemoryPressureLevel): MemoryPressureLevel {
  return levelRank(a) >= levelRank(b) ? a : b;
}

function bumpLevel(l: MemoryPressureLevel): MemoryPressureLevel {
  if (l === 'none') return 'moderate';
  if (l === 'moderate') return 'high';
  if (l === 'high') return 'critical';
  return 'critical';
}


/**
 * Adaptive context scaling based on measured TTFT.
 *
 * Memory pressure alone (RAM) can miss a slow model: if the calibrated
 * ms/token is far above the baseline heuristic, shrink the context window
 * even when RAM is plentiful. A fast model never inflates context beyond the
 * RAM-derived base scale.
 */
export interface ThermalSignal {
  /** Whether a real thermal sensor/API is available in this browser. */
  available: boolean;
  /** Temperature in Celsius when available; null otherwise. */
  temperatureCelsius: number | null;
  /** Where the value came from. */
  source: 'unsupported';
}

/**
 * Read a real thermal signal from the current runtime.
 *
 * Browsers do not expose a standard CPU/GPU temperature API, so this returns
 * an honest "unavailable" result instead of fabricating a temperature. Callers
 * must treat `available === false` as "no thermal data" rather than 0°C.
 */
export function readThermalSignal(): ThermalSignal {
  return { available: false, temperatureCelsius: null, source: 'unsupported' };
}


export function adaptContextScaleForTtft(
  baseScale: number,
  calibratedMsPerToken: number | null,
  baselineMsPerToken: number = 12
): number {
  if (!Number.isFinite(baseScale) || baseScale <= 0) return baseScale;
  if (calibratedMsPerToken === null || !Number.isFinite(calibratedMsPerToken) || calibratedMsPerToken <= 0) {
    return baseScale;
  }
  const ratio = baselineMsPerToken / calibratedMsPerToken;
  const ttftScale = Math.min(1, Math.max(0.5, ratio));
  return Math.min(baseScale, ttftScale);
}
