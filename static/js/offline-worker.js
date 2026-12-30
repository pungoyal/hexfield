// Offline WebAssembly worker for Hexfield.
// Loads /hexfield.wasm, persists lossless v3 game records in IndexedDB, and runs
// solo / pass-and-play bot steps, hints, replays, stats, and background coach reviews.

const DB_NAME = "hexfield-offline-v1";
const STORE_NAME = "games";

const enc = new TextEncoder();
const dec = new TextDecoder();

let wasm = null;
let initPromise = null;
let dbPromise = null;
let memFallback = new Map();
let reviewTimer = null;
let reviewGid = null;

function openDB() {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve) => {
    if (typeof indexedDB === "undefined") return resolve(null);
    try {
      const req = indexedDB.open(DB_NAME, 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains(STORE_NAME)) {
          db.createObjectStore(STORE_NAME, { keyPath: "id" });
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => resolve(null);
    } catch {
      resolve(null);
    }
  });
  return dbPromise;
}

async function idbGetAll() {
  const db = await openDB();
  if (!db) return [...memFallback.entries()].map(([id, text]) => ({ id, text }));
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STORE_NAME, "readonly");
      const req = tx.objectStore(STORE_NAME).getAll();
      req.onsuccess = () => resolve(req.result || []);
      req.onerror = () => resolve([]);
    } catch {
      resolve([]);
    }
  });
}

async function idbWrite(op) {
  const db = await openDB();
  if (!db) return;
  return new Promise((resolve) => {
    try {
      const tx = db.transaction(STORE_NAME, "readwrite");
      op(tx.objectStore(STORE_NAME));
      tx.oncomplete = () => resolve();
      tx.onerror = () => resolve();
    } catch {
      resolve();
    }
  });
}

async function idbPut(id, text) {
  memFallback.set(id, text);
  return idbWrite((store) => store.put({ id, text }));
}

async function idbDelete(id) {
  memFallback.delete(id);
  return idbWrite((store) => store.delete(id));
}

function callWasm(req) {
  const bytes = enc.encode(JSON.stringify(req));
  const ptr = wasm.alloc(bytes.length);
  if (!ptr && bytes.length) throw new Error("WASM allocation failed");
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
  let packed;
  try {
    packed = wasm.rpc(ptr, bytes.length);
  } finally {
    if (ptr) wasm.dealloc(ptr, bytes.length);
  }
  const outPtr = Number(packed >> 32n);
  const outLen = Number(packed & 0xffffffffn);
  if (!outPtr || !outLen) throw new Error("Empty response from offline engine");
  const outBytes = new Uint8Array(wasm.memory.buffer, outPtr, outLen).slice();
  wasm.dealloc(outPtr, outLen);
  return JSON.parse(dec.decode(outBytes));
}

async function ensureReady() {
  if (wasm) return;
  if (!initPromise) {
    initPromise = (async () => {
      const imports = {
        env: {
          hexfield_random_bytes(ptr, len) {
            const view = new Uint8Array(wasm.memory.buffer, ptr, len);
            for (let off = 0; off < len; off += 65536) {
              crypto.getRandomValues(view.subarray(off, Math.min(len, off + 65536)));
            }
          },
          hexfield_now_unix() {
            return Date.now() / 1000;
          },
        },
      };
      const res = await fetch("/hexfield.wasm");
      if (!res.ok) throw new Error(`Offline engine unavailable (HTTP ${res.status})`);
      let inst;
      if (WebAssembly.instantiateStreaming) {
        try {
          inst = (await WebAssembly.instantiateStreaming(res.clone(), imports)).instance;
        } catch {
          inst = (await WebAssembly.instantiate(await res.arrayBuffer(), imports)).instance;
        }
      } else {
        inst = (await WebAssembly.instantiate(await res.arrayBuffer(), imports)).instance;
      }
      wasm = inst.exports;
      const saves = await idbGetAll();
      callWasm({ route: "hydrate", body: { saves } });
    })().catch((err) => {
      initPromise = null;
      throw err;
    });
  }
  await initPromise;
}

function scheduleReviewDrain(gid) {
  if (!gid) return;
  reviewGid = gid;
  if (reviewTimer) return;
  reviewTimer = setTimeout(drainOne, 25);
}

async function drainOne() {
  reviewTimer = null;
  if (!wasm || !reviewGid) return;
  try {
    const env = callWasm({ route: "drain_review", query: { g: reviewGid } });
    if (env.save) await idbPut(env.save.id, env.save.text);
    if (env.ok && env.data?.pending > 0) {
      reviewTimer = setTimeout(drainOne, 15);
    }
  } catch {
    // Ignore transient review errors so play is never disrupted.
  }
}

self.onmessage = async (e) => {
  const { id, route, body, query, token } = e.data || {};
  try {
    await ensureReady();
    const env = callWasm({ route, body, query, token });
    if (env.save) await idbPut(env.save.id, env.save.text);
    if (env.delete_id) await idbDelete(env.delete_id);
    if (env.ok && env.data?.reviewing > 0 && env.data?.gid) {
      scheduleReviewDrain(env.data.gid);
    }
    self.postMessage({ id, ok: !!env.ok, data: env.data, error: env.error, status: env.status });
  } catch (err) {
    self.postMessage({ id, ok: false, error: err?.message || "Offline engine error", status: 500 });
  }
};
