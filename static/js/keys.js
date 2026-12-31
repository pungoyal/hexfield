// Keyboard: one handler presses the visible control whose badge matches the key.

import { act, cycleSpeed, render, toggleAutoroll, toggleCoach, toggleFullscreen, toggleMarks, toggleMinimal, toggleMuteOffers, undo } from "./app.js";
import { moveBandit, banditHits, resetBoardCamera, targetsNow, zoomBoard } from "./board.js";
import { clearPinnedReview, closeCoach, closeKidCoach, setStudy, showKidHint } from "./coach.js";
import { openNewGame, openPrefs, showHelp, showStats } from "./dialogs.js";
import { activeDialog, passivateTrade, toast } from "./effects.js";
import { openGames, replayKey } from "./games.js";
import { assignCodes, keyLabel } from "./logic.js";
import { B, G, S, coachEnabled, els, kidCoachEnabled, myDecision, prefs, session } from "./state.js";
import { $, $$, svg } from "./util.js";

// ---- keyboard: every control that has a key carries data-key="<label>" and shows it
// as a badge. One handler presses the visible control with that label in the active
// scope (the open dialog, the victim menu, or the main screen), so a label is
// unique per scope by construction and there is no second table to drift.
// Board spot letters use whatever letters the main screen leaves free.
export const MAIN_LETTERS = new Set($$("body > .app [data-key]")
  .filter((el) => !el.closest("dialog"))
  .map((el) => el.dataset.key).filter((k) => /^[A-Z]$/.test(k)).map((k) => k.toLowerCase()));
// easiest keys first: home row, then the top row, then the bottom row
export const KEY_ABC = [..."asfgjklqwyuiopzxcvbnm"].filter((c) => !MAIN_LETTERS.has(c)).join("");
export let keyBuf = "";
export let keyMap = []; // [{code, x, y, best} + one of v/kind, e, hex]

// ---- "obvious" controls: in every scope (main screen, each dialog, the victim menu) the
// recommended choice is ringed green, and Space presses it. Multi-step choices (a discard,
// Windfall) move the ring along, so pressing Space repeatedly plays the recommended line.
export function setObvious(scope, el) {
  for (const o of $$(".obvious", scope)) if (o !== el) o.classList.remove("obvious");
  el?.classList.add("obvious");
}

// ---- ranking: the better a spot, the easier its key. The best spot is always A.
export let adjacent = null; // vertex -> neighbouring vertices
export function resetKeyCaches() { adjacent = null; keyBuf = ""; keyMap = []; }
export function neighbours(v) {
  if (!adjacent) {
    adjacent = B.vertices.map(() => []);
    for (const [a, b] of B.edges) { adjacent[a].push(b); adjacent[b].push(a); }
  }
  return adjacent[v];
}
export const openSpot = (v) => S.v_owner[v] === -1 && neighbours(v).every((u) => S.v_owner[u] === -1);

// resources the human already collects (setup's second village and later builds favour new ones)
export function myResources() {
  const have = new Set();
  S.v_owner.forEach((o, v) => {
    if (o === S.human) for (const h of B.vertices[v].hexes) if (B.hexes[h].res) have.add(B.hexes[h].res);
  });
  return have;
}

export function spotScore(v, have) {
  const p = B.vertices[v];
  const res = new Set(p.hexes.map((h) => B.hexes[h].res).filter(Boolean));
  let sc = p.pips + 0.6 * res.size + 0.8 * [...res].filter((r) => !have.has(r)).length;
  // a 3:1 dock always helps; a 2:1 dock only for a resource you will collect
  if (p.dock) sc += p.dock === "any" || res.has(p.dock) || have.has(p.dock) ? 1.2 : 0.4;
  return sc;
}

// a trail is worth the best open spot it leads to (one more trail away counts a bit less)
export function trailScore(e, have) {
  let best = 0;
  for (const u of B.edges[e]) {
    if (openSpot(u)) best = Math.max(best, spotScore(u, have));
    for (const w of neighbours(u)) if (openSpot(w)) best = Math.max(best, 0.8 * spotScore(w, have));
  }
  return best;
}

// the bandit: opponents' pips blocked (the leaders' count more), never your own, and a card to steal
export function banditScore(h) {
  const hit = banditHits(h);
  let sc = 0;
  for (const [q, pips] of Object.entries(hit)) {
    sc += Number(q) === S.human ? -3 * pips : pips * (1 + S.players[q].fame / 5);
  }
  return sc + ((S.legal.bandit?.[h] || []).length ? 2 : 0);
}

export function keyTargets() {
  if (!myDecision()) return [];
  const t = targetsNow();
  const labelled = G.mode || ["setup_village", "setup_trail", "free_trails", "move_bandit"].includes(S.phase);
  if (!labelled) return [];
  const have = myResources();
  const items = [
    ...t.h.map((h) => ({ hex: h, x: B.hexes[h].x, y: B.hexes[h].y - 26, score: banditScore(h) })),
    ...t.v.map(([v, kind]) => ({ v, kind, x: B.vertices[v].x, y: B.vertices[v].y,
      score: kind === "town" ? B.vertices[v].pips : spotScore(v, have) })),
    ...t.e.map((e) => {
      const [a, b] = B.edges[e].map((v) => B.vertices[v]);
      return { e, x: (a.x + b.x) / 2, y: (a.y + b.y) / 2, score: trailScore(e, have) };
    }),
  ];
  // best first when coaching is on; plain reading order when coaching is off (no spot ranking hints)
  const coached = coachEnabled();
  items.sort((a, b) => (coached ? b.score - a.score : 0) || Math.round(a.y / 20) - Math.round(b.y / 20) || a.x - b.x);
  assignCodes(items, KEY_ABC);
  if (coached && items.length > 1) items[0].best = true;
  return items;
}

export function renderKeys() {
  const g = els.keys;
  g.replaceChildren();
  keyMap = keyTargets();
  // the top-ranked spot also stands out on the board itself
  const top = keyMap[0]?.best ? keyMap[0] : null;
  for (const el of els.targets.children) {
    el.classList.toggle("best", !!top && (top.v !== undefined ? el.dataset.v === String(top.v)
      : top.e !== undefined ? el.dataset.e === String(top.e) : el.dataset.h === String(top.hex)));
  }
  // nothing can be half typed on a board whose letters are hidden (a new decision starts raw)
  if (keyBuf && (!G.aids || !keyMap.some((k) => k.code.startsWith(keyBuf)))) keyBuf = "";
  for (const k of keyMap) {
    const on = keyBuf && k.code.startsWith(keyBuf);
    const kg = svg("g", { class: `key-tag ${on ? "on" : keyBuf ? "dim" : ""} ${k.best ? "best" : ""}`, transform: `translate(${k.x.toFixed(1)} ${(k.v !== undefined ? k.y - 20 : k.y).toFixed(1)})` }, g);
    const w = 8 + 7 * k.code.length;
    svg("rect", { x: -w / 2, y: -8, width: w, height: 15, rx: 4 }, kg);
    const tx = svg("text", { y: 3.5 }, kg);
    tx.textContent = k.code.toUpperCase();
  }
}

// Space shows them; they stay until the decision changes (renderTargets hides them again)
export function showAids() {
  G.aids = true;
  $("#board").classList.add("aids");
}

export function pickKey(ch) {
  if (!keyMap.length || !G.aids) return false;
  const next = keyBuf + ch;
  const hits = keyMap.filter((k) => k.code.startsWith(next));
  if (!hits.length) return false;
  const exact = hits.find((k) => k.code === next);
  if (exact && hits.length === 1) {
    keyBuf = "";
    renderKeys();
    if (exact.hex !== undefined) {
      // the victim menu opens where the tag sits on screen
      const m = $("#board").getScreenCTM();
      moveBandit(exact.hex, { clientX: m.a * exact.x + m.e, clientY: m.d * exact.y + m.f });
    } else if (exact.v !== undefined) act([exact.kind, exact.v]);
    else act(["trail", exact.e]);
    return true;
  }
  keyBuf = next;
  renderKeys();
  return true;
}

export const shown = (el) => (el.checkVisibility ? el.checkVisibility() : el.offsetParent !== null) && !el.disabled;

// the visible control with this label inside scope (dialogs and popovers only count when they are the scope)
export function keyTarget(scope, label) {
  return $$("[data-key]", scope).find((el) => el.dataset.key === label && shown(el) && (scope !== document || !el.closest("dialog, [popover]")));
}

export function press(el) {
  const sel = el.querySelector("select");
  if (sel) { // a select cycles through its options
    sel.selectedIndex = (sel.selectedIndex + 1) % sel.options.length;
    sel.dispatchEvent(new Event("change"));
    toast(`Speed: ${sel.value}`, "", "var(--muted)", 1200);
    return;
  }
  el.click();
}

function decorateEl(el) {
  let k = el.querySelector(":scope > .kb");
  if (!k) { k = document.createElement("kbd"); k.className = "kb"; k.setAttribute("aria-hidden", "true"); el.append(k); }
  if (k.textContent !== el.dataset.key) k.textContent = el.dataset.key;
}
// badges: every [data-key] gets a <kbd> showing its key (kept in sync as the UI re-renders)
export function decorateKeys(root = document) {
  if (root instanceof Element && root.hasAttribute("data-key")) decorateEl(root);
  for (const el of root.querySelectorAll("[data-key]")) decorateEl(el);
}
new MutationObserver((records) => {
  for (const r of records) {
    if (r.type === "attributes" && r.target instanceof Element && r.target.hasAttribute("data-key")) {
      decorateEl(r.target);
    } else if (r.type === "childList") {
      for (const n of r.addedNodes) {
        if (n instanceof Element) decorateKeys(n);
      }
    }
  }
}).observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-key"] });

// Global toggle/utility shortcuts that work from anywhere (including over dialogs and replays)
// whenever the active dialog does not claim that key itself.
const GLOBAL_TUCKED = new Set(["⇧R", "⇧B"]);
const FORCED_DLGS = new Set(["dlg-discard", "dlg-botoffer", "dlg-pass", "dlg-join", "dlg-account", "dlg-takeback"]);
const hasForcedDialog = () => $$("dialog[open]").some((d) => FORCED_DLGS.has(d.id));
const closeSwitchable = (dlg, val) => { if (dlg?.open && !dlg.closest("#desk-slot")) dlg.close(val); };

function runTucked(label) {
  if (label === "⇧R" && (!S || !coachEnabled())) return false;
  if (label === "⇧B" && prefs.minimal) return false;
  const el = $$(".coach [data-key], .log-card [data-key]").find(
    (x) => x.dataset.key === label && !x.disabled && !x.hidden && !x.closest("#coach-out, dialog, [hidden]"),
  );
  if (!el) return false;
  const cb = el.querySelector("input[type=checkbox]");
  press(el);
  if (cb && ["review-on", "reason-on"].includes(cb.id)) {
    const name = { "review-on": "Move reviews", "reason-on": "Bot reasoning" }[cb.id];
    toast(`${name}: ${cb.checked ? "on" : "off"}`, "", "var(--muted)", 1400);
  }
  return true;
}

function runGlobalShortcut(e, label, dlg) {
  // Full screen, minimal UI, and coach toggle work everywhere
  if (label === "⇧Z" && innerWidth >= 900) { e.preventDefault(); toggleFullscreen(); return true; }
  if (label === "⇧X") { e.preventDefault(); toggleMinimal(); return true; }
  if (label === "⇧K") { e.preventDefault(); toggleCoach(); return true; }
  // Direct preference shortcuts (single source of truth, no hidden Log checkboxes needed)
  if (label === "⇧F") { e.preventDefault(); cycleSpeed(); return true; }
  if (label === "⇧O" && !prefs.minimal) { e.preventDefault(); toggleAutoroll(); return true; }
  if (label === "⇧C") { e.preventDefault(); toggleMarks(); return true; }
  if (label === "⇧M") { e.preventDefault(); toggleMuteOffers(); return true; }
  // Coach toggles work everywhere
  if (GLOBAL_TUCKED.has(label) && runTucked(label)) { e.preventDefault(); return true; }
  // Board zoom works on desktop even over board-visible trade/offer drawers (never over dlg-new which uses 0 for bots)
  if (!keyBuf && innerWidth >= 900 && (!dlg || ["dlg-trade", "dlg-botoffer"].includes(dlg.id))) {
    if (e.key === "+" || e.key === "=") { e.preventDefault(); zoomBoard(0.25); return true; }
    if (e.key === "-") { e.preventDefault(); zoomBoard(-0.25); return true; }
    if (e.key === "0") { e.preventDefault(); resetBoardCamera(true); return true; }
  }
  if (!dlg) return false;
  if (coachEnabled() && label === "H" && dlg.id === "dlg-botoffer") { e.preventDefault(); $("#btn-hint")?.click(); return true; }
  if (coachEnabled() && label === "⇧V" && S && !session.replay && ["dlg-trade", "dlg-botoffer"].includes(dlg.id)) {
    e.preventDefault();
    $("#btn-eval")?.click();
    return true;
  }
  // Never stack navigation modals on top of forced decisions (discard, bot offer, take-back, pass, join, account)
  if (hasForcedDialog()) return false;
  if (label === "?") {
    e.preventDefault();
    if (dlg.id === "dlg-info" && $("#info-title").textContent === "How to play") dlg.close();
    else { if (dlg.id !== "dlg-new" || S) closeSwitchable(dlg); showHelp(); }
    return true;
  }
  if (label === "⇧S" && S && dlg.id !== "dlg-new") {
    e.preventDefault();
    if (dlg.id === "dlg-info" && $("#info-title").textContent === "Dice") dlg.close();
    else { closeSwitchable(dlg); showStats(); }
    return true;
  }
  if (label === "⇧P") {
    e.preventDefault();
    if (dlg.id === "dlg-prefs") dlg.close();
    else { if (dlg.id !== "dlg-new") closeSwitchable(dlg); openPrefs(); }
    return true;
  }
  if (label === "⇧G" && !$("#btn-games")?.hidden) {
    e.preventDefault();
    if (dlg.id === "dlg-games") dlg.close();
    else {
      closeSwitchable(dlg, dlg.id === "dlg-new" ? "saved" : undefined);
      const newDlg = $("#dlg-new");
      if (newDlg?.open) newDlg.close("saved");
      openGames();
    }
    return true;
  }
  if (label === "⇧N" && !$("#btn-new")?.hidden) {
    e.preventDefault();
    if (dlg.id === "dlg-new") { if (!$("#new-cancel").hidden) dlg.close("cancel"); }
    else { closeSwitchable(dlg); openNewGame(true); }
    return true;
  }
  return false;
}

export function onKey(e) {
  // Only pause shortcuts while typing into a real text input or textarea (never sliders, checkboxes, radios, or buttons)
  if (e.target.matches("input:not([type=checkbox]):not([type=radio]):not([type=range]), textarea")) return;
  if (e.target.matches("select")) {
    if (e.key === "Escape") { e.target.blur(); e.preventDefault(); }
    return;
  }
  const dlg = activeDialog();
  const k = e.key.toLowerCase();
  if (e.metaKey || e.ctrlKey) {
    // U is the undo key on every screen; Ctrl/⌘+Z still works out of habit
    if (k === "z" && (!dlg || dlg.id !== "dlg-new") && !session.replay) { e.preventDefault(); undo(); }
    return;
  }
  const label = keyLabel(e);
  if (!dlg && session.replay) {
    if (e.key === "Escape") { e.preventDefault(); replayKey(e); return; }
    // Replay navigation works globally regardless of which toolbar button or slider has focus
    if (!(e.key === " " && e.target.matches("button:not(#rp-play), a")) && replayKey(e)) { e.preventDefault(); return; }
  }
  if (!label) return;
  // an open dialog or the victim menu owns its own keys first, then falls through to global shortcuts
  const scope = dlg || $("#victims:popover-open");
  if (scope) {
    if (label === "↵" && e.target.closest("button, a, [role=button]")) return; // Enter on a focused button presses that button
    if (label === "Esc" && dlg?.getAttribute("closedby") !== "none") {
      if (dlg?.closest("#desk-slot")) {
        e.preventDefault();
        if (dlg.id === "dlg-trade") passivateTrade();
        else dlg.close();
      }
      return; // modal dialogs and popovers close natively
    }
    if (label === " ") { // Space: the recommended choice, wherever focus is
      const o = $$(".obvious", scope).find(shown);
      if (o) { e.preventDefault(); press(o); }
      return;
    }
    const el = keyTarget(scope, label);
    if (el) { e.preventDefault(); press(el); return; }
    // U undoes in every dialog that is part of the move you are making, with or without an Undo button
    // of its own (not while you are reading the help or the saved games: that would be a surprise)
    if (label === "U" && ["dlg-trade", "dlg-pick"].includes(dlg?.id) && !session.replay) { e.preventDefault(); undo(); return; }
    // Allow global shortcuts (Full Screen, settings, zoom, Help, Dice, Games, etc.) when unclaimed by the dialog
    if (runGlobalShortcut(e, label, dlg)) return;
    return;
  }
  if (k === "backspace" && keyBuf) { e.preventDefault(); keyBuf = keyBuf.slice(0, -1); renderKeys(); return; }
  if (runGlobalShortcut(e, label, null)) return;
  if (/^[A-Z]$/.test(label) && !G.busy && pickKey(k)) { e.preventDefault(); return; }
  // Space is always the obvious move: the top-ranked spot (always a single letter), or the roll.
  // The board starts raw, so on the board the first Space only shows the letters, pips and best spot.
  if (label === " " && e.repeat) { e.preventDefault(); return; } // a held Space rolls once; it doesn't run on into End turn
  if (label === " " && !G.busy && !keyBuf) {
    if (keyMap.length && !G.aids) { e.preventDefault(); showAids(); return; }
    if (keyMap.length && coachEnabled()) { e.preventDefault(); pickKey(keyMap[0].code); return; }
    const o = $$("body > .app .obvious").find((el) => shown(el) && !el.closest("dialog, [popover]"));
    if (o) { e.preventDefault(); press(o); return; }
  }
  // halfway through a two-letter spot code, any other key just cancels the code
  if (keyBuf && label !== "Esc") { e.preventDefault(); keyBuf = ""; renderKeys(); return; }
  if (label === "Esc") {
    const emPop = $("#emote-pop");
    if (emPop && !emPop.hidden) { emPop.hidden = true; $("#btn-emote")?.setAttribute("aria-expanded", "false"); }
    else if (keyBuf) { keyBuf = ""; renderKeys(); }
    else if (G.mode) { G.mode = null; render(); }
    else if (!$("#kid-coach-card")?.hidden) { closeKidCoach(); }
    else if ($("#coach-out").children.length) closeCoach();
    else if (clearPinnedReview()) { /* unpinned board comparison */ }
    else if ($("#recap").classList.contains("show")) $("#recap").classList.remove("show");
    else if (document.body.classList.contains("study-open") && !session.replay) setStudy(false);
    else if (document.body.classList.contains("fullscreen") && !document.fullscreenElement) toggleFullscreen(false);
    else return;
    e.preventDefault();
    return;
  }
  if (label === "↵" && e.target.closest("button, a, [role=button]")) return;
  if (label === "T" && $("#dlg-trade").closest("#desk-slot") && !$("#btn-trade").disabled) {
    e.preventDefault();
    $("#btn-trade").click();
    return;
  }
  if (label === "H" && kidCoachEnabled() && !dlg) {
    e.preventDefault();
    showKidHint();
    return;
  }
  const el = keyTarget(document, label);
  if (el) { e.preventDefault(); press(el); return; }
  // Fallback for controls tucked inside a collapsed panel (e.g. Coach H/⇧V/⇧A when rail is closed)
  if (runTucked(label)) e.preventDefault();
}
