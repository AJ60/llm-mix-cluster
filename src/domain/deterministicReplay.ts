// Label helper for values that are not available in this build/run.
//
// The deterministic replay machinery (injectable clock, stable ordering,
// replay runner) was removed; only this honest "unavailable" label remains.

export function labelUnavailable(label: string, detail?: string): string {
  return detail ? `unavailable: ${label} (${detail})` : `unavailable: ${label}`;
}
