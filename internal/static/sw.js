/* wfp service worker — hand-rolled shell precache + offline comic cache.
 *
 * Served at /sw.js with the build placeholder interpolated server-side into
 * the VERSION constant. Each build therefore owns a fresh cache name;
 * activation of a new build deletes every older cache in one sweep.
 *
 * Strategies:
 *   - /api/*, /opds/*       network only (never intercepted)
 *   - navigations           network-first, fallback to cached /sw-offline
 *   - /static/*, /comics/page/*  cache-first (immutable, one URL = one entry),
 *                           filled from network on first miss
 *   - everything else       passthrough
 */
'use strict';

const VERSION = '__BUILD_VERSION__';
const CACHE = 'wfp-shell-' + VERSION;

const PRECACHE_URLS = [
    '/static/app.css?v=' + VERSION,
    '/static/htmx.min.js?v=' + VERSION,
    '/static/alpine.min.js?v=' + VERSION,
];

const OFFLINE_HTML =
    '<!doctype html><html lang="en"><head><meta charset="utf-8">' +
    '<meta name="viewport" content="width=device-width, initial-scale=1.0">' +
    '<title>Offline - Webfiction Poller</title>' +
    '<style>body{background:#2C2C2C;color:#e5e5e5;font-family:system-ui,sans-serif;' +
    'display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}' +
    'div{text-align:center}h1{color:#F7374F;font-size:1.25rem;margin:0 0 .5rem}' +
    'p{color:#a3a3a3;margin:0}</style></head>' +
    '<body><div><h1>You are offline</h1><p>Reconnect and try again. ' +
    'Previously opened comic pages remain available.</p></div></body></html>';

self.addEventListener('install', function(event) {
    event.waitUntil((function() {
        return caches.open(CACHE).then(function(c) {
            return Promise.all([
                c.addAll(PRECACHE_URLS),
                c.put('/sw-offline', new Response(OFFLINE_HTML, {
                    headers: {'Content-Type': 'text/html; charset=utf-8'},
                })),
            ]);
        }).then(function() {
            return self.skipWaiting();
        });
    })());
});

self.addEventListener('activate', function(event) {
    event.waitUntil((function() {
        return caches.keys().then(function(names) {
            return Promise.all(names.map(function(name) {
                if (name !== CACHE) return caches.delete(name);
            }));
        }).then(function() {
            return self.clients.claim();
        });
    })());
});

self.addEventListener('fetch', function(event) {
    var request = event.request;
    var url = new URL(request.url);

    // Only same-origin responses can be served from our cache; API and OPDS
    // are always live traffic.
    if (url.origin !== self.location.origin) return;
    if (url.pathname === '/api/' || url.pathname.indexOf('/api/') === 0) return;
    if (url.pathname === '/opds/' || url.pathname.indexOf('/opds/') === 0) return;

    if (request.mode === 'navigate') {
        event.respondWith(
            fetch(request).catch(function() {
                return caches.match('/sw-offline');
            })
        );
        return;
    }

    if (url.pathname.indexOf('/static/') === 0 || url.pathname.indexOf('/comics/page/') === 0) {
        event.respondWith(
            caches.match(request).then(function(hit) {
                if (hit) return hit;
                return fetch(request).then(function(resp) {
                    if (resp && resp.ok) {
                        var copy = resp.clone();
                        caches.open(CACHE).then(function(c) { c.put(request, copy); });
                    }
                    return resp;
                });
            })
        );
        return;
    }

    // Everything else: plain passthrough.
});

self.addEventListener('message', function(event) {
    if (event.data === 'SKIP_WAITING') self.skipWaiting();
});
