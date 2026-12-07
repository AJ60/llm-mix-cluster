import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { labelUnavailable } from '../deterministicReplay.ts';

describe('labelUnavailable', () => {
  it('labels missing data as unavailable', () => {
    assert.equal(labelUnavailable('replay trace'), 'unavailable: replay trace');
    assert.equal(
      labelUnavailable('replay trace', 'not recorded'),
      'unavailable: replay trace (not recorded)',
    );
  });
});
