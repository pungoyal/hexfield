// Offline mode coordinator: manages the local WASM Web Worker, manual vs automatic
// offline state, and switching cleanly back to the server when online.

const MANUAL_KEY = "hexfield.offlineMode";

export const offline = {
  active: false,
  reason: null, // "network" | "manual" | null
};

let worker = null;
let seq = 0;
const pending = new Map();

function ensureWorker() {
  if (worker) return worker;
  if (typeof Worker === "undefined" || typeof WebAssembly === "undefined") {
    throw new Error("This browser does not support offline play (WebAssembly + Web Workers required).");
  }
  worker = new Worker("/js/offline-worker.js");
  worker.onmessage = (e) => {
    const msg = e.data || {};
    const job = pending.get(msg.id);
    if (!job) return;
    pending.delete(msg.id);
    if (msg.ok) job.resolve(msg.data);
    else {
      const err = new Error(msg.error || `HTTP ${msg.status || 500}`);
      err.data = msg;
      job.reject(err);
    }
  };
  worker.onerror = (e) => {
    const msg = e?.message || "Offline engine failed to start";
    for (const job of pending.values()) job.reject(new Error(msg));
    pending.clear();
    worker = null;
  };
  return worker;
}

export function offlineApi(route, body, query = {}, token = null) {
  const w = ensureWorker();
  const id = ++seq;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    w.postMessage({ id, route, body, query, token });
  });
}

export function wantManualOffline() {
  try {
    return sessionStorage.getItem(MANUAL_KEY) === "1";
  } catch {
    return false;
  }
}

export function setOfflineMode(on, reason = null) {
  offline.active = !!on;
  offline.reason = on ? (reason || "manual") : null;
  try {
    if (on && offline.reason === "manual") sessionStorage.setItem(MANUAL_KEY, "1");
    else sessionStorage.removeItem(MANUAL_KEY);
  } catch { /* ignore private browsing storage errors */ }
}

// Read saved offline records directly from IndexedDB so signed-in users can sync them to their account.
export function listOfflineRecords() {
  return new Promise((resolve) => {
    if (typeof indexedDB === "undefined") return resolve([]);
    try {
      const req = indexedDB.open("hexfield-offline-v1", 1);
      req.onupgradeneeded = () => {
        const db = req.result;
        if (!db.objectStoreNames.contains("games")) db.createObjectStore("games", { keyPath: "id" });
      };
      req.onsuccess = () => {
        const db = req.result;
        try {
          if (!db.objectStoreNames.contains("games")) { db.close(); return resolve([]); }
          const tx = db.transaction("games", "readonly");
          tx.onabort = () => { db.close(); resolve([]); };
          const g = tx.objectStore("games").getAll();
          g.onsuccess = () => { db.close(); resolve(Array.isArray(g.result) ? g.result : []); };
          g.onerror = () => { db.close(); resolve([]); };
        } catch { db.close(); resolve([]); }
      };
      req.onerror = () => resolve([]);
      req.onblocked = () => resolve([]);
    } catch { resolve([]); }
  });
}
