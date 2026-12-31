// End-to-end check of the browser client in headless Chrome or Chromium.
//
//   cargo run --release --bin hexfield-web -- --port 8765 --no-browser &
//   node tools/e2e.mjs http://127.0.0.1:8765/ [screenshot-folder]
//
// Plays through the screens a person uses: a solo game by keyboard, the hint panel,
// saved games, a replay, pass-and-play, an online game with a second browser, and a
// six-player board. Exits non-zero on the first failure or on any script error in the
// page.

import { launch, startGame } from "./browser.mjs";

const URL = process.argv[2] || "http://127.0.0.1:8765/";
const SHOTS = process.argv[3];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
let step = "start";
const check = (ok, what) => { if (!ok) throw new Error(`${step}: ${what}`); };

// wait for a condition on the client's state (S) instead of sleeping and hoping
const until = (p, cond, what, ms = 8000) => p.waitFor(`(async () => {
  const m = await import("/js/state.js"); const S = m.S; return !!(${cond});
})()`, ms, what);

const state = (p) => p.eval(`(async () => {
  const m = await import("/js/state.js"); const S = m.S;
  return S && { phase: S.phase, mine: m.myDecision(), turn: S.turn, human: S.human, lobby: S.lobby, n: S.n,
    gid: S.gid, replay: S.replay && S.replay.k, reviews: S.reviews.length,
    dlg: [...document.querySelectorAll("dialog[open]")].map((d) => d.id) };
})()`);

const newGame = (p, picks) => startGame(p, picks);

// Space on the board: the first press only shows the letters and pips, so press again to build
async function obvious(p) {
  await p.key(" ");
  if (await p.eval(`document.querySelector("#board").classList.contains("aids")`)) await p.key(" ");
}

// press the obvious key until `done(state)`; dialogs get Space too (the recommended answer)
async function playUntil(p, done, moves = 400) {
  for (let i = 0; i < moves; i++) {
    const s = await state(p);
    if (done(s)) return s;
    if (s.dlg.includes("dlg-pass")) await p.eval(`document.querySelector("#pass-ok").click()`);
    // a double click on an offer must send one answer (a second one would get a 400)
    else if (s.dlg.includes("dlg-botoffer")) await p.eval(`(b => { b.click(); b.click(); })(document.querySelector("#bo-yes"))`);
    else if (s.dlg.length) await p.key(" ");
    else if (s.mine) await (s.phase === "main" || s.phase === "special_build" ? p.key("e") : obvious(p));
    await wait(90);
  }
  throw new Error(`${step}: the game did not get there`);
}

let page = await launch(URL);
let guest = null, phone = null;
try {
  await page.eval(`localStorage.clear(); localStorage.setItem("hexfield.speed", '"fast"')`);
  await page.goto(URL);
  await page.waitFor(`document.querySelector("#dlg-new").open`, 8000, "the new game dialog on first visit");

  step = "solo game";
  await newGame(page, { mode: "solo", opponents: "2", level: "easy", seed: "11" });
  await page.waitFor(`document.querySelectorAll("#board .hex-tile").length === 19`, 8000, "19 hexes");
  await page.waitFor(`document.querySelectorAll("#board [role=button]").length > 20`, 8000, "board spots are buttons");
  await page.waitFor(`document.querySelectorAll("#players .player").length === 3`, 8000, "three player panels");
  // the board starts raw: no spot letters, pip totals or best spot until Space asks for them
  const aidsShown = `[...document.querySelectorAll("#board .key-tag, #board .v-pips")].some((el) => getComputedStyle(el).display !== "none")`;
  check(!(await page.eval(aidsShown)), "the setup board shows letters or pips before Space");
  await page.key(" ");
  check(await page.eval(aidsShown), "Space shows the spot letters and pips");
  await playUntil(page, (s) => s.turn >= 1 && s.mine && s.phase === "main");

  step = "hint";
  await page.key("h");
  await page.waitFor(`document.querySelectorAll("#coach-out .opt").length > 0`, 15000, "hint options");
  // Deep Study rail stops cleanly above bottom tray with zero overlap
  const studyBox = await page.eval(`(() => {
    const r = document.querySelector(".right").getBoundingClientRect();
    const t = document.querySelector(".tray").getBoundingClientRect();
    return { rBottom: Math.round(r.bottom), tTop: Math.round(t.top) };
  })()`);
  check(studyBox.rBottom <= studyBox.tTop + 2, `Deep Study rail overlapped bottom tray: ${JSON.stringify(studyBox)}`);
  await page.key("Escape");

  step = "fullscreen and camera";
  await page.key("Z", { shift: true });
  await page.waitFor(`document.body.classList.contains("fullscreen")`, 4000, "Shift+Z enters full screen");
  await page.eval(`document.querySelector("#cam-in").click()`);
  await page.waitFor(`document.querySelector("#board").classList.contains("zoomed") && document.querySelector("#cam-reset").textContent === "125%"`, 4000, "board zoom in");
  await page.key("0");
  await page.waitFor(`!document.querySelector("#board").classList.contains("zoomed") && document.querySelector("#cam-reset").textContent === "100%"`, 4000, "0 resets board zoom");
  // Global shortcuts work even when a dialog is open, and kb-active never shifts layout
  await page.key("?");
  await page.waitFor(`document.querySelector("#dlg-info").open`, 4000, "? opens help");
  await page.key("Z", { shift: true });
  await page.waitFor(`!document.body.classList.contains("fullscreen")`, 4000, "Shift+Z exits full screen even while Help is open");
  await page.key("?");
  await page.waitFor(`!document.querySelector("#dlg-info").open`, 4000, "? toggles help closed");
  // Kid Mode (Shift+X) hides coach & peripheral panels, switches to kid-friendly copy, and turns off server reviews; Shift+K toggles coach off/on
  await page.key("X", { shift: true });
  await page.waitFor(`document.body.classList.contains("minimal") && document.body.classList.contains("coach-off")`, 4000, "Shift+X enters Kid Mode");
  check(await page.eval(`getComputedStyle(document.querySelector(".econ")).display === "none" && getComputedStyle(document.querySelector("#btn-study")).display === "none"`), "Kid Mode did not hide income and coach");
  check(await page.eval(`document.querySelector("#btn-end").textContent.includes("Done") && !!document.querySelector("#players .p-star")`), "Kid Mode did not apply star scoreboard and Done label");
  await page.key("X", { shift: true });
  await page.waitFor(`!document.body.classList.contains("minimal") && !document.body.classList.contains("coach-off")`, 4000, "Shift+X exits Kid Mode");
  await page.key("K", { shift: true });
  await page.waitFor(`document.body.classList.contains("coach-off") && !document.body.classList.contains("minimal")`, 4000, "Shift+K switches coach off");
  check(await page.eval(`document.querySelectorAll("#board .v-pips, #board .rb-chip, #board .v-target .halo, #board .v-target circle.ring.scored").length === 0`), "No Coach mode still rendered pip/heat hints on the board");
  await page.key("K", { shift: true });
  await page.waitFor(`!document.body.classList.contains("coach-off")`, 4000, "Shift+K switches coach back on");
  await wait(260); // let the 210ms reframing animation settle before measuring kb-active layout stability
  const snap = () => page.eval(`(() => {
    const r = (s) => { const b = document.querySelector(s).getBoundingClientRect(); return [Math.round(b.x), Math.round(b.y), Math.round(b.width), Math.round(b.height)]; };
    return { top: r(".topbar"), tray: r(".tray"), hex: r("#board .hex-tile"), end: r("#btn-end") };
  })()`);
  const beforeKb = await snap();
  await page.eval(`document.body.classList.toggle("kb-active")`);
  const afterKb = await snap();
  check(JSON.stringify(beforeKb) === JSON.stringify(afterKb), `kb-active shifted layout: ${JSON.stringify(beforeKb)} vs ${JSON.stringify(afterKb)}`);

  // U undoes on every screen, the trade dialog included (it has its own Undo button too)
  step = "undo in the trade dialog";
  await page.key("t");
  await page.waitFor(`document.querySelector("#dlg-trade").open`, 6000, "the trade dialog");
  await wait(260);
  const splitStage = await page.eval(`(() => {
    const left = document.querySelector(".left").getBoundingClientRect();
    const dlg = document.querySelector("#dlg-trade").getBoundingClientRect();
    const rs = getComputedStyle(document.documentElement);
    const stageR = parseFloat(rs.getPropertyValue("--stage-right")) || 0;
    const names = [...document.querySelectorAll("#dlg-trade .pick-name")].map((el) => el.textContent);
    return { drawerOpen: document.body.classList.contains("drawer-open"), leftW: left.width, stageR, dlgW: dlg.width, allTitleCase: names.every((n) => /^[A-Z][a-z]+$/.test(n)) };
  })()`);
  check(splitStage.drawerOpen && splitStage.leftW < 100, `trade drawer did not compact left rail (${JSON.stringify(splitStage)})`);
  check(splitStage.stageR >= splitStage.dlgW, `board stage did not clear open trade drawer (${JSON.stringify(splitStage)})`);
  check(splitStage.allTitleCase, `trade picker labels were not consistent Title Case (${JSON.stringify(splitStage)})`);
  check(await page.eval(`!!document.querySelector("#dlg-trade .dlg-undo:not([hidden])")`), "the trade dialog has no Undo button");
  const evs0 = await page.eval(`(async () => (await import("/js/state.js")).S.ev_total)()`);
  await page.key("u");
  await until(page, `S.ev_total < ${evs0} && S.phase !== "pre_roll"`, "U in the trade dialog skips auto-roll and undoes the user's last actual action");
  await page.waitFor(`!document.querySelector("#dlg-trade").open`, 6000, "back before the roll, the trade dialog closes");
  await playUntil(page, (s) => s.turn >= 6);
  await until(page, `S.reviews.length > 0`, "decisions are reviewed", 30000);   // the coach works in the background
  if (SHOTS) await page.screenshot(`${SHOTS}/solo.png`);

  step = "reload resumes";
  const before = await state(page);
  await page.goto(URL);
  await page.waitFor(`document.querySelectorAll("#board .hex-tile").length === 19`, 8000, "the board after a reload");
  await until(page, `S && S.gid === ${JSON.stringify(before.gid)}`, "the same game");

  step = "saved games";
  await page.eval(`document.querySelector("#btn-games").click()`);
  await page.waitFor(`document.querySelector('#games-body [data-do="replay"]')`, 6000, "the saved games list");
  await page.eval(`document.querySelector("#tab-progress").click()`);
  await page.waitFor(`document.querySelector("#games-body").innerText.length > 20`, 6000, "the progress tab");
  await page.eval(`document.querySelector("#tab-saved").click()`);
  await page.waitFor(`document.querySelector('#games-body [data-do="replay"]:not(:disabled)')`, 6000, "a game to replay");
  if (SHOTS) await page.screenshot(`${SHOTS}/games.png`);

  step = "replay";
  await page.eval(`document.querySelector('#games-body [data-do="replay"]:not(:disabled)').click()`);
  await page.waitFor(`!document.querySelector("#replay-bar").hidden`, 6000, "the replay bar");
  for (let i = 1; i <= 5; i++) {
    await page.key("ArrowRight");
    await until(page, `S.replay && S.replay.k === ${i}`, `move ${i} of the replay`);
  }
  await page.key("ArrowLeft");
  await until(page, `S.replay && S.replay.k === 4`, "one move back");
  // Focusing the replay scrubber must not block keyboard stepping or freeze its thumb
  await page.eval(`document.querySelector("#rp-slider").focus()`);
  await page.key("ArrowRight");
  await until(page, `S.replay && S.replay.k === 5`, "ArrowRight works while scrubber is focused");
  check(await page.eval(`Number(document.querySelector("#rp-slider").value) === 5`), "replay scrubber value stayed synced on keyboard step");
  await page.key("]");
  await page.waitFor(`!!document.querySelector("#coach-out .rp-decision")`, 8000, "the decision at this point is shown");
  await page.waitFor(`document.querySelectorAll("#board [role=button]").length === 0`, 8000, "a replay has nothing to click");
  if (SHOTS) await page.screenshot(`${SHOTS}/replay.png`);
  await page.eval(`document.querySelector("#rp-branch").click()`);
  await page.waitFor(`document.querySelector("#replay-bar").hidden`, 6000, "playing on from the replay");
  await until(page, `S && S.gid !== ${JSON.stringify(before.gid)}`, "playing on makes a new game");

  step = "pass and play";
  await newGame(page, { mode: "hotseat", humans: "2", opponents: "1", seed: "5" });
  await page.waitFor(`document.querySelector("#dlg-pass").open || document.querySelectorAll("#board [role=button]").length > 0`, 8000, "the first move");
  let seats = new Set();
  for (let i = 0; i < 200 && seats.size < 2; i++) {
    const s = await state(page);
    if (s.dlg.includes("dlg-pass")) {
      check(await page.eval(`getComputedStyle(document.querySelector(".app")).visibility`) === "hidden", "the table is hidden while the screen changes hands");
      if (SHOTS && !seats.size) await page.screenshot(`${SHOTS}/pass.png`);
      await page.eval(`document.querySelector("#pass-ok").click()`);
      await wait(350);
    } else if (s.mine) { seats.add(s.human); await obvious(page); }
    await wait(100);
  }
  check(seats.size === 2, "both players got the screen");
  // Desktop board stage framing stays aligned after pass-and-play curtain lifts
  check(await page.eval(`parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--stage-left")) > 100`), "desktop stage-left collapsed after pass-and-play curtain");
  // around one screen you may take back your own last decision: it asks first
  await page.waitFor(`!document.querySelector("#btn-undo").hidden && !document.querySelector("#btn-undo").disabled`, 8000, "a take-back is offered after your own decision");
  const placed = await page.eval(`(async () => (await import("/js/state.js")).S.ev_total)()`);
  await page.key("u");
  await page.waitFor(`document.querySelector("#dlg-takeback").open`, 6000, "the take-back asks the table first");
  if (SHOTS) await page.screenshot(`${SHOTS}/takeback.png`);
  await page.eval(`document.querySelector("#tb-yes").click()`);
  await until(page, `S.ev_total < ${placed} && !document.querySelector("#dlg-takeback").open`, "the decision is taken back");

  step = "online";
  await newGame(page, { mode: "online", humans: "2", opponents: "1", seed: "6" });
  await page.waitFor(`!document.querySelector("#lobby").hidden`, 6000, "the lobby");
  if (SHOTS) await page.screenshot(`${SHOTS}/lobby.png`);
  const link = await page.eval(`document.querySelector("#invite-link").value`);
  guest = await launch(link);
  await guest.waitFor(`document.querySelector("#dlg-join").open`, 8000, "the join dialog");
  await guest.eval(`document.querySelector('#form-join [name="name"]').value = "Guest"; document.querySelector("#join-ok").click()`);
  await guest.waitFor(`document.querySelectorAll("#board .hex-tile").length === 19`, 8000, "the guest's board");
  await page.waitFor(`document.querySelector("#lobby").hidden`, 8000, "the host sees the guest arrive");
  // whoever the game is waiting for is marked on both screens
  const due = (p) => p.eval(`(async () => { const S = (await import("/js/state.js")).S; const on = S.waiting_on;
    const cards = [...document.querySelectorAll("#players .player")].map((el, i) => (el.classList.contains("awaited") ? i : "")).join("");
    const me = on.includes(S.human), status = document.querySelector("#status").innerText;
    return { on: on.join(""), me, shown: cards === on.join("") && document.title.includes("Your move") === me
      && (me || on.every((q) => status.includes(S.players[q].name)) && status.startsWith("Waiting for")) }; })()`);
  let marked = false;
  for (let i = 0; i < 120; i++) {
    const a = await state(page), b = await state(guest);
    if (a.turn >= 2 && b.turn >= 2 && marked) break;
    if (!marked) {
      const [x, y] = [await due(page), await due(guest)];
      marked = !!x.on && x.on === y.on && x.shown && y.shown && x.me !== y.me; // one to move, the other watching
    }
    if (a.mine) await (a.phase === "main" ? page.key("e") : obvious(page));
    if (b.mine) await (b.phase === "main" ? guest.key("e") : obvious(guest));
    await wait(180);
    check(i < 119, "two browsers could not play the opening");
  }
  const [a, b] = [await state(page), await state(guest)];
  check(a.human !== b.human && a.gid === b.gid, "two seats in one game");
  check(marked, "the screens never showed who the game was waiting for");
  // online, a take-back needs the other player: whoever decided last asks, the other allows
  const [asker, other] = (await page.eval(`(async () => (await import("/js/state.js")).S.can_undo)()`)) ? [page, guest] : [guest, page];
  await asker.waitFor(`!document.querySelector("#btn-undo").hidden`, 8000, "the last to decide may ask to take it back");
  const evs = await asker.eval(`(async () => (await import("/js/state.js")).S.ev_total)()`);
  await asker.key("u");
  await other.waitFor(`document.querySelector("#dlg-takeback").open`, 12000, "the other player is asked");
  if (SHOTS) await other.screenshot(`${SHOTS}/takeback-online.png`);
  // the asker can always call it off: the Withdraw button is really there to press, at any width
  await asker.waitFor(`!!document.querySelector("#tb-withdraw")`, 6000, "the asker gets a way to withdraw");
  check(await asker.eval(`(() => { const r = document.querySelector("#tb-withdraw").getBoundingClientRect();
    return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.id === "tb-withdraw"; })()`), "Withdraw is covered or clipped away");
  if (SHOTS) await asker.screenshot(`${SHOTS}/takeback-asker.png`);
  // Space is "the obvious move" everywhere else; it must not allow a request that just popped up
  await other.key(" ");
  await wait(400);
  check(await other.eval(`(async () => !!(await import("/js/state.js")).S.takeback)()`) && await other.eval(`document.querySelector("#dlg-takeback").open`), "Space allowed someone else's take-back");
  check(await page.eval(`(async () => (await import("/js/util.js")).store("newgame", {}).name)()`) !== "Host", "the host's name for online games replaced the name they typed");
  await other.eval(`document.querySelector("#tb-yes").click()`);
  await until(asker, `!S.takeback && S.ev_total < ${evs}`, "allowed: the move is taken back", 12000);
  await until(other, `!S.takeback && S.ev_total < ${evs}`, "and on the other screen too", 12000);
  check(await other.eval(`document.querySelectorAll("#log li").length > 0`), "the other screen has its log redrawn");
  check(guest.errors.length === 0, "guest page errors: " + guest.errors.join(" | "));

  step = "preferences";
  await page.eval(`document.querySelector("#btn-prefs").click()`);
  await page.waitFor(`document.querySelector("#dlg-prefs").open`, 5000, "preferences modal opens");
  await page.eval(`document.querySelector('#pref-colors [data-color="2"]').click()`);
  await page.eval(`document.querySelector('#pref-emblems [data-emblem="🦊"]').click()`);
  check(await page.eval(`document.querySelector("#pv-glyph").textContent === "🦊"`), "preferences preview updated emblem");
  // Voice Studio stays collapsed while voice is off so Preferences fits cleanly in a 900px viewport
  check(await page.eval(`document.querySelector("#pref-voice-studio").hidden`), "voice studio should collapse while voice is off");
  // Test Kid Mode + Kid-Only Profile + Fun Kid Coach + Voice Studio
  await page.eval(`document.querySelector('#pref-exp-cards [data-pref-exp="minimal"]').click()`);
  check(await page.eval(`document.body.classList.contains("minimal")`), "kid mode activated");
  await page.eval(`document.querySelector("#pref-kid-profile").click()`);
  check(await page.eval(`document.body.classList.contains("kid-profile")`), "kid profile activated kid-only mode");
  await page.eval(`document.querySelector("#pref-kid-coach").click()`);
  check(await page.eval(`document.body.classList.contains("kid-coach-on")`), "fun kid coach enabled");
  await page.eval(`document.querySelector("#pref-voice").click()`);
  await page.eval(`document.querySelector('#pref-voice-styles [data-voice-style="captain"]')?.click()`);
  await page.eval(`document.querySelector("#pref-voice").click()`);
  // Restore Full + Coach & defaults for remaining E2E checks
  await page.eval(`document.querySelector("#pref-kid-coach").click()`);
  await page.eval(`document.querySelector('#pref-exp-cards [data-pref-exp="full"]').click()`);
  await page.eval(`document.querySelector('#pref-colors [data-color="-1"]').click()`);
  await page.eval(`document.querySelector('#pref-emblems [data-emblem=""]').click()`);
  await page.eval(`document.querySelector("#dlg-prefs").close()`);
  await page.waitFor(`!document.querySelector("#dlg-prefs").open`, 5000, "preferences modal closes");

  step = "no bot offers";
  await page.key("M", { shift: true });
  await newGame(page, { mode: "solo", opponents: "3", level: "easy", seed: "8" });
  await until(page, `S.mute_offers === true`, "the preference reaches the new game");
  await playUntil(page, (s) => { check(!s.dlg.includes("dlg-botoffer"), "a bot offered a trade although offers are muted"); return s.turn >= 12; });
  await page.key("M", { shift: true });

  step = "opening drill";
  await page.eval(`document.querySelector("#btn-new").click()`);
  await page.waitFor(`document.querySelector("#dlg-new").open`, 5000, "new game dialog for drill");
  await page.eval(`document.querySelector("#new-drill").click()`);
  await page.waitFor(`!document.querySelector("#dlg-new").open && document.querySelectorAll("#board .hex-tile").length === 19`, 8000, "opening drill board");
  await playUntil(page, (s) => s.dlg.includes("dlg-info"));
  check(await page.eval(`document.querySelector("#info-title").textContent === "Opening Drill Report" && document.querySelectorAll(".drill-pips .dp-col").length === 5`), "opening drill report rendered cleanly");
  await page.eval(`document.querySelector("#dlg-info").close()`);

  step = "manual review toggle and guided mode restore";
  await page.eval(`document.querySelector("#review-on").click()`);
  await until(page, `S.review_on === false`, "manual #review-on uncheck reaches server");
  await page.eval(`document.querySelector("#btn-prefs").click()`);
  await page.waitFor(`document.querySelector("#dlg-prefs").open`, 5000, "prefs open while review unchecked");
  await page.eval(`document.querySelector('#pref-emblems [data-emblem="🦊"]').click(); document.querySelector('#pref-emblems [data-emblem=""]').click(); document.querySelector("#dlg-prefs").close()`);
  await wait(200);
  check(await page.eval(`!document.querySelector("#review-on").checked`), "manual #review-on uncheck was overwritten by preferences");
  await page.eval(`document.querySelector("#review-on").click()`);
  await until(page, `S.review_on === true`, "re-enabling #review-on reaches server");
  // Launching 2-minute guide temporarily enters Kid Mode and restores Classic mode when closed
  await page.eval(`document.querySelector("#btn-new").click()`);
  await page.waitFor(`document.querySelector("#dlg-new").open`, 5000, "new game dialog for guide");
  await page.eval(`document.querySelector("#new-learn").click()`);
  await page.waitFor(`document.body.classList.contains("minimal") && !document.querySelector("#guide-card").hidden`, 8000, "guided game opened in temporary Kid Mode");
  await page.eval(`document.querySelector("#gc-close").click()`);
  await page.waitFor(`document.querySelector("#guide-card").hidden && !document.body.classList.contains("minimal")`, 5000, "closing guide restored Classic mode");

  step = "six players";
  await newGame(page, { mode: "solo", opponents: "5", level: "easy", seed: "7" });
  // the dialog closes before the new board replaces the old one: wait for it, don't sample it
  await page.waitFor(`document.querySelectorAll("#board .hex-tile").length === 30`, 8000, "30 hexes");
  await page.waitFor(`document.querySelectorAll("#players .player").length === 6`, 8000, "six player panels");
  await playUntil(page, (s) => s.turn >= 8);
  if (SHOTS) await page.screenshot(`${SHOTS}/six.png`);
  // close the desktop tab before opening the phone on the same solo game so two tabs don't race auto-roll
  step = "page errors";
  check(page.errors.length === 0, page.errors.join(" | "));
  await page.close();
  page = null;

  // a phone: the whole game on one screen (bar, the others, the board, your cards, the big button)
  step = "phone";
  phone = await launch(URL, { width: 390, height: 760, mobile: true });
  await phone.waitFor(`document.querySelectorAll("#board .hex-tile").length === 30`, 8000, "the board on a phone");
  await wait(600);
  const lay = await phone.eval(`(() => { const r = (s) => { const b = document.querySelector(s).getBoundingClientRect(); return { top: b.top, bottom: b.bottom, width: b.width }; };
    return { players: r("#players"), board: r("#board"), tray: r(".tray"), status: r("#status"), w: innerWidth, h: innerHeight,
      wide: document.documentElement.scrollWidth, chips: [...document.querySelectorAll("#players .player")].map((p) => p.getBoundingClientRect().top) }; })()`);
  if (SHOTS) await phone.screenshot(`${SHOTS}/phone.png`);
  if (process.env.E2E_DEBUG) console.log(JSON.stringify(lay));
  check(lay.wide <= lay.w, "the page scrolls sideways on a phone");
  check(lay.status.bottom <= lay.players.top + 1 && lay.players.bottom <= lay.board.top + 1 && lay.board.bottom <= lay.tray.top + 1, "bar, players, board and tray are not in that order");
  check(lay.board.width >= lay.w - 1, "the board does not run from edge to edge");
  check(lay.tray.bottom <= lay.h, "the tray does not fit on the first screen");
  check(new Set(lay.chips.map(Math.round)).size === 1, "the players are not one strip");
  check(await phone.eval(`(() => { const d = document.querySelector("#dice"); return !d.children.length || d.getBoundingClientRect().left < 40; })()`), "mobile dice pill is not in the top-left corner");
  if (SHOTS) await phone.screenshot(`${SHOTS}/phone.png`);
  check(await phone.eval(`document.querySelector("#players").getAttribute("role") === "button" && document.querySelector("#players").getAttribute("aria-expanded") === "false"`), "mobile #players strip missing disclosure ARIA");
  await phone.eval(`document.querySelector("#players").click()`);
  check(await phone.eval(`getComputedStyle(document.querySelector("#players .p-race")).display !== "none" && document.querySelector("#players").getAttribute("aria-expanded") === "true"`), "a tap does not open the player cards");
  await phone.eval(`document.querySelector("#players").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }))`);
  check(await phone.eval(`!document.querySelector("#players").classList.contains("open") && document.querySelector("#players").getAttribute("aria-expanded") === "false"`), "Enter key does not collapse mobile player cards");
  // Phone trade bottom sheet: tapping cards and re-rendering must keep all card <img> nodes intact
  // and must not toggle an empty #toasts popover in the top layer.
  step = "phone trade";
  await playUntil(phone, (s) => s.mine && s.phase === "main");
  await phone.eval(`document.querySelector("#btn-trade").click()`);
  await phone.waitFor(`document.querySelector("#dlg-trade").open`, 6000, "the trade sheet on a phone");
  const tradeStable = await phone.eval(`(async () => {
    const imgsBefore = [...document.querySelectorAll("#offer-give img, #offer-get img")];
    const giveBtn = document.querySelector("#offer-give .pick-add:not(:disabled)");
    const wantBtn = document.querySelector("#offer-get .pick-add:not(:disabled)");
    if (giveBtn) giveBtn.click();
    if (wantBtn) wantBtn.click();
    const { renderTrade } = await import("/js/dialogs.js");
    renderTrade();
    const imgsAfter = [...document.querySelectorAll("#offer-give img, #offer-get img")];
    const toasts = document.querySelector("#toasts");
    const emptyPopoverOpen = !toasts.children.length && toasts.matches(":popover-open");
    return {
      count: imgsBefore.length,
      same: imgsBefore.length === 10 && imgsBefore.length === imgsAfter.length && imgsBefore.every((el, i) => el === imgsAfter[i]),
      emptyPopoverOpen,
      canSend: !document.querySelector("#offer-send").disabled,
    };
  })()`);
  if (SHOTS) await phone.screenshot(`${SHOTS}/phone-trade.png`);
  check(tradeStable.same, `phone trade recreated card images on tap (${JSON.stringify(tradeStable)})`);
  check(!tradeStable.emptyPopoverOpen, "empty #toasts popover opened over phone trade sheet");
  if (tradeStable.canSend) {
    await phone.eval(`document.querySelector("#offer-send").click()`);
    await phone.waitFor(`document.querySelectorAll("#offer-replies .reply").length > 0`, 6000, "bot trade replies rendered");
  }
  await phone.eval(`document.querySelector("#dlg-trade").close()`);
  // On a phone, triggering Undo shows a toast that must NEVER cover the Undo button in the top bar.
  step = "phone undo toast";
  await phone.eval(`document.querySelector("#toasts").replaceChildren()`);
  await phone.eval(`document.querySelector("#btn-undo").click()`);
  await phone.waitFor(`[...document.querySelectorAll("#toasts .toast")].some((t) => /Undid/i.test(t.textContent))`, 6000, "undo toast on phone");
  const undoClear = await phone.eval(`(() => {
    const b = document.querySelector("#btn-undo").getBoundingClientRect();
    const hit = document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2);
    const t = document.querySelector("#toasts").getBoundingClientRect();
    return {
      toastCoversUndo: !!hit?.closest("#toasts") || t.top < b.bottom,
      undoBottom: Math.round(b.bottom),
      toastTop: Math.round(t.top),
    };
  })()`);
  check(!undoClear.toastCoversUndo, `phone toast covered #btn-undo (${JSON.stringify(undoClear)})`);
  // No Coach setup on a phone must show zero pip-total numbers or heat shading on board spots.
  step = "phone no-coach setup";
  await newGame(phone, { mode: "solo", opponents: "3", level: "easy", experience: "nocoach", seed: "19" });
  await phone.waitFor(`document.querySelectorAll("#board .v-target").length > 0`, 8000, "setup spots on phone");
  check(await phone.eval(`document.querySelectorAll("#board .v-pips, #board .rb-chip, #board .v-target circle.ring.scored").length === 0`), "phone No Coach setup showed pip hints");
  if (SHOTS) await phone.screenshot(`${SHOTS}/phone-nocoach-setup.png`);
  // Server update notification: when the server's build ID changes, show a single persistent Refresh toast
  // cleanly below the top bar so active players can refresh at their own pace without losing their game.
  step = "server update notice";
  const upd = await phone.eval(`(async () => {
    const { noteServerBuild } = await import("/js/state.js");
    noteServerBuild("build-old");
    noteServerBuild("build-new");
    noteServerBuild("build-new");
    const items = [...document.querySelectorAll("#toasts .toast-update")];
    const b = document.querySelector("#btn-undo").getBoundingClientRect();
    const t = items[0]?.getBoundingClientRect();
    return {
      count: items.length,
      hasRefresh: !!items[0]?.querySelector(".t-act")?.textContent?.includes("Refresh"),
      belowUndo: !!t && t.top >= b.bottom,
    };
  })()`);
  check(upd.count === 1 && upd.hasRefresh && upd.belowUndo, `server update notice failed (${JSON.stringify(upd)})`);
  await phone.eval(`document.querySelector("#toasts .toast-update .t-x").click()`);
  await phone.waitFor(`document.querySelectorAll("#toasts .toast-update").length === 0`, 4000, "update notice dismissed");
  check(phone.errors.length === 0, "phone page errors: " + phone.errors.join(" | "));

  console.log("ok: solo, hint, reload, saved games, replay, pass and play, take-backs, online, no bot offers, six players, phone");
} catch (e) {
  console.error("FAILED " + e.message);
  if (page && page.errors.length) console.error("page errors: " + page.errors.join(" | "));
  if (SHOTS && page) await page.screenshot(`${SHOTS}/failed.png`).catch(() => {});
  process.exitCode = 1;
} finally {
  if (guest) await guest.close();
  if (phone) await phone.close();
  if (page) await page.close();
}
