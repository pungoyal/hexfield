// The side panels and the tray: players, hand, actions, status, dice, bank, income, log.

import { bestUnlockTrade, unlockTradeFor } from "./logic.js";
import { B, G, S, TOUCH, awaited, can, coachEnabled, myDecision, prefs, roundName, session } from "./state.js";
import { BUILD_NAMES, availableBuildOrder, canEverBuild, hexName, plain, production, tradesShort } from "./text.js";
import { $, COSTS, VENTURES, LOG_ICONS, RES, STYLE_NOTES, cardArt, esc, icon, pc, playerAvatar, resIcon, setHTML } from "./util.js";

export function renderPlayers() {
  const box = $("#players");
  if (box.children.length !== S.n) {
    box.replaceChildren(...S.players.map((_, p) => {
      const d = document.createElement("article");
      d.className = "player";
      d.style.setProperty("--pc", pc(p));
      return d;
    }));
  }
  const kid = prefs.minimal && !session.replay;
  const due = awaited();
  // S.current stays on seat 1 through setup
  const turn = S.phase.startsWith("setup") ? S.actor : S.current;
  S.players.forEach((pl, p) => {
    const el = box.children[p];
    el.dataset.p = p;
    el.style.setProperty("--pc", pc(p));
    el.classList.toggle("active", p === turn && S.phase !== "game_over");
    el.classList.toggle("me", p === S.human);
    const wait = S.mode !== "solo" && due.includes(p);
    el.classList.toggle("awaited", wait);
    const canReplace = S.mode === "online" && S.host_seat === S.human && !S.lobby && !session.replay && S.phase !== "game_over" && !pl.bot && p !== S.human;
    const clockChip = p === S.actor && S.turn_seconds > 0 && S.turn_left != null && S.phase !== "game_over" && !S.lobby
      ? `<span class="turn-clock" data-clock-seat="${p}" title="Friendly turn clock"></span>` : "";
    const tag = kid
      ? (pl.open ? "open" : p === turn && S.phase !== "game_over" ? (p === S.human ? "Your turn!" : "Playing") : p === S.human ? "You" : "")
      : (pl.open ? "open" : pl.bot ? esc(pl.style || pl.level)
        : wait ? `<i class="p-due"></i>${p === S.human ? "your" : "their"} ${S.takeback || p !== S.actor ? "answer" : "move"}` : p === S.human ? "you" : "player");
    const hid = p === S.human && pl.hidden_fame ? `<span class="hid" title="includes ${pl.hidden_fame} hidden landmark(s)">★${pl.hidden_fame}</span>` : "";
    const badges = [];
    // the two awards ride in the header as icon chips (2 fame each); in Kid Mode they sit on the
    // footer row beside card count with full labels so names and scores never crowd or truncate
    const awards = (S.longest === p ? `<span class="badge award" title="Great Trail: 2 fame">${icon("i-longest")}${kid ? `<span>Great Trail</span>` : ""}</span>` : "") +
      (S.patrol === p ? `<span class="badge award" title="Great Patrol: 2 fame">${icon("i-patrol")}${kid ? `<span>Great Patrol</span>` : ""}</span>` : "") +
      (S.harbormaster === p ? `<span class="badge award" title="Harbormaster: 2 fame (3+ dock points)">⚓${kid ? `<span>Harbormaster</span>` : ""}</span>` : "");
    // a player within two points of winning is the one to stop (bots may also hold hidden Landmarks)
    const goal = S.win_fame || 10;
    const close = S.phase !== "game_over" && pl.fame >= goal - 2;
    el.classList.toggle("threat", close && p !== S.human);
    if (close) badges.push(kid
      ? `<span class="badge near">${Math.max(1, goal - pl.fame)} ★ to win!</span>`
      : `<span class="badge near">${Math.max(1, goal - pl.fame)} fame from winning${pl.bot ? " (or fewer)" : ""}</span>`);
    const owe = S.discards_pending[p] ? ` · discarding ${S.discards_pending[p]}` : "";
    const inc = production(p).total;
    const perRoll = (inc / 36).toFixed(1);
    const leftTip = pl.left ? `Pieces left: ${pl.left.trail} trails · ${pl.left.village} villages · ${pl.left.town} towns` : "";
    const race = Array.from({ length: goal }, (_, k) => `<i class="${k < pl.fame ? "on" : ""}"></i>`).join("");
    const limit = S.discard_limit ?? 7;
    const overLimit = limit > 0 && pl.cards > limit;
    const avatar = playerAvatar(pl.name, p);
    const html = `
      <span class="p-avatar" aria-hidden="true">${esc(avatar)}</span>
      <div class="p-head">
        <span class="p-seat" title="Seat ${p + 1}">${p + 1}</span><span class="p-name" title="${esc(leftTip)}">${esc(pl.name)}</span>
        ${tag ? `<span class="p-tag" ${!kid && pl.bot && pl.style ? `title="${esc(pl.level)} bot, ${esc(pl.style)}: ${esc(STYLE_NOTES[pl.style] || "")}"` : ""}>${tag}</span>` : ""}${clockChip}${awards ? `<span class="p-awards">${awards}</span>` : ""}
        <span class="p-fame" title="${pl.fame} of ${goal} ${kid ? "stars" : "fame"}${leftTip ? ` · ${leftTip}` : ""}">${kid ? `<span class="p-star" aria-hidden="true">★</span>` : `<span class="p-star full-star" aria-hidden="true">★</span>${hid}`}<b>${pl.fame}</b><small>/ ${goal}</small></span>
      </div>
      <div class="p-race" style="--goal:${goal}" title="${pl.fame} of ${goal} fame${pl.bot ? " (hidden landmarks not shown)" : ""}">${race}</div>
      <div class="p-stats">
        <span class="st-cards ${overLimit ? "warn" : ""}" title="Resource cards in hand${overLimit ? ` — over ${limit}, exposed to a 7` : ""}"><b>${pl.cards}</b><small>${kid && pl.cards === 1 ? "card" : "cards"}</small></span>
        <span title="Ventures held"><b>${pl.ventures}</b><small>vent</small></span>
        <span title="Rangers played (3+ and the most wins Great Patrol)"><b>${pl.rangers}</b><small>rng</small></span>
        <span title="Longest continuous trail (5+ wins Great Trail)${pl.left ? ` · ${pl.left.trail} trails left` : ""}"><b>${pl.trail}</b><small>trail</small></span>
        <span class="st-inc ${inc > 0 ? "has" : ""}" title="Income: ${inc} pips — about ${(inc / 36).toFixed(2)} cards per roll${p === S.human ? "" : " (from their buildings)"}"><b>${perRoll}</b><small>/roll</small></span>
        ${kid && awards ? `<div class="p-kid-awards">${awards}</div>` : ""}
      </div>
      ${badges.length || owe || canReplace ? `<div class="p-badges">${badges.join("")}${owe ? `<span class="muted" style="font-size:12px">${owe}</span>` : ""}${canReplace ? `<button type="button" class="btn ghost p-bot-btn" data-replace-bot="${p}" title="If ${esc(pl.name)} stepped away, replace their seat with a bot">Replace with bot</button>` : ""}</div>` : ""}
      ${pl.hand ? `<div class="p-open" title="This player's cards (replay with all cards shown)">${pl.hand.map((n, r) => (n ? `<span>${resIcon(r)}${n}</span>` : "")).join("") || `<span class="muted">no cards</span>`}${pl.venture_cards.some(Boolean) ? `<span class="muted">· ${pl.venture_cards.map((n, k) => (n ? `${n} ${VENTURES[k].name.toLowerCase()}` : "")).filter(Boolean).join(", ")}</span>` : ""}</div>` : ""}
      <div class="p-think">${wait ? `<i class="p-due"></i>` : `<div class="spinner" style="--pc:${pc(p)}"></div>`}</div>`;
    setHTML(el, html);
  });
}

export function renderHand() {
  const hand = $("#hand");
  if (!hand.children.length) {
    hand.replaceChildren(...RES.map((r, i) => {
      const d = document.createElement("div");
      d.className = `rcard r-${r}`;
      d.dataset.res = r;
      d.dataset.r = i;
      const lbl = r[0].toUpperCase() + r.slice(1);
      d.innerHTML = `${cardArt("card", r)}<span class="n"></span><span class="lbl">${lbl}</span>`;
      return d;
    }));
  }
  RES.forEach((r, i) => {
    const c = hand.children[i];
    const n = S.hand[i];
    c.querySelector(".n").textContent = n;
    c.classList.toggle("zero", n === 0);
    c.title = `${n} ${r} · trade ${S.ratios[i]}:1 (hover to highlight ${r} hexes)`;
  });
  const kid = prefs.minimal && !session.replay;
  const size = S.hand.reduce((a, b) => a + b, 0);
  const limit = S.discard_limit ?? 7;
  const over = limit > 0 && size > limit;
  setHTML($("#hand-cap"), `<span>${kid ? "Your cards" : "Your hand"}</span><b>${size}</b>${over ? `<span class="cap-warn" title="Over ${limit} cards: a rolled 7 makes you discard half">${kid ? `Over ${limit} cards` : `a 7 costs you ${Math.floor(size / 2)}`}</span>` : ""}`);
  const dh = $("#venturehand");
  const cards = [], ready = new Set();
  VENTURES.forEach((d, k) => {
    const play = !!d.play && can(d.play);
    if (play) ready.add(k);
    if (S.ventures[k]) cards.push(ventureCard(d, k, S.ventures[k], play, false));
    if (S.new_ventures[k]) cards.push(ventureCard(d, k, S.new_ventures[k], false, true));
  });
  setHTML(dh, cards.join(""));
  // a card springs up out of the tray on the render it becomes playable, not on every redraw
  let i = 0;
  for (const k of ready) {
    const c = !G.readyVentures.has(k) && dh.querySelector(`[data-venture="${k}"]:not([data-new])`);
    if (c) { c.classList.add("rise"); c.style.setProperty("--i", i++); }
  }
  G.readyVentures = ready;
  dh.classList.toggle("has-ready", ready.size > 0);
  // a redraw under an open close-up: point it at the new copy of the card, or close it
  if ($("#vpeek").classList.contains("show")) showVenturePeek(dh.querySelector(".dcard:hover, .dcard:focus-visible"));
  const nVenture = S.ventures.reduce((a, b) => a + b, 0) + S.new_ventures.reduce((a, b) => a + b, 0);
  setHTML($("#venture-cap"), `<span>${kid ? "Special cards" : "Ventures"}</span>${nVenture ? `<b>${nVenture}</b>` : ""}${ready.size && myDecision() ? `<span class="cap-ready">${kid ? "Tap to play!" : ready.size === 1 ? "1 playable" : `${ready.size} playable`}</span>` : ""}`);
}

// why a venture can't be played right now (shown on the card), or "" if it can / it's not your turn
export function ventureBlock(d, playable, isNew) {
  if (!d.play || playable) return "";
  if (isNew) return "next turn";
  if (!myDecision() || !["main", "pre_roll"].includes(S.phase)) return "";
  if (S.venture_played) return "1 per turn";
  if (d.key === "pathfinder" && !(S.legal.trail || []).length) return "no trail spot";
  if (S.phase === "pre_roll") return "after roll";
  return "not now";
}

// the line under a venture's rules in its close-up: can you play it, and if not, when
export function ventureState(d, playable, isNew) {
  if (playable) return TOUCH ? "Tap to play" : `Click or press <kbd>${d.hot}</kbd> to play`;
  if (!d.play) return "Always counts — nothing to play";
  const why = ventureBlock(d, playable, isNew);
  return {
    "next turn": "Bought this turn — playable from your next turn",
    "1 per turn": "You've played a venture this turn — one per turn",
    "no trail spot": "No spot to build a trail",
    "after roll": "Play it after you roll",
    "not now": "Not playable right now",
  }[why] || "Play it on your turn";
}

export function ventureCard(d, k, n, playable, isNew) {
  const why = ventureBlock(d, playable, isNew);
  const label = `${d.name}${n > 1 ? ` ×${n}` : ""}: ${d.does} ${ventureState(d, playable, isNew).replace(/<[^>]+>/g, "")}`;
  const cls = ["dcard", d.key === "landmark" && "landmark", playable && "playable", isNew && "new", why && "blocked"].filter(Boolean).join(" ");
  return `<button class="${cls}" data-venture="${k}" ${isNew ? "data-new" : ""} ${playable ? `data-key="${d.hot}"` : `aria-disabled="true"`} aria-label="${esc(label)}">${cardArt("venture", d.key)}<span class="lbl">${d.name}</span>${n > 1 ? `<span class="n">${n}</span>` : ""}${why ? `<span class="why-tag">${why}</span>` : ""}</button>`;
}

// The close-up: point at a venture (or focus it, or press and hold on a touch screen) and a
// large copy of the card rises out of it, with what it does and whether you can play it now.
export function showVenturePeek(card) {
  const peek = $("#vpeek");
  if (!card) { peek.classList.remove("show"); return; }
  // a popover, so it opens above the coach's notes and the toasts (also in the top layer)
  if (!peek.classList.contains("show")) { if (peek.matches(":popover-open")) peek.hidePopover(); peek.showPopover(); }
  const k = Number(card.dataset.venture), d = VENTURES[k], isNew = card.hasAttribute("data-new");
  const playable = card.classList.contains("playable");
  const n = isNew ? S.new_ventures[k] : S.ventures[k];
  setHTML(peek, `<div class="vp-card ${d.key === "landmark" ? "landmark" : ""} ${playable ? "playable" : ""}">
      <div class="vp-art">${cardArt("venture", d.key)}</div><div class="vp-name">${d.name}${n > 1 ? ` <span>×${n}</span>` : ""}</div>
      <p class="vp-does">${d.does}</p>
      <div class="vp-state">${ventureState(d, playable, isNew)}</div></div>`);
  const r = card.getBoundingClientRect(), w = 200;
  peek.style.left = `${Math.max(8, Math.min(innerWidth - w - 8, r.left + r.width / 2 - w / 2))}px`;
  peek.style.bottom = `${Math.max(8, innerHeight - r.top + 10)}px`;
  peek.style.setProperty("--from", `${r.left + r.width / 2 - parseFloat(peek.style.left)}px`);
  peek.classList.add("show");
}

// [button, legal kind, cost, tooltip]
export const BUILD_BUTTONS = [
  ["#btn-trail", "trail", "trail", "Build a trail (1)"],
  ["#btn-settle", "settle", "settle", "Build a village (2)"],
  ["#btn-town", "town", "town", "Upgrade to a town (3)"],
  ["#btn-venture", "buy_venture", "venture", "Buy a venture (D)"],
];

export function renderActions() {
  const mine = myDecision();
  const pre = mine && S.phase === "pre_roll";
  const main = mine && S.phase === "main";
  const special = mine && S.phase === "special_build";
  const kid = prefs.minimal && !session.replay;
  const roll = $("#btn-roll");
  roll.disabled = !can("roll") || G.busy;
  roll.classList.toggle("pulse", pre);
  roll.classList.toggle("obvious", can("roll"));
  const rollLbl = roll.querySelector("span");
  const rollText = kid ? "Roll dice!" : "Roll";
  if (rollLbl && rollLbl.textContent !== rollText) rollLbl.textContent = rollText;
  $("#dice")?.classList.toggle("can-roll", can("roll") && !G.busy);
  // "go": what you can press right now grows; "go-main" is the one step that moves the game on
  const go = (el, on, lead = false) => { el.classList.toggle("go", on); el.classList.toggle("go-main", on && lead); };
  go(roll, can("roll"), true);
  go($("#btn-discard"), true, true);
  go($("#btn-answer"), true, true);
  // the tooltip says why a button is off
  const why = (kind, cost, base) => {
    if (!mine) return `${base} — not your turn`;
    if (S.phase !== "main" && S.phase !== "special_build") return `${base} — ${S.phase === "pre_roll" ? "roll first" : "finish the current step first"}`;
    const miss = cost.map((n, r) => Math.max(0, n - S.hand[r]));
    if (miss.some(Boolean)) return `${base} — need ${miss.map((n, r) => n ? `${n} ${RES[r]}` : "").filter(Boolean).join(", ")}`;
    if (!can(kind)) return `${base} — ${kind === "buy_venture" ? "deck is empty" : kind === "town" ? "no village to upgrade" : "no legal spot (extend your trails)"}`;
    return base;
  };
  const coached = coachEnabled();
  for (const [id, kind, cost, label] of BUILD_BUTTONS) {
    const b = $(id), ok = (main || special) && can(kind);
    const unlock = coached && !ok && main && (S.legal.kinds || []).includes("bank") && canEverBuild(cost)
      ? unlockTradeFor(S.hand, S.ratios, S.bank, COSTS[cost]) : null;
    b.disabled = !ok || G.busy;
    b.classList.toggle("ready", ok);
    b.classList.toggle("near-trade", !!unlock);
    b.dataset.cost = cost;
    go(b, ok);
    if (b.dataset.mode) b.setAttribute("aria-pressed", String(G.mode === b.dataset.mode));
    b.title = unlock
      ? `${label} — 1 bank trade away (${unlock.ratio} ${RES[unlock.give]} → 1 ${RES[unlock.get]})`
      : why(kind, COSTS[cost], label);
    // costs: one icon per card, dimmed where your hand comes up short
    let c = b.querySelector(".cost");
    if (!c) { c = document.createElement("span"); c.className = "cost"; b.append(c); }
    setHTML(c, COSTS[cost].flatMap((n, r) => Array.from({ length: n }, (_, k) => resIcon(r, `ri ${k < S.hand[r] ? "" : "miss"}`))).join(""));
    let chip = b.querySelector(".near-badge");
    if (unlock) {
      if (!chip) { chip = document.createElement("span"); chip.className = "near-badge"; b.append(chip); }
      chip.textContent = "1⇄";
    } else if (chip) {
      chip.remove();
    }
  }
  if (!(main || special)) previewHandCost(null);
  const tradeBtn = $("#btn-trade");
  tradeBtn.disabled = !main || G.busy;
  const tradeLbl = tradeBtn.querySelector("span");
  const tradeTxt = kid ? "Swap" : "Trade";
  if (tradeLbl && tradeLbl.textContent !== tradeTxt) tradeLbl.textContent = tradeTxt;
  $("#btn-hint-tray").disabled = !(mine || S.pending_offer) || !!session.replay;
  go(tradeBtn, main);
  $("#btn-roll").title = can("roll") ? "Roll the dice (R)" : mine && S.phase === "main" ? "Already rolled" : "Roll the dice — not now";
  // Roll and End turn share one slot: the next step is always in the same place
  roll.hidden = !pre;
  const end = $("#btn-end");
  end.hidden = pre;
  end.disabled = !can("end") || G.busy;
  const onlyEnd = (main || special) && (S.legal.kinds || []).every((k) => k === "end" || k === "bank");
  // ... unless the status line is pointing at a bank trade that gets you a build: then Space stays out of it
  const tradeFirst = coached && (S.legal.kinds || []).includes("bank") && !!nearBuild();
  end.classList.toggle("pulse", onlyEnd);
  end.classList.toggle("obvious", can("end") && onlyEnd && !tradeFirst); // nothing left to do: Space ends the turn
  go(end, can("end"), onlyEnd);
  const label = special ? "Pass" : kid ? "Done" : "End turn";
  if (end.firstChild.nodeValue !== label) end.firstChild.nodeValue = label;
  end.title = special ? "Done building: pass to the next player (E)" : "End your turn (E)";
}

// Highlight the cards in your hand that a hovered build will spend (or is missing).
export function previewHandCost(costKey) {
  const hand = $("#hand");
  if (!hand || !S) return;
  const cost = costKey ? COSTS[costKey] : null;
  RES.forEach((_, i) => {
    const c = hand.children[i];
    if (!c) return;
    const need = cost ? cost[i] : 0;
    c.classList.toggle("cost-ok", need > 0 && S.hand[i] >= need);
    c.classList.toggle("cost-miss", need > 0 && S.hand[i] < need);
  });
}

// the build that is fewest bank trades away: [cost name, trades], if any is in reach
export function nearBuild() {
  return BUILD_BUTTONS.map(([, , cost]) => [cost, tradesShort(S.hand, COSTS[cost])]).filter(([, n]) => n > 0 && n < Infinity).sort((a, b) => a[1] - b[1])[0];
}

// main phase, no build mode: what you can build now, else what's closest
export function mainStatus() {
  if (prefs.minimal && !session.replay) return "Your turn! Build, swap, or tap Done";
  const k = (key) => (TOUCH ? "" : ` <kbd>${key}</kbd>`);
  const ready = BUILD_BUTTONS.filter(([, kind]) => can(kind));
  const vs = playableVentures();
  const vtxt = vs.map((d) => `${d.name}${k(d.hot)}`).join(" · ");
  if (ready.length) return `Build: ${ready.map(([id, , cost]) => `${BUILD_NAMES[cost]}${k($(id).dataset.key)}`).join(" · ")}${vs.length ? ` · play ${vtxt}` : ""}`;
  if (vs.length) return `Play ${vtxt}${vs.length > 1 ? "" : ` — or end turn${k("E")}`}`;
  if (coachEnabled()) {
    const quick = (S.legal.kinds || []).includes("bank")
      ? bestUnlockTrade(S.hand, S.ratios, S.bank, COSTS, availableBuildOrder()) : null;
    if (quick) {
      return `${BUILD_NAMES[quick.build]} is 1 trade away <button class="pill-trade" data-quick-bank="${quick.give}:${quick.get}:${quick.build}" title="Execute this bank trade in one click">${quick.ratio} ${RES[quick.give]} → ${RES[quick.get]}</button>`;
    }
    const near = nearBuild();
    if (near) return `${BUILD_NAMES[near[0]]} is ${near[1]} bank trades away${k("T")}`;
  }
  return `Nothing to build — trade${k("T")} or end turn${k("E")}`;
}
const playableVentures = () => VENTURES.filter((d, k) => d.play && S.ventures[k] && can(d.play));

const WAITING_TO = { setup_village: " to place", setup_trail: " to place", pre_roll: " to roll", discard: " to discard",
  move_bandit: " to move the bandit", free_trails: " to place", special_build: " to build" };
export function renderStatus(thinker) {
  let text, p = S.current, mine = false, spin = false;
  const name = (q) => esc(S.players[q].name);
  const kid = prefs.minimal && !session.replay;
  if (session.replay) {
    text = `Replay${S.phase === "game_over" ? ` — ${name(S.winner)} won` : ""}`;
    p = S.phase === "game_over" ? S.winner : S.actor;
  } else if (S.spectator) {
    text = S.phase === "game_over" ? `Watching · ${name(S.winner)} wins`
      : S.lobby ? "Watching · waiting for players to join"
      : `Watching · ${name(S.actor)}'s turn`;
    p = S.phase === "game_over" ? S.winner : S.actor;
  } else if (S.lobby) {
    text = "Waiting for players to join";
  } else if (S.takeback) {
    const t = S.takeback;
    p = t.from; mine = t.mine;
    text = t.from === S.human ? "Waiting for their answer" : t.mine ? `${name(t.from)} asks to take a move back`
      : `Waiting for the others to answer ${name(t.from)}`;
  } else if (S.phase === "game_over") {
    text = S.winner === S.human ? (kid ? "★ You win! ★" : "You win! ♛") : `${name(S.winner)} wins${kid ? "!" : ""}`;
    p = S.winner;
  } else if (S.pending_offer) {
    text = kid ? `${name(S.pending_offer.from)} wants to swap cards!` : `${name(S.pending_offer.from)} offers you a trade`; p = S.pending_offer.from; mine = true;
  } else if (S.actor === S.human && myDecision()) {
    mine = true; p = S.human;
    switch (S.phase) {
      case "setup_village": text = kid ? `Pick a spot for your ${S.setup_idx < S.n ? "1st" : "2nd"} village!` : `Place your ${S.setup_idx < S.n ? "1st" : "2nd"} village · ${TOUCH ? "tap a spot" : coachEnabled() ? "click a spot or press <kbd>Space</kbd> for aids" : "click a spot or press <kbd>Space</kbd> for letters"}`; break;
      case "setup_trail": text = kid ? "Pick a path for your trail!" : `Place a trail next to it · ${TOUCH ? "tap one" : "click or press <kbd>Space</kbd> for letters"}`; break;
      case "pre_roll": { const vs = playableVentures(); text = kid ? (vs.length ? "Your turn! Tap Roll dice, or play a golden card!" : "Your turn! Tap Roll dice!") : (vs.length ? `Roll the dice${TOUCH ? "" : " <kbd>R</kbd>"} — or play ${vs.map((d) => `${d.name}${TOUCH ? "" : ` <kbd>${d.hot}</kbd>`}`).join(" · ")} first` : "Roll the dice"); break; }
      case "main": text = G.mode ? (kid ? `Tap a spot to build your ${BUILD_NAMES[G.mode]}!` : `${BUILD_NAMES[G.mode]}: ${TOUCH ? "tap a spot · tap again to cancel" : "click a spot · <kbd>Space</kbd> for letters · <kbd>Esc</kbd> cancels"}`) : mainStatus(); break;
      case "discard": text = kid ? `A 7! Pick ${S.discard_owed} cards to give back` : `Discard ${S.discard_owed} cards`; break;
      case "move_bandit": {
        const fbNote = S.friendly_bandit ? (kid ? " (≤2 ★ players are safe)" : " · friendly bandit (≤2 fame safe)") : "";
        text = kid ? `A 7! Tap a land tile to move the bandit!${fbNote}` : `Move the bandit · ${TOUCH ? "tap a hex" : coachEnabled() ? "click a hex or press <kbd>Space</kbd>" : "click a hex or press <kbd>Space</kbd> for letters"}${fbNote}`;
        break;
      }
      case "free_trails": text = kid ? `Tap a path for a free trail! (${S.free_trails} left)` : `Place a free trail (${S.free_trails} left)`; break;
      case "special_build": text = G.mode ? (kid ? `Tap a spot to build your ${BUILD_NAMES[G.mode]}!` : `${BUILD_NAMES[G.mode]}: ${TOUCH ? "tap a spot" : "click a spot · <kbd>Space</kbd> for letters · <kbd>Esc</kbd> cancels"}`)
        : (kid ? `Bonus build! Build something, or tap Pass` : `Special build after ${name(S.current)}'s turn — build, or pass${TOUCH ? "" : " <kbd>E</kbd>"}`); break;
      default: text = S.phase;
    }
  } else {
    const due = awaited().filter((q) => q !== S.human);
    p = due.includes(S.actor) ? S.actor : due[0] ?? thinker ?? S.actor;
    spin = thinker !== null && thinker !== undefined;
    if (due.length) {
      const what = !due.includes(S.actor) ? " to answer" : due.length > 1 ? "" : WAITING_TO[S.phase] ?? "";
      text = `Waiting for ${new Intl.ListFormat("en").format(due.map(name))}${what}…`;
    } else {
      text = kid
        ? (S.phase === "discard" ? `${name(p)} is picking cards…` : S.phase.startsWith("setup") ? `${name(p)} is placing…` : `${name(p)}'s turn…`)
        : (S.phase === "discard" ? `${name(p)} is discarding…` : S.phase.startsWith("setup") ? `${name(p)} is placing…` : `${name(p)} is thinking…`);
    }
  }
  // once the game is over the pill reopens the result (it can be dismissed to look at the board)
  const more = S.takeback?.from === S.human && !session.replay ? `<button class="pill-link" id="tb-withdraw">Withdraw</button>`
    : S.phase === "game_over" && S.summary ? `<button class="pill-link" id="show-over">Results</button>` : "";
  const html = `<div class="pill ${mine ? "mine" : ""}" style="--pc:${pc(p)}">${spin ? `<span class="spinner"></span>` : `<span class="dot"></span>`}<span>${text}</span>${more.includes("tb-withdraw") || kid ? "" : `<span class="muted" style="font-weight:500">· ${roundName()}</span>`}${more}</div>`;
  setHTML($("#status"), html);
}


export const PIP_LAYOUT = { 1: [4], 2: [0, 8], 3: [0, 4, 8], 4: [0, 2, 6, 8], 5: [0, 2, 4, 6, 8], 6: [0, 2, 3, 5, 6, 8] };
export function renderDice(animate) {
  const box = $("#dice");
  const r = S.last_roll;
  const die = (n, red) => `<div class="die ${red ? "red" : ""}">${Array.from({ length: 9 }, (_, i) => `<i class="${(PIP_LAYOUT[n] || []).includes(i) ? "on" : ""}"></i>`).join("")}</div>`;
  if (!r) {
    if (!session.replay && can("roll")) {
      box.classList.remove("stale", "rolling");
      box.classList.add("can-roll");
      box.title = "Tap to roll the dice!";
      setHTML(box, `<span class="d-who">Your turn</span><span class="d-row">${die(5, false)}${die(2, true)}<span class="d-cta">${prefs.minimal ? "Tap to roll!" : "Roll"}</span></span>`);
      return;
    }
    box.replaceChildren();
    box.dataset.html = "";
    return;
  }
  const [d1, d2, total] = r;
  const who = G.lastRoller === null || G.lastRoller === undefined ? "" : G.lastRoller === S.human ? "You rolled" : `${esc(S.players[G.lastRoller].name)} rolled`;
  const gain = G.lastRollGain && G.lastRollGain.some(Boolean)
    ? `<span class="d-gain">${G.lastRollGain.map((n, i) => (n ? `<span class="dg">${resIcon(i)}+${n}</span>` : "")).join("")}</span>`
    : total === 7 && !S.phase.startsWith("setup") && !S.phase.startsWith("pre_roll") ? `<span class="d-seven">Bandit!</span>` : "";
  const html = (who ? `<span class="d-who">${who}${gain}</span>` : "") + `<span class="d-row">${d1 ? die(d1, false) + die(d2, true) : ""}<span class="total ${total === 7 ? "seven" : ""}">${total}</span></span>`;
  // before a roll the dice on show are the previous player's
  box.classList.toggle("stale", S.phase === "pre_roll" || S.phase.startsWith("setup"));
  box.classList.toggle("can-roll", can("roll") && !G.busy);
  box.title = can("roll") ? "Tap to roll the dice!" : box.classList.contains("stale") ? `Last roll: ${who.replace(" rolled", "")} — not yours this turn` : "";
  // fresh dice elements replay the tumble animation
  if (animate) { box.dataset.html = ""; box.classList.add("rolling"); }
  setHTML(box, html);
}

export function renderBank() {
  const html = RES.map((r, i) => `<div class="bk ${S.bank[i] === 0 ? "out" : S.bank[i] <= 3 ? "low" : ""}" data-res="${r}" title="${S.bank[i]} ${r} left in the bank${S.bank[i] === 0 ? ": nobody collects it until some come back" : " (hover to highlight on board)"}">${resIcon(i)}${S.bank[i]}</div>`).join("") +
    `<div class="bk bk-deck" title="${S.deck} ventures left">${icon("i-venture", "ri")}${S.deck}</div>`;
  setHTML($("#bank"), html);
}

// Your economy at a glance: what each resource earns, on which numbers, and your trade rate.
export function renderEcon() {
  const pr = production(S.human);
  const top = Math.max(10, ...pr.pips.map((n, r) => n + pr.blocked[r]));
  const rows = RES.map((r, i) => {
    const n = pr.pips[i], bl = pr.blocked[i];
    const nums = pr.nums[i].sort((a, b) => b.pips - a.pips).map((x) => `<span class="ec-num ${x.n === 6 || x.n === 8 ? "hot" : ""}" data-num="${x.n}" title="Hover to highlight all ${x.n} hexes">${x.n}${x.lv > 1 ? "<sup>×2</sup>" : ""}</span>`).join("");
    const ratio = S.ratios[i];
    return `<div class="ec-row ${n ? "" : "none"}" data-res="${r}" title="${r}: ${n} pips${bl ? ` (+${bl} blocked by the bandit)` : ""} · trade ${ratio}:1 (hover to highlight ${r} hexes)">
      ${resIcon(i)}
      <span class="ec-bar"><i style="width:${(100 * n) / top}%;background:var(--${r})"></i>${bl ? `<i class="bl" style="width:${(100 * bl) / top}%"></i>` : ""}</span>
      <span class="ec-n">${n || "—"}</span>
      <span class="ec-nums">${nums || (bl ? `<span class="muted">blocked</span>` : `<span class="muted">no income</span>`)}</span>
      <span class="ec-ratio ${ratio < 4 ? "dock" : ""}">${ratio}:1</span></div>`;
  }).join("");
  setHTML($("#econ"), rows);
  $("#econ-sum").textContent = `≈ ${(pr.total / 36).toFixed(1)} / roll`;
}

// ------------------------------------------------------------------ log
// The log follows the newest line unless you scrolled up yourself; scrolling back to
// the bottom re-pins it. Only scrolls you make count, so the box shrinking (e.g. while
// the coach panel grows) never unpins it.
export let logTouched = 0;
export function pinLog() { if (G.logStick) { const log = $("#log"); log.scrollTop = log.scrollHeight; } }
export function wireLog() {
  const log = $("#log");
  const touch = () => { logTouched = Date.now(); };
  for (const t of ["wheel", "touchstart", "touchmove", "pointerdown", "keydown"]) log.addEventListener(t, touch, { passive: true });
  log.addEventListener("scroll", () => {
    if (Date.now() - logTouched > 1500) return; // our own pinning, or a layout change
    G.logStick = log.scrollHeight - log.scrollTop - log.clientHeight < 40;
  });
  new ResizeObserver(pinLog).observe(log);
}

export function appendLog(evs) {
  const log = $("#log");
  const frag = document.createDocumentFragment();
  for (const e of evs) {
    const li = document.createElement("li");
    li.className = `k-${e.kind}`;
    if (e.p !== null && e.p !== undefined) li.style.setProperty("--pc", pc(e.p));
    let msg = e.msg;
    const m = msg.match(/ (?:at|upgrades) (\d+)/);
    if (e.kind === "build" && m) {
      const id = Number(m[1]);
      if (/trail/.test(msg)) li.dataset.e = id; else li.dataset.v = id;
      msg = msg.replace(/ at \d+/, "").replace(/upgrades? \d+ to/, (s) => s.replace(/ \d+/, ""));
    }
    const rm = msg.match(/bandit to ([A-Z]{1,2})$/);
    if (rm) {
      const h = B.hexes.findIndex((x) => x.label === rm[1]);
      if (h >= 0) li.dataset.h = h;
      msg = msg.replace(/[A-Z]+$/, hexName(rm[1]));
    }
    if (e.kind === "turn") {
      li.textContent = msg.replace(/^-+ | -+$/g, "");
    } else {
      li.innerHTML = `<span class="ic">${LOG_ICONS[e.kind] || "·"}</span><span>${esc(msg)}</span>${e.why ? `<span class="why">${esc(plain(e.why))}</span>` : ""}`;
    }
    frag.appendChild(li);
  }
  log.appendChild(frag);
  while (log.children.length > 500) log.firstChild.remove();
}
