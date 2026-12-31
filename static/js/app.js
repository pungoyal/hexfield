// Hexfield — browser client. Talks to src/web/server.rs; no dependencies.
// This module drives the game: boot, applying server views, the bot loop, wiring.

import { activateOffline, loadMe, openAccount, setOfflineHandler, wireAccount } from "./account.js";
import { buildBoard, clearGlow, clearSpotlight, fitBoard, glowCompare, glowFor, highlightNumber, highlightPlayer, highlightResource, onBoardClick, onBoardHover, onBoardKey, previewBuild, refreshPieceColors, renderPieces, renderTargets, wireBoardCamera } from "./board.js";
import {
  clearPinnedReview, closeCoach, closeKidCoach, decisionKey, glowSteps, newReviews, optSel, optSteps, pinReview, playHint, playKidHint,
  renderEvalBar, renderReviews, restoreReviewGlow, selectOpt, setStudy, showEval, showFullReview, showHint, showKidHint,
} from "./coach.js";
import {
  applyPreset, clearOffer, copyMatchSummary, dailyKey, newGameOptions, onTradeClick, openBotOffer, openDiscard, openNewGame, openPick, openPrefs, openTrade,
  renderPrefs, renderTrade, showGameOver, showHelp, showOpeningReport, showStats, syncNewGame, trade,
} from "./dialogs.js";
import { effects, handGains, isWideCockpit, isWideMonitor, modal, notifyUpdate, passivateTrade, recapTurn, setCockpitCollapsed, showEmote, syncCockpit, toast, wireCockpit } from "./effects.js";
import { leaveReplay, openJoin, openReplay, passDevice, renderLobby, renderReplay, wireGames } from "./games.js";
import { decorateKeys, onKey, renderKeys } from "./keys.js";
import {
  appendLog, pinLog, previewHandCost, renderActions, renderBank, renderDice, renderEcon, renderHand, renderPlayers,
  renderStatus, showVenturePeek, wireLog,
} from "./panels.js";
import { playSound, previewVoice, speak, stopSpeech, unlockAudio } from "./sound.js";
import { offline, setOfflineMode } from "./offline.js";
import { B, G, S, api, awaited, building, can, coachEnabled, flushPrefsSync, kidCoachEnabled, localSeats, myDecision, noteServerBuild, prefs, savePref, session, setB, setPrefsHydratedHandler, setS, setSession, setUpdateHandler } from "./state.js";
import { BUILD_NAMES, human } from "./text.js";
import { renderTutorial, startTutorial, stopTutorial } from "./tutorial.js";
import { $, $$, COSTS, RES, VENTURES, SPEEDS, save, setPlayerLook, sleep, store } from "./util.js";

const TITLE = document.title;

export let pollTimer = null;
let autoRollTimer = null;
let clockAnchor = null;
let clockWarnedKey = "";
function clearAutoRoll() {
  if (autoRollTimer) { clearTimeout(autoRollTimer); autoRollTimer = null; }
}

function updateTurnClock() {
  if (!S || !S.turn_seconds || S.lobby || S.phase === "game_over" || session.replay || !clockAnchor || clockAnchor.gid !== S.gid) return;
  const elapsed = Math.floor((Date.now() - clockAnchor.at) / 1000);
  const left = Math.max(0, clockAnchor.left - elapsed);
  const m = Math.floor(left / 60), s = left % 60;
  const txt = `${m}:${String(s).padStart(2, "0")}`;
  for (const el of $$("#players .turn-clock")) {
    if (el.textContent !== txt) el.textContent = txt;
    el.classList.toggle("warn", left > 0 && left <= 15);
    el.classList.toggle("over", left === 0);
  }
  if (left > 0 && left <= 15 && myDecision()) {
    const key = `${S.gid}:${S.turn}:${S.actor}`;
    if (clockWarnedKey !== key) {
      clockWarnedKey = key;
      playSound("tick");
    }
  }
}
setInterval(updateTurnClock, 1000);

export function syncSoundBtn() {
  const btn = $("#btn-sound");
  if (!btn) return;
  const label = prefs.sound ? "Mute tabletop sound effects" : "Enable tabletop sound effects";
  btn.setAttribute("aria-pressed", String(prefs.sound));
  btn.setAttribute("aria-label", label);
  btn.title = label;
  btn.querySelector("use")?.setAttribute("href", prefs.sound ? "#i-sound-on" : "#i-sound-off");
  if ($("#dlg-prefs")?.open) renderPrefs();
}

export function syncSpeedUI() {
  const lbl = $("#speed-label");
  if (lbl) lbl.textContent = prefs.speed[0].toUpperCase() + prefs.speed.slice(1);
  if ($("#dlg-prefs")?.open) renderPrefs();
}

export function cycleSpeed() {
  const order = ["fast", "normal", "slow"];
  savePref("speed", order[(order.indexOf(prefs.speed) + 1) % order.length]);
  syncSpeedUI();
  toast(`Bot speed: ${prefs.speed}`, "", "var(--muted)", 1200);
}

export function toggleAutoroll() {
  savePref("autoroll", !prefs.autoroll);
  maybeAutoRoll();
  if ($("#dlg-prefs")?.open) renderPrefs();
  toast(`Auto-roll: ${prefs.autoroll ? "on" : "off"}`, "", "var(--muted)", 1400);
}

export function toggleMarks() {
  savePref("marks", !prefs.marks);
  document.body.classList.toggle("marks", !!prefs.marks);
  if ($("#dlg-prefs")?.open) renderPrefs();
  toast(`Colour-blind marks: ${prefs.marks ? "on" : "off"}`, "", "var(--muted)", 1400);
}

export async function toggleMuteOffers() {
  savePref("mute", !prefs.mute);
  if ($("#dlg-prefs")?.open) renderPrefs();
  toast(`No bot offers: ${prefs.mute ? "on" : "off"}`, "", "var(--muted)", 1400);
  if (!S || session.replay || S.spectator) return;
  try { apply(await api("settings", { mute_offers: prefs.mute })); } catch (err) { toast(err.message, "", "var(--worst)"); }
  pump();
}

export async function toggleNotify() {
  if (!("Notification" in window)) return;
  if (prefs.notify && Notification.permission === "granted") {
    savePref("notify", false);
    if (S) render();
    toast("Turn alerts off", "", "var(--muted)", 1800);
    return;
  }
  let perm = Notification.permission;
  if (perm === "default") {
    try { perm = await Notification.requestPermission(); } catch { perm = "denied"; }
  }
  if (perm === "granted") {
    savePref("notify", true);
    if (S) render();
    toast("Turn alerts on", "We'll ping you when your move arrives in a background tab.", "var(--good)", 2600);
  } else {
    toast("Notifications blocked", "Allow notifications for this site in your browser settings.", "var(--muted)", 3200);
  }
}
export async function act(action) {
  if (G.busy) return false;
  clearAutoRoll();
  G.busy = true;
  G.holdAutoRoll = false;
  previewHandCost(null);
  clearSpotlight();
  let ok = false;
  try {
    const st = await api("act", { action });
    apply(st);
    ok = true;
  } catch (e) {
    toast(e.message, "", "var(--worst)");
  } finally {
    G.busy = false;
    render();
  }
  pump();
  return ok;
}

// ------------------------------------------------------------------ boot
// /#host=<key> makes this browser the host. The fragment never leaves the browser, so no
// proxy logs the key: it is posted, then dropped from the address bar. True once accepted.
async function hostLogin() {
  const key = new URLSearchParams(location.hash.slice(1)).get("host");
  if (key === null) return false;
  history.replaceState(null, "", location.pathname + location.search);
  try {
    const res = await fetch("/api/host", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ key }) });
    if (res.ok) toast("You are the host", "This browser can start, resume and delete games.", "var(--muted)", 2600);
    else toast("Wrong host key", "", "var(--worst)");
    return res.ok;
  } catch {
    toast("Couldn't reach the server", "", "var(--worst)");
    return false;
  }
}

let updateTimer = null;
let lastHealthCheck = 0;
async function checkForUpdate() {
  if (document.hidden || offline.active || navigator.onLine === false) return;
  const now = Date.now();
  if (now - lastHealthCheck < 15000) return;
  lastHealthCheck = now;
  try {
    const res = await fetch("/healthz", { cache: "no-store" });
    if (!res.ok) return;
    const hdr = res.headers.get("x-hexfield-build");
    if (hdr) { noteServerBuild(hdr); return; }
    const data = await res.json().catch(() => null);
    if (data?.build) noteServerBuild(data.build);
  } catch { /* offline or restarting: next check retries */ }
}
function startUpdateWatch() {
  setUpdateHandler(() => {
    notifyUpdate();
    if (updateTimer) { clearInterval(updateTimer); updateTimer = null; }
  });
  checkForUpdate();
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) flushPrefsSync({ keepalive: true });
    else checkForUpdate();
    syncWakeLock();
  });
  window.addEventListener("pagehide", () => flushPrefsSync({ keepalive: true }));
  updateTimer = setInterval(checkForUpdate, 60000);
}

// Keep mobile screens awake during active live games; release cleanly when hidden or finished.
let wakeLock = null;
async function syncWakeLock() {
  const want = !document.hidden && !!S && S.phase !== "game_over" && !session.replay;
  if (!navigator.wakeLock) return;
  if (!want) {
    if (wakeLock) { wakeLock.release().catch(() => {}); wakeLock = null; }
    return;
  }
  if (wakeLock) return;
  try {
    wakeLock = await navigator.wakeLock.request("screen");
    wakeLock.addEventListener("release", () => { wakeLock = null; });
  } catch { /* unsupported or blocked by power-saver */ }
}

export function enterLive(st) {
  enter(st);
  if (S.phase === "game_over") G.overShown = S.gid;
  pump();
}

async function enterOfflineMode() {
  activateOffline("manual");
  const acct = $("#dlg-account");
  if (acct?.open) acct.close();
  if (location.search) history.replaceState(null, "", location.pathname);
  try {
    const st = await api("board");
    if (st.nogame) return openNewGame(false);
    enterLive(st);
  } catch (e) {
    toast("Couldn't start offline mode", e.message, "var(--worst)");
    openNewGame(false);
  }
}

async function tryGoOnline() {
  try {
    const res = await fetch("/healthz", { cache: "no-store" });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    setOfflineMode(false);
    location.href = location.pathname;
  } catch {
    toast("Still offline", "No server connection yet — your offline games stay saved on this device.", "var(--muted)", 2800);
  }
}

function registerServiceWorker() {
  if (!("serviceWorker" in navigator)) return;
  navigator.serviceWorker.register("/sw.js").catch(() => {});
}

export async function boot() {
  wireUI();
  setPrefsHydratedHandler(() => {
    syncSoundBtn();
    syncSpeedUI();
    const rs = $("#reason-on");
    if (rs) rs.checked = !!prefs.reasons;
    $("#log")?.classList.toggle("no-why", !prefs.reasons);
    document.body.classList.toggle("marks", !!prefs.marks);
    setPlayerLook(S && !S.spectator ? S.human : -1, prefs.color, prefs.emblem);
    syncExperienceUI(false);
    if ($("#dlg-prefs")?.open) renderPrefs();
    if (S) { render(); refreshPieceColors(); }
  });
  registerServiceWorker();
  setOfflineHandler(enterOfflineMode);
  $("#btn-offline")?.addEventListener("click", tryGoOnline);
  window.addEventListener("online", () => {
    if (offline.active && offline.reason === "network") {
      toast("Back online", "Click Offline in the top bar whenever you want to reconnect to the server.", "var(--good)", 4000);
    }
  });
  startUpdateWatch();
  if (navigator.onLine !== false) await hostLogin();
  addEventListener("hashchange", async () => { if (!offline.active && await hostLogin()) location.reload(); });
  const me = await loadMe();
  const qs = new URLSearchParams(location.search);
  const want = offline.active ? null : qs.get("g");
  const wantWatch = !offline.active && want && qs.get("watch") === "1";
  if (wantWatch) setSession(want, {}, null, true);
  else if (want && want !== session.gid) setSession(want, {}, null, false); // an invite link to another game
  try {
    const st = await api("board");
    if (st.nogame) return openNewGame(false);
    if (st.join) return me.accounts && !me.user && !me.admin ? openAccount() : openJoin(st);
    enterLive(st);
  } catch {
    setSession(null, {}, null);
    openNewGame(false);
  }
}

// Show a game from scratch: a new one, a resumed one, another seat's view, or a replay.
export function enter(st) {
  if (st.tokens) setSession(st.gid, { ...(st.gid === session.gid ? session.tokens : {}), ...st.tokens }, null, false);
  else if (!session.replay && !st.spectator && st.gid !== session.gid) setSession(st.gid, {}, null, false);
  if (!session.replay) {
    if (offline.active) {
      if (location.search) history.replaceState(null, "", location.pathname);
    } else {
      history.replaceState(null, "", `?g=${st.gid}${st.spectator ? "&watch=1" : ""}`);
    }
  }
  clearAutoRoll();
  setPlayerLook(st.spectator ? -1 : st.human, prefs.color, prefs.emblem);
  // Apply per-seat Kid Mode when resuming/switching seats in a Family Table pass-and-play game
  const fam = !session.replay && !prefs.kidProfile && st.mode === "hotseat" ? store("familySeats", {})?.[st.gid] : null;
  if (fam && typeof fam[st.human] === "boolean" && prefs.minimal !== fam[st.human]) {
    prefs.minimal = fam[st.human];
    save("minimal", prefs.minimal);
    syncExperienceUI(false);
  }
  setS(null);
  setB(st.board);
  G.evCount = 0;
  G.prev = null;
  G.mode = null;
  G.reviewsSeen = st.reviews.length;
  G.tbSeen = st.takeback_result?.n ?? 0;
  G.overShown = null;
  G.hintKey = null;
  G.lastRoller = null;
  G.lastRollGain = null;
  G.emoteSeen = st.emote?.id || 0;
  G.wasMineOnline = false;
  G.rematchFollowed = null;
  clearSpotlight();
  previewHandCost(null);
  clearPinnedReview();
  $("#log").replaceChildren();
  G.logStick = true;
  $("#coach-out").replaceChildren();
  closeKidCoach();
  for (const el of $$("#toasts .toast:not(.toast-update)")) el.remove(); // verdicts and news of the game you just left
  for (const f of $$(".fly")) f.remove();
  $("#players").classList.remove("open");
  syncPlayersDisclosure();
  $("#recap").classList.remove("show");
  for (const id of ["#dlg-discard", "#dlg-botoffer", "#dlg-pick"]) { const d = $(id); if (d?.open) d.close(); }
  buildBoard();
  apply(st, true);
  syncWakeLock();
}

export async function newGame(opts) {
  const seatKids = opts._seatKids;
  const cleanOpts = { ...opts };
  delete cleanOpts._seatKids;
  leaveReplay();
  stopTutorial();
  const st = await api("new", cleanOpts);
  if (String(cleanOpts.seed || "").trim() === dailyKey() && cleanOpts.mode === "solo") {
    save("dailyActiveGid", st.gid);
  }
  if (cleanOpts.mode === "hotseat" && Array.isArray(seatKids) && seatKids.some(Boolean)) {
    const humanSeats = st.players.map((pl, idx) => (!pl.bot ? idx : -1)).filter((idx) => idx >= 0);
    const map = {};
    humanSeats.forEach((seatIdx, i) => { map[seatIdx] = !!seatKids[i]; });
    const all = store("familySeats", {});
    all[st.gid] = map;
    const keys = Object.keys(all);
    if (keys.length > 30) {
      for (const old of keys.slice(0, keys.length - 30)) delete all[old];
    }
    save("familySeats", all);
  }
  enter(st);
  G.reviewsSeen = 0;
  pump();
  return st;
}

export async function startGuidedGame() {
  for (const d of $$("dialog[open]")) d.close();
  stopTutorial();
  const restoreMinimal = () => {
    const savedMinimal = !!(prefs.kidProfile || store("minimal", false));
    if (prefs.minimal !== savedMinimal) {
      prefs.minimal = savedMinimal;
      syncExperienceUI(false);
    }
  };
  prefs.minimal = true;
  syncExperienceUI(false);
  try {
    const st = await newGame({
      mode: "solo", opponents: 3, level: "easy", name: G.me?.user?.name || "You",
      seed: "2026", styles: "mixed", dice: "balanced", layout: "beginner",
      win_fame: 10, friendly_bandit: true, discard_limit: 9, review: false,
    });
    startTutorial(st.gid, restoreMinimal);
    renderTutorial(S);
  } catch (e) {
    restoreMinimal();
    toast("Couldn't start guide", e.message, "var(--worst)");
  }
}

export async function startOpeningDrill() {
  for (const d of $$("dialog[open]")) d.close();
  savePref("minimal", false);
  savePref("coach", true);
  syncExperienceUI(false);
  try {
    G.drill = true;
    await newGame({
      mode: "solo", opponents: 3, level: "hard", name: "You",
      seed: "", styles: "mixed", dice: "balanced", layout: "random",
      win_fame: 10, friendly_bandit: false, discard_limit: 7, harbormaster: false, review: true,
    });
    toast("Opening Drill", "Place your 2 villages — you'll get an instant coach grade as soon as setup finishes!", "var(--coach)", 3400);
  } catch (e) {
    G.drill = false;
    toast("Couldn't start drill", e.message, "var(--worst)");
  }
}

// ------------------------------------------------------------------ apply
export function apply(st, initial = false) {
  // a response from a game that has since been replaced (e.g. a slow /step racing /new)
  if (!initial && S && st.gid && S.gid && st.gid !== S.gid) return;
  if (!initial && S && st.human !== S.human) return; // an answer for the seat that just handed the screen over
  // Drop stale out-of-order responses (e.g. an in-flight /state poll or /settings racing /undo or /act)
  if (!initial && S && !session.replay) {
    if (st.epoch !== undefined && S.epoch !== undefined && st.epoch < S.epoch) return;
    if (st.epoch === S.epoch && st.version !== undefined && S.version !== undefined && st.version < S.version) return;
  }
  if (st.reset_log || st.ev_total < G.evCount) {
    $("#log").replaceChildren();
    G.evCount = 0;
    G.logStick = true;
    G.lastRollGain = null;
    G.lastRoller = null;
    initial = true; // don't replay effects after an undo
  }
  const fresh = st.events.filter((e) => e.i >= G.evCount);
  for (const e of fresh) if (e.kind === "roll") G.lastRoller = e.p;
  G.prev = S;
  setS(st);
  G.evCount = st.ev_total;
  G.epoch = st.epoch ?? null;
  if (st.turn_seconds > 0 && st.turn_left != null && !st.lobby && st.phase !== "game_over") {
    clockAnchor = { gid: st.gid, left: st.turn_left, at: Date.now() };
  } else {
    clockAnchor = null;
  }
  appendLog(fresh);
  const wasMyTurn = !initial && G.prev && (G.prev.actor === G.prev.human && G.prev.phase === "pre_roll");
  const isNowMyTurn = !initial && S && S.actor === S.human && S.phase === "pre_roll" && !session.replay;
  if (isNowMyTurn && !wasMyTurn && (!G.prev || G.prev.turn !== S.turn)) playSound("turn");
  // Background turn alert for online games when your decision arrives while the tab is hidden
  if (S.mode === "online" && !S.spectator && !session.replay && !S.lobby && S.phase !== "game_over") {
    const mineNow = (S.waiting_on || []).includes(S.human);
    if (!initial && mineNow && !G.wasMineOnline && document.hidden) {
      playSound("turn", true);
      if (prefs.notify && "Notification" in window && Notification.permission === "granted") {
        try {
          const n = new Notification("Hexfield — Your move!", {
            body: S.pending_offer ? `${S.players[S.pending_offer.from]?.name || "Someone"} offered you a trade.` : "It's your turn at the table.",
            tag: "hexfield-turn",
          });
          n.onclick = () => { window.focus(); n.close(); };
        } catch { /* ignore notification errors */ }
      }
    }
    G.wasMineOnline = mineNow;
  } else {
    G.wasMineOnline = false;
  }
  if (!initial) { effects(fresh); handGains(fresh); }
  if (S.emote && S.emote.id !== G.emoteSeen) {
    G.emoteSeen = S.emote.id;
    showEmote(S.emote.seat, S.emote.kind);
  }
  recapTurn(fresh, initial);
  if (G.mode && !(S.legal[G.mode] || []).length) G.mode = null;
  if (G.hintKey && G.hintKey !== decisionKey()) closeCoach();
  render();
  pinLog();
  pollReviews();
  newReviews();
  renderLobby();
  renderReplay();
  syncTakeback();
  if (S.rematch_gid && S.rematch_gid !== S.gid && G.rematchFollowed !== S.rematch_gid && !session.replay) {
    followRematch(S.rematch_gid);
  }
  if (G.drill && !initial && G.prev?.phase?.startsWith("setup") && !S.phase.startsWith("setup")) {
    finishOpeningDrill();
  }
  if (S.phase === "game_over" && G.overShown !== S.gid && !session.replay) {
    G.overShown = S.gid;
    syncWakeLock();
    setTimeout(showGameOver, initial ? 0 : 900);
  }
}

async function finishOpeningDrill() {
  G.drill = false;
  G.holdAutoRoll = true;
  clearAutoRoll();
  // Give background setup reviews a brief moment to land so both village ratings appear cleanly
  for (let i = 0; i < 15 && S?.reviewing > 0; i++) {
    await sleep(160);
    try { apply(await api("state")); } catch { break; }
  }
  if (S) showOpeningReport(S);
}

async function followRematch(nextGid) {
  G.rematchFollowed = nextGid;
  if ($("#dlg-over")?.open) $("#dlg-over").close();
  if (session.watch || S?.spectator) {
    setSession(nextGid, {}, null, true);
  } else {
    const seat = S?.human;
    const tok = seat !== undefined && seat >= 0 ? session.tokens[seat] : null;
    setSession(nextGid, tok ? { [seat]: tok } : {}, seat, false);
  }
  try {
    const st = await api("board");
    enterLive(st);
    toast("Rematch!", "Fresh board with the same table.", "var(--good)", 3000);
  } catch (e) {
    toast("Couldn't join rematch", e.message, "var(--worst)");
  }
}


// ------------------------------------------------------------------ the game loop
// Runs whenever it isn't this screen's move: steps the bots, waits for players on other
// devices, and in pass-and-play hands the screen to the next person.
export async function pump() {
  if (G.pumping || !S || session.replay) return;
  G.pumping = true;
  try {
    // sync browser-level preferences (no bot offers, coaching) to the live game before stepping
    if (!S.lobby && !S.spectator) {
      const patch = {};
      if (S.mute_offers !== undefined && S.mute_offers !== prefs.mute) patch.mute_offers = prefs.mute;
      if (!coachEnabled() && S.review_on) patch.review = false;
      if (Object.keys(patch).length) {
        try { apply(await api("settings", patch)); } catch { /* the next round tries again */ }
      }
    }
    while (S && !session.replay && !G.stopPump && S.phase !== "game_over" && !$("#dlg-new").open) {
      if (S.spectator) {
        setThinking(S.actor);
        try { apply(await api("wait", undefined, { v: S.version })); } catch { await sleep(1500); }
        continue;
      }
      const waiting = S.waiting_on || [];
      if (waiting.includes(S.human)) break;
      const local = waiting.find((q) => localSeats().includes(q));
      if (local !== undefined) { await passDevice(local); continue; }
      if (S.lobby || waiting.length) { // someone on another device
        setThinking(waiting[0] ?? null);
        try { apply(await api("wait", undefined, { v: S.version })); } catch { await sleep(1500); }
        continue;
      }
      setThinking(S.actor);
      let st;
      try {
        st = await api("step", { v: S.version });
      } catch (e) {
        toast("Server error", e.message, "var(--worst)");
        break;
      }
      const before = S;
      apply(st);
      let wait = SPEEDS[prefs.speed] ?? 380;
      if (st.events.some((e) => e.kind === "roll")) wait += prefs.speed === "fast" ? 150 : 450;
      if (st.current !== before.current) wait += prefs.speed === "fast" ? 50 : 250;
      for (let left = wait; left > 0 && !G.stopPump; left -= 50) await sleep(Math.min(50, left));
    }
  } finally {
    G.pumping = false;
    setThinking(null);
    render();
  }
  if (S && !session.replay) openBotOffer(); // opens, refreshes or closes with the offer
  if (S && S.discard_owed && myDecision()) openDiscard();
  maybeAutoRoll();
}

// While it is your move the screen still needs news: reviews being worked out, and in
// a shared game the other players' answers to your offer.
export function pollReviews() {
  const watchRematch = S?.mode === "online" && S.phase === "game_over" && !S.rematch_gid;
  if (pollTimer || !S || session.replay || !(S.reviewing || (S.mode !== "solo" && S.phase !== "game_over") || watchRematch)) return;
  pollTimer = setTimeout(async () => {
    pollTimer = null;
    if (G.busy || G.pumping || undoing || $("#dlg-pass").open) return pollReviews();
    try {
      const st = await api("state");
      if (!G.busy && !undoing && st.gid === S?.gid) { apply(st); pump(); }
    } catch { /* next action will refresh */ }
  }, S.reviewing ? 900 : watchRematch ? 2200 : 1500);
}

export function maybeAutoRoll() {
  clearAutoRoll();
  if (prefs.minimal || G.holdAutoRoll || !prefs.autoroll || !myDecision() || S.phase !== "pre_roll") return;
  const kinds = S.legal.kinds || [];
  // only a ranger is worth playing before the roll; other ventures can wait until after it
  if (kinds.includes("roll") && !kinds.includes("play_ranger")) {
    const turn = S.turn;
    autoRollTimer = setTimeout(() => {
      autoRollTimer = null;
      if (!G.holdAutoRoll && S?.turn === turn && S.phase === "pre_roll" && myDecision()) act(["roll"]);
    }, 350);
  }
}

export function setThinking(p) {
  if (!S) return;
  $$(".player").forEach((el, i) => el.classList.toggle("thinking", i === p));
  renderStatus(p);
}

// ------------------------------------------------------------------ render
export function render() {
  if (!S || !B) return;
  // forced decisions: keep their dialog open even if it was dismissed
  const owe = myDecision() && S.phase === "discard" && S.discard_owed > 0;
  $("#btn-discard").hidden = !owe;
  $("#btn-answer").hidden = !S.pending_offer;
  if (!owe && $("#dlg-discard").open) $("#dlg-discard").close();
  if ($("#dlg-pick").open && (!(myDecision() && S.phase === "main") || S.venture_played)) $("#dlg-pick").close();
  if (!G.busy && !G.pumping) {
    if (owe && !$("#dlg-discard").open) queueMicrotask(openDiscard);
    if (!session.replay && (S.pending_offer || $("#dlg-botoffer").open)) queueMicrotask(openBotOffer);
  }
  const td = $("#dlg-trade");
  const liveTable = !session.replay && !S.lobby && S.phase !== "game_over";
  document.body.classList.toggle("in-lobby", !liveTable);
  if (isWideCockpit() && td.closest("#desk-slot")) {
    if (liveTable) {
      if (!td.open) { td.classList.add("docked-passive"); td.show(); }
      if (!(myDecision() && S.phase === "main")) {
        if (!td.classList.contains("docked-passive")) passivateTrade();
        if (trade.give.some(Boolean) || trade.want.some(Boolean) || trade.replies) clearOffer();
      }
    } else if (td.open) {
      td.close();
    }
  }
  if (td.open) renderTrade();
  renderPieces();
  renderTargets();
  renderKeys();
  renderPlayers();
  updateTurnClock();
  renderHand();
  renderActions();
  renderStatus(G.pumping ? S.actor : null);
  renderDice(false);
  renderBank();
  renderEcon();
  renderReviews();
  renderEvalBar();
  $("#seed").textContent = S.seed ? `seed ${S.seed}` : ""; // the server sends it once the game is over
  // alone, undo is always there; in a shared game it appears while your last decision can still be taken back
  const shared = S.mode !== "solo";
  $("#btn-undo").hidden = !!session.replay || (shared && !S.can_undo);
  $("#btn-undo").title = !shared ? "Undo your last decision (U)" : S.mode === "online" ? "Ask the others to let you take back your last decision (U)" : "Take back your last decision, if the table agrees (U)";
  document.body.classList.toggle("many", S.n > 4);
  document.body.classList.toggle("spectating", !!S.spectator);
  document.body.classList.toggle("my-turn", !!myDecision() || !!S.pending_offer);
  const emoteWrap = $("#emote-wrap");
  if (emoteWrap) emoteWrap.hidden = S.mode === "solo" || !!S.spectator || !!session.replay || !!S.lobby;
  const notifyBtn = $("#btn-notify");
  if (notifyBtn) {
    const showNotify = S.mode === "online" && !S.spectator && !session.replay && "Notification" in window;
    notifyBtn.hidden = !showNotify;
    const on = prefs.notify && Notification.permission === "granted";
    notifyBtn.setAttribute("aria-pressed", String(on));
    notifyBtn.title = on ? "Turn notifications on — click to disable" : "Notify me when it's my turn in a background tab";
  }
  const voiceBtn = $("#btn-voice");
  if (voiceBtn) {
    const showVoice = (prefs.minimal || prefs.voice) && !session.replay && "speechSynthesis" in window;
    voiceBtn.hidden = !showVoice;
    voiceBtn.setAttribute("aria-pressed", String(!!prefs.voice));
    voiceBtn.title = prefs.voice ? "Read-aloud voice on — click to mute" : "Read prompts aloud";
  }
  const kidCoachBtn = $("#btn-kid-coach");
  if (kidCoachBtn) {
    const showOwl = kidCoachEnabled() && !session.replay && !S.spectator && !S.lobby && S.phase !== "game_over";
    kidCoachBtn.hidden = !showOwl;
    kidCoachBtn.disabled = !(myDecision() || S.pending_offer);
  }
  renderTutorial(S);
  if (prefs.voice && !session.replay && !S.spectator) {
    const statusEl = $("#status");
    if (statusEl && (myDecision() || S.pending_offer || S.phase === "game_over")) {
      const clone = statusEl.cloneNode(true);
      for (const junk of clone.querySelectorAll("kbd, .muted, button")) junk.remove();
      const statusTxt = clone.textContent?.trim();
      if (statusTxt) speak(statusTxt, { key: decisionKey() });
    }
  }
  const title = (S.mode === "online" && awaited().includes(S.human) ? "● Your move · " : "") + TITLE;
  if (document.title !== title) document.title = title;
  $("#btn-undo").disabled = !S.can_undo;
  for (const b of $$(".dlg-undo")) b.hidden = !S.can_undo;
  $("#review-on").checked = S.review_on;
  $("#reviewing").hidden = !S.reviewing;
}

// ------------------------------------------------------------------ wiring
export function wireUI() {
  const board = $("#board");
  board.addEventListener("click", onBoardClick);
  board.addEventListener("keydown", onBoardKey);
  board.addEventListener("pointermove", onBoardHover);
  board.addEventListener("pointerleave", () => $("#tip").classList.remove("show"));

  $("#btn-roll").onclick = () => act(["roll"]);
  $("#dice").onclick = () => { if (can("roll") && !G.busy) act(["roll"]); };
  $("#btn-end").onclick = () => { G.mode = null; act(["end"]); };
  decorateKeys();
  $("#btn-venture").onclick = () => act(["buy_venture"]);
  $("#btn-trade").onclick = () => openTrade();
  $("#btn-discard").onclick = () => openDiscard();
  $("#btn-answer").onclick = () => openBotOffer();
  for (const b of $$("[data-mode]")) b.onclick = () => toggleMode(b.dataset.mode);
  $("#btn-hint").onclick = showHint;
  $("#btn-hint-tray").onclick = showHint;
  $("#btn-eval").onclick = showEval;
  $("#btn-review").onclick = showFullReview;
  wireCockpit(() => { if (S && B) render(); });
  wireBoardCamera();
  $("#btn-study").onclick = () => {
    if (session.replay) return;
    if (isWideMonitor()) {
      setCockpitCollapsed(isWideCockpit(), true);
      return;
    }
    const open = document.body.classList.contains("study-open") && !document.body.classList.contains("study-log");
    setStudy(!open, "coach");
  };
  $("#btn-log").onclick = () => {
    if (session.replay) return;
    const open = document.body.classList.contains("study-open") && document.body.classList.contains("study-log");
    setStudy(!open, "log");
  };
  $("#btn-study-close").onclick = () => setStudy(false);
  $("#btn-minimal")?.addEventListener("click", () => toggleMinimal());
  $("#btn-kid-coach")?.addEventListener("click", () => showKidHint());
  $("#kid-coach-card")?.addEventListener("click", (e) => {
    const actBtn = e.target.closest("[data-kc]");
    if (!actBtn) return;
    if (actBtn.dataset.kc === "play") playKidHint();
    else closeKidCoach();
  });
  $("#btn-voice")?.addEventListener("click", () => {
    savePref("voice", !prefs.voice);
    if (!prefs.voice) stopSpeech();
    else previewVoice();
    if ($("#dlg-prefs")?.open) renderPrefs();
    render();
  });
  $("#new-learn")?.addEventListener("click", () => startGuidedGame());
  $("#new-drill")?.addEventListener("click", () => startOpeningDrill());
  $("#info-body")?.addEventListener("click", (e) => {
    if (e.target.id === "help-learn") startGuidedGame();
    else if (e.target.id === "drill-next") startOpeningDrill();
    else if (e.target.id === "drill-play") { $("#dlg-info").close(); G.holdAutoRoll = false; pump(); }
  });
  $("#btn-coach-off")?.addEventListener("click", () => toggleCoach(false));
  $("#btn-fullscreen")?.addEventListener("click", () => toggleFullscreen());
  syncExperienceUI(false);
  document.addEventListener("fullscreenchange", () => {
    const active = !!document.fullscreenElement;
    if (active !== document.body.classList.contains("fullscreen")) applyFullscreenUI(active);
  });
  $("#btn-undo").onclick = undo;
  for (const b of $$(".dlg-undo")) b.onclick = undo;
  $("#btn-stats").onclick = showStats;
  $("#btn-help").onclick = showHelp;
  $("#btn-prefs")?.addEventListener("click", () => openPrefs());
  $("#new-open-prefs")?.addEventListener("click", () => openPrefs());
  $("#btn-new").onclick = () => openNewGame(true);
  $("#status").addEventListener("click", async (e) => {
    if (e.target.closest("#show-over")) showGameOver();
    if (e.target.closest("#tb-withdraw")) answerTakeback(false);
    const qb = e.target.closest("[data-quick-bank]");
    if (qb && !G.busy) {
      const [give, get, build] = qb.dataset.quickBank.split(":");
      if (await act(["bank", Number(give), Number(get)])) {
        if (["trail", "settle", "town"].includes(build) && can(build)) { G.mode = build; render(); }
      }
    }
  });

  // Tactile audio toggle + unlock on first valid user activation
  syncSoundBtn();
  const tryUnlockAudio = () => {
    if (!prefs.sound) return;
    unlockAudio().then((ok) => {
      if (!ok) return;
      document.removeEventListener("pointerdown", tryUnlockAudio);
      document.removeEventListener("keydown", tryUnlockAudio);
    });
  };
  document.addEventListener("pointerdown", tryUnlockAudio, { passive: true });
  document.addEventListener("keydown", tryUnlockAudio, { passive: true });
  $("#btn-sound")?.addEventListener("click", () => {
    savePref("sound", !prefs.sound);
    syncSoundBtn();
    if (prefs.sound) unlockAudio().then((ok) => { if (ok) playSound("tick"); });
  });

  // Quiet keyboard badges for mouse players; surface them crisply when using the keyboard
  document.addEventListener("keydown", (e) => {
    if (!e.metaKey && !e.ctrlKey && !["Shift", "Alt", "Meta", "Control"].includes(e.key)) {
      document.body.classList.add("kb-active");
    }
  }, { passive: true });
  document.addEventListener("pointerdown", () => {
    document.body.classList.remove("kb-active");
  }, { passive: true });

  // Interactive board cross-highlighting: Hand cards, Income rows/numbers, Player cards, Build previews
  let pinnedRes = null;
  $("#hand").addEventListener("pointerover", (e) => {
    const c = e.target.closest(".rcard");
    if (c && e.pointerType === "mouse") highlightResource(c.dataset.res);
  });
  $("#hand").addEventListener("pointerleave", () => { if (!pinnedRes) clearSpotlight(); });
  $("#hand").addEventListener("click", (e) => {
    const c = e.target.closest(".rcard");
    if (!c) return;
    if (pinnedRes === c.dataset.res) { pinnedRes = null; clearSpotlight(); return; }
    pinnedRes = c.dataset.res;
    highlightResource(pinnedRes);
    if (prefs.minimal) playSound("tick");
  });
  document.addEventListener("pointerdown", (e) => {
    if (pinnedRes && !e.target.closest("#hand")) { pinnedRes = null; clearSpotlight(); }
  }, { passive: true });
  $("#econ").addEventListener("pointerover", (e) => {
    if (e.pointerType !== "mouse") return;
    const num = e.target.closest(".ec-num");
    if (num) return highlightNumber(Number(num.dataset.num));
    const row = e.target.closest(".ec-row");
    if (row) highlightResource(row.dataset.res);
  });
  $("#econ").addEventListener("pointerleave", clearSpotlight);
  $("#players").addEventListener("pointerover", (e) => {
    const pl = e.target.closest(".player");
    if (pl && e.pointerType === "mouse") highlightPlayer(Number(pl.dataset.p));
  });
  $("#players").addEventListener("pointerleave", clearSpotlight);
  $("#bank").addEventListener("pointerover", (e) => {
    const bk = e.target.closest(".bk[data-res]");
    if (bk && e.pointerType === "mouse") highlightResource(bk.dataset.res);
  });
  $("#bank").addEventListener("pointerleave", clearSpotlight);
  const buildBar = $(".actions .build");
  const clearBuildPreview = () => { previewHandCost(null); clearSpotlight(); };
  buildBar.addEventListener("pointerover", (e) => {
    if (e.pointerType !== "mouse") return;
    const b = e.target.closest(".btn.tool[data-cost]");
    if (!b) return clearBuildPreview();
    previewHandCost(b.dataset.cost);
    if (!b.disabled && b.dataset.mode) previewBuild(b.dataset.mode);
    else clearSpotlight();
  });
  buildBar.addEventListener("pointerleave", clearBuildPreview);
  buildBar.addEventListener("focusin", (e) => {
    const b = e.target.closest(".btn.tool[data-cost]");
    if (!b) return;
    previewHandCost(b.dataset.cost);
    if (!b.disabled && b.dataset.mode) previewBuild(b.dataset.mode);
  });
  buildBar.addEventListener("focusout", clearBuildPreview);
  // In Kid Mode, tapping a greyed-out build button shows which cards you still need and highlights them in hand
  buildBar.addEventListener("click", (e) => {
    if (!prefs.minimal || !myDecision() || !["main", "special_build"].includes(S?.phase)) return;
    if (e.target.closest("button:not(:disabled)")) return;
    const b = $$(".btn.tool:disabled[data-cost]", buildBar).find((el) => {
      const r = el.getBoundingClientRect();
      return e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
    });
    if (!b) return;
    const costKey = b.dataset.cost, name = BUILD_NAMES[costKey];
    const miss = COSTS[costKey].map((n, r) => Math.max(0, n - S.hand[r]));
    previewHandCost(costKey);
    clearTimeout(buildBar._kidTimer);
    buildBar._kidTimer = setTimeout(() => previewHandCost(null), 2200);
    playSound("tick");
    if (miss.some(Boolean)) {
      const need = miss.map((n, r) => (n ? `${n} ${RES[r]}` : "")).filter(Boolean).join(" + ");
      toast(`Need more cards for a ${name}`, `You still need ${need}!`, "var(--brass)", 2600);
    } else {
      const msg = costKey === "town" ? "Build a village first, then upgrade it to a town!"
        : costKey === "venture" ? "No more special cards left!"
        : "Build a trail first to reach an open spot!";
      toast(`Can't build a ${name} yet`, msg, "var(--muted)", 2600);
    }
  });

  // Quick presets in Set the Table (both adult & Kid Profile adventures)
  for (const id of ["#new-presets", "#kid-presets"]) {
    $(id)?.addEventListener("click", (e) => {
      const b = e.target.closest("[data-preset]");
      if (b) applyPreset(b.dataset.preset);
    });
  }
  // phones size the board to what the tray leaves (it grows with ventures and warnings)
  new ResizeObserver(() => document.documentElement.style.setProperty("--tray-h", `${$(".tray").offsetHeight}px`)).observe($(".tray"));
  // phones show the players as a strip of counters: a tap opens the full cards, another or outside click closes them
  $("#players").addEventListener("click", async (e) => {
    const rep = e.target.closest("[data-replace-bot]");
    if (rep) {
      e.stopPropagation();
      const seat = Number(rep.dataset.replaceBot);
      if (rep.dataset.sure !== "1") {
        rep.dataset.sure = "1";
        rep.textContent = "Confirm bot?";
        return;
      }
      rep.disabled = true;
      try {
        apply(await api("replace_bot", { seat }));
        toast("Seat replaced with bot", "The game continues smoothly!", "var(--good)", 2800);
        pump();
      } catch (err) {
        toast("Couldn't replace player", err.message, "var(--worst)");
        renderPlayers();
      }
      return;
    }
    if (MOBILE_PLAYERS_MQ.matches) {
      $("#players").classList.toggle("open");
      syncPlayersDisclosure();
    }
  });
  $("#players").addEventListener("keydown", (e) => {
    if (!MOBILE_PLAYERS_MQ.matches) return;
    if (e.key !== "Enter" && e.key !== " ") return;
    if (e.target !== e.currentTarget && e.target.closest("button, a, input")) return;
    e.preventDefault();
    $("#players").classList.toggle("open");
    syncPlayersDisclosure();
  });
  MOBILE_PLAYERS_MQ.addEventListener("change", syncPlayersDisclosure);
  syncPlayersDisclosure();
  document.addEventListener("pointerdown", (e) => {
    const pl = $("#players");
    if (pl?.classList.contains("open") && !e.target.closest("#players")) {
      pl.classList.remove("open");
      syncPlayersDisclosure();
    }
  }, { passive: true });
  $("#tb-yes").onclick = () => closeTakeback(true);
  $("#tb-no").onclick = () => closeTakeback(false);
  $("#dlg-takeback").addEventListener("cancel", (e) => e.preventDefault());
  // however the confirmation goes away (the pass curtain closes every dialog), the undo that asked gets its answer
  $("#dlg-takeback").addEventListener("close", () => { tbAnswer?.(false); tbAnswer = null; });
  $("#seed").onclick = () => {
    if (!S?.seed) return;
    navigator.clipboard?.writeText(S.seed).then(() => toast("Seed copied", `Start a new game with seed ${S.seed} to play this board again.`, "var(--muted)", 2600), () => {});
  };

  const vh = $("#venturehand");
  // the close-up follows the mouse and the keyboard; on a touch screen, press and hold
  let held = null, heldShown = false;
  vh.addEventListener("pointerover", (e) => { if (e.pointerType === "mouse") showVenturePeek(e.target.closest(".dcard")); });
  vh.addEventListener("pointerleave", (e) => { if (e.pointerType === "mouse") showVenturePeek(null); });
  vh.addEventListener("focusin", (e) => { if (e.target.matches(".dcard:focus-visible")) showVenturePeek(e.target); });
  vh.addEventListener("focusout", () => showVenturePeek(null));
  vh.addEventListener("pointerdown", (e) => {
    const c = e.target.closest(".dcard");
    if (e.pointerType === "mouse" || !c) return;
    heldShown = false;
    held = setTimeout(() => { heldShown = true; showVenturePeek(c); }, 380);
  });
  const letGo = () => { clearTimeout(held); if (heldShown) setTimeout(() => showVenturePeek(null), 1600); };
  for (const t of ["pointerup", "pointercancel"]) vh.addEventListener(t, letGo);
  vh.addEventListener("contextmenu", (e) => { if (e.target.closest(".dcard") && heldShown) e.preventDefault(); });
  vh.addEventListener("click", (e) => {
    // a press-and-hold was a look, not a play
    if (heldShown) { heldShown = false; return; }
    const card = e.target.closest(".dcard");
    if (!card || G.busy) return;
    if (!card.classList.contains("playable")) {
      if (prefs.minimal) {
        showVenturePeek(card);
        clearTimeout(vh._peekTimer);
        vh._peekTimer = setTimeout(() => showVenturePeek(null), 2200);
      }
      return;
    }
    showVenturePeek(null);
    const k = Number(card.dataset.venture);
    if (k === 3) openPick("hoard");
    else if (k === 4) openPick("windfall");
    else act([VENTURES[k].play]);
  });

  const co = $("#coach-out");
  co.addEventListener("pointerover", (e) => {
    const li = e.target.closest(".opt");
    if (li && e.pointerType === "mouse") glowSteps(optSteps(Number(li.dataset.i)), Number(li.dataset.i));
  });
  co.addEventListener("pointerleave", () => (optSel !== null ? glowSteps(optSteps(optSel), optSel) : clearGlow()));
  co.addEventListener("focusin", (e) => { const li = e.target.closest(".opt"); if (li) selectOpt(li, false); });
  co.addEventListener("click", (e) => {
    if (e.target.closest(".co-x")) return closeCoach();
    const b = e.target.closest(".do");
    if (b) return playHint(Number(b.dataset.i));
    const li = e.target.closest(".opt");
    if (li) selectOpt(li, true);
  });

  $("#log").addEventListener("pointerover", (e) => {
    const li = e.target.closest("li");
    if (!li) return clearGlow();
    if (li.dataset.v) glowFor(["settle", Number(li.dataset.v)]);
    else if (li.dataset.e) glowFor(["trail", Number(li.dataset.e)]);
    else if (li.dataset.h) glowFor(["bandit", Number(li.dataset.h)]);
    else clearGlow();
  });
  $("#log").addEventListener("pointerleave", clearGlow);
  $("#reviews").addEventListener("pointerover", (e) => {
    const li = e.target.closest(".rev");
    if (!li) return restoreReviewGlow();
    clearGlow();
    glowCompare(li.dataset.b ? JSON.parse(li.dataset.b) : null, li.dataset.a ? JSON.parse(li.dataset.a) : null);
  });
  $("#reviews").addEventListener("pointerleave", restoreReviewGlow);
  $("#reviews").addEventListener("click", (e) => {
    const li = e.target.closest(".rev");
    if (li) pinReview(li);
  });
  $("#reviews").addEventListener("keydown", (e) => {
    if (e.key !== "Enter" && e.key !== " ") return;
    const li = e.target.closest(".rev");
    if (!li) return;
    e.preventDefault();
    pinReview(li);
  });

  $("#review-on").onchange = async (e) => { try { apply(await api("settings", { review: e.target.checked })); } catch { /* ignore */ } };
  const reasons = $("#reason-on");
  reasons.checked = prefs.reasons;
  $("#log").classList.toggle("no-why", !prefs.reasons);
  reasons.onchange = () => { savePref("reasons", reasons.checked); $("#log").classList.toggle("no-why", !prefs.reasons); };

  syncSpeedUI();
  $("#btn-speed")?.addEventListener("click", cycleSpeed);
  document.body.classList.toggle("marks", !!prefs.marks);

  $("#dlg-trade").addEventListener("click", onTradeClick);

  // new game dialog
  const f = $("#form-new");
  f.addEventListener("change", syncNewGame);
  $("#dlg-new").addEventListener("close", async () => {
    const dlg = $("#dlg-new");
    if (dlg.returnValue === "saved") return;
    if (dlg.returnValue !== "start") { if (!S) openNewGame(false); else pump(); return; }
    dlg.returnValue = "";
    try { await newGame(newGameOptions()); } catch (e) { toast("Couldn't start", e.message, "var(--worst)"); openNewGame(!!S); }
  });
  $("#over-new").onclick = () => { $("#dlg-over").close(); openNewGame(true); };
  $("#over-body").addEventListener("click", async (e) => {
    if (e.target.id === "over-all") { $("#dlg-over").close(); showFullReview(); return; }
    const retry = e.target.closest("[data-branch-at]");
    if (retry) {
      const entry = Number(retry.dataset.branchAt);
      $("#dlg-over").close();
      try {
        const st = await api("branch", { id: S.gid, entry });
        enter(st);
        toast("Practicing from your miss", "Same board and dice — try a different line!", "var(--good)", 5000);
        pump();
      } catch (err) { toast("Couldn't branch here", err.message, "var(--worst)"); }
    }
  });
  $("#over-watch").onclick = () => { $("#dlg-over").close(); openReplay(S.gid); };
  $("#over-share")?.addEventListener("click", () => copyMatchSummary());
  $("#over-rematch")?.addEventListener("click", async () => {
    $("#dlg-over").close();
    try {
      const st = await api("rematch", {});
      enterLive(st);
      toast("Rematch!", "Fresh board dealt for the same table.", "var(--good)", 3000);
    } catch (e) { toast("Couldn't start rematch", e.message, "var(--worst)"); }
  });
  $("#btn-emote")?.addEventListener("click", (e) => {
    e.stopPropagation();
    const pop = $("#emote-pop");
    const open = pop.hidden;
    pop.hidden = !open;
    $("#btn-emote").setAttribute("aria-expanded", String(open));
  });
  $("#emote-pop")?.addEventListener("click", async (e) => {
    const b = e.target.closest("[data-emote]");
    if (!b) return;
    $("#emote-pop").hidden = true;
    $("#btn-emote")?.setAttribute("aria-expanded", "false");
    try { apply(await api("emote", { kind: b.dataset.emote })); } catch (err) { toast(err.message, "", "var(--muted)", 1800); }
  });
  document.addEventListener("click", (e) => {
    const pop = $("#emote-pop");
    if (pop && !pop.hidden && !e.target.closest("#emote-wrap")) {
      pop.hidden = true;
      $("#btn-emote")?.setAttribute("aria-expanded", "false");
    }
  });
  $("#btn-notify")?.addEventListener("click", toggleNotify);
  $("#over-replay").onclick = async () => {
    $("#dlg-over").close();
    const bots = S.players.filter((pl) => pl.bot).length;
    const botStyles = new Set(S.players.filter((pl) => pl.bot && pl.style).map((pl) => pl.style));
    const styles = botStyles.size === 1 && botStyles.has("balanced") ? "balanced" : "mixed";
    const opts = { mode: S.mode, opponents: bots, level: S.level, seed: S.seed, styles, dice: S.options.dice, layout: S.options.layout, win_fame: S.win_fame || 10, friendly_bandit: !!S.friendly_bandit, discard_limit: S.discard_limit ?? 7, harbormaster: !!S.harbormaster_on, turn_seconds: S.turn_seconds || 0, review: coachEnabled() };
    if (S.mode === "solo") Object.assign(opts, { seat: S.human + 1, name: S.players[S.human].name });
    else {
      const humanSeats = S.players.map((pl, i) => (!pl.bot ? i : -1)).filter((i) => i >= 0);
      Object.assign(opts, { humans: humanSeats.length, names: humanSeats.map((i) => S.players[i].name) });
      const fam = store("familySeats", {})?.[S.gid];
      if (S.mode === "hotseat" && fam) opts._seatKids = humanSeats.map((i) => !!fam[i]);
    }
    try { await newGame(opts); } catch (e) { toast("Couldn't start", e.message, "var(--worst)"); }
  };

  // forced decisions can't be escaped; they reopen if dismissed
  for (const id of ["#dlg-discard", "#dlg-botoffer"]) {
    $(id).addEventListener("cancel", (e) => e.preventDefault());
  }

  // Mouse clicks on chrome buttons & switches should never trap focus (while preserving keyboard Tab + Space)
  for (const sel of [".topbar", ".camera-hud", ".coach-head"]) {
    $(sel)?.addEventListener("click", (e) => {
      const ctrl = e.target.closest("button, input[type=checkbox]");
      if (ctrl && e.detail > 0) ctrl.blur();
    });
  }

  window.addEventListener("keydown", onKey, true);
  wireLog();
  wireGames();
  wireAccount();
}

export function toggleMode(m) {
  if (!building() || !can(m)) return;
  G.mode = G.mode === m ? null : m;
  clearSpotlight();
  previewHandCost(null);
  render();
}

// ------------------------------------------------------------------ desktop full screen theater
let fsCollapsedCockpit = false;
function applyFullscreenUI(on) {
  const was = document.body.classList.contains("fullscreen");
  document.body.classList.toggle("fullscreen", on);
  const btn = $("#btn-fullscreen");
  if (btn) {
    const label = on ? "Exit full screen" : "Enter full screen";
    btn.setAttribute("aria-pressed", String(on));
    btn.setAttribute("aria-label", label);
    btn.title = `${label} (Shift+Z)`;
    btn.querySelector("use")?.setAttribute("href", on ? "#i-fs-exit" : "#i-fs-enter");
  }
  let framed = false;
  if (on && !was && !session.replay) {
    if (isWideCockpit()) {
      fsCollapsedCockpit = true;
      setCockpitCollapsed(true, true);
      framed = true;
    } else if (document.body.classList.contains("study-open")) {
      setStudy(false);
      framed = true;
    }
  } else if (!on && was) {
    if (fsCollapsedCockpit && isWideMonitor() && !prefs.minimal && !session.replay) {
      setCockpitCollapsed(false, true);
      framed = true;
    }
    fsCollapsedCockpit = false;
  }
  if (!framed) fitBoard(true);
}

export function toggleFullscreen(force) {
  const want = force === undefined ? !document.body.classList.contains("fullscreen") : !!force;
  applyFullscreenUI(want);
  if (want && !document.fullscreenElement && document.documentElement.requestFullscreen) {
    document.documentElement.requestFullscreen().catch(() => {});
  } else if (!want && document.fullscreenElement && document.exitFullscreen) {
    document.exitFullscreen().catch(() => {});
  }
}

const MOBILE_PLAYERS_MQ = matchMedia("(max-width: 899px)");
function syncPlayersDisclosure() {
  const pl = $("#players");
  if (!pl) return;
  if (MOBILE_PLAYERS_MQ.matches) {
    pl.setAttribute("role", "button");
    pl.tabIndex = 0;
    const open = pl.classList.contains("open");
    pl.setAttribute("aria-expanded", String(open));
    pl.setAttribute("aria-label", open ? "Players — tap to collapse" : "Players — tap to expand details");
  } else {
    pl.classList.remove("open");
    pl.removeAttribute("role");
    pl.removeAttribute("tabindex");
    pl.removeAttribute("aria-expanded");
    pl.setAttribute("aria-label", "Players");
  }
}

// ------------------------------------------------------------------ coach & minimal no-distraction UI
export function syncExperienceUI(animate = false, { syncReview = false } = {}) {
  if (prefs.kidProfile && !prefs.minimal) {
    savePref("minimal", true);
  }
  const minimal = !!prefs.minimal;
  const coached = coachEnabled();
  document.body.classList.toggle("minimal", minimal);
  document.body.classList.toggle("kid-profile", !!prefs.kidProfile);
  document.body.classList.toggle("kid-coach-on", kidCoachEnabled());
  document.body.classList.toggle("coach-off", !coached);
  const btn = $("#btn-minimal");
  if (btn) {
    const label = minimal ? "Exit Kid Mode" : "Kid Mode — simple tabletop";
    btn.setAttribute("aria-pressed", String(minimal));
    btn.setAttribute("aria-label", label);
    btn.title = `${label} (Shift+X)`;
  }
  if (minimal) $("#recap")?.classList.remove("show");
  if (!kidCoachEnabled()) closeKidCoach();
  if (!coached && !session.replay) {
    closeCoach();
    if (!isWideMonitor() && document.body.classList.contains("study-open") && !document.body.classList.contains("study-log")) {
      setStudy(false);
    }
  }
  syncCockpit(() => { if (S && B) render(); }, animate);
  if ($("#dlg-prefs")?.open) renderPrefs();
  if (S && !session.replay && !S.lobby && !S.spectator) {
    // Always disable server-side move reviews when Coach is off; only re-enable on explicit Coach activation
    // so manually unchecking #review-on sticks across Preferences edits and reloads.
    if (!coached && S.review_on) {
      api("settings", { review: false }).then((st) => apply(st), () => {});
    } else if (coached && syncReview && !S.review_on) {
      api("settings", { review: true }).then((st) => apply(st), () => {});
    }
  }
}

export function toggleMinimal(force) {
  if (prefs.kidProfile && force !== true) {
    toast("🌟 Kid Profile is active", "Switch profiles anytime in Preferences (Shift+P).", "var(--brass)", 2600);
    return;
  }
  savePref("minimal", force === undefined ? !prefs.minimal : !!force);
  syncExperienceUI(true, { syncReview: !prefs.minimal && coachEnabled() });
  toast(
    prefs.minimal ? "★ Kid Mode on!" : "Full table UI",
    prefs.minimal ? "Simple board, big buttons, and stars to 10! (Shift+X to exit)" : coachEnabled() ? "Telemetry and coaching restored." : "Telemetry restored (coach is off · Shift+K to enable).",
    prefs.minimal ? "var(--brass)" : "var(--muted)",
    2200,
  );
}

export function toggleCoach(force) {
  if (prefs.kidProfile) {
    savePref("kidCoach", force === undefined ? !prefs.kidCoach : !!force);
    syncExperienceUI(false);
    if (S) render();
    toast(
      prefs.kidCoach ? "🦉 Owl Helper on!" : "Owl Helper off",
      prefs.kidCoach ? "Tap Help whenever you want a fun move tip!" : "Zero hints — pure island play!",
      prefs.kidCoach ? "var(--brass)" : "var(--muted)",
      2200,
    );
    return;
  }
  if (prefs.minimal && force !== false) {
    savePref("minimal", false);
    savePref("coach", true);
  } else {
    savePref("coach", force === undefined ? !prefs.coach : !!force);
  }
  syncExperienceUI(true, { syncReview: coachEnabled() });
  toast(
    coachEnabled() ? "Coach on" : "Coach off",
    coachEnabled() ? "Move reviews, hints, and trade advice enabled." : "No hints, reviews, or trade spoilers · Shift+K to turn back on.",
    "var(--muted)",
    2200,
  );
}

// ------------------------------------------------------------------ taking a move back in a shared game
// Online the other players are asked and all have to allow it; around one screen the table
// agrees out loud and this only confirms.
let tbAnswer = null; // resolves the confirmation on a shared screen
function askTakeback(kind, title, sub, yes, no) {
  const dlg = $("#dlg-takeback");
  dlg.dataset.kind = kind;
  $("#tb-title").textContent = title;
  $("#tb-sub").textContent = sub;
  $("#tb-yes").firstChild.nodeValue = yes;
  $("#tb-no").firstChild.nodeValue = no;
  // Space confirms what you asked for yourself, never a request that arrives from someone else
  $("#tb-yes").classList.toggle("obvious", kind !== "answer");
  if (!dlg.open) modal(dlg);
}
function closeTakeback(ok) {
  const dlg = $("#dlg-takeback");
  dlg.close();
  if (dlg.dataset.kind === "answer") answerTakeback(ok);
  else { tbAnswer?.(ok); tbAnswer = null; }
}
let tbSending = false; // your answer is on its way: don't ask again meanwhile
async function answerTakeback(ok) {
  tbSending = true;
  try { apply(await api("takeback", { ok })); } catch (e) { toast(e.message, "", "var(--worst)"); }
  tbSending = false;
  pump();
}
export function syncTakeback() {
  const dlg = $("#dlg-takeback"), t = S.takeback, r = S.takeback_result;
  const who = (p) => (p === S.human ? "You" : S.players[p].name);
  if (r && r.n !== G.tbSeen) {
    G.tbSeen = r.n;
    if (r.ok) { G.mode = null; G.holdAutoRoll = true; } // the position stepped back: don't roll it forward again
    if (r.ok) toast(`${who(r.from)} took a move back`, human(r.label), "var(--muted)", 3600);
    else toast(r.by === r.from ? `${who(r.from)} withdrew the take-back` : `${who(r.by)} said no to the take-back`, "The move stands.", "var(--muted)", 3600);
  }
  if (t?.mine && !session.replay) {
    if (!dlg.open && !tbSending) askTakeback("answer", `${S.players[t.from].name} asks to take a move back`, `The move: ${human(t.label)}. Everything since then is replayed from there. It only happens if every player allows it.`, "Allow", "Refuse");
  } else if (dlg.open && dlg.dataset.kind === "answer") dlg.close();
}

export let undoing = false;
export async function undo() {
  if (!S?.can_undo || session.replay || undoing || $("#dlg-pass").open) return; // (nobody's turn while the screen changes hands)
  const targetGid = S.gid;
  clearAutoRoll();
  undoing = true;
  if (S.mode === "hotseat") {
    askTakeback("confirm", "Take your last decision back?", "Only if everyone at the table agrees. The dice and the cards stay as they were.", "Take it back", "Keep it");
    const ok = await new Promise((resolve) => { tbAnswer = resolve; });
    if (!ok) { undoing = false; return; }
  }
  // undo is always allowed: let the bots finish their current step and any request land first
  // (online the loop is waiting for other people, and the request goes out beside it)
  if (S.mode !== "online") {
    G.stopPump = true;
    while (G.busy || G.pumping) await sleep(40);
    G.stopPump = false;
  }
  // If the table switched games (or undo is no longer valid) while waiting, bail out cleanly.
  if (!S || S.gid !== targetGid || !S.can_undo || session.replay) {
    undoing = false;
    return;
  }
  // forced dialogs (discard, a bot's offer) and the game-over screen give way to the undo
  // (the trade dialog stays: taking back a bank trade leaves you where you made it)
  for (const d of $$("dialog[open]")) if (d.id !== "dlg-new" && d.id !== "dlg-trade") d.close();
  G.busy = true;
  try {
    G.mode = null;
    G.holdAutoRoll = true;
    const st = await api("undo", {});
    apply(st);
    clearOffer();
    G.holdAutoRoll = S.phase === "pre_roll";
    G.reviewsSeen = S.reviews.length;
    G.overShown = null; // undoing out of a finished game: show the result again if it ends again
    // stepped back to before you could trade (say, before the roll): unfocus docked desk or close modal
    if ($("#dlg-trade").open && !(myDecision() && S.phase === "main")) {
      if ($("#dlg-trade").closest("#desk-slot")) passivateTrade();
      else $("#dlg-trade").close();
    }
    if (S.takeback) toast("Asked the others", `They decide whether you may take back: ${human(S.takeback.label)}`, "var(--muted)", 3600);
    else toast(`Undid: ${st.undone ? human(st.undone) : "your last decision"}`, "Same dice, different choices.", "var(--muted)", 2600);
  } catch (e) {
    toast(e.message, "", "var(--worst)");
  }
  G.busy = false;
  undoing = false;
  render();
  pump();
}

boot();
