/** The comic island: it owns the behaviours around the server-rendered
 * strip — vertical and paged modes (LTR and RTL) kept per browser, zoom,
 * the neighbours preloaded, progress saved as a fraction and restored as a
 * page, the one explicit mark-read (never on open), and a fetch of the
 * pages that only exist as placeholders.
 */

import { run } from '../runtime/action';
import { post } from '../runtime/api';
import { toast, toastError } from '../runtime/toast';
import { segmented, storeJson } from '../runtime/prefs';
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

/** Where the reader opens: the stored fraction names a page in paged mode
 * and a scroll in vertical mode. */
function restore(): void {
  if (chapter === null) return;
  if (paged()) {
    const page = Math.round(chapter.progress * pageTotal()) - 1;
    applyPage(Number.isFinite(page) ? page : 0);
  } else if (chapter.progress > 0) {
    scrollToFraction(chapter.progress);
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
  } catch {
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
    rollback: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>('[data-comic-action]')) {
        button.removeAttribute('aria-busy');
        button.disabled = false;
      }
      toastError(wasRead ? 'The chapter is still marked read' : 'Nothing was marked', {
        detail: 'The server refused the change; the button stays where it was.',
      });
    },
  });
  void result;
}

// ------------------------------------------------------- missing pages

/** The pages that exist only as placeholders are asked for: the server
 * queues a page materialisation and the strip fills in. */
function offerFetch(): void {
  if (chapter === null || root === null || endpoints === null) return;
  const missing = chapter.pages.filter((page) => page.href === null).length;
  if (missing === 0) return;
  const line = document.createElement('div');
  line.className = 'comic-fetch';
  line.setAttribute('role', 'status');
  const text = document.createElement('span');
  text.className = 'comic-fetch__text';
  text.textContent = `${missing} of ${chapter.pages.length} pages are not downloaded yet.`;
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'btn btn--secondary btn--sm';
  button.textContent = 'Download the missing pages';
  button.addEventListener('click', () => {
    button.disabled = true;
    button.setAttribute('aria-busy', 'true');
    button.textContent = 'Downloading…';
    const eps = endpoints;
    void (async () => {
      if (eps === null) return;
      const result = await run({
        attempt: () => post<{ ok: boolean }>(eps.fetch, {}),
        okToast: false,
        errToast: false,
        confirmed: () => {
          toast('ok', 'The pages are being fetched', {
            detail: 'The strip fills in as they land; this page reloads shortly.',
            timeoutMs: 6000,
          });
          window.setTimeout(() => window.location.reload(), 2500);
        },
        rollback: () => {
          button.disabled = false;
          button.setAttribute('aria-busy', 'false');
          button.textContent = 'Download the missing pages';
          toastError('The pages could not be queued', {
            detail: 'The server refused the request; try again shortly.',
          });
        },
      });
      void result;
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
    if (saveTimer !== null) window.clearTimeout(saveTimer);
    root = null;
    chapter = null;
    endpoints = null;
  };
};
