// Deterministic replay helpers for E2E and diagnostic runs.
//
// Replay must never depend on wall-clock time or nondeterministic async
// ordering. These helpers provide a fixed/injectable clock and stable
// ordering by an explicit sequence number (falling back to a recorded
// timestamp only when no sequence is present).

export interface DeterministicClock {
  now(): number;
  advance(ms: number): number;
  set(ms: number): number;
}

export function createDeterministicClock(startMs = 0): DeterministicClock {
  let now = startMs;
  return {
    now: () => now,
    advance: (ms: number) => {
      now += Math.max(0, Math.trunc(ms));
      return now;
    },
    set: (ms: number) => {
      now = Math.trunc(ms);
      return now;
    },
  };
}

export interface ReplayRecord {
  seq?: number;
  ts?: number;
  id?: string;
  [key: string]: unknown;
}

export function stableReplayOrder<T extends ReplayRecord>(records: readonly T[]): T[] {
  return [...records].sort((a, b) => {
    const aKey = typeof a.seq === 'number' ? a.seq : typeof a.ts === 'number' ? a.ts : 0;
    const bKey = typeof b.seq === 'number' ? b.seq : typeof b.ts === 'number' ? b.ts : 0;
    if (aKey !== bKey) return aKey - bKey;
    return String(a.id ?? '').localeCompare(String(b.id ?? ''));
  });
}

export async function replayDeterministically<T extends ReplayRecord>(
  records: readonly T[],
  handler: (record: T, clock: DeterministicClock) => Promise<void> | void,
  clock: DeterministicClock = createDeterministicClock(),
): Promise<{ replayed: number; unavailable: string[] }> {
  const ordered = stableReplayOrder(records);
  const unavailable: string[] = [];
  for (const record of ordered) {
    if (record == null) {
      unavailable.push('missing-record');
      continue;
    }
    await handler(record, clock);
  }
  return { replayed: ordered.length, unavailable };
}

export function labelUnavailable(label: string, detail?: string): string {
  return detail ? `unavailable: ${label} (${detail})` : `unavailable: ${label}`;
}

// Backwards/alternative spellings for callers and tests.
export const deterministicReplay = replayDeterministically;
export const replayEvents = replayDeterministically;
export const replayE2E = replayDeterministically;
