// Hexfield Service Worker — offline app shell and WASM engine cache.
// Never caches /api/* or /healthz; uses network-first for code/WASM so server deploys
// take effect immediately while online, and serves cached assets cleanly offline.

const CACHE = "hexfield-v1";

const SHELL_ASSETS = [
  "/",
  "/app.css",
  "/manifest.webmanifest",
  "/js/account.js",
  "/js/app.js",
  "/js/art.js",
  "/js/board.js",
  "/js/coach.js",
  "/js/dialogs.js",
  "/js/effects.js",
  "/js/games.js",
  "/js/keys.js",
  "/js/logic.js",
  "/js/offline.js",
  "/js/offline-worker.js",
  "/js/panels.js",
  "/js/sound.js",
  "/js/state.js",
  "/js/text.js",
  "/js/trophies.js",
  "/js/tutorial.js",
  "/js/util.js",
  "/art/icon.svg",
  "/art/icon-192.png",
  "/art/icon-512.png",
  "/art/card-clay.webp",
  "/art/card-grain.webp",
  "/art/card-stone.webp",
  "/art/card-timber.webp",
  "/art/card-wool.webp",
  "/art/tile-badlands-1.webp",
  "/art/tile-badlands-2.webp",
  "/art/tile-clay-1.webp",
  "/art/tile-clay-2.webp",
  "/art/tile-grain-1.webp",
  "/art/tile-grain-2.webp",
  "/art/tile-stone-1.webp",
  "/art/tile-stone-2.webp",
  "/art/tile-timber-1.webp",
  "/art/tile-timber-2.webp",
  "/art/tile-wool-1.webp",
  "/art/tile-wool-2.webp",
  "/art/venture-hoard.webp",
  "/art/venture-landmark.webp",
  "/art/venture-pathfinder.webp",
  "/art/venture-ranger.webp",
  "/art/venture-windfall.webp",
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches.open(CACHE).then(async (cache) => {
      await cache.addAll(SHELL_ASSETS);
      // Optional in local dev checkouts where wasm32 has not been compiled yet.
      await cache.add("/hexfield.wasm").catch(() => {});
    }).then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

async function networkFirst(req, fallbackKey = null) {
  const cache = await caches.open(CACHE);
  try {
    const res = await fetch(req);
    if (res && res.ok) {
      cache.put(fallbackKey || req, res.clone());
    }
    return res;
  } catch {
    const hit = await cache.match(req) || (fallbackKey ? await cache.match(fallbackKey) : null);
    if (hit) return hit;
    throw new Error("offline");
  }
}

async function cacheFirst(req) {
  const cache = await caches.open(CACHE);
  const hit = await cache.match(req);
  if (hit) return hit;
  const res = await fetch(req);
  if (res && res.ok) cache.put(req, res.clone());
  return res;
}

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith("/api/") || url.pathname === "/healthz") return;

  if (req.mode === "navigate") {
    event.respondWith(networkFirst(req, "/"));
    return;
  }
  if (url.pathname.startsWith("/art/")) {
    event.respondWith(cacheFirst(req));
    return;
  }
  event.respondWith(networkFirst(req));
});
