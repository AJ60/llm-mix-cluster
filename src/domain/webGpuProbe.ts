/**
 * Honest WebGPU capability probe for browser workers.
 *
 * Mirrors the Android Vulkan honesty work: a browser worker must not advertise
 * WebGPU/VRAM unless an adapter is actually obtainable. This module is pure and
 * side-effect free (the caller passes in `navigator.gpu` or a mock) so it can be
 * unit-tested without a real browser.
 */

export interface WebGpuAdapterInfo {
  vendor?: string;
  architecture?: string;
  device?: string;
  description?: string;
}

export interface WebGpuAdapterLike {
  info?: WebGpuAdapterInfo;
  limits?: Record<string, number>;
}

export interface WebGpuLike {
  requestAdapter: (options?: unknown) => Promise<WebGpuAdapterLike | null>;
}

export interface WebGpuProbeResult {
  supported: boolean;
  adapterAvailable: boolean;
  info: WebGpuAdapterInfo | null;
  maxBufferSize: number | null;
  reason: string;
}

export function isWebGpuSupported(gpu: WebGpuLike | null | undefined): boolean {
  return !!gpu && typeof gpu.requestAdapter === 'function';
}

export async function probeWebGpu(
  gpu: WebGpuLike | null | undefined
): Promise<WebGpuProbeResult> {
  if (!isWebGpuSupported(gpu)) {
    return {
      supported: false,
      adapterAvailable: false,
      info: null,
      maxBufferSize: null,
      reason: 'WebGPU not supported in this browser',
    };
  }
  let adapter: WebGpuAdapterLike | null = null;
  try {
    adapter = await (gpu as WebGpuLike).requestAdapter();
  } catch {
    adapter = null;
  }
  if (!adapter) {
    return {
      supported: true,
      adapterAvailable: false,
      info: null,
      maxBufferSize: null,
      reason: 'WebGPU supported but no adapter available',
    };
  }
  const info = adapter.info ?? null;
  const maxBufferSize =
    typeof adapter.limits?.maxBufferSize === 'number'
      ? adapter.limits.maxBufferSize
      : null;
  return {
    supported: true,
    adapterAvailable: true,
    info,
    maxBufferSize,
    reason: 'WebGPU adapter available',
  };
}

export interface WebGpuHonestyBadge {
  label: string;
  tone: 'ok' | 'warn' | 'neutral';
}

/**
 * UI-facing badge for WebGPU honesty. WebGPU is only advertised when an
 * adapter is actually obtainable; otherwise the badge explains why it is not.
 */
export function webGpuHonestyBadge(result: WebGpuProbeResult): WebGpuHonestyBadge {
  if (result.adapterAvailable) {
    return { label: 'WebGPU advertised (adapter verified)', tone: 'ok' };
  }
  if (result.supported) {
    return { label: 'WebGPU not advertised (no adapter)', tone: 'warn' };
  }
  return { label: 'WebGPU not supported', tone: 'neutral' };
}
