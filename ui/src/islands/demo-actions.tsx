/** Styleguide demo island: the optimistic action lifecycle.
 *
 * "Save" goes to the always-confirming preview endpoint; "Save (failing)"
 * goes to a 500 endpoint so the pending → rollback → error-toast path is
 * visible; every success toast carries Undo.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { run } from '../runtime/action';
import { post } from '../runtime/api';
import { Icon } from '../runtime/icons';
import type { IslandFactory } from '../runtime/mount';

interface DemoData {
  readonly start?: number;
}

type Phase = 'idle' | 'pending' | 'failed';

const count = signal(0);
const phase = signal<Phase>('idle');
let inFlight = false;

function save(delta: number, fail: boolean): void {
  if (inFlight) return;
  inFlight = true;
  const before = count.value;
  count.value = before + delta; // optimistic
  phase.value = 'pending';
  void run({
    attempt: () => post<{ value: number }>(fail ? '/api/demo/fail' : '/api/demo/confirm', { value: before + delta }),
    rollback: () => {
      count.value = before;
      phase.value = 'failed';
    },
    okToast: `Saved ${delta > 0 ? '+' : ''}${delta}`,
    errToast: 'Change rejected — rolled back',
    undo: {
      label: 'Undo',
      run: async () => {
        const now = count.value;
        count.value = now - delta;
        await post('/api/demo/confirm', { value: now - delta });
      },
    },
  }).then((result) => {
    inFlight = false;
    if (result.ok) phase.value = 'idle';
  });
}

function reset(): void {
  count.value = 0;
  phase.value = 'idle';
  void post('/api/demo/confirm', { value: 0 });
}

export const demoActionsIsland: IslandFactory = (root, data) => {
  const start = (data as DemoData).start;
  count.value = typeof start === 'number' ? start : 0;
  phase.value = 'idle';
  render(<DemoActions />, root);
  return () => render(null, root);
};

function DemoActions() {
  const busy = phase.value === 'pending';
  return (
    <div class="stack">
      <div class="row">
        <span class="stat__value" style="margin:0">
          {count.value}
        </span>
        {phase.value === 'pending' && <span class="badge badge--info">Saving…</span>}
        {phase.value === 'failed' && <span class="badge badge--danger">Failed — rolled back</span>}
        {phase.value === 'idle' && <span class="badge badge--neutral">In sync</span>}
      </div>
      <div class="row row--wrap">
        <button type="button" class="btn btn--secondary btn--sm" disabled={busy} onClick={() => save(-1, false)}>
          <Icon name="minus" /> −1
        </button>
        <button type="button" class="btn btn--primary btn--sm" disabled={busy} onClick={() => save(1, false)}>
          {busy ? <Icon name="loader-circle" spin /> : <Icon name="check" />} Save +1
        </button>
        <button type="button" class="btn btn--danger btn--sm" disabled={busy} data-tip="Server returns 500 to demo rollback" onClick={() => save(1, true)}>
          {busy ? <Icon name="loader-circle" spin /> : <Icon name="circle-x" />} Save +1 (failing)
        </button>
        <button type="button" class="btn btn--ghost btn--sm" disabled={busy} onClick={() => reset()}>
          Reset
        </button>
      </div>
    </div>
  );
}
