// Dialogs: discard, offers, trading, ventures, help, game over, new game.

import { act, apply, maybeAutoRoll, pump, render, syncExperienceUI, syncSoundBtn, syncSpeedUI, toggleNotify } from "./app.js";
import { openAccount } from "./account.js";
import { refreshPieceColors } from "./board.js";
import { askCoachOffer } from "./coach.js";
import { modal, passivateTrade, toast } from "./effects.js";
import { setObvious } from "./keys.js";
import { bestUnlockTrade, offerTemplateForBuild, windfallPicks } from "./logic.js";
import { offline } from "./offline.js";
import { VOICE_STYLES, listVoices, onVoicesReady, playSound, previewVoice, stopSpeech, unlockAudio } from "./sound.js";
import { G, S, api, coachEnabled, flushPrefsSync, kidCoachEnabled, myDecision, prefs, saveNewGamePrefs, savePref, session } from "./state.js";
import { ACCURACY_NOTE, BUILD_NAMES, BUILD_ORDER, FAME_LOST, availableBuildOrder, buildChanges, buildChips, covers, handPlus, human, plain, production, symbol } from "./text.js";
import { recordGameTrophies } from "./trophies.js";
import { $, $$, COSTS, EMBLEMS, RES, cardArt, esc, onThisComputer, pc, playerAvatar, playerInitial, resIcon, save, setHTML, setPlayerLook, sleep, store } from "./util.js";

// ------------------------------------------------------------------ dialogs
export function stepperRow(r, max, onChange) {
  const row = document.createElement("div");
  row.className = `stepper r-${RES[r]}`;
  row.innerHTML = `${resIcon(r)}<span class="name">${RES[r]}</span><span class="have">have ${S.hand[r]}</span><button class="btn" data-d="-1" data-key="⇧${r + 1}" aria-label="fewer ${RES[r]}">−</button><span class="val">0</span><button class="btn" data-d="1" data-key="${r + 1}" aria-label="more ${RES[r]}">+</button>`;
  let val = 0;
  const upd = () => {
    val = Math.max(0, Math.min(val, max()));
    row.querySelector(".val").textContent = val;
    row.querySelector('[data-d="-1"]').disabled = val <= 0;
    row.querySelector('[data-d="1"]').disabled = val >= max();
  };
  row.addEventListener("click", (e) => {
    const b = e.target.closest("[data-d]");
    if (!b) return;
    val = Math.max(0, Math.min(max(), val + Number(b.dataset.d)));
    upd();
    onChange();
  });
  row.get = () => val;
  row.set = (n) => { val = n; upd(); };
  row.refresh = upd;
  upd();
  return row;
}

// "Your hand" strip shown in every decision dialog. With a delta it previews
// the hand afterwards: changed counts show old → new.
export function handStrip(el, delta = [0, 0, 0, 0, 0], label = "Your hand") {
  setHTML(el, `<span class="th-label">${label}</span>` + RES.map((r, i) => {
    const n = S.hand[i], d = delta[i] || 0, after = n + d;
    const cls = d > 0 ? "up" : d < 0 ? "down" : "";
    return `<span class="th-res ${after ? "" : "zero"} ${cls}" title="${n} ${r}${d ? ` → ${after}` : ""}">${resIcon(i)}<b>${after}</b>${d ? `<small class="th-d">${d > 0 ? "+" : "−"}${Math.abs(d)}</small>` : ""}</span>`;
  }).join("") + handTotal(S.hand.reduce((a, b) => a + b, 0) + delta.reduce((a, b) => a + b, 0)) +
    (delta.some(Boolean) ? `<span class="th-builds">${buildChanges(S.hand, handPlus(S.hand, delta))}</span>`
      : `<span class="th-builds"><span class="th-label">Can pay for</span>${buildChips(S.hand)}</span>`));
}

// card count, with the cost of a 7 once it's over the game's discard limit
export function handTotal(n) {
  const limit = S?.discard_limit ?? 7;
  const over = limit > 0 && n > limit;
  return `<span class="th-total ${over ? "over" : ""}">${n} card${n === 1 ? "" : "s"}${over ? ` · a 7 would cost you ${Math.floor(n / 2)}` : ""}</span>`;
}

export function openDiscard() {
  const dlg = $("#dlg-discard");
  if (dlg.open || !S.discard_owed) return;
  const need = S.discard_owed;
  const kid = !!prefs.minimal;
  $("#discard-title").innerHTML = kid
    ? `A 7! Pick <span id="discard-n">${need}</span> cards to give back`
    : `A 7! Discard <span id="discard-n">${need}</span> cards`;
  const sub = dlg.querySelector("p.muted");
  if (sub) sub.textContent = kid ? "Tap + on the cards you want to give back to the bank." : "Choose which cards go back to the bank.";
  const box = $("#discard-steppers");
  const rows = [];
  const total = () => rows.reduce((a, r) => a + r.get(), 0);
  const sync = () => {
    rows.forEach((r) => r.refresh());
    $("#discard-ok").disabled = total() !== need;
    $("#discard-ok").textContent = `${kid ? "Give back" : "Discard"} ${total()}/${need}`;
    setObvious(dlg, total() === need ? $("#discard-ok") : coachEnabled() ? $("#discard-hint") : null);
    handStrip($("#discard-hand"), rows.map((r) => -r.get()), total() ? "Keeping" : "Your hand");
  };
  RES.forEach((_, r) => rows.push(stepperRow(r, () => Math.min(S.hand[r], (rows[r]?.get() ?? 0) + need - total()), sync)));
  box.replaceChildren(...rows);
  sync();
  $("#discard-ok").onclick = async () => {
    dlg.close();
    await act(["discard", rows.map((r) => r.get())]);
  };
  $("#discard-hint").onclick = async () => {
    try {
      const st = await api("hint");
      const a = st.hint.options[0]?.action;
      if (a) { a[1].forEach((n, r) => rows[r].set(n)); sync(); }
    } catch (e) { toast(e.message, "", "var(--worst)"); }
  };
  modal(dlg);
}

// An offer made to you (by a bot, or in a shared game by another player): accept,
// decline, or answer with different terms.
const bumpSide = (obj, side, other, r, d) => {
  obj[side][r] = Math.max(0, obj[side][r] + d);
  if (obj[side][r]) obj[other][r] = 0; // can't give and ask for the same card
};
const fmtMini = (counts, prefix = "") => counts.map((n, r) => (n ? `<span class="rc-mini">${resIcon(r)}<b>${prefix}${n}</b></span>` : "")).join("");

const counter = { on: false, give: [0, 0, 0, 0, 0], get: [0, 0, 0, 0, 0] }; // from your side

export function openBotOffer() {
  const dlg = $("#dlg-botoffer");
  const po = S.pending_offer;
  if (!po) { if (dlg.open) dlg.close(); return; }
  const sig = JSON.stringify([po.from, po.give, po.get, po.note, po.counters_left]);
  if (dlg.open && dlg.dataset.sig === sig) return;
  const fresh = dlg.dataset.offer !== JSON.stringify([po.from, po.give, po.get]) || !dlg.open;
  dlg.dataset.sig = sig;
  dlg.dataset.offer = JSON.stringify([po.from, po.give, po.get]);
  const kid = !!prefs.minimal;
  const fromName = S.players[po.from].name;
  const fromInitial = playerAvatar(fromName, po.from);
  $("#bo-title").innerHTML = `<span class="bo-avatar" id="bo-avatar" aria-hidden="true">${esc(fromInitial)}</span><span><span id="bo-name"></span> ${kid ? "wants to swap cards!" : "offers a trade"}</span>`;
  $("#bo-name").textContent = fromName;
  $("#bo-avatar").style.setProperty("--pc", pc(po.from));
  $("#bo-yes").firstChild.nodeValue = kid ? "Yes, swap!" : "Accept";
  $("#bo-no").firstChild.nodeValue = kid ? "No thanks" : "Decline";
  const mini = (counts) => counts.map((n, r) => n ? `<div class="rcard r-${RES[r]}" title="${n} ${RES[r]}">${cardArt("card", RES[r])}<span class="n">×${n}</span><span class="lbl">${RES[r]}</span></div>` : "").join("");
  $("#bo-get").innerHTML = mini(po.give);
  $("#bo-give").innerHTML = mini(po.get);
  handStrip($("#bo-hand"), RES.map((_, r) => po.give[r] - po.get[r]), "After");
  const alt = $("#bo-alt");
  const coached = coachEnabled();
  if (alt) {
    const bankHas = coached && po.give.some((n, j) => n > 0 && S.bank[j] > 0);
    const docks = bankHas
      ? RES.map((r, i) => po.get[i] > 0 && S.ratios[i] < 4 && S.hand[i] >= S.ratios[i]
        ? (S.ratios[i] === 2 ? `2:1 ${r} dock` : "3:1 dock") : null).filter(Boolean)
      : [];
    alt.hidden = !docks.length;
    alt.innerHTML = docks.length ? `<span>⚓ On your turn, you already have a <b>${esc(docks[0])}</b> available.</span>` : "";
  }
  $("#bo-note").textContent = po.note || (S.mode === "online" ? "No answer within 30 seconds counts as a decline." : "");
  if (fresh) { counter.on = false; counter.give = po.get.slice(); counter.get = po.give.slice(); }
  $("#bo-counter-btn").hidden = po.counters_left <= 0;
  const counterLbl = kid ? "Different swap…" : "Counter…";
  if ($("#bo-counter-btn").firstChild.nodeValue !== counterLbl) $("#bo-counter-btn").firstChild.nodeValue = counterLbl;
  if (po.counters_left <= 0) counter.on = false;
  const answer = async (body) => {
    while (G.busy) await sleep(40);
    // a second press while the first answer was in flight: that offer is already answered
    const now = S.pending_offer;
    if (!now || JSON.stringify([now.from, now.give, now.get, now.note, now.counters_left]) !== sig) return;
    G.busy = true;
    try {
      apply(await api("respond", body));
      if (!S.pending_offer) dlg.close();
    } catch (e) { toast(e.message, "", "var(--worst)"); }
    G.busy = false;
    render();
    openBotOffer();
    pump();
  };
  $("#bo-yes").onclick = () => answer({ accept: true });
  $("#bo-no").onclick = () => answer({ accept: false });
  $("#bo-counter-btn").onclick = () => { counter.on = !counter.on; renderCounter(); };
  // the offer is written from the proposer's side: it gives what you get
  $("#boc-send").onclick = () => answer({ counter: { give: counter.get, get: counter.give } });
  $("#bo-counter").onclick = (e) => {
    const pick = e.target.closest("[data-side]");
    if (!pick) return;
    const side = pick.dataset.side;
    bumpSide(counter, side, side === "give" ? "get" : "give", Number(pick.dataset.r), pick.dataset.d === "-1" ? -1 : 1);
    renderCounter();
  };
  renderCounter();
  if (fresh) setObvious(dlg, coached ? $("#bo-no") : null); // safe default until the coach's verdict arrives
  if (!dlg.open) modal(dlg);
  if (fresh) {
    $("#bo-hint").textContent = "";
    $("#bo-hint").className = "bo-coach";
    if (coached) askCoachOffer(); // the verdict is cheap: show it straight away when Coach is on
  }
  const boOwl = $("#bo-owl-btn");
  if (boOwl) {
    boOwl.hidden = !kidCoachEnabled();
    boOwl.onclick = () => askCoachOffer();
  }
}

// Persistent 5-card picker row: builds the DOM + card WebP <img> nodes once and updates counts/states
// in place so tapping or background state polls never detach images, lose focus, or flicker on phones.
function renderPickGrid(box, side, counts, live, withKeys = false) {
  const isGive = side === "give";
  if (box.children.length !== RES.length) {
    box.replaceChildren(...RES.map((res, r) => {
      const wrap = document.createElement("div");
      wrap.className = `pick r-${res}`;
      const label = res[0].toUpperCase() + res.slice(1);
      const keyAdd = withKeys ? ` data-key="${isGive ? "" : "⇧"}${r + 1}"` : "";
      const keySub = withKeys ? ` data-key="⌥${isGive ? "" : "⇧"}${r + 1}"` : "";
      wrap.innerHTML = `<button class="pick-add" data-side="${side}" data-r="${r}"${keyAdd} aria-label="${isGive ? "give" : "ask for"} one more ${res}">${cardArt("card", res)}<span class="n" hidden></span><span class="have"></span><span class="pick-name">${label}</span></button><button class="pick-sub" data-side="${side}" data-r="${r}" data-d="-1"${keySub} hidden aria-label="one fewer ${res}">−</button>`;
      return wrap;
    }));
  }
  RES.forEach((res, r) => {
    const wrap = box.children[r];
    const n = counts[r];
    const have = S.hand[r];
    const max = isGive ? have : 9;
    wrap.classList.toggle("on", n > 0);
    wrap.classList.toggle("empty-hand", isGive && have === 0);
    const add = wrap.firstElementChild;
    const sub = wrap.lastElementChild;
    add.disabled = !(live && n < max);
    if (withKeys) {
      const title = `${isGive ? "Give" : "Ask for"} one more ${res} (you have ${have})`;
      if (add.title !== title) add.title = title;
    }
    const badge = add.querySelector(".n");
    badge.hidden = !n;
    if (n && badge.textContent !== `×${n}`) badge.textContent = `×${n}`;
    const haveEl = add.querySelector(".have");
    if (isGive) {
      haveEl.hidden = false;
      const haveHtml = n ? `${have}→<b>${have - n}</b>` : `${have}`;
      setHTML(haveEl, haveHtml);
    } else {
      haveEl.hidden = true;
    }
    sub.hidden = !n;
  });
}

function renderCounter() {
  const po = S.pending_offer;
  $("#bo-counter").hidden = !counter.on;
  $("#bo-counter-btn").setAttribute("aria-pressed", String(counter.on));
  if (!counter.on || !po) return;
  const kid = !!prefs.minimal;
  counter.give = counter.give.map((n, r) => Math.min(n, S.hand[r]));
  renderPickGrid($("#boc-give"), "give", counter.give, true, false);
  renderPickGrid($("#boc-get"), "get", counter.get, true, false);
  const same = JSON.stringify(counter.give) === JSON.stringify(po.get) && JSON.stringify(counter.get) === JSON.stringify(po.give);
  const ready = counter.give.some(Boolean) && counter.get.some(Boolean) && !same;
  const deltaHand = counter.get.map((n, r) => n - counter.give[r]);
  const impact = ready && coachEnabled() ? buildChanges(S.hand, handPlus(S.hand, deltaHand)) : "";
  setHTML($("#boc-summary"), ready
    ? `<div class="boc-preview">${fmtMini(counter.give, "×")} <span class="muted">⇄</span> ${fmtMini(counter.get, "×")}</div>${impact ? `<div class="th-builds">${impact}</div>` : ""}`
    : `<span class="muted">${same ? (kid ? "Tap cards to suggest a different swap" : "Change the cards to make it your offer") : "Pick cards on both sides"}</span>`);
  const sendBtn = $("#boc-send");
  sendBtn.disabled = !ready;
  const sendLbl = kid ? "Send swap offer" : "Send counter-offer";
  if (sendBtn.firstChild.nodeValue !== sendLbl) sendBtn.firstChild.nodeValue = sendLbl;
  const note = po.note || (po.counters_left ? `${po.counters_left} counter-offer${po.counters_left === 1 ? "" : "s"} left` : "");
  if ($("#bo-note").textContent !== note) $("#bo-note").textContent = note;
}

// 20 bank cells, row by row; J K L M N are the reply buttons (up to 5 opponents), U is Undo
export const BANK_KEYS = "ABCDEFGHIOPQRSTVWXYZ";
const REPLY_KEYS = "JKLMN";

// Trade dialog: bank/docks and player offers side by side at a fixed size.
// Give/want tiles add one card per click; the small minus takes one back.
export const trade = { give: [0, 0, 0, 0, 0], want: [0, 0, 0, 0, 0], replies: null, note: "", sent: null, tab: "players" };

export function clearOffer(note = "") {
  trade.give = [0, 0, 0, 0, 0];
  trade.want = [0, 0, 0, 0, 0];
  trade.replies = null;
  trade.sent = null;
  trade.note = note;
  renderTrade();
}

export function openTrade() {
  if (!myDecision() || S.phase !== "main") return;
  const dlg = $("#dlg-trade");
  trade.tab = "players";
  if (!dlg.closest("#desk-slot") || !dlg.open) clearOffer();
  modal(dlg);
}

function stageCards(counts, side, emptyText) {
  const chips = counts.map((n, r) => (n
    ? `<button class="ts-card r-${RES[r]}" type="button" data-side="${side}" data-r="${r}" data-d="-1" title="Remove 1 ${RES[r]}">${resIcon(r)}<span class="ts-name">${RES[r][0].toUpperCase() + RES[r].slice(1)}</span><span class="ts-qty">×${n}</span><span class="ts-rm" aria-hidden="true">−</span></button>`
    : "")).join("");
  return chips || `<span class="ts-empty">${emptyText}</span>`;
}

export function renderTrade() {
  const live = myDecision() && S.phase === "main";
  const kid = !!prefs.minimal;
  const dlg = $("#dlg-trade");
  // in a shared game the other players' answers arrive one by one
  if (trade.sent && S.my_offer) trade.replies = S.my_offer.replies;
  trade.give = trade.give.map((n, r) => Math.min(n, S.hand[r]));
  const totalCards = S.hand.reduce((a, b) => a + b, 0);
  const titleTxt = kid ? "Swap cards" : "Trade";
  if ($("#trade-title").textContent !== titleTxt) $("#trade-title").textContent = titleTxt;
  const countTxt = `${totalCards} ${totalCards === 1 ? "card" : "cards"}`;
  if ($("#trade-count").textContent !== countTxt) $("#trade-count").textContent = countTxt;
  setHTML($("#bank-h"), kid ? "Swap with the Bank" : `Bank &amp; docks <span class="muted">· instant 1-click swap</span>`);
  const offerTxt = kid ? "Swap with Players" : "Offer to players";
  if ($("#offer-h").textContent !== offerTxt) $("#offer-h").textContent = offerTxt;
  const sendBtn = $("#offer-send");
  const sendLabel = kid ? "Ask table!" : "Ask table";
  if (sendBtn.firstChild.nodeValue !== sendLabel) sendBtn.firstChild.nodeValue = sendLabel;
  if (dlg) dlg.dataset.tab = trade.tab;
  for (const b of $$("#trade-tabs .trade-tab")) {
    b.setAttribute("aria-selected", String(b.dataset.tradeTab === trade.tab));
  }

  // Quick Unlock banner: 1-click bank/dock trade that unlocks the best unaffordable build (coach only)
  const coached = coachEnabled();
  const qu = $("#quick-unlock");
  const buildOrder = availableBuildOrder();
  if (qu) {
    const best = coached && live && (S.legal.kinds || []).includes("bank")
      ? bestUnlockTrade(S.hand, S.ratios, S.bank, COSTS, buildOrder) : null;
    qu.hidden = !best;
    if (best) {
      setHTML(qu, `<div class="qu-body"><span class="qu-tag">1-click unlock</span><span class="qu-txt"><b>${BUILD_NAMES[best.build]}:</b> ${best.ratio} ${resIcon(best.give)} → 1 ${resIcon(best.get)}</span></div><button class="btn primary qu-btn" data-give="${best.give}" data-get="${best.get}">Swap now</button>`);
    }
  }

  const affordRows = [];
  const unavail = [];
  RES.forEach((r, i) => {
    const ratio = S.ratios[i];
    const ok = live && S.hand[i] >= ratio;
    let cell = i * 4; // fixed letters per give/get pair, whatever is affordable
    if (!ok) {
      unavail.push({ r, i, ratio });
      return;
    }
    const unlocks = (j) => {
      if (!coached) return "";
      const after = S.hand.map((n, k) => n + (k === j) - (k === i ? ratio : 0));
      const gain = Object.keys(COSTS).filter((k) => !covers(S.hand, COSTS[k]) && covers(after, COSTS[k]));
      return gain.length ? `<i class="bt-unlock" title="Lets you pay for: ${gain.map((k) => BUILD_NAMES[k]).join(", ")}">★</i>` : "";
    };
    const rateLabel = ratio === 2 ? `⚓ 2:1 ${r}` : ratio === 3 ? `⚓ 3:1` : `4:1`;
    const gets = RES.map((g, j) => j === i ? "" :
      `<button class="btn res-btn r-${g}" data-give="${i}" data-get="${j}" data-key="${BANK_KEYS[cell++]}" ${S.bank[j] > 0 ? "" : "disabled"} title="Give ${ratio} ${r} (${S.hand[i]} → ${S.hand[i] - ratio}), get 1 ${g} (${S.hand[j]} → ${S.hand[j] + 1})${S.bank[j] ? "" : " — bank is out"}" aria-label="Give ${ratio} ${r} for 1 ${g}">${resIcon(j)}<span class="bt-cnt">${S.bank[j] ? `→${S.hand[j] + 1}` : "out"}</span>${unlocks(j)}</button>`).join("");
    affordRows.push(`<div class="bt-dock r-${r}"><div class="bt-give">${resIcon(i)}<div class="bt-meta"><span class="bt-rate ${ratio < 4 ? "dock" : ""}">${rateLabel}</span><small class="bt-after">${S.hand[i]} → ${S.hand[i] - ratio}</small></div></div><div class="bt-gets">${gets}</div></div>`);
  });
  const readyBadge = $("#bank-ready-badge");
  if (readyBadge) {
    readyBadge.hidden = affordRows.length === 0;
    readyBadge.textContent = `${affordRows.length} ready`;
  }
  const unavailSummary = unavail.length
    ? `<div class="bt-collapsed">${live
      ? (kid ? `<span class="bt-col-lbl">Collect 4 of a kind (or a dock!) to swap with the Bank.</span>` : `<span class="bt-col-lbl">Bank rates</span>${unavail.map(({ r, i, ratio }) => `<span class="bt-chip" title="Have ${S.hand[i]} ${r}, need ${ratio - S.hand[i]} more to trade at ${ratio}:1">${resIcon(i)}<span>${S.hand[i]}/${ratio}</span></span>`).join("")}`)
      : `<span class="muted">Bank &amp; dock swaps open after you roll.</span>`}</div>`
    : "";
  setHTML($("#bank-trade"), affordRows.join("") + unavailSummary);

  // Quick-fill offer templates for builds you don't yet cover (coach only)
  const op = $("#offer-presets");
  if (op) {
    const chips = coached && live ? buildOrder.filter((b) => !covers(S.hand, COSTS[b])).map((b) =>
      `<button class="op-chip" type="button" data-fill-build="${b}" title="Fill missing cards for ${BUILD_NAMES[b]}">For ${BUILD_NAMES[b]}</button>`) : [];
    setHTML(op, chips.join(""));
  }

  // Live visual exchange stage
  const hasGive = trade.give.some(Boolean), hasWant = trade.want.some(Boolean);
  const ready = hasGive && hasWant;
  setHTML($("#stage-give"), stageCards(trade.give, "give", kid ? "Tap cards below" : "Pick cards below"));
  setHTML($("#stage-want"), stageCards(trade.want, "want", kid ? "Tap what you want" : "Pick what you want"));
  $("#trade-stage")?.classList.toggle("ready", ready);

  renderPickGrid($("#offer-give"), "give", trade.give, live, true);
  renderPickGrid($("#offer-get"), "want", trade.want, live, true);
  const deltaHand = trade.want.map((n, r) => n - trade.give[r]);
  const impact = ready && coached ? buildChanges(S.hand, handPlus(S.hand, deltaHand)) : "";
  setHTML($("#offer-summary"), ready
    ? (impact ? `<div class="th-builds">${impact}</div>` : `<span class="muted">${kid ? "Ready — tap Ask table!" : "Ready to offer"}</span>`)
    : `<span class="muted">${hasGive ? (kid ? "Now tap what you want!" : "Pick what you want") : hasWant ? (kid ? "Now tap what you give!" : "Pick what you give") : (kid ? "Tap cards to give & get" : "Select cards to build an offer")}</span>`);
  $("#offer-send").disabled = !live || !ready || G.busy;
  $("#offer-clear").disabled = !hasGive && !hasWant;

  const box = $("#offer-replies");
  const rHead = $("#replies-head");
  if (rHead) rHead.hidden = !trade.replies;
  if (trade.replies) {
    let nth = 0;
    setHTML(box, trade.replies.map((r) => {
      const c = r.counter;
      const can2 = c && c.give.every((n, k) => n <= S.hand[k]);
      const pName = S.players[r.p].name;
      const pInit = playerAvatar(pName, r.p);
      const stateCls = r.ok ? "is-yes" : c ? "is-counter" : r.ok === null ? "" : "is-no";
      const ans = r.ok === null ? `<span class="ans muted">thinking…</span>`
        : c ? `<span class="ans counter" title="Their counter-offer">wants ${fmtMini(c.give)} <span class="muted">→</span> ${fmtMini(c.get)}</span>`
        : `<span class="ans ${r.ok ? "yes" : "no"}">${r.ok ? (kid ? "Yes!" : "Accepts") : (kid ? "No thanks" : "Declines")}</span>`;
      const rk = REPLY_KEYS[nth++] || "";
      const btn = r.ok ? `<button class="btn primary r-swap" data-q="${r.p}" ${rk ? `data-key="${rk}"` : ""} ${live ? "" : "disabled"}>Swap!</button>`
        : c ? `<button class="btn r-take" data-q="${r.p}" data-counter="1" ${rk ? `data-key="${rk}"` : ""} ${live && can2 ? "" : "disabled"} title="${can2 ? "Trade on their terms" : "You don't have those cards"}">Take it</button>` : "";
      return `<div class="reply ${stateCls}" style="--pc:${pc(r.p)}"><span class="r-avatar" aria-hidden="true">${esc(pInit)}</span><div class="r-info"><b>${esc(pName)}</b>${r.why && !c ? `<span class="why muted">${esc(r.why)}</span>` : ""}</div>${ans}${btn}</div>`;
    }).join(""));
  } else {
    setHTML(box, `<p class="coach-note">${esc(trade.note || (kid ? "Everyone answers at once — pick who to swap with!" : "Everyone answers at once; pick who to trade with."))}</p>`);
  }
  obviousTrade();
}

export function obviousTrade() {
  const dlg = $("#dlg-trade");
  const accept = $("#offer-replies [data-q]:not(:disabled):not([data-counter])");
  if (accept) return setObvious(dlg, accept);
  if (!$("#offer-send").disabled && !trade.replies) return setObvious(dlg, $("#offer-send"));
  if (!coachEnabled()) return setObvious(dlg, null);
  const tr = bestUnlockTrade(S.hand, S.ratios, S.bank, COSTS, availableBuildOrder());
  const best = tr ? $(`#bank-trade [data-give="${tr.give}"][data-get="${tr.get}"]:not(:disabled)`) : null;
  setObvious(dlg, best);
}

export async function sendOffer() {
  const give = trade.give.slice(), get = trade.want.slice();
  trade.replies = null;
  trade.note = "Waiting for answers…";
  renderTrade();
  try {
    const st = await api("offer", { give, get });
    trade.replies = st.my_offer.replies;
    trade.sent = { give, get };
    apply(st);
  } catch (e) {
    trade.note = e.message;
    renderTrade();
  }
}

export async function onTradeClick(e) {
  const tab = e.target.closest("[data-trade-tab]");
  if (tab) {
    trade.tab = tab.dataset.tradeTab;
    return renderTrade();
  }
  const bank = e.target.closest("[data-give]");
  if (bank) {
    trade.replies = null;
    trade.sent = null;
    await act(["bank", Number(bank.dataset.give), Number(bank.dataset.get)]);
    return;
  }
  const fill = e.target.closest("[data-fill-build]");
  if (fill) {
    const tpl = offerTemplateForBuild(S.hand, COSTS[fill.dataset.fillBuild]);
    if (tpl) {
      trade.give = tpl.give;
      trade.want = tpl.want;
      trade.replies = null;
      trade.sent = null;
      trade.note = "";
      renderTrade();
    }
    return;
  }
  const pick = e.target.closest("[data-side]");
  if (pick) {
    const side = pick.dataset.side;
    bumpSide(trade, side, side === "give" ? "want" : "give", Number(pick.dataset.r), pick.dataset.d === "-1" ? -1 : 1);
    trade.replies = null;
    trade.sent = null;
    trade.note = "";
    return renderTrade();
  }
  const q = e.target.closest("[data-q]");
  if (q && trade.sent) {
    const who = Number(q.dataset.q), name = S.players[who].name;
    const terms = q.dataset.counter ? trade.replies.find((r) => r.p === who).counter : trade.sent;
    if (await act(["trade", who, terms.give, terms.get])) return clearOffer(`Traded with ${name}.`);
    return renderTrade();
  }
  if (e.target.closest("#offer-send")) {
    await sendOffer();
    if ($("#dlg-trade").classList.contains("docked-passive")) passivateTrade();
    return;
  }
  if (e.target.closest("#offer-clear")) {
    clearOffer();
    if ($("#dlg-trade").classList.contains("docked-passive")) passivateTrade();
  }
}

export function openPick(kind) {
  const dlg = $("#dlg-pick");
  const windfall = kind === "windfall";
  const coached = coachEnabled();
  $("#pick-title").textContent = windfall ? "Windfall" : "Hoard";
  $("#pick-sub").textContent = windfall ? "Take any two resources from the bank (the same one twice is fine)."
    : coached ? "Every opponent hands you all their cards of one resource. ≈ is what your card tracker reckons they hold between them."
    : "Pick a resource: every other player hands you all of theirs.";
  const haul = (r) => Math.round(S.tracker?.[r] ?? 0);
  const picks = [];
  const box = $("#pick-res");
  const rec = coached ? (windfall ? windfallPicks(S.hand, S.bank, COSTS, availableBuildOrder()) : [RES.map((_, i) => i).sort((a, b) => (S.tracker?.[b] ?? 0) - (S.tracker?.[a] ?? 0))[0]]) : [];
  const draw = () => {
    box.innerHTML = RES.map((r, i) => {
      const n = picks.filter((x) => x === i).length;
      const off = windfall && S.bank[i] < 1;
      const est = windfall || !coached || !S.tracker ? "" : `<span class="haul" title="Your tracker: opponents hold about ${S.tracker[i]} ${r}">≈${haul(i)}</span>`;
      return `<button data-r="${i}" data-key="${i + 1}" aria-pressed="${n > 0}" ${off ? "disabled" : ""} title="${r} (${i + 1})"><div class="rcard r-${r}">${cardArt("card", r)}<span class="lbl">${r}</span>${n ? `<span class="n">${n}</span>` : ""}</div>${est}</button>`;
    }).join("");
    $("#pick-ok").disabled = picks.length !== (windfall ? 2 : 1);
    if (windfall) handStrip($("#pick-hand"), RES.map((_, r) => picks.filter((x) => x === r).length), picks.length ? "After" : "Your hand");
    else if (coached) handStrip($("#pick-hand"), RES.map((_, r) => (picks[0] === r ? haul(r) : 0)), picks.length ? "About" : "Your hand");
    else handStrip($("#pick-hand"), [0, 0, 0, 0, 0], "Your hand");
    // the next recommended card, then Play (when coaching is off, only highlight Play once chosen)
    const left = rec.slice();
    for (const x of picks) { const i = left.indexOf(x); if (i >= 0) left.splice(i, 1); }
    const done = picks.length === (windfall ? 2 : 1);
    setObvious(dlg, done ? $("#pick-ok") : coached ? box.querySelector(`[data-r="${left[0] ?? rec[0]}"]`) : null);
  };
  box.onclick = (e) => {
    const b = e.target.closest("[data-r]");
    if (!b) return;
    const r = Number(b.dataset.r);
    if (windfall) {
      if (picks.filter((x) => x === r).length >= Math.min(2, S.bank[r])) return;
      if (picks.length === 2) picks.shift();
      picks.push(r);
    } else {
      picks.splice(0, 1, r);
    }
    draw();
  };
  $("#pick-ok").onclick = () => {
    dlg.close();
    if (windfall) act(["play_windfall", Math.min(...picks), Math.max(...picks)]);
    else act(["play_hoard", picks[0]]);
  };
  draw();
  modal(dlg);
}

export function openInfo(title, html, wide = false) {
  $("#info-title").textContent = title;
  $("#info-body").innerHTML = html;
  $("#dlg-info").classList.toggle("wide", wide);
  modal($("#dlg-info"));
}

export function dailyKey(offsetDays = 0) {
  const d = new Date();
  if (offsetDays) d.setDate(d.getDate() + offsetDays);
  return `${d.getFullYear()}${String(d.getMonth() + 1).padStart(2, "0")}${String(d.getDate()).padStart(2, "0")}`;
}
export function isDailyGame(st = S) {
  const k = dailyKey();
  return !!st && (String(st.seed || "") === k || store("dailyActiveGid", null) === st.gid);
}
function recordDailyResult(st) {
  if (!st || st.phase !== "game_over" || !isDailyGame(st)) return null;
  const k = dailyKey();
  const data = store("daily", { done: {}, streak: 0, lastWin: "" });
  const won = st.winner === st.human;
  if (!data.done[k] || (won && !data.done[k].won)) {
    data.done[k] = { won, rounds: st.summary?.rounds || st.round || 0, acc: st.summary?.accuracy != null ? Math.round(st.summary.accuracy) : null };
    if (won && data.lastWin !== k) {
      data.streak = data.lastWin === dailyKey(-1) ? (data.streak || 0) + 1 : 1;
      data.lastWin = k;
    }
    save("daily", data);
  }
  return { key: k, ...data.done[k], streak: data.streak || 0 };
}

function renderDiceLuck(luck) {
  if (!Array.isArray(luck) || !luck.length || !luck.some((r) => r.expected > 0 || r.actual > 0)) return "";
  const maxAbs = Math.max(3, ...luck.map((r) => Math.abs(r.delta || 0)));
  const rows = luck.map((r) => {
    const d = Number(r.delta || 0);
    const pct = Math.min(100, Math.round((Math.abs(d) / maxAbs) * 100));
    const cls = d > 0.4 ? "hot" : d < -0.4 ? "cold" : "even";
    const sign = d > 0 ? "+" : "";
    return `<div class="luck-row">
      <span class="lr-name"><i style="background:${pc(r.p)}"></i>${esc(S.players[r.p]?.name || "")}</span>
      <span class="lr-nums">${r.actual} <small class="muted">vs ${r.expected.toFixed(1)} exp</small></span>
      <div class="lr-bar"><span class="lr-fill ${cls}" style="width:${pct}%"></span></div>
      <span class="lr-delta ${cls}">${sign}${d.toFixed(1)}</span>
    </div>`;
  }).join("");
  return `<div class="luck-box"><div class="lb-head"><span>Dice luck · actual vs. expected cards</span></div>${rows}</div>`;
}

export async function showStats() {
  if (!S) return;
  const hist = S.roll_hist;
  const total = hist.reduce((a, b) => a + b, 0);
  const ways = { 2: 1, 3: 2, 4: 3, 5: 4, 6: 5, 7: 6, 8: 5, 9: 4, 10: 3, 11: 2, 12: 1 };
  const exp = (t) => (ways[t] / 36) * total;
  const top = Math.max(1, ...hist, ...Object.keys(ways).map((t) => exp(Number(t))));
  const cols = [];
  for (let t = 2; t <= 12; t++) {
    cols.push(`<div class="col"><span class="num">${hist[t]}</span><div class="bars"><div class="bar ${t === 7 ? "seven" : ""}" style="height:${(100 * hist[t]) / top}%"></div><div class="exp" style="bottom:${(100 * exp(t)) / top}%"></div></div><span>${t}</span></div>`);
  }
  const render = (luckHtml) => openInfo("Dice", `<p class="muted">${total} rolls so far. Bars are actual counts; dashed lines are what fair dice would give on average.</p><div class="hist">${cols.join("")}</div>${luckHtml}`);
  render("");
  if (total > 0 && !S.spectator) {
    try {
      const res = await api("dice");
      if (res?.dice_luck && $("#dlg-info").open) render(renderDiceLuck(res.dice_luck));
    } catch { /* keep histogram cleanly */ }
  }
}

export function showOpeningReport(st = S) {
  if (!st) return;
  const revs = (st.reviews || []).filter((r) => r.phase === "setup_village" && !r.forced);
  const lost = revs.reduce((a, r) => a + (r.delta || 0), 0);
  const grade = lost < 0.15 ? "S" : lost < 0.45 ? "A" : lost < 0.9 ? "B" : "C";
  const gradeNote = grade === "S" ? "Grandmaster opening!" : grade === "A" ? "Strong, well-balanced draft." : grade === "B" ? "Solid start — one spot could be sharper." : "Room to grow — inspect the engine's picks below.";
  const prod = production(st.human);
  const pipsHtml = RES.map((r, i) => {
    const p = prod.pips[i] || 0;
    return `<div class="dp-col ${p === 0 ? "miss" : ""}">${resIcon(i)}<b>${p}</b><span>${r}</span></div>`;
  }).join("");
  const revHtml = revs.length
    ? `<ul class="misses">${revs.map((r, idx) => `<li><span class="vd vd-${r.verdict}">${symbol(r.verdict)} ${r.delta < 0.05 ? "best" : `−${r.delta.toFixed(2)}`}</span> Village #${idx + 1}: ${esc(plain(r.label))}${r.delta >= 0.05 ? `<br><span class="eng">engine top: ${esc(human(r.best))}</span>` : ""}</li>`).join("")}</ul>`
    : `<p class="muted">Coach reviews are still finishing or switched off.</p>`;
  openInfo("Opening Drill Report", `<div class="drill-report">
    <div class="drill-hero">
      <div class="drill-grade g-${grade}">${grade}</div>
      <div>
        <div class="dg-title">${gradeNote}</div>
        <div class="muted">Total starting income: <b>${prod.total} pips</b> (${(prod.total / 36).toFixed(2)} cards/roll) · Fame given up: <b>${lost.toFixed(2)}</b></div>
      </div>
    </div>
    <h3>Starting resource spread</h3>
    <div class="drill-pips">${pipsHtml}</div>
    <h3>Your two village picks</h3>
    ${revHtml}
    <div class="dlg-actions" style="margin-top:16px">
      <button class="btn ghost" type="button" id="drill-play">Play this game out</button>
      <button class="btn primary obvious" type="button" id="drill-next">Next board →</button>
    </div>
  </div>`, true);
}

export async function copyMatchSummary() {
  if (!S?.summary) return;
  const sm = S.summary;
  const goal = S.win_fame || 10;
  const daily = isDailyGame(S);
  const head = daily ? `🗓️ Hexfield Daily Island (${dailyKey()})` : `Hexfield · ${S.n}P${S.large ? " Grand Island" : ""}`;
  const won = S.winner === S.human;
  const lines = [
    head,
    `${won ? "🏆" : "🎲"} ${S.players[S.winner]?.name || "Winner"} won (${goal} ★) in ${sm.rounds} round${sm.rounds === 1 ? "" : "s"}`,
    sm.rows.map((r) => `${r.p === S.winner ? "👑" : "•"} ${S.players[r.p]?.name}: ${r.fame}/${goal}`).join("  "),
  ];
  if (coachEnabled() && sm.accuracy != null) lines.push(`Coach: ${Math.round(sm.accuracy)}% accuracy · ${sm.lost.toFixed(2)} fame given up`);
  if (sm.awards?.length) lines.push(`Awards: ${sm.awards.map((a) => `${AWARD_ICONS[a.id] || "★"} ${a.title} (${a.players.map((p) => S.players[p]?.name).join("/")})`).join(" · ")}`);
  if (S.seed) lines.push(`Seed: ${S.seed} · https://hex.vaari.dev`);
  const text = lines.join("\n");
  try {
    await navigator.clipboard.writeText(text);
    toast("Match summary copied", "Ready to paste in chat!", "var(--good)", 2200);
  } catch {
    toast("Couldn't copy", "Clipboard access was blocked by the browser.", "var(--muted)", 2400);
  }
}

export function showHelp() {
  const k = (keys, what) => `<span>${keys.map((x) => `<kbd>${x}</kbd>`).join(" ")}</span><span>${what}</span>`;
  const cost = (c) => c.flatMap((n, r) => Array.from({ length: n }, () => resIcon(r))).join("");
  openInfo("How to play", `<div class="help">
    <p>First to the target fame (default <b>10</b>, configurable to <b>8</b> or <b>12</b>) on their own turn wins. Villages are worth 1, towns 2, Great Trail (5+ trails), Great Patrol (3+ rangers), and optional <b>Harbormaster</b> (3+ dock points) 2 each, and hidden landmarks 1.</p>
    <p><button class="btn primary" type="button" id="help-learn">Start 2-minute guided first game</button></p>
    <p>Each roll pays every village next to a hex with that number 1 card (a town 2), unless the bandit sits on it. On a 7 everyone holding more than the discard limit (default 7, or Safe Hands &gt;9 / Off) discards half, then the bandit moves and steals a card (optional <b>Friendly Bandit</b> protects players at ≤2 fame). You can play one venture per turn, never on the turn you bought it — rangers may be played before rolling.</p>
    <h3>Build costs</h3>
    <div class="help-costs">
      <span>Trail</span><span>${cost(COSTS.trail)}</span><span>Village <span class="muted">1 fame</span></span><span>${cost(COSTS.settle)}</span>
      <span>Town <span class="muted">2 fame, pays double</span></span><span>${cost(COSTS.town)}</span><span>Venture</span><span>${cost(COSTS.venture)}</span>
    </div>
    <p>Trade 4 of a kind with the bank for any card — 3 with a 3:1 dock, 2 of that resource with a 2:1 dock — or offer cards to the other players. A player who says no may name a price, and you can answer any offer with a <b>counter-offer</b> of your own.</p>
    <p>With <b>5 or 6 players</b> the board is larger, and after every turn the other players may build (no trading, no ventures) in a special building phase: build, or pass.</p>
    <p>Every game is <b>saved as you play</b> (and works offline in your browser). Try today's <b>Daily Island</b> or the <b>Opening Drill</b> in Set the Table, or switch to <b>Kid Mode</b> / <b>Kid Profile</b> with optional <b>Helpful Owl</b> tips and read-aloud voice in <b>Preferences</b> (<kbd>⇧P</kbd>).</p>
    <p>You only see your own cards, exactly like at a real table. Opponents show card <i>counts</i>; the bots get the same information and track your hand from public events.</p>
    <p>The <b>coach</b> rates every decision by the fame it gives up against the engine's best line (1.00 is about one village): ✓ best &lt; 0.05 ≤ ✓ good &lt; 0.2 ≤ ?! inaccuracy &lt; 0.5 ≤ ? mistake &lt; 1.0 ≤ ?? blunder.</p>
    <details class="help-keys"><summary>Keyboard shortcuts</summary>
    <p class="muted">Every button with a key shows it in a small badge. A key means one thing on each screen.</p>
    <h3>Your turn</h3>
    <div class="help-grid">
      ${k(["R"], "Roll the dice")}${k(["1", "2", "3"], "Build a trail / village / town: then type the letter on the spot")}
      ${k(["D"], "Buy a venture")}${k(["4", "5", "6", "7"], "Play Ranger / Pathfinder / Hoard / Windfall")}
      ${k(["T"], "Trade with the bank, docks or players")}${k(["E"], "End your turn")}
      ${k(["Space"], "The obvious move, everywhere: the green-ringed choice. The board starts raw: when it is a spot to pick, the first Space shows each spot's letters and pips and rings the best one, and a second Space builds there. Otherwise the roll, or End turn once nothing else is left; in a dialog the recommended answer (the coach's verdict on an offer, the suggested discard, the trade that unlocks your best build, the richest player to rob). Keep pressing to follow a multi-step recommendation")}
      ${k(["A", "S", "F", "…"], "Pick a board spot (setup, build modes, bandit) once Space has shown the letters. Spots are ranked: A is always the best, then S, F, G… down the home row; weaker spots get two letters")}
      ${k(["⌫"], "Take back a typed letter")}${k(["1", "2", "3"], "Choose who to rob (when asked)")}
      ${k(["⇧D"], "Reopen the discard dialog")}${k(["⇧Y"], "Reopen a bot's trade offer")}${k(["Esc"], "Cancel: typed letters, then build mode, coach panel, study rail, or full screen")}
    </div>
    <h3>Coach and game</h3>
    <p class="muted">Use <b>Coach</b> or <b>Log</b> in the top bar on desktop to open or close the Deep Study rail; hints and replays open it automatically.</p>
    <div class="help-grid">
      ${k(["H"], "Hint: the engine's top options")}${k(["⇧1–⇧5"], "Play hint option 1–5")}${k(["⇧V"], "Evaluate every player")}${k(["⇧A"], "All your moves, rated")}
      ${k(["U"], "Undo your last decision, on every screen and in every dialog (the dice stay the same)")}${k(["⇧P"], "Preferences (piece color, explorer emblem, coaching & table comfort)")}${k(["⇧S"], "Dice statistics")}${k(["⇧N"], "New game")}${k(["⇧G"], "Saved games, replays, progress")}${k(["?"], "This help")}
      ${k(["⇧C"], "Colour-blind marks: a safer palette and seat numbers on the pieces")}${k(["⇧M"], "No bot offers: bots stop asking you to trade (you can still offer to them)")}${k(["Tab", "↵"], "Every board spot is a button: Tab to it, Enter to build")}
      ${k(["⇧R"], "Turn move reviews on/off")}${k(["⇧B"], "Show/hide bot reasoning")}${k(["⇧F"], "Bot speed")}${k(["⇧O"], "Auto-roll on/off")}
      ${k(["⇧K"], "Switch coaching on/off")}${k(["⇧X"], "Kid Mode — simple, friendly tabletop (coach off)")}
      ${k(["⇧Z"], "Full screen tabletop on desktop")}${k(["+", "-", "0"], "Zoom the board in, out, or reset (mouse wheel and drag to pan when zoomed)")}
    </div>
    <h3>In a replay</h3>
    <div class="help-grid">
      ${k(["←", "→"], "One move back / forward")}${k(["[", "]"], "Your previous / next decision")}${k(["Home", "End"], "Start / end of the game")}
      ${k(["Space"], "Play or pause")}${k(["Esc"], "Leave the replay")}
    </div>
    <h3>In dialogs</h3>
    <div class="help-grid">
      ${k(["1", "…", "5"], "Timber, clay, wool, grain, stone: add one (discard, offer you give, Windfall, Hoard)")}
      ${k(["⇧1", "…", "⇧5"], "Discard: remove one · Offer: add one to what you want")}${k(["⌥1", "…"], "Offer: take one back (⌥⇧ for the want side)")}
      ${k(["A", "…", "Z"], "Trade: the bank or dock trade with that letter")}${k(["J", "…", "N"], "Trade: accept a player's or bot's answer")}
      ${k(["Y", "N"], "An offer to you: accept, decline (Space follows the coach)")}${k(["C"], "An offer to you: make a counter-offer")}${k(["S"], "Discard: suggest")}${k(["↵"], "Confirm (discard, play, send offer, start game)")}${k(["⌫"], "Clear the offer")}${k(["Esc"], "Close")}
    </div>
    </details>
  </div>`);
}

const AWARD_ICONS = { builder: "🏗️", trader: "🤝", producer: "🎲", bandit: "🏴‍☠️" };

function renderFameChart(history, goal) {
  if (!Array.isArray(history) || history.length < 2) return "";
  const n = S.n;
  const W = 520, H = 132, padL = 26, padR = 12, padT = 12, padB = 20;
  const iw = W - padL - padR, ih = H - padT - padB;
  const maxY = Math.max(goal, ...history.flat());
  const xAt = (i) => padL + (i / (history.length - 1)) * iw;
  const yAt = (v) => padT + ih - (v / maxY) * ih;
  const grid = [0, Math.round(maxY / 2), goal].map((v) => {
    const y = yAt(v).toFixed(1);
    return `<line x1="${padL}" y1="${y}" x2="${W - padR}" y2="${y}" class="${v === goal ? "fc-goal" : "fc-grid"}"/><text x="${padL - 5}" y="${Number(y) + 3.5}" class="fc-lbl">${v}</text>`;
  }).join("");
  const lines = Array.from({ length: n }, (_, p) => {
    const pts = history.map((row, i) => `${xAt(i).toFixed(1)},${yAt(row[p] ?? 0).toFixed(1)}`).join(" ");
    const last = history[history.length - 1][p] ?? 0;
    return `<polyline points="${pts}" fill="none" stroke="${pc(p)}" stroke-width="${p === S.winner ? 2.8 : 2}" stroke-linecap="round" stroke-linejoin="round" opacity="${p === S.winner || p === S.human ? 1 : 0.78}"/><circle cx="${xAt(history.length - 1).toFixed(1)}" cy="${yAt(last).toFixed(1)}" r="${p === S.winner ? 4 : 3}" fill="${pc(p)}"/>`;
  }).join("");
  const legend = S.players.map((pl, p) => `<span class="fc-leg"><i style="background:${pc(p)}"></i>${esc(pl.name)}</span>`).join("");
  return `<div class="fame-chart"><div class="fc-head"><span>Fame over rounds</span><span class="fc-legs">${legend}</span></div><svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Fame over rounds">${grid}${lines}</svg></div>`;
}

function renderAwards(awards) {
  if (!Array.isArray(awards) || !awards.length) return "";
  return `<div class="over-awards">${awards.map((a) => {
    const who = (a.players || []).map((p) => `<span style="color:${pc(p)};font-weight:700">${esc(S.players[p]?.name || "")}</span>`).join(", ");
    return `<div class="oa-pill"><span class="oa-ico" aria-hidden="true">${AWARD_ICONS[a.id] || "★"}</span><div><div class="oa-title">${esc(a.title)}</div><div class="oa-who">${who} <span class="muted">(${a.value} ${esc(a.unit)})</span></div></div></div>`;
  }).join("")}</div>`;
}

export function showGameOver() {
  const sm = S.summary;
  if (!sm) return;
  const kid = !!prefs.minimal;
  $("#over-watch").hidden = kid || S.own === false; // a game you were invited to is saved by its host
  const rematchBtn = $("#over-rematch");
  if (rematchBtn) rematchBtn.hidden = S.mode === "solo" || S.own === false || (S.mode === "online" && S.host_seat !== S.human) || offline.active || !!S.spectator;
  $("#over-new").firstChild.nodeValue = kid ? "Play again!" : "New game";
  const won = S.winner === S.human;
  const goal = S.win_fame || 10;
  const newlyUnlocked = recordGameTrophies(S);
  const dailyRes = recordDailyResult(S);
  const myEmblem = won && prefs.emblem ? `${prefs.emblem} ` : "";
  $("#over-title").innerHTML = `<div class="over-banner ${won ? "win" : ""}">${dailyRes ? `<span class="daily-pill">🗓️ Daily Island ${dailyRes.streak ? `· ${dailyRes.streak} day streak` : ""}</span>` : ""}${won ? (kid ? `🏆 ${myEmblem}You win! ${goal} ★` : `♛ ${myEmblem}You win!`) : `${esc(S.players[S.winner].name)} wins${kid ? "!" : ""}`}</div>`;
  $("#toasts").replaceChildren(); // news of the last moves would sit on the result
  const unlockHtml = newlyUnlocked.length
    ? `<div class="trophy-unlock"><span class="tu-lbl">★ New sticker${newlyUnlocked.length > 1 ? "s" : ""} unlocked!</span><div class="tu-list">${newlyUnlocked.map((t) => `<span class="tu-chip"><span>${t.ico}</span><b>${esc(t.name)}</b></span>`).join("")}</div></div>`
    : "";
  const chartHtml = renderFameChart(sm.fame_history, goal);
  const awardsHtml = renderAwards(sm.awards);
  const luckHtml = renderDiceLuck(sm.dice_luck);
  if (kid) {
    const myRow = sm.rows.find((r) => r.p === S.human);
    const sorted = [...sm.rows].sort((a, b) => b.fame - a.fame);
    const cheer = won
      ? "Amazing job! You built the greatest island!"
      : `Great game! You earned ${myRow?.fame ?? 0} ★ — want to play again?`;
    const list = sorted.map((r) => {
      const stars = Array.from({ length: goal }, (_, k) => `<i class="${k < r.fame ? "on" : ""}">★</i>`).join("");
      const awards = [r.longest ? "Great Trail" : "", r.patrol ? "Great Patrol" : "", r.harbormaster ? "⚓ Harbormaster" : ""].filter(Boolean)
        .map((a) => `<span class="badge">${a}</span>`).join("");
      return `<div class="kid-row ${r.p === S.winner ? "winner" : ""} ${r.p === S.human ? "me" : ""}" style="--pc:${pc(r.p)}">
        <span class="dot"></span>
        <div class="kr-main">
          <div class="kr-top"><b>${esc(S.players[r.p].name)}</b>${awards}</div>
          <div class="kr-stars" aria-label="${r.fame} of ${goal} stars">${stars}</div>
        </div>
        <span class="kr-score">${r.fame} <small>★</small></span>
      </div>`;
    }).join("");
    $("#over-body").innerHTML = `${unlockHtml}<p class="kid-cheer">${cheer}</p><div class="kid-over">${list}</div>${awardsHtml}${chartHtml}`;
    modal($("#dlg-over"));
    return;
  }
  // where every point came from
  const pts = (fame, note) => (fame ? `${fame}${note ? `<small class="muted"> ${note}</small>` : ""}` : `<span class="muted">–</span>`);
  const hmCol = !!S.harbormaster_on;
  const rows = sm.rows.map((r) => `<tr><td><span style="color:${pc(r.p)};font-weight:700">${esc(S.players[r.p].name)}</span></td>
    <td class="num">${pts(r.villages, "")}</td><td class="num">${pts(2 * r.towns, r.towns ? `(${r.towns})` : "")}</td>
    <td class="num">${pts(r.longest ? 2 : 0)}</td><td class="num">${pts(r.patrol ? 2 : 0)}</td>${hmCol ? `<td class="num">${pts(r.harbormaster ? 2 : 0)}</td>` : ""}<td class="num">${pts(r.landmarks)}</td>
    <td class="num"><b>${r.fame}</b></td></tr>`).join("");
  let rev = "";
  if (coachEnabled() && sm.accuracy !== null) {
    const canPractice = S.own !== false && sm.worst.length > 0 && Number.isInteger(sm.worst[0].at);
    rev = `<h3 style="margin-top:18px">Your decisions</h3>
      <div class="vcounts">${Object.entries(sm.counts).map(([k, n]) => `<span class="vd vd-${k}">${symbol(k)} ${k} ${n}</span>`).join("")}</div>
      <p>Accuracy <b>${Math.round(sm.accuracy)}%</b> · <span class="term" title="${FAME_LOST}">fame given up</span> <b>${sm.lost.toFixed(2)}</b> · ${sm.rounds} round${sm.rounds === 1 ? "" : "s"} · <button class="btn ghost" id="over-all" data-key="A" style="padding:2px 8px">every move…</button>${canPractice ? ` <button class="btn ghost miss-practice" data-branch-at="${sm.worst[0].at}" title="Play on from right before your biggest miss with the same board and dice">Practice biggest miss</button>` : ""}</p>
      <p class="fame-note muted">${ACCURACY_NOTE}</p>
      ${sm.worst.length ? `<h3>Biggest misses</h3><ul class="misses">${sm.worst.map((w) => `<li><span class="vd vd-${w.verdict}">−${w.delta.toFixed(2)}</span> ${w.turn ? `turn ${w.turn}` : "setup"}: ${esc(plain(w.label))}${S.own !== false && Number.isInteger(w.at) ? ` <button class="btn ghost miss-practice" data-branch-at="${w.at}">Retry here</button>` : ""}<br><span class="eng">better: ${esc(human(w.best))}</span></li>`).join("")}</ul>` : ""}`;
  }
  $("#over-body").innerHTML = `${unlockHtml}<div class="table-x"><table class="info-table fame-table"><thead><tr><th>Player</th><th title="1 fame each">Villages</th><th title="2 fame each (count)">Towns</th><th title="2 fame">Great Trail</th><th title="2 fame">Great Patrol</th>${hmCol ? `<th title="2 fame (3+ dock points)">Harbormaster</th>` : ""}<th title="1 fame each">Landmarks</th><th>Total</th></tr></thead><tbody>${rows}</tbody></table></div>${awardsHtml}${chartHtml}${luckHtml}${rev}`;
  modal($("#dlg-over"));
}

function ensureKidNewGameValid() {
  if (!prefs.kidProfile) return;
  const f = $("#form-new");
  if (!f) return;
  const mode = f.elements.mode?.value;
  const level = f.elements.level?.value;
  const fb = f.elements.friendly_bandit?.value;
  if (mode === "online" || level === "hard" || fb !== "true") {
    applyPreset("kid-adventure");
  }
}

export function openNewGame(cancellable = true) {
  if (!offline.active && G.me?.accounts && !G.me.host) return openAccount(); // sign in, or wait for the admin's approval
  const dlg = $("#dlg-new");
  if (dlg.open) return;
  $("#new-cancel").hidden = !cancellable || !S;
  const last = store("newgame", null);
  const f = $("#form-new");
  for (const [k, v] of Object.entries(last || {})) {
    if (k === "name") f.elements.name.value = v;
    else if (k === "names") f.dataset.names = JSON.stringify(v);
    else if (k === "seatKids") f.dataset.seatKids = JSON.stringify(v);
    else { const radio = f.querySelector(`[name="${k}"][value="${v}"]`); if (radio) radio.checked = true; }
  }
  const onlineRadio = f.querySelector('[name="mode"][value="online"]');
  if (onlineRadio) {
    onlineRadio.disabled = offline.active;
    onlineRadio.closest("label").title = offline.active
      ? "Online multiplayer requires a server connection"
      : "Each player uses their own device";
    if (offline.active && onlineRadio.checked) {
      f.querySelector('[name="mode"][value="solo"]').checked = true;
    }
  }
  const expVal = prefs.kidProfile || prefs.minimal ? "minimal" : prefs.coach ? "full" : "nocoach";
  const expRadio = f.querySelector(`[name="experience"][value="${expVal}"]`);
  if (expRadio) expRadio.checked = true;
  ensureKidNewGameValid();
  // an account plays under its own name (the server holds it to that)
  const account = offline.active ? null : G.me?.user?.name;
  if (account) f.elements.name.value = account;
  f.elements.name.readOnly = !!account;
  f.elements.name.tabIndex = account ? -1 : 0; // nothing to type: Tab skips it
  f.elements.name.title = account ? "Your account's name" : "";
  f.dataset.bots = last ? "chosen" : "";
  syncNewGame();
  f.elements.seed.value = "";
  dlg.returnValue = "";
  modal(dlg);
}

// keep the form consistent: 3 to 6 players in all, seats that exist, names for everyone
export function syncNewGame(e) {
  const f = $("#form-new");
  const mode = f.elements.mode.value;
  const solo = mode === "solo";
  const humans = solo ? 1 : Number(f.elements.humans.value);
  // a bot count you picked is kept; until then, changing who plays keeps the table at four
  const changed = e?.target?.name;
  if (changed === "opponents") f.dataset.bots = "chosen";
  // (going between alone and with friends changes the table too much for it to carry over)
  if (changed === "mode" && (f.dataset.mode === "solo") !== solo) delete f.dataset.bots;
  f.dataset.mode = mode;
  const kidProf = !!prefs.kidProfile;
  const kidPanel = $("#kid-new-panel");
  if (kidPanel) kidPanel.hidden = !kidProf;
  const newTitle = $("#new-title");
  if (newTitle) newTitle.textContent = kidProf ? "Let's Play!" : "Set the Table";
  const startBtn = $("#new-start-btn");
  if (startBtn) startBtn.textContent = kidProf ? "Let's Play! →" : "Start game →";
  $("#new-intro").textContent = kidProf
    ? "Pick an island adventure and tap Let's Play!"
    : solo
      ? (offline.active
        ? "Playing offline in your browser — games save on this device. Bots search several moves ahead and track every card you play."
        : "You against machine opponents that search several moves ahead and track every card you play.")
      : mode === "hotseat"
        ? (offline.active
          ? "Friends around one screen (offline on this device). Bots can fill the other seats."
          : "Friends around one screen. Bots can fill the other seats.")
        : "Friends on their own devices. Bots can fill the other seats.";
  $("#new-multi").hidden = solo;
  $("#new-seat").hidden = !solo;
  $("#new-name-field").hidden = mode === "hotseat";
  const timerBox = $("#new-timer");
  if (timerBox) timerBox.hidden = mode !== "online";
  const lvlNote = $("#new-level-note");
  if (lvlNote) {
    const lv = f.elements.level?.value || "hard";
    lvlNote.textContent = lv === "easy"
      ? "Easy plays relaxed moves — ideal for learning and kids."
      : lv === "medium"
        ? "Medium plays solid fundamentals without punishing every slip."
        : "Hard searches 4 moves deep and never slips on purpose.";
  }
  for (const lab of $$("#form-new .opp")) {
    const n = Number(lab.querySelector("input").value) + humans;
    lab.hidden = n < 3 || n > 6;
  }
  const auto = (changed === "mode" || changed === "humans") && f.dataset.bots !== "chosen";
  if (auto || f.querySelector('[name="opponents"]:checked').closest("label").hidden) {
    const ok = $$("#form-new .opp").filter((l) => !l.hidden).map((l) => l.querySelector("input"));
    (ok.find((i) => Number(i.value) + humans === 4) || ok[0]).checked = true;
  }
  const total = humans + Number(f.elements.opponents.value);
  for (let k = 4; k <= 6; k++) f.querySelector(`.seat${k}`).hidden = total < k;
  if (Number(f.elements.seat.value) > total) f.querySelector('[name="seat"][value=""]').checked = true;
  const large = total >= 5;
  $("#new-size-note").textContent = large
    ? `${total} players: the large board (30 hexes), and after every turn the others may build in a special building phase.` : "";
  $("#new-layout").hidden = large;
  if (mode === "hotseat") {
    const saved = JSON.parse(f.dataset.names || "[]");
    const savedKids = JSON.parse(f.dataset.seatKids || "[]");
    const box = $("#new-names");
    const have = $$("input[type=text], input:not([type])", box).map((i) => i.value);
    const haveKids = $$("input[type=checkbox]", box).map((i) => i.checked);
    const first = G.me?.user?.name; // the account holder sits first
    box.innerHTML = Array.from({ length: humans }, (_, i) => {
      const kidOn = haveKids[i] ?? savedKids[i] ?? false;
      const nameInput = i === 0 && first
        ? `<input name="pname${i}" maxlength="14" value="${esc(first)}" readonly tabindex="-1" title="Your account's name">`
        : `<input name="pname${i}" maxlength="14" value="${esc(have[i] ?? saved[i] ?? `Player ${i + 1}`)}" required>`;
      return `<div class="seat-row"><label class="field">Player ${i + 1}${nameInput}</label><label class="kid-seat-toggle" title="Automatically switch to Kid Mode on ${esc(have[i] ?? saved[i] ?? `Player ${i + 1}`)}'s turn"><input type="checkbox" name="pkid${i}" ${kidOn ? "checked" : ""}><span>★ Kid</span></label></div>`;
    }).join("");
  } else {
    $("#new-names").replaceChildren();
  }
  $("#new-multi-note").textContent = mode === "hotseat" ? "One screen for everyone: a privacy screen hides the board between players, and ★ Kid switches automatically for child seats."
    : mode !== "online" ? ""
    : G.me?.accounts ? "You get a link to send the others. They sign in with a passkey to take their seat."
    : onThisComputer() && !G.me?.lan ? "You get a link to send the others. They need to reach this computer: start the server with --lan on a shared network."
    : "You get a link to send the others.";
  // Keep preset cards synced with current form choices
  const dailyDone = store("daily", { done: {} })?.done?.[dailyKey()];
  const dm = $("#daily-meta");
  if (dm) dm.textContent = dailyDone?.won ? `✓ Won in ${dailyDone.rounds}r` : `Seed ${dailyKey()} · Balanced`;
  const cur = {
    mode,
    opp: f.elements.opponents.value,
    level: f.elements.level.value,
    dice: f.elements.dice.value,
    layout: f.elements.layout.value,
    win: f.elements.win_fame?.value || "10",
    fb: f.elements.friendly_bandit?.value || "false",
    dl: f.elements.discard_limit?.value || "7",
    hm: f.elements.harbormaster?.value || "false",
    ts: f.elements.turn_seconds?.value || "0",
    seed: (f.elements.seed?.value || "").trim(),
    exp: f.elements.experience?.value || "full",
  };
  const rulesPill = $("#new-rules-pill");
  if (rulesPill) {
    const parts = [
      cur.dice === "balanced" ? "Balanced Dice" : "Random Dice",
      `${cur.win} ★`,
      cur.fb === "true" ? "Friendly Bandit" : "Classic Bandit",
    ];
    if (cur.dl === "9") parts.push("Safe Hands");
    else if (cur.dl === "0") parts.push("No 7-Discard");
    if (cur.hm === "true") parts.push("⚓ Harbormaster");
    if (!large && cur.layout === "beginner") parts.push("Beginner Board");
    if (mode === "online" && Number(cur.ts) > 0) parts.push(`${cur.ts}s Clock`);
    rulesPill.textContent = parts.join(" · ");
  }
  for (const b of $$("#new-presets .preset, #kid-presets .preset")) {
    const p = b.dataset.preset;
    const match = (p === "classic" && !cur.seed && cur.mode === "solo" && cur.opp === "3" && cur.level === "hard" && cur.dice === "random" && cur.layout === "random" && cur.win === "10" && cur.fb === "false" && cur.dl === "7" && cur.hm === "false" && cur.exp !== "minimal")
      || (p === "practice" && !cur.seed && cur.mode === "solo" && cur.opp === "3" && cur.level === "medium" && cur.dice === "balanced" && cur.layout === "random" && cur.win === "10" && cur.fb === "false" && cur.dl === "7" && cur.hm === "false" && cur.exp !== "minimal")
      || (p === "grand" && !cur.seed && cur.mode === "solo" && cur.opp === "5" && cur.level === "hard" && cur.dice === "random" && cur.win === "10" && cur.fb === "false" && cur.dl === "7" && cur.hm === "false" && cur.exp !== "minimal")
      || (p === "daily" && cur.seed === dailyKey() && cur.mode === "solo" && cur.opp === "3" && cur.level === "hard" && cur.dice === "balanced")
      || (p === "kid" && !cur.seed && cur.mode === "solo" && cur.opp === "3" && cur.level === "easy" && cur.dice === "balanced" && cur.layout === "beginner" && cur.fb === "true" && cur.dl === "9" && cur.hm === "false" && cur.exp === "minimal")
      || (p === "kid-quick" && cur.mode === "solo" && cur.level === "easy" && cur.win === "8" && cur.fb === "true" && cur.exp === "minimal")
      || (p === "kid-adventure" && cur.mode === "solo" && cur.level === "easy" && cur.win === "10" && cur.fb === "true" && cur.exp === "minimal")
      || (p === "kid-smart" && cur.mode === "solo" && cur.level === "medium" && cur.fb === "true" && cur.exp === "minimal")
      || (p === "kid-family" && cur.mode === "hotseat" && cur.fb === "true" && cur.exp === "minimal");
    b.classList.toggle("on", match);
    b.setAttribute("aria-pressed", String(match));
  }
}

const COLOR_NAMES = ["Coral", "Azure", "Amber Gold", "Orchid", "Mint", "Rose"];
const EMBLEM_NAMES = { "": "Initial", "🦊": "Fox", "🦁": "Lion", "🐢": "Turtle", "🦉": "Owl", "🐘": "Elephant", "🐬": "Dolphin", "🚀": "Rocket", "👑": "Crown" };

function applyLiveLook() {
  setPlayerLook(S && !S.spectator ? S.human : -1, prefs.color, prefs.emblem);
  if (S) {
    render();
    refreshPieceColors();
  }
}

export function renderPrefs() {
  const dlg = $("#dlg-prefs");
  if (!dlg) return;
  const colorName = prefs.color >= 0 && prefs.color < COLOR_NAMES.length ? COLOR_NAMES[prefs.color] : "Auto";
  const cnEl = $("#pref-color-name");
  if (cnEl) cnEl.textContent = colorName;
  const colors = $("#pref-colors");
  if (colors) {
    if (!colors.children.length) {
      colors.innerHTML = `<button type="button" class="sw-item" role="radio" data-color="-1" title="Auto (match seat color)"><span class="sw-dot">✦</span><span>Auto</span></button>`
        + COLOR_NAMES.map((nm, i) => `<button type="button" class="sw-item" role="radio" data-color="${i}" title="${nm}"><span class="sw-dot" style="--sw:var(--p${i})"></span><span>${nm.split(" ")[0]}</span></button>`).join("");
    }
    for (const b of colors.children) {
      const on = Number(b.dataset.color) === (prefs.color < 0 ? -1 : prefs.color);
      b.classList.toggle("on", on);
      b.setAttribute("aria-checked", String(on));
    }
  }

  const embName = EMBLEM_NAMES[prefs.emblem || ""] || "Emblem";
  const enEl = $("#pref-emblem-name");
  if (enEl) enEl.textContent = embName;
  const previewName = (S && !S.spectator && S.players?.[S.human]?.name) || G.me?.user?.name || $("#form-new")?.elements?.name?.value || "You";
  const initial = playerInitial(previewName, 0);
  const embs = $("#pref-emblems");
  if (embs) {
    if (!embs.children.length) {
      embs.innerHTML = EMBLEMS.map((em) => `<button type="button" class="em-tile" role="radio" data-emblem="${esc(em)}" title="${esc(EMBLEM_NAMES[em] || em)}"><span>${em || esc(initial)}</span><small>${esc(EMBLEM_NAMES[em] || "")}</small></button>`).join("");
    }
    const initTile = embs.querySelector('[data-emblem=""] span');
    if (initTile && initTile.textContent !== initial) initTile.textContent = initial;
    for (const b of embs.children) {
      const on = (prefs.emblem || "") === b.dataset.emblem;
      b.classList.toggle("on", on);
      b.setAttribute("aria-checked", String(on));
    }
  }

  const ring = $("#pv-ring");
  if (ring) {
    const colorVar = prefs.color >= 0 && prefs.color <= 5 ? `var(--p${prefs.color})` : S && !S.spectator ? pc(S.human) : "var(--p0)";
    ring.style.setProperty("--pc", colorVar);
  }
  const glyph = $("#pv-glyph");
  if (glyph) glyph.textContent = prefs.emblem || initial;
  const pvName = $("#pv-name");
  if (pvName) pvName.textContent = previewName;

  const expVal = prefs.minimal ? "minimal" : prefs.coach ? "full" : "nocoach";
  for (const card of $$("#pref-exp-cards [data-pref-exp]")) {
    const on = card.dataset.prefExp === expVal;
    card.classList.toggle("on", on);
    card.setAttribute("aria-checked", String(on));
  }
  const kidOpts = $("#pref-kid-opts");
  if (kidOpts) kidOpts.hidden = !prefs.minimal;
  const kpEl = $("#pref-kid-profile");
  if (kpEl) kpEl.checked = !!prefs.kidProfile;
  const kcEl = $("#pref-kid-coach");
  if (kcEl) kcEl.checked = !!prefs.kidCoach;

  const sEl = $("#pref-sound");
  if (sEl) sEl.checked = !!prefs.sound;
  const hasSpeech = "speechSynthesis" in window;
  const vRow = $("#pref-voice-row");
  if (vRow) vRow.hidden = !hasSpeech;
  const vEl = $("#pref-voice");
  if (vEl) vEl.checked = !!prefs.voice;
  const vStudio = $("#pref-voice-studio");
  if (vStudio) vStudio.hidden = !hasSpeech || !prefs.voice;
  const vsBox = $("#pref-voice-styles");
  if (vsBox && hasSpeech) {
    if (!vsBox.children.length) {
      vsBox.innerHTML = VOICE_STYLES.map((st) => `<button type="button" class="vs-pill" role="radio" data-voice-style="${st.id}">${st.icon} ${esc(st.name)}</button>`).join("");
    }
    for (const b of vsBox.children) {
      const on = b.dataset.voiceStyle === (prefs.voiceStyle || "cheerful");
      b.classList.toggle("on", on);
      b.setAttribute("aria-checked", String(on));
    }
  }
  const vSel = $("#pref-voice-name");
  if (vSel && hasSpeech) {
    const voices = listVoices();
    const opts = `<option value="">Auto (best voice)</option>` + voices.map((v) => `<option value="${esc(v.name)}">${esc(v.name)}${v.lang ? ` (${esc(v.lang)})` : ""}</option>`).join("");
    if (vSel.dataset.opts !== opts) {
      vSel.dataset.opts = opts;
      vSel.innerHTML = opts;
    }
    vSel.value = voices.some((v) => v.name === prefs.voiceName) ? prefs.voiceName : "";
  }
  for (const b of $$("#pref-speed [data-pref-speed]")) {
    const on = b.dataset.prefSpeed === prefs.speed;
    b.classList.toggle("on", on);
    b.setAttribute("aria-checked", String(on));
  }
  const arEl = $("#pref-autoroll");
  if (arEl) arEl.checked = !!prefs.autoroll;
  const mEl = $("#pref-mute");
  if (mEl) mEl.checked = !!prefs.mute;
  const nRow = $("#pref-notify-row");
  if (nRow) nRow.hidden = !("Notification" in window);
  const nEl = $("#pref-notify");
  if (nEl) nEl.checked = !!prefs.notify && "Notification" in window && Notification.permission === "granted";
  const mkEl = $("#pref-marks");
  if (mkEl) mkEl.checked = !!prefs.marks;
  const saveNote = $("#prefs-save-note");
  if (saveNote) {
    saveNote.textContent = !offline.active && G.me?.user
      ? `✓ Saved automatically to ${G.me.user.name}'s account & this device`
      : "✓ Settings save automatically on this device";
  }
}

let prefsWired = false;
function wirePrefs() {
  if (prefsWired) return;
  prefsWired = true;
  onVoicesReady(() => { if ($("#dlg-prefs")?.open) renderPrefs(); });
  $("#pref-colors")?.addEventListener("click", (e) => {
    const b = e.target.closest("[data-color]");
    if (!b) return;
    savePref("color", Number(b.dataset.color));
    applyLiveLook();
    renderPrefs();
  });
  $("#pref-emblems")?.addEventListener("click", (e) => {
    const b = e.target.closest("[data-emblem]");
    if (!b) return;
    savePref("emblem", b.dataset.emblem);
    applyLiveLook();
    renderPrefs();
  });
  $("#dlg-prefs")?.addEventListener("close", () => flushPrefsSync());
  $("#pref-exp-cards")?.addEventListener("click", (e) => {
    const b = e.target.closest("[data-pref-exp]");
    if (!b) return;
    const exp = b.dataset.prefExp;
    if (exp === "minimal") {
      savePref("minimal", true);
    } else {
      savePref("kidProfile", false);
      savePref("minimal", false);
      savePref("coach", exp === "full");
    }
    syncExperienceUI(true, { syncReview: exp === "full" });
    const nr = $(`#form-new [name="experience"][value="${exp}"]`);
    if (nr) { nr.checked = true; }
    syncNewGame();
    renderPrefs();
  });
  $("#pref-kid-profile")?.addEventListener("change", (e) => {
    const isKid = e.target.checked;
    savePref("kidProfile", isKid);
    if (isKid) savePref("minimal", true);
    syncExperienceUI(true);
    if (isKid) ensureKidNewGameValid();
    syncNewGame();
    renderPrefs();
  });
  $("#pref-kid-coach")?.addEventListener("change", (e) => {
    savePref("kidCoach", e.target.checked);
    syncExperienceUI(false);
    if (S) render();
    renderPrefs();
  });
  $("#pref-sound")?.addEventListener("change", (e) => {
    savePref("sound", e.target.checked);
    syncSoundBtn();
    if (prefs.sound) unlockAudio().then((ok) => { if (ok) playSound("tick"); });
  });
  $("#pref-voice")?.addEventListener("change", (e) => {
    savePref("voice", e.target.checked);
    if (!prefs.voice) stopSpeech();
    else previewVoice();
    renderPrefs();
    if (S) render();
  });
  $("#pref-voice-styles")?.addEventListener("click", (e) => {
    const b = e.target.closest("[data-voice-style]");
    if (!b) return;
    savePref("voiceStyle", b.dataset.voiceStyle);
    renderPrefs();
    previewVoice(prefs.voiceStyle, prefs.voiceName);
  });
  $("#pref-voice-name")?.addEventListener("change", (e) => {
    savePref("voiceName", e.target.value);
    previewVoice(prefs.voiceStyle, prefs.voiceName);
  });
  $("#pref-voice-test")?.addEventListener("click", () => {
    previewVoice(prefs.voiceStyle, prefs.voiceName);
  });
  $("#pref-speed")?.addEventListener("click", (e) => {
    const b = e.target.closest("[data-pref-speed]");
    if (!b) return;
    savePref("speed", b.dataset.prefSpeed);
    syncSpeedUI();
    renderPrefs();
  });
  $("#pref-autoroll")?.addEventListener("change", (e) => {
    savePref("autoroll", e.target.checked);
    maybeAutoRoll();
  });
  $("#pref-mute")?.addEventListener("change", async (e) => {
    savePref("mute", e.target.checked);
    if (!S || session.replay || S.spectator) return;
    try { apply(await api("settings", { mute_offers: prefs.mute })); } catch (err) { toast(err.message, "", "var(--worst)"); }
    pump();
  });
  $("#pref-notify")?.addEventListener("change", async () => {
    await toggleNotify();
    renderPrefs();
  });
  $("#pref-marks")?.addEventListener("change", (e) => {
    savePref("marks", e.target.checked);
    document.body.classList.toggle("marks", prefs.marks);
  });
}

export function openPrefs() {
  const dlg = $("#dlg-prefs");
  if (!dlg) return;
  wirePrefs();
  renderPrefs();
  if (!dlg.open) modal(dlg);
}

export function applyPreset(name) {
  const f = $("#form-new");
  const sets = {
    classic: { mode: "solo", opponents: "3", level: "hard", dice: "random", layout: "random", win_fame: "10", friendly_bandit: "false", discard_limit: "7", harbormaster: "false" },
    practice: { mode: "solo", opponents: "3", level: "medium", dice: "balanced", layout: "random", win_fame: "10", friendly_bandit: "false", discard_limit: "7", harbormaster: "false" },
    grand: { mode: "solo", opponents: "5", level: "hard", dice: "random", win_fame: "10", friendly_bandit: "false", discard_limit: "7", harbormaster: "false" },
    daily: { mode: "solo", opponents: "3", level: "hard", dice: "balanced", layout: "random", win_fame: "10", friendly_bandit: "false", discard_limit: "7", harbormaster: "false" },
    kid: { mode: "solo", opponents: "3", level: "easy", dice: "balanced", layout: "beginner", win_fame: "10", friendly_bandit: "true", discard_limit: "9", harbormaster: "false", experience: "minimal" },
    "kid-quick": { mode: "solo", opponents: "3", level: "easy", dice: "balanced", layout: "beginner", win_fame: "8", friendly_bandit: "true", discard_limit: "9", harbormaster: "false", experience: "minimal" },
    "kid-adventure": { mode: "solo", opponents: "3", level: "easy", dice: "balanced", layout: "beginner", win_fame: "10", friendly_bandit: "true", discard_limit: "9", harbormaster: "false", experience: "minimal" },
    "kid-smart": { mode: "solo", opponents: "3", level: "medium", dice: "balanced", layout: "random", win_fame: "10", friendly_bandit: "true", discard_limit: "9", harbormaster: "false", experience: "minimal" },
    "kid-family": { mode: "hotseat", humans: "2", opponents: "2", level: "easy", dice: "balanced", layout: "beginner", win_fame: "10", friendly_bandit: "true", discard_limit: "9", harbormaster: "false", experience: "minimal" },
  }[name];
  if (!sets) return;
  if (!name.startsWith("kid") && !prefs.kidProfile && f.elements.experience?.value === "minimal") {
    sets.experience = prefs.coach ? "full" : "nocoach";
  }
  for (const [k, v] of Object.entries(sets)) {
    const r = f.querySelector(`[name="${k}"][value="${v}"]`);
    if (r) r.checked = true;
  }
  f.elements.seed.value = name === "daily" ? dailyKey() : "";
  f.dataset.bots = "chosen";
  syncNewGame();
}

export function newGameOptions() {
  const f = $("#form-new");
  const mode = f.elements.mode.value;
  const exp = prefs.kidProfile ? "minimal" : (f.elements.experience?.value || "full");
  if (exp === "minimal") {
    savePref("minimal", true);
  } else {
    savePref("minimal", false);
    savePref("coach", exp === "full");
  }
  syncExperienceUI(false);
  const winFame = Number(f.elements.win_fame?.value || 10);
  const friendlyBandit = f.elements.friendly_bandit?.value === "true";
  const discardLimit = Number(f.elements.discard_limit?.value ?? 7);
  const harbormaster = f.elements.harbormaster?.value === "true";
  const turnSeconds = mode === "online" ? Number(f.elements.turn_seconds?.value || 0) : 0;
  const opts = { mode, opponents: Number(f.elements.opponents.value), level: f.elements.level.value, name: f.elements.name.value,
    seed: f.elements.seed.value, styles: f.elements.styles.value, dice: f.elements.dice.value, layout: f.elements.layout.value,
    win_fame: winFame, friendly_bandit: friendlyBandit, discard_limit: discardLimit, harbormaster, turn_seconds: turnSeconds, review: coachEnabled() };
  // on other people's screens "You" would be somebody else: the default name becomes "Host"
  const typed = opts.name; // (what is remembered for next time is what you typed)
  if (mode === "online" && /^you$/i.test(typed.trim())) opts.name = "Host";
  let seatKids = [];
  if (mode === "solo") opts.seat = f.elements.seat.value;
  else {
    opts.humans = Number(f.elements.humans.value);
    if (mode === "hotseat") {
      opts.names = $$("#new-names input[name^='pname']").map((i) => i.value);
      seatKids = $$("#new-names input[name^='pkid']").map((i) => i.checked);
      opts._seatKids = seatKids;
    }
  }
  const name = G.me?.user ? store("newgame", {})?.name : typed; // remember the name you typed, not your account's
  saveNewGamePrefs({ mode, opponents: opts.opponents, level: opts.level, seat: opts.seat ?? "", name, humans: opts.humans ?? 2,
    styles: opts.styles, dice: opts.dice, layout: opts.layout, win_fame: String(winFame), friendly_bandit: String(friendlyBandit),
    discard_limit: String(discardLimit), harbormaster: String(harbormaster), turn_seconds: String(f.elements.turn_seconds?.value || 0), names: opts.names ?? [], seatKids });
  return opts;
}
