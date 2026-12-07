import { test, describe, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import {
  recordMeasuredTtft,
  getCalibratedMsPerToken,
  resetPrefixCache,
  preparePrefixCache,
} from '../promptPrefixCache';

const baseConfig = {
  modelId: 'm',
  backend: 'cpu',
  kvQuant: 'f16',
  gpuAdvertised: false,
};
const messages = [
  { role: 'system', content: 'sys' },
  { role: 'user', content: 'hi' },
  { role: 'assistant', content: 'hello' },
];

describe('TTFT stream measurement: cold-start robustness', () => {
  beforeEach(() => resetPrefixCache());

  test('cold start (first sample) is ignored', () => {
    recordMeasuredTtft(5000, 10); // 500 ms/token, huge cold start
    assert.equal(getCalibratedMsPerToken(), null);
  });

  test('steady samples converge via rolling average', () => {
    recordMeasuredTtft(5000, 10); // cold start, ignored
    recordMeasuredTtft(60, 10); // 6
    recordMeasuredTtft(70, 10); // 7
    const cal = getCalibratedMsPerToken();
    assert.ok(cal !== null && cal >= 6 && cal <= 7, `expected ~6.5, got ${cal}`);
  });

  test('outlier after calibration is rejected', () => {
    recordMeasuredTtft(5000, 10); // cold
    recordMeasuredTtft(60, 10); // 6
    const before = getCalibratedMsPerToken();
    recordMeasuredTtft(100000, 10); // extreme outlier
    assert.equal(getCalibratedMsPerToken(), before);
  });

  test('invalid inputs never calibrate', () => {
    recordMeasuredTtft(NaN, 10);
    recordMeasuredTtft(10, 0);
    recordMeasuredTtft(-5, 10);
    assert.equal(getCalibratedMsPerToken(), null);
  });

  test('reset clears calibration state', () => {
    recordMeasuredTtft(5000, 10);
    recordMeasuredTtft(60, 10);
    resetPrefixCache();
    assert.equal(getCalibratedMsPerToken(), null);
  });

  test('fallback heuristic used when no calibration', () => {
    const plan = preparePrefixCache({ config: baseConfig, messages });
    assert.ok(plan.baselineTtftMs > 0);
  });
});
