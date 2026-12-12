/** Styleguide demo island: the SSE client with reconnect.
 *
 * Connects to the preview server's event stream and shows the last few
 * ticks plus connection state — exercises `subscribe()` including
 * Last-Event-ID replay after a drop.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { subscribe, type SseMessage } from '../runtime/sse';
import type { IslandFactory } from '../runtime/mount';

interface SseData {
  readonly url?: string;
}

type Conn = 'connecting' | 'live' | 'down' | 'closed';

const state = signal<Conn>('connecting');
const events = signal<string[]>([]);

export const demoSseIsland: IslandFactory = (root, data) => {
  const url = (data as SseData).url ?? '/api/demo/events';
  state.value = 'connecting';
  events.value = [];
  const close = subscribe(
    url,
    {
      onOpen: () => {
        state.value = 'live';
      },
      onMessage: (msg: SseMessage) => {
        events.value = [...events.value.slice(-4), msg.data];
      },
      onDown: () => {
        state.value = 'down';
      },
    },
    { events: ['tick'] },
  );
  render(<DemoSse />, root);
  return () => {
    close();
    state.value = 'closed';
    render(null, root);
  };
};

const STATE_BADGE: Readonly<Record<Conn, string>> = {
  connecting: 'badge--info',
  live: 'badge--ok',
  down: 'badge--warn',
  closed: 'badge--neutral',
};

function DemoSse() {
  return (
    <div class="stack">
      <div class="row">
        <span class={`badge ${STATE_BADGE[state.value]}`}>{state.value === 'live' ? 'Live stream' : state.value}</span>
        <span class="faint" style="font-size:var(--text-xs)">
          auto-reconnects with Last-Event-ID
        </span>
      </div>
      <ul class="stack" style="gap:2px;font-variant-numeric:tabular-nums">
        {events.value.map((e, i) => (
          <li key={`${i}-${e}`} class="faint" style="font-size:var(--text-13)">
            <span class="kbd" style="margin-right:8px">
              evt
            </span>
            {e}
          </li>
        ))}
        {events.value.length === 0 && (
          <li class="faint" style="font-size:var(--text-13)">
            waiting for events…
          </li>
        )}
      </ul>
    </div>
  );
}
