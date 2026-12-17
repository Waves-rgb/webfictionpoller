/* webfictionpoller service worker.
 *
 * - Install: precaches /assets/assets.json (every hashed JS/CSS/font asset),
 *   the icons, the manifest and /offline.html.
 * - /assets/*: cache-first for content-hashed bundles & fonts; network-first
 *   for assets.json.
 * - /img/*: cache-first into wfp-offline-v3 (content-addressed covers, inline
 *   chapter images and comic pages — works offline on iOS/desktop).
 * - /api/v2/chapters/{id}/content and /pages (GET): network-first, cached in
 *   wfp-offline-v3 so opened or prefetched chapters read offline.
 * - Navigations (/read/*, /comic/*, /works/*): network-first, cached in
 *   wfp-offline-v3 (never caching /login redirects), fallback to cache then
 *   /offline.html.
 * - Other navigations (/inbox, /library, /discover, /sync, /admin):
 *   network-first, cached in wfp-shell-v3, fallback to cache then /offline.html.
 * - /api/ (except chapter content/pages GET) and /opds/ are never intercepted.
 */
'use strict';

const SHELL_CACHE = 'wfp-shell-v3';
const RUNTIME_CACHE = 'wfp-runtime-v3';
const OFFLINE_CACHE = 'wfp-offline-v3';
const KEEP_CACHES = new Set([SHELL_CACHE, RUNTIME_CACHE, OFFLINE_CACHE]);

const PRECACHE_ALWAYS = [
  '/offline.html',
  '/manifest.webmanifest',
  '/assets/icons/favicon.svg',
  '/assets/icons/apple-touch-icon.png',
  '/assets/icons/icon-192.png',
];

function isReadingPath(pathname) {
  return (
    pathname.startsWith('/read/') ||
    pathname.startsWith('/comic/') ||
    pathname.startsWith('/works/')
  );
}

function isChapterReadApi(pathname) {
  return /^\/api\/v2\/chapters\/\d+\/(content|pages)$/.test(pathname);
}

function isAuthGate(urlStr) {
  try {
    const p = new URL(urlStr, self.location.origin).pathname;
    return p === '/login' || p === '/setup';
  } catch (_err) {
    return false;
  }
}

self.addEventListener('install', (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(SHELL_CACHE);
      const urls = [...PRECACHE_ALWAYS];
      try {
        const res = await fetch('/assets/assets.json', { cache: 'no-store' });
        if (res.ok) {
          const manifest = await res.json();
          for (const entry of Object.values(manifest.files || {})) {
            if (entry && entry.path && entry.path !== 'sw.js') {
              urls.push('/assets/' + entry.path);
            }
          }
        }
      } catch (_err) {
        // Offline install: precache what we can; runtime fills the rest.
      }
      await Promise.allSettled(
        [...new Set(urls)].map(async (u) => {
          try {
            const r = await fetch(u, { credentials: 'same-origin' });
            if (r.ok) await cache.put(u, r);
          } catch (_e) {
            // Skip individual precache failure rather than aborting install.
          }
        }),
      );
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      const names = await caches.keys();
      await Promise.all(names.filter((n) => !KEEP_CACHES.has(n)).map((n) => caches.delete(n)));
      await self.clients.claim();
    })(),
  );
});

self.addEventListener('fetch', (event) => {
  const req = event.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith('/opds/')) return;
  if (url.pathname === '/api/v2/events' || url.pathname.startsWith('/api/demo/events')) return;

  if (url.pathname.startsWith('/img/')) {
    event.respondWith(cacheFirst(req, OFFLINE_CACHE));
    return;
  }

  if (isChapterReadApi(url.pathname)) {
    event.respondWith(networkFirstApi(req, OFFLINE_CACHE));
    return;
  }

  if (url.pathname.startsWith('/api/')) return;

  if (req.mode === 'navigate') {
    if (isAuthGate(url.pathname)) return;
    const targetCache = isReadingPath(url.pathname) ? OFFLINE_CACHE : SHELL_CACHE;
    event.respondWith(networkFirstPage(req, targetCache));
    return;
  }

  if (url.pathname.startsWith('/assets/')) {
    event.respondWith(
      url.pathname === '/assets/assets.json'
        ? networkFirstApi(req, SHELL_CACHE)
        : cacheFirst(req, RUNTIME_CACHE),
    );
  }
});

self.addEventListener('message', (event) => {
  const data = event.data;
  if (!data || typeof data !== 'object') return;
  if (data.type === 'SKIP_WAITING') {
    void self.skipWaiting();
    return;
  }
  if (data.type === 'CACHE_URLS' && Array.isArray(data.urls)) {
    const port = event.ports && event.ports[0];
    event.waitUntil(
      (async () => {
        const cache = await caches.open(OFFLINE_CACHE);
        let cached = 0;
        let failed = 0;
        for (const raw of data.urls) {
          if (typeof raw !== 'string' || !raw.startsWith('/')) continue;
          try {
            const res = await fetch(raw, { credentials: 'same-origin' });
            if (res.ok && !isAuthGate(res.url)) {
              await cache.put(raw, res);
              cached += 1;
            } else {
              failed += 1;
            }
          } catch (_err) {
            failed += 1;
          }
        }
        if (port) port.postMessage({ ok: failed === 0, cached, failed });
      })(),
    );
  }
});

async function networkFirstPage(req, cacheName) {
  const cache = await caches.open(cacheName);
  try {
    const res = await fetch(req);
    if (res.ok && !isAuthGate(res.url)) {
      await cache.put(req, res.clone());
    }
    return res;
  } catch (_err) {
    const exact = await cache.match(req);
    if (exact) return exact;
    const loose = await cache.match(req, { ignoreSearch: true });
    if (loose) return loose;
    const shell = await caches.open(SHELL_CACHE);
    const offline = await shell.match('/offline.html');
    if (offline) return offline;
    return new Response('Offline', { status: 503, headers: { 'Content-Type': 'text/plain' } });
  }
}

async function networkFirstApi(req, cacheName) {
  const cache = await caches.open(cacheName);
  try {
    const res = await fetch(req);
    if (res.ok && !isAuthGate(res.url)) {
      await cache.put(req, res.clone());
    }
    return res;
  } catch (_err) {
    const cached = await cache.match(req);
    if (cached) return cached;
    return new Response(JSON.stringify({ code: 'offline', detail: 'Offline' }), {
      status: 503,
      headers: { 'Content-Type': 'application/json' },
    });
  }
}

async function cacheFirst(req, cacheName) {
  const cached = await caches.match(req);
  if (cached) return cached;
  try {
    const res = await fetch(req);
    if (res.ok && (res.type === 'basic' || res.type === 'default')) {
      const cache = await caches.open(cacheName);
      await cache.put(req, res.clone());
    }
    return res;
  } catch (_err) {
    return new Response('', { status: 503 });
  }
}
