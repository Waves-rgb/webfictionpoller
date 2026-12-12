/** The styleguide island: the SSE client with reconnect, and the delegated
 * demo actions (toasts, the optimistic confirm/fail pair) that the static
 * buttons above trigger via `data-menu-action`. Text goes through
 * `textContent` only; state is type and colour, never badges.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { run } from '../runtime/action';
import { post } from '../runtime/api';
import { toast, toastError, toastOk } from '../runtime/toast';
import { subscribe, type SseMessage } from '../runtime/sse';
import type { IslandFactory } from '../runtime/mount';

type Conn = 'connecting' | 'live' | 'down' | 'closed';

const state = signal<Conn>('connecting');
const events = signal<string[]>([]);

function fireDemo(action: string): void {
  switch (action) {
    case 'demo-toast-ok':
      toastOk('Saved — Sentinel is in your library.');
      break;
    case 'demo-toast-undo':
      toast('ok', 'Removed from the library', {
        timeoutMs: 8000,
        actions: [
          {
            label: 'Undo',
            run: () => toastOk('Restored — nothing was lost.', { timeoutMs: 3000 }),
          },
        ],
      });
      break;
    case 'demo-toast-error':
      toastError('Mark failed', {
        detail: 'webfictionpoller could not reach the server — nothing changed.',
      });
      break;
    case 'demo-optimistic-ok':
      void run({
        attempt: () => post('/api/demo/confirm', { value: 1 }),
        okToast: 'Saved — the server confirmed it',
        undo: {
          label: 'Undo',
          run: () => {
            void post('/api/demo/confirm', { value: 0 });
          },
        },
      });
      break;
    case 'demo-fail':
      void run({
        attempt: () => post('/api/demo/fail', { value: 1 }),
        rollback: () => {},
        okToast: false,
        errToast: 'Change rejected — rolled back',
      });
      break;
    default:
      break;
  }
}

export const styleguideIsland: IslandFactory = (root) => {
  const onClick = (event: MouseEvent): void => {
    const target = (event.target as Element | null)?.closest<HTMLElement>('[data-menu-action]');
    if (target === null || target === undefined) return;
    fireDemo(target.getAttribute('data-menu-action') ?? '');
  };
  document.addEventListener('click', onClick);

  const close = subscribe(
    '/api/demo/events',
    {
      onOpen: () => {
        state.value = 'live';
      },
      onMessage: (message: SseMessage) => {
        events.value = [...events.value.slice(-3), message.data];
      },
      onDown: () => {
        state.value = 'down';
      },
    },
    { events: ['tick'] },
  );

  render(<SseSample />, root);
  return () => {
    document.removeEventListener('click', onClick);
    close();
    state.value = 'closed';
    render(null, root);
  };
};

function SseSample() {
  return (
    <div class="sg-col">
      <p class="sg-label">
        {state.value === 'live' ? (
          <span class="text-blue">Live event stream</span>
        ) : (
          <span>Event stream: {state.value} — auto-reconnects with Last-Event-ID</span>
        )}
      </p>
      <ul class="sg-col text-13 text-ink-2">
        {events.value.map((e, i) => (
          <li key={`${i}-${e}`}>{e}</li>
        ))}
        {events.value.length === 0 && <li>waiting for events…</li>}
      </ul>
    </div>
  );
}
