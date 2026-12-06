import test from 'node:test';
import assert from 'node:assert/strict';
import {
  appendObservedRttSample,
  formatSampleAge,
  summarizeLatencySamples,
  type NodeRttHistory,
} from '../networkTelemetry.ts';

test('appendObservedRttSample rejects non-finite and non-positive RTTs', () => {
  let history: Record<string, NodeRttHistory> = {};
  history = appendObservedRttSample(history, 'node-a', 0, 1000, 'live');
  history = appendObservedRttSample(history, 'node-a', -3.2, 1001, 'live');
  history = appendObservedRttSample(history, 'node-a', Number.NaN, 1002, 'live');
  history = appendObservedRttSample(history, 'node-a', Number.POSITIVE_INFINITY, 1003, 'live');
  history = appendObservedRttSample(history, 'node-a', null, 1004, 'live');
  assert.deepEqual(history, {});
});

test('appendObservedRttSample does not fabricate samples for estimated sources', () => {
  let history: Record<string, NodeRttHistory> = {};
  history = appendObservedRttSample(history, 'node-est', 12.5, 1000, 'estimated');
  assert.equal(history['node-est'].source, 'estimated');
  assert.deepEqual(history['node-est'].samples, []);
  assert.equal(history['node-est'].sampleCount, 0);
  assert.equal(history['node-est'].lastMeasuredAtMs, null);

  // If a node later reports live probes, it transitions cleanly to live samples.
  history = appendObservedRttSample(history, 'node-est', 2.345, 2000, 'live');
  assert.equal(history['node-est'].source, 'live');
  assert.deepEqual(history['node-est'].samples, [2.35]);
  assert.equal(history['node-est'].sampleCount, 1);
  assert.equal(history['node-est'].lastMeasuredAtMs, 2000);

  // Subsequent estimated refresh does not erase already captured live samples.
  history = appendObservedRttSample(history, 'node-est', 9.0, 3000, 'estimated');
  assert.equal(history['node-est'].source, 'live');
  assert.deepEqual(history['node-est'].samples, [2.35]);
});

test('appendObservedRttSample caps rolling ring buffer at maxSamples while tracking total count', () => {
  let history: Record<string, NodeRttHistory> = {};
  for (let i = 1; i <= 25; i += 1) {
    history = appendObservedRttSample(history, 'worker-1', i * 0.5, 1000 + i * 100, 'live', 20);
  }
  const entry = history['worker-1'];
  assert.equal(entry.samples.length, 20);
  assert.equal(entry.samples[0], 3.0);
  assert.equal(entry.samples[19], 12.5);
  assert.equal(entry.sampleCount, 25);
  assert.equal(entry.lastMeasuredAtMs, 3500);
});

test('summarizeLatencySamples handles empty, single-sample, and multi-sample live telemetry', () => {
  const emptySummary = summarizeLatencySamples([], 4.5, 'estimated');
  assert.equal(emptySummary.isCollecting, true);
  assert.equal(emptySummary.currentRttMs, 4.5);
  assert.equal(emptySummary.p50RttMs, null);
  assert.equal(emptySummary.p95RttMs, null);
  assert.equal(emptySummary.jitterMs, null);
  assert.equal(emptySummary.sampleCount, 0);

  const singleSummary = summarizeLatencySamples([1.8], 1.8, 'live');
  assert.equal(singleSummary.isCollecting, true);
  assert.equal(singleSummary.currentRttMs, 1.8);
  assert.equal(singleSummary.p50RttMs, 1.8);
  assert.equal(singleSummary.p95RttMs, 1.8);
  assert.equal(singleSummary.jitterMs, null);
  assert.equal(singleSummary.sampleCount, 1);

  const multiSummary = summarizeLatencySamples([1.0, 2.0, 3.0, 4.0, 10.0], null, 'live');
  assert.equal(multiSummary.isCollecting, false);
  assert.equal(multiSummary.currentRttMs, 10.0);
  assert.equal(multiSummary.minRttMs, 1.0);
  assert.equal(multiSummary.maxRttMs, 10.0);
  assert.equal(multiSummary.p50RttMs, 3.0);
  assert.equal(multiSummary.p95RttMs, 10.0);
  assert.equal(multiSummary.jitterMs, 2.25);
  assert.equal(multiSummary.sampleCount, 5);
});

test('formatSampleAge formats elapsed probe time cleanly', () => {
  assert.equal(formatSampleAge(null, 5000), 'awaiting probe');
  assert.equal(formatSampleAge(2000, 5000), '3s ago');
  assert.equal(formatSampleAge(1000, 121000), '2m ago');
});
