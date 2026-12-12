/** Server-sent-events client with automatic reconnect and `Last-Event-ID`.
 *
 * `EventSource` reconnects on its own, but only within the same connection
 * object; once we give up (or the page resumed from sleep), a fresh
 * `EventSource` would restart the stream at zero. We therefore manage the
 * lifecycle ourselves: on every error we close, back off, and reconnect with
 * the last seen id carried as a query parameter so the server can replay.
 */

export interface SseMessage {
  readonly id: string;
  readonly event: string;
  readonly data: string;
}

export interface SseHandlers {
  onOpen?: () => void;
  onMessage: (msg: SseMessage) => void;
  /** Connection dropped; will reconnect automatically. */
  onDown?: () => void;
}

export interface SseOptions {
  /** Named event types to listen for in addition to `message`. */
  events?: readonly string[];
  /** Query parameter name for the replay id (default `last_event_id`). */
  replayParam?: string;
}

const MAX_BACKOFF_MS = 8000;
const BASE_BACKOFF_MS = 400;

export function subscribe(url: string, handlers: SseHandlers, opts: SseOptions = {}): () => void {
  let source: EventSource | null = null;
  let closed = false;
  let attempt = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastId = '';

  const connect = (): void => {
    if (closed) return;
    const replayParam = opts.replayParam ?? 'last_event_id';
    const target = lastId.length > 0 ? appendParam(url, replayParam, lastId) : url;
    source = new EventSource(target);

    source.onopen = () => {
      attempt = 0;
      handlers.onOpen?.();
    };

    const deliver = (ev: MessageEvent<string>): void => {
      if (ev.lastEventId.length > 0) lastId = ev.lastEventId;
      handlers.onMessage({ id: ev.lastEventId, event: ev.type, data: ev.data });
    };

    source.onmessage = deliver;
    for (const name of opts.events ?? []) {
      source.addEventListener(name, deliver as EventListener);
    }

    source.onerror = () => {
      source?.close();
      source = null;
      if (closed) return;
      handlers.onDown?.();
      const backoff = Math.min(MAX_BACKOFF_MS, BASE_BACKOFF_MS * 2 ** attempt);
      attempt += 1;
      timer = setTimeout(connect, backoff + Math.random() * 150);
    };
  };

  connect();

  return () => {
    closed = true;
    if (timer !== undefined) clearTimeout(timer);
    source?.close();
    source = null;
  };
}

function appendParam(url: string, key: string, value: string): string {
  const sep = url.includes('?') ? '&' : '?';
  return `${url}${sep}${encodeURIComponent(key)}=${encodeURIComponent(value)}`;
}
