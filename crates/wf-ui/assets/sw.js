/* webfictionpoller service worker.
 *
 * - Install: precaches the build manifest (/assets/assets.json → hashed
 *   files) plus the offline fallback page.
 * - Navigations: network-first, falling back to cache, then /offline.html.
 * - /assets/*: cache-first (hashed and immutable).
 * - /api/ and /opds/ are never intercepted.
 */
'use strict';

const SHELL_CACHE = 'wfp-shell-v1';
const RUNTIME_CACHE = 'wfp-runtime-v1';

const PRECACHE_ALWAYS = ['/offline.html', '/assets/manifest.webmanifest', '/assets/icons/favicon.svg'];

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
            if (entry && entry.path) urls.push('/assets/' + entry.path);
          }
        }
      } catch (_err) {
        // Offline install: precache what we can; the runtime cache covers the rest.
      }
      await cache.addAll([...new Set(urls)]);
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      const names = await caches.keys();
      await Promise.all(
        names.filter((n) => n !== SHELL_CACHE && n !== RUNTIME_CACHE).map((n) => caches.delete(n)),
      );
      await self.clients.claim();
    })(),
  );
});

self.addEventListener('fetch', (event) => {
  const req = event.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith('/api/') || url.pathname.startsWith('/opds/')) return;

  if (req.mode === 'navigate') {
    event.respondWith(networkFirst(req));
    return;
  }
  if (url.pathname.startsWith('/assets/')) {
    // The build manifest itself must refresh on each deploy; everything
    // else is content-hashed and immutable.
    event.respondWith(url.pathname === '/assets/assets.json' ? networkFirst(req) : cacheFirst(req));
  }
});

async function networkFirst(req) {
  const cache = await caches.open(SHELL_CACHE);
  try {
    const res = await fetch(req);
    if (res.ok) cache.put(req, res.clone());
    return res;
  } catch (_err) {
    const cached = await cache.match(req, { ignoreSearch: true });
    if (cached) return cached;
    const offline = await cache.match('/offline.html');
    if (offline) return offline;
    return new Response('Offline', { status: 503, headers: { 'Content-Type': 'text/plain' } });
  }
}

async function cacheFirst(req) {
  const cached = await caches.match(req);
  if (cached) return cached;
  const res = await fetch(req);
  if (res.ok && (res.type === 'basic' || res.type === 'default')) {
    const cache = await caches.open(RUNTIME_CACHE);
    cache.put(req, res.clone());
  }
  return res;
}
