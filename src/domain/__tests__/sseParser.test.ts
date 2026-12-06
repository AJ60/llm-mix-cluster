import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { createSseStreamParser } from '../sseParser.ts';

describe('SseStreamParser', () => {
  it('handles LF, CRLF, split chunk boundaries, comments, and [DONE]', () => {
    const parser = createSseStreamParser();

    const first = parser.pushJson<{ choices: Array<{ delta: { content: string } }> }>(
      ': keep-alive\r\n' +
        'data: {"choices":[{"delta":{"content":"Hel'
    );
    assert.equal(first.length, 0);

    const second = parser.pushJson<{ choices: Array<{ delta: { content: string } }> }>(
      'lo"}}]}\r\n\r'
    );
    assert.equal(second.length, 1);
    assert.equal(second[0].kind, 'json');
    assert.equal(second[0].payload?.choices[0].delta.content, 'Hello');

    // Leading \n completes the split \r\n from previous chunk
    const third = parser.pushJson<{ choices: Array<{ delta: { content: string } }> }>(
      '\ndata: {"choices":[{"delta":{"content":" world"}}]}\n\ndata: [DONE]\n\n'
    );
    assert.equal(third.length, 2);
    assert.equal(third[0].kind, 'json');
    assert.equal(third[0].payload?.choices[0].delta.content, ' world');
    assert.equal(third[1].kind, 'done');
    assert.equal(parser.malformedCount, 0);
  });

  it('joins multi-line data fields and flushes final buffered frame on EOF', () => {
    const parser = createSseStreamParser();

    const rawEvents = parser.push('event: delta\ndata: {\ndata: "ok": true\ndata: }\n\n');
    assert.equal(rawEvents.length, 1);
    assert.equal(rawEvents[0].event, 'delta');
    assert.deepEqual(JSON.parse(rawEvents[0].data), { ok: true });

    // Final event without trailing newline is preserved by flushJson()
    const pending = parser.pushJson<{ tail: number }>('data: {"tail": 42}');
    assert.equal(pending.length, 0);
    const flushed = parser.flushJson<{ tail: number }>();
    assert.equal(flushed.length, 1);
    assert.equal(flushed[0].kind, 'json');
    assert.equal(flushed[0].payload?.tail, 42);
  });

  it('tracks malformed JSON chunks explicitly without crashing the stream', () => {
    const parser = createSseStreamParser();
    const events = parser.pushJson<{ ok?: boolean }>(
      'data: {not-json}\n\ndata: {"ok": true}\n\n'
    );
    assert.equal(events.length, 2);
    assert.equal(events[0].kind, 'malformed');
    assert.ok(events[0].error);
    assert.equal(events[1].kind, 'json');
    assert.equal(events[1].payload?.ok, true);
    assert.equal(parser.malformedCount, 1);
  });
});
