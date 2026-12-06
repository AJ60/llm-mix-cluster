export type TelemetrySource = 'live' | 'estimated';

export interface NodeRttHistory {
  samples: number[];
  sampleCount: number;
  lastMeasuredAtMs: number | null;
  source: TelemetrySource;
}

export interface LatencyStatsSummary {
  currentRttMs: number | null;
  minRttMs: number | null;
  maxRttMs: number | null;
  p50RttMs: number | null;
  p95RttMs: number | null;
  jitterMs: number | null;
  sampleCount: number;
  isCollecting: boolean;
  source: TelemetrySource;
}

export const DEFAULT_MAX_PING_SAMPLES = 20;

export function computeRttPercentile(samples: number[], percentile: number): number {
  if (samples.length === 0) return 0;
  const sorted = [...samples].sort((a, b) => a - b);
  const idx = Math.min(
    sorted.length - 1,
    Math.max(0, Math.ceil((percentile / 100) * sorted.length) - 1)
  );
  return sorted[idx];
}

export function computeRttJitter(samples: number[]): number {
  if (samples.length < 2) return 0;
  let totalDelta = 0;
  for (let i = 1; i < samples.length; i += 1) {
    totalDelta += Math.abs(samples[i] - samples[i - 1]);
  }
  return Number((totalDelta / (samples.length - 1)).toFixed(2));
}

/**
 * Records only genuinely observed live RTT measurements into a bounded ring buffer.
 * Estimated baseline plans never inject synthetic wave or jitter samples.
 */
export function appendObservedRttSample(
  history: Record<string, NodeRttHistory>,
  nodeId: string,
  observedRttMs: number | null | undefined,
  timestampMs: number,
  source: TelemetrySource,
  maxSamples = DEFAULT_MAX_PING_SAMPLES
): Record<string, NodeRttHistory> {
  if (!nodeId) return history;
  const existing = history[nodeId];

  if (source !== 'live') {
    if (existing) {
      return history;
    }
    return {
      ...history,
      [nodeId]: {
        samples: [],
        sampleCount: 0,
        lastMeasuredAtMs: null,
        source: 'estimated',
      },
    };
  }

  if (
    observedRttMs === null ||
    observedRttMs === undefined ||
    !Number.isFinite(observedRttMs) ||
    observedRttMs <= 0
  ) {
    return history;
  }

  const cleanSample = Number(observedRttMs.toFixed(2));
  const limit = Math.max(1, Math.floor(maxSamples));
  const prevSamples = existing?.samples ?? [];
  const nextSamples = [...prevSamples.slice(-(limit - 1)), cleanSample];

  return {
    ...history,
    [nodeId]: {
      samples: nextSamples,
      sampleCount: (existing?.sampleCount ?? 0) + 1,
      lastMeasuredAtMs: Number.isFinite(timestampMs) ? timestampMs : Date.now(),
      source: 'live',
    },
  };
}

export function summarizeLatencySamples(
  samples: number[],
  fallbackRttMs: number | null | undefined,
  source: TelemetrySource,
  totalSampleCount?: number
): LatencyStatsSummary {
  const cleanSamples = samples.filter((s) => Number.isFinite(s) && s > 0);
  const sampleCount =
    typeof totalSampleCount === 'number' && Number.isFinite(totalSampleCount)
      ? Math.max(cleanSamples.length, Math.floor(totalSampleCount))
      : cleanSamples.length;

  const cleanFallback =
    fallbackRttMs !== null &&
    fallbackRttMs !== undefined &&
    Number.isFinite(fallbackRttMs) &&
    fallbackRttMs > 0
      ? Number(fallbackRttMs.toFixed(2))
      : null;

  if (cleanSamples.length === 0) {
    return {
      currentRttMs: cleanFallback,
      minRttMs: null,
      maxRttMs: null,
      p50RttMs: null,
      p95RttMs: null,
      jitterMs: null,
      sampleCount: 0,
      isCollecting: true,
      source,
    };
  }

  const currentRttMs = cleanSamples[cleanSamples.length - 1];
  const minRttMs = Math.min(...cleanSamples);
  const maxRttMs = Math.max(...cleanSamples);
  const p50RttMs = computeRttPercentile(cleanSamples, 50);
  const p95RttMs = computeRttPercentile(cleanSamples, 95);

  if (cleanSamples.length < 2) {
    return {
      currentRttMs,
      minRttMs,
      maxRttMs,
      p50RttMs,
      p95RttMs,
      jitterMs: null,
      sampleCount,
      isCollecting: true,
      source,
    };
  }

  return {
    currentRttMs,
    minRttMs,
    maxRttMs,
    p50RttMs,
    p95RttMs,
    jitterMs: computeRttJitter(cleanSamples),
    sampleCount,
    isCollecting: false,
    source,
  };
}

export function formatSampleAge(lastMeasuredAtMs: number | null, nowMs: number): string {
  if (lastMeasuredAtMs === null || !Number.isFinite(lastMeasuredAtMs)) {
    return 'awaiting probe';
  }
  const ageSec = Math.max(0, Math.round((nowMs - lastMeasuredAtMs) / 1000));
  if (ageSec < 60) return `${ageSec}s ago`;
  const ageMin = Math.round(ageSec / 60);
  return `${ageMin}m ago`;
}
