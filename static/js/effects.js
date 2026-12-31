// What a change looks like: dice, flying cards, the turn recap, toasts.

import { clearSpotlight, fitBoard, syncDrawerClearance } from "./board.js";
import { renderDice } from "./panels.js";
import { playSound, speakEvent } from "./sound.js";
import { B, DESKTOP_MQ, G, S, els, prefs } from "./state.js";
import { hexName } from "./text.js";
import { $, RES, cardArt, delta, esc, flash, parseCards, pc, resIcon } from "./util.js";

// ------------------------------------------------------------------ effects
export function effects(evs) {
  let playedRoll = false, playedGain = false, playedBuild = null, playedTrade = false, playedVenture = false, playedBandit = false, playedAward = false, playedWin = false;
  let celebrateKind = null;
  let botQuip = null;
  for (const e of evs) {
    if (e.kind === "roll" && S.last_roll) {
      const total = S.last_roll[2];
      G.lastRollGain = [0, 0, 0, 0, 0];
      for (const x of evs) {
        if (x.kind === "produce" && x.p === S.human) parseCards(x.msg).forEach((n, r) => { G.lastRollGain[r] += n; });
      }
      renderDice(true);
      playedRoll = total === 7 ? "seven" : "roll";
      if (total === 7 && e.p !== null && e.p !== S.human && S.players[e.p]?.bot) botQuip = [e.p, "Whoa, a 7!"];
      if (total !== 7) {
        B.hexes.forEach((h, i) => {
          if (h.num === total && i !== S.bandit) { flash(els.hex[i], "produce", 1300); flash(els.token[i], "produce", 1300); }
        });
        flyProduction(total, new Set(evs.filter((x) => x.kind === "produce").map((x) => x.p)));
      }
    }
    if (e.kind === "produce" || e.kind === "discard") {
      const c = parseCards(e.msg);
      const total = c.reduce((a, b) => a + b, 0);
      if (e.p !== null && total) delta($("#players").children[e.p], e.kind === "discard" ? -total : total);
      if (e.p === S.human && e.kind === "produce") {
        playedGain = true;
        c.forEach((n, r) => {
          if (!n) return;
          flash($("#hand").children[r], "bump", 500);
          delta($("#hand").children[r], n, "card-delta");
        });
      }
      if (e.kind === "discard") playedBandit = true;
    }
    if (e.kind === "build") {
      playedBuild = /town/.test(e.msg) ? "town" : playedBuild || "build";
      if (e.p === S.human && /village|town/.test(e.msg)) celebrateKind = celebrateKind || "build";
      else if (e.p !== null && S.players[e.p]?.bot && /town/.test(e.msg)) botQuip = [e.p, "Big town!"];
    }
    if (e.kind === "trade") {
      playedTrade = true;
      flyTrade(e);
      if (e.p !== null && S.players[e.p]?.bot && !/with the bank$/i.test(e.msg)) botQuip = [e.p, "Nice swap!"];
    }
    if (e.kind === "venture") playedVenture = true;
    if (e.kind === "bandit") playedBandit = true;
    if (e.kind === "win") {
      playedWin = true;
      if (e.p === S.human) celebrateKind = "win";
      else if (e.p !== null && S.players[e.p]?.bot) botQuip = [e.p, "Good game!"];
    }
    if (e.kind === "steal" || e.kind === "private_steal") {
      playedBandit = true;
      const tail = e.msg.replace(/\)$/, "").split(" from ").at(-1).toLowerCase();
      const victim = e.victim ?? (tail === "you" ? S.human : S.players.findIndex((pl) => pl.name.toLowerCase() === tail));
      if (victim >= 0) {
        flash($("#players").children[victim], "shake", 450);
        flySteal(e, victim);
      }
    }
    if (e.kind === "award") {
      playedAward = true;
      if (e.p === S.human) celebrateKind = celebrateKind === "win" ? "win" : "award";
      else if (e.p !== null && S.players[e.p]?.bot) botQuip = [e.p, "Woohoo!"];
      toast(e.msg, "", pc(e.p ?? 0));
    }
    if (e.kind === "private" && /you drew/.test(e.msg)) {
      toast(prefs.minimal ? "★ New special card!" : "Venture", e.msg.replace(/[()]/g, ""), "var(--brass)");
    }
    if (e.kind === "private_steal") {
      toast(prefs.minimal ? "Card taken!" : "Steal", e.msg.replace(/[()]/g, ""), "var(--coach)");
    }
  }
  if (celebrateKind && prefs.minimal) {
    celebrate(celebrateKind);
    if (playedWin) speakEvent("win");
    else if (playedAward) speakEvent("award");
    else if (playedBuild === "town") speakEvent("town");
    else if (playedBuild === "build") speakEvent("village");
  }
  if (botQuip && prefs.minimal) botBubble(botQuip[0], botQuip[1]);
  if (playedWin) playSound("win");
  else if (playedAward) playSound("award");
  else if (playedRoll) {
    playSound(playedRoll);
    if (playedGain) setTimeout(() => playSound("produce"), 210);
  } else if (playedBuild) playSound(playedBuild);
  else if (playedTrade) playSound("trade");
  else if (playedVenture) playSound("venture");
  else if (playedBandit) playSound("bandit");
  else if (playedGain) playSound("produce");
}

const EMOTE_GLYPHS = { wave: "👋", gg: "🤝", cheer: "🎉", sweat: "😅", dice: "🎲", clap: "👏" };

export function showEmote(seat, kind) {
  const glyph = EMOTE_GLYPHS[kind];
  const card = $("#players")?.children[seat];
  if (!glyph || !card) return;
  const box = card.getBoundingClientRect();
  if (!box.width) return;
  const el = document.createElement("div");
  el.className = "emote-float";
  el.style.cssText = `left:${Math.min(innerWidth - 48, box.right - 12)}px;top:${Math.max(48, box.top + 8)}px;--pc:${pc(seat)}`;
  el.innerHTML = `<span class="ef-ico">${glyph}</span><span class="ef-who">${esc(S.players[seat]?.name || "")}</span>`;
  document.body.append(el);
  setTimeout(() => el.remove(), 2700);
}

let lastBubbleAt = 0;
export function botBubble(seat, text) {
  if (calm.matches || document.hidden) return;
  const now = Date.now();
  if (now - lastBubbleAt < 2600) return;
  const card = $("#players")?.children[seat];
  const box = card?.getBoundingClientRect();
  if (!box || !box.width) return;
  lastBubbleAt = now;
  const el = document.createElement("div");
  el.className = "bot-bubble";
  el.style.cssText = `left:${Math.min(innerWidth - 140, box.right + 8)}px;top:${Math.max(48, box.top + 4)}px;--pc:${pc(seat)}`;
  el.textContent = text;
  document.body.append(el);
  setTimeout(() => el.remove(), 2300);
}

// Joyful zero-dependency confetti & star bursts for Kid Mode milestones (respects reduced motion)
const CONFETTI_COLORS = ["#e05336", "#f2b705", "#22a06b", "#2d7dd2", "#a855f7", "#f97316"];
export function celebrate(kind = "build") {
  if (calm.matches || document.hidden) return;
  const count = kind === "win" ? 54 : kind === "award" ? 26 : 14;
  const layer = document.createElement("div");
  layer.className = "confetti-layer";
  layer.setAttribute("aria-hidden", "true");
  for (let i = 0; i < count; i++) {
    const p = document.createElement("span");
    const star = kind !== "build" && i % 4 === 0;
    p.className = star ? "confetti star" : "confetti";
    if (star) p.textContent = "★";
    const x = kind === "win" ? Math.random() * 100 : 28 + Math.random() * 44;
    const dx = (Math.random() - 0.5) * (kind === "win" ? 180 : 120);
    const dy = (kind === "win" ? 68 + Math.random() * 34 : 38 + Math.random() * 28);
    const dur = (kind === "win" ? 1650 : 1150) + Math.random() * 650;
    const delay = Math.random() * (kind === "win" ? 420 : 160);
    p.style.cssText = `left:${x.toFixed(1)}vw;--c:${CONFETTI_COLORS[i % CONFETTI_COLORS.length]};--dx:${dx.toFixed(0)}px;--dy:${dy.toFixed(0)}vh;--rot:${Math.round((Math.random() - 0.5) * 720)}deg;--dur:${dur.toFixed(0)}ms;--delay:${delay.toFixed(0)}ms`;
    layer.append(p);
  }
  document.body.append(layer);
  setTimeout(() => layer.remove(), kind === "win" ? 2800 : 2000);
}

// A roll pays out visibly: one card per card collected leaves the hex and lands on the
// collector (your hand card, or the bot's panel), so you see which hex paid whom.
export const calm = matchMedia("(prefers-reduced-motion: reduce)");
export function flyProduction(total, paid) {
  if (calm.matches || document.hidden) return;
  const m = $("#board").getScreenCTM();
  if (!m) return;
  let k = 0;
  B.hexes.forEach((h, i) => {
    if (h.num !== total || i === S.bandit || !h.res) return;
    const r = RES.indexOf(h.res);
    const from = { x: m.a * h.x + m.e, y: m.d * h.y + m.f };
    for (const v of els.hexVerts[i]) {
      const o = S.v_owner[v];
      if (o === -1 || !paid.has(o)) continue; // the bank ran dry for this one
      const to = o === S.human ? $("#hand").children[r] : $("#players").children[o];
      for (let c = 0; c < S.v_level[v] && k < 24; c++) flyCard(from, to, r, o, 70 * k++);
    }
  });
}

export function flyCard(from, toEl, r, owner, delay) {
  const box = toEl?.getBoundingClientRect();
  if (!box || !box.width) return;
  const el = document.createElement("div");
  el.className = r === null ? "fly back" : `fly r-${RES[r]}`;
  el.style.cssText = `left:${from.x}px;top:${from.y}px;--pc:${pc(owner)}`;
  el.innerHTML = r === null ? "" : cardArt("card", RES[r]);
  document.body.append(el);
  // bots: land on the player's avatar / card count; you: on the matching hand card
  const tx = (owner === S.human ? box.left + box.width / 2 : box.left + Math.min(26, box.width / 2)) - from.x;
  const ty = box.top + box.height / 2 - from.y;
  const at = (x, y, sc) => `translate(calc(-50% + ${x}px), calc(-50% + ${y}px)) scale(${sc})`;
  const done = () => el.remove();
  el.animate([
    { transform: at(0, 0, 0.3), opacity: 0 },
    { transform: at(0, -14, 1.15), opacity: 1, offset: 0.18 },
    { transform: at(tx, ty, 0.8), opacity: 1, offset: 0.9 },
    { transform: at(tx, ty, 0.5), opacity: 0 },
  ], { duration: 820, delay, easing: "cubic-bezier(.45, 0, .25, 1)", fill: "both" }).finished.then(done, done);
}

function centerOf(el) {
  const b = el?.getBoundingClientRect();
  return b && b.width ? { x: b.left + b.width / 2, y: b.top + b.height / 2 } : null;
}

function seatEl(p, r = null) {
  if (p === S.human && r !== null) return $("#hand")?.children[r] || $("#players")?.children[p];
  return $("#players")?.children[p] || null;
}

function bankTarget(r) {
  const b = $("#bank")?.children[r];
  if (b && b.getBoundingClientRect().width) return b;
  return $("#board");
}

function flyTrade(e) {
  if (calm.matches || document.hidden || e.p === null || e.p === undefined) return;
  const msg = e.msg || "";
  let k = 0;
  if (/ with the bank$/i.test(msg)) {
    const [lhs, rhs] = msg.split("->");
    if (!rhs) return;
    const give = parseCards(lhs), get = parseCards(rhs);
    const giveR = give.findIndex((n) => n > 0), getR = get.findIndex((n) => n > 0);
    if (giveR >= 0) {
      const from = centerOf(seatEl(e.p, giveR));
      if (from) for (let c = 0; c < Math.min(4, give[giveR]); c++) flyCard(from, bankTarget(giveR), giveR, e.p, 55 * k++);
    }
    if (getR >= 0) {
      const from = centerOf(bankTarget(getR));
      if (from) flyCard(from, seatEl(e.p, getR), getR, e.p, 160);
    }
    return;
  }
  const m = msg.match(/trades? (.+?) for (.+?) with (.+)$/i);
  if (!m) return;
  const give = parseCards(m[1]), get = parseCards(m[2]);
  const pname = m[3].trim().toLowerCase();
  const partner = pname === "you" ? S.human : S.players.findIndex((pl) => pl.name.toLowerCase() === pname);
  if (partner < 0) return;
  give.forEach((n, r) => {
    const from = centerOf(seatEl(e.p, r));
    if (from) for (let c = 0; c < Math.min(3, n) && k < 10; c++) flyCard(from, seatEl(partner, r), r, partner, 60 * k++);
  });
  get.forEach((n, r) => {
    const from = centerOf(seatEl(partner, r));
    if (from) for (let c = 0; c < Math.min(3, n) && k < 14; c++) flyCard(from, seatEl(e.p, r), r, e.p, 120 + 60 * k++);
  });
}

function flySteal(e, victim) {
  if (calm.matches || document.hidden || e.p === null || e.p === undefined) return;
  // When both steal and private_steal arrive together for the player, let private_steal fly the revealed card
  if (e.kind === "steal" && (e.p === S.human || victim === S.human)) return;
  let r = null;
  if (e.kind === "private_steal") {
    const resIdx = RES.findIndex((name) => new RegExp(`\\b${name}\\b`, "i").test(e.msg));
    if (resIdx >= 0) r = resIdx;
  }
  const from = centerOf(seatEl(victim, r));
  if (from) flyCard(from, seatEl(e.p, r), r, e.p, 80);
}

// "While you waited": what changed for you and what the others did since your last turn.
// Your card changes come from comparing hands (so steals, discards, hoards and
// accepted offers all count); the others' actions come from the log.
export let recapBuf = [];
export let recapTurnSeen = null;
export let recapHand = null; // your hand as your last turn ended
export function recapTurn(fresh, initial) {
  const mineNow = S.current === S.human;
  if (initial) { recapBuf = []; recapTurnSeen = mineNow ? S.turn : null; recapHand = S.hand.slice(); return; }
  recapBuf.push(...fresh);
  if (!mineNow || S.phase.startsWith("setup") || recapTurnSeen === S.turn) {
    if (mineNow) recapHand = S.hand.slice();
    return;
  }
  recapTurnSeen = S.turn;
  const before = recapHand || S.hand;
  recapHand = S.hand.slice();
  const evs = recapBuf.filter((e) => e.turn < S.turn);
  recapBuf = recapBuf.filter((e) => e.turn >= S.turn);
  if (prefs.minimal) return;
  const diff = S.hand.map((n, r) => n - before[r]);
  const got = diff.map((d) => Math.max(0, d)), lost = diff.map((d) => Math.max(0, -d));
  const acts = new Map(); // player -> list of things they did
  const did = (p, s) => { if (p === null || p === S.human) return; if (!acts.has(p)) acts.set(p, []); acts.get(p).push(s); };
  let robbedBy = null;
  for (const e of evs) {
    const m = e.msg;
    if (e.kind === "steal" && /from you$/i.test(m)) robbedBy = e.p;
    else if (e.kind === "build") did(e.p, /trail/.test(m) ? "trail" : /town/.test(m) ? "town" : "village");
    else if (e.kind === "venture") did(e.p, /buys/.test(m) ? "venture" : m.replace(/^\S+ plays? /, "played ").replace(/ \(.*\)$/, ""));
    else if (e.kind === "bandit" && e.p !== S.human) did(e.p, `bandit → ${hexName((m.match(/bandit to ([A-Z]{1,2})\b/) || [])[1] || "?")}`);
    else if (e.kind === "trade") did(e.p, /bank/.test(m) ? "bank trade" : "trade");
  }
  const cards = (c, sign) => c.map((n, r) => (n ? `<span class="rc-chip ${sign < 0 ? "neg" : ""}">${resIcon(r)}${sign < 0 ? "−" : "+"}${n}</span>` : "")).join("");
  const count = (list) => {
    const m = new Map();
    for (const x of list) m.set(x, (m.get(x) || 0) + 1);
    return [...m].map(([k, n]) => (n > 1 ? `${n} ${k === "town" ? "towns" : k + "s"}` : k)).join(", ");
  };
  const lines = [...acts].map(([p, l]) => `<div class="rc-line"><span class="dot" style="background:${pc(p)}"></span><b>${esc(S.players[p].name)}</b> ${esc(count(l))}</div>`);
  const mine = cards(got, 1) + cards(lost, -1);
  if (!mine && !lines.length && robbedBy === null) return;
  recap(`${mine ? `<div class="rc-mine">${mine}</div>` : `<div class="rc-mine muted">No cards for you this round</div>`}${robbedBy !== null ? `<div class="rc-line warn">${esc(S.players[robbedBy].name)} robbed you</div>` : ""}${lines.join("")}`);
}

export function recap(html) {
  const box = $("#recap");
  box.innerHTML = `<div class="rc-head">While you waited<button class="t-x" aria-label="Dismiss">✕</button></div>${html}`;
  box.querySelector(".t-x").onclick = () => box.classList.remove("show");
  box.classList.remove("show"); void box.offsetWidth; box.classList.add("show");
  clearTimeout(recap.t);
  recap.t = setTimeout(() => box.classList.remove("show"), 9000);
}

// Hoard, Windfall and steals change your hand outside production: float the
// change off each card (production already animates itself)
export function handGains(evs) {
  if (!G.prev || !evs.some((e) => e.kind === "private_steal" || (e.kind === "venture" && /Hoard|Windfall/.test(e.msg)))) return;
  const produced = [0, 0, 0, 0, 0];
  for (const e of evs) if (e.kind === "produce" && e.p === S.human) parseCards(e.msg).forEach((n, r) => { produced[r] += n; });
  S.hand.forEach((n, r) => {
    const d = n - G.prev.hand[r] - produced[r];
    if (!d) return;
    flash($("#hand").children[r], "bump", 500);
    delta($("#hand").children[r], d, "card-delta");
  });
}

// ------------------------------------------------------------------ cockpit & dialogs
const WIDE_MQ = matchMedia("(min-width: 1680px)");
const DESK_IDS = ["dlg-trade", "dlg-botoffer", "dlg-discard", "dlg-pick"];
const modalStack = [];
let cockpitChange = null;
export const isWideMonitor = () => WIDE_MQ.matches;
export const isWideCockpit = () => WIDE_MQ.matches
  && !document.body.classList.contains("cockpit-collapsed")
  && !document.body.classList.contains("minimal");
export const openModal = () => {
  for (let i = modalStack.length - 1; i >= 0; i--) {
    const d = modalStack[i];
    if (d.open && !d.closest("#desk-slot")) return d;
  }
  return [...document.querySelectorAll("dialog[open]")].filter((d) => !d.closest("#desk-slot")).at(-1) || null;
};
// Active dialog in true open order (top-layer stack first, then non-passive docked desk dialogs)
export const activeDialog = () => openModal()
  || [...document.querySelectorAll("#desk-slot dialog[open]")].filter((d) => !d.classList.contains("docked-passive")).at(-1)
  || null;

export function setCockpitCollapsed(collapsed, animate = true) {
  document.body.classList.toggle("cockpit-collapsed", !!collapsed);
  syncCockpit(cockpitChange, animate);
}

export function passivateTrade() {
  const t = $("#dlg-trade");
  if (!t) return;
  t.classList.add("docked-passive");
  if (t.contains(document.activeElement)) document.activeElement.blur();
}

// On wide monitors (>=1680px), Game Log moves into the left rail beneath Bank.
// When the right cockpit is open (not collapsed), the 4 in-game action dialogs dock
// non-modally in the right-rail desk slot; when collapsed (e.g. Full Screen theater),
// they become board-visible drawers so the island expands across the full screen.
export function syncCockpit(onChange, animate = false) {
  const wide = isWideMonitor();
  const docked = isWideCockpit();
  const slot = $("#desk-slot");
  const left = $(".left"), right = $(".right"), log = $(".log-card");
  document.body.classList.toggle("wide-cockpit", docked);
  $("#btn-study")?.setAttribute("aria-pressed", String(
    wide ? docked : document.body.classList.contains("study-open") && !document.body.classList.contains("study-log"),
  ));
  const stTitle = $(".study-title");
  if (stTitle) stTitle.textContent = docked ? "Table Desk" : "Deep Study";
  if (log) (wide ? left : right)?.append(log);
  // On desktop (>=900px), unify #dice + #status in the bottom-left Turn Stage while #players
  // stays in the floating left column (maximizing vertical height for the hex island); on mobile
  // (<900px), restore stacked topbar status + board-corner dice.
  const desktop = DESKTOP_MQ.matches;
  const dice = $("#dice"), status = $("#status"), stageTurn = $("#stage-turn-slot");
  const topbar = $(".topbar"), topActions = $(".top-actions"), boardWrap = $(".board-wrap");
  if (dice && status && stageTurn && topbar && boardWrap) {
    if (desktop) {
      if (dice.parentElement !== stageTurn) stageTurn.append(dice);
      if (status.parentElement !== stageTurn) stageTurn.append(status);
    } else {
      if (dice.parentElement !== boardWrap) boardWrap.append(dice);
      if (status.parentElement !== topbar) topbar.insertBefore(status, topActions || null);
    }
  }
  if (slot) {
    for (const id of DESK_IDS) {
      const dlg = $("#" + id);
      if (!dlg) continue;
      const target = docked ? slot : document.body;
      if (dlg.parentElement === target) continue;
      const wasOpen = dlg.open;
      const wasPassive = dlg.classList.contains("docked-passive");
      if (wasOpen) dlg.close();
      dlg.classList.remove("docked-passive");
      target.append(dlg);
      if (wasOpen && !(id === "dlg-trade" && !docked && wasPassive)) modal(dlg);
    }
  }
  placeToasts();
  onChange?.();
  fitBoard(animate);
}

export function wireCockpit(onChange) {
  cockpitChange = onChange;
  syncCockpit(onChange);
  DESKTOP_MQ.addEventListener("change", () => syncCockpit(onChange));
  WIDE_MQ.addEventListener("change", () => syncCockpit(onChange));
  document.addEventListener("pointerdown", (e) => {
    const t = $("#dlg-trade");
    if (t?.open && t.closest("#desk-slot") && !t.classList.contains("docked-passive") && !t.contains(e.target) && !e.target.closest("#btn-trade")) {
      passivateTrade();
    }
  });
  $("#dlg-trade .dlg-head form")?.addEventListener("submit", (e) => {
    if ($("#dlg-trade").closest("#desk-slot")) { e.preventDefault(); passivateTrade(); }
  });
}

export function syncDrawerState() {
  const dlg = openModal();
  const drawer = !!(dlg && dlg.matches(".trade, .botoffer"));
  const changed = document.body.classList.contains("drawer-open") !== drawer;
  // On tablet/laptop (<1680px), close Deep Study before expanding Split-Stage Trading so CSS Grid tracks stay clean.
  if (drawer && !WIDE_MQ.matches && document.body.classList.contains("study-open")) {
    document.body.classList.remove("study-open", "study-log");
    $("#btn-study")?.setAttribute("aria-pressed", "false");
    $("#btn-log")?.setAttribute("aria-pressed", "false");
  }
  document.body.classList.toggle("drawer-open", drawer);
  syncDrawerClearance();
  if (changed && DESKTOP_MQ.matches) fitBoard(true);
}

// a dialog that grows once its content arrives (the saved games list) may have run out of room for toasts
const dlgSize = new ResizeObserver((es) => { if (es.some((e) => e.target.open)) raiseToasts(false, false); });
function hideEmptyPopover(box) {
  if (!box.children.length) {
    try { if (box.matches(":popover-open")) box.hidePopover(); } catch { /* unsupported */ }
  }
}

export function modal(dlg) {
  clearSpotlight();
  if (dlg.closest("#desk-slot")) {
    dlg.classList.remove("docked-passive");
    if (!dlg.open) dlg.show();
  } else {
    if (!dlg.open) dlg.showModal();
    const idx = modalStack.indexOf(dlg);
    if (idx >= 0) modalStack.splice(idx, 1);
    modalStack.push(dlg);
    dlgSize.observe(dlg);
  }
  // without an explicit autofocus the browser focuses the first button (often ✕),
  // and Enter would press that instead of the dialog's ↵ action
  if (!dlg.querySelector("[autofocus]")) { dlg.tabIndex = -1; dlg.focus({ preventScroll: true }); }
  raiseToasts(false, true);
  syncDrawerState();
}
function raiseToasts(force = false, promote = true) {
  const b = $("#toasts");
  // Skip top-layer popover hide/show churn when there are no toasts (prevents mobile dialog compositing flicker)
  if (!b.children.length) { hideEmptyPopover(b); return; }
  // (a dialog with no room around it is not covered: toasts already up step aside until it closes)
  const open = b.matches(":popover-open");
  const show = force || !crowded();
  try {
    if (!show) { if (open) b.hidePopover(); }
    else if (!open || promote) { if (open) b.hidePopover(); b.showPopover(); }
  } catch { /* unsupported */ }
  placeToasts();
}
// on wide screens toasts sit in the board's lower-left corner (open sea), off the panels you read;
// on phones they sit cleanly above the bottom tray or active dialog so they never cover the top bar / Undo.
export function placeToasts() {
  const b = $("#toasts");
  b.style.inset = b.style.width = b.style.translate = "";
  const topClear = () => {
    const bar = $(".topbar")?.getBoundingClientRect();
    return bar && bar.bottom > 0 && bar.bottom < innerHeight * 0.4 ? Math.ceil(bar.bottom) + 6 : 56;
  };
  // desktop trade/offer drawers and wide-cockpit docked desks leave the board visible
  const dlg = openModal();
  if (dlg && !(dlg.matches(".trade, .botoffer") && innerWidth >= 900)) {
    const d = dlg.getBoundingClientRect();
    if (d.left >= 230) { b.style.inset = `auto auto 14px 10px`; b.style.width = `${Math.min(300, d.left - 20)}px`; b.style.translate = "none"; return; }
    // no room beside it: under it, or above it (keeping the top bar clear whenever space allows)
    if (innerHeight - d.bottom >= TOAST_ROOM) b.style.inset = `${Math.round(d.bottom + 6)}px auto auto 50%`;
    else if (d.top >= topClear() + 44) b.style.inset = `auto auto ${Math.round(innerHeight - d.top + 8)}px 50%`;
    else b.style.inset = `${topClear()}px auto auto 50%`;
    b.style.translate = "-50% 0";
    return;
  }
  if (innerWidth < 900) {
    const tray = $(".tray")?.getBoundingClientRect();
    if (tray && tray.top > topClear() + 60 && tray.top < innerHeight) {
      b.style.inset = `auto auto ${Math.round(innerHeight - tray.top + 8)}px 50%`;
    } else {
      b.style.inset = `${topClear()}px auto auto 50%`;
    }
    b.style.translate = "-50% 0";
    return;
  }
  const rs = getComputedStyle(document.documentElement);
  const sL = parseFloat(rs.getPropertyValue("--stage-left")) || 14;
  const sR = parseFloat(rs.getPropertyValue("--stage-right")) || 14;
  const sB = parseFloat(rs.getPropertyValue("--stage-bottom")) || 116;
  const stageW = Math.max(240, innerWidth - sL - sR);
  b.style.inset = `auto auto ${Math.max(10, sB + 8)}px ${sL + 8}px`;
  b.style.width = `${Math.min(280, stageW * 0.4)}px`;
}
// A dialog that leaves no room around it (most of them on a phone) is not talked over:
// what the game has to say waits until it closes. Problems are shown at once.
const TOAST_ROOM = 64;
const held = [];
function crowded() {
  const dlg = openModal();
  if (!dlg) return false;
  const d = dlg.getBoundingClientRect();
  return d.left < 230 && innerHeight - d.bottom < TOAST_ROOM && d.top < TOAST_ROOM;
}
document.addEventListener("close", (e) => {
  const idx = modalStack.indexOf(e.target);
  if (idx >= 0) modalStack.splice(idx, 1);
  syncDrawerState();
  if (crowded()) return;
  if ($("#toasts").children.length) raiseToasts();
  for (const args of held.splice(0).slice(-3)) toast(...args);
}, true);
function makeToastEl(box, cls, color, html) {
  const t = document.createElement("div");
  t.className = `toast${cls ? " " + cls : ""}`;
  t.style.setProperty("--tc", color);
  t.innerHTML = `${html}<button class="t-x" aria-label="Dismiss">✕</button>`;
  const kill = () => {
    t.classList.add("out");
    setTimeout(() => { t.remove(); hideEmptyPopover(box); }, 250);
  };
  t.querySelector(".t-x").onclick = (e) => { e.stopPropagation(); kill(); };
  box.prepend(t);
  return { t, kill };
}

export function toast(title, sub = "", color = "var(--accent)", ms = 4200, onClick = null) {
  const box = $("#toasts");
  if (color !== "var(--worst)" && !$("#dlg-over").open && crowded()) { held.push([title, sub, color, ms, onClick]); return; }
  // the result screen already says it all: only problems may speak over it
  if ($("#dlg-over").open && color !== "var(--worst)") return;
  const { t, kill } = makeToastEl(
    box,
    onClick ? "clickable" : "",
    color,
    `<div class="t-body"><div class="t-title">${esc(title)}</div>${sub ? `<div class="t-sub">${esc(sub)}</div>` : ""}</div>`,
  );
  if (onClick) {
    t.title = "Click to inspect on board";
    t.onclick = () => { onClick(); kill(); };
  }
  while (box.children.length > 3) {
    const victim = [...box.children].reverse().find((el) => !el.classList.contains("toast-update"));
    if (victim) victim.remove(); else break;
  }
  if (!box.matches(":popover-open") || openModal()) raiseToasts(color === "var(--worst)", true); // problems are shown wherever you are
  else placeToasts();
  setTimeout(kill, ms);
}

// Persistent, non-intrusive server update notice with one-click Refresh (never auto-reloads mid-game)
export function notifyUpdate() {
  const box = $("#toasts");
  if (!box || box.querySelector(".toast-update")) return;
  const { t } = makeToastEl(
    box,
    "toast-update",
    "var(--coach)",
    `<div class="t-body"><div class="t-title">Update available</div><div class="t-sub">A newer version of Hexfield is live. Your game is saved.</div></div><button class="btn primary t-act" type="button">Refresh</button>`,
  );
  t.querySelector(".t-act").onclick = () => location.reload();
  raiseToasts(true, true);
}
