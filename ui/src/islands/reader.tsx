/** The text reader island: it owns the behaviours around the server-rendered
 * column — typographic settings kept per browser, scroll progress saved as a
 * fraction (plus a text anchor so the place survives a font change), the
 * on-demand fetch of a chapter that is not stored yet, image boxes reserved
 * before the bytes arrive, the keyboard, next-chapter prefetch, and the one
 * explicit mark-read (never on open).
 */

import { ApiError, get, post } from '../runtime/api';
import { run } from '../runtime/action';
import { isOfflineError, queueOffline } from '../runtime/outbox';
import { cacheUrlsOnDevice } from '../runtime/pwa';
import { toast, toastError } from '../runtime/toast';
import { registerShortcut } from '../runtime/shortcuts';
import { loadJson, segmented, storeJson } from '../runtime/prefs';
import type { IslandCleanup, IslandFactory } from '../runtime/mount';

interface NeighbourData {
  id: number;
  title: string;
  href: string;
}

interface ProseImageData {
  key: string;
  w: number;
  h: number;
}

interface Endpoints {
  content: string;
  progress: string;
  read: string;
  unread: string;
}

interface ChapterData {
  id: number;
  title: string;
  work: string;
  workHref: string;
  part: string | null;
  words: number | null;
  progress: number;
  anchor: string | null;
  read: boolean;
  premium: boolean;
  legacyPx: number | null;
  sourceHref: string | null;
  prev: NeighbourData | null;
  next: NeighbourData | null;
  images: ProseImageData[];
  hasContent: boolean;
}

interface ReaderData {
  preview: boolean;
  chapter: ChapterData;
  endpoints: Endpoints;
}

/** A saved place: the fraction and the first words of the paragraph in
 * view — kept here for this browser, and sent to the server with every save,
 * so that another browser or device finds the same place. */
interface Place {
  fraction: number;
  anchor: string;
}

const SETTINGS_KEY = 'wf.reader.settings';
const placeKey = (id: number): string => `wf.reader.place.${id}`;
/** The scroll save never reaches 1: the end of a chapter marks read only
 * through the owner's own button. */
const SAVE_CAP = 0.99;
const END_ZONE = 0.985;
const ANCHOR_CHARS = 80;

/** The typographic settings, kept per browser (never per chapter). */
const settings = segmented(SETTINGS_KEY, [
  { name: 'rsize', fallback: 'm' },
  { name: 'rlead', fallback: 'm' },
  { name: 'rmeasure', fallback: 'm' },
  { name: 'rspace', fallback: 'm' },
  { name: 'rtheme', fallback: 'auto' },
]);

let chapter: ChapterData | null = null;
let endpoints: Endpoints | null = null;
let root: HTMLElement | null = null;
/** The anchor of the place this session restored; re-applied when the type
 * changes under the text. */
let savedAnchor: string | null = null;
/** Set once per chapter when a scroll save fails; the owner hears about it
 * once, not once per keystroke of scrolling. */
let warnedSaveFailure = false;
let dirty = false;
let atEnd = false;
/** Undo of the settings click wiring, at unmount. */
let unwireSettings: (() => void) | null = null;

// ---------------------------------------------------------------- place

function readBlocks(): HTMLElement[] {
  if (root === null) return [];
  return [...root.querySelectorAll<HTMLElement>('p, h1, h2, h3, h4, h5, h6, li, blockquote, pre, figure, hr')];
}

/** The first words of the paragraph at the viewport's top edge. */
function currentAnchor(): string {
  const viewportTop = window.scrollY;
  let best: HTMLElement | null = null;
  for (const block of readBlocks()) {
    const top = block.getBoundingClientRect().top + viewportTop;
    if (top >= viewportTop - 4) {
      best = block;
      break;
    }
    best = block;
  }
  const text = (best?.textContent ?? '').trim();
  return text.slice(0, ANCHOR_CHARS);
}

function maxScroll(): number {
  const doc = document.scrollingElement;
  if (doc === null) return 1;
  return Math.max(doc.scrollHeight - doc.clientHeight, 1);
}

function fractionNow(): number {
  const doc = document.scrollingElement;
  if (doc === null) return 0;
  return Math.min(Math.max(doc.scrollTop / maxScroll(), 0), 1);
}

function scrollToFraction(fraction: number): void {
  const doc = document.scrollingElement;
  if (doc === null) return;
  doc.scrollTop = fraction * maxScroll();
}

/** Re-finds the saved place by its anchor; falls back to the fraction. */
function restorePlace(fraction: number, anchor: string | null): void {
  if (anchor !== null && anchor.length >= 12) {
    const found = readBlocks().find(
      (block) => (block.textContent ?? '').trim().startsWith(anchor),
    );
    if (found !== undefined) {
      const top = found.getBoundingClientRect().top + window.scrollY - 12;
      window.scrollTo({ top: Math.max(top, 0), behavior: 'auto' });
      return;
    }
  }
  scrollToFraction(fraction);
}

function loadPlace(id: number): Place | null {
  const raw = loadJson<Partial<Place>>(placeKey(id), {});
  if (typeof raw.fraction !== 'number') return null;
  return {
    fraction: Math.min(Math.max(raw.fraction, 0), 1),
    anchor: typeof raw.anchor === 'string' ? raw.anchor : '',
  };
}

function storePlace(id: number, place: Place): void {
  storeJson(placeKey(id), place);
}

// -------------------------------------------------------------- saving

let saveTimer: number | null = null;

async function saveProgress(): Promise<void> {
  if (chapter === null || endpoints === null) return;
  const fraction = Math.min(fractionNow(), SAVE_CAP);
  const id = chapter.id;
  const anchor = currentAnchor();
  storePlace(id, { fraction, anchor });
  dirty = false;
  try {
    await post(endpoints.progress, { progress: fraction, anchor });
  } catch (err) {
    if (isOfflineError(err)) {
      queueOffline(`progress:${endpoints.progress}`, endpoints.progress, {
        progress: fraction,
        anchor,
      });
      if (!warnedSaveFailure) {
        warnedSaveFailure = true;
        toast('info', 'Offline — your place is saved on this device', {
          detail: 'It will sync automatically when you reconnect.',
          timeoutMs: 4000,
          coalesce: { key: 'reader-offline-save' },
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
  const fraction = fractionNow();
  const pct = Math.round(fraction * 100);
  for (const node of document.querySelectorAll<HTMLElement>('[data-reader-pct]')) {
    node.textContent = `${pct}%`;
  }
  const bar = document.querySelector<HTMLElement>('.reader-bar');
  if (bar !== null) {
    bar.style.setProperty('--reader-progress', `${pct}%`);
    bar.setAttribute('aria-valuenow', String(pct));
  }
  // The end of the chapter promotes the one tap that files the part out.
  const end = fraction >= END_ZONE;
  if (end !== atEnd) {
    atEnd = end;
    const note = document.getElementById('reader-end-note');
    if (note !== null && end) {
      note.textContent = 'You have reached the end. Mark it read when you are done.';
    }
    for (const button of document.querySelectorAll<HTMLButtonElement>(
      '[data-reader-action="mark-read"]',
    )) {
      button.classList.toggle('btn--secondary', !end);
      button.classList.toggle('btn--primary', end);
    }
  }
}

// --------------------------------------------------------------- fetch

function noticeFailure(title: string, detail: string, withRetry: boolean): void {
  if (root === null) return;
  const wrap = document.createElement('div');
  wrap.className = 'notice notice--failure';
  wrap.setAttribute('role', 'alert');
  const sq = document.createElement('span');
  sq.className = 'notice__sq';
  sq.setAttribute('aria-hidden', 'true');
  const body = document.createElement('span');
  body.className = 'notice__body';
  body.textContent = `${title} ${detail}`;
  const actions = document.createElement('span');
  actions.className = 'notice__actions';
  if (withRetry) {
    const retry = document.createElement('button');
    retry.type = 'button';
    retry.className = 'btn btn--quiet btn--sm';
    retry.textContent = 'Retry';
    retry.addEventListener('click', () => {
      wrap.remove();
      void fetchContent();
    });
    actions.appendChild(retry);
  }
  const source = chapter?.sourceHref;
  if (source !== null && source !== undefined) {
    const open = document.createElement('a');
    open.className = 'btn btn--quiet btn--sm';
    open.href = source;
    open.target = '_blank';
    open.rel = 'noopener noreferrer';
    open.textContent = 'Open at the source';
    actions.appendChild(open);
  }
  body.appendChild(actions);
  wrap.appendChild(sq);
  wrap.appendChild(body);
  root.replaceChildren(wrap);
}

interface ContentOk {
  html: string | null;
  url?: string | null;
  premium?: boolean;
  cached?: boolean;
}

function reserveImages(): void {
  if (root === null || chapter === null) return;
  const byKey = new Map(chapter.images.map((img) => [img.key, img]));
  const imgs = [...root.querySelectorAll<HTMLImageElement>('img[src^="/img/"]')];
  imgs.forEach((img, index) => {
    const key = (img.getAttribute('src') ?? '').replace('/img/', '');
    const dims = byKey.get(key);
    if (dims !== undefined) {
      if (!img.hasAttribute('width')) img.setAttribute('width', String(dims.w));
      if (!img.hasAttribute('height')) img.setAttribute('height', String(dims.h));
    }
    // Far-down images wait for the scroll; the first three load at once.
    if (index >= 3) {
      img.setAttribute('loading', 'lazy');
    } else {
      img.setAttribute('fetchpriority', 'high');
    }
    img.setAttribute('decoding', 'async');
  });
}

async function fetchContent(): Promise<void> {
  if (endpoints === null || chapter === null) return;
  try {
    const result = await get<ContentOk>(endpoints.content);
    const data = result.data;
    if (data?.premium === true) {
      noticeFailure(
        'This part is paywalled at the source.',
        'Buy or log in there, then try again here.',
        false,
      );
      return;
    }
    if (data === null || typeof data.html !== 'string' || data.html.length === 0) {
      noticeFailure(
        'The copy did not come over.',
        'The source answered without the chapter.',
        true,
      );
      return;
    }
    if (root === null) return;
    // Sanitised once by wf-content before storage; it goes into the DOM
    // exactly as stored.
    root.innerHTML = data.html;
    chapter.hasContent = true;
    reserveImages();
    const place = loadPlace(chapter.id);
    restorePlace(place?.fraction ?? chapter.progress, place?.anchor ?? null);
    paintProgress();
  } catch (err) {
    if (err instanceof ApiError && err.status === 402) {
      noticeFailure(
        'This part is paywalled at the source.',
        'Buy or log in there, then try again here.',
        false,
      );
      return;
    }
    noticeFailure(
      'The chapter could not be fetched.',
      'webfictionpoller could not reach the source.',
      true,
    );
  }
}

// ------------------------------------------------------------ mark read

function setMarkButton(read: boolean): void {
  for (const button of document.querySelectorAll<HTMLButtonElement>('[data-reader-action]')) {
    const action = read ? 'mark-unread' : 'mark-read';
    button.setAttribute('data-reader-action', action);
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
    attempt: () =>
      post<{ ok: boolean }>(wasRead ? eps.unread : eps.read, {}),
    pending: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>(
        '[data-reader-action]',
      )) {
        button.setAttribute('aria-busy', 'true');
        button.disabled = true;
      }
    },
    okToast: false,
    errToast: false,
    confirmed: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>(
        '[data-reader-action]',
      )) {
        button.removeAttribute('aria-busy');
        button.disabled = false;
      }
      if (chapter !== null) chapter.read = !wasRead;
      setMarkButton(!wasRead);
      const note = document.getElementById('reader-end-note');
      if (note !== null) {
        note.textContent = wasRead ? 'Back to unread.' : 'Filed out as read.';
      }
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
        const note = document.getElementById('reader-end-note');
        if (note !== null) {
          note.textContent = wasRead
            ? 'Back to unread (queued offline).'
            : 'Marked read (queued offline).';
        }
        queueOffline(`read:${chapter?.id ?? 0}`, wasRead ? eps.unread : eps.read, {});
        toast('info', wasRead ? `Marked unread offline — ${title}` : `Marked read offline — ${title}`, {
          detail: 'Saved on this device; will sync when you reconnect.',
          timeoutMs: 4500,
          coalesce: { key: 'reader-offline-mark' },
        });
        return;
      }
      toastError(wasRead ? 'The chapter is still marked read' : 'Nothing was marked', {
        detail: 'The server refused the change; the button stays where it was.',
      });
    },
    rollback: () => {
      for (const button of document.querySelectorAll<HTMLButtonElement>(
        '[data-reader-action]',
      )) {
        button.removeAttribute('aria-busy');
        button.disabled = false;
      }
    },
  });
  void result;
}

// ------------------------------------------------------------- keyboard

function wireKeyboard(): Array<() => void> {
  const remove: Array<() => void> = [];
  if (chapter?.next !== null && chapter?.next !== undefined) {
    remove.push(
      registerShortcut('arrowright', 'Next chapter', () => {
        window.location.href = chapter?.next?.href ?? window.location.href;
      }, 'Reader'),
    );
    remove.push(
      registerShortcut('j', 'Next chapter', () => {
        window.location.href = chapter?.next?.href ?? window.location.href;
      }, 'Reader'),
    );
  }
  if (chapter?.prev !== null && chapter?.prev !== undefined) {
    remove.push(
      registerShortcut('arrowleft', 'Previous chapter', () => {
        window.location.href = chapter?.prev?.href ?? window.location.href;
      }, 'Reader'),
    );
    remove.push(
      registerShortcut('k', 'Previous chapter', () => {
        window.location.href = chapter?.prev?.href ?? window.location.href;
      }, 'Reader'),
    );
  }
  // Space keeps its native scroll; at the very end (or top, shifted) it
  // turns the chapter.
  const onKey = (event: KeyboardEvent): void => {
    if (event.key !== ' ' && event.code !== 'Space') return;
    const doc = document.scrollingElement;
    if (doc === null) return;
    const bottom = doc.scrollHeight - doc.clientHeight - doc.scrollTop;
    if (!event.shiftKey && bottom <= 4 && chapter?.next !== null && chapter?.next !== undefined) {
      event.preventDefault();
      window.location.href = chapter.next.href;
    } else if (event.shiftKey && doc.scrollTop <= 4 && chapter?.prev !== null && chapter?.prev !== undefined) {
      event.preventDefault();
      window.location.href = chapter.prev.href;
    }
  };
  document.addEventListener('keydown', onKey);
  remove.push(() => document.removeEventListener('keydown', onKey));
  return remove;
}

// ------------------------------------------------------------ prefetch

/** Warms the next chapter: the API's content route fetches and stores on
 * demand, and the device cache keeps the next part's HTML + images so turning
 * the page offline works seamlessly. The preview has no such route. */
function prefetchNext(): void {
  if (endpoints === null || chapter === null || chapter.next === null) return;
  if (endpoints.content.includes('/api/demo/')) return;
  const nextId = chapter.next.id;
  const nextHref = chapter.next.href;
  const url = `/api/v2/chapters/${String(nextId)}/content`;
  window.setTimeout(() => {
    void get(url)
      .then(() => cacheUrlsOnDevice([nextHref]))
      .then(
        () => undefined,
        () => undefined,
      );
  }, 1500);
}

// ------------------------------------------------------------- island

export const readerIsland: IslandFactory = (target, data): IslandCleanup | void => {
  const payload = data as ReaderData;
  if (payload?.chapter === null || payload?.chapter === undefined) return undefined;
  chapter = payload.chapter;
  endpoints = payload.endpoints;
  root = target;

  settings.apply();
  reserveImages();

  // The place: what this browser saved while reading comes first; for a
  // browser that was not the one reading, the server's fraction and words.
  // The legacy pixel offset (an import's souvenir) is honoured once — the
  // place it lands on is saved over it, and the server lets the offset go
  // with that first saved place.
  if (!chapter.hasContent) {
    void fetchContent();
  } else {
    const place = loadPlace(chapter.id);
    savedAnchor = place?.anchor ?? chapter.anchor ?? null;
    if (chapter.legacyPx !== null && chapter.progress === 0 && place === null) {
      window.scrollTo({ top: chapter.legacyPx, behavior: 'auto' });
      window.setTimeout(() => void saveProgress(), 600);
    } else if (place !== null && (place.fraction > 0 || place.anchor.length >= 12)) {
      restorePlace(place.fraction, place.anchor);
    } else if (chapter.progress > 0) {
      restorePlace(chapter.progress, chapter.anchor);
    }
  }

  unwireSettings = settings.wire((name) => {
    // A type change moves every line: the saved anchor re-finds the place.
    if (name !== 'rtheme' && savedAnchor !== null) {
      const place = loadPlace(chapter?.id ?? 0);
      restorePlace(place?.fraction ?? 0, savedAnchor);
    }
    paintProgress();
  });
  const removeKeys = wireKeyboard();
  prefetchNext();
  paintProgress();

  document.addEventListener('scroll', onScroll, { passive: true });

  const onAction = (event: Event): void => {
    const button = (event.target as Element | null)?.closest<HTMLButtonElement>(
      '[data-reader-action]',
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
    for (const off of removeKeys) off();
    if (saveTimer !== null) window.clearTimeout(saveTimer);
    root = null;
    chapter = null;
    endpoints = null;
  };
};

function onScroll(): void {
  paintProgress();
  scheduleSave();
}
