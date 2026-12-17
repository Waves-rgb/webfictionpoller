/** The admin islands: each section of /admin takes over from its own JSON
 * slot and re-renders the same markup the server rendered (same classes,
 * same shape), so the takeover is invisible. Actions are optimistic —
 * pending, confirmed and failed states, a toast, undo where the action
 * destroys something. State lives in signals (the Inbox's pattern): a
 * refresh writes a new value and the tree re-renders in place; the island
 * root is rendered once and never wiped twice.
 *
 * The server keeps the secrets out of every payload: settings whose key
 * starts `atsu.` are names only, tokens carry a prefix, provider rows say
 * "set" or "not set". The plaintext of a newly issued token exists in this
 * file only for as long as the owner is copying it.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { csrfToken, del, get, post, put, ApiError, type ApiResult } from '../runtime/api';
import { run, describeError } from '../runtime/action';
import { toast, toastError } from '../runtime/toast';
import { subscribe } from '../runtime/sse';
import type { IslandFactory } from '../runtime/mount';

// ------------------------------------------------------------------- types

interface EngineVm {
  readonly provider: string;
  readonly label: string;
  readonly lead: string;
  readonly sources: number;
  readonly healthy: number;
  readonly failing: number;
  readonly throttled: number;
  readonly lastError: string | null;
  readonly lastOk: string | null;
}

interface SourceVm {
  readonly id: string;
  readonly work: string;
  readonly providerLabel: string;
  readonly lead: string;
  readonly state: string;
  readonly lastError: string;
  readonly lastTried: string | null;
  readonly enabled: boolean;
  readonly primary: boolean;
}

interface EnginesData {
  readonly preview: boolean;
  readonly engines: readonly EngineVm[];
  readonly attention: readonly SourceVm[];
  readonly attentionMore: number;
  readonly switchedOff: readonly SourceVm[];
  readonly switchedOffMore: number;
  readonly endpoints: {
    readonly checkAll: string;
    readonly sourceActions: string;
    readonly data: string;
    readonly events: string;
  };
}

interface JobVm {
  readonly id: string;
  readonly kindLabel: string;
  readonly target: string;
  readonly state: string;
  readonly stateLabel: string;
  readonly attempts: string;
  readonly runLabel: string;
  readonly lastError: string | null;
}

interface JobsData {
  readonly preview: boolean;
  readonly jobs: readonly JobVm[];
  readonly running: number;
  readonly waiting: number;
  readonly failed: number;
  readonly endpoints: { readonly data: string; readonly events: string; readonly actions: string };
}

interface FigureVm {
  readonly label: string;
  readonly value: string | null;
}

interface StorageData {
  readonly preview: boolean;
  readonly figures: readonly FigureVm[];
  readonly blobs: {
    readonly size: string | null;
    readonly files: string | null;
    readonly measured: string | null;
  };
  readonly events: readonly {
    readonly seq: number;
    readonly when: string;
    readonly what: string;
    readonly subject: string;
  }[];
  readonly endpoints: { readonly data: string };
}

interface SettingRow {
  readonly key: string;
  readonly value: string;
}

interface SettingsData {
  readonly preview: boolean;
  readonly rows: readonly SettingRow[];
  readonly keptKeys: readonly string[];
  readonly endpoints: { readonly put: string; readonly delete: string; readonly data: string };
}

interface UserVm {
  readonly id: string;
  readonly username: string;
  readonly created: string | null;
  readonly lastSignIn: string | null;
  readonly me: boolean;
}

interface TokenVm {
  readonly id: string;
  readonly prefix: string;
  readonly label: string;
  readonly device: string;
  readonly created: string | null;
  readonly lastUsed: string | null;
  readonly expires: string | null;
}

interface AccountsData {
  readonly preview: boolean;
  readonly users: readonly UserVm[];
  readonly tokens: readonly TokenVm[];
  readonly endpoints: {
    readonly users: string;
    readonly tokens: string;
    readonly tokenRevoke: string;
    readonly tokenRestore: string;
    readonly password: string;
    readonly data: string;
  };
}

interface ProviderVm {
  readonly id: string;
  readonly label: string;
  readonly lead: string;
  readonly known: boolean;
  readonly username: string;
  readonly cookiesSet: boolean;
  readonly passwordSet: boolean;
  readonly updated: string | null;
}

interface ProvidersData {
  readonly preview: boolean;
  readonly providers: readonly ProviderVm[];
  readonly endpoints: {
    readonly save: string;
    readonly clearPassword: string;
    readonly data: string;
  };
}

// ------------------------------------------------------------- small parts

const fmt = (n: number): string => n.toLocaleString('en-US');

function Sq({ tone }: { tone: string }) {
  return <span class={`sq ${tone}`} aria-hidden="true" />;
}

function FactSep() {
  return (
    <span class="fact__sep" aria-hidden="true">
      ·
    </span>
  );
}

function Fact({ children }: { children: preact.ComponentChildren }) {
  return <p class="fact">{children}</p>;
}

function Quiet({ hint }: { hint: string }) {
  return <p class="admin-quiet">{hint}</p>;
}

function Empty({ title, hint }: { title: string; hint: string }) {
  return (
    <div class="empty" role="status">
      <p class="empty__title">{title}</p>
      <p class="empty__hint">{hint}</p>
    </div>
  );
}

async function refetch<T>(url: string): Promise<T> {
  const result = await get<T>(url, { headers: { 'Cache-Control': 'no-cache' } });
  if (result.data === null) throw new Error('the answer carried nothing');
  return result.data;
}

function errorDetail(err: unknown): string {
  return describeError(err) ?? 'the request failed';
}

/** A mutating call whose body the action needs: errors have thrown already,
 * so `data` is the payload. */
async function unwrap<T>(request: Promise<ApiResult<T>>): Promise<T> {
  const result = await request;
  if (result.data === null) throw new Error('the answer carried nothing');
  return result.data;
}

/** A destructive confirmation, in the world's one dialog voice. */
function Confirm({
  title,
  body,
  confirmLabel,
  busy,
  onConfirm,
  onCancel,
}: {
  title: string;
  body: string;
  confirmLabel: string;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const dialog = (el: HTMLDialogElement | null): void => {
    if (el !== null && !el.open) el.showModal();
  };
  return (
    <dialog class="dialog" ref={dialog} aria-label={title}>
      <div class="dialog__header">
        <h2 class="dialog__title">{title}</h2>
      </div>
      <div class="dialog__body">{body}</div>
      <div class="dialog__footer">
        <button type="button" class="btn btn--secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </button>
        <button type="button" class="btn btn--primary" onClick={onConfirm} disabled={busy}>
          {busy ? 'Working…' : confirmLabel}
        </button>
      </div>
    </dialog>
  );
}

// ------------------------------------------------------------------ engines

export const adminEnginesIsland: IslandFactory = (root, raw) => {
  const data = signal<EnginesData>(raw as EnginesData);
  const pending = signal<ReadonlySet<string>>(new Set());
  const checkAllBusy = signal(false);

  async function refresh(): Promise<void> {
    try {
      data.value = await refetch<EnginesData>(data.value.endpoints.data);
    } catch (err) {
      toastError('The engines could not be re-read', { detail: errorDetail(err) });
    }
  }

  /** The same change to one source row, wherever the page lists it: among
   * the ones needing attention, or the ones switched off. */
  function withSource(id: string, change: (s: SourceVm) => SourceVm): void {
    data.value = {
      ...data.value,
      attention: data.value.attention.map((s) => (s.id === id ? change(s) : s)),
      switchedOff: data.value.switchedOff.map((s) => (s.id === id ? change(s) : s)),
    };
  }

  async function checkAll(): Promise<void> {
    if (checkAllBusy.value) return;
    checkAllBusy.value = true;
    await run({
      attempt: () => post<{ ok: boolean }>(data.value.endpoints.checkAll, {}),
      okToast: 'Every enabled source is queued for a check',
      errToast: 'The check could not be queued',
    });
    checkAllBusy.value = false;
    await refresh();
  }

  async function sourceAction(source: SourceVm, action: string): Promise<void> {
    if (pending.value.has(source.id)) return;
    const busyNow = new Set(pending.value);
    busyNow.add(source.id);
    pending.value = busyNow;
    // What the lists held, to put back if the change does not hold.
    const before = { attention: data.value.attention, switchedOff: data.value.switchedOff };
    // Optimistic: the row flips at once; the refetch settles it.
    if (action === 'disable' || action === 'enable') {
      withSource(source.id, (s) => ({ ...s, enabled: action === 'enable' }));
    }
    if (action === 'promote') {
      // The other copies of the same work step back.
      withSource(source.id, (s) => ({ ...s, primary: true }));
      for (const other of data.value.attention) {
        if (other.id !== source.id && other.work === source.work) {
          withSource(other.id, (s) => ({ ...s, primary: false }));
        }
      }
    }
    const path = `${data.value.endpoints.sourceActions}/${source.id}/${action}`;
    const result = await run({
      attempt: () => post<{ ok: boolean }>(path, {}),
      okToast: action === 'check-now' ? `A check of ${source.work} is queued` : false,
      errToast: false,
      rollback: () => {
        data.value = { ...data.value, attention: before.attention, switchedOff: before.switchedOff };
      },
    });
    if (!result.ok) {
      const message =
        result.error instanceof ApiError ? result.error.message : errorDetail(result.error);
      toastError(`The change did not hold for ${source.work}`, {
        detail: `${source.providerLabel}: ${message}`,
      });
    }
    const busyLeft = new Set(pending.value);
    busyLeft.delete(source.id);
    pending.value = busyLeft;
    await refresh();
  }

  function SourceRow({ source }: { source: SourceVm }) {
    const stateClass =
      source.state === 'throttled' ? 'sq--degraded' : source.enabled ? 'sq--failure' : 'sq--idle';
    const facts: preact.ComponentChildren[] = [source.providerLabel];
    if (source.lastError.length > 0) {
      facts.push(<span class="fact--error">{source.lastError}</span>);
    }
    facts.push(source.lastTried !== null ? `last tried ${source.lastTried}` : 'never tried');
    facts.push(source.primary ? 'primary' : 'fallback');
    const isBusy = pending.value.has(source.id);
    return (
      <div class="mrow" data-source-id={source.id}>
        <div class="mrow__col">
          <div class="mrow__title">
            <Sq tone={stateClass} />
            {source.work}
          </div>
          <Fact>
            {facts.map((fact, i) => (
              <span key={i}>
                {i > 0 && <FactSep />}
                {fact}
              </span>
            ))}
          </Fact>
        </div>
        <div class="mrow__actions">
          {/* A switched-off copy has nothing to check until it is on. */}
          {source.enabled && (
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              disabled={isBusy}
              onClick={() => void sourceAction(source, 'check-now')}
            >
              {isBusy ? 'Asking…' : 'Check now'}
            </button>
          )}
          {source.enabled ? (
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              disabled={isBusy}
              onClick={() => void sourceAction(source, 'disable')}
            >
              Disable
            </button>
          ) : (
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              disabled={isBusy}
              onClick={() => void sourceAction(source, 'enable')}
            >
              Enable
            </button>
          )}
          {!source.primary && (
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              disabled={isBusy}
              onClick={() => void sourceAction(source, 'promote')}
            >
              Promote
            </button>
          )}
        </div>
      </div>
    );
  }

  function Engines() {
    const d = data.value;
    return (
      <div class="roll admin-roll">
        <div class="admin-toolrow">
          <p class="admin-toolrow__hint">
            One engine per site; a source is one work's copy at one engine.
          </p>
          <button
            type="button"
            class="btn btn--primary"
            aria-busy={checkAllBusy.value ? 'true' : undefined}
            disabled={checkAllBusy.value}
            onClick={() => void checkAll()}
          >
            {checkAllBusy.value ? 'Checking…' : 'Check everything'}
          </button>
        </div>
        <div class="table-wrap">
          <table class="table" aria-label="Engine health over the enabled sources">
            <thead>
              <tr>
                <th scope="col">Engine</th>
                <th scope="col" class="num">
                  Sources
                </th>
                <th scope="col" class="num">
                  Healthy
                </th>
                <th scope="col" class="num">
                  Failing
                </th>
                <th scope="col" class="num">
                  Throttled
                </th>
                <th scope="col">Last success</th>
              </tr>
            </thead>
            <tbody>
              {d.engines.map((engine) => (
                <tr key={engine.provider} data-engine={engine.provider}>
                  <td>
                    <div class="engine">
                      <span class="sq" data-lead={engine.lead} aria-hidden="true" />
                      {engine.label}
                    </div>
                    {engine.lastError !== null && (
                      <Fact>
                        <span class="fact--error">{engine.lastError}</span>
                      </Fact>
                    )}
                  </td>
                  <td class="num">{fmt(engine.sources)}</td>
                  <td class="num">{fmt(engine.healthy)}</td>
                  <td class="num">
                    {engine.failing > 0 ? (
                      <span class="num--failing">{engine.failing}</span>
                    ) : (
                      engine.failing
                    )}
                  </td>
                  <td class="num">
                    {engine.throttled > 0 ? (
                      <span class="num--throttled">{engine.throttled}</span>
                    ) : (
                      engine.throttled
                    )}
                  </td>
                  <td>{engine.lastOk ?? '—'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <h3 class="admin-sub">Needs attention</h3>
        {d.attention.length === 0 ? (
          <Quiet hint="Nothing is failing or waiting; every enabled source answered at its last check." />
        ) : (
          <>
            {d.attentionMore > 0 && (
              <Quiet hint={`and ${fmt(d.attentionMore)} more below these, failing the same ways.`} />
            )}
            {d.attention.map((source) => (
              <SourceRow key={source.id} source={source} />
            ))}
          </>
        )}
        {/* Only when there is one: an instance with nothing switched off
            has nothing to say about it. */}
        {d.switchedOff.length > 0 && (
          <>
            <h3 class="admin-sub">Switched off</h3>
            {d.switchedOffMore > 0 && (
              <Quiet hint={`and ${fmt(d.switchedOffMore)} more, older than these.`} />
            )}
            {d.switchedOff.map((source) => (
              <SourceRow key={source.id} source={source} />
            ))}
            <Quiet hint="A switched-off copy is neither polled nor read; the chapters it already brought stay. Enable one to poll it again." />
          </>
        )}
      </div>
    );
  }

  render(<Engines />, root);
  return () => {
    render(null, root);
  };
};

// --------------------------------------------------------------------- jobs

export const adminJobsIsland: IslandFactory = (root, raw) => {
  const data = signal<JobsData>(raw as JobsData);
  let refreshTimer = 0;
  let cadence = 0;
  /** The job whose request is in flight. */
  const busyJob = signal<string | null>(null);

  async function refresh(): Promise<void> {
    try {
      data.value = await refetch<JobsData>(data.value.endpoints.data);
    } catch {
      // The next event or tick tries again; the table keeps what it has.
    }
    armCadence();
  }

  /** Refresh on a short cadence while something is running. */
  function armCadence(): void {
    if (cadence !== 0) window.clearInterval(cadence);
    cadence = 0;
    if (data.value.running > 0) {
      cadence = window.setInterval(() => void refresh(), 5_000);
    }
  }

  /** One the queue gave up on is tried again from the start; one still
   * waiting is withdrawn. A job that is running offers neither. */
  async function jobAction(job: JobVm, action: 'retry' | 'cancel'): Promise<void> {
    if (busyJob.value !== null) return;
    busyJob.value = job.id;
    const result = await run({
      attempt: () =>
        post<{ ok: boolean }>(
          `${data.value.endpoints.actions}/${encodeURIComponent(job.id)}/${action}`,
          {},
        ),
      okToast:
        action === 'retry' ? `Queued again — ${job.target}` : `Withdrawn — ${job.target}`,
      errToast: action === 'retry' ? 'The job was not queued again' : 'The job was not withdrawn',
    });
    busyJob.value = null;
    if (result.ok) await refresh();
  }

  function JobActions({ job }: { job: JobVm }) {
    if (job.state !== 'dead' && job.state !== 'queued') return <td />;
    const busy = busyJob.value === job.id;
    const retry = job.state === 'dead';
    return (
      <td>
        <div class="mrow__actions">
          <button
            type="button"
            class="btn btn--quiet btn--sm"
            data-job-action={retry ? 'retry' : 'cancel'}
            disabled={busyJob.value !== null}
            onClick={() => void jobAction(job, retry ? 'retry' : 'cancel')}
          >
            {busy ? 'Asking…' : retry ? 'Try again' : 'Withdraw'}
          </button>
        </div>
      </td>
    );
  }

  function Jobs() {
    const d = data.value;
    if (d.jobs.length === 0) {
      return (
        <div class="roll admin-roll">
          <Empty
            title="The queue is empty."
            hint="What the instance has to do — polls, downloads, imports — appears here as it happens."
          />
        </div>
      );
    }
    return (
      <div class="roll admin-roll">
        <div class="table-wrap">
          <table class="table" aria-label="The job queue">
            <thead>
              <tr>
                <th scope="col">What</th>
                <th scope="col">Kind</th>
                <th scope="col">State</th>
                <th scope="col" class="num">
                  Attempts
                </th>
                <th scope="col">Run time</th>
                <th scope="col">Here</th>
              </tr>
            </thead>
            <tbody>
              {d.jobs.map((job) => (
                <tr key={job.id} data-job-id={job.id}>
                  <td>
                    <div class="mrow__title">{job.target}</div>
                    {job.lastError !== null && (
                      <Fact>
                        <span class="fact--error">{job.lastError}</span>
                      </Fact>
                    )}
                  </td>
                  <td>{job.kindLabel}</td>
                  <td>
                    <span class="job-state">
                      <Sq
                        tone={
                          job.state === 'running'
                            ? 'sq--running'
                            : job.state === 'dead'
                              ? 'sq--failure'
                              : 'sq--idle'
                        }
                      />
                      {job.stateLabel}
                    </span>
                  </td>
                  <td class="num">{job.attempts}</td>
                  <td>{job.runLabel}</td>
                  <JobActions job={job} />
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <Quiet hint="The queue retries a failing job itself, up to what its attempts say. One it gave up on can be tried again from here, and one still waiting can be withdrawn; a job that is running is left to finish." />
      </div>
    );
  }

  render(<Jobs />, root);
  armCadence();
  const closeEvents = subscribe(
    data.value.endpoints.events,
    {
      onMessage: (message) => {
        if (
          message.event === 'job_changed' ||
          message.event === 'poll_progress' ||
          message.event === 'progress_changed'
        ) {
          window.clearTimeout(refreshTimer);
          refreshTimer = window.setTimeout(() => void refresh(), 300);
        }
      },
    },
    { events: ['job_changed', 'poll_progress', 'progress_changed'] },
  );

  return () => {
    window.clearTimeout(refreshTimer);
    if (cadence !== 0) window.clearInterval(cadence);
    closeEvents();
    render(null, root);
  };
};

// ------------------------------------------------------------------ storage

export const adminStorageIsland: IslandFactory = (root, raw) => {
  const data = signal<StorageData>(raw as StorageData);
  let timer = 0;

  const stillCounting = (d: StorageData): boolean =>
    d.figures.some((figure) => figure.value === null) || d.blobs.size === null;

  async function refresh(): Promise<void> {
    try {
      data.value = await refetch<StorageData>(data.value.endpoints.data);
    } catch {
      // keep what we have; the next tick tries again
    }
    armTimer();
  }

  /** Poll until every figure is known, then stop. */
  function armTimer(): void {
    if (timer !== 0) window.clearInterval(timer);
    timer = 0;
    if (stillCounting(data.value)) {
      timer = window.setInterval(() => void refresh(), 4_000);
    }
  }

  function Storage() {
    const d = data.value;
    return (
      <div class="roll admin-roll">
        <dl class="figures">
          {d.figures.map((figure) => (
            <div class="figures__row" key={figure.label}>
              <dt class="figures__label">{figure.label}</dt>
              <dd class="figures__value">
                {figure.value !== null ? (
                  figure.value
                ) : (
                  <>
                    <span class="masthead__pending" aria-busy="true">
                      —
                    </span>
                    <span class="figures__note"> still counting</span>
                  </>
                )}
              </dd>
            </div>
          ))}
          <div class="figures__row">
            <dt class="figures__label">Blobs on disk</dt>
            <dd class="figures__value">
              {d.blobs.size !== null ? (
                <>
                  {d.blobs.size}
                  {d.blobs.files !== null && (
                    <span class="figures__note"> in {d.blobs.files} files</span>
                  )}
                </>
              ) : (
                <>
                  <span class="masthead__pending" aria-busy="true">
                    —
                  </span>
                  <span class="figures__note"> measuring</span>
                </>
              )}
            </dd>
          </div>
        </dl>
        <h3 class="admin-sub">Recent activity</h3>
        {d.events.length === 0 ? (
          <Quiet hint="Nothing has happened in the window the instance keeps." />
        ) : (
          d.events.map((event) => (
            <div class="mrow mrow--event" key={event.seq}>
              <div class="mrow__col">
                <div class="mrow__title">{event.what}</div>
                <Fact>
                  <span>{event.subject}</span>
                  <FactSep />
                  <span>{event.when}</span>
                </Fact>
              </div>
            </div>
          ))
        )}
      </div>
    );
  }

  render(<Storage />, root);
  armTimer();
  return () => {
    if (timer !== 0) window.clearInterval(timer);
    render(null, root);
  };
};

// ----------------------------------------------------------------- settings

export const adminSettingsIsland: IslandFactory = (root, raw) => {
  const data = signal<SettingsData>(raw as SettingsData);
  const editing = signal<string | null>(null);
  const addBusy = signal(false);

  async function refresh(): Promise<void> {
    try {
      data.value = await refetch<SettingsData>(data.value.endpoints.data);
    } catch (err) {
      toastError('The settings could not be re-read', { detail: errorDetail(err) });
    }
  }

  async function saveEdit(key: string): Promise<void> {
    const input = document.querySelector<HTMLInputElement>(`[data-editing="${CSS.escape(key)}"]`);
    const value = input?.value ?? '';
    const result = await run({
      attempt: () => put<{ ok: boolean }>(data.value.endpoints.put, { key, value }),
      okToast: `Saved ${key}`,
      errToast: `${key} was not saved`,
    });
    if (result.ok) {
      editing.value = null;
      await refresh();
    }
  }

  async function addRow(): Promise<void> {
    const keyEl = document.getElementById('setting-add-key') as HTMLInputElement | null;
    const valueEl = document.getElementById('setting-add-value') as HTMLInputElement | null;
    const key = keyEl?.value.trim() ?? '';
    const value = valueEl?.value ?? '';
    if (key.length === 0) {
      toastError('A setting needs a key', {
        detail: 'The key is what the engines and the sync read.',
      });
      return;
    }
    if (key.startsWith('atsu.')) {
      toastError('atsu.moe keys belong to the Sync page', {
        detail: 'Set them there; this page never writes them.',
      });
      return;
    }
    addBusy.value = true;
    const result = await run({
      attempt: () => put<{ ok: boolean }>(data.value.endpoints.put, { key, value }),
      okToast: `Added ${key}`,
      errToast: `${key} was not added`,
    });
    addBusy.value = false;
    if (result.ok && keyEl !== null && valueEl !== null) {
      keyEl.value = '';
      valueEl.value = '';
      await refresh();
    }
  }

  async function remove(row: SettingRow): Promise<void> {
    const result = await run({
      attempt: () => del<{ ok: boolean }>(`${data.value.endpoints.delete}/${encodeURIComponent(row.key)}`),
      okToast: false,
      errToast: false,
    });
    if (!result.ok) {
      toastError(`${row.key} was not deleted`, { detail: errorDetail(result.error) });
      return;
    }
    data.value = { ...data.value, rows: data.value.rows.filter((r) => r.key !== row.key) };
    toast('ok', `Deleted ${row.key}`, {
      timeoutMs: 8000,
      actions: [
        {
          label: 'Undo',
          run: () => {
            void put<{ ok: boolean }>(data.value.endpoints.put, { key: row.key, value: row.value }).then(
              () => {
                toast('info', `Restored ${row.key}`, { timeoutMs: 3000 });
                void refresh();
              },
              (err: unknown) =>
                toastError(`${row.key} could not be restored`, { detail: errorDetail(err) }),
            );
          },
        },
      ],
    });
  }

  function Settings() {
    const d = data.value;
    return (
      <div class="roll admin-roll">
        <p class="admin-quiet admin-quiet--lead">
          Everything the settings table holds. The atsu.moe keys are the Sync page's; their names
          are listed below, their values are never shown here.
        </p>
        {d.rows.length === 0 ? (
          <Empty
            title="No settings are set."
            hint="Add a row below; the engines and the sync read this table."
          />
        ) : (
          d.rows.map((row) => (
            <div class="setting-row" key={row.key} data-setting-key={row.key}>
              <code class="setting-key">{row.key}</code>
              {editing.value === row.key ? (
                <input
                  class="input setting-edit"
                  type="text"
                  autocomplete="off"
                  aria-label={`New value for ${row.key}`}
                  defaultValue={row.value}
                  data-editing={row.key}
                />
              ) : (
                <span class="setting-value">{row.value}</span>
              )}
              <div class="setting-actions">
                {editing.value === row.key ? (
                  <>
                    <button
                      type="button"
                      class="btn btn--secondary btn--sm"
                      onClick={() => void saveEdit(row.key)}
                    >
                      Save
                    </button>
                    <button
                      type="button"
                      class="btn btn--quiet btn--sm"
                      onClick={() => {
                        editing.value = null;
                      }}
                    >
                      Cancel
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      class="btn btn--quiet btn--sm"
                      onClick={() => {
                        editing.value = row.key;
                      }}
                    >
                      Edit
                    </button>
                    <button
                      type="button"
                      class="btn btn--danger btn--sm"
                      onClick={() => void remove(row)}
                    >
                      Delete
                    </button>
                  </>
                )}
              </div>
            </div>
          ))
        )}
        <div class="setting-add">
          <input
            class="input"
            id="setting-add-key"
            type="text"
            placeholder="key"
            autocomplete="off"
            aria-label="Key of the new setting"
          />
          <input
            class="input"
            id="setting-add-value"
            type="text"
            placeholder="value"
            autocomplete="off"
            aria-label="Value of the new setting"
          />
          <button
            type="button"
            class="btn btn--secondary"
            aria-busy={addBusy.value ? 'true' : undefined}
            disabled={addBusy.value}
            onClick={() => void addRow()}
          >
            {addBusy.value ? 'Adding…' : 'Add a row'}
          </button>
        </div>
        {d.keptKeys.length > 0 && (
          <p class="admin-quiet">
            Kept on the Sync page:{' '}
            {d.keptKeys.map((key, i) => (
              <span key={key}>
                {i > 0 && ', '}
                <code class="setting-key">{key}</code>
                {key === 'atsu.client_secret' || key === 'atsu.session_cookie' ? ' (sealed)' : ''}
              </span>
            ))}
          </p>
        )}
      </div>
    );
  }

  render(<Settings />, root);
  return () => {
    render(null, root);
  };
};

// ------------------------------------------------- accounts and API tokens

/** A suggestion the password field starts with: readable groups, no
 * dictionary words, generated here and never sent anywhere but the form. */
function suggestPassword(): string {
  const alphabet = 'abcdefghjkmnpqrstuvwxyzABCDEFGHJKMNPQRSTUVWXYZ23456789';
  const bytes = new Uint8Array(18);
  crypto.getRandomValues(bytes);
  const chars = [...bytes].map((b) => alphabet[b % alphabet.length]);
  return [
    chars.slice(0, 6).join(''),
    chars.slice(6, 12).join(''),
    chars.slice(12, 18).join(''),
  ].join('-');
}

export const adminAccountsIsland: IslandFactory = (root, raw) => {
  const data = signal<AccountsData>(raw as AccountsData);
  /** The token whose plaintext is on screen (exactly one at a time). */
  const issued = signal<{ id: number; token: string } | null>(null);
  const confirming = signal<TokenVm | null>(null);
  const busyRevoke = signal(false);
  const busyPassword = signal(false);

  async function refresh(): Promise<void> {
    try {
      data.value = await refetch<AccountsData>(data.value.endpoints.data);
    } catch (err) {
      toastError('The accounts could not be re-read', { detail: errorDetail(err) });
    }
  }

  async function createUser(): Promise<void> {
    const nameEl = document.getElementById('user-add-name') as HTMLInputElement | null;
    const passwordEl = document.getElementById('user-add-password') as HTMLInputElement | null;
    const name = nameEl?.value.trim() ?? '';
    const password = passwordEl?.value ?? '';
    if (name.length === 0 || password.length < 8) {
      toastError('The account needs a name and a password of at least 8 characters', {});
      return;
    }
    const result = await run({
      attempt: () =>
        post<{ user: { username: string } }>(data.value.endpoints.users, {
          username: name,
          password,
        }),
      okToast: `Created the account ${name}`,
      errToast: `${name} was not created`,
    });
    if (result.ok && nameEl !== null && passwordEl !== null) {
      nameEl.value = '';
      passwordEl.value = suggestPassword();
      await refresh();
    }
  }

  async function issueToken(): Promise<void> {
    const labelEl = document.getElementById('token-issue-label') as HTMLInputElement | null;
    const deviceEl = document.getElementById('token-issue-device') as HTMLInputElement | null;
    const label = labelEl?.value ?? '';
    const device = deviceEl?.value ?? '';
    const result = await run({
      attempt: () =>
        unwrap(post<{ id: number; token: string }>(data.value.endpoints.tokens, { label, device_id: device })),
      okToast: false,
      errToast: 'The token was not issued',
    });
    if (result.ok && result.value !== undefined) {
      issued.value = { id: result.value.id, token: result.value.token };
      if (labelEl !== null) labelEl.value = '';
      if (deviceEl !== null) deviceEl.value = '';
      await refresh();
    }
  }

  /** Takes a revocation back: the row was kept, so the token whoever still
   * holds it works again. */
  async function restore(token: TokenVm): Promise<void> {
    await unwrap(
      post<{ ok: boolean }>(
        `${data.value.endpoints.tokenRestore}/${encodeURIComponent(token.id)}`,
        {},
      ),
    );
    await refresh();
  }

  async function revoke(token: TokenVm): Promise<void> {
    busyRevoke.value = true;
    const named = token.label.length > 0 ? token.label : token.prefix;
    const result = await run({
      attempt: () => del<{ ok: boolean }>(`${data.value.endpoints.tokenRevoke}/${encodeURIComponent(token.id)}`),
      okToast: `Revoked ${named}`,
      errToast: 'The token was not revoked',
      // A revocation by mistake is the one here that can be taken back.
      undo: { run: () => restore(token) },
    });
    busyRevoke.value = false;
    confirming.value = null;
    if (result.ok) await refresh();
  }

  /** The signed-in account's own password, with the current one asked for.
   * The fields are emptied whichever way it goes: a typed password is not
   * left on screen. */
  async function changePassword(): Promise<void> {
    if (busyPassword.value) return;
    const currentEl = document.getElementById('password-current') as HTMLInputElement | null;
    const newEl = document.getElementById('password-new') as HTMLInputElement | null;
    const current = currentEl?.value ?? '';
    const next = newEl?.value ?? '';
    if (currentEl !== null) currentEl.value = '';
    if (newEl !== null) newEl.value = '';
    if (current.length === 0 || next.length < 8) {
      toastError('The current password, and a new one of at least 8 characters', {});
      return;
    }
    busyPassword.value = true;
    const result = await run({
      attempt: () =>
        unwrap(
          post<{ sessions_ended: number }>(data.value.endpoints.password, {
            current_password: current,
            new_password: next,
          }),
        ),
      okToast: false,
      errToast: 'The password was not changed',
    });
    busyPassword.value = false;
    if (!result.ok || result.value === undefined) return;
    const ended = result.value.sessions_ended;
    toast('ok', 'Password changed', {
      detail:
        ended === 0
          ? undefined
          : `${ended} other ${ended === 1 ? 'session was' : 'sessions were'} signed out.`,
      timeoutMs: 6000,
    });
  }

  function Accounts() {
    const d = data.value;
    const shown = issued.value;
    const pending = confirming.value;
    return (
      <div class="roll admin-roll">
        <h3 class="admin-sub">Accounts</h3>
        {d.users.map((user) => (
          <div class="mrow" key={user.id} data-user-id={user.id}>
            <div class="mrow__col">
              <div class="mrow__title">
                {user.username}
                {user.me && <span class="grp-h__aside"> — you</span>}
              </div>
              <Fact>
                {user.created !== null && <span>signed up {user.created}</span>}
                {user.lastSignIn !== null && (
                  <>
                    <FactSep />
                    <span>last signed in {user.lastSignIn}</span>
                  </>
                )}
              </Fact>
            </div>
          </div>
        ))}
        <div class="setting-add">
          <input
            class="input"
            id="user-add-name"
            type="text"
            placeholder="name"
            autocomplete="off"
            autocapitalize="none"
            spellcheck={false}
            aria-label="Name of the new account"
          />
          <input
            class="input"
            id="user-add-password"
            type="text"
            placeholder="password"
            autocomplete="off"
            aria-label="Initial password of the new account"
          />
          <button type="button" class="btn btn--secondary" onClick={() => void createUser()}>
            Create the account
          </button>
        </div>
        <Quiet hint="Another account's password is changed from the command line: webfictionpoller user set-password <name>" />
        <h3 class="admin-sub">Your password</h3>
        <div class="setting-add">
          <input
            class="input"
            id="password-current"
            type="password"
            placeholder="current password"
            autocomplete="current-password"
            aria-label="Your current password"
          />
          <input
            class="input"
            id="password-new"
            type="password"
            placeholder="new password, 8 characters or more"
            autocomplete="new-password"
            aria-label="The new password"
          />
          <button
            type="button"
            class="btn btn--secondary"
            disabled={busyPassword.value}
            onClick={() => void changePassword()}
          >
            {busyPassword.value ? 'Changing…' : 'Change the password'}
          </button>
        </div>
        <p class="admin-quiet">
          Changing it signs out every other browser and reader signed in as you: a password is
          changed when something else may have it.
        </p>
        <h3 class="admin-sub">API tokens</h3>
        <p class="admin-quiet admin-quiet--lead">
          A token is a password for a reader or a script. Its plaintext is shown once, when it is
          issued; afterwards only its prefix is kept. One revoked by mistake can be restored for a
          moment afterwards, where it was revoked.
        </p>
        {d.tokens.length === 0 ? (
          <Quiet hint="No token is active." />
        ) : (
          d.tokens.map((token) => (
            <div class="mrow" key={token.id} data-token-id={token.id}>
              <div class="mrow__col">
                <div class="mrow__title">{token.label.length > 0 ? token.label : 'Token'}</div>
                <Fact>
                  {token.device.length > 0 && (
                    <>
                      <span>{token.device}</span>
                      <FactSep />
                    </>
                  )}
                  <span>
                    starts <code class="setting-key">{token.prefix}</code>
                  </span>
                  {token.created !== null && (
                    <>
                      <FactSep />
                      <span>issued {token.created}</span>
                    </>
                  )}
                  {token.lastUsed !== null && (
                    <>
                      <FactSep />
                      <span>last used {token.lastUsed}</span>
                    </>
                  )}
                  {token.expires !== null && (
                    <>
                      <FactSep />
                      <span>expires {token.expires}</span>
                    </>
                  )}
                </Fact>
              </div>
              <div class="mrow__actions">
                <button
                  type="button"
                  class="btn btn--danger btn--sm"
                  onClick={() => {
                    confirming.value = token;
                  }}
                >
                  Revoke
                </button>
              </div>
            </div>
          ))
        )}
        <div class="setting-add">
          <input
            class="input"
            id="token-issue-label"
            type="text"
            placeholder="label"
            autocomplete="off"
            aria-label="Label of the new token"
          />
          <input
            class="input"
            id="token-issue-device"
            type="text"
            placeholder="device"
            autocomplete="off"
            aria-label="Device the new token is for"
          />
          <button type="button" class="btn btn--secondary" onClick={() => void issueToken()}>
            Issue a token
          </button>
        </div>
        <div data-token-reveal aria-live="polite">
          {shown !== null && (
            <div class="token-slip">
              <div class="token-slip__label">The new token</div>
              <div class="token-slip__warning">
                Copy it now — it is never shown again, by this page or any other.
              </div>
              <div class="token-slip__row">
                <code class="token-slip__token">{shown.token}</code>
                <button
                  type="button"
                  class="btn btn--secondary btn--sm"
                  onClick={() => void navigator.clipboard.writeText(shown.token)}
                >
                  Copy
                </button>
                <button
                  type="button"
                  class="btn btn--quiet btn--sm"
                  onClick={() => {
                    issued.value = null;
                  }}
                >
                  Done
                </button>
              </div>
            </div>
          )}
        </div>
        {pending !== null && (
          <Confirm
            title={`Revoke the token “${pending.label.length > 0 ? pending.label : pending.prefix}”?`}
            body="The reader or script using it stops working at once. For a moment afterwards the notice below can bring it back."
            confirmLabel="Revoke"
            busy={busyRevoke.value}
            onConfirm={() => void revoke(pending)}
            onCancel={() => {
              confirming.value = null;
            }}
          />
        )}
      </div>
    );
  }

  render(<Accounts />, root);
  // The password field starts with a generated suggestion.
  const password = document.getElementById('user-add-password') as HTMLInputElement | null;
  if (password !== null && password.value.length === 0) password.value = suggestPassword();
  return () => {
    render(null, root);
  };
};

// ---------------------------------------------------------------- providers

export const adminProvidersIsland: IslandFactory = (root, raw) => {
  const data = signal<ProvidersData>(raw as ProvidersData);
  const openForm = signal<string | null>(null);
  const confirming = signal<ProviderVm | null>(null);
  const busyClear = signal(false);

  async function refresh(): Promise<void> {
    try {
      data.value = await refetch<ProvidersData>(data.value.endpoints.data);
    } catch (err) {
      toastError('The providers could not be re-read', { detail: errorDetail(err) });
    }
  }

  async function save(provider: ProviderVm): Promise<void> {
    const read = (suffix: string): string =>
      (document.getElementById(`${provider.id}-${suffix}`) as HTMLTextAreaElement | HTMLInputElement | null)
        ?.value ?? '';
    const cookies = read('cookies').trim();
    const username = read('username').trim();
    const password = read('password');
    const body: Record<string, string> = {};
    if (cookies.length > 0) body['cookies'] = cookies;
    if (username !== provider.username) body['username'] = username;
    if (password.length > 0) body['password'] = password;
    if (Object.keys(body).length === 0) {
      openForm.value = null;
      return;
    }
    const result = await run({
      attempt: () =>
        post<{ ok: boolean }>(`${data.value.endpoints.save}/${encodeURIComponent(provider.id)}`, body),
      okToast: `Saved the credentials of ${provider.label}`,
      errToast: `${provider.label} was not saved`,
    });
    if (result.ok) {
      const passwordInput = document.getElementById(`${provider.id}-password`) as HTMLInputElement | null;
      if (passwordInput !== null) passwordInput.value = '';
      const cookiesInput = document.getElementById(`${provider.id}-cookies`) as HTMLTextAreaElement | null;
      if (cookiesInput !== null) cookiesInput.value = '';
      openForm.value = null;
      await refresh();
    }
  }

  async function clearPassword(provider: ProviderVm): Promise<void> {
    busyClear.value = true;
    const result = await run({
      attempt: () =>
        post<{ ok: boolean }>(
          `${data.value.endpoints.clearPassword}/${encodeURIComponent(provider.id)}/clear-password`,
          {},
        ),
      okToast: `Cleared the password of ${provider.label}`,
      errToast: 'The password was not cleared',
    });
    busyClear.value = false;
    confirming.value = null;
    if (result.ok) await refresh();
  }

  function ProviderRow({ provider }: { provider: ProviderVm }) {
    const open = openForm.value === provider.id;
    const facts: string[] = [];
    if (provider.username.length > 0) facts.push(`username ${provider.username}`);
    facts.push(provider.cookiesSet ? 'cookies set' : 'cookies not set');
    facts.push(provider.passwordSet ? 'password set' : 'password not set');
    if (provider.updated !== null) facts.push(`changed ${provider.updated}`);
    return (
      <div class="mrow mrow--provider" data-provider-id={provider.id}>
        <div class="mrow__col">
          <div class="mrow__title">
            <span class="sq" data-lead={provider.lead} aria-hidden="true" />
            {provider.label}
            {!provider.known && <span class="grp-h__aside"> — engine not loaded</span>}
          </div>
          <Fact>
            {facts.map((fact, i) => (
              <span key={i}>
                {i > 0 && <FactSep />}
                {fact}
              </span>
            ))}
          </Fact>
        </div>
        <div class="mrow__actions">
          <button
            type="button"
            class="btn btn--quiet btn--sm"
            onClick={() => {
              openForm.value = open ? null : provider.id;
            }}
          >
            {open ? 'Close' : 'Edit'}
          </button>
          {provider.passwordSet && (
            <button
              type="button"
              class="btn btn--danger btn--sm"
              onClick={() => {
                confirming.value = provider;
              }}
            >
              Clear password
            </button>
          )}
        </div>
        {open && (
          <div class="provider-form" data-provider-form={provider.id}>
            <label class="provider-form__label" for={`${provider.id}-cookies`}>
              Cookie header (stored as written, never shown)
            </label>
            <textarea
              class="input provider-form__cookies"
              id={`${provider.id}-cookies`}
              rows={3}
              autocomplete="off"
              spellcheck={false}
              placeholder="paste the cookie header; leave blank to keep what is stored"
            />
            <label class="provider-form__label" for={`${provider.id}-username`}>
              Username (shown here)
            </label>
            <input
              class="input"
              id={`${provider.id}-username`}
              type="text"
              autocomplete="off"
              value={provider.username}
            />
            <label class="provider-form__label" for={`${provider.id}-password`}>
              Password (sealed before it is stored; leave blank to keep)
            </label>
            <input
              class="input"
              id={`${provider.id}-password`}
              type="password"
              autocomplete="new-password"
            />
            <div class="provider-form__actions">
              <button
                type="button"
                class="btn btn--secondary btn--sm"
                onClick={() => void save(provider)}
              >
                Save
              </button>
              <button
                type="button"
                class="btn btn--quiet btn--sm"
                onClick={() => {
                  openForm.value = null;
                }}
              >
                Cancel
              </button>
            </div>
          </div>
        )}
      </div>
    );
  }

  function Providers() {
    const d = data.value;
    const pending = confirming.value;
    return (
      <div class="roll admin-roll">
        <p class="admin-quiet admin-quiet--lead">
          Cookies are the header an engine sends to its site; they are stored as written and are
          never shown again. A password is sealed before it is stored and cannot be read back —
          only replaced or cleared.
        </p>
        {d.providers.map((provider) => (
          <ProviderRow key={provider.id} provider={provider} />
        ))}
        {pending !== null && (
          <Confirm
            title={`Clear the password of ${pending.label}?`}
            body="The engine will sign in without it. Cookies and the username stay as they are."
            confirmLabel="Clear the password"
            busy={busyClear.value}
            onConfirm={() => void clearPassword(pending)}
            onCancel={() => {
              confirming.value = null;
            }}
          />
        )}
      </div>
    );
  }

  render(<Providers />, root);
  return () => {
    render(null, root);
  };
};

// -------------------------------------------------------------- interchange

export const adminInterchangeIsland: IslandFactory = (root, raw) => {
  const preview = ((raw ?? {}) as { preview?: boolean }).preview === true;
  const busy = signal(false);

  async function importFile(kind: string): Promise<void> {
    const input = document.querySelector<HTMLInputElement>(
      `[data-import-kind="${CSS.escape(kind)}"]`,
    );
    const file = input?.files?.[0];
    if (input === null || file === undefined) {
      toastError('Choose a file first', {});
      return;
    }
    const path = preview ? `/api/demo/import/${kind}` : `/api/v2/import/${kind}`;
    busy.value = true;
    try {
      const text = await file.text();
      const response = await fetch(path, {
        method: 'POST',
        headers: { 'Content-Type': 'application/octet-stream', 'X-CSRF-Token': csrfToken() },
        body: text,
      });
      if (!response.ok) {
        let detail = `the server answered ${response.status}`;
        try {
          const parsed: unknown = await response.json();
          if (parsed && typeof parsed === 'object' && 'error' in parsed) {
            const err = parsed as { error?: { message?: string } };
            if (typeof err.error?.message === 'string') detail = err.error.message;
          }
        } catch {
          // keep the status words
        }
        toastError(`The ${kind} import failed`, { detail });
      } else {
        const parsed = (await response.json()) as { summary?: Record<string, unknown> };
        const summary = parsed.summary ?? {};
        const imported = Number(summary['imported'] ?? 0);
        const duplicates = Number(summary['duplicates'] ?? 0);
        if (Number.isFinite(imported) && Number.isFinite(duplicates)) {
          toast('ok', `Imported ${imported}, ${duplicates} already followed`, { detail: file.name });
        } else {
          toast('ok', `The ${kind} import finished`, { detail: file.name });
        }
        input.value = '';
      }
    } catch (cause) {
      toastError(`The ${kind} import could not run`, {
        detail: cause instanceof Error ? cause.message : 'the file could not be read',
      });
    }
    busy.value = false;
  }

  function Interchange() {
    const importPath = (kind: string): string =>
      preview ? `/api/demo/import/${kind}` : `/api/v2/import/${kind}`;
    return (
      <div class="roll admin-roll">
        <div class="interchange">
          <div class="interchange__block">
            <h3 class="admin-sub">Take out</h3>
            <p class="interchange__fact">
              <a class="link" href={preview ? '#' : '/api/v2/export/opml'} download>
                Download the OPML
              </a>{' '}
              — every work as outlines any reader can take.
            </p>
            <p class="interchange__fact">
              <a class="link" href={preview ? '#' : '/api/v2/export/backup'} download>
                Download the backup
              </a>{' '}
              — works, chapters, reading state and settings as JSON. Provider secrets are never in
              it.
            </p>
          </div>
          <div class="interchange__block">
            <h3 class="admin-sub">Take in</h3>
            <p class="interchange__fact">
              An OPML import reads each outline and queues a tracking job for the works you do not
              have yet; what you already follow is counted, not duplicated.
            </p>
            <div class="upload-row">
              <input
                class="input"
                type="file"
                accept=".opml,.xml,text/xml"
                data-import-kind="opml"
                aria-label="OPML file to import"
              />
              <button
                type="button"
                class="btn btn--secondary"
                disabled={busy.value}
                onClick={() => void importFile('opml')}
              >
                {busy.value ? 'Importing…' : 'Import the OPML'}
              </button>
            </div>
            <p class="interchange__fact">
              A backup import updates the works you already have (their rating and reading status,
              by their primary source) and inserts the unknown ones with their chapters and read
              state. It adds; it does not delete.
            </p>
            <div class="upload-row">
              <input
                class="input"
                type="file"
                accept=".json,application/json"
                data-import-kind="backup"
                aria-label="Backup file to import"
              />
              <button
                type="button"
                class="btn btn--secondary"
                disabled={busy.value}
                onClick={() => void importFile('backup')}
              >
                {busy.value ? 'Importing…' : 'Import the backup'}
              </button>
            </div>
          </div>
        </div>
        <Quiet hint="The legacy app's database is imported by a command, not here: webfictionpoller import — run it where that database lives." />
      </div>
    );
  }

  render(<Interchange />, root);
  return () => {
    render(null, root);
  };
};
