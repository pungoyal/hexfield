// The coach panel: move reviews, hints, evaluation.

import { act, apply } from "./app.js";
import { clearGlow, fitBoard, glowCompare, glowFor } from "./board.js";
import { openInfo } from "./dialogs.js";
import { isWideMonitor, openModal, setCockpitCollapsed, toast } from "./effects.js";
import { setObvious } from "./keys.js";
import { speak } from "./sound.js";
import { B, G, S, api, coachEnabled, kidCoachEnabled, myDecision, session } from "./state.js";
import { ACCURACY_NOTE, FAME_LOST, accuracy, describeStep, engineLine, human, plain, production, scored, short, symbol, totalLost } from "./text.js";
import { $, $$, RES, VERDICT_COLORS, esc, pc, resIcon, setHTML, sleep } from "./util.js";

export function setStudy(open, focus = "coach") {
  const on = !!open;
  if (isWideMonitor() && !session.replay) {
    setCockpitCollapsed(!on, true);
    if (!on) closeCoach();
    return;
  }
  document.body.classList.toggle("study-open", on);
  document.body.classList.toggle("study-log", on && focus === "log");
  $("#btn-study")?.setAttribute("aria-pressed", String(on && focus !== "log"));
  $("#btn-log")?.setAttribute("aria-pressed", String(on && focus === "log"));
  if (!on && !session.replay) closeCoach();
  fitBoard(true);
}

// cache engine eval per decision so background renders don't overwrite it with the heuristic
let evalCache = { key: null, rows: null };
export function renderEvalBar(rows = null) {
  const bar = $("#eval-bar");
  if (!bar || !S) return;
  const key = decisionKey();
  if (rows) evalCache = { key, rows };
  else if (evalCache.key !== key) evalCache = { key: null, rows: null };
  const exact = evalCache.rows;
  const list = exact
    ? exact.map((r) => ({ p: r.p, v: Math.max(0.2, r.value) }))
    : S.players.map((pl, p) => ({ p, v: Math.max(0.4, pl.fame + production(p).total / 18) }));
  const sum = list.reduce((a, x) => a + x.v, 0) || 1;
  const parts = list.map((x) => {
    const pct = Math.round((100 * x.v) / sum);
    const val = exact ? `${x.v.toFixed(2)} fame-eq` : `${S.players[x.p].fame} fame`;
    return { ...x, pct, desc: `${S.players[x.p].name}: ${val} (${pct}%)` };
  });
  bar.setAttribute("aria-label", `Position balance: ${parts.map((x) => x.desc).join(", ")}`);
  const html = parts.map((x) => `<i style="flex:${x.v.toFixed(2)};background:${pc(x.p)}" title="${esc(x.desc)}"></i>`).join("");
  setHTML(bar, html);
}

// the coach panel answers one decision; it closes once the game moves on
export const decisionKey = () => `${S.gid}|${S.turn}|${S.phase}|${S.actor}|${S.ev_total}`;
let pinnedRev = null;
const QUALITY = ["best", "good", "inaccuracy", "mistake", "blunder"];
function requireCoach() {
  if (coachEnabled()) return true;
  toast("Coach is off", "Press Shift+K to turn coaching back on.", "var(--muted)", 2200);
  return false;
}
function unpinReviews() {
  for (const x of $$("#reviews .rev.pinned")) x.classList.remove("pinned");
}
export function clearPinnedReview() {
  const had = !!pinnedRev;
  pinnedRev = null;
  unpinReviews();
  if (had) clearGlow();
  return had;
}
export function pinReview(li) {
  const next = pinnedRev === li ? null : li;
  unpinReviews();
  pinnedRev = next;
  if (pinnedRev) pinnedRev.classList.add("pinned");
  restoreReviewGlow();
}
export function restoreReviewGlow() {
  clearGlow();
  if (pinnedRev && !pinnedRev.isConnected) pinnedRev = null;
  if (pinnedRev) {
    glowCompare(pinnedRev.dataset.b ? JSON.parse(pinnedRev.dataset.b) : null, pinnedRev.dataset.a ? JSON.parse(pinnedRev.dataset.a) : null);
  }
}
export function closeKidCoach() {
  const card = $("#kid-coach-card");
  if (card) { card.hidden = true; card.replaceChildren(); }
  G.kidHintSteps = null;
  G.hintKey = null;
  clearGlow();
}
export function closeCoach() { $("#coach-out").replaceChildren(); closeKidCoach(); G.hintKey = null; optSel = null; pinnedRev = null; unpinReviews(); clearGlow(); }

// ------------------------------------------------------------------ coach
export function newReviews() {
  const revs = S.reviews;
  if (revs.length < G.reviewsSeen) G.reviewsSeen = revs.length;
  if (!coachEnabled()) { G.reviewsSeen = revs.length; return; }
  // only real slips get a toast; best and good moves are listed in the coach panel
  for (const r of openModal() ? [] : scored(revs.slice(G.reviewsSeen)).filter((x) => x.delta >= 0.2)) {
    toast(
      `${symbol(r.verdict)} ${r.verdict}  −${r.delta.toFixed(2)}`,
      `You: ${short(r.label)}\nBetter: ${short(r.best)}`,
      VERDICT_COLORS[r.verdict],
      7000,
      () => {
        setStudy(true, "coach");
        clearGlow();
        glowCompare(r.best_action || null, r.action || null);
      },
    );
  }
  G.reviewsSeen = revs.length;
}

export function renderReviews() {
  const revs = S.reviews;
  const ol = $("#reviews");
  const key = revs.length + ":" + (revs.at(-1)?.delta ?? "") + ":" + S.review_on;
  if (ol.dataset.sig === key) return;
  ol.dataset.sig = key;
  clearPinnedReview();
  $("#btn-review").disabled = !revs.length;
  const real = scored(revs);
  const lbl = $("#study-label");
  if (lbl) lbl.textContent = real.length ? `Coach · ${accuracy(real)}%` : "Coach";
  if (!real.length) {
    ol.replaceChildren();
    $("#accuracy").innerHTML = `<p class="coach-empty">${S.review_on
      ? "Each decision you make is rated here against the engine's best line. Stuck? Ask for a <b>Hint</b>."
      : "Move reviews are off. Turn <b>Review</b> on to have every decision rated."}</p>`;
    return;
  }
  // how the decisions split by verdict, as one bar
  const cnt = Object.fromEntries(QUALITY.map((q) => [q, real.filter((r) => r.verdict === q).length]));
  $("#accuracy").innerHTML = `<div class="acc-top" title="${ACCURACY_NOTE}"><b class="acc-n">${accuracy(real)}%</b><span>accuracy</span>
      <span class="acc-meta">${real.filter((r) => r.delta < 0.2).length} of ${real.length} best or good · <b>${totalLost(real).toFixed(2)}</b> fame given up</span></div>
    <div class="acc-bar" role="img" aria-label="${QUALITY.map((q) => `${cnt[q]} ${q}`).join(", ")}">${QUALITY.map((q) => cnt[q] ? `<i class="q-${q}" style="flex:${cnt[q]}" title="${cnt[q]} ${q}"></i>` : "").join("")}</div>`;
  // forced moves only appear in the full "All moves" table
  ol.innerHTML = real.slice().reverse().slice(0, 60).map(reviewItem).join("");
}

function reviewItem(r) {
  return `<li class="rev v-${r.verdict}" tabindex="0" title="Hover or click to compare on the board" ${r.action ? `data-a='${JSON.stringify(r.action)}'` : ""} ${r.best_action ? `data-b='${JSON.stringify(r.best_action)}'` : ""}>
    <div class="rev-top">
      <span class="vd-pill vd-${r.verdict}">${symbol(r.verdict)} ${r.verdict}</span>
      <span class="loss-n">${r.delta >= 0.05 ? "−" + r.delta.toFixed(2) : "+0.00"}</span>
    </div>
    <span class="rev-move">${esc(short(r.label))}</span>
    ${r.delta >= 0.05 ? `<span class="best-line">${esc(engineLine(r))}</span>` : ""}</li>`;
}

export function showFullReview() {
  if (!requireCoach()) return;
  const revs = S?.reviews || [];
  const real = scored(revs);
  const counts = {};
  for (const r of real) counts[r.verdict] = (counts[r.verdict] || 0) + 1;
  const rows = revs.map((r) => `<tr class="${r.forced ? "forced" : ""}">
      <td class="muted">${r.turn ? r.turn : "setup"}</td>
      <td>${esc(plain(r.label))}</td>
      <td><span class="vd vd-${r.verdict}">${symbol(r.verdict)} ${r.verdict}</span></td>
      <td class="num">${r.forced ? "" : r.delta < 0.005 ? "0" : "−" + r.delta.toFixed(2)}</td>
      <td class="muted">${r.forced ? "—" : r.delta < 0.05 ? "same as yours" : esc(human(r.best))}</td></tr>`).join("");
  openInfo("Every move, rated", `
    <p class="muted">Each of your decisions compared with the engine's best line. The number is the fame it gave up (1.00 is about one village). Forced moves (only one sensible choice) are listed but not scored.</p>
    <div class="vcounts">${QUALITY.map((k) => `<span class="vd vd-${k}">${symbol(k)} ${k} ${counts[k] || 0}</span>`).join("")}</div>
    <p>Accuracy <b>${accuracy(real)}%</b> · <span class="term" title="${FAME_LOST}">fame given up</span> <b>${totalLost(real).toFixed(2)}</b> · ${revs.length} moves</p>
    <div class="table-scroll"><table class="info-table review-table"><thead><tr><th>Turn</th><th>Your move</th><th>Verdict</th><th>Lost</th><th>Engine's best</th></tr></thead><tbody>${rows}</tbody></table></div>`, true);
}

export async function showHint() {
  if (!S || !requireCoach()) return;
  if (!myDecision() && !S.pending_offer) { toast("Hints are for your decisions", "Wait for your turn.", "var(--muted)", 2200); return; }
  if (S.pending_offer) return askCoachOffer();
  setStudy(true, "coach");
  await coachPanel("Thinking…", async (out) => {
    const st = await api("hint");
    apply(st);
    const h = st.hint;
    // lines that read the same are the same move for you: keep the better one
    const seen = new Set();
    const opts = h.options.filter((o) => { const t = human(o.text); if (seen.has(t)) return false; seen.add(t); return true; });
    if (!opts.length) return `<p class="coach-note">Nothing to decide here.</p>`;
    out._opts = opts;
    optSel = null;
    const how = matchMedia("(hover: hover)").matches ? "hover or select one" : "tap one";
    return `<p class="coach-note">${CLOSE_COACH}Engine's top options (${h.secs.toFixed(1)}s) — ${how} to see it on the board</p><ol class="opts">${opts.map((o, i) => `
      <li class="opt" data-i="${i}" tabindex="0"><span class="loss ${i === 0 ? "best" : o.loss < 0.5 ? "near" : "far"}">${i === 0 ? "best" : o.loss < 0.005 ? "≈ best" : "−" + o.loss.toFixed(2)}</span><span>${esc(human(o.text))}</span>${playButton(o, i)}</li>`).join("")}</ol>`;
  });
  // on a phone the coach sits below the board: bring the answer into view
  if (!onScreen($("#coach-out"))) $("#coach-out").scrollIntoView({ block: "nearest", behavior: "smooth" });
}

// "Play" carries out the whole line when it can (bank trades plus the build they pay for);
// a longer plan plays its first step and says so
export function playButton(o, i) {
  const steps = o.steps || [o.action];
  if (!steps.every(playableHint)) return "<span></span>";
  const what = steps.map((a) => human(describeStep(a))).join(", then ");
  return `<button class="btn do" data-i="${i}" data-key="⇧${i + 1}" title="${esc(`Plays: ${what}${o.more ? " — ask again for the rest" : ""}`)}">${o.more ? "Play step 1" : "Play"}</button>`;
}


export const onScreen = (el) => { const r = el.getBoundingClientRect(); return r.bottom > 40 && r.top < innerHeight - 80; };

// the board spots a line would build on
export let optSel = null;
export function glowSteps(steps, rank = null) {
  clearGlow();
  const tag = rank === null ? "" : rank === 0 ? "#1 Best" : `#${rank + 1}`;
  let badged = false;
  for (const a of steps || []) {
    if (glowFor(a, true, !badged ? tag : "")) badged = true;
  }
}
export function optSteps(i) { const o = $("#coach-out")._opts?.[i]; return o ? o.steps || [o.action] : null; }
export function selectOpt(li, scroll) {
  $$("#coach-out .opt.sel").forEach((x) => x.classList.toggle("sel", false));
  optSel = li ? Number(li.dataset.i) : null;
  if (!li) return clearGlow();
  li.classList.add("sel");
  glowSteps(optSteps(optSel), optSel);
  if (scroll && !onScreen($("#board"))) $(".board-wrap").scrollIntoView({ block: "start", behavior: "smooth" });
}

export async function playHint(i) {
  const steps = optSteps(i);
  if (!steps) return;
  glowSteps(steps);
  // on a phone, show where it goes before it happens
  if (!onScreen($("#board"))) {
    $(".board-wrap").scrollIntoView({ block: "start", behavior: "smooth" });
    await sleep(700);
  }
  for (const a of steps) if (!(await act(a))) break;
  clearGlow();
}

export const CLOSE_COACH = `<button class="co-x" aria-label="Close" title="Back to your move reviews (Esc)">✕</button>`;

// fill the coach panel with what load() returns; it stays until the decision changes
export async function coachPanel(loading, load) {
  const out = $("#coach-out");
  out.innerHTML = `<p class="coach-note">${loading}</p>`;
  try {
    const html = await load(out);
    G.hintKey = decisionKey();
    out.innerHTML = html;
  } catch (e) {
    out.innerHTML = `<p class="coach-note">${esc(e.message)}</p>`;
  }
}

export function playableHint(a) {
  return a && !["macro", "discard", "trade", "propose"].includes(a[0]);
}

function kidTipFor(opt) {
  const steps = opt.steps || [opt.action];
  const primary = steps.find((a) => ["settle", "town", "trail", "bandit", "buy_venture", "play_ranger", "play_pathfinder", "play_hoard", "play_windfall", "roll", "end"].includes(a?.[0])) || steps[0];
  const hasBank = steps.some((a) => a?.[0] === "bank");
  const cap = (r) => (r ? r[0].toUpperCase() + r.slice(1) : "");
  if (!primary) return { title: "Owl tip!", body: "Let's check your cards and pick a fun move!" };
  switch (primary[0]) {
    case "settle": {
      const v = B?.vertices?.[primary[1]];
      const hexes = (v?.hexes || []).map((h) => B.hexes[h]).filter((h) => h?.res);
      const resList = [...new Set(hexes.map((h) => cap(h.res)))].join(", ");
      const nums = [...new Set(hexes.map((h) => h.num).filter(Boolean))].sort((a, b) => a - b).join(" & ");
      const lead = hasBank ? "Swap at the Bank, then build a village on the glowing spot!" : "Build a village on the glowing spot!";
      return {
        title: "Awesome village spot!",
        body: resList ? `${lead} It earns ${resList}${nums ? ` on ${nums}` : ""}!` : lead,
      };
    }
    case "town":
      return {
        title: "Time for a shiny Town!",
        body: hasBank
          ? "Swap at the Bank, then upgrade the glowing village into a Town for 2 ★ and double cards!"
          : "Upgrade the glowing village into a Town for 2 ★ and double cards!",
      };
    case "trail":
      return {
        title: "Build a trail!",
        body: hasBank
          ? "Swap at the Bank, then build a trail on the glowing path to reach new spots!"
          : "Build a trail on the glowing path to grow your island road!",
      };
    case "bandit":
      return { title: "Move the Bandit!", body: "Tap the glowing hex to move the Bandit and slow down the leader!" };
    case "buy_venture":
      return { title: "Mystery Special Card!", body: "Grab a Special Card — it could be a Ranger, free trails, or a secret ★!" };
    case "bank":
      return { title: "Smart Bank swap!", body: `Swap ${cap(RES[primary[1]])} for ${cap(RES[primary[2]])} at the Bank to get closer to building!` };
    case "play_ranger":
      return { title: "Play your Ranger!", body: "Use your Ranger card to shoo the Bandit away and earn Great Patrol!" };
    case "play_pathfinder":
      return { title: "Free Trails!", body: "Play Pathfinder to build two brand-new trails for free!" };
    case "play_windfall":
      return { title: "Bonus Cards!", body: "Play Windfall to pick any 2 free resource cards from the Bank!" };
    case "play_hoard":
      return { title: "Super Card Magnet!", body: "Play Hoard to collect everyone's cards of one resource!" };
    case "roll":
      return { title: "Roll the dice!", body: "Tap Roll dice to see which islands produce cards!" };
    case "end":
      return { title: "Great turn!", body: "You're all set — tap Done to let the next player roll!" };
    default:
      return { title: "Owl idea!", body: human(opt.text) };
  }
}

export async function showKidHint() {
  if (!S || !kidCoachEnabled()) return;
  if (!myDecision() && !S.pending_offer) {
    toast("🦉 Owl Helper", "Wait for your turn — I'll help as soon as it's your move!", "var(--brass)", 2400);
    return;
  }
  if (S.pending_offer) return askCoachOffer();
  const card = $("#kid-coach-card");
  if (!card) return;
  const reqKey = decisionKey();
  card.hidden = false;
  card.innerHTML = `<div class="kc-row"><span class="kc-owl" aria-hidden="true">🦉</span><div class="kc-txt"><b>Thinking…</b><p>Looking for a super fun move!</p></div></div>`;
  try {
    const st = await api("hint");
    apply(st);
    if (!S || !kidCoachEnabled() || card.hidden || decisionKey() !== reqKey) return;
    const opt = st.hint?.options?.[0];
    if (!opt) {
      card.innerHTML = `<div class="kc-row"><span class="kc-owl" aria-hidden="true">🦉</span><div class="kc-txt"><b>All set!</b><p>Nothing tricky here — tap Done whenever you're ready!</p></div><button class="btn ghost icon-only" data-kc="close" aria-label="Close">✕</button></div>`;
      return;
    }
    const steps = opt.steps || [opt.action];
    const canPlay = steps.every(playableHint);
    G.hintKey = decisionKey();
    G.kidHintSteps = canPlay ? steps : null;
    glowSteps(steps, 0);
    const tip = kidTipFor(opt);
    card.innerHTML = `<div class="kc-row">
        <span class="kc-owl" aria-hidden="true">🦉</span>
        <div class="kc-txt"><b>${esc(tip.title)}</b><p>${esc(tip.body)}</p></div>
        <button class="btn ghost icon-only" data-kc="close" aria-label="Close Owl tip">✕</button>
      </div>
      <div class="kc-acts">
        ${canPlay ? `<button class="btn primary" type="button" data-kc="play">✨ Do it for me!</button>` : ""}
        <button class="btn ghost" type="button" data-kc="close">Got it!</button>
      </div>`;
    speak(`${tip.title} ${tip.body}`, { raw: true, priority: true });
  } catch (e) {
    card.innerHTML = `<div class="kc-row"><span class="kc-owl" aria-hidden="true">🦉</span><div class="kc-txt"><b>Oops!</b><p>${esc(e.message)}</p></div><button class="btn ghost icon-only" data-kc="close" aria-label="Close">✕</button></div>`;
  }
}

export async function playKidHint() {
  const steps = G.kidHintSteps;
  if (!steps) return;
  closeKidCoach();
  for (const a of steps) if (!(await act(a))) break;
  clearGlow();
}

// the coach's verdict on a bot's offer, in one line; Space follows it
export async function askCoachOffer() {
  const box = $("#bo-hint");
  const kidOwl = kidCoachEnabled();
  if (!coachEnabled() && !kidOwl) { box.textContent = ""; box.className = "bo-coach"; return; }
  const offer = JSON.stringify(S.pending_offer);
  const from = S.players[S.pending_offer.from].name;
  box.className = "bo-coach";
  box.removeAttribute("title");
  box.innerHTML = kidOwl
    ? `<span class="tag">🦉 Owl</span><span class="muted">checking this swap…</span>`
    : `<span class="tag">Coach</span><span class="muted">thinking…</span>`;
  try {
    const st = await api("hint");
    if (JSON.stringify(S.pending_offer) !== offer) return; // answered meanwhile
    const h = st.hint;
    if (!kidOwl) setObvious($("#dlg-botoffer"), h.accept ? $("#bo-yes") : $("#bo-no"));
    if (kidOwl) {
      const msg = h.accept
        ? "Yay! This is a great swap for you!"
        : S.players[S.pending_offer.from].fame >= (S.win_fame || 10) - 2
          ? `Careful — ${from} is super close to winning!`
          : "Hmm, better keep your cards this time!";
      box.className = `bo-coach ${h.accept ? "yes" : "no"}`;
      box.innerHTML = `<span class="tag">🦉 Owl</span><b>${h.accept ? "Good swap!" : "Keep your cards"}</b><span class="muted">${esc(msg)}</span>`;
      speak(msg, { raw: true });
      return;
    }
    // the coach declines small gains (and anything that feeds a player on 8+): say which
    const fame = Math.abs(h.gain).toFixed(2);
    const why = h.accept ? `worth +${fame} fame to you`
      : h.gain <= 0 ? `costs you ${fame} fame`
      : S.players[S.pending_offer.from].fame >= (S.win_fame || 10) - 2 ? `only +${fame} fame, and ${esc(from)} is close to winning`
      : `only +${fame} fame: too small to help ${esc(from)}`;
    box.className = `bo-coach ${h.accept ? "yes" : "no"}`;
    box.title = `Net value for you, measured in fame, including what ${from} builds with the cards`;
    box.innerHTML = `<span class="tag">Coach</span><b>${h.accept ? "Accept" : "Decline"}</b><span class="muted">${why}</span>`;
  } catch (e) {
    box.textContent = e.message;
  }
}

export async function showEval() {
  if (!S || !requireCoach()) return;
  setStudy(true, "coach");
  await coachPanel("Evaluating…", async () => {
    const rows = (await api("eval")).eval.rows;
    renderEvalBar(rows);
    const top = Math.max(1, ...rows.map((r) => r.value));
    return `<p class="coach-note">${CLOSE_COACH}Engine evaluation from your point of view, measured in fame. Pips = expected cards per 36 rolls.</p><div class="evals">${rows.map((r) => `
      <div class="ev-row" style="--pc:${pc(r.p)}"><b>${esc(S.players[r.p].name)}</b><span class="bar"><i style="width:${Math.max(2, (100 * r.value) / top)}%"></i></span><span>${r.value.toFixed(2)}</span>
      <span class="pips">${r.pips.map((n, i) => `<span>${resIcon(i)}${Math.round(n)}</span>`).join("")}<span>Σ${Math.round(r.pips.reduce((a, b) => a + b, 0))}</span></span></div>`).join("")}</div>`;
  });
}
