// Opt-in 2-minute interactive guided first game ("Learn to Play").
// Runs ONLY when explicitly launched by the user; never displays unsolicited hints during regular play.

import { $, esc, setHTML } from "./util.js";

const guide = { active: false, gid: null, step: 0, rolled: false, actedMain: false, onStop: null };

export function startTutorial(gid, onStop = null) {
  guide.active = true;
  guide.gid = gid;
  guide.step = 0;
  guide.rolled = false;
  guide.actedMain = false;
  guide.onStop = onStop;
  renderTutorial(null);
}

export function stopTutorial() {
  const wasActive = guide.active;
  const cb = guide.onStop;
  guide.active = false;
  guide.gid = null;
  guide.onStop = null;
  const el = $("#guide-card");
  if (el) el.hidden = true;
  if (wasActive && cb) cb();
}

const STEPS = [
  {
    n: 1, total: 4,
    title: "Place your villages",
    body: "Tap any glowing circle where 3 colorful lands meet! More dots under a number means that tile pays out more often.",
  },
  {
    n: 2, total: 4,
    title: "Roll the dice!",
    body: "Tap the glowing dice button! Whenever a number matches one of your villages, resource cards fly straight into your hand.",
  },
  {
    n: 3, total: 4,
    title: "Build or swap cards",
    body: "Warm amber buttons show what you can build right now. Need a different card? Tap Trade to swap with friends or the bank — then tap Done!",
  },
  {
    n: 4, total: 4,
    title: "Race to the stars!",
    body: "Villages = 1 ★, Towns = 2 ★, Great Trail (5+ roads) & Great Patrol (3+ rangers) = 2 ★ each. You've got the hang of it — enjoy your island!",
  },
];

export function renderTutorial(S) {
  const el = $("#guide-card");
  if (!el) return;
  if (!guide.active) { el.hidden = true; return; }
  if (S && guide.gid && S.gid !== guide.gid) { stopTutorial(); return; }
  if (S && S.phase === "game_over") { stopTutorial(); return; }

  if (S) {
    if (S.phase === "setup_village" || S.phase === "setup_trail") {
      guide.step = 0;
    } else if (S.phase === "pre_roll" && S.actor === S.human && !guide.rolled) {
      guide.step = 1;
    } else if (S.phase === "main" && S.actor === S.human) {
      guide.rolled = true;
      guide.step = guide.actedMain ? 3 : 2;
      if (S.turn > S.n) guide.actedMain = true;
    } else if (guide.rolled && S.turn > S.n) {
      guide.step = 3;
    }
  }
  const st = STEPS[Math.min(guide.step, STEPS.length - 1)];
  if (!el.dataset.wired) {
    el.dataset.wired = "1";
    el.addEventListener("click", (e) => {
      if (e.target.closest("#gc-close, #gc-done")) stopTutorial();
    });
  }
  el.hidden = false;
  setHTML(el, `<div class="gc-top">
      <span class="gc-badge">Guide · ${st.n} / ${st.total}</span>
      <button type="button" class="t-x" id="gc-close" aria-label="Close guide">✕</button>
    </div>
    <div class="gc-title">${esc(st.title)}</div>
    <p class="gc-body">${esc(st.body)}</p>
    ${st.n === st.total ? `<div class="gc-foot"><button type="button" class="btn primary" id="gc-done">Got it, let's play!</button></div>` : ""}`);
}
