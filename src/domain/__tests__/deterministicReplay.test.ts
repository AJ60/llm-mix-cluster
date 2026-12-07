import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  createDeterministicClock,
  stableReplayOrder,
  replayDeterministically,
  labelUnavailable,
} from '../deterministicReplay.ts';

describe('deterministic replay', () => {
  it('uses a fixed clock that does not advance on its own', () => {
    const clock = createDeterministicClock(100);
    assert.equal(clock.now(), 100);
    assert.equal(clock.now(), 100);
    assert.equal(clock.advance(50), 150);
    assert.equal(clock.now(), 150);
    assert.equal(clock.set(0), 0);
  });

  it('orders records by explicit sequence, not insertion or wall clock', () => {
    const records = [
      { id: 'b', seq: 2 },
      { id: 'a', seq: 1 },
      { id: 'c', seq: 3 },
    ];
    const ordered = stableReplayOrder(records).map((r) => r.id);
    assert.deepEqual(ordered, ['a', 'b', 'c']);
  });

  it('replays in deterministic order with an injectable clock', async () => {
    const clock = createDeterministicClock(0);
    const seen: string[] = [];
    const times: number[] = [];
    const result = await replayDeterministically(
      [
        { id: 'second', seq: 2 },
        { id: 'first', seq: 1 },
      ],
      async (record) => {
        clock.advance(10);
        seen.push(String(record.id));
        times.push(clock.now());
      },
      clock,
    );
    assert.deepEqual(seen, ['first', 'second']);
    assert.deepEqual(times, [10, 20]);
    assert.equal(result.replayed, 2);
    assert.deepEqual(result.unavailable, []);
  });

  it('labels missing data as unavailable', () => {
    assert.equal(labelUnavailable('replay trace'), 'unavailable: replay trace');
    assert.equal(
      labelUnavailable('replay trace', 'not recorded'),
      'unavailable: replay trace (not recorded)',
    );
  });
});
