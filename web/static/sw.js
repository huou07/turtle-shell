// Turtle Shell service worker: app-shell cache with a background deploy check.
//
// The dashboard is served by the owner's own host through a WireGuard tunnel,
// from a phone that pays for its own 4G, so the point of this worker is bytes.
// After the first visit the shell (HTML, CSS, the scripts the page loads,
// icons) is served from Cache Storage: a reload transfers nothing at all. Owner
// data is never cached — a stale metric or file listing would be a lie, and
// every /api/ answer belongs to a signed-in session — so those requests always
// reach the network.
//
// Deploying a new build needs no manual step: a shell check runs in the
// background at most once every CHECK_INTERVAL_MS, and when the served HTML
// differs from the cached copy the worker refetches the whole shell and asks
// the live page to reload once. A page can therefore never keep running new
// HTML against old JavaScript.

// Bumped when a cached file must not survive a deploy. The background check
// below already refreshes the shell when the HTML changes, but a worker that is
// replaced has to drop files the previous one cached under the old name — the
// terminal script in particular, which is cached on first use and never part of
// the precache list.
const CACHE = 'ts-shell-v9';
const SHELL_URL = '/';
const SHELL = [
  '/',
  '/style.css',
  '/navigation.css',
  '/product.css',
  '/app.js',
  '/navigation.js',
  '/product.js',
  '/pwa.js',
  // The terminal is deliberately absent: xterm is 488 KB raw and most visits
  // never open that page. It is cached the first time the route actually loads
  // it (see the fetch handler), so a phone that only checks metrics never pays
  // for a shell it will not use.
  // Only the WebP logo is precached: every browser that can run a worker for
  // this app can decode WebP, so the PNG fallback in the markup is never
  // requested — and if some browser does ask for it, the fetch handler caches
  // it then.
  '/branding.webp',
  '/favicon.svg',
  '/manifest.webmanifest',
  // The install icons are not precached: the browser reads them from the
  // manifest when the owner installs the app, and they are 152 KB of already
  // compressed PNG that would otherwise be downloaded on the first visit to a
  // dashboard that may never be installed. A visit that does request one still
  // gets it cache-first from the fetch handler.
];
// Paths that are never answered from a cache: owner data and the one-time
// asset endpoints. The terminal is a WebSocket and raises no fetch event.
const NEVER_CACHE = /^\/api\//;
// The stamp lives in the same cache as the shell so a wiped cache forces a
// refresh; it is not a file the server serves.
const BUILD_STAMP_KEY = '/__ts_build';
// How long a served shell is trusted before it is revalidated against the
// server. Between checks a reload costs zero requests; after one it costs one
// conditional GET for the build stamp.
const CHECK_INTERVAL_MS = 5 * 60 * 1000;

// The deploy check compares a build stamp, not the HTML.
//
// Comparing `/` byte for byte looked sufficient and was not: the shell's HTML
// changes only when the markup does, and a release that touches only
// `style.css` (the 2026-12-08 IME preedit fix was exactly that) leaves it
// byte-identical. Every worker then kept serving the previous shell for as long
// as the browser kept the worker, so a shipped CSS fix never reached the
// owner's tabs — the fix looked reverted. `/api/build` names the running
// release and changes whenever any shell file does, because it is derived from
// the files the server is actually serving.
const BUILD_URL = '/api/build';

// Release identity the server advertises; the shell is refreshed when it moves.
async function servedBuild() {
  const response = await fetch(fresh(BUILD_URL));
  if (!response.ok) return null;
  const body = await response.json().catch(() => null);
  return typeof body?.build === 'string' ? body.build : null;
}

// `reload` bypasses the HTTP cache, so the shell is this build's bytes and not
// a copy the browser stored before the deploy.
const fresh = url => new Request(url, { cache: 'reload' });

async function fillShell(cache) {
  await cache.addAll(SHELL.map(fresh));
}

self.addEventListener('install', event => {
  event.waitUntil((async () => {
    const cache = await caches.open(CACHE);
    await fillShell(cache);
    // Remember which build this precache came from so the first deploy check
    // compares against it instead of treating a fresh install as a new release.
    const build = await servedBuild().catch(() => null);
    if (build) await cache.put(BUILD_STAMP_KEY, new Response(build));
    await self.skipWaiting();
  })());
});

self.addEventListener('activate', event => {
  event.waitUntil((async () => {
    const names = await caches.keys();
    await Promise.all(names.filter(name => name !== CACHE).map(name => caches.delete(name)));
    await self.clients.claim();
  })());
});

async function sameBytes(response, cached) {
  const [next, previous] = await Promise.all([
    response.clone().arrayBuffer(),
    cached.clone().arrayBuffer(),
  ]);
  if (next.byteLength !== previous.byteLength) return false;
  const left = new Uint8Array(next);
  const right = new Uint8Array(previous);
  for (let index = 0; index < left.length; index += 1) {
    if (left[index] !== right[index]) return false;
  }
  return true;
}

// One shell refresh at a time: several open tabs must not each rebuild it.
let refreshing = null;
function refreshShell(cache) {
  if (!refreshing) {
    refreshing = (async () => {
      await fillShell(cache);
      // A file cached on first use — the terminal script, the xterm bundle — is
      // not in the precache list, and this cache serves it without asking the
      // server. Without dropping those entries a deploy that fixed the terminal
      // would keep running the old one for as long as the browser kept the
      // cache, which reads exactly like the fix never shipped.
      const kept = new Set([...SHELL, BUILD_STAMP_KEY]);
      for (const request of await cache.keys()) {
        if (!kept.has(new URL(request.url).pathname)) await cache.delete(request);
      }
      const clients = await self.clients.matchAll({ type: 'window' });
      for (const client of clients) client.postMessage({ type: 'ts-shell-updated' });
    })().finally(() => { refreshing = null; });
  }
  return refreshing;
}

let checkedAt = 0;
async function checkForDeploy(cache, cached) {
  if (Date.now() - checkedAt < CHECK_INTERVAL_MS) return;
  checkedAt = Date.now();
  let build;
  try {
    build = await servedBuild();
  } catch {
    return; // offline: the cached shell is the answer
  }
  // A server that does not answer the stamp is from a build that predates it.
  // Fall back to the byte comparison so an older host still refreshes when its
  // HTML changes, instead of pinning the shell forever.
  if (build === null) {
    let response;
    try {
      response = await fetch(fresh(SHELL_URL));
    } catch {
      return;
    }
    if (!response.ok) return;
    if (await sameBytes(response, cached)) return;
    await refreshShell(cache);
    return;
  }
  const store = await caches.open(CACHE);
  const stored = await store.match(BUILD_STAMP_KEY);
  const known = stored ? (await stored.text()) : null;
  if (known === build) return;
  // No stamp yet means this worker either just installed (its own precache is
  // current) or was written before the stamp existed. Recording the build
  // without refreshing keeps a first visit from reloading the page it is
  // painting; a stamp that is present and different is a real deploy.
  if (known !== null) await refreshShell(cache);
  await store.put(BUILD_STAMP_KEY, new Response(build));
}

self.addEventListener('fetch', event => {
  const { request } = event;
  if (request.method !== 'GET') return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (NEVER_CACHE.test(url.pathname)) return;
  if (request.headers.has('range')) return;
  event.respondWith((async () => {
    const cache = await caches.open(CACHE);
    if (request.mode === 'navigate') {
      const shell = await cache.match(SHELL_URL);
      if (!shell) return fetch(request);
      checkForDeploy(cache, shell).catch(() => {});
      return shell;
    }
    const cached = await cache.match(url.pathname, { ignoreSearch: true });
    if (cached) return cached;
    try {
      const response = await fetch(request);
      if (response.ok && response.type === 'basic') {
        await cache.put(url.pathname, response.clone());
      }
      return response;
    } catch {
      return Response.error();
    }
  })());
});

// The live page can ask the waiting worker to take over immediately.
self.addEventListener('message', event => {
  if (event.data?.type === 'ts-skip-waiting') self.skipWaiting();
});
