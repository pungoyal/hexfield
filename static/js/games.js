// Beyond one live game: saved games, your progress, the replay viewer, online lobbies
// and pass-and-play.

import { apply, enter, enterLive, pump, syncExperienceUI } from "./app.js";
import { clearGlow, fitBoard, glowCompare } from "./board.js";
import { setStudy } from "./coach.js";
import { openNewGame } from "./dialogs.js";
import { modal, toast } from "./effects.js";
import { fmtWhen, replayStep, sparkPoints } from "./logic.js";
import { listOfflineRecords, offline } from "./offline.js";
import { G, S, api, els, prefs, session, setSession } from "./state.js";
import { human, plain, short, symbol } from "./text.js";
import { renderTrophyShelf } from "./trophies.js";
import { $, $$, esc, onThisComputer, pc, save, setHTML, sleep, store } from "./util.js";

// ------------------------------------------------------------------ saved games
let tab = "saved";

const syncedOfflineKey = () => `syncedOfflineIds.${G.me?.user?.id ?? G.me?.user?.name ?? "default"}`;

async function offlineSyncBanner(serverGames) {
  if (offline.active || !G.me?.accounts || !G.me?.host) return "";
  try {
    const local = await listOfflineRecords();
    if (!local.length) return "";
    const synced = new Set(store(syncedOfflineKey(), []));
    const onServer = new Set((serverGames || []).map((g) => g.id));
    const pending = local.filter((r) => typeof r?.text === "string" && r.text.trim().startsWith("{") && !synced.has(r.id) && !onServer.has(r.id));
    if (!pending.length) return "";
    return `<div class="sync-banner"><span><b>${pending.length}</b> offline game${pending.length === 1 ? "" : "s"} saved on this device</span><button class="btn primary" type="button" data-do="sync-offline">Sync to account</button></div>`;
  } catch {
    return "";
  }
}

export async function openGames(which = tab) {
  tab = which;
  const dlg = $("#dlg-games");
  if (!dlg.open) modal(dlg);
  for (const b of $$(".tab", dlg)) b.setAttribute("aria-selected", String(b.id === `tab-${tab}`));
  const body = $("#games-body");
  body.innerHTML = `<p class="coach-note">Loading…</p>`;
  try {
    if (tab === "saved") {
      const res = await api("games"), n = res.other_versions || 0;
      const scope = offline.active ? `<p class="coach-note">Offline mode — games are saved locally on this device.</p>` : "";
      const syncHtml = await offlineSyncBanner(res.games);
      body.innerHTML = scope + syncHtml + savedHTML(res.games) + (n ? `<p class="coach-note">${n} saved game${n === 1 ? " was" : "s were"} written by another version of Hexfield and can't be opened by this one. ${n === 1 ? "It is" : "They are"} still ${offline.active ? "in this browser" : "on the server's disk"}.</p>` : "");
    } else body.innerHTML = progressHTML(await api("stats"));
  } catch (e) {
    body.innerHTML = `<p class="coach-note">${esc(e.message)}</p>`;
  }
}

// what "delete the unfinished games" may touch: never the game on the table (during a replay
// S is the replayed game, so ask the session), and never an online game others may be sitting in
const isStale = (g) => !g.result && g.id !== (live?.gid ?? session.gid) && g.mode !== "online";

function savedHTML(games) {
  if (!games.length) return `<p class="coach-note">No saved games yet. Every game you play is saved as you go, so you can close the window and pick it up later.</p>`;
  const rows = games.map((g) => {
    const res = g.result;
    const who = g.players.map((p, i) => `<span class="${res && res.winner === i ? "won" : ""}" style="color:${pc(i)}">${esc(p.name)}</span>`).join(", ");
    const state = res ? `${esc(g.players[res.winner].name)} won · ${res.rounds} rounds`
      : `<b>in play</b> · round ${g.round || 0}`;
    const acc = g.coach ? `${Math.round(g.coach.accuracy)}%` : "";
    const kind = { solo: "", hotseat: "pass and play", online: "online" }[g.mode] || "";
    // what tells two games apart: how strong the bots were, the seed, the options
    const level = g.players.find((p) => p.kind === "bot")?.level;
    const meta = [level && `${level} bots`, g.seed != null && `seed ${g.seed}`, g.options?.dice === "balanced" && "balanced dice",
      g.options?.layout === "beginner" && "beginner board"].filter(Boolean).join(" · ");
    return `<tr data-id="${g.id}">
      <td class="muted nowrap">${fmtWhen(g.updated)}</td>
      <td>${who}${kind ? ` <span class="p-tag">${kind}</span>` : ""}${g.players.length > 4 ? ` <span class="p-tag">large board</span>` : ""}${meta ? `<span class="g-meta">${esc(meta)}</span>` : ""}</td>
      <td>${state}</td><td class="num" title="Your accuracy in this game">${acc}</td>
      <td class="row-actions">
        ${res ? "" : `<button class="btn primary" data-do="resume">Resume</button>`}
        <button class="btn" data-do="replay" ${g.moves ? "" : "disabled"}>Replay</button>
        ${offline.active
          ? `<button class="btn ghost" data-do="export" title="Save this game as a file">Export</button>`
          : `<a class="btn ghost" href="/api/export?id=${g.id}" download="hexfield-${g.id}.json" title="Save this game as a file">Export</a>`}
        <button class="btn ghost danger" data-do="delete" aria-label="Delete this game">Delete</button>
      </td></tr>`;
  }).join("");
  // games left unfinished pile up: one button clears them (never the one on the table now)
  const stale = games.filter(isStale).length;
  const tools = stale > 1 ? `<div class="games-tools"><button class="btn ghost danger" data-do="clear" data-n="${stale}">Delete ${stale} unfinished games</button></div>` : "";
  return `<div class="table-scroll"><table class="info-table games-table"><thead><tr><th>Last played</th><th>Players</th><th>State</th><th>Accuracy</th><th></th></tr></thead><tbody>${rows}</tbody></table></div>${tools}`;
}

// accuracy game by game, and where the points go (or the Kid Sticker Shelf in Kid Mode)
function progressHTML(st) {
  if (prefs.minimal) return renderTrophyShelf();
  const games = st.games;
  if (!games.length) return `<p class="coach-note">Finish a game and your progress shows up here: accuracy over time, and which kinds of decision cost you the most.</p><h3 style="margin-top:16px">Stickers &amp; Milestones</h3>${renderTrophyShelf()}`;
  const rated = games.filter((g) => g.accuracy !== null);
  const mean = (xs) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : 0);
  const recent = rated.slice(-5), before = rated.slice(-10, -5);
  const trend = recent.length && before.length ? mean(recent.map((g) => g.accuracy)) - mean(before.map((g) => g.accuracy)) : null;
  const W = 640, H = 160;
  const AX = 42; // room for the axis labels on the left
  const pts = sparkPoints(rated.map((g) => g.accuracy), W - AX, H, 40, 100).map(([x, y]) => [x + AX, y]);
  const targetY = sparkPoints([85], W, H, 40, 100)[0][1];
  const chart = rated.length < 2 ? "" : `<svg class="spark" viewBox="0 0 ${W} ${H}" role="img" aria-label="Accuracy in each of your last ${rated.length} games: ${rated.map((g) => Math.round(g.accuracy) + "%").join(", ")}">
      ${[50, 75, 100].map((v) => { const y = sparkPoints([v], W, H, 40, 100)[0][1]; return `<line class="grid" x1="${AX}" x2="${W}" y1="${y}" y2="${y}"/><text class="axis" x="4" y="${y + 3}">${v}%</text>`; }).join("")}
      <line class="target" x1="${AX}" x2="${W}" y1="${targetY}" y2="${targetY}"/><text class="axis target-lbl" x="4" y="${targetY + 3}">85%</text>
      <polyline class="line" points="${pts.map((p) => p.join(",")).join(" ")}"/>
      ${pts.map(([x, y], i) => `<circle class="${rated[i].won ? "won" : ""}" cx="${x}" cy="${y}" r="4.5"><title>${fmtWhen(rated[i].when)}: ${Math.round(rated[i].accuracy)}% accuracy, ${rated[i].won ? "won" : "lost"}</title></circle>`).join("")}
    </svg><p class="muted spark-key">Accuracy per game, oldest to newest. Filled dots are wins · dashed line is 85% target.</p>`;
  const groups = Object.entries(st.groups).sort((a, b) => b[1].lost - a[1].lost);
  const top = Math.max(0.001, ...groups.map(([, t]) => t.lost));
  const lead = groups[0];
  const focus = lead && lead[1].lost >= 0.2 ? `<div class="coach-focus"><span class="cf-tag">Coach focus</span><p>Your biggest leak is <b>${esc(lead[0])}</b> — <b>${lead[1].lost.toFixed(1)}</b> fame given up across ${lead[1].n} decisions (${Math.round(lead[1].accuracy)}% accuracy, ${lead[1].per.toFixed(2)} each).</p></div>` : "";
  const rows = groups.map(([k, t], idx) => `<tr class="${idx === 0 ? "top-leak" : ""}"><td>${esc(k)}${idx === 0 ? ` <span class="roi-tag">Top ROI</span>` : ""}</td><td class="num">${t.n}</td><td class="num">${Math.round(t.accuracy)}%</td>
      <td class="num">${t.per.toFixed(3)}</td><td class="num"><b>${t.lost.toFixed(1)}</b></td>
      <td class="bar-cell"><span class="bar"><i style="width:${(100 * t.lost) / top}%"></i></span></td></tr>`).join("");
  return `<div class="stat-tiles">
      <div><b>${games.length}</b><span>finished game${games.length === 1 ? "" : "s"}</span></div>
      <div><b>${Math.round((100 * st.won) / games.length)}%</b><span>won (${st.won})</span></div>
      <div><b>${rated.length ? Math.round(mean(rated.map((g) => g.accuracy))) + "%" : "–"}</b><span>average accuracy</span></div>
      <div><b>${rated.length ? mean(rated.map((g) => g.lost)).toFixed(1) : "–"}</b><span>fame given up per game</span></div>
      ${trend === null ? "" : `<div><b class="${trend >= 0 ? "up" : "down"}">${trend >= 0 ? "+" : "−"}${Math.abs(trend).toFixed(0)}</b><span>last 5 games against the 5 before</span></div>`}
    </div>${focus}${chart}
    ${rows ? `<h3>Where the points go</h3>
    <div class="table-scroll"><table class="info-table"><thead><tr><th>Kind of decision</th><th>Decisions</th><th>Accuracy</th><th>Lost each</th><th>Lost in all</th><th></th></tr></thead><tbody>${rows}</tbody></table></div>
    <p class="muted">Lost = the fame your choices gave up against the engine's best line (1.00 is about one village), summed over your finished solo games. The top row is where practice pays most.</p>` : ""}
    <h3 style="margin-top:18px">Stickers &amp; Milestones</h3>${renderTrophyShelf()}`;
}

async function onGamesClick(e) {
  const t = e.target.closest(".tab");
  if (t) return openGames(t.id.replace("tab-", ""));
  const b = e.target.closest("[data-do]");
  if (!b) return;
  const id = b.closest("tr")?.dataset.id;
  try {
    if (b.dataset.do === "sync-offline") {
      b.disabled = true;
      b.textContent = "Syncing…";
      const key = syncedOfflineKey();
      const [local, serverRes] = await Promise.all([listOfflineRecords(), api("games").catch(() => ({ games: [] }))]);
      const synced = new Set(store(key, []));
      const onServer = new Set((serverRes?.games || []).map((g) => g.id));
      let ok = 0, failed = 0;
      try {
        for (const rec of local) {
          if (synced.has(rec.id) || onServer.has(rec.id)) {
            if (onServer.has(rec.id)) synced.add(rec.id);
            continue;
          }
          if (typeof rec?.text !== "string" || !rec.text.trim().startsWith("{")) { failed++; continue; }
          try {
            const res = await fetch("/api/import", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: `{"record":${rec.text}}`,
            });
            if (res.ok) { synced.add(rec.id); save(key, [...synced]); ok++; }
            else failed++;
          } catch {
            failed++;
          }
        }
      } finally {
        save(key, [...synced]);
      }
      if (ok && !failed) toast(`Synced ${ok} offline game${ok === 1 ? "" : "s"}`, "Now available in your account saves.", "var(--good)", 2800);
      else if (ok && failed) toast(`Synced ${ok} game${ok === 1 ? "" : "s"}`, `${failed} couldn't be imported.`, "var(--warn)", 3200);
      else if (failed) toast("Couldn't sync offline games", `${failed} save${failed === 1 ? "" : "s"} failed to import.`, "var(--worst)", 3200);
      else toast("Nothing new to sync", "", "var(--muted)", 2200);
      return openGames("saved");
    }
    if (b.dataset.do === "clear") {
      if (b.dataset.sure !== "1") { b.dataset.sure = "1"; b.textContent = `Really delete ${b.dataset.n} games?`; return; }
      b.disabled = true;
      for (const g of (await api("games")).games) if (isStale(g)) await api("delete", { id: g.id });
      return openGames("saved");
    }
    if (b.dataset.do === "resume") {
      leaveReplay();
      const st = await api("resume", { id });
      $("#dlg-games").close();
      enterLive(st);
    } else if (b.dataset.do === "replay") {
      $("#dlg-games").close();
      await openReplay(id);
    } else if (b.dataset.do === "export") {
      const exp = await api("export", undefined, { id });
      const blob = new Blob([exp.text], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = exp.filename || `hexfield-${id}.json`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } else if (b.dataset.do === "delete") {
      if (b.dataset.sure !== "1") { b.dataset.sure = "1"; b.textContent = "Really delete?"; return; }
      await api("delete", { id });
      if (S?.gid === id && !session.replay) {
        setSession(null, {}, null);
        if (offline.active) { $("#dlg-games").close(); openNewGame(false); return; }
        location.search = "";
        return;
      }
      openGames("saved");
    }
  } catch (err) {
    toast("Couldn't do that", err.message, "var(--worst)");
  }
}

async function importGame(file) {
  try {
    const text = await file.text();
    JSON.parse(text); // a clear message for a file that isn't JSON
    if (offline.active) {
      await api("import", { raw_record: text });
    } else {
      // the file's own text goes to the server: JSON.parse would round its seed and dice
      // (numbers past 2**53) and the game would no longer replay
      const res = await fetch("/api/import", { method: "POST", headers: { "Content-Type": "application/json" }, body: `{"record":${text}}` });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
    }
    toast("Game imported", "It is in your saved games.", "var(--good)");
    openGames("saved");
  } catch (e) {
    toast("Couldn't import that file", e.message, "var(--worst)");
  }
}

// ------------------------------------------------------------------ replay
let playing = null;   // autoplay timer
let live = null;      // the session to return to when the replay closes
let sliding = false;  // true only while actively dragging #rp-slider

export async function openReplay(id, k = 0) {
  if (!session.replay) live = { gid: session.gid, tokens: session.tokens, seat: session.seat };
  setStudy(false);
  stopPlaying();
  for (const d of $$("dialog[open]")) d.close();
  session.replay = { id, k, seat: null, reveal: false };
  try {
    const st = await replayFetch(k, 0);
    enter(st);
    session.replay.seat = st.human;
    // start at the first decision rather than an empty board
    renderReplay();
  } catch (e) {
    session.replay = null;
    toast("Couldn't open that replay", e.message, "var(--worst)");
  }
}

function replayFetch(k, since) {
  const r = session.replay;
  const q = { id: r.id, k, since };
  if (r.seat !== null) q.seat = r.seat;
  if (r.reveal) q.reveal = 1;
  return api("replay", undefined, q);
}

// one move forward is animated like live play; anything else redraws the position
export async function replayGo(k, { redraw = false } = {}) {
  const r = session.replay;
  if (!r || !S?.replay || r.loading) return;
  k = Math.max(0, Math.min(S.replay.total, k));
  if (k === r.k && !redraw) return;
  r.loading = true;
  try {
    const forward = !redraw && k === r.k + 1;
    const st = await replayFetch(k, forward ? G.evCount : 0);
    if (!session.replay) return;
    if (!forward) st.reset_log = true;
    r.k = st.replay.k;
    apply(st, !forward);
  } catch (e) {
    stopPlaying();
    toast("Replay", e.message, "var(--worst)");
  } finally {
    r.loading = false;
  }
}

function stopPlaying() { clearInterval(playing); playing = null; }

function togglePlay() {
  if (playing) return void (stopPlaying(), renderReplay());
  if (S.replay.k >= S.replay.total) return void replayGo(0, { redraw: true });
  playing = setInterval(() => {
    if (!session.replay || S.replay.k >= S.replay.total) { stopPlaying(); renderReplay(); return; }
    replayGo(session.replay.k + 1);
  }, 650);
  renderReplay();
}

export function leaveReplay() {
  if (!session.replay) return false;
  stopPlaying();
  session.replay = null;
  $("#replay-bar").hidden = true;
  document.body.classList.remove("replaying");
  if (live) setSession(live.gid, live.tokens, live.seat);
  live = null;
  fitBoard(true);
  return true;
}

async function closeReplay() {
  leaveReplay();
  try {
    const st = await api("board");
    if (st.nogame || st.join) throw new Error("no live game");
    enterLive(st);
  } catch {
    openNewGame(false);
  }
}

async function branchHere() {
  const r = session.replay;
  try {
    const st = await api("branch", { id: r.id, entry: S.replay.entry });
    leaveReplay();
    enter(st);
    toast("Playing on from here", "A new game: same board and dice, your choices. The original is untouched.", "var(--good)", 5000);
    pump();
  } catch (e) {
    toast("Couldn't start from here", e.message, "var(--worst)");
  }
}

export function renderReplay() {
  const bar = $("#replay-bar");
  const rp = session.replay && S?.replay;
  const changed = bar.hidden === !!rp;
  bar.hidden = !rp;
  document.body.classList.toggle("replaying", !!rp);
  if (changed) fitBoard(false);
  if (!rp) return;
  const { k, total, marks, decision } = rp;
  const slider = $("#rp-slider");
  slider.max = total;
  if (!sliding) slider.value = k;
  slider.setAttribute("aria-valuetext", `move ${k} of ${total}`);
  const ticks = $("#rp-ticks");
  if (ticks && total > 0) {
    setHTML(ticks, (marks || []).map((m) => `<i class="tk ${m.verdict ? `v-${m.verdict}` : ""}" style="left:${((100 * m.k) / total).toFixed(2)}%"></i>`).join(""));
  }
  $("#rp-pos").textContent = `move ${k} of ${total} · ${S.round ? `round ${S.round}` : "setup"}`;
  $("#rp-first").disabled = $("#rp-prev").disabled = k === 0;
  $("#rp-last").disabled = $("#rp-next").disabled = k === total;
  $("#rp-prevd").disabled = !marks.some((m) => m.k < k);
  $("#rp-nextd").disabled = !marks.some((m) => m.k > k);
  $("#rp-play").textContent = playing ? "Pause" : k >= total ? "Restart" : "Play";
  $("#rp-reveal").checked = !!session.replay.reveal;
  // the other hands stay hidden until the game is over, from the host too
  $("#rp-reveal").parentElement.hidden = !rp.finished;
  // "Play on" only makes sense for a seat that can still move
  $("#rp-branch").hidden = S.phase === "game_over";
  // the decision made at this point, with the coach's verdict
  const out = $("#coach-out");
  clearGlow();
  if (!decision) { if (out.dataset.replay) { out.replaceChildren(); delete out.dataset.replay; } return; }
  const rv = decision.review;
  out.dataset.replay = "1";
  const name = S.players[S.human].name;
  const who = name === "You" ? "Your" : `${name}'s`;
  const html = rv ? `<div class="rp-decision v-${rv.verdict}">
      <p class="coach-note">${esc(who)} decision here</p>
      <p><span class="vd vd-${rv.verdict}">${symbol(rv.verdict)} ${rv.verdict}</span> <b>${esc(short(rv.label))}</b>${rv.delta >= 0.05 ? ` <span class="loss-n">−${rv.delta.toFixed(2)}</span>` : ""}</p>
      ${rv.forced ? "" : rv.delta < 0.05 ? `<p class="muted">The engine agrees.</p>` : `<p class="muted">Engine: ${esc(human(rv.best))}</p>`}
      <button class="btn ghost" id="rp-hint">What else was there?</button></div>`
    : `<div class="rp-decision"><p class="coach-note">${esc(who)} decision here</p><p><b>${esc(plain(decision.label)) || "a move"}</b> <span class="muted">(not reviewed)</span></p>
      <button class="btn ghost" id="rp-hint">What would the engine do?</button></div>`;
  if (setHTML(out, html)) out.dataset.replay = "1";
  if (rv && els.glow) glowCompare(rv.best_action, rv.action);
}

async function replayHint() {
  const r = session.replay;
  const box = $("#coach-out");
  try {
    const h = (await api("replay_hint", undefined, { id: r.id, k: r.k, seat: r.seat })).hint;
    const list = (h.options || []).map((o, i) => `<li class="opt"><span class="loss ${i === 0 ? "best" : o.loss < 0.5 ? "near" : "far"}">${i === 0 ? "best" : "−" + o.loss.toFixed(2)}</span><span>${esc(human(o.text))}</span><span></span></li>`).join("");
    box.insertAdjacentHTML("beforeend", list ? `<ol class="opts">${list}</ol>` : `<p class="coach-note">Nothing to choose between here.</p>`);
    $("#rp-hint")?.remove();
  } catch (e) {
    toast("No hint here", e.message, "var(--muted)", 2500);
  }
}

// keys while a replay is on screen; true if the key was used
export function replayKey(e) {
  if (!session.replay || !S?.replay) return false;
  const k = session.replay.k, rp = S.replay;
  const jump = (dir) => {
    const ks = rp.marks.map((m) => m.k).filter((x) => (dir > 0 ? x > k : x < k));
    if (ks.length) replayGo(dir > 0 ? Math.min(...ks) : Math.max(...ks), { redraw: true });
  };
  switch (replayStep(e)) {
    case "next": stopPlaying(); replayGo(k + 1); break;
    case "prev": stopPlaying(); replayGo(k - 1, { redraw: true }); break;
    case "first": stopPlaying(); replayGo(0, { redraw: true }); break;
    case "last": stopPlaying(); replayGo(rp.total, { redraw: true }); break;
    case "nextd": stopPlaying(); jump(1); break;
    case "prevd": stopPlaying(); jump(-1); break;
    case "play": togglePlay(); break;
    case "close": closeReplay(); break;
    default: return false;
  }
  return true;
}

// ------------------------------------------------------------------ online: joining and the lobby
export function openJoin(st) {
  const dlg = $("#dlg-join");
  const list = st.players.map((p, i) => `<li><span class="dot" style="background:${pc(i)}"></span>${p.open ? `<i class="muted">open seat</i>` : esc(p.name)}${p.bot ? ` <span class="p-tag">bot</span>` : ""}</li>`).join("");
  $("#join-body").innerHTML = st.full
    ? `<p>This game is full, or you joined it from another browser.</p><ul class="seat-list">${list}</ul>`
    : `<p class="muted">You have been invited to a game.</p><ul class="seat-list">${list}</ul>`;
  const named = !!G.me?.user; // an account plays under its own name
  $("#form-join").elements.name.closest("label").hidden = st.full || named;
  $("#join-ok").textContent = st.full ? "Start my own game" : named ? `Join as ${G.me.user.name}` : "Join";
  $("#form-join").elements.name.required = !st.full && !named;
  const watchBtn = $("#join-watch");
  if (watchBtn) {
    watchBtn.hidden = false;
    watchBtn.onclick = async () => {
      dlg.close();
      setSession(session.gid, {}, null, true);
      try { enterLive(await api("board")); } catch (e) { toast("Couldn't watch", e.message, "var(--worst)"); }
    };
  }
  dlg.dataset.full = st.full ? "1" : "";
  modal(dlg);
}

async function onJoinClose() {
  const dlg = $("#dlg-join");
  if (dlg.dataset.full) { setSession(null, {}, null); history.replaceState(null, "", location.pathname); return openNewGame(false); }
  try {
    const st = await api("join", { name: $("#form-join").elements.name.value });
    enter(st);
    pump();
  } catch (e) {
    toast("Couldn't join", e.message, "var(--worst)");
    try { openJoin(await api("board")); } catch { openNewGame(false); }
  }
}

export function renderLobby() {
  const box = $("#lobby");
  const on = !!S?.lobby && !session.replay;
  box.hidden = !on;
  if (!on) return;
  const host = S.human === S.players.findIndex((p) => !p.bot);
  const origin = S.lan && onThisComputer() ? `http://${S.lan}:${location.port}` : location.origin;
  const link = `${origin}/?g=${S.gid}`;
  const watchLink = `${origin}/?g=${S.gid}&watch=1`;
  const reach = onThisComputer() && !S.lan;
  setHTML(box, `<h2>Waiting for players</h2>
    <ul class="seat-list">${S.players.map((p, i) => `<li><span class="dot" style="background:${pc(i)}"></span>${p.open ? `<i class="muted">open seat…</i>` : esc(p.name)}${p.bot ? ` <span class="p-tag">bot</span>` : i === S.human ? ` <span class="p-tag">you</span>` : ""}</li>`).join("")}</ul>
    <p class="muted">Send players this invite link:</p>
    <div class="invite"><input readonly value="${esc(link)}" aria-label="Invite link" id="invite-link"><button class="btn" id="invite-copy">Copy</button><button class="btn ghost" id="watch-copy" data-watch="${esc(watchLink)}" title="Copy a read-only spectator link (all hands stay hidden)">Watch link</button></div>
    ${reach ? `<p class="muted warn-note">Other devices can't reach this address. Stop the server and start it with <code>hexfield-web --lan</code>.</p>` : ""}
    ${host ? `<div class="dlg-actions"><button class="btn primary" id="lobby-start" title="Bots take the seats nobody has joined">Start now with bots in the open seats</button></div>` : `<p class="muted">The game starts when every seat is taken.</p>`}`);
}

async function onLobbyClick(e) {
  if (e.target.id === "invite-copy") {
    const link = $("#invite-link").value;
    try { await navigator.clipboard.writeText(link); toast("Link copied", "", "var(--muted)", 1800); } catch { $("#invite-link").select(); }
  } else if (e.target.id === "watch-copy") {
    const link = e.target.dataset.watch;
    try { await navigator.clipboard.writeText(link); toast("Spectator link copied", "Anyone with it can watch live (hands stay hidden).", "var(--muted)", 2400); } catch { /* ignore */ }
  } else if (e.target.id === "lobby-start") {
    try { apply(await api("start", {})); pump(); } catch (err) { toast("Couldn't start", err.message, "var(--worst)"); }
  }
}

// ------------------------------------------------------------------ pass and play
// The screen goes dark between two people: the next player confirms before their cards show.
export async function passDevice(seat) {
  const dlg = $("#dlg-pass");
  const name = S.players[seat].name;
  for (const d of $$("dialog[open]")) if (d !== dlg) d.close();
  $("#pass-title").textContent = `Pass the screen to ${name}`;
  $("#pass-sub").textContent = S.pending_offer || (S.my_offer && S.actor !== seat) ? `${name} has a trade offer to answer.`
    : S.phase === "discard" ? `${name} has to discard.` : S.phase === "special_build" ? `${name} may build.` : `It is ${name}'s move.`;
  $("#pass-ok").textContent = `I am ${name}`;
  $("#pass-ok").style.setProperty("--pc", pc(seat));
  document.body.classList.add("curtained");
  modal(dlg);
  await new Promise((resolve) => { $("#pass-ok").onclick = resolve; });
  setSession(session.gid, session.tokens, seat);
  // Family Table: switch automatically between Kid Mode and Full Mode per human seat when configured
  const fam = !prefs.kidProfile ? store("familySeats", {})?.[session.gid] : null;
  if (fam && typeof fam[seat] === "boolean") {
    prefs.minimal = fam[seat];
    save("minimal", prefs.minimal);
    syncExperienceUI(false);
  }
  try {
    G.evCount = 0;
    const st = await api("board");
    enter(st);
  } catch (e) {
    toast("Server error", e.message, "var(--worst)");
    await sleep(1000);
  }
  dlg.close();
  document.body.classList.remove("curtained");
  fitBoard(false);
}

// ------------------------------------------------------------------ wiring
export function wireGames() {
  $("#btn-games").onclick = () => openGames();
  $("#new-saved").onclick = () => { $("#dlg-new").close("saved"); openGames("saved"); };
  $("#dlg-games").addEventListener("click", onGamesClick);
  $("#games-new").onclick = () => { $("#dlg-games").close(); openNewGame(!!S); };
  $("#dlg-games").addEventListener("close", () => { if (!S && !$("#dlg-new").open && !session.replay) openNewGame(false); });
  $("#games-import").onchange = (e) => { if (e.target.files[0]) importGame(e.target.files[0]); e.target.value = ""; };
  $("#form-join").addEventListener("submit", () => setTimeout(onJoinClose));
  $("#dlg-join").addEventListener("cancel", (e) => e.preventDefault());
  $("#dlg-pass").addEventListener("cancel", (e) => e.preventDefault());
  $("#lobby").addEventListener("click", onLobbyClick);
  const go = (fn) => () => { stopPlaying(); fn(); };
  $("#rp-first").onclick = go(() => replayGo(0, { redraw: true }));
  $("#rp-last").onclick = go(() => replayGo(S.replay.total, { redraw: true }));
  $("#rp-prev").onclick = go(() => replayGo(session.replay.k - 1, { redraw: true }));
  $("#rp-next").onclick = go(() => replayGo(session.replay.k + 1));
  $("#rp-prevd").onclick = () => replayKey({ key: "[" });
  $("#rp-nextd").onclick = () => replayKey({ key: "]" });
  $("#rp-play").onclick = togglePlay;
  $("#rp-close").onclick = closeReplay;
  $("#rp-branch").onclick = branchHere;
  const slider = $("#rp-slider");
  slider.oninput = (e) => { stopPlaying(); replayGo(Number(e.target.value), { redraw: true }); };
  slider.addEventListener("pointerdown", () => { sliding = true; });
  for (const ev of ["pointerup", "pointercancel"]) slider.addEventListener(ev, () => { sliding = false; });
  $("#rp-reveal").onchange = (e) => { session.replay.reveal = e.target.checked; replayGo(session.replay.k, { redraw: true }); };
  $("#coach-out").addEventListener("click", (e) => { if (e.target.id === "rp-hint") replayHint(); });
}
