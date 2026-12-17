/** The Inbox island: it owns the roll after mount — day groups, filters
 * reflected in the URL, optimistic mark read/unread with undo and rollback,
 * the bulk mark-all-read flow, the degraded-source retry, the issue following
 * the event stream and the demo check loop. Its rendering matches the
 * server's markup: same classes, same shape, so taking over is invisible.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { run } from '../runtime/action';
import { get, post } from '../runtime/api';
import { dismissToast, toast, toastError } from '../runtime/toast';
import { subscribe } from '../runtime/sse';
import { prefersReducedMotion } from '../runtime/media';
import type { IslandFactory } from '../runtime/mount';

interface RowData {
  id: string;
  plate: string;
  title: string;
  lead: string;
  source: string;
  facts: string[];
  hiatusAt: number | null;
  leadAt: number | null;
  /** The fact the phone does without (the size of a part). */
  sizeAt: number | null;
  unread: boolean;
  newParts: number;
  readerHref: string;
  sourceHref: string;
  resumePct: number | null;
  failOnRead: boolean;
  publishedAt: number;
}

interface GroupData {
  label: string;
  rows: RowData[];
}

interface IssueData {
  no: number;
  dateLabel: string;
  todayChapters: number;
  todayStories: number;
  weekChapters: number;
  weekStories: number;
  watched: number;
  nextCheckMin: number;
  unread: number;
}

interface DegradedData {
  source: string;
  works: number;
}

interface Endpoints {
  confirm: string;
  fail: string;
  check: string;
  events: string;
  retrySource: string;
  works: string;
  /** Where the issue is read again whole; `null` in the preview. */
  data: string | null;
}

interface InboxData {
  preview: boolean;
  issue: IssueData;
  resume: RowData | null;
  groups: GroupData[];
  degraded: DegradedData | null;
  endpoints: Endpoints;
}

interface Filters {
  q: string;
  source: string;
  unread: boolean;
  sort: 'newest' | 'title' | 'source';
}

const FILE_OUT_MS = 190;

/** The event stream's real kinds (`wf_core::events::EventKind`), by how soon
 * the issue has to be read again after one: a chapter, the library or a
 * progress change moves the roll; a poll or an account sync is machinery. */
const LIVE_FAST = ['chapters_added', 'library_changed', 'progress_changed'] as const;
const LIVE_SLOW = ['source_polled', 'sync_changed'] as const;
/** A run of changes (one poll finding five chapters) is answered once. */
const LIVE_FAST_MS = 400;
/** Sweeps emit a poll event every second or so; the issue follows them at
 * most this often. */
const LIVE_SLOW_MS = 15000;
/** Back after this long, the issue is read again: the stream may have slept. */
const LIVE_VISIBLE_MS = 60000;

const model = signal<InboxData | null>(null);
const filters = signal<Filters>({ q: '', source: 'all', unread: false, sort: 'newest' });
const pending = signal<ReadonlySet<string>>(new Set());
const failed = signal<Readonly<Record<string, string>>>({});
const arrived = signal<string>('');

/** Undo state: rows removed from the roll, kept for restoration. */
let removed: ReadonlyArray<{ group: string; index: number; row: RowData }> = [];
/** The demo check loop owns its busy state. */
let checking = false;
/** Rows mid-file-out: the issue is not read again whole until they have gone. */
let filing = 0;
/** The issue went stale while one of the owner's changes was in flight. */
let liveStale = false;
let fastTimer: number | undefined;
let slowTimer: number | undefined;
/** When the issue was last read again; 0 until then. */
let lastLiveAt = 0;
/** The roll's mount point, for finding the masthead its page was rendered under. */
let rollRoot: Element | null = null;
/** The refusal slip of each row whose change failed, so that the row's
 * later success withdraws it: an error stays until it is answered. */
const failureToasts = new Map<string, number>();

/** The masthead of the page this roll belongs to: the last one before it in
 * document order (the styleguide shows several). */
function pageMasthead(root: Element): HTMLElement | null {
  let found: HTMLElement | null = null;
  for (const meta of document.querySelectorAll<HTMLElement>('.masthead__meta')) {
    if ((root.compareDocumentPosition(meta) & Node.DOCUMENT_POSITION_PRECEDING) !== 0) found = meta;
  }
  return found;
}

/** The masthead of a page rendered before the issue was counted holds a
 * dash in every figure and says it is still counting. The first view-model
 * settles it: the island has just written the figures into its hooks. */
function settleMasthead(meta: HTMLElement): void {
  meta.removeAttribute('data-mast-pending');
  meta.removeAttribute('aria-busy');
  meta.querySelector('.sr-only')?.remove();
  for (const figure of meta.querySelectorAll<HTMLElement>('.masthead__pending')) {
    figure.classList.remove('masthead__pending');
  }
}

export const inboxIsland: IslandFactory = (root, data) => {
  // A page rendered before the issue was counted has no view-model yet: the
  // server sent none, so the roll is a skeleton and the masthead holds
  // dashes. This preview embeds the demonstration view-model anyway, and
  // `resolve` says how many milliseconds pass before it "arrives"; without
  // it the page stays uncounted, as a still-loading one would.
  rollRoot = root;
  const masthead = pageMasthead(root);
  const held = masthead !== null && masthead.hasAttribute('data-mast-pending');
  const resolveMs = Number(new URLSearchParams(window.location.search).get('resolve'));
  model.value = held ? null : (data as InboxData);
  filters.value = filtersFromUrl();
  syncControls(filters.value);
  // Take over the server-rendered roll: start from a clean preact tree so
  // the diff cannot merge with the server's children.
  root.replaceChildren();
  render(<Roll />, root);

  const onClick = (event: MouseEvent): void => {
    const target = event.target as Element | null;
    const rowAction = target?.closest<HTMLElement>('[data-row-action]');
    if (rowAction !== null && rowAction !== undefined) {
      const action = rowAction.getAttribute('data-row-action') ?? '';
      const rowId =
        rowAction.getAttribute('data-row-id') ??
        rowAction.closest<HTMLElement>('[data-row-id]')?.getAttribute('data-row-id') ??
        null;
      handleAction(action, rowId);
      return;
    }
    const menuAction = target?.closest<HTMLElement>('[data-menu-action]');
    if (menuAction !== null && menuAction !== undefined) {
      const action = menuAction.getAttribute('data-menu-action') ?? '';
      const rowWrap = menuAction.closest<HTMLElement>('[data-row-id]');
      menuAction.closest<HTMLDetailsElement>('details[data-menu]')?.removeAttribute('open');
      handleAction(action, rowWrap?.getAttribute('data-row-id') ?? null);
      return;
    }
    // Click-away closes row menus (the shell handles dialogs and themes).
    for (const menu of document.querySelectorAll<HTMLDetailsElement>('details[data-menu][open]')) {
      if (menu.contains(target)) continue;
      menu.removeAttribute('open');
    }
  };

  const form = document.getElementById('inbox-toolbar');
  const onSubmit = (event: SubmitEvent): void => {
    event.preventDefault();
    const submitter = event.submitter as HTMLButtonElement | null;
    if (submitter !== null && submitter.classList.contains('btn--primary')) {
      void checkNow();
    } else {
      applyFiltersFromForm();
    }
  };
  const onChange = (): void => applyFiltersFromForm();
  const onInput = (event: Event): void => {
    if ((event.target as HTMLElement).id === 'inbox-q') applyFiltersFromForm();
  };

  document.addEventListener('click', onClick);
  form?.addEventListener('submit', onSubmit);
  form?.addEventListener('change', onChange);
  form?.addEventListener('input', onInput);

  // The stream has two faces. The preview's sends whole rows as `arrival`;
  // the application's sends what happened (a chapter was added, progress
  // changed, a source answered), and the issue is read again after it.
  const openEvents = (): (() => void) | null => {
    const current = model.value;
    if (current === null) return null;
    const live = current.endpoints.data !== null;
    return subscribe(
      current.endpoints.events,
      {
        onMessage: (message) => {
          if (message.event === 'arrival') {
            try {
              const row = JSON.parse(message.data) as RowData;
              fileInArrival(row);
            } catch {
              // A malformed arrival is ignored; the next check will catch up.
            }
            return;
          }
          if (!live) return;
          if ((LIVE_FAST as readonly string[]).includes(message.event)) scheduleLive('fast');
          else if ((LIVE_SLOW as readonly string[]).includes(message.event)) scheduleLive('slow');
        },
        onDown: () => {
          // What passed while the stream was down is caught up when it is back.
          if (live) liveStale = true;
        },
      },
      { events: ['arrival', 'tick', ...LIVE_FAST, ...LIVE_SLOW], replayParam: 'after' },
    );
  };
  let closeEvents = openEvents();

  const onVisible = (): void => {
    if (document.visibilityState !== 'visible') return;
    if ((model.value?.endpoints.data ?? null) === null) return;
    if (liveStale || Date.now() - lastLiveAt > LIVE_VISIBLE_MS) scheduleLive('fast');
  };
  document.addEventListener('visibilitychange', onVisible);

  const release =
    held && Number.isFinite(resolveMs) && resolveMs > 0
      ? window.setTimeout(() => {
          // The first view-model arrives: the roll fills in and the masthead counts.
          model.value = data as InboxData;
          closeEvents = openEvents();
          refreshCounts();
        }, resolveMs)
      : 0;

  return () => {
    document.removeEventListener('click', onClick);
    document.removeEventListener('visibilitychange', onVisible);
    form?.removeEventListener('submit', onSubmit);
    form?.removeEventListener('change', onChange);
    form?.removeEventListener('input', onInput);
    window.clearTimeout(release);
    window.clearTimeout(fastTimer);
    window.clearTimeout(slowTimer);
    fastTimer = undefined;
    slowTimer = undefined;
    liveStale = false;
    filing = 0;
    closeEvents?.();
    rollRoot = null;
    render(null, root);
  };
};

// ---------------------------------------------------------------- actions

function handleAction(action: string, rowId: string | null): void {
  switch (action) {
    case 'mark-read':
    case 'retry':
      if (rowId !== null) void markRead(rowId, true);
      break;
    case 'mark-unread':
      if (rowId !== null) void markRead(rowId, false);
      break;
    case 'drop':
      if (rowId !== null) void dropStory(rowId);
      break;
    case 'retry-source':
      void retrySource();
      break;
    case 'check-now':
    case 'simulate-arrival':
      void checkNow();
      break;
    case 'confirm-read-all':
      void markAllRead();
      break;
    default:
      break;
  }
}

function findRow(id: string): { row: RowData; group: string; index: number } | null {
  const current = model.value;
  if (current === null) return null;
  if (current.resume !== null && current.resume.id === id) {
    return { row: current.resume, group: 'Continue', index: 0 };
  }
  for (const group of current.groups) {
    const index = group.rows.findIndex((r) => r.id === id);
    if (index >= 0) {
      const row = group.rows[index];
      if (row !== undefined) return { row, group: group.label, index };
    }
  }
  const gone = removed.find((r) => r.row.id === id);
  return gone ?? null;
}

function setPending(id: string, on: boolean): void {
  const next = new Set(pending.value);
  if (on) next.add(id);
  else next.delete(id);
  pending.value = next;
  settleLive();
}

// ------------------------------------------------------------------- live

/** Whether one of the owner's own changes is in flight. The issue is not
 * read again whole while one is: the server's view would arrive before the
 * change does, and bring back the row that is being filed out. */
function quiet(): boolean {
  return pending.value.size === 0 && filing === 0;
}

/** A change of the owner's has settled: an issue that went stale while it
 * was in flight is read now. */
function settleLive(): void {
  if (!liveStale || !quiet()) return;
  liveStale = false;
  scheduleLive('fast');
}

function scheduleLive(lane: 'fast' | 'slow'): void {
  const url = model.value?.endpoints.data ?? null;
  if (url === null) return;
  if (!quiet()) {
    liveStale = true;
    return;
  }
  if (lane === 'fast') {
    window.clearTimeout(fastTimer);
    fastTimer = window.setTimeout(() => {
      fastTimer = undefined;
      void refreshLive(url);
    }, LIVE_FAST_MS);
  } else if (slowTimer === undefined) {
    slowTimer = window.setTimeout(() => {
      slowTimer = undefined;
      void refreshLive(url);
    }, LIVE_SLOW_MS);
  }
}

/** Reads the issue again whole: the server's view is the truth, whatever
 * happened elsewhere — a poll, another tab, another device. The filters are
 * the island's and stay; the rows that were not there before are lit. */
async function refreshLive(url: string): Promise<void> {
  if (model.value === null) return;
  if (!quiet()) {
    liveStale = true;
    return;
  }
  let next: InboxData | null;
  try {
    next = (await get<InboxData>(url)).data;
  } catch {
    // The issue stays as it is; the next event, or the page coming back,
    // tries again.
    liveStale = true;
    return;
  }
  const before = model.value;
  if (next === null || next.preview || before === null) return;
  if (!quiet()) {
    liveStale = true;
    return;
  }
  lastLiveAt = Date.now();
  const known = new Set<string>();
  if (before.resume !== null) known.add(before.resume.id);
  for (const group of before.groups) {
    for (const row of group.rows) known.add(row.id);
  }
  model.value = next;
  refreshCounts();
  for (const group of next.groups) {
    const fresh = group.rows.find((row) => !known.has(row.id));
    if (fresh !== undefined) {
      flashArrived(fresh.id);
      break;
    }
  }
}

function setFailed(id: string, message: string | null): void {
  const next: Record<string, string> = { ...failed.value };
  if (message === null) delete next[id];
  else next[id] = message;
  failed.value = next;
}

/** Optimistic mark read / unread. Pending strikes the title and outlines
 * the plate; failure returns the row with a notice that names the problem
 * and offers Retry; success files the row out and offers Undo. */
async function markRead(id: string, read: boolean): Promise<void> {
  const found = findRow(id);
  const endpoints = model.value?.endpoints;
  if (found === null || endpoints === undefined || pending.value.has(id)) return;
  const { row } = found;
  setFailed(id, null);
  setPending(id, true);

  const endpoint = row.failOnRead && read ? endpoints.fail : endpoints.confirm;
  const result = await run({
    attempt: () => post<{ ok: boolean }>(endpoint, { id, read }),
    okToast: false,
    errToast: false,
    confirmed: () => {
      setPending(id, false);
      // The change went through this time: the row's earlier refusal, if
      // any, has been answered and leaves the screen.
      const refusal = failureToasts.get(id);
      if (refusal !== undefined) {
        failureToasts.delete(id);
        dismissToast(refusal);
      }
      if (read) {
        fileOut(id, () => {
          // Marks read fold into one tally, so a run of them never stacks
          // slips over the rows; the one Undo undoes them all.
          toast('ok', `Marked read — ${row.title}`, {
            timeoutMs: 8000,
            actions: [{ label: 'Undo', run: () => undoRead(id) }],
            coalesce: { key: 'marked-read', tally: (n) => `Marked ${n} chapters read` },
          });
        });
      } else {
        const next = withRowState(id, true);
        if (next !== null) model.value = next;
        toast('ok', `Marked unread — ${row.title}`, {
          timeoutMs: 3000,
          coalesce: { key: 'marked-unread', tally: (n) => `Marked ${n} chapters unread` },
        });
      }
      refreshCounts();
    },
    rollback: () => {
      setPending(id, false);
      const message = 'The server refused the change — the chapter was not marked.';
      setFailed(id, message);
      failureToasts.set(
        id,
        toastError('webfictionpoller could not reach the server', {
          detail: message,
          coalesce: { key: 'unreachable' },
        }),
      );
    },
  });
  void result;
}

/** Quick drop from the Inbox: drops the work (keeping reading status and
 * downloads), files the row out, and offers Undo (which restores the work). */
async function dropStory(id: string): Promise<void> {
  const found = findRow(id);
  const endpoints = model.value?.endpoints;
  if (found === null || endpoints === undefined || pending.value.has(id)) return;
  const { row } = found;
  const workId = id.replace(/^w/, '');
  setFailed(id, null);
  setPending(id, true);

  const result = await run({
    attempt: () => post<{ ok: boolean }>(`${endpoints.works}${workId}/drop`, {}),
    okToast: false,
    errToast: false,
    confirmed: () => {
      setPending(id, false);
      const prior = failureToasts.get(id);
      if (prior !== undefined) {
        dismissToast(prior);
        failureToasts.delete(id);
      }
      fileOut(id, () => {
        toast('ok', `Dropped — ${row.title}`, {
          detail: 'Reading status and downloads are kept.',
          timeoutMs: 8000,
          actions: [
            {
              label: 'Undo',
              run: () => {
                void (async () => {
                  try {
                    await post<{ ok: boolean }>(`${endpoints.works}${workId}/restore`, {});
                    undoRead(id);
                  } catch {
                    toastError('The serial could not be restored', { timeoutMs: 6000 });
                  }
                })();
              },
            },
          ],
        });
      });
    },
    rollback: () => {
      setPending(id, false);
      const message = 'The server refused the change — the story is still on your shelves.';
      setFailed(id, message);
      failureToasts.set(
        id,
        toastError('The serial could not be dropped', {
          detail: message,
          coalesce: { key: 'unreachable' },
        }),
      );
    },
  });
  void result;
}

/** Restores a filed-out row at its old position and unread state. The
 * resume row returns to the top, where the owner stopped. */
function undoRead(id: string): void {
  const entry = removed.find((r) => r.row.id === id);
  const current = model.value;
  if (entry === undefined || current === null) return;
  removed = removed.filter((r) => r.row.id !== id);
  if (entry.group === 'Continue') {
    if (current.resume === null) {
      model.value = { ...current, resume: entry.row };
      flashArrived(id);
      refreshCounts();
    }
    return;
  }
  const groups = current.groups.map((g) => ({ label: g.label, rows: [...g.rows] }));
  const group = groups.find((g) => g.label === entry.group);
  if (group === undefined) {
    groups.push({ label: entry.group, rows: [entry.row] });
  } else {
    group.rows.splice(Math.min(entry.index, group.rows.length), 0, entry.row);
  }
  model.value = { ...current, groups };
  flashArrived(id);
  refreshCounts();
}

function flashArrived(id: string): void {
  arrived.value = id;
  window.setTimeout(() => {
    arrived.value = '';
  }, 250);
}

/** Removes the row from the model after the file-out animation (or at once
 * under prefers-reduced-motion). */
function fileOut(id: string, after: () => void): void {
  const el = document.querySelector(`[data-row-id="${CSS.escape(id)}"]`);
  const reduced = prefersReducedMotion();
  filing += 1;
  const remove = (): void => {
    filing = Math.max(0, filing - 1);
    const current = model.value;
    if (current !== null) {
      if (current.resume !== null && current.resume.id === id) {
        // The resume row is where the owner stopped. Marked read, it files
        // out like any other row and comes back on Undo.
        removed = [...removed, { group: 'Continue', index: 0, row: current.resume }];
        model.value = { ...current, resume: null };
        refreshCounts();
        after();
        settleLive();
        return;
      }
      const groups = current.groups.map((g) => ({ label: g.label, rows: [...g.rows] }));
      for (const group of groups) {
        const index = group.rows.findIndex((r) => r.id === id);
        if (index >= 0) {
          const spliced = group.rows.splice(index, 1);
          const row = spliced[0];
          if (row !== undefined) {
            removed = [...removed, { group: group.label, index, row }];
          }
          break;
        }
      }
      model.value = { ...current, groups };
      refreshCounts();
    }
    after();
    settleLive();
  };
  if (el !== null && !reduced) {
    el.classList.add('irow-wrap--out');
    window.setTimeout(remove, FILE_OUT_MS);
  } else {
    remove();
  }
}

/** Sets unread state on a row still present in the groups. */
function withRowState(id: string, unread: boolean): InboxData | null {
  const current = model.value;
  if (current === null) return null;
  const groups = current.groups.map((g) => ({
    label: g.label,
    rows: g.rows.map((r) => (r.id === id ? { ...r, unread } : r)),
  }));
  const resume =
    current.resume !== null && current.resume.id === id
      ? { ...current.resume, unread }
      : current.resume;
  return { ...current, groups, resume };
}

/** The bulk action: everything unread files out; undo restores the lot. */
async function markAllRead(): Promise<void> {
  const current = model.value;
  if (current === null || checking) return;
  const targets = current.groups.flatMap((g) => g.rows.filter((r) => r.unread).map((r) => r.id));
  if (targets.length === 0) return;
  const snapshot = current.groups.map((g) => ({ label: g.label, rows: [...g.rows] }));
  for (const id of targets) setPending(id, true);

  const result = await run({
    attempt: () => post<{ ok: boolean }>(current.endpoints.confirm, { mark_all: targets.length }),
    okToast: false,
    errToast: false,
    confirmed: () => {
      // The rows file out before the issue may be read again whole.
      filing += 1;
      for (const id of targets) setPending(id, false);
      const el = document.getElementById('inbox-roll-root');
      const reduced = prefersReducedMotion();
      const clear = (): void => {
        filing = Math.max(0, filing - 1);
        const next = model.value;
        if (next === null) return;
        const kept = snapshot.map((g) => ({
          label: g.label,
          rows: g.rows.filter((r) => !targets.includes(r.id)),
        }));
        const taken = snapshot.flatMap((g) =>
          g.rows
            .filter((r) => targets.includes(r.id))
            .map((row, index) => ({ group: g.label, index, row })),
        );
        removed = [...removed, ...taken];
        model.value = { ...next, groups: kept };
        refreshCounts();
        toast('ok', `Marked ${targets.length} chapters read`, {
          timeoutMs: 8000,
          coalesce: {
            key: 'marked-read',
            count: targets.length,
            tally: (n) => `Marked ${n} chapters read`,
          },
          actions: [
            {
              label: 'Undo',
              run: () => {
                const restored = model.value;
                if (restored === null) return;
                removed = removed.filter((r) => !targets.includes(r.row.id));
                model.value = { ...restored, groups: snapshot };
                refreshCounts();
              },
            },
          ],
        });
        settleLive();
      };
      if (el !== null && !reduced) {
        for (const id of targets) {
          el.querySelector(`[data-row-id="${CSS.escape(id)}"]`)?.classList.add('irow-wrap--out');
        }
        window.setTimeout(clear, FILE_OUT_MS);
      } else {
        clear();
      }
    },
    rollback: () => {
      for (const id of targets) setPending(id, false);
      toastError('Nothing was marked — the server refused the bulk change', {
        detail: 'Every row is back in the issue, exactly as it was.',
      });
    },
  });
  void result;
}

/** The degraded-source retry: the server-rendered line above the roll is
 * removed once the source answers. */
async function retrySource(): Promise<void> {
  const current = model.value;
  if (current === null || current.degraded === null) return;
  const name = current.degraded.source;
  const result = await run({
    attempt: () => post<{ ok: boolean }>(current.endpoints.retrySource, { retry_source: name }),
    okToast: false,
    errToast: false,
    confirmed: () => {
      document.querySelector('.srcline')?.remove();
      toast('ok', `${name} is answering again`, {
        timeoutMs: 4000,
        coalesce: { key: `source-back:${name}` },
      });
    },
    rollback: () => {
      toastError(`${name} is still slow`, {
        detail: 'The retry failed — the works stay queued for the next check.',
      });
    },
  });
  void result;
}

/** The primary action: poll now. The demo server answers after a moment and
 * pushes an arrival over the event stream. */
async function checkNow(): Promise<void> {
  const current = model.value;
  if (current === null || checking) return;
  checking = true;
  const button = document.querySelector<HTMLButtonElement>('#inbox-toolbar .btn--primary');
  const label = button?.textContent ?? '';
  if (button !== null) {
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
    button.textContent = 'Checking…';
  }
  const result = await run({
    attempt: () => post<{ ok: boolean }>(current.endpoints.check, {}),
    okToast: false,
    errToast: false,
    confirmed: () => {
      // The arrival (if any) comes in over the event stream.
    },
    rollback: () => {
      toastError('The check could not run', {
        detail: 'webfictionpoller will try again at the next scheduled check.',
      });
    },
  });
  void result;
  checking = false;
  if (button !== null) {
    button.disabled = false;
    button.removeAttribute('aria-busy');
    button.textContent = label;
  }
}

/** A live arrival files in at the top of Today, plate first, and the
 * masthead totals move in place. Replayed events are ignored by id. */
function fileInArrival(row: RowData): void {
  const current = model.value;
  if (current === null || findRow(row.id) !== null) return;
  const groups = current.groups.map((g) => ({ label: g.label, rows: [...g.rows] }));
  const today = groups.find((g) => g.label === 'Today');
  if (today === undefined) {
    groups.unshift({ label: 'Today', rows: [row] });
  } else {
    today.rows.unshift(row);
  }
  model.value = {
    ...current,
    issue: {
      ...current.issue,
      todayChapters: current.issue.todayChapters + row.newParts,
      todayStories: current.issue.todayStories + 1,
      weekChapters: current.issue.weekChapters + row.newParts,
      weekStories: current.issue.weekStories + 1,
      unread: current.issue.unread + (row.unread ? row.newParts : 0),
    },
    groups,
  };
  flashArrived(row.id);
  refreshCounts();
}

// ----------------------------------------------------------------- counts

function unreadTotal(): number {
  const current = model.value;
  if (current === null) return 0;
  let total = 0;
  for (const group of current.groups) {
    for (const row of group.rows) {
      if (row.unread) total += row.newParts;
    }
  }
  return total;
}

/** The masthead totals and the rail unread count live in the shell's DOM;
 * the island keeps them truthful. */
function refreshCounts(): void {
  const current = model.value;
  if (current === null) return;
  const set = (hook: string, value: string): void => {
    for (const node of document.querySelectorAll<HTMLElement>(`[data-mast="${hook}"]`)) {
      node.textContent = value;
    }
  };
  set('today-chapters', String(current.issue.todayChapters));
  set('today-stories', String(current.issue.todayStories));
  set('week-chapters', String(current.issue.weekChapters));
  set('week-stories', String(current.issue.weekStories));
  const unread = unreadTotal();
  for (const node of document.querySelectorAll<HTMLElement>('.rail__unread[data-rail-unread]')) {
    node.textContent = `${unread} unread`;
    node.removeAttribute('aria-busy');
    node.removeAttribute('data-rail-pending');
  }
  let badge: HTMLElement | null = document.querySelector<HTMLElement>(
    '.bottombar__count[data-rail-unread]',
  );
  if (badge === null && unread > 0) {
    // The bottom bar of a page rendered before the count came in carries no
    // badge yet; the server draws one whenever the count is above zero.
    const item = document.querySelector<HTMLElement>('.bottombar__item[href="/inbox"]');
    if (item !== null) {
      badge = document.createElement('span');
      badge.className = 'bottombar__count';
      badge.setAttribute('data-rail-unread', '');
      item.appendChild(badge);
    }
  }
  if (badge !== null) badge.textContent = String(unread);
  for (const node of document.querySelectorAll<HTMLElement>('[data-dialog-count]')) {
    node.textContent = String(unread);
  }
  const masthead = rollRoot === null ? null : pageMasthead(rollRoot);
  if (masthead !== null && masthead.hasAttribute('data-mast-pending')) settleMasthead(masthead);
}

// ---------------------------------------------------------------- filters

function filtersFromUrl(): Filters {
  const params = new URLSearchParams(window.location.search);
  const sort = params.get('sort');
  return {
    q: params.get('q') ?? '',
    source: params.get('source') ?? 'all',
    unread: params.get('unread') === '1',
    sort: sort === 'title' || sort === 'source' ? sort : 'newest',
  };
}

function readControls(): Filters {
  const q = document.getElementById('inbox-q') as HTMLInputElement | null;
  const source = document.getElementById('inbox-source') as HTMLSelectElement | null;
  const unread = document.getElementById('inbox-unread') as HTMLInputElement | null;
  const sort = document.getElementById('inbox-sort') as HTMLSelectElement | null;
  const sortValue = sort?.value;
  return {
    q: q?.value ?? '',
    source: source?.value ?? 'all',
    unread: unread?.checked ?? false,
    sort:
      sortValue === 'title' || sortValue === 'source' || sortValue === 'newest'
        ? sortValue
        : 'newest',
  };
}

function syncControls(f: Filters): void {
  const q = document.getElementById('inbox-q') as HTMLInputElement | null;
  const source = document.getElementById('inbox-source') as HTMLSelectElement | null;
  const unread = document.getElementById('inbox-unread') as HTMLInputElement | null;
  const sort = document.getElementById('inbox-sort') as HTMLSelectElement | null;
  if (q !== null) q.value = f.q;
  if (source !== null) source.value = f.source;
  if (unread !== null) unread.checked = f.unread;
  if (sort !== null) sort.value = f.sort;
}

function applyFiltersFromForm(): void {
  filters.value = readControls();
  const f = filters.value;
  const params = new URLSearchParams();
  if (f.q.length > 0) params.set('q', f.q);
  if (f.source !== 'all' && f.source.length > 0) params.set('source', f.source);
  if (f.unread) params.set('unread', '1');
  if (f.sort !== 'newest') params.set('sort', f.sort);
  const qs = params.toString();
  window.history.replaceState(
    null,
    '',
    `${window.location.pathname}${qs.length > 0 ? `?${qs}` : ''}`,
  );
}

function clearFilters(): void {
  filters.value = { q: '', source: 'all', unread: false, sort: 'newest' };
  syncControls(filters.value);
  window.history.replaceState(null, '', window.location.pathname);
}

function rowMatches(row: RowData, f: Filters): boolean {
  const q = f.q.trim().toLowerCase();
  const matchesQ =
    q.length === 0 ||
    row.title.toLowerCase().includes(q) ||
    row.source.toLowerCase().includes(q);
  const matchesSource = f.source === 'all' || row.lead === f.source;
  const matchesUnread = !f.unread || row.unread;
  return matchesQ && matchesSource && matchesUnread;
}

/** The server's `sort_rows`: a group is ordered inside itself, by title, by
 * source (then title), or newest part first. The server's order holds only
 * for the first paint, so the island has to keep applying it. */
function sortRows(rows: RowData[], sort: Filters['sort']): RowData[] {
  const byTitle = (a: RowData, b: RowData): number => {
    const x = a.title.toLowerCase();
    const y = b.title.toLowerCase();
    return x < y ? -1 : x > y ? 1 : 0;
  };
  const sorted = [...rows];
  if (sort === 'title') {
    sorted.sort(byTitle);
  } else if (sort === 'source') {
    sorted.sort((a, b) => (a.source < b.source ? -1 : a.source > b.source ? 1 : byTitle(a, b)));
  } else {
    sorted.sort((a, b) => b.publishedAt - a.publishedAt);
  }
  return sorted;
}

// ------------------------------------------------------------------ view

// The same structure the server renders (`dotted` in components/inbox.rs):
// a fact line is a wrapping flex line, which breaks only between its items,
// so each segment is an item carrying the separator that follows it. A row
// can then only break after a dot, and the phone drops the minor fact
// together with its dot.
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
    segments.push({
      node: (
        <span class={row.leadAt === i ? 'fact__lead' : undefined} key={`f${i}`}>
          {fact}
        </span>
      ),
      minor: row.sizeAt === i,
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

function Row({
  row,
  isPending,
  failedMessage,
  justArrived,
}: {
  row: RowData;
  isPending: boolean;
  failedMessage: string | null;
  justArrived: boolean;
}) {
  const pendingRow = isPending && failedMessage === null;
  const read = !row.unread && row.resumePct === null;
  const plateClass = `${read || pendingRow ? 'plate plate--read' : 'plate'}${row.plate.length > 3 ? ' plate--long' : ''}`;
  const rowClass = [
    'irow',
    read && !pendingRow ? 'irow--read' : '',
    pendingRow ? 'irow--pending' : '',
    row.resumePct !== null ? 'irow--resume' : '',
  ]
    .filter(Boolean)
    .join(' ');
  const plateAria = `Open part ${row.plate} of ${row.title} in the reader`;
  const menuAria = `More actions for ${row.title}`;
  const markLabel = read || pendingRow ? 'Mark unread' : 'Mark read';
  return (
    <div class={justArrived ? 'irow-wrap irow-wrap--in' : 'irow-wrap'} data-row-id={row.id}>
      <div class="irow-clip">
        <article class={rowClass}>
          <a
            class={plateClass}
            href={row.readerHref}
            aria-label={pendingRow ? undefined : plateAria}
            aria-disabled={pendingRow ? 'true' : undefined}
          >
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
            {failedMessage !== null && (
              <div class="notice notice--failure" role="alert">
                <span class="notice__sq" aria-hidden="true" />
                <span class="notice__body">
                  {failedMessage}
                  <span class="notice__actions">
                    <button
                      type="button"
                      class="btn btn--quiet btn--sm"
                      data-row-action="retry"
                      data-row-id={row.id}
                    >
                      Retry
                    </button>
                  </span>
                </span>
              </div>
            )}
          </div>
          <span class="irow__actions">
            <a
              class="link--quiet"
              href={row.sourceHref}
              target="_blank"
              rel="noopener noreferrer"
              aria-label="Open at source (opens the source site in a new tab)"
            >
              Open at source
            </a>
            <span class="fact__sep" aria-hidden="true">
              ·
            </span>
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              data-row-action={read || pendingRow ? 'mark-unread' : 'mark-read'}
              data-row-id={row.id}
            >
              {markLabel}
            </button>
            <span class="fact__sep" aria-hidden="true">
              ·
            </span>
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              data-row-action="drop"
            >
              Drop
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
                  class="menu-item"
                  type="button"
                  role="menuitem"
                  data-menu-action={read || pendingRow ? 'mark-unread' : 'mark-read'}
                >
                  {markLabel}
                </button>
                <button
                  class="menu-item menu-item--danger"
                  type="button"
                  role="menuitem"
                  data-menu-action="drop"
                >
                  Drop from my shelves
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

function Roll() {
  const current = model.value;
  const f = filters.value;
  const failedMap = failed.value;
  const pendingSet = pending.value;
  if (current === null) return <SkeletonRows count={9} />;

  // The URL's forced state (preview harness) survives the island takeover.
  const forced = new URLSearchParams(window.location.search).get('state');
  if (forced === 'empty' || forced === 'all-read') {
    return (
      <div class="empty" role="status">
        <p class="empty__title">Nothing new.</p>
        <p class="empty__hint">
          {current.issue.watched} stories are being watched. The next check runs in{' '}
          {current.issue.nextCheckMin} minutes.
        </p>
        <div class="empty__actions">
          <button type="button" class="btn btn--primary" data-row-action="check-now">
            Check now
          </button>
          <a class="link" href="/library">
            Open the library
          </a>
        </div>
      </div>
    );
  }

  const noRows = current.groups.length === 0;
  const filteredGroups = current.groups
    .map((g) => ({ label: g.label, rows: sortRows(g.rows.filter((r) => rowMatches(r, f)), f.sort) }))
    .filter((g) => g.rows.length > 0);
  const filtersActive = f.q.trim().length > 0 || f.source !== 'all' || f.unread;
  const resume = current.resume;
  const q = f.q.trim().toLowerCase();
  const resumeVisible =
    resume !== null && (q.length === 0 || resume.title.toLowerCase().includes(q));

  if (noRows) {
    return (
      <div class="empty" role="status">
        <p class="empty__title">Nothing new.</p>
        <p class="empty__hint">
          {current.issue.watched} stories are being watched. The next check runs in{' '}
          {current.issue.nextCheckMin} minutes.
        </p>
        <div class="empty__actions">
          <button type="button" class="btn btn--primary" data-row-action="check-now">
            Check now
          </button>
          <a class="link" href="/library">
            Open the library
          </a>
        </div>
      </div>
    );
  }

  return (
    <>
      {resumeVisible && resume !== null && (
        <>
          <h2 class="grp-h">Continue</h2>
          <Row
            row={resume}
            isPending={pendingSet.has(resume.id)}
            failedMessage={failedMap[resume.id] ?? null}
            justArrived={arrived.value === resume.id}
          />
        </>
      )}
      {filteredGroups.length === 0 && filtersActive ? (
        <div class="empty" role="status">
          <p class="empty__title">No stories match.</p>
          <p class="empty__hint">The filters are narrowing the issue to nothing.</p>
          <div class="empty__actions">
            <button type="button" class="btn btn--secondary" onClick={clearFilters}>
              Clear filters
            </button>
          </div>
        </div>
      ) : (
        filteredGroups.map((group) => (
          <div key={group.label}>
            <h2 class="grp-h">{group.label}</h2>
            {group.rows.map((row) => (
              <Row
                key={row.id}
                row={row}
                isPending={pendingSet.has(row.id)}
                failedMessage={failedMap[row.id] ?? null}
                justArrived={arrived.value === row.id}
              />
            ))}
          </div>
        ))
      )}
    </>
  );
}
