export interface BootPollDecision {
  nextInitialBootId: string | null;
  shouldReload: boolean;
}

export function evaluateHealthBootTransition(
  currentInitialBootId: string | null,
  observedBootId: unknown
): BootPollDecision {
  const normalized =
    typeof observedBootId === 'string' && observedBootId.trim().length > 0
      ? observedBootId.trim()
      : null;
  if (!normalized) {
    return { nextInitialBootId: currentInitialBootId, shouldReload: false };
  }
  if (!currentInitialBootId) {
    return { nextInitialBootId: normalized, shouldReload: false };
  }
  return {
    nextInitialBootId: currentInitialBootId,
    shouldReload: normalized !== currentInitialBootId,
  };
}

export interface DevHealthReloaderOptions {
  intervalMs?: number;
  healthUrl?: string;
  fetchImpl?: typeof fetch;
  onRestartDetected?: () => void;
}

export function startDevHealthReloader(
  options: DevHealthReloaderOptions = {}
): () => void {
  if (typeof window === 'undefined') {
    return () => {};
  }

  const intervalMs = Math.max(1000, options.intervalMs ?? 3000);
  const healthUrl = options.healthUrl ?? '/health';
  const fetchImpl = options.fetchImpl ?? window.fetch.bind(window);
  const onRestartDetected = options.onRestartDetected ?? (() => window.location.reload());

  let initialBootId: string | null = null;
  let inFlight = false;
  let stopped = false;
  let timerId: number | null = null;

  const stop = () => {
    if (stopped) return;
    stopped = true;
    if (timerId !== null) {
      window.clearInterval(timerId);
      timerId = null;
    }
    window.removeEventListener('beforeunload', stop);
  };

  const poll = async () => {
    if (stopped || inFlight) return;
    inFlight = true;
    try {
      const res = await fetchImpl(healthUrl, { cache: 'no-store' });
      if (!res.ok) return;
      const data = (await res.json().catch(() => null)) as { bootId?: unknown } | null;
      const decision = evaluateHealthBootTransition(initialBootId, data?.bootId);
      initialBootId = decision.nextInitialBootId;
      if (decision.shouldReload) {
        stop();
        onRestartDetected();
      }
    } catch {
      // Dev server is temporarily restarting; retry on the next tick.
    } finally {
      inFlight = false;
    }
  };

  void poll();
  timerId = window.setInterval(() => {
    void poll();
  }, intervalMs);
  window.addEventListener('beforeunload', stop);

  return stop;
}
