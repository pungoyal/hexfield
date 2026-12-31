// What the client knows: the server's view, the board, and the talk with the server.

import { offline, offlineApi } from "./offline.js";
import { save, store } from "./util.js";

// ------------------------------------------------------------------ state
// S (the latest server view) and B (the board geometry) are replaced whole, through
// setS/setB; every other value the modules share lives on G.
export let S = null;
export let B = null;
export function setS(v) { S = v; }
export function setB(v) { B = v; }
export const G = {
  evCount: 0,          // events received so far
  prev: null,          // previous S for diffing
  mode: null,          // main-phase build mode: trail | settle | town
  busy: false,
  pumping: false,
  stopPump: false,     // set by undo: the bot loop stops after its current step
  reviewsSeen: 0,
  epoch: null,         // the server's undo count: when it moves on, the log is sent whole
  tbSeen: 0,           // the last take-back outcome already announced
  logStick: true,
  holdAutoRoll: false, // set by undo so it can step back past a roll
  overShown: null,
  hintKey: null,
  aids: false,         // the board's letters, pip totals and best spot are on show (Space), until the decision changes
  lastRoller: null,    // who threw the dice on show
  lastRollGain: null,  // cards the human collected on the last roll
  readyVentures: new Set(), // ventures playable at the last render, so a card rises only as it becomes playable
  me: null,            // who this browser is on the server (account.js)
  emoteSeen: 0,        // last table emote id already shown
  wasMineOnline: false,
  rematchFollowed: null,
};
const DEFAULT_PREFS = Object.freeze({
  speed: "normal",
  autoroll: true,
  reasons: true,
  marks: false,
  mute: false,
  sound: true,
  coach: true,
  minimal: false,
  kidProfile: false,
  kidCoach: false,
  notify: false,
  color: -1,
  emblem: "",
  voice: false,
  voiceStyle: "cheerful",
  voiceName: "",
});
const PREF_KEYS = Object.keys(DEFAULT_PREFS);

export const prefs = Object.fromEntries(PREF_KEYS.map((k) => [k, store(k, DEFAULT_PREFS[k])]));
if (prefs.kidProfile) prefs.minimal = true;
export const coachEnabled = () => prefs.coach && !prefs.minimal;
export const kidCoachEnabled = () => prefs.minimal && !!prefs.kidCoach;

let prefsSyncTimer = null;
let onPrefsHydrated = null;
export function setPrefsHydratedHandler(fn) { onPrefsHydrated = fn; }

export function snapshotAllPrefs() {
  const out = {};
  for (const k of PREF_KEYS) out[k] = prefs[k];
  const ng = store("newgame", null);
  if (ng && typeof ng === "object") out.newgame = ng;
  return out;
}

export function flushPrefsSync({ keepalive = false } = {}) {
  if (!prefsSyncTimer) return Promise.resolve();
  clearTimeout(prefsSyncTimer);
  prefsSyncTimer = null;
  if (offline.active || !G.me?.accounts || !G.me?.user) return Promise.resolve();
  const payload = JSON.stringify(snapshotAllPrefs());
  if (keepalive && typeof fetch === "function") {
    return fetch("/api/prefs", { method: "POST", headers: { "Content-Type": "application/json" }, body: payload, keepalive: true }).catch(() => {});
  }
  return api("prefs", snapshotAllPrefs()).catch(() => {});
}

export function syncPrefsToAccount() {
  if (offline.active || !G.me?.accounts || !G.me?.user) return;
  clearTimeout(prefsSyncTimer);
  prefsSyncTimer = setTimeout(() => {
    prefsSyncTimer = null;
    if (offline.active || !G.me?.accounts || !G.me?.user) return;
    api("prefs", snapshotAllPrefs()).catch(() => {});
  }, 350);
}

export function savePref(key, value) {
  prefs[key] = value;
  save(key, value);
  if (key === "kidProfile" && value) {
    prefs.minimal = true;
    save("minimal", true);
  }
  syncPrefsToAccount();
}

export function saveNewGamePrefs(obj) {
  save("newgame", obj);
  syncPrefsToAccount();
}

export function resetLocalPrefs() {
  clearTimeout(prefsSyncTimer);
  prefsSyncTimer = null;
  for (const k of PREF_KEYS) {
    prefs[k] = DEFAULT_PREFS[k];
    try { localStorage.removeItem("hexfield." + k); } catch { /* ignore */ }
  }
  for (const k of ["newgame", "prefsOwner", "trophies", "daily", "dailyActiveGid", "familySeats"]) {
    try { localStorage.removeItem("hexfield." + k); } catch { /* ignore */ }
  }
}

export function hydrateAccountPrefs(serverPrefs, userName = null) {
  if (!serverPrefs || typeof serverPrefs !== "object" || Array.isArray(serverPrefs)) return false;
  // Don't let a mid-session /api/me check clobber pending local edits still waiting to flush.
  if (prefsSyncTimer) return false;
  const prevOwner = store("prefsOwner", null);
  const switchedAccount = !!(userName && prevOwner && prevOwner !== userName);
  const keys = Object.keys(serverPrefs);
  if (userName) save("prefsOwner", userName);
  if (!keys.length) {
    if (switchedAccount) {
      resetLocalPrefs();
      if (userName) save("prefsOwner", userName);
      onPrefsHydrated?.();
      return true;
    }
    // Same user (or first sign-in on an unowned browser): back up current local preferences.
    if (!prevOwner || prevOwner === userName) syncPrefsToAccount();
    return false;
  }
  let changed = false;
  if (switchedAccount) {
    for (const k of PREF_KEYS) {
      if (!(k in serverPrefs) && prefs[k] !== DEFAULT_PREFS[k]) {
        prefs[k] = DEFAULT_PREFS[k];
        save(k, DEFAULT_PREFS[k]);
        changed = true;
      }
    }
    if (!serverPrefs.newgame) {
      try { localStorage.removeItem("hexfield.newgame"); } catch { /* ignore */ }
    }
  }
  for (const k of PREF_KEYS) {
    if (k in serverPrefs && serverPrefs[k] !== undefined) {
      if (prefs[k] !== serverPrefs[k]) changed = true;
      prefs[k] = serverPrefs[k];
      save(k, serverPrefs[k]);
    }
  }
  if (prefs.kidProfile && !prefs.minimal) {
    prefs.minimal = true;
    save("minimal", true);
    changed = true;
  }
  if (serverPrefs.newgame && typeof serverPrefs.newgame === "object" && !Array.isArray(serverPrefs.newgame)) {
    save("newgame", serverPrefs.newgame);
    changed = true;
  }
  if (changed) onPrefsHydrated?.();
  return changed;
}

// Which game this browser is in, and the seats it may act for. A solo game has one
// token; pass-and-play holds one per human and `seat` says whose turn the screen shows.
// `replay` is set while a saved game is being stepped through instead of played.
// Online and offline sessions use separate localStorage keys so offline play never
// overwrites seat tokens for an active online game.
let sessionKey = "session";
export const session = { gid: null, tokens: {}, seat: null, replay: null, watch: false, ...store(sessionKey, {}) };
session.replay = null;
session.watch = false;
export function useOfflineSession(on) {
  sessionKey = on ? "offlineSession" : "session";
  const saved = store(sessionKey, {});
  session.gid = saved.gid ?? null;
  session.tokens = saved.tokens || {};
  const seats = Object.keys(session.tokens).map(Number);
  session.seat = saved.seat ?? (seats[0] ?? null);
  session.replay = null;
  session.watch = false;
}
export function setSession(gid, tokens, seat, watch = false) {
  session.gid = gid;
  session.tokens = tokens || {};
  session.watch = !!watch;
  const seats = Object.keys(session.tokens).map(Number);
  session.seat = seat ?? (seats.includes(session.seat) ? session.seat : seats[0] ?? null);
  if (!session.watch) save(sessionKey, { gid: session.gid, tokens: session.tokens, seat: session.seat });
}
export const localSeats = () => Object.keys(session.tokens).map(Number);
export const els = {};        // svg element caches

// ------------------------------------------------------------------ server build tracking
let seenBuild = null;
let notifiedBuild = null;
let updateHandler = null;
export function setUpdateHandler(fn) { updateHandler = fn; }
export function noteServerBuild(raw) {
  const b = typeof raw === "string" ? raw.trim() : "";
  if (!b) return false;
  if (!seenBuild) { seenBuild = b; return false; }
  if (b === seenBuild || b === notifiedBuild) return false;
  notifiedBuild = b;
  updateHandler?.(b);
  return true;
}

// ------------------------------------------------------------------ api
export async function api(route, body, query = {}) {
  const token = route === "new" || session.watch ? null : session.tokens[session.seat] || null;
  const params = route === "new" ? {} : { since: String(G.evCount) };
  if (session.gid && route !== "new") params.g = session.gid;
  if (session.watch && ["board", "state", "wait"].includes(route)) params.watch = "1";
  if (G.epoch !== null && G.evCount && route !== "new") params.ep = String(G.epoch);
  for (const [k, v] of Object.entries(query)) params[k] = String(v);
  if (offline.active) return offlineApi(route, body, params, token);
  // the seat key goes in a header, never the URL: proxies log URLs, and redact Authorization
  const headers = token ? { Authorization: `Bearer ${token}` } : {};
  const res = await fetch(`/api/${route}?${new URLSearchParams(params)}`, body === undefined ? { headers } : {
    method: "POST", headers: { ...headers, "Content-Type": "application/json" }, body: JSON.stringify(body),
  });
  noteServerBuild(res.headers.get("x-hexfield-build"));
  const data = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok) {
    const err = new Error(data.error || `HTTP ${res.status}`);
    err.data = data;
    err.status = res.status;
    throw err;
  }
  return data;
}

export const myDecision = () => S && !session.replay && !S.lobby && S.phase !== "game_over" && S.actor === S.human
  && !S.pending_offer && !S.takeback && (S.waiting_on || [S.human]).includes(S.human);
// the human seats the game is waiting for
export const awaited = () => (S && !session.replay ? S.waiting_on || [] : []);
// building is allowed in your main phase and in the special building phase (5-6 players)
export const building = () => myDecision() && (S.phase === "main" || S.phase === "special_build");
export const legal = () => (myDecision() ? S.legal : {});
export const can = (kind) => (legal().kinds || []).includes(kind);

// a touch-only device: no hover, no keyboard badges, "tap" in the copy
export const TOUCH = matchMedia("(hover: none) and (pointer: coarse)").matches;
export const DESKTOP_MQ = matchMedia("(min-width: 900px)");
export const roundName = () => (S.round ? `round ${S.round}` : "setup");
