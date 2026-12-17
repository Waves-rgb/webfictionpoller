/** PWA runtime: registers the root service worker, caches reading pages and
 * images on this device for offline reading (iOS standalone & mobile browsers),
 * and populates the offline fallback page with locally stored chapters.
 */

export const OFFLINE_CACHE = 'wfp-offline-v3';

export interface OfflineCacheProgress {
  readonly done: number;
  readonly total: number;
}

export interface OfflineCacheResult {
  readonly cached: number;
  readonly failed: number;
}

/** Registers `/sw.js` at the origin root so every route (`/inbox`, `/library`,
 * `/works/*`, `/read/*`, `/comic/*`) is covered for offline reading. */
export function initPwa(): void {
  if ('serviceWorker' in navigator) {
    const register = (): void => {
      void navigator.serviceWorker
        .register('/sw.js', { scope: '/', updateViaCache: 'none' })
        .catch(() => {
          // Non-secure contexts (plain HTTP on LAN) cannot register SWs; the
          // app still works normally with localStorage progress outbox.
        });
    };
    if (document.readyState === 'complete') {
      register();
    } else {
      window.addEventListener('load', register, { once: true });
    }
  }

  // On /offline.html, list chapters and works already cached on this device.
  const offlineRoot = document.querySelector<HTMLElement>('[data-offline-list]');
  if (offlineRoot !== null) {
    void populateOfflineList(offlineRoot);
  }
}

/** True when the browser exposes Cache Storage (HTTPS or localhost). */
export function supportsDeviceCache(): boolean {
  return typeof window !== 'undefined' && 'caches' in window;
}

/** Fetches and stores a list of same-origin URLs (chapter HTML, content JSON,
 * `/img/*` pages) in the offline cache, reporting progress as each completes. */
export async function cacheUrlsOnDevice(
  urls: readonly string[],
  onProgress?: (p: OfflineCacheProgress) => void,
): Promise<OfflineCacheResult> {
  const unique = [...new Set(urls.filter((u) => u.startsWith('/')))];
  if (!supportsDeviceCache() || unique.length === 0) {
    return { cached: 0, failed: 0 };
  }
  const cache = await window.caches.open(OFFLINE_CACHE);
  let cached = 0;
  let failed = 0;
  let done = 0;
  const total = unique.length;

  for (const url of unique) {
    try {
      const existing = url.startsWith('/img/') ? await cache.match(url) : undefined;
      if (existing !== undefined) {
        cached += 1;
      } else {
        const res = await fetch(url, { credentials: 'same-origin' });
        if (res.ok && !isAuthRedirect(res.url)) {
          await cache.put(url, res.clone());
          cached += 1;
          // For cached chapter pages, also grab any local `/img/*` assets
          // referenced in the HTML (prose illustrations and comic pages).
          if (url.startsWith('/read/') || url.startsWith('/comic/')) {
            const html = await res.text();
            for (const imgUrl of extractLocalImages(html)) {
              const hit = await cache.match(imgUrl);
              if (hit === undefined) {
                try {
                  const imgRes = await fetch(imgUrl, { credentials: 'same-origin' });
                  if (imgRes.ok) await cache.put(imgUrl, imgRes);
                } catch {
                  // Individual image failures do not abort the rest.
                }
              }
            }
          }
        } else {
          failed += 1;
        }
      }
    } catch {
      failed += 1;
    }
    done += 1;
    onProgress?.({ done, total });
  }
  return { cached, failed };
}

function isAuthRedirect(urlStr: string): boolean {
  try {
    const p = new URL(urlStr, window.location.origin).pathname;
    return p === '/login' || p === '/setup';
  } catch {
    return false;
  }
}

function extractLocalImages(html: string): string[] {
  const found = new Set<string>();
  const re = /src="(\/img\/[^"]+)"/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(html)) !== null) {
    const path = match[1];
    if (path !== undefined) found.add(path);
  }
  return [...found];
}

interface OfflineItem {
  readonly href: string;
  readonly label: string;
  readonly kind: string;
}

async function populateOfflineList(section: HTMLElement): Promise<void> {
  if (!supportsDeviceCache()) return;
  const rowsHost = section.querySelector<HTMLElement>('[data-offline-rows]');
  if (rowsHost === null) return;
  try {
    const cache = await window.caches.open(OFFLINE_CACHE);
    const requests = await cache.keys();
    const items: OfflineItem[] = [];
    for (const req of requests) {
      const url = new URL(req.url);
      if (url.origin !== window.location.origin) continue;
      const p = url.pathname;
      if (!p.startsWith('/read/') && !p.startsWith('/comic/') && !p.startsWith('/works/')) continue;
      let label = p;
      try {
        const res = await cache.match(req);
        if (res !== undefined) {
          const text = await res.text();
          const m = /<title>([^<]+)<\/title>/i.exec(text);
          if (m?.[1] !== undefined) {
            label = decodeHtmlEntities(m[1].replace(/\s*·\s*webfictionpoller\s*$/i, '').trim());
          }
        }
      } catch {
        // Keep path label.
      }
      const kind = p.startsWith('/comic/')
        ? 'Comic'
        : p.startsWith('/read/')
          ? 'Chapter'
          : 'Serial';
      items.push({ href: p, label, kind });
    }
    if (items.length === 0) return;
    items.sort((a, b) => a.label.localeCompare(b.label));
    rowsHost.replaceChildren();
    for (const item of items) {
      const link = document.createElement('a');
      link.className = 'offline-saved__item';
      link.href = item.href;
      const title = document.createElement('span');
      title.className = 'offline-saved__title';
      title.textContent = item.label;
      const tag = document.createElement('span');
      tag.className = 'offline-saved__kind';
      tag.textContent = item.kind;
      link.append(title, tag);
      rowsHost.append(link);
    }
    section.hidden = false;
  } catch {
    // Cache Storage unavailable.
  }
}

function decodeHtmlEntities(input: string): string {
  const el = document.createElement('textarea');
  el.innerHTML = input;
  return el.value;
}
