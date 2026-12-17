/** The Work island: it owns the page after mount — status, rating, pinned,
 * archive policy and notes as optimistic controls with rollback and a
 * toast; the sources ("Also on") with add, promote, enable and remove
 * (undo re-adds); the chapter list paging in place from the API, filtered
 * to unread, with mark read / unread and "mark everything up to here
 * read". Its rendering matches the server's markup: same classes, same
 * shape, so taking over is invisible.
 */

import { render } from 'preact';
import { signal } from '@preact/signals';
import { get, post, del, ApiError } from '../runtime/api';
import { cacheUrlsOnDevice, supportsDeviceCache } from '../runtime/pwa';
import { toast, toastError } from '../runtime/toast';
import { optimistic, run, describeError } from '../runtime/action';
import type { IslandFactory } from '../runtime/mount';

interface WorkHead {
  id: string;
  title: string;
  author: string;
  description: string;
  kind: string;
  publishStatus: string;
}

interface LibraryState {
  status: string;
  rating: number;
  pinned: boolean;
  notes: string;
  archivePolicy: string;
  readCount: number;
  chapterCount: number;
  unreadCount: number;
  cachedCount: number;
  dropped: boolean;
}

interface ResumeData {
  href: string;
  chapterTitle: string | null;
  part: string;
  pct: number;
}

interface SourceData {
  id: string;
  lead: string;
  label: string;
  url: string;
  primary: boolean;
  enabled: boolean;
  tone: string;
  health: string;
  error: string;
}

interface ChapterData {
  id: string;
  plate: string;
  title: string;
  href: string;
  read: boolean;
  cached: boolean;
  facts: string[];
  minorAt: number | null;
  failOnRead: boolean;
}

interface ChapterList {
  rows: ChapterData[];
  total: number;
  shown: number;
}

interface Endpoints {
  base: string;
  chapters: string;
  readThrough: string;
  sources: string;
  sourceBase: string;
  chapterBase: string;
  archive: string;
  drop: string;
  restore: string;
  remove: string;
  events: string;
}

interface WorkData {
  preview: boolean;
  work: WorkHead;
  library: LibraryState;
  resume: ResumeData | null;
  sources: SourceData[];
  chapters: ChapterList;
  endpoints: Endpoints;
}

/** A chapter item as `/api/v2/works/{id}/chapters` returns it. */
interface ApiChapter {
  id: number;
  ch_number: number | null;
  title: string | null;
  ord: number;
  read: boolean;
  has_content: boolean;
  published_at: string | null;
  word_count: number | null;
  page_count: number | null;
}

/** A source as `/api/v2/works/{id}/sources` returns it. */
interface ApiSource {
  id: number;
  provider: string;
  url: string;
  is_primary: boolean;
  enabled: boolean;
  health: string;
  last_error: string;
}

const model = signal<WorkData | null>(null);
const lib = signal<LibraryState | null>(null);
const sources = signal<SourceData[]>([]);
const chapters = signal<ChapterData[]>([]);
const chaptersTotal = signal<number>(0);
const unreadOnly = signal<boolean>(false);
const pending = signal<ReadonlySet<string>>(new Set());
const failed = signal<Readonly<Record<string, string>>>({});
const notesEditing = signal<boolean>(false);
const loadingMore = signal<boolean>(false);
const sourcesBusy = signal<string>('');

/** The full chapter list from the API, fetched once and sliced for "Show
 * more"; also the truth "read through" marks against. */
let allChapters: ApiChapter[] | null = null;

const STATUS_OPTIONS: readonly (readonly [string, string])[] = [
  ['reading', 'Reading'],
  ['caught_up', 'Caught up'],
  ['plan_to_read', 'Plan to read'],
  ['on_hold', 'On hold'],
  ['dropped', 'Dropped'],
  ['finished', 'Finished'],
];

const POLICY_OPTIONS: readonly (readonly [string, string])[] = [
  ['none', 'Nothing'],
  ['new', 'New chapters'],
  ['all', 'Everything'],
];

/** The source names and lead colours, as the server words them; a custom
 * provider falls back to its host. */
const PROVIDER_LABELS: Readonly<Record<string, string>> = {
  royalroad: 'Royal Road',
  spacebattles: 'SpaceBattles',
  sufficientvelocity: 'Sufficient Velocity',
  questionablequesting: 'Questionable Questing',
  archiveofourown: 'Archive of Our Own',
  fanfictionnet: 'FanFiction.net',
  noveldex: 'NovelDex',
  dreamytranslations: 'Dreamy',
  mangadex: 'MangaDex',
  atsu: 'atsu.moe',
};

const HEALTH_FACTS: Readonly<Record<string, readonly [string, string]>> = {
  restricted: ['login required', 'degraded'],
  blocked: ['blocked', 'degraded'],
  rate_limited: ['rate limited', 'degraded'],
  not_found: ['missing', 'failure'],
  gone: ['gone', 'failure'],
  error: ['failing', 'failure'],
};

export const workIsland: IslandFactory = (root, data) => {
  const initial = data as WorkData;
  model.value = initial;
  lib.value = initial.library;
  sources.value = initial.sources;
  chapters.value = initial.chapters.rows;
  chaptersTotal.value = initial.chapters.total;
  unreadOnly.value = false;
  notesEditing.value = false;
  pending.value = new Set();
  failed.value = {};
  allChapters = null;
  root.replaceChildren();
  render(<WorkPage />, root);

  const onClick = (event: MouseEvent): void => {
    const target = event.target as Element | null;
    const action = target?.closest<HTMLElement>('[data-work-action]');
    if (action !== null && action !== undefined) {
      handleWorkAction(action.getAttribute('data-work-action') ?? '');
      return;
    }
    const chapterAction = target?.closest<HTMLElement>('[data-chapter-action]');
    if (chapterAction !== null && chapterAction !== undefined) {
      const id = chapterAction.getAttribute('data-chapter-id') ?? '';
      handleChapterAction(chapterAction.getAttribute('data-chapter-action') ?? '', id);
      return;
    }
    const sourceAction = target?.closest<HTMLElement>('[data-menu-action]');
    if (sourceAction !== null && sourceAction !== undefined) {
      const menu = sourceAction.getAttribute('data-menu-action') ?? '';
      if (menu.startsWith('source-')) {
        const row = sourceAction.closest<HTMLElement>('[data-source-id]');
        handleSourceAction(menu, row?.getAttribute('data-source-id') ?? '');
        return;
      }
      const chapterRow = sourceAction.closest<HTMLElement>('[data-chapter-id]');
      handleChapterAction(menu, chapterRow?.getAttribute('data-chapter-id') ?? '');
      return;
    }
    const more = target?.closest<HTMLElement>('[data-more-chapters]');
    if (more !== null && more !== undefined) {
      void showMoreChapters();
      return;
    }
    // Click-away closes row menus (the shell handles dialogs and themes).
    for (const menu of document.querySelectorAll<HTMLDetailsElement>('details[data-menu][open]')) {
      if (menu.contains(target)) continue;
      menu.removeAttribute('open');
    }
  };

  const onChange = (event: Event): void => {
    const target = event.target as Element | null;
    if (target?.id === 'work-status') void setStatus((target as HTMLSelectElement).value);
    if (target?.id === 'work-rating') void setRating((target as HTMLSelectElement).value);
    if (target?.id === 'work-pinned') void setPinned((target as HTMLInputElement).checked);
    if (target?.id === 'work-policy') void setPolicy((target as HTMLSelectElement).value);
    if (target?.id === 'work-unread') unreadOnly.value = (target as HTMLInputElement).checked;
  };

  const onAddSource = (event: Event): void => {
    const form = event.target as HTMLFormElement;
    if (!form.matches('[data-add-source]')) return;
    event.preventDefault();
    const input = form.querySelector<HTMLInputElement>('#source-url');
    void addSource(input?.value ?? '', input);
  };

  document.addEventListener('click', onClick);
  document.addEventListener('change', onChange);
  document.addEventListener('submit', onAddSource, true);

  return () => {
    document.removeEventListener('click', onClick);
    document.removeEventListener('change', onChange);
    document.removeEventListener('submit', onAddSource, true);
    render(null, root);
  };
};

// ------------------------------------------------------------- helpers

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

function numericId(rowId: string): number {
  return Number(rowId.replace(/^\D+/, ''));
}

function refreshLocal(): void {
  const current = model.value;
  const currentLib = lib.value;
  if (current === null || currentLib === null) return;
  model.value = { ...current, library: currentLib };
}

/** The part label, as the server words it: whole numbers plain, halves with
 * one decimal, position when the source does not number its parts. */
function partLabel(number: number | null, ord: number): string {
  if (number !== null && Number.isFinite(number)) {
    return Number.isInteger(number) ? String(number) : number.toFixed(1);
  }
  return String(ord + 1);
}

function monthYear(iso: string | null): string | null {
  if (iso === null) return null;
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;
  const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  return `${months[date.getUTCMonth()]} ${date.getUTCFullYear()}`;
}

function thousands(n: number): string {
  return n.toLocaleString('en-US');
}

/** Maps an API chapter item into the row the page renders. */
function toChapterRow(item: ApiChapter, kind: string): ChapterData {
  const plate = partLabel(item.ch_number, item.ord);
  const base = kind === 'comic' ? '/comic' : '/read';
  const facts: string[] = [];
  const date = monthYear(item.published_at);
  if (date !== null) facts.push(date);
  let minorAt: number | null = null;
  if (item.word_count !== null && item.word_count > 0) {
    minorAt = facts.length;
    facts.push(`${thousands(item.word_count)} words`);
  } else if (item.page_count !== null && item.page_count > 0) {
    minorAt = facts.length;
    facts.push(`${item.page_count} pages`);
  }
  if (item.has_content) facts.push('offline copy');
  return {
    id: `c${item.id}`,
    plate,
    title: item.title ?? `Part ${plate}`,
    href: `${base}/${item.id}`,
    read: item.read,
    cached: item.has_content,
    facts,
    minorAt,
    failOnRead: false,
  };
}

function mapSource(source: ApiSource): SourceData {
  const health = HEALTH_FACTS[source.health] ?? null;
  let label = PROVIDER_LABELS[source.provider];
  if (label === undefined) {
    try {
      label = new URL(source.url).hostname.replace(/^www\./, '');
    } catch {
      label = source.provider;
    }
  }
  return {
    id: `s${source.id}`,
    lead: leadOf(source.provider),
    label,
    url: source.url,
    primary: source.is_primary,
    enabled: source.enabled,
    tone: health === null ? '' : health[1],
    health: health === null ? '' : health[0],
    error: source.last_error ?? '',
  };
}

function leadOf(provider: string): string {
  const known = [
    'royalroad',
    'spacebattles',
    'sufficientvelocity',
    'questionablequesting',
    'archiveofourown',
  ];
  if (known.includes(provider)) return provider;
  if (provider === 'fanfictionnet') return 'fanfiction';
  if (provider === 'dreamytranslations') return 'dreamy';
  if (provider === 'atsu') return 'atsumoe';
  if (provider === 'noveldex' || provider === 'mangadex') return provider;
  let sum = 0;
  for (let i = 0; i < provider.length; i += 1) sum += provider.charCodeAt(i);
  return `custom-${sum % 4}`;
}

/** The whole work, from the aggregate — after a change that moves chapter
 * truth between sources (a promotion). */
async function refreshAll(): Promise<void> {
  const current = model.value;
  if (current === null) return;
  try {
    const result = await get<Aggregate>(current.endpoints.base);
    if (result.data === null) return;
    const items = result.data.chapters.items as ApiChapter[];
    allChapters = items;
    lib.value = {
      status: result.data.library?.status ?? lib.value?.status ?? 'reading',
      rating: result.data.library?.rating ?? -1,
      pinned: result.data.library?.pinned ?? false,
      notes: result.data.library?.notes ?? '',
      archivePolicy: result.data.library?.archive_policy ?? 'none',
      readCount: result.data.library?.counters.read_count ?? 0,
      chapterCount: result.data.library?.counters.chapter_count ?? items.length,
      unreadCount: result.data.library?.counters.unread_count ?? 0,
      cachedCount: items.filter((item) => item.has_content).length,
      dropped:
        result.data.library?.dropped_at !== null && result.data.library?.dropped_at !== undefined,
    };
    sources.value = (result.data.sources as ApiSource[]).map(mapSource);
    chapters.value = items.slice(0, Math.max(chapters.value.length, 60)).map((item) =>
      toChapterRow(item, current.work.kind),
    );
    chaptersTotal.value = result.data.chapters.total ?? items.length;
    refreshLocal();
  } catch {
    toastError('The work could not be re-read', { detail: 'The page shows what it knew.' });
  }
}

interface Aggregate {
  library: {
    status: string;
    rating: number;
    pinned: boolean;
    notes: string;
    archive_policy: string;
    dropped_at?: string | null;
    counters: { chapter_count: number; unread_count: number; read_count: number };
  } | null;
  sources: ApiSource[];
  chapters: { items: ApiChapter[]; total: number };
}

// ------------------------------------------------------- metadata actions

/** The `/api/v2/works/{id}` base the metadata controls post to. */
function apiBase(): string {
  return model.value?.endpoints.base ?? '/api/v2/works/0';
}

function setStatus(value: string): Promise<void> {
  const current = lib.value;
  if (current === null || current.status === value) return Promise.resolve();
  const previous = current.status;
  lib.value = { ...current, status: value };
  refreshLocal();
  return optimistic({
    attempt: () => post(`${apiBase()}/status`, { status: value }),
    apply: () => {},
    revert: () => {
      const restore = lib.value;
      if (restore !== null) {
        lib.value = { ...restore, status: previous };
        refreshLocal();
      }
    },
    okToast: `Status — ${labelOf(STATUS_OPTIONS, value)}`,
    errToast: 'The status did not change',
  }).then(() => undefined);
}

function setRating(value: string): Promise<void> {
  const current = lib.value;
  if (current === null) return Promise.resolve();
  const rating = Number(value);
  if (current.rating === rating) return Promise.resolve();
  const previous = current.rating;
  lib.value = { ...current, rating };
  refreshLocal();
  return optimistic({
    attempt: () => post(`${apiBase()}/rating`, { rating }),
    apply: () => {},
    revert: () => {
      const restore = lib.value;
      if (restore !== null) {
        lib.value = { ...restore, rating: previous };
        refreshLocal();
      }
    },
    okToast: rating < 0 ? 'Rating cleared' : `Rated ${value}`,
    errToast: 'The rating did not change',
  }).then(() => undefined);
}

function setPinned(pinned: boolean): Promise<void> {
  const current = lib.value;
  if (current === null) return Promise.resolve();
  const previous = current.pinned;
  lib.value = { ...current, pinned };
  refreshLocal();
  return optimistic({
    attempt: () => post(`${apiBase()}/pinned`, { pinned }),
    apply: () => {},
    revert: () => {
      const restore = lib.value;
      if (restore !== null) {
        lib.value = { ...restore, pinned: previous };
        refreshLocal();
      }
      syncPinnedControl(previous);
    },
    okToast: pinned ? 'Pinned to the top of the shelf' : 'Unpinned',
    errToast: 'The pin did not change',
    undo: {
      run: () => setPinned(previous),
    },
  }).then(() => {
    syncPinnedControl(lib.value?.pinned ?? previous);
  });
}

/** The checkbox is the truth on screen; after a rollback it has to say so. */
function syncPinnedControl(pinned: boolean): void {
  const box = document.getElementById('work-pinned') as HTMLInputElement | null;
  if (box !== null) box.checked = pinned;
}

function setPolicy(value: string): Promise<void> {
  const current = lib.value;
  if (current === null || current.archivePolicy === value) return Promise.resolve();
  const previous = current.archivePolicy;
  lib.value = { ...current, archivePolicy: value };
  refreshLocal();
  return optimistic({
    attempt: () => post(`${apiBase()}/archive-policy`, { policy: value }),
    apply: () => {},
    revert: () => {
      const restore = lib.value;
      if (restore !== null) {
        lib.value = { ...restore, archivePolicy: previous };
        refreshLocal();
      }
    },
    okToast: `Offline copies — ${labelOf(POLICY_OPTIONS, value)}`,
    errToast: 'The policy did not change',
  }).then(() => undefined);
}

function labelOf(options: readonly (readonly [string, string])[], value: string): string {
  return options.find(([key]) => key === value)?.[1] ?? value;
}

async function archiveNow(): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const button = document.querySelector<HTMLButtonElement>('[data-work-action="archive-now"]');
  const label = button?.textContent ?? 'Download';
  if (button !== null) {
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
    button.textContent = 'Fetching…';
  }
  const result = await run({
    attempt: () => post(current.endpoints.archive, {}),
    okToast: 'Fetching what the work is missing',
    errToast: 'The download could not start',
  });
  if (result.ok) {
    toast('info', 'Offline copies are being fetched', {
      detail: 'Chapters wear their offline copy as it lands.',
    });
  }
  if (button !== null) {
    button.disabled = false;
    button.removeAttribute('aria-busy');
    button.textContent = label;
  }
}

async function cacheOnDevice(): Promise<void> {
  const current = model.value;
  if (current === null) return;
  if (!supportsDeviceCache()) {
    toastError('Device storage needs HTTPS or localhost', {
      detail: 'Open webfictionpoller over HTTPS to save chapters on this device.',
    });
    return;
  }
  const button = document.querySelector<HTMLButtonElement>('[data-work-action="cache-device"]');
  const label = button?.textContent ?? 'Save to this device';
  if (button !== null) {
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
    button.textContent = 'Preparing…';
  }
  try {
    const all = await ensureAllChapters();
    const base = current.work.kind === 'comic' ? '/comic' : '/read';
    const chapterUrls = all
      .filter((item) => item.has_content)
      .map((item) => `${base}/${item.id}`);
    const urls = [window.location.pathname, ...chapterUrls];
    if (chapterUrls.length === 0) {
      toast('info', 'No server-downloaded chapters to cache yet', {
        detail: 'Download chapters first, then save them to this device.',
      });
      return;
    }
    const result = await cacheUrlsOnDevice(urls, ({ done, total }) => {
      if (button !== null) button.textContent = `Saving ${done}/${total}…`;
    });
    if (result.failed === 0) {
      toast('ok', `Saved ${chapterUrls.length} ${chapterUrls.length === 1 ? 'chapter' : 'chapters'} on this device`, {
        detail: 'Readable offline in the app even without signal.',
        timeoutMs: 5000,
      });
      if (button !== null) button.textContent = 'Saved on this device';
    } else {
      toastError(`Saved ${result.cached} of ${urls.length} items on this device`, {
        detail: `${result.failed} could not be fetched; tap again to retry.`,
      });
      if (button !== null) button.textContent = label;
    }
  } catch (err) {
    toastError('Could not save on this device', { detail: describeError(err) });
    if (button !== null) button.textContent = label;
  } finally {
    if (button !== null) {
      button.disabled = false;
      button.removeAttribute('aria-busy');
    }
  }
}

function notesEdit(): void {
  const editor = document.querySelector<HTMLTextAreaElement>('#work-notes');
  if (editor !== null) editor.value = lib.value?.notes ?? '';
  notesEditing.value = true;
}

function notesCancel(): void {
  notesEditing.value = false;
}

async function notesSave(): Promise<void> {
  const current = lib.value;
  if (current === null) return;
  const editor = document.querySelector<HTMLTextAreaElement>('#work-notes');
  const notes = editor?.value ?? current.notes;
  if (notes === current.notes) {
    notesEditing.value = false;
    return;
  }
  const previous = current.notes;
  lib.value = { ...current, notes };
  notesEditing.value = false;
  await optimistic({
    attempt: () => post(`${apiBase()}/notes`, { notes }),
    apply: () => {},
    revert: () => {
      const restore = lib.value;
      if (restore !== null) {
        lib.value = { ...restore, notes: previous };
        refreshLocal();
      }
    },
    okToast: 'Notes saved',
    errToast: 'The notes did not save',
  });
}

// --------------------------------------------------------- source actions

async function addSource(url: string, input?: HTMLInputElement | null): Promise<void> {
  const current = model.value;
  const trimmed = url.trim();
  if (current === null || trimmed.length === 0) {
    input?.focus();
    return;
  }
  sourcesBusy.value = trimmed;
  const result = await run({
    attempt: () => post(current.endpoints.sources, { url: trimmed }),
    okToast: 'Source added',
    errToast: 'The source could not be added',
  });
  sourcesBusy.value = '';
  if (result.ok) {
    if (input !== undefined && input !== null) input.value = '';
    await refreshAll();
  }
}

async function removeSource(sourceId: string): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const removed = sources.value.find((source) => source.id === sourceId);
  if (removed === undefined) return;
  const previous = sources.value;
  sources.value = previous.filter((source) => source.id !== sourceId);
  const result = await run({
    attempt: () => del(`${current.endpoints.sourceBase}/${numericId(sourceId)}`),
    okToast: false,
    errToast: false,
  });
  if (!result.ok) {
    sources.value = previous;
    toastError('The source could not be removed', {
      detail: describeError(result.error),
    });
    return;
  }
  toast('ok', `Removed the ${removed.label} location`, {
    timeoutMs: 8000,
    coalesce: { key: 'source-removed' },
    actions: [
      {
        label: 'Undo',
        run: () => {
          void (async () => {
            try {
              await post(current.endpoints.sources, { url: removed.url });
              await refreshAll();
              toast('ok', 'The location is back', { coalesce: { key: 'source-undo' } });
            } catch (err) {
              toastError('The location could not be brought back', { detail: describeError(err) });
            }
          })();
        },
      },
    ],
  });
  // Removing the primary moves the chapter list to another source.
  if (removed.primary) await refreshAll();
}

async function promoteSource(sourceId: string): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const previous = sources.value;
  sources.value = previous.map((source) => ({
    ...source,
    primary: source.id === sourceId,
  }));
  const result = await run({
    attempt: () => post(`${current.endpoints.sourceBase}/${numericId(sourceId)}/promote`, {}),
    okToast: false,
    errToast: false,
  });
  if (!result.ok) {
    sources.value = previous;
    toastError('The source could not be promoted', { detail: describeError(result.error) });
    return;
  }
  toast('ok', 'The chapter list now follows this location', {
    coalesce: { key: 'source-promoted' },
  });
  await refreshAll();
}

async function toggleSource(sourceId: string): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const target = sources.value.find((source) => source.id === sourceId);
  if (target === undefined) return;
  const enable = !target.enabled;
  const previous = sources.value;
  sources.value = previous.map((source) =>
    source.id === sourceId ? { ...source, enabled: enable } : source,
  );
  const result = await run({
    attempt: () =>
      post(`${current.endpoints.sourceBase}/${numericId(sourceId)}/${enable ? 'enable' : 'disable'}`, {}),
    okToast: false,
    errToast: false,
  });
  if (!result.ok) {
    sources.value = previous;
    toastError('The source did not change', { detail: describeError(result.error) });
    return;
  }
  toast('ok', enable ? `Checking ${target.label} again` : `${target.label} is not checked any more`, {
    coalesce: { key: 'source-toggle' },
  });
}

// -------------------------------------------------------- chapter actions

/** The full chapter list, fetched once; "Show more" and read-through both
 * work from it. */
async function ensureAllChapters(): Promise<ApiChapter[]> {
  const current = model.value;
  if (current === null) return [];
  if (allChapters !== null) return allChapters;
  const result = await get<{ items: ApiChapter[]; total: number }>(current.endpoints.chapters);
  allChapters = result.data?.items ?? [];
  return allChapters;
}

async function showMoreChapters(): Promise<void> {
  const current = model.value;
  if (current === null || loadingMore.value) return;
  loadingMore.value = true;
  try {
    const all = await ensureAllChapters();
    const kind = current.work.kind;
    const next = all.slice(0, chapters.value.length + 60).map((item) => toChapterRow(item, kind));
    chapters.value = next;
    chaptersTotal.value = all.length;
  } catch (err) {
    toastError('The chapters could not be read', { detail: describeError(err) });
  } finally {
    loadingMore.value = false;
  }
}

function setPending(id: string, on: boolean): void {
  const next = new Set(pending.value);
  if (on) next.add(id);
  else next.delete(id);
  pending.value = next;
}

function setFailed(id: string, message: string | null): void {
  const next: Record<string, string> = { ...failed.value };
  if (message === null) delete next[id];
  else next[id] = message;
  failed.value = next;
}

/** Moves the counters by a known delta after an optimistic flip, so the
 * page's figures stay true without a round trip. */
function bumpCounts(readDelta: number): void {
  const currentLib = lib.value;
  if (currentLib === null || readDelta === 0) return;
  lib.value = {
    ...currentLib,
    readCount: Math.max(0, currentLib.readCount + readDelta),
    unreadCount: Math.max(0, currentLib.unreadCount - readDelta),
  };
  refreshLocal();
}

async function markRead(rowId: string, read: boolean): Promise<void> {
  const current = model.value;
  const row = chapters.value.find((chapter) => chapter.id === rowId);
  if (current === null || row === undefined || pending.value.has(rowId)) return;
  if (read && row.failOnRead) {
    setFailed(rowId, 'The server refused the change — the chapter is not marked.');
    return;
  }
  const previous = row.read;
  const delta = previous === read ? 0 : read ? 1 : -1;
  setFailed(rowId, null);
  setPending(rowId, true);
  const id = numericId(rowId);
  const endpoint = `${current.endpoints.chapterBase}/${id}/${read ? 'read' : 'unread'}`;
  const result = await run({
    attempt: () => post(endpoint, {}),
    okToast: false,
    errToast: false,
    confirmed: () => {
      setPending(rowId, false);
      chapters.value = chapters.value.map((chapter) =>
        chapter.id === rowId ? { ...chapter, read } : chapter,
      );
      if (allChapters !== null) {
        allChapters = allChapters.map((item) => (item.id === id ? { ...item, read } : item));
      }
      bumpCounts(delta);
      toast('ok', read ? `Marked read — ${row.title}` : `Marked unread — ${row.title}`, {
        timeoutMs: 4200,
        coalesce: {
          key: read ? 'chapter-read' : 'chapter-unread',
          tally: (n) => `Marked ${n} chapters ${read ? 'read' : 'unread'}`,
        },
        actions: read
          ? [
              {
                label: 'Undo',
                run: () => void markRead(rowId, false),
              },
            ]
          : undefined,
      });
    },
    rollback: () => {
      setPending(rowId, false);
      chapters.value = chapters.value.map((chapter) =>
        chapter.id === rowId ? { ...chapter, read: previous } : chapter,
      );
      setFailed(rowId, 'The server refused the change — the chapter is not marked.');
      toastError('webfictionpoller could not reach the server', {
        detail: 'The chapter was not marked.',
        coalesce: { key: 'unreachable' },
      });
    },
  });
  void result;
}

/** Marks every chapter up to and including this one read. */
async function readThrough(rowId: string): Promise<void> {
  const current = model.value;
  if (current === null) return;
  const id = numericId(rowId);
  try {
    const all = await ensureAllChapters();
    const index = all.findIndex((item) => item.id === id);
    if (index < 0) return;
    const target = all[index];
    if (target === undefined) return;
    const targets = all.slice(0, index + 1).filter((item) => !item.read);
    if (targets.length === 0) {
      toast('info', 'Everything up to here is read already');
      return;
    }
    const targetIds = new Set(targets.map((item) => `c${item.id}`));
    for (const item of targets) setPending(`c${item.id}`, true);
    const snapshot = chapters.value;
    const result = await run({
      attempt: () => post(current.endpoints.readThrough, { chapter_id: id }),
      okToast: false,
      errToast: false,
      confirmed: () => {
        const cut = target.ord;
        allChapters =
          allChapters?.map((item) => (item.ord <= cut ? { ...item, read: true } : item)) ?? null;
        chapters.value = chapters.value.map((chapter) =>
          targetIds.has(chapter.id) ? { ...chapter, read: true } : chapter,
        );
        for (const item of targets) setPending(`c${item.id}`, false);
        bumpCounts(targets.length);
        toast('ok', `Marked ${targets.length} ${targets.length === 1 ? 'chapter' : 'chapters'} read`, {
          timeoutMs: 8000,
          coalesce: { key: 'chapter-read', count: targets.length, tally: (n) => `Marked ${n} chapters read` },
          actions: [
            {
              label: 'Undo',
              run: () => {
                void (async () => {
                  for (const item of targets) {
                    try {
                      await post(`${current.endpoints.chapterBase}/${item.id}/unread`, {});
                    } catch {
                      // The undo goes on; the re-read below reports the truth.
                    }
                  }
                  await refreshAll();
                })();
              },
            },
          ],
        });
      },
      rollback: () => {
        for (const item of targets) setPending(`c${item.id}`, false);
        chapters.value = snapshot;
        toastError('Nothing was marked — the server refused the change', {
          detail: 'Every chapter is exactly as it was.',
        });
      },
    });
    void result;
  } catch (err) {
    toastError('The chapters could not be read', { detail: describeError(err) });
  }
}

function setDropped(next: boolean): Promise<void> {
  const current = model.value;
  const currentLib = lib.value;
  if (current === null || currentLib === null || currentLib.dropped === next) {
    return Promise.resolve();
  }
  const previous = currentLib.dropped;
  const endpoint = next ? current.endpoints.drop : current.endpoints.restore;
  const opposite = next ? current.endpoints.restore : current.endpoints.drop;
  lib.value = { ...currentLib, dropped: next };
  refreshLocal();
  return run({
    attempt: () => post(endpoint, {}),
    rollback: () => {
      const restore = lib.value;
      if (restore !== null) {
        lib.value = { ...restore, dropped: previous };
        refreshLocal();
      }
    },
    okToast: next
      ? `${current.work.title} dropped from your shelves`
      : `${current.work.title} restored to your shelves`,
    errToast: next ? 'The serial could not be dropped' : 'The serial could not be restored',
    undo: {
      run: async () => {
        await post(opposite, {});
        const cur = lib.value;
        if (cur !== null) {
          lib.value = { ...cur, dropped: previous };
          refreshLocal();
        }
      },
    },
  }).then(() => undefined);
}

function stopTracking(): void {
  const current = model.value;
  if (current === null) return;
  const result = run({
    attempt: () => del(current.endpoints.remove),
    okToast: false,
    errToast: false,
    confirmed: () => {
      toast('ok', `${current.work.title} is no longer tracked`, {
        detail: 'Its chapters and offline copies are deleted.',
      });
      window.location.assign('/library');
    },
    rollback: () => {
      toastError('The serial could not be removed', {
        detail: 'It is still on the shelf; the log says what failed.',
      });
    },
  });
  void result;
}

// --------------------------------------------------------------- actions

function handleWorkAction(action: string): void {
  switch (action) {
    case 'archive-now':
      void archiveNow();
      break;
    case 'cache-device':
      void cacheOnDevice();
      break;
    case 'notes-edit':
      notesEdit();
      break;
    case 'notes-cancel':
      notesCancel();
      break;
    case 'notes-save':
      void notesSave();
      break;
    case 'drop':
      void setDropped(true);
      break;
    case 'restore':
      void setDropped(false);
      break;
    case 'remove':
      stopTracking();
      break;
    default:
      break;
  }
}

function handleChapterAction(action: string, rowId: string): void {
  if (rowId.length === 0) return;
  switch (action) {
    case 'mark-read':
    case 'retry':
      void markRead(rowId, true);
      break;
    case 'mark-unread':
      void markRead(rowId, false);
      break;
    case 'read-through':
      void readThrough(rowId);
      break;
    default:
      break;
  }
}

function handleSourceAction(action: string, sourceId: string): void {
  if (sourceId.length === 0) return;
  switch (action) {
    case 'source-remove':
      void removeSource(sourceId);
      break;
    case 'source-promote':
      void promoteSource(sourceId);
      break;
    case 'source-toggle':
      void toggleSource(sourceId);
      break;
    default:
      break;
  }
}

// ------------------------------------------------------------------ view

function ChevronGlyph() {
  return (
    <svg
      class="select__glyph glyph"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.5"
      stroke-linecap="square"
      aria-hidden="true"
      focusable="false"
    >
      <path d="m5 9 7 7 7-7" />
    </svg>
  );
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

function SelectControl(props: {
  id: string;
  name: string;
  label: string;
  value: string;
  options: readonly (readonly [string, string])[];
  onChange?: (value: string) => void;
}) {
  return (
    <span class="select-wrap">
      <select
        class="select"
        id={props.id}
        name={props.name}
        aria-label={props.label}
        onChange={(e) => props.onChange?.((e.target as HTMLSelectElement).value)}
      >
        {props.options.map(([key, text]) => (
          <option value={key} selected={key === props.value}>
            {text}
          </option>
        ))}
      </select>
      <ChevronGlyph />
    </span>
  );
}

function FactSegments({ row }: { row: ChapterData }) {
  const last = row.facts.length - 1;
  return row.facts.map((fact, i) => (
    <span class={row.minorAt === i ? 'dotted__item fact__minor' : 'dotted__item'} key={`s${i}`}>
      <span>{fact}</span>
      {i < last && (
        <span class="fact__sep" aria-hidden="true" key="sep">
          ·
        </span>
      )}
    </span>
  ));
}

/** One fact of a dotted line, with the dot that follows it inside the
 * same element: a line that wraps never opens with the dot. */
function Dot({ className, children }: { className?: string; children: string }) {
  return (
    <span>
      <span class={className}>{children}</span>
      <span class="fact__sep" aria-hidden="true">
        ·
      </span>
    </span>
  );
}

function ResumeBand({ resume, title }: { resume: ResumeData; title: string }) {
  const aria = `Continue ${title} — part ${resume.part}`;
  return (
    <div class="sect">
      <div class="resume-band">
        <Dot className="resume-band__lead">Continue reading</Dot>
        <Dot>{`part ${resume.part}`}</Dot>
        {resume.chapterTitle !== null && (
          <Dot className="resume-band__title">{resume.chapterTitle}</Dot>
        )}
        <span class="resume-band__pct">{resume.pct}% in</span>
        <a class="btn btn--primary" href={resume.href} aria-label={aria}>
          Open part
        </a>
      </div>
    </div>
  );
}

function ReadingSection({ state }: { state: LibraryState }) {
  const ratings: (readonly [string, string])[] = [['-1', 'Unrated']];
  for (let value = 1; value <= 10; value += 0.5) {
    const text = Number.isInteger(value) ? String(value) : value.toFixed(1);
    ratings.push([text, text]);
  }
  const notesEmpty = state.notes.trim().length === 0;
  return (
    <div class="sect">
      <h2 class="grp-h">Your reading</h2>
      <div class="fieldrows">
        <div class="fieldrow">
          <span class="fieldrow__label">Status</span>
          <div class="fieldrow__control">
            <SelectControl
              id="work-status"
              name="status"
              label="Reading status"
              value={state.status}
              options={STATUS_OPTIONS}
              onChange={(value) => void setStatus(value)}
            />
          </div>
        </div>
        <div class="fieldrow">
          <span class="fieldrow__label">Rating</span>
          <div class="fieldrow__control">
            <SelectControl
              id="work-rating"
              name="rating"
              label="Rating"
              value={state.rating < 0 ? '-1' : state.rating.toFixed(1)}
              options={ratings}
              onChange={(value) => void setRating(value)}
            />
          </div>
        </div>
        <div class="fieldrow">
          <span class="fieldrow__label">Pinned</span>
          <div class="fieldrow__control">
            <label class="checkbox checkbox--lg" for="work-pinned">
              <input
                class="checkbox__box"
                id="work-pinned"
                name="pinned"
                type="checkbox"
                checked={state.pinned}
              />
              Pinned to the top
            </label>
          </div>
        </div>
        <div class="fieldrow">
          <span class="fieldrow__label">Keep offline</span>
          <div class="fieldrow__control">
            <SelectControl
              id="work-policy"
              name="policy"
              label="Offline archive policy"
              value={state.archivePolicy}
              options={POLICY_OPTIONS}
              onChange={(value) => void setPolicy(value)}
            />
            <button
              type="button"
              class="btn btn--secondary btn--sm"
              data-work-action="archive-now"
              disabled={state.archivePolicy === 'none'}
            >
              Download what is missing
            </button>
            {state.cachedCount > 0 && (
              <button
                type="button"
                class="btn btn--quiet btn--sm"
                data-work-action="cache-device"
              >
                Save to this device
              </button>
            )}
          </div>
        </div>
        <div class="fieldrow">
          <span class="fieldrow__label">Notes</span>
          <div class="fieldrow__control">
            <div class="notes" data-notes-root>
              <p class="notes__text" data-notes-text hidden={notesEmpty}>
                {state.notes}
              </p>
              <span class="notes__empty" data-notes-empty hidden={!notesEmpty}>
                —
              </span>
              <div class="notes__actions">
                <button type="button" class="btn btn--quiet btn--sm" data-work-action="notes-edit">
                  Edit
                </button>
              </div>
              <div class="notes__editor" data-notes-editor hidden={!notesEditing.value}>
                <textarea
                  class="textarea"
                  id="work-notes"
                  name="notes"
                  aria-label="Notes"
                  maxLength={10240}
                  value={state.notes}
                />
                <div class="notes__buttons">
                  <button type="button" class="btn btn--primary btn--sm" data-work-action="notes-save">
                    Save
                  </button>
                  <button type="button" class="btn btn--quiet btn--sm" data-work-action="notes-cancel">
                    Cancel
                  </button>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

function SourceRow({ source }: { source: SourceData }) {
  const menuAria = `Actions for the ${source.label} location`;
  const openAria = `Open ${source.label} at source (opens the source site in a new tab)`;
  const markLabel = source.primary ? 'Primary' : 'Make primary';
  return (
    <div class="src-row" data-source-id={source.id}>
      <span class="sq" data-lead={source.lead} aria-hidden="true" />
      <span class="src-row__label">
        {source.label}
        {source.primary && <span class="src-row__primary">primary</span>}
      </span>
      {source.health.length > 0 && (
        <span class="src-row__health" data-tone={source.tone}>
          {source.health}
        </span>
      )}
      {!source.enabled && <span class="src-row__health">not checked</span>}
      <span class="src-row__actions">
        <a class="link--quiet" href={source.url} target="_blank" rel="noopener noreferrer" aria-label={openAria}>
          Open at source
        </a>
        <div class="src-row__menu">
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
                href={source.url}
                target="_blank"
                rel="noopener noreferrer"
              >
                Open at source
              </a>
              <button class="menu-item" type="button" role="menuitem" data-menu-action="source-promote">
                {markLabel}
              </button>
              <button class="menu-item" type="button" role="menuitem" data-menu-action="source-toggle">
                {source.enabled ? 'Disable' : 'Enable'}
              </button>
              <button
                class="menu-item menu-item--danger"
                type="button"
                role="menuitem"
                data-menu-action="source-remove"
              >
                Remove
              </button>
            </div>
          </details>
        </div>
      </span>
    </div>
  );
}

function SourcesSection({ list }: { list: SourceData[] }) {
  return (
    <div class="sect">
      <h2 class="grp-h">Also on</h2>
      <div class="sources">
        {list.map((source) => (
          <SourceRow key={source.id} source={source} />
        ))}
        {list.length === 0 && <p class="fact">Nowhere yet — the first check has not come back.</p>}
      </div>
      <form class="addsource" method="post" action="#" data-add-source>
        <span class="addline__field">
          <input
            class="input"
            id="source-url"
            name="url"
            type="text"
            placeholder="Paste another location of this work"
            aria-label="Address of an alternate source"
            autocomplete="off"
          />
        </span>
        <button class="btn btn--secondary" type="submit">
          Add a source
        </button>
      </form>
    </div>
  );
}

function ChapterRowView({ row, isPending, failedMessage }: { row: ChapterData; isPending: boolean; failedMessage: string | null }) {
  const plateClass = `${row.read || isPending ? 'plate plate--read' : 'plate'}${row.plate.length > 3 ? ' plate--long' : ''}`;
  const markLabel = row.read || isPending ? 'Mark unread' : 'Mark read';
  const markAction = row.read || isPending ? 'mark-unread' : 'mark-read';
  const menuAria = `Actions for part ${row.plate}`;
  const plateAria = `Open part ${row.plate} of ${row.title}`;
  const articleClass = isPending
    ? 'irow irow--pending'
    : row.read
      ? 'irow irow--read'
      : 'irow';
  return (
    <div class="irow-wrap" data-chapter-id={row.id}>
      <div class="irow-clip">
        <article class={articleClass}>
          <a
            class={plateClass}
            href={row.href}
            aria-label={isPending ? undefined : plateAria}
            aria-disabled={isPending ? 'true' : undefined}
          >
            {row.plate}
          </a>
          <div class="irow__col">
            <div class="irow__title">
              <a class="irow__title-link" href={row.href}>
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
                      data-chapter-action="retry"
                      data-chapter-id={row.id}
                    >
                      Retry
                    </button>
                  </span>
                </span>
              </div>
            )}
          </div>
          <span class="irow__actions">
            <button
              type="button"
              class="btn btn--quiet btn--sm"
              data-chapter-action={markAction}
              data-chapter-id={row.id}
            >
              {markLabel}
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
                <button class="menu-item" type="button" role="menuitem" data-menu-action={markAction}>
                  {markLabel}
                </button>
                <button class="menu-item" type="button" role="menuitem" data-menu-action="read-through">
                  Mark everything up to here read
                </button>
              </div>
            </details>
          </div>
        </article>
      </div>
    </div>
  );
}

function ChaptersSection() {
  const state = lib.value;
  if (state === null) return null;
  const list = chapters.value.filter((row) => !unreadOnly.value || !row.read);
  const shown = chapters.value.length;
  return (
    <div class="sect">
      <h2 class="grp-h">Chapters</h2>
      <p class="fact chap-count" data-chap-count>
        <Dot>{`${state.readCount} of ${state.chapterCount} read`}</Dot>
        <span data-chap-cached>{`${state.cachedCount} offline`}</span>
      </p>
      <span class="chap-filter">
        <label class="checkbox checkbox--lg" for="work-unread">
          <input class="checkbox__box" id="work-unread" name="unread" type="checkbox" />
          Unread only
        </label>
      </span>
      <div class="chapters" id="work-chapters">
        {list.map((row) => (
          <ChapterRowView
            key={row.id}
            row={row}
            isPending={pending.value.has(row.id)}
            failedMessage={failed.value[row.id] ?? null}
          />
        ))}
        {list.length === 0 && shown > 0 && unreadOnly.value && (
          <div class="empty" role="status">
            <p class="empty__title">Nothing unread.</p>
            <p class="empty__hint">Every chapter here is read.</p>
          </div>
        )}
        {shown === 0 && (
          <div class="empty" role="status">
            <p class="empty__title">No chapters yet.</p>
            <p class="empty__hint">The first check is still fetching the serial's contents.</p>
          </div>
        )}
      </div>
      {shown < chaptersTotal.value && (
        <div class="more-line">
          <button
            type="button"
            class="btn btn--secondary"
            data-more-chapters="1"
            data-shown={shown}
            disabled={loadingMore.value}
          >
            {loadingMore.value ? 'Loading…' : 'Show more'}
          </button>
        </div>
      )}
    </div>
  );
}

function DroppedBand() {
  return (
    <div class="sect">
      <div class="notice notice--degraded" role="status" data-work-dropped>
        <span class="notice__sq" aria-hidden="true" />
        <span class="notice__body">
          Dropped — this serial is not checked for updates, and is off your shelves. Your place and
          what was downloaded are kept.
          <span class="notice__actions">
            <button
              class="btn btn--secondary btn--sm"
              type="button"
              data-work-action="restore"
            >
              Restore to my shelves
            </button>
          </span>
        </span>
      </div>
    </div>
  );
}

function WorkPage() {
  const current = model.value;
  if (current === null) return null;
  const state = lib.value;
  if (state === null) return null;
  return (
    <>
      {state.dropped && <DroppedBand />}
      {current.resume !== null && <ResumeBand resume={current.resume} title={current.work.title} />}
      <ReadingSection state={state} />
      <SourcesSection list={sources.value} />
      <ChaptersSection />
      <div class="sect">
        <h2 class="grp-h">About this serial</h2>
        {current.work.description.trim().length > 0 && <p class="work-desc">{current.work.description}</p>}
        <div class="about-actions">
          {!state.dropped && (
            <button class="btn btn--quiet" type="button" data-work-action="drop">
              Drop from my shelves
            </button>
          )}
          <button class="btn btn--danger" type="button" data-dialog-open="confirm-remove">
            Stop tracking
          </button>
        </div>
      </div>
      <dialog
        class="dialog"
        id="confirm-remove"
        aria-labelledby="confirm-remove-title"
        aria-modal="true"
      >
        <div class="dialog__header">
          <h2 class="dialog__title" id="confirm-remove-title">
            Stop tracking this serial?
          </h2>
        </div>
        <div class="dialog__body">
          <p>
            {`${current.work.title} leaves the library. Its chapters, reading progress and offline copies are deleted. This cannot be undone.`}
          </p>
        </div>
        <div class="dialog__footer">
          <form method="dialog">
            <button class="btn btn--secondary" value="cancel">
              Keep it
            </button>
            <button class="btn btn--danger" type="submit" value="confirm" data-work-action="remove">
              Stop tracking
            </button>
          </form>
        </div>
      </dialog>
    </>
  );
}
