/** Durable offline outbox for reading progress and read-state updates.
 *
 * When the reader or comic viewer cannot reach the server (subway, flight,
 * spotty mobile signal in the iOS PWA), mutations land here in `localStorage`
 * keyed by logical target (so scrolling coalesces to one latest position per
 * chapter). The outbox flushes automatically on boot, when the browser regains
 * connectivity (`online`), and when returning to the app (`visibilitychange`).
 */

import { ApiError, post } from './api';
import { toast } from './toast';

const STORAGE_KEY = 'wf.outbox.v1';
const MAX_ITEMS = 250;

export interface OutboxEntry {
  readonly key: string;
  readonly url: string;
  readonly body: Record<string, unknown>;
  readonly queuedAt: number;
}

let flushing: Promise<number> | null = null;

function readQueue(): OutboxEntry[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw === null || raw.length === 0) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is OutboxEntry =>
        item !== null &&
        typeof item === 'object' &&
        typeof (item as OutboxEntry).key === 'string' &&
        typeof (item as OutboxEntry).url === 'string' &&
        typeof (item as OutboxEntry).queuedAt === 'number',
    );
  } catch {
    return [];
  }
}

function writeQueue(items: readonly OutboxEntry[]): void {
  try {
    if (items.length === 0) {
      window.localStorage.removeItem(STORAGE_KEY);
    } else {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify(items.slice(-MAX_ITEMS)));
    }
  } catch {
    // Storage quota or private-mode restriction: ignore gracefully.
  }
}

/** True when a failure looks like an offline / unreachable server error rather
 * than a server refusal. */
export function isOfflineError(err: unknown): boolean {
  if (typeof navigator !== 'undefined' && navigator.onLine === false) return true;
  return err instanceof ApiError && (err.status === 0 || err.status === 503);
}

/** Queues (or replaces by `key`) an update to replay when online. */
export function queueOffline(key: string, url: string, body: Record<string, unknown>): void {
  const queue = readQueue().filter((entry) => entry.key !== key);
  queue.push({ key, url, body, queuedAt: Date.now() });
  writeQueue(queue);
}

/** Number of updates waiting to sync. */
export function outboxCount(): number {
  return readQueue().length;
}

/** Replays queued updates in order. Returns how many synced. */
export function flushOutbox(opts: { readonly announce?: boolean } = {}): Promise<number> {
  if (flushing !== null) return flushing;
  const run = async (): Promise<number> => {
    if (typeof navigator !== 'undefined' && navigator.onLine === false) return 0;
    const queue = readQueue().sort((a, b) => a.queuedAt - b.queuedAt);
    if (queue.length === 0) return 0;

    const remaining: OutboxEntry[] = [];
    let synced = 0;
    let stopped = false;

    for (const entry of queue) {
      if (stopped) {
        remaining.push(entry);
        continue;
      }
      try {
        await post(entry.url, entry.body);
        synced += 1;
      } catch (err) {
        if (err instanceof ApiError) {
          if (
            err.status === 0 ||
            err.status === 401 ||
            err.status === 403 ||
            err.status === 429 ||
            err.status >= 500
          ) {
            // Transient or auth-gated: keep this entry and everything after it.
            remaining.push(entry);
            stopped = true;
          }
          // Other 4xx (e.g. 404 chapter removed) will never succeed — drop it.
        } else {
          remaining.push(entry);
          stopped = true;
        }
      }
    }

    // Re-merge any entries enqueued while flushing.
    const concurrent = readQueue().filter(
      (entry) => !queue.some((sent) => sent.key === entry.key && sent.queuedAt === entry.queuedAt),
    );
    const merged = new Map<string, OutboxEntry>();
    for (const entry of [...remaining, ...concurrent]) {
      const existing = merged.get(entry.key);
      if (existing === undefined || entry.queuedAt >= existing.queuedAt) {
        merged.set(entry.key, entry);
      }
    }
    writeQueue([...merged.values()].sort((a, b) => a.queuedAt - b.queuedAt));

    if (synced > 0 && opts.announce !== false) {
      toast('ok', `Synced ${synced} offline ${synced === 1 ? 'update' : 'updates'}`, {
        timeoutMs: 4000,
        coalesce: { key: 'outbox-sync' },
      });
    }
    return synced;
  };

  flushing = run().finally(() => {
    flushing = null;
  });
  return flushing;
}

/** Wires automatic outbox flushing on startup, reconnect and foregrounding. */
export function initOutbox(): void {
  if (outboxCount() > 0 && navigator.onLine !== false) {
    window.setTimeout(() => void flushOutbox({ announce: true }), 400);
  }
  window.addEventListener('online', () => {
    void flushOutbox({ announce: true });
  });
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible' && outboxCount() > 0) {
      void flushOutbox({ announce: true });
    }
  });
}
