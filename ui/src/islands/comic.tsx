/** The comic island: it owns the behaviours around the server-rendered
 * strip — vertical and paged modes (LTR and RTL) kept per browser, zoom,
 * the neighbours preloaded, progress saved as a fraction and restored as a
 * page, the one explicit mark-read (never on open), and a fetch of the
 * pages that only exist as placeholders, which fill the strip in as they
 * land.
 */

import { run } from '../runtime/action';
import { get, post } from '../runtime/api';
import { isOfflineError, queueOffline } from '../runtime/outbox';
import { cacheUrlsOnDevice } from '../runtime/pwa';
import { toast, toastError } from '../runtime/toast';
import { loadJson, segmented, storeJson } from '../runtime/prefs';
import type { IslandCleanup, IslandFactory } from '../runtime/mount';

interface NeighbourData {
  id: number;
  title: string;
  href: string;
}

interface PageData {
  i: number;
  href: string | null;
  w: number | null;
  h: number | null;
}

interface Endpoints {
  pages: string;
  progress: string;
  read: string;
  unread: string;
  fetch: string;
}

interface ChapterData {
  id: number;
  title: string;
  work: string;
  workHref: string;
  part: string | null;
  progress: number;
  read: boolean;
  sourceHref: string | null;
  prev: NeighbourData | null;
  next: NeighbourData | null;
  pages: PageData[];
  knownPages: number | null;
}

interface ComicData {
  preview: boolean;
  chapter: ChapterData;
  endpoints: Endpoints;
}

const SETTINGS_KEY = 'wf.comic.settings';
const placeKey = (id: number): string => `wf.comic.place.${id}`;
/** The save never reaches 1; the end marks read only through the button. */
const SAVE_CAP = 0.99;
const END_ZONE = 0.985;

/** Mode and zoom, kept per browser like the text reader's type. `r` is the
 * right-to-left paging direction manga reads in. */
const settings = segmented(SETTINGS_KEY, [
  { name: 'cmode', fallback: 'v' },
  { name: 'czoom', fallback: 'w' },
]);

let chapter: ChapterData | null = null;
let endpoints: Endpoints | null = null;
let root: HTMLElement | null = null;
let current = 0;
let unwireSettings: (() => void) | null = null;
let dirty = false;
let atEnd = false;
let warnedSaveFailure = false;
let saveTimer: number | null = null;

// ------------------------------------------------------------- position

function pageTotal(): number {
  if (chapter === null) return 1;
  const listed = chapter.pages.length;
  const known =
    chapter.knownPages !== null && Number.isFinite(chapter.knownPages)
      ? Math.trunc(chapter.knownPages)
      : 0;
  return Math.max(listed, known, 1);
}

function mode(): 'v' | 'p' | 'r' {
  const value = settings.current['cmode'];
  return value === 'p' || value === 'r' ? value : 'v';
}

function paged(): boolean {
  return mode() !== 'v';
}

function maxScroll(): number {
  const doc = document.scrollingElement;
  if (doc === null) return 1;
  return Math.max(doc.scrollHeight - doc.clientHeight, 1);
}

/** In paged terms the fraction is the page; vertically it is the scroll. */
function fractionNow(): number {
  if (paged()) return (current + 1) / pageTotal();
  const doc = document.scrollingElement;
  if (doc === null) return 0;
  return Math.min(Math.max(doc.scrollTop / maxScroll(), 0), 1);
}

function scrollToFraction(fraction: number): void {
  const doc = document.scrollingElement;
  if (doc === null) return;
  doc.scrollTop = fraction * maxScroll();
}

/** Where the reader opens: a locally saved place (e.g. from offline reading)
 * comes first, then the server's fraction — naming a page in paged mode and a
 * scroll in vertical mode. */
function restore(): void {
  if (chapter === null) return;
  const saved = loadJson<Partial<{ fraction: number }>>(placeKey(chapter.id), {});
  const fraction =
    typeof saved.fraction === 'number' && saved.fraction > 0
      ? Math.min(Math.max(saved.fraction, 0), 1)
      : chapter.progress;
  if (paged()) {
    const page = Math.round(fraction * pageTotal()) - 1;
    applyPage(Number.isFinite(page) ? page : 0);
  } else if (fraction > 0) {
    scrollToFraction(fraction);
  }
}

function applyPage(index: number): void {
  if (chapter === null) return;
  const last = Math.max(chapter.pages.length - 1, 0);
  current = Math.min(Math.max(Math.trunc(index), 0), last);
  for (const figure of document.querySelectorAll<HTMLElement>('.comic-page')) {
    const at = Number(figure.getAttribute('data-page') ?? '-1');
    figure.classList.toggle('comic-page--current', at === current);
  }
  for (const node of document.querySelectorAll<HTMLElement>('[data-comic-pos]')) {
    node.textContent = `${current + 1} / ${pageTotal()}`;
  }
  if (paged()) {
    const el = document.querySelector<HTMLElement>('.comic-page--current');
    el?.scrollIntoView({ block: 'start', behavior: 'auto' });
  }
  preloadNeighbours();
  paintProgress();
}

// -------------------------------------------------------------- saving

async function saveProgress(): Promise<void> {
  if (chapter === null || endpoints === null) return;
  const fraction = Math.min(fractionNow(), SAVE_CAP);
  storeJson(placeKey(chapter.id), { fraction });
  dirty = false;
  try {
    await post(endpoints.progress, { progress: fraction });
  } catch (err) {
    if (isOfflineError(err)) {
      queueOffline(`progress:${endpoints.progress}`, endpoints.progress, { progress: fraction });
      if (!warnedSaveFailure) {
        warnedSaveFailure = true;
        toast('info', 'Offline — your place is saved on this device', {
          detail: 'It will sync automatically when you reconnect.',
          timeoutMs: 4000,
          coalesce: { key: 'comic-offline-save' },
        });
      }
      return;
    }
    if (!warnedSaveFailure) {
      warnedSaveFailure = true;
      toastError('Your place could not be saved', {
        detail: 'The server refused the position; reading on will try again.',
      });
    }
  }
}

function scheduleSave(): void {
  dirty = true;
  if (saveTimer !== null) return;
  saveTimer = window.setTimeout(() => {
    saveTimer = null;
    if (dirty) void saveProgress();
  }, 900);
}

function paintProgress(): void {
  if (chapter === null) return;
  const fraction = fractionNow();
  const pct = Math.round(fraction * 100);
  const bar = document.querySelector<HTMLElement>('.reader-bar');
  if (bar !== null) {
    bar.style.setProperty('--reader-progress', `${pct}%`);
    bar.setAttribute('aria-valuenow', String(pct));
  }
  // The end of the last known page promotes the one tap that files the
  // part out. A chapter still listing says nothing yet.
  const allListed = chapter.pages.length >= pageTotal();
  const end = paged() ? allListed && current >= pageTotal() - 1 : fraction >= END_ZONE;
  if (end !== atEnd) {
    atEnd = end;
    const note = document.getElementById('comic-end-note');
    if (note !== null && end) {
      note.textContent = 'You have reached the end. Mark it read when you are done.';
    }
    for (const button of document.querySelectorAll<HTMLButtonElement>(
      '[data-comic-action="mark-read"]',
    )) {
      button.classList.toggle('btn--secondary', !end);
      button.classList.toggle('btn--primary', end);
    }
  }
}

function onScroll(): void {
  if (paged()) return;
  paintProgress();
  scheduleSave();
}

// ------------------------------------------------------------- paging

/** One page over or back; past the ends, the neighbouring chapter. */
function step(direction: 1 | -1): void {
  if (chapter === null) return;
  const next = current + direction;
  if (next < 0) {
    if (chapter.prev !== null) window.location.href = chapter.prev.href;
    return;
  }
  if (next >= chapter.pages.length) {
    if (direction > 0 && chapter.next !== null) {
      window.location.href = chapter.next.href;
      return;
    }
    applyPage(chapter.pages.length - 1);
    return;
  }
  applyPage(next);
  scheduleSave();
}

/** The neighbours are preloaded as image requests, so a page turn never
 * waits on the network. */
function preloadNeighbours(): void {
  if (chapter === null) return;
  for (const offset of [-1, 1]) {
    const page = chapter.pages[current + offset];
    if (page !== undefined && page.href !== null) {
      const img = new Image();
      img.src = page.href;
    }
  }
}

function wireKeyboard(): () => void {
  const onKey = (event: KeyboardEvent): void => {
    const target = event.target as HTMLElement | null;
    if (
      target !== null &&
      (target.tagName === 'INPUT' ||
        target.tagName === 'TEXTAREA' ||
        target.tagName === 'SELECT' ||
        target.isContentEditable)
    ) {
      return;
    }
    if (!paged()) return; // vertical reading scrolls natively
    const rtl = mode() === 'r';
    const key = event.key;
    // Space and j always go over; the arrows follow the reading direction:
    // right-to-left serials read their next page to the left.
    const goOver = key === ' ' || key === 'j' || key === 'PageDown';
    const goBackOver = key === 'k' || key === 'PageUp';
    const arrowNext = rtl ? key === 'ArrowLeft' : key === 'ArrowRight';
    const arrowPrev = rtl ? key === 'ArrowRight' : key === 'ArrowLeft';
    if (goOver || arrowNext) {
      event.preventDefault();
      step(1);
    } else if (goBackOver || arrowPrev) {
      event.preventDefault();
      step(-1);
    }
  };
  document.addEventListener('keydown', onKey);
  return () => document.removeEventListener('keydown', onKey);
}

// ---------------------------------------------------------- mark read

function setMarkButton(read: boolean): void {
  for (const button of document.querySelectorAll<HTMLButtonElement>('[data-comic-action]')) {
    const action = read ? 'mark-unread' : 'mark-read';
    button.setAttribute('data-comic-action', action);
    button.classList.toggle('btn--quiet', read);
    button.classList.toggle('btn--secondary', !read && !atEnd);
    button.classList.toggle('btn--primary', !read && atEnd);
    button.textContent = read ? 'Mark unread' : 'Mark read';
  }
}

async function markRead(): Promise<void> {
  if (chapter === null || endpoints === null) return;
  const eps = endpoints;
  const wasRead = chapter.read;
  const title = chapter.title;
  const result = await run({
    attempt: () => post<{ ok: boolean }>(wasRead ? eps.unread : eps.read, {}),
    pending: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>('[data-comic-action]')) {
        button.setAttribute('aria-busy', 'true');
        button.disabled = true;
      }
    },
    okToast: false,
    errToast: false,
    confirmed: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>('[data-comic-action]')) {
        button.removeAttribute('aria-busy');
        button.disabled = false;
      }
      if (chapter !== null) chapter.read = !wasRead;
      setMarkButton(!wasRead);
      const note = document.getElementById('comic-end-note');
      if (note !== null) note.textContent = wasRead ? 'Back to unread.' : 'Filed out as read.';
      if (!wasRead) {
        toast('ok', `Marked read — ${title}`, {
          timeoutMs: 8000,
          actions: [
            {
              label: 'Undo',
              run: () => {
                void (async () => {
                  if (eps === null) return;
                  try {
                    await post(eps.unread, {});
                    if (chapter !== null) chapter.read = false;
                    setMarkButton(false);
                  } catch {
                    toastError('The chapter is still marked read', {
                      detail: 'Undo did not go through — the button will do it.',
                    });
                  }
                })();
              },
            },
          ],
        });
      } else {
        toast('ok', `Marked unread — ${title}`, { timeoutMs: 3000 });
      }
    },
    failed: (err) => {
      if (isOfflineError(err)) {
        if (chapter !== null) chapter.read = !wasRead;
        setMarkButton(!wasRead);
        const note = document.getElementById('comic-end-note');
        if (note !== null) {
          note.textContent = wasRead
            ? 'Back to unread (queued offline).'
            : 'Marked read (queued offline).';
        }
        queueOffline(`read:${chapter?.id ?? 0}`, wasRead ? eps.unread : eps.read, {});
        toast('info', wasRead ? `Marked unread offline — ${title}` : `Marked read offline — ${title}`, {
          detail: 'Saved on this device; will sync when you reconnect.',
          timeoutMs: 4500,
          coalesce: { key: 'comic-offline-mark' },
        });
        return;
      }
      toastError(wasRead ? 'The chapter is still marked read' : 'Nothing was marked', {
        detail: 'The server refused the change; the button stays where it was.',
      });
    },
    rollback: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>('[data-comic-action]')) {
        button.removeAttribute('aria-busy');
        button.disabled = false;
      }
    },
  });
  void result;
}

// ------------------------------------------------------- missing pages
/** One page as the manifest route names it. */
interface ManifestPage {
  page_index: number;
  blob_key: string | null;
  width: number | null;
  height: number | null;
  state: 'pending' | 'ready' | 'error';
}

/** How often the manifest is read while pages are being fetched, and for
 * how long at the very most before the button comes back. */
const WATCH_MS = 3000;
const WATCH_MAX_MS = 5 * 60 * 1000;

let watchTimer: number | null = null;
let fetchLine: HTMLElement | null = null;
let fetchText: HTMLSpanElement | null = null;
let fetchButton: HTMLButtonElement | null = null;

function missing(): number {
  if (chapter === null) return 0;
  return chapter.pages.filter((page) => page.href === null).length;
}

/** One page is, two are: the line is read aloud. */
function notYet(left: number, total: number): string {
  return `${String(left)} of ${String(total)} pages ${left === 1 ? 'is' : 'are'} not downloaded yet.`;
}

function stopWatching(): void {
  if (watchTimer !== null) window.clearTimeout(watchTimer);
  watchTimer = null;
}

/** The image the server renders for a downloaded page, so that a page
 * filled in here is the page the next render would show. */
function imageOf(index: number, href: string, width: number, height: number): HTMLImageElement {
  const img = document.createElement('img');
  img.src = href;
  img.width = width;
  img.height = height;
  img.alt = `Page ${String(index + 1)}`;
  img.loading = 'lazy';
  img.decoding = 'async';
  return img;
}

/** Puts a page the fetch has landed where its placeholder is — or, for a
 * page the fetch has only now discovered, in its place among the others.
 * Says whether anything moved. */
function fill(page: ManifestPage): boolean {
  if (
    root === null ||
    chapter === null ||
    page.state !== 'ready' ||
    page.blob_key === null ||
    page.width === null ||
    page.height === null
  ) {
    return false;
  }
  const index = page.page_index;
  const href = `/img/${page.blob_key}`;
  const known = chapter.pages.find((p) => p.i === index);
  if (known !== undefined && known.href !== null) return false;
  const figures = [...root.querySelectorAll<HTMLElement>('figure.comic-page')];
  const figure = root.querySelector<HTMLElement>(`figure.comic-page[data-page="${String(index)}"]`);
  const el = figure ?? document.createElement('figure');
  if (figure === null) {
    el.className = 'comic-page';
    el.setAttribute('data-page', String(index));
    el.setAttribute('aria-label', `Page ${String(index + 1)}`);
    const later = figures.find((f) => Number(f.getAttribute('data-page')) > index);
    if (later !== undefined) later.before(el);
    else if (figures.length > 0) figures.at(-1)?.after(el);
    else root.insertBefore(el, root.firstChild);
  }
  el.replaceChildren(imageOf(index, href, page.width, page.height));
  if (known === undefined) {
    chapter.pages.push({ i: index, href, w: page.width, h: page.height });
    chapter.pages.sort((a, b) => a.i - b.i);
  } else {
    known.href = href;
    known.w = page.width;
    known.h = page.height;
  }
  return true;
}

/** What the line above the strip says, and whether its button can be
 * pressed. The buttons inside the empty slots wear the same words and the
 * same state. */
function sayFetch(text: string, button: string, enabled: boolean): void {
  if (fetchText !== null) fetchText.textContent = text;
  if (fetchButton !== null) {
    fetchButton.textContent = button;
    fetchButton.disabled = !enabled;
    fetchButton.setAttribute('aria-busy', enabled ? 'false' : 'true');
  }
  for (const other of document.querySelectorAll<HTMLButtonElement>('[data-comic-fetch]')) {
    other.textContent = button;
    other.disabled = !enabled;
    other.setAttribute('aria-busy', enabled ? 'false' : 'true');
  }
}

/** Reads the manifest until every page is there, the fetch has given up on
 * some, or long enough has passed. The strip fills in as pages land; nothing
 * is reloaded, and the reader's page does not move. */
function watchPages(): void {
  stopWatching();
  const eps = endpoints;
  if (eps === null) return;
  const url = eps.pages;
  const started = Date.now();
  const tick = (): void => {
    watchTimer = null;
    void (async () => {
      let pages: ManifestPage[] = [];
      try {
        const answer = await get<{ pages: ManifestPage[] }>(url);
        pages = answer.data?.pages ?? [];
      } catch {
        // A moment of the server's absence is not the fetch's failure; the
        // next read comes shortly.
      }
      let moved = false;
      for (const page of pages) moved = fill(page) || moved;
      if (moved) applyPage(current);
      const left = missing();
      const total = chapter?.pages.length ?? 0;
      const listed = pages.length >= pageTotal();
      const gaveUp =
        left > 0 &&
        listed &&
        pages.some((page) => page.state === 'error') &&
        !pages.some((page) => page.state === 'pending');
      if (left === 0) {
        stopWatching();
        fetchLine?.remove();
        fetchLine = null;
        fetchText = null;
        fetchButton = null;
        toast('ok', 'Every page is here', { timeoutMs: 4000 });
        return;
      }
      if (gaveUp) {
        stopWatching();
        sayFetch(
          `${String(left)} of ${String(total)} pages could not be downloaded.`,
          'Try again',
          true,
        );
        return;
      }
      if (Date.now() - started > WATCH_MAX_MS) {
        stopWatching();
        sayFetch(
          `${String(left)} of ${String(total)} pages ${left === 1 ? 'is' : 'are'} still being downloaded.`,
          'Check again',
          true,
        );
        return;
      }
      sayFetch(
        `Downloading… ${String(total - left)} of ${String(total)} pages ${total - left === 1 ? 'is' : 'are'} here.`,
        'Downloading…',
        false,
      );
      watchTimer = window.setTimeout(() => tick(), WATCH_MS);
    })();
  };
  tick();
}

/** The pages that exist only as placeholders are asked for: the server
 * queues a page materialisation, and the strip fills in as they land. */
function offerFetch(): void {
  if (chapter === null || root === null || endpoints === null) return;
  const left = missing();
  if (left === 0) return;
  const line = document.createElement('div');
  line.className = 'comic-fetch';
  line.setAttribute('role', 'status');
  const text = document.createElement('span');
  text.className = 'comic-fetch__text';
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'btn btn--secondary btn--sm';
  fetchLine = line;
  fetchText = text;
  fetchButton = button;
  sayFetch(notYet(left, chapter.pages.length), 'Download the missing pages', true);
  button.addEventListener('click', () => {
    if (endpoints === null || chapter === null) return;
    sayFetch(notYet(missing(), chapter.pages.length), 'Downloading…', false);
    const eps = endpoints;
    void (async () => {
      try {
        await post<{ ok: boolean }>(eps.fetch, {});
        toast('ok', 'The pages are being fetched', {
          detail: 'The strip fills in as they land.',
          timeoutMs: 4000,
        });
        watchPages();
      } catch {
        sayFetch(
          notYet(missing(), chapter?.pages.length ?? 0),
          'Download the missing pages',
          true,
        );
        toastError('The pages could not be queued', {
          detail: 'The server refused the request; try again shortly.',
        });
      }
    })();
  });
  line.appendChild(text);
  line.appendChild(button);
  root.insertBefore(line, root.firstChild);
}

// ------------------------------------------------------------- island

export const comicIsland: IslandFactory = (target, data): IslandCleanup | void => {
  const payload = data as ComicData;
  if (payload?.chapter === null || payload?.chapter === undefined) return undefined;
  chapter = payload.chapter;
  endpoints = payload.endpoints;
  root = target;

  settings.apply();
  unwireSettings = settings.wire(() => {
    // A mode change re-seats the reader; a zoom change only re-inks. In
    // vertical mode the position comes back from the stored fraction.
    if (!paged()) {
      scrollToFraction(chapter?.progress ?? 0);
      paintProgress();
    } else {
      applyPage(current);
    }
  });
  const removeKeys = wireKeyboard();
  restore();
  offerFetch();
  paintProgress();
  if (chapter.next !== null && !endpoints.pages.includes('/api/demo/')) {
    const nextHref = chapter.next.href;
    window.setTimeout(() => {
      void cacheUrlsOnDevice([nextHref]);
    }, 1500);
  }

  // The button inside an empty slot asks for the pages like the line's own.
  const slotWires: Array<[HTMLButtonElement, () => void]> = [];
  for (const slotButton of root.querySelectorAll<HTMLButtonElement>('[data-comic-fetch]')) {
    const ask = (): void => {
      fetchButton?.click();
    };
    slotButton.addEventListener('click', ask);
    slotWires.push([slotButton, ask]);
  }

  document.addEventListener('scroll', onScroll, { passive: true });
  const onAction = (event: Event): void => {
    const button = (event.target as Element | null)?.closest<HTMLButtonElement>(
      '[data-comic-action]',
    );
    if (button !== null && button !== undefined) void markRead();
  };
  document.addEventListener('click', onAction);
  const onHide = (): void => {
    if (document.visibilityState === 'hidden' && dirty) void saveProgress();
  };
  const onPageHide = (): void => {
    if (dirty) void saveProgress();
  };
  document.addEventListener('visibilitychange', onHide);
  window.addEventListener('pagehide', onPageHide);

  return () => {
    document.removeEventListener('scroll', onScroll);
    document.removeEventListener('click', onAction);
    document.removeEventListener('visibilitychange', onHide);
    window.removeEventListener('pagehide', onPageHide);
    unwireSettings?.();
    removeKeys();
    for (const [slotButton, ask] of slotWires) slotButton.removeEventListener('click', ask);
    stopWatching();
    if (saveTimer !== null) window.clearTimeout(saveTimer);
    fetchLine = null;
    fetchText = null;
    fetchButton = null;
    root = null;
    chapter = null;
    endpoints = null;
  };
};
