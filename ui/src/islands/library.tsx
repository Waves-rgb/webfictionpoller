/** The Library island: it owns the shelf after mount — the filters
 * reflected into the URL without a reload, "Show more" appending the next
 * keyset page in place, and the paste-a-URL add flow with live stages
 * (resolving, fetching chapters, done with the real count) and a failure
 * that says what went wrong with a Retry. Its rendering matches the
 * server's markup: same classes, same shape, so taking over is invisible.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { get, post, ApiError } from '../runtime/api';
import { run } from '../runtime/action';
import { toast, toastError } from '../runtime/toast';
import { subscribe } from '../runtime/sse';
import type { IslandFactory } from '../runtime/mount';

interface StatusCount {
  key: string;
  works: number;
}

interface TotalsData {
  works: number;
  unread: number;
  read: number;
  byStatus: StatusCount[];
}

interface ProviderData {
  key: string;
  label: string;
}

interface RowData {
  id: string;
  title: string;
  lead: string;
  source: string;
  status: string;
  statusLabel: string;
  facts: string[];
  hiatusAt: number | null;
  leadAt: number | null;
  minorAt: number | null;
  plate: string;
  plateSolid: boolean;
  readerHref: string;
  workHref: string;
  sourceHref: string;
  unread: boolean;
  pinned: boolean;
  resumePct: number | null;
  rating: number;
  unreadCount: number;
  chapterCount: number;
  updatedAt: number;
}

interface Endpoints {
  more: string;
  add: string;
  addFallback: string;
  job: string;
  events: string;
  chapters: string;
  works: string;
}

interface AddedData {
  state: string;
  text: string;
  href: string | null;
}

interface LibraryData {
  preview: boolean;
  totals: TotalsData;
  providers: ProviderData[];
  rows: RowData[];
  cursor: string | null;
  hasMore: boolean;
  searched: string | null;
  dropped: number;
  added: AddedData | null;
  endpoints: Endpoints;
}

interface Filters {
  q: string;
  status: string;
  kind: string;
  source: string;
  pinned: boolean;
  sort: string;
}

interface MorePage {
  rows: RowData[];
  cursor: string | null;
  hasMore: boolean;
  searched?: string | null;
  dropped?: number;
  works?: number;
}

/** The add flow's stage. */
type AddStage =
  | { kind: 'idle' }
  | { kind: 'busy'; text: string }
  | { kind: 'counting'; text: string; workId: string; busy: boolean }
  | { kind: 'done'; text: string; href?: string }
  | { kind: 'failed'; text: string; url: string };

const model = signal<LibraryData | null>(null);
const filters = signal<Filters>(defaultFilters());
const rows = signal<RowData[]>([]);
const cursor = signal<string | null>(null);
const hasMore = signal<boolean>(false);
const loading = signal<boolean>(false);
const stage = signal<AddStage>({ kind: 'idle' });

function defaultFilters(): Filters {
  return { q: '', status: 'all', kind: 'all', source: 'all', pinned: false, sort: 'recently_updated' };
}

/** Poll cadence while a tracked job runs, and the ceiling (a first check
 * that outlives it reads as a failure, with Retry). */
const JOB_POLL_MS = 900;
const MAX_JOB_POLLS = 400;

export const libraryIsland: IslandFactory = (root, data) => {
  const initial = data as LibraryData;
  model.value = initial;
  rows.value = initial.rows;
  cursor.value = initial.cursor;
  hasMore.value = initial.hasMore;
  filters.value = filtersFromUrl();
  syncControls(filters.value);
  // The one-shot report of a no-JS add starts the stage line off.
  const added = initial.added;
  if (added !== null) {
    stage.value =
      added.state === 'failed'
        ? { kind: 'failed', text: added.text, url: '' }
        : added.state === 'done'
          ? { kind: 'done', text: added.text, href: added.href ?? undefined }
          : { kind: 'busy', text: added.text };
  }
  // The Apply button exists for the no-JS path; the island applies on
  // change and input, so it goes away.
  const apply = document.querySelector<HTMLElement>('#library-toolbar .toolbar__apply');
  if (apply !== null) apply.hidden = true;
  root.replaceChildren();
  render(<Shelf />, root);
  // The stage line lives under the paste-a-URL field, outside the shelf.
  const stageRoot = document.querySelector<HTMLElement>('[data-add-stage]');
  if (stageRoot !== null) {
    stageRoot.replaceChildren();
    render(<AddStageLine />, stageRoot);
  }

  const toolbarForm = document.getElementById('library-toolbar');
  const addForm = document.getElementById('library-add');

  const onSubmit = (event: Event): void => {
    if (event.target === addForm) {
      event.preventDefault();
      void addStory();
      return;
    }
    event.preventDefault();
    applyFiltersFromForm();
  };
  const onChange = (): void => {
    void applyFiltersFromForm();
  };
  const onInput = (event: Event): void => {
    if ((event.target as HTMLElement).id === 'library-q') void applyFiltersFromForm();
  };
  const onClick = (event: MouseEvent): void => {
    const target = event.target as Element | null;
    if (target?.closest('[data-more]') !== null && target?.closest('[data-more]') !== undefined) {
      // Server-rendered, it is a link to the next page (for a browser without
      // JavaScript); here the page is appended in place instead.
      event.preventDefault();
      void showMore();
      return;
    }
    if (target?.closest('[data-add-retry]') !== null && target?.closest('[data-add-retry]') !== undefined) {
      const url = target?.closest<HTMLElement>('[data-add-retry]')?.getAttribute('data-add-retry') ?? '';
      void addStory(url);
      return;
    }
    if (target?.closest('[data-add-open]') !== null && target?.closest('[data-add-open]') !== undefined) {
      const href = target?.closest<HTMLElement>('[data-add-open]')?.getAttribute('data-add-open') ?? '';
      if (href.length > 0) window.location.assign(href);
      return;
    }
    const rowAction = target?.closest<HTMLElement>('[data-row-action]');
    if (rowAction !== null && rowAction !== undefined) {
      const action = rowAction.getAttribute('data-row-action') ?? '';
      const rowId =
        rowAction.getAttribute('data-row-id') ??
        rowAction.closest<HTMLElement>('[data-row-id]')?.getAttribute('data-row-id') ??
        '';
      if ((action === 'drop' || action === 'restore') && rowId.length > 0) {
        event.preventDefault();
        void dropOrRestore(rowId, action);
        return;
      }
    }
    const menuAction = target?.closest<HTMLElement>('[data-menu-action]');
    if (menuAction !== null && menuAction !== undefined) {
      const action = menuAction.getAttribute('data-menu-action') ?? '';
      const rowWrap = menuAction.closest<HTMLElement>('[data-row-id]');
      const rowId = rowWrap?.getAttribute('data-row-id') ?? '';
      if ((action === 'drop' || action === 'restore') && rowId.length > 0) {
        event.preventDefault();
        menuAction.closest<HTMLDetailsElement>('details[data-menu]')?.removeAttribute('open');
        void dropOrRestore(rowId, action);
        return;
      }
    }
    // Click-away closes row menus (the shell handles dialogs and themes).
    for (const menu of document.querySelectorAll<HTMLDetailsElement>('details[data-menu][open]')) {
      if (menu.contains(target)) continue;
      menu.removeAttribute('open');
    }
  };

  toolbarForm?.addEventListener('submit', onSubmit);
  toolbarForm?.addEventListener('change', onChange);
  toolbarForm?.addEventListener('input', onInput);
  addForm?.addEventListener('submit', onSubmit);
  document.addEventListener('click', onClick);

  return () => {
    toolbarForm?.removeEventListener('submit', onSubmit);
    toolbarForm?.removeEventListener('change', onChange);
    toolbarForm?.removeEventListener('input', onInput);
    addForm?.removeEventListener('submit', onSubmit);
    document.removeEventListener('click', onClick);
    render(null, root);
    const stageRoot = document.querySelector<HTMLElement>('[data-add-stage]');
    if (stageRoot !== null) render(null, stageRoot);
  };
};

// ---------------------------------------------------------------- filters

function filtersFromUrl(): Filters {
  const params = new URLSearchParams(window.location.search);
  const sort = params.get('sort');
  return {
    q: params.get('q') ?? '',
    status: params.get('status') ?? 'all',
    kind: params.get('kind') ?? 'all',
    source: params.get('source') ?? 'all',
    pinned: params.get('pinned') === '1',
    sort: sort ?? 'recently_updated',
  };
}

function readControls(): Filters {
  const value = (id: string): string =>
    (document.getElementById(id) as HTMLInputElement | HTMLSelectElement | null)?.value ?? '';
  return {
    q: value('library-q'),
    status: value('library-status') || 'all',
    kind: value('library-kind') || 'all',
    source: value('library-source') || 'all',
    pinned: (document.getElementById('library-pinned') as HTMLInputElement | null)?.checked ?? false,
    sort: value('library-sort') || 'recently_updated',
  };
}

function syncControls(f: Filters): void {
  const set = (id: string, value: string): void => {
    const el = document.getElementById(id) as HTMLInputElement | HTMLSelectElement | null;
    if (el !== null) el.value = value;
  };
  set('library-q', f.q);
  set('library-status', f.status);
  set('library-kind', f.kind);
  set('library-source', f.source);
  set('library-sort', f.sort);
  const pinned = document.getElementById('library-pinned') as HTMLInputElement | null;
  if (pinned !== null) pinned.checked = f.pinned;
}

function filterParams(f: Filters): URLSearchParams {
  const params = new URLSearchParams();
  if (f.q.trim().length > 0) params.set('q', f.q.trim());
  if (f.status !== 'all') params.set('status', f.status);
  if (f.kind !== 'all') params.set('kind', f.kind);
  if (f.source !== 'all') params.set('source', f.source);
  if (f.pinned) params.set('pinned', '1');
  if (f.sort !== 'recently_updated') params.set('sort', f.sort);
  return params;
}

/** Reflects the toolbar into the URL and rebuilds the shelf from the
 * server's worded rows — no reload. */
async function applyFiltersFromForm(): Promise<void> {
  filters.value = readControls();
  const f = filters.value;
  const qs = filterParams(f).toString();
  window.history.replaceState(null, '', `${window.location.pathname}${qs.length > 0 ? `?${qs}` : ''}`);
  await loadPage(filterParams(f));
}

/** Fetches a page of worded rows from the page module (the same store
 * queries and cursor semantics as `/api/v2/library`, plus the per-row
 * source the shelf needs) and replaces the shelf. */
async function loadPage(params: URLSearchParams): Promise<void> {
  const current = model.value;
  if (current === null) return;
  loading.value = true;
  try {
    const result = await get<MorePage>(`${current.endpoints.more}?${params.toString()}`);
    if (result.data !== null) {
      rows.value = result.data.rows;
      cursor.value = result.data.cursor;
      hasMore.value = result.data.hasMore;
      syncPageMeta(result.data);
    }
  } catch (err) {
    toastError('The shelf could not be read', { detail: describe(err) });
  } finally {
    loading.value = false;
  }
}

/** "Show more": the next keyset page, appended in place. */
async function showMore(): Promise<void> {
  const current = model.value;
  if (current === null || cursor.value === null || loading.value) return;
  const params = filterParams(filters.value);
  params.set('cursor', cursor.value);
  loading.value = true;
  try {
    const result = await get<MorePage>(`${current.endpoints.more}?${params.toString()}`);
    if (result.data !== null) {
      const seen = new Set(rows.value.map((row) => row.id));
      rows.value = [...rows.value, ...result.data.rows.filter((row) => !seen.has(row.id))];
      cursor.value = result.data.cursor;
      hasMore.value = result.data.hasMore;
      syncPageMeta(result.data);
    }
  } catch (err) {
    toastError('The next page could not be read', { detail: describe(err) });
  } finally {
    loading.value = false;
  }
}

function syncPageMeta(page: MorePage): void {
  const current = model.value;
  if (current === null) return;
  const dropped = typeof page.dropped === 'number' ? page.dropped : current.dropped;
  const works = typeof page.works === 'number' ? page.works : current.totals.works;
  const searched = page.searched !== undefined ? page.searched : current.searched;
  model.value = {
    ...current,
    dropped,
    searched,
    totals: { ...current.totals, works },
  };
  for (const node of document.querySelectorAll<HTMLElement>('[data-mast="lib-works"]')) {
    node.textContent = String(works);
  }
  const option = document.querySelector<HTMLOptionElement>('#library-status option[value="dropped"]');
  if (option !== null) {
    option.textContent =
      dropped > 0 ? `Dropped \u2014 ${dropped.toLocaleString('en-US')}` : 'Dropped';
  }
}

function workIdOf(rowId: string): string {
  return rowId.replace(/^w/, '');
}

/** Quick drop or restore from a shelf row: removes the row from whichever
 * view it is leaving, offers Undo, and re-reads the page so counts and
 * cursor stay exact. */
async function dropOrRestore(rowId: string, action: 'drop' | 'restore'): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const row = rows.value.find((entry) => entry.id === rowId);
  if (row === undefined) return;
  const previous = rows.value;
  const id = workIdOf(rowId);
  const opposite = action === 'drop' ? 'restore' : 'drop';
  rows.value = previous.filter((entry) => entry.id !== rowId);
  const result = await run({
    attempt: () => post(`${current.endpoints.works}${id}/${action}`, {}),
    rollback: () => {
      rows.value = previous;
    },
    okToast:
      action === 'drop'
        ? `${row.title} dropped from your shelves`
        : `${row.title} restored to your shelves`,
    errToast:
      action === 'drop' ? 'The serial could not be dropped' : 'The serial could not be restored',
    undo: {
      run: async () => {
        await post(`${current.endpoints.works}${id}/${opposite}`, {});
        await loadPage(filterParams(filters.value));
      },
    },
  });
  if (result.ok) {
    await loadPage(filterParams(filters.value));
  }
}

// -------------------------------------------------------------------- add

/** The paste-a-URL flow: a job answers at once, its stages arrive over the
 * event stream, and the real chapter count is the ending — never a zero. */
async function addStory(retryUrl?: string): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const input = document.getElementById('library-url') as HTMLInputElement | null;
  const url = (retryUrl ?? input?.value ?? '').trim();
  if (url.length === 0) {
    input?.focus();
    return;
  }
  const button = document.querySelector<HTMLButtonElement>('#library-add [data-add-submit]');
  const label = button?.textContent ?? 'Add';
  const busy = (text: string): void => {
    stage.value = { kind: 'busy', text };
    if (button !== null) {
      button.disabled = true;
      button.setAttribute('aria-busy', 'true');
      button.textContent = 'Adding…';
    }
  };
  const settle = (): void => {
    if (button !== null) {
      button.disabled = false;
      button.removeAttribute('aria-busy');
      button.textContent = label;
    }
  };

  busy('Adding — resolving the location…');
  let closeEvents: (() => void) | null = null;
  const workId = signal<string>('');
  const found = signal<number>(0);
  try {
    const result = await post<{
      ok: boolean;
      job_id?: number;
      restored?: boolean;
      work_id?: number;
      detail?: { provider?: string };
    }>(current.endpoints.add, { url });
    if (result.data?.restored === true && result.data.work_id !== undefined) {
      settle();
      stage.value = {
        kind: 'done',
        text: 'Restored to the shelf — checking for what it missed.',
        href: `/works/${result.data.work_id}`,
      };
      toast('ok', 'Restored to the shelf', {
        detail: 'Its reading status and downloads were kept; checking for new chapters now.',
        coalesce: { key: 'added' },
      });
      await loadPage(filterParams(filters.value));
      return;
    }
    const jobId = result.data?.job_id;
    if (jobId === undefined) {
      settle();
      return;
    }

    // The stages: the work's library row lands (`library_changed`), then
    // its first check brings chapters (`chapters_added`).
    closeEvents = subscribe(
      current.endpoints.events,
      {
        onMessage: (message) => {
          let payload: unknown;
          try {
            payload = JSON.parse(message.data) as unknown;
          } catch {
            return;
          }
          const event = payload as { kind?: string; work_id?: number; data?: { reason?: string; count?: number } };
          if (event.kind === 'library_changed' && event.work_id !== undefined && event.data?.reason === 'tracked') {
            workId.value = String(event.work_id);
            stage.value = { kind: 'counting', text: 'Fetching chapters…', workId: workId.value, busy: true };
          }
          if (event.kind === 'chapters_added' && event.work_id !== undefined) {
            const id = String(event.work_id);
            if (id === workId.value && typeof event.data?.count === 'number') {
              found.value += event.data.count;
              stage.value = {
                kind: 'counting',
                text: `Fetching chapters — ${found.value} found`,
                workId: id,
                busy: true,
              };
            }
          }
        },
      },
      { events: ['library_changed', 'chapters_added', 'job_changed'] },
    );

    // The job itself is followed by asking, in case the stream blinks.
    let outcome = await followJob(current.endpoints.job, jobId);
    let tries = 1;
    while (outcome === 'pending' && tries < MAX_JOB_POLLS) {
      await sleep(JOB_POLL_MS);
      outcome = await followJob(current.endpoints.job, jobId);
      tries += 1;
    }
    if (outcome === 'pending') outcome = 'dead';
    closeEvents();
    closeEvents = null;
    settle();

    if (outcome === 'dead') {
      stage.value = {
        kind: 'failed',
        text: 'Adding failed — the source never answered the first check. The story is not lost: Retry asks again.',
        url,
      };
      return;
    }

    // Done: the real count, from the work's own chapter list.
    if (workId.value.length > 0) {
      const chapters = await get<{ items: unknown[]; total: number }>(
        `${current.endpoints.chapters}${workId.value}/chapters`,
      );
      const total = chapters.data?.total ?? 0;
      if (total > 0) {
        stage.value = {
          kind: 'done',
          text: `Added — ${total} ${total === 1 ? 'chapter' : 'chapters'}.`,
          href: `/works/${workId.value}`,
        };
        toast('ok', `Added ${total} ${total === 1 ? 'chapter' : 'chapters'}`, {
          detail: 'The work is on the shelf.',
          coalesce: { key: 'added' },
        });
      } else {
        stage.value = {
          kind: 'done',
          text: 'Added — the first check is still fetching the chapters; they appear as they arrive.',
          href: `/works/${workId.value}`,
        };
        toast('ok', 'Added to the shelf', {
          detail: 'Chapters are being fetched; the count appears as they arrive.',
          coalesce: { key: 'added' },
        });
      }
      bumpTotals();
      await loadPage(filterParams(filters.value));
    } else {
      stage.value = { kind: 'done', text: 'Added.', href: undefined };
      bumpTotals();
      await loadPage(filterParams(filters.value));
    }
  } catch (err) {
    closeEvents?.();
    settle();
    if (err instanceof ApiError && err.status === 409) {
      stage.value = { kind: 'done', text: 'This location is on the shelf already.' };
      toastError('Already tracked', { detail: 'This location is on the shelf already.' });
      return;
    }
    stage.value = {
      kind: 'failed',
      text: `${describe(err)} Retry asks again.`,
      url,
    };
  }
}

/** One job read: `pending`, `done` or `dead`. */
async function followJob(jobBase: string, jobId: number): Promise<'pending' | 'done' | 'dead'> {
  try {
    const result = await get<{ job: { state: string; last_error?: string | null }; finished: boolean }>(
      `${jobBase}${jobId}`,
    );
    const state = result.data?.job.state;
    if (state === 'dead') return 'dead';
    if (result.data?.finished === true) return 'done';
    return 'pending';
  } catch {
    return 'pending';
  }
}

/** The masthead's works figure moves when the shelf gains a serial. */
function bumpTotals(): void {
  for (const node of document.querySelectorAll<HTMLElement>('[data-mast="lib-works"]')) {
    const current = Number(node.textContent ?? '0');
    if (Number.isFinite(current)) node.textContent = String(current + 1);
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

function describe(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.status === 0) return 'The server could not be reached.';
    return err.message;
  }
  return err instanceof Error ? err.message : 'Something went wrong.';
}

// ------------------------------------------------------------------- view

/** The fact line: a wrapping dotted line whose items carry the separator
 * that follows them — the same structure the server renders. */
function FactSegments({ row }: { row: RowData }) {
  const segments: { node: preact.VNode; minor: boolean }[] = [];
  row.facts.forEach((fact, i) => {
    if (row.hiatusAt === i) {
      segments.push({
        node: (
          <span class="hiatus" key={`h${i}`}>
            on hiatus
          </span>
        ),
        minor: false,
      });
    }
    if (fact.length === 0) return;
    segments.push({
      node: (
        <span class={row.leadAt === i ? 'fact__lead' : undefined} key={`f${i}`}>
          {fact}
        </span>
      ),
      minor: row.minorAt === i,
    });
  });
  if (row.hiatusAt === row.facts.length) {
    segments.push({
      node: (
        <span class="hiatus" key="h-end">
          on hiatus
        </span>
      ),
      minor: false,
    });
  }
  const last = segments.length - 1;
  return segments.map(({ node, minor }, i) => (
    <span class={minor ? 'dotted__item fact__minor' : 'dotted__item'} key={`s${i}`}>
      {node}
      {i < last && (
        <span class="fact__sep" aria-hidden="true" key="sep">
          ·
        </span>
      )}
    </span>
  ));
}

function MoreGlyph() {
  return (
    <svg
      class="glyph"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.5"
      stroke-linecap="square"
      aria-hidden="true"
    >
      <circle cx="5" cy="12" r="1.4" fill="currentColor" stroke="none" />
      <circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none" />
      <circle cx="19" cy="12" r="1.4" fill="currentColor" stroke="none" />
    </svg>
  );
}

/** The plate's accessible name, in the server's words. */
function plateAria(row: RowData): string {
  if (row.plateSolid) return `Open ${row.title} — ${row.unreadCount} parts waiting`;
  if (row.chapterCount > 0) return `Open ${row.title} — ${row.chapterCount} parts, all read`;
  return `Open ${row.title} — the first check is still counting`;
}

function Row({ row, droppedView }: { row: RowData; droppedView: boolean }) {
  const plateClass = `${row.plateSolid ? 'plate' : 'plate plate--read'}${row.plate.length > 3 ? ' plate--long' : ''}`;
  const rowClass = [
    'irow',
    row.plateSolid ? '' : 'irow--read',
    row.resumePct !== null ? 'irow--resume' : '',
  ]
    .filter(Boolean)
    .join(' ');
  const menuAria = `More actions for ${row.title}`;
  return (
    <div class="irow-wrap" data-row-id={row.id}>
      <div class="irow-clip">
        <article class={rowClass}>
          <a class={plateClass} href={row.readerHref} aria-label={plateAria(row)}>
            {row.plate}
          </a>
          <div class="irow__col">
            <div class="irow__title">
              <span class="sq" data-lead={row.lead} aria-hidden="true" />
              <a class="irow__title-link" href={row.readerHref}>
                {row.title}
              </a>
            </div>
            <p class="fact">
              <FactSegments row={row} />
            </p>
          </div>
          <span class="irow__actions">
            <a class="link--quiet" href={row.workHref}>
              Open the work
            </a>
            <span class="fact__sep" aria-hidden="true">
              ·
            </span>
            <a
              class="link--quiet"
              href={row.sourceHref}
              target="_blank"
              rel="noopener noreferrer"
              aria-label={`Open ${row.title} at source (opens the source site in a new tab)`}
            >
              Open at source
            </a>
            <span class="fact__sep" aria-hidden="true">
              ·
            </span>
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              data-row-action={droppedView ? 'restore' : 'drop'}
            >
              {droppedView ? 'Restore' : 'Drop'}
            </button>
          </span>
          <div class="irow__menu">
            <details class="menu-host" data-menu>
              <summary aria-haspopup="menu" aria-label={menuAria}>
                <span class="icon-btn">
                  <MoreGlyph />
                </span>
              </summary>
              <div class="menu" role="menu">
                <a class="menu-item" role="menuitem" href={row.workHref}>
                  Open the work
                </a>
                <a
                  class="menu-item"
                  role="menuitem"
                  href={row.sourceHref}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  Open at source
                </a>
                <button
                  type="button"
                  class={droppedView ? 'menu-item' : 'menu-item menu-item--danger'}
                  role="menuitem"
                  data-menu-action={droppedView ? 'restore' : 'drop'}
                >
                  {droppedView ? 'Restore to the shelf' : 'Drop from my shelves'}
                </button>
              </div>
            </details>
          </div>
        </article>
      </div>
    </div>
  );
}

function SkeletonRows({ count }: { count: number }) {
  return (
    <>
      {Array.from({ length: count }, (_, i) => (
        <div class="srow-wrap" key={i}>
          <div class="srow" aria-hidden="true">
            <div class="srow__plate" />
            <div class="srow__col">
              <div class="srow__bar srow__bar--title" />
              <div class="srow__bar srow__bar--fact" />
            </div>
          </div>
        </div>
      ))}
    </>
  );
}

/** The add flow's stage line, under the paste-a-URL field. */
function AddStageLine() {
  const s = stage.value;
  if (s.kind === 'idle') return null;
  if (s.kind === 'busy') {
    return (
      <p class="addstage" role="status" aria-busy="true">
        {s.text}
      </p>
    );
  }
  if (s.kind === 'counting') {
    return (
      <p class="addstage" role="status" aria-busy={s.busy ? 'true' : undefined}>
        {s.text}
      </p>
    );
  }
  if (s.kind === 'done') {
    return (
      <p class="addstage addstage--ok" role="status">
        {s.text}
        {s.href !== undefined && s.href.length > 0 && (
          <>
            {' '}
            <a class="link" href={s.href}>
              Open the work
            </a>
          </>
        )}
      </p>
    );
  }
  return (
    <p class="addstage addstage--failed" role="alert">
      {s.text}{' '}
      <button type="button" class="btn btn--quiet btn--sm" data-add-retry={s.url}>
        Retry
      </button>
    </p>
  );
}

function Shelf() {
  const current = model.value;
  if (current === null) return <SkeletonRows count={9} />;
  const list = rows.value;
  const f = filters.value;
  const droppedView = f.status === 'dropped';
  const otherFilters =
    f.q.trim().length > 0 || f.kind !== 'all' || f.source !== 'all' || f.pinned;

  if (loading.value && list.length === 0) return <SkeletonRows count={9} />;

  if (list.length === 0) {
    if (droppedView && current.dropped === 0 && !otherFilters) {
      return (
        <div class="empty" role="status">
          <p class="empty__title">Nothing is dropped.</p>
          <p class="empty__hint">
            A story dropped from the shelf is no longer checked for updates and is not shown — and
            nothing of it is lost. It is listed here, and restoring it brings it back as it was.
          </p>
        </div>
      );
    }
    if (!droppedView && current.totals.works === 0) {
      return (
        <div class="empty" role="status">
          <p class="empty__title">The shelf is empty.</p>
          <p class="empty__hint">
            Paste the address of a story above; it joins the shelf as soon as its first check comes
            back.
          </p>
        </div>
      );
    }
    return (
      <div class="empty" role="status">
        <p class="empty__title">No stories match.</p>
        <p class="empty__hint">
          {current.searched !== null
            ? `Nothing on the shelf matches \u201c${current.searched}\u201d.`
            : 'The filters are narrowing the shelf to nothing.'}
        </p>
        <div class="empty__actions">
          <a class="btn btn--secondary" href="/library">
            Clear filters
          </a>
        </div>
      </div>
    );
  }

  return (
    <>
      {droppedView && (
        <div class="notice notice--degraded" role="status" data-shelf-dropped-note>
          <span class="notice__sq" aria-hidden="true" />
          <span class="notice__body">
            Dropped: no longer checked for updates, and off your shelves. Everything is kept —
            restore one and it is back as it was.
          </span>
        </div>
      )}
      {list.map((row) => (
        <Row key={row.id} row={row} droppedView={droppedView} />
      ))}
      {hasMore.value && (
        <div class="more-line">
          <button type="button" class="btn btn--secondary" data-more="1" disabled={loading.value}>
            {loading.value ? 'Loading…' : 'Show more'}
          </button>
        </div>
      )}
    </>
  );
}
