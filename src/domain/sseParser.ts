export interface SseEvent {
  event: string;
  data: string;
  id?: string;
}

export interface SseJsonEvent<T = unknown> {
  kind: 'done' | 'json' | 'malformed';
  event: string;
  rawData: string;
  payload?: T;
  error?: string;
}

/**
 * Incremental WHATWG-compliant Server-Sent Events (SSE) parser supporting:
 * - LF (\n), CRLF (\r\n), and split CR/LF across network chunk boundaries
 * - Multi-line `data:` fields joined with `\n`
 * - Comment lines (`: keep-alive`) and optional `event:` / `id:` headers
 * - Final buffered event flush on EOF when upstream closes without trailing blank line
 * - Explicit malformed-JSON tracking instead of silent drops
 */
export class SseStreamParser {
  private lineBuffer = '';
  private trailingCr = false;
  private eventType = 'message';
  private eventId: string | undefined;
  private dataLines: string[] = [];
  public malformedCount = 0;

  private dispatchBufferedEvent(out: SseEvent[]): void {
    if (this.dataLines.length === 0) {
      this.eventType = 'message';
      return;
    }
    out.push({
      event: this.eventType || 'message',
      data: this.dataLines.join('\n'),
      ...(this.eventId !== undefined ? { id: this.eventId } : {}),
    });
    this.dataLines = [];
    this.eventType = 'message';
  }

  private processLine(line: string, out: SseEvent[]): void {
    if (line === '') {
      this.dispatchBufferedEvent(out);
      return;
    }
    // Comment line per SSE spec
    if (line.startsWith(':')) {
      return;
    }

    const colonIdx = line.indexOf(':');
    const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
    let value = colonIdx === -1 ? '' : line.slice(colonIdx + 1);
    if (value.startsWith(' ')) {
      value = value.slice(1);
    }

    if (field === 'data') {
      this.dataLines.push(value);
    } else if (field === 'event') {
      this.eventType = value || 'message';
    } else if (field === 'id' && !value.includes('\0')) {
      this.eventId = value;
    }
  }

  public push(chunk: string): SseEvent[] {
    const events: SseEvent[] = [];
    if (!chunk) return events;

    let text = chunk;
    if (this.trailingCr) {
      this.trailingCr = false;
      if (text.startsWith('\n')) {
        text = text.slice(1);
      }
    }

    // Normalize complete CRLF sequences; remember a bare trailing CR across chunk boundary
    if (text.endsWith('\r')) {
      this.trailingCr = true;
      text = text.slice(0, -1) + '\n';
    }
    text = text.replace(/\r\n/g, '\n').replace(/\r/g, '\n');

    this.lineBuffer += text;
    let newlineIdx = this.lineBuffer.indexOf('\n');
    while (newlineIdx !== -1) {
      const line = this.lineBuffer.slice(0, newlineIdx);
      this.lineBuffer = this.lineBuffer.slice(newlineIdx + 1);
      this.processLine(line, events);
      newlineIdx = this.lineBuffer.indexOf('\n');
    }
    return events;
  }

  public flush(): SseEvent[] {
    const events: SseEvent[] = [];
    this.trailingCr = false;
    if (this.lineBuffer.length > 0) {
      this.processLine(this.lineBuffer, events);
      this.lineBuffer = '';
    }
    this.dispatchBufferedEvent(events);
    return events;
  }

  private parseJsonEvents<T>(events: SseEvent[]): SseJsonEvent<T>[] {
    const parsed: SseJsonEvent<T>[] = [];
    for (const ev of events) {
      const trimmed = ev.data.trim();
      if (!trimmed) continue;
      if (trimmed === '[DONE]') {
        parsed.push({ kind: 'done', event: ev.event, rawData: ev.data });
        continue;
      }
      try {
        const payload = JSON.parse(trimmed) as T;
        parsed.push({ kind: 'json', event: ev.event, rawData: ev.data, payload });
      } catch (err) {
        this.malformedCount += 1;
        parsed.push({
          kind: 'malformed',
          event: ev.event,
          rawData: ev.data,
          error: err instanceof Error ? err.message : 'Invalid JSON in SSE data frame',
        });
      }
    }
    return parsed;
  }

  public pushJson<T = Record<string, unknown>>(chunk: string): SseJsonEvent<T>[] {
    return this.parseJsonEvents<T>(this.push(chunk));
  }

  public flushJson<T = Record<string, unknown>>(): SseJsonEvent<T>[] {
    return this.parseJsonEvents<T>(this.flush());
  }
}

export function createSseStreamParser(): SseStreamParser {
  return new SseStreamParser();
}
