// The SVG board: tiles, pieces, click targets, highlights and hover tips.

import { act, render } from "./app.js";
import { BANDIT, boardDefs, compassRose, dockBadge, f1, hexPoints, terrain, tokenArt, townArt, trailArt, villageArt } from "./art.js";
import { calm, placeToasts } from "./effects.js";
import { resetKeyCaches, setObvious } from "./keys.js";
import { boardBox, stageViewBox } from "./logic.js";
import { B, DESKTOP_MQ, G, S, coachEnabled, els, legal, myDecision, prefs } from "./state.js";
import { edgeLine, resetBoardCaches as resetTextCaches, trailsToward, spotName } from "./text.js";
import { $, RES, esc, pc, resIcon, svg } from "./util.js";

// ------------------------------------------------------------------ board
export function buildBoard() {
  const board = $("#board");
  board.replaceChildren();
  const R = B.radius;
  // just the island and its docks: the sea is the panel behind (and fills whatever is left over)
  const box = boardBox(B.vertices);
  els.box = box;
  els.targetSig = null;
  cam.zoom = 1;
  cam.panX = 0;
  cam.panY = 0;
  cam.cur = null;
  board.setAttribute("viewBox", `${box.x} ${box.y} ${box.w} ${box.h}`);
  resetTextCaches();
  resetKeyCaches();
  svg("defs", {}, board).innerHTML = boardDefs();
  svg("rect", { x: -6000, y: -6000, width: 12000, height: 12000, fill: "url(#waves)", "pointer-events": "none" }, board);
  const gChart = svg("g", { class: "chart-lines", "pointer-events": "none" }, board);
  const maxR = Math.max(box.w, box.h) * 0.56;
  for (let i = 0; i < 6; i++) {
    const a = (Math.PI / 6) * i;
    svg("line", {
      class: "rhumb",
      x1: f1(box.cx - Math.cos(a) * 1800), y1: f1(box.cy - Math.sin(a) * 1800),
      x2: f1(box.cx + Math.cos(a) * 1800), y2: f1(box.cy + Math.sin(a) * 1800),
    }, gChart);
  }
  for (const k of [0.82, 0.96, 1.12, 1.32]) {
    svg("circle", { class: "bathy", cx: f1(box.cx), cy: f1(box.cy), r: f1(maxR * k) }, gChart);
  }
  const rose = svg("g", { class: "compass", transform: `translate(${f1(box.x + 56)} ${f1(box.y + box.h - 56)})` }, gChart);
  rose.innerHTML = compassRose();

  const hexPts = (cx, cy, k = 1) => hexPoints(cx, cy, R * k);

  // the coast: oversized hexes merge into one outline, from open water in to dry sand
  const gCoast = svg("g", { class: "coast" }, board);
  for (const [cls, k] of [["shelf", 1.5], ["shallow", 1.3], ["foam", 1.17], ["beach", 1.115], ["sand", 1.04]]) {
    const g = svg("g", { class: cls }, gCoast);
    for (const h of B.hexes) svg("polygon", { points: hexPts(h.x, h.y, k) }, g);
  }

  // Drop a broken tile/dock <image> so the underlying gradient fallback shows cleanly (no inline onerror under strict CSP)
  if (!board.dataset.imgErrWired) {
    board.dataset.imgErrWired = "1";
    board.addEventListener("error", (ev) => { if (ev.target.tagName === "image") ev.target.remove(); }, true);
  }
  // docks (under the tiles so the jetties tuck in)
  const gDocks = svg("g", { class: "docks" }, board);
  for (const dock of B.docks) {
    const [a, b] = dock.v.map((v) => B.vertices[v]);
    const mx = (a.x + b.x) / 2, my = (a.y + b.y) / 2;
    const len = Math.hypot(mx - box.cx, my - box.cy);
    const bx = mx + ((mx - box.cx) / len) * 36, by = my + ((my - box.cy) / len) * 36;
    for (const v of [a, b]) {
      const at = { x1: f1(v.x + (bx - v.x) * 0.12), y1: f1(v.y + (by - v.y) * 0.12), x2: f1(bx), y2: f1(by) };
      svg("line", { class: "jetty-shadow", ...at, transform: "translate(1.5 3)" }, gDocks);
      svg("line", { class: "jetty", ...at }, gDocks);
      svg("line", { class: "jetty-planks", ...at }, gDocks);
    }
    const g = svg("g", { class: `dock-badge${dock.kind === "any" ? " any" : ""}`, "data-dock": dock.kind, transform: `translate(${bx.toFixed(1)} ${by.toFixed(1)})` }, gDocks);
    g.innerHTML = dockBadge(dock.kind);
    const title = svg("title", {}, g);
    title.textContent = dock.kind === "any" ? "3:1 dock — any resource" : `2:1 ${dock.kind} dock`;
  }

  // the shadow the island's tiles throw on the sand
  const gShade = svg("g", { class: "tile-shade" }, board);
  for (const h of B.hexes) svg("polygon", { points: hexPts(h.x, h.y + 4.5, 1) }, gShade);

  // tiles: each one a small painted landscape
  const gTiles = svg("g", { class: "tiles" }, board);
  els.hex = B.hexes.map((h, i) => {
    const g = svg("g", { class: `hex-tile t-${h.res || "badlands"}`, "data-h": i, transform: `translate(${h.x} ${h.y}) scale(${R / 60})` }, gTiles);
    g.innerHTML = terrain(h, i);
    return g;
  });
  // number tokens sit above every landscape, so a tall tree never hides a neighbour's number
  const gTokens = svg("g", { class: "tokens" }, board);
  els.token = B.hexes.map((h) => {
    if (!h.num) return null;
    const tk = svg("g", { class: "token" + (h.num === 6 || h.num === 8 ? " hot" : ""), transform: `translate(${h.x} ${h.y + 6})` }, gTokens);
    tk.innerHTML = tokenArt(h.num, h.pips);
    return tk;
  });

  els.trails = svg("g", { class: "trails" }, board);
  els.pieces = svg("g", { class: "pieces" }, board);
  els.bandit = svg("g", { class: "bandit" }, board);
  els.bandit.innerHTML = BANDIT;
  els.targets = svg("g", { class: "targets" }, board);
  els.keys = svg("g", { class: "keys" }, board);
  els.glow = svg("g", { class: "glow" }, board);
  els.fx = svg("g", { class: "fx" }, board);
  els.trailEls = {};
  els.pieceEls = {};
  els.hexPts = hexPts;
  els.hexVerts = B.hexes.map((_, h) => B.vertices.flatMap((v, i) => ((v.hexes || []).includes(h) ? [i] : [])));
  fitBoard(false);
}

// ------------------------------------------------------------------ full-bleed stage & camera
// On desktop (>=900px) the ocean fills the entire viewport and the SVG viewBox frames the
// island cleanly inside the unobstructed sea stage between the floating HUD panels.
// User-initiated zoom (wheel / + / -) and drag-to-pan (when zoomed) stay strictly opt-in.
const cam = { zoom: 1, panX: 0, panY: 0, cur: null, anim: 0, lastPads: { top: 0, right: 0, bottom: 0, left: 0 }, dragged: false };

function floatingDrawerEl() {
  if (!DESKTOP_MQ.matches) return null;
  return [...document.querySelectorAll("dialog[open].trade, dialog[open].botoffer")]
    .filter((d) => !d.closest("#desk-slot"))
    .find((d) => getComputedStyle(d).display !== "none") || null;
}

function measureStagePads() {
  if (!DESKTOP_MQ.matches) return { top: 0, right: 0, bottom: 0, left: 0, trayBottom: 0, drawerTop: 62 };
  const W = innerWidth, H = innerHeight;
  const vis = (el) => {
    if (!el || el.hidden) return null;
    if (getComputedStyle(el).display === "none") return null;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0 ? r : null;
  };
  const topEl = vis($(".topbar"));
  const topActs = vis($(".top-actions"));
  const leftEl = vis($(".left"));
  const rightEl = vis($(".right"));
  const trayEl = vis($(".tray"));
  const replayEl = vis($("#replay-bar"));
  const fs = document.body.classList.contains("fullscreen");
  const left = leftEl ? Math.ceil(leftEl.right) + 10 : 12;
  const drawerEl = floatingDrawerEl();
  let drawerRight = 0;
  if (drawerEl) {
    const dr = drawerEl.getBoundingClientRect();
    // Use layout width + margin as floor so @starting-style translate(24px) never under-measures
    if (dr.width > 0) drawerRight = Math.ceil(Math.max(W - dr.left, dr.width + 14)) + 14;
  }
  const right = Math.max(rightEl ? Math.ceil(W - rightEl.left) + 10 : 12, drawerRight);
  const trayBottom = trayEl ? Math.ceil(H - trayEl.top) + (fs ? 2 : 6) : 12;
  const bottom = trayBottom + (replayEl ? Math.ceil(replayEl.height) + 14 : 0);
  const drawerTop = topEl ? Math.ceil(topEl.bottom) + 10 : 62;
  // With no top-center bar, the island rises right to the safe top edge whenever the top-right
  // utility capsule clears the island's narrower hexagonal peak (freeing ~56px of vertical height).
  const safeTop = topEl ? Math.max(fs ? 8 : 12, Math.floor(topEl.top)) : (fs ? 8 : 12);
  const stageCx = left + (W - left - right) / 2;
  const maxStageH = Math.max(240, H - safeTop - bottom);
  const topClear = !topActs || topActs.left >= stageCx + maxStageH * 0.27;
  const top = topClear ? safeTop : (topEl ? Math.ceil(topEl.bottom) + (fs ? 2 : 6) : safeTop);
  return { top, right, bottom, left, trayBottom, drawerTop };
}

// Keep transient desktop/tablet Trade / Bot-Offer drawers clear of dice/zoom HUD
export function syncDrawerClearance() {
  const root = document.documentElement.style;
  const drawerEl = floatingDrawerEl();
  if (!drawerEl) { root.setProperty("--drawer-right", "0px"); return; }
  const r = drawerEl.getBoundingClientRect();
  root.setProperty("--drawer-right", r.width > 0 ? `${Math.ceil(Math.max(innerWidth - r.left, r.width + 14)) + 12}px` : "0px");
}

function applyStageVars(pads) {
  const root = document.documentElement.style;
  root.setProperty("--stage-top", `${pads.top}px`);
  root.setProperty("--stage-right", `${pads.right}px`);
  root.setProperty("--stage-bottom", `${pads.bottom}px`);
  root.setProperty("--stage-left", `${pads.left}px`);
  root.setProperty("--tray-bottom", `${pads.trayBottom ?? pads.bottom}px`);
  root.setProperty("--drawer-top", `${pads.drawerTop ?? 62}px`);
}

function syncCameraUI() {
  const board = $("#board");
  if (!board) return;
  const zoomed = cam.zoom > 1.01;
  board.classList.toggle("zoomed", zoomed);
  const pct = $("#cam-reset");
  if (pct) {
    pct.textContent = `${Math.round(cam.zoom * 100)}%`;
    pct.classList.toggle("active", zoomed);
  }
  const outBtn = $("#cam-out");
  if (outBtn) outBtn.disabled = !zoomed;
  const inBtn = $("#cam-in");
  if (inBtn) inBtn.disabled = cam.zoom >= 2.38;
}

function setVB(vb) {
  const board = $("#board");
  if (!board) return;
  cam.cur = { x: vb.x, y: vb.y, w: vb.w, h: vb.h };
  board.setAttribute("viewBox", `${vb.x.toFixed(2)} ${vb.y.toFixed(2)} ${vb.w.toFixed(2)} ${vb.h.toFixed(2)}`);
}

export function fitBoard(animate = false, fromObserver = false) {
  const board = $("#board");
  if (!board || !els.box) return;
  const rect = board.getBoundingClientRect();
  if (!rect.width || !rect.height) return;
  const pads = DESKTOP_MQ.matches ? measureStagePads() : { top: 0, right: 0, bottom: 0, left: 0, trayBottom: 0 };
  const prev = cam.lastPads;
  const sameStage = prev
    && Math.abs(pads.top - prev.top) < 2 && Math.abs(pads.right - prev.right) < 2
    && Math.abs(pads.bottom - prev.bottom) < 2 && Math.abs(pads.left - prev.left) < 2
    && Math.abs((pads.trayBottom || 0) - (prev.trayBottom || 0)) < 2
    && Math.abs(rect.width - (prev.vpW || 0)) < 2 && Math.abs(rect.height - (prev.vpH || 0)) < 2;
  if (fromObserver && sameStage && cam.cur) return;
  cam.lastPads = { ...pads, vpW: rect.width, vpH: rect.height };
  applyStageVars(pads);
  syncDrawerClearance();
  placeToasts();
  const next = stageViewBox(els.box, { w: rect.width, h: rect.height }, pads, cam);
  cam.zoom = next.zoom;
  cam.panX = next.panX;
  cam.panY = next.panY;
  syncCameraUI();
  cancelAnimationFrame(cam.anim);
  if (!animate || !cam.cur || calm.matches) {
    setVB(next);
    return;
  }
  const from = { ...cam.cur };
  const t0 = performance.now(), dur = 210;
  const tick = (now) => {
    const u = Math.min(1, (now - t0) / dur);
    const e = 1 - (1 - u) ** 3;
    setVB({
      x: from.x + (next.x - from.x) * e,
      y: from.y + (next.y - from.y) * e,
      w: from.w + (next.w - from.w) * e,
      h: from.h + (next.h - from.h) * e,
    });
    if (u < 1) cam.anim = requestAnimationFrame(tick);
  };
  cam.anim = requestAnimationFrame(tick);
}

export function zoomBoard(delta, clientX = null, clientY = null, animate = true) {
  if (!els.box) return;
  const board = $("#board");
  const rect = board?.getBoundingClientRect();
  if (!rect || !rect.width) return;
  const pads = cam.lastPads;
  const before = stageViewBox(els.box, { w: rect.width, h: rect.height }, pads, cam);
  const nextZoom = Math.max(1, Math.min(2.4, Math.round((cam.zoom + delta) * 100) / 100));
  if (Math.abs(nextZoom - cam.zoom) < 0.005) return;
  if (clientX !== null && clientY !== null && nextZoom > 1.01) {
    const px = clientX - rect.left, py = clientY - rect.top;
    const svgX = before.x + px / before.scale;
    const svgY = before.y + py / before.scale;
    const nextScale = before.baseScale * nextZoom;
    cam.panX = svgX - els.box.cx + (before.cxPx - px) / nextScale;
    cam.panY = svgY - els.box.cy + (before.cyPx - py) / nextScale;
  } else if (nextZoom <= 1.01) {
    cam.panX = 0;
    cam.panY = 0;
  }
  cam.zoom = nextZoom;
  fitBoard(animate);
}

export function resetBoardCamera(animate = true) {
  if (!els.box) return;
  cam.zoom = 1;
  cam.panX = 0;
  cam.panY = 0;
  fitBoard(animate);
}

export function wireBoardCamera() {
  const board = $("#board");
  if (!board) return;
  let raf = 0;
  const scheduleFit = () => {
    if (raf) return;
    raf = requestAnimationFrame(() => { raf = 0; fitBoard(false, true); });
  };
  const ro = new ResizeObserver(scheduleFit);
  for (const sel of [".board-wrap", ".topbar", ".left", ".right", ".tray", "#replay-bar"]) {
    const el = $(sel);
    if (el) ro.observe(el);
  }
  addEventListener("resize", scheduleFit, { passive: true });
  DESKTOP_MQ.addEventListener("change", () => fitBoard(false));

  $("#cam-in")?.addEventListener("click", () => zoomBoard(0.25));
  $("#cam-out")?.addEventListener("click", () => zoomBoard(-0.25));
  $("#cam-reset")?.addEventListener("click", () => resetBoardCamera(true));

  board.addEventListener("wheel", (e) => {
    if (!DESKTOP_MQ.matches || !els.box || !e.deltaY) return;
    e.preventDefault();
    const step = e.deltaY < 0 ? 0.18 : -0.18;
    zoomBoard(step, e.clientX, e.clientY, false);
  }, { passive: false });

  board.addEventListener("dblclick", (e) => {
    if (!DESKTOP_MQ.matches || e.target.closest("[role=button]")) return;
    if (cam.zoom > 1.01) resetBoardCamera(true);
    else zoomBoard(0.45, e.clientX, e.clientY, true);
  });

  // Drag-to-pan only when zoomed in (>1.01x), with a 6px deadzone so spot clicks never misfire
  let drag = null;
  board.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || (e.pointerType !== "mouse" && e.pointerType !== "touch") || cam.zoom <= 1.01) return;
    if (e.pointerType === "touch" && pinch) return;
    drag = { id: e.pointerId, x0: e.clientX, y0: e.clientY, panX: cam.panX, panY: cam.panY, active: false };
    cam.dragged = false;
  });
  board.addEventListener("pointermove", (e) => {
    if (!drag || e.pointerId !== drag.id || pinch) return;
    const dx = e.clientX - drag.x0, dy = e.clientY - drag.y0;
    if (!drag.active) {
      if (Math.hypot(dx, dy) < 6) return;
      drag.active = true;
      cam.dragged = true;
      board.classList.add("panning");
      board.setPointerCapture?.(e.pointerId);
      $("#tip")?.classList.remove("show");
    }
    const rect = board.getBoundingClientRect();
    const cur = stageViewBox(els.box, { w: rect.width, h: rect.height }, cam.lastPads, cam);
    cam.panX = drag.panX - dx / cur.scale;
    cam.panY = drag.panY - dy / cur.scale;
    fitBoard(false);
  });
  const endDrag = (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    if (drag.active) {
      board.classList.remove("panning");
      board.releasePointerCapture?.(e.pointerId);
      setTimeout(() => { cam.dragged = false; }, 0);
    }
    drag = null;
  };
  board.addEventListener("pointerup", endDrag);
  board.addEventListener("pointercancel", endDrag);

  // Two-finger pinch-to-zoom & pan on touchscreens (leaves single-finger spot taps untouched)
  let pinch = null;
  const touchDist = (t) => Math.hypot(t[0].clientX - t[1].clientX, t[0].clientY - t[1].clientY);
  const touchMid = (t) => ({ x: (t[0].clientX + t[1].clientX) / 2, y: (t[0].clientY + t[1].clientY) / 2 });
  board.addEventListener("touchstart", (e) => {
    if (e.touches.length !== 2 || !els.box) return;
    drag = null;
    const rect = board.getBoundingClientRect();
    const mid = touchMid(e.touches);
    const cur = stageViewBox(els.box, { w: rect.width, h: rect.height }, cam.lastPads, cam);
    pinch = {
      dist0: Math.max(12, touchDist(e.touches)),
      zoom0: cam.zoom,
      svgX: cur.x + (mid.x - rect.left) / cur.scale,
      svgY: cur.y + (mid.y - rect.top) / cur.scale,
      baseScale: cur.baseScale,
      cxPx: cur.cxPx,
      cyPx: cur.cyPx,
    };
    cam.dragged = true;
    e.preventDefault();
  }, { passive: false });
  board.addEventListener("touchmove", (e) => {
    if (!pinch || e.touches.length !== 2 || !els.box) return;
    e.preventDefault();
    const rect = board.getBoundingClientRect();
    const mid = touchMid(e.touches);
    const scaleRatio = touchDist(e.touches) / pinch.dist0;
    const nextZoom = Math.max(1, Math.min(2.4, Math.round(pinch.zoom0 * scaleRatio * 100) / 100));
    cam.zoom = nextZoom;
    if (nextZoom <= 1.01) {
      cam.panX = 0;
      cam.panY = 0;
    } else {
      const nextScale = pinch.baseScale * nextZoom;
      cam.panX = pinch.svgX - els.box.cx + (pinch.cxPx - (mid.x - rect.left)) / nextScale;
      cam.panY = pinch.svgY - els.box.cy + (pinch.cyPx - (mid.y - rect.top)) / nextScale;
    }
    fitBoard(false);
  }, { passive: false });
  const endPinch = (e) => {
    if (!pinch || e.touches.length >= 2) return;
    pinch = null;
    setTimeout(() => { cam.dragged = false; }, 60);
  };
  board.addEventListener("touchend", endPinch, { passive: true });
  board.addEventListener("touchcancel", endPinch, { passive: true });
}

// who a bandit on hex h would block: {player: pips lost}
export function banditHits(h) {
  const hx = B.hexes[h], hit = {};
  if (!hx.res) return hit;
  for (const v of els.hexVerts[h]) {
    const o = S.v_owner[v];
    if (o !== -1) hit[o] = (hit[o] || 0) + hx.pips * S.v_level[v];
  }
  return hit;
}

export function ripple(p, owner) {
  const c = svg("circle", { class: "ripple", cx: p.x, cy: p.y, r: 10, style: `--pc:${pc(owner)}` }, els.fx);
  setTimeout(() => c.remove(), 1300);
}

export function trailEl(e, owner) {
  const g = svg("g", { class: "trail", style: `--pc:${pc(owner)}` });
  g.innerHTML = trailArt(edgeLine(e, 0.17));
  return g;
}

export function pieceEl(v, owner, level) {
  const { x, y } = B.vertices[v];
  const g = svg("g", { class: `piece ${level === 1 ? "village" : "town"}`, style: `--pc:${pc(owner)}`, transform: `translate(${x} ${y}) scale(1.12)` });
  const inner = svg("g", { class: "pop" }, g);
  inner.innerHTML = level === 1 ? villageArt() : townArt();
  svg("text", { class: "seat-mark", x: level === 1 ? -3.6 : -8.9, y: level === 1 ? 2 : 3 }, inner).textContent = owner + 1;
  return g;
}

export function renderPieces() {
  for (let e = 0; e < S.e_owner.length; e++) {
    const o = S.e_owner[e];
    const cur = els.trailEls[e];
    if (o === -1) { if (cur) { cur.remove(); delete els.trailEls[e]; } continue; }
    if (cur && cur.dataset.o === String(o)) continue;
    if (cur) cur.remove();
    const g = trailEl(e, o);
    g.dataset.o = o;
    if (hlPlayer === o) g.classList.add("lit");
    if (G.prev) g.classList.add("pop");
    els.trails.appendChild(g);
    els.trailEls[e] = g;
  }
  for (let v = 0; v < S.v_owner.length; v++) {
    const o = S.v_owner[v], lv = S.v_level[v];
    const cur = els.pieceEls[v];
    const key = `${o}:${lv}`;
    if (o === -1) { if (cur) { cur.remove(); delete els.pieceEls[v]; } continue; }
    if (cur && cur.dataset.k === key) continue;
    if (cur) cur.remove();
    const g = pieceEl(v, o, lv);
    g.dataset.k = key;
    if (hlPlayer === o) g.classList.add("lit");
    if (!G.prev) g.firstChild.classList.remove("pop");
    else if (o !== S.human) ripple(B.vertices[v], o);
    els.pieces.appendChild(g);
    els.pieceEls[v] = g;
  }
  const h = B.hexes[S.bandit];
  els.bandit.style.transform = `translate(${h.x + 30}px, ${h.y + 8}px)`;
  els.hex.forEach((g, i) => g.classList.toggle("blocked", i === S.bandit));
  els.token.forEach((t, i) => t?.classList.toggle("blocked", i === S.bandit));
}

export function refreshPieceColors() {
  if (!S) return;
  for (const [e, el] of Object.entries(els.trailEls || {})) {
    const o = S.e_owner[Number(e)];
    if (o !== -1) el.style.setProperty("--pc", pc(o));
  }
  for (const [v, el] of Object.entries(els.pieceEls || {})) {
    const o = S.v_owner[Number(v)];
    if (o !== -1) el.style.setProperty("--pc", pc(o));
  }
}

// Everything you can build right now is clickable on the board; the build buttons
// only narrow the highlights down to one kind.
export function targetsNow() {
  const L = legal();
  const t = { v: [], e: [], h: [], quick: false };
  if (!myDecision()) return t;
  const verts = (kind) => (L[kind] || []).map((v) => [v, kind]);
  switch (S.phase) {
    case "setup_village": t.v = verts("settle"); break;
    case "setup_trail": case "free_trails": t.e = L.trail || []; break;
    case "move_bandit": t.h = Object.keys(L.bandit || {}).map(Number); break;
    case "main": case "special_build":
      t.quick = !G.mode;
      if (!G.mode || G.mode === "trail") t.e = L.trail || [];
      if (!G.mode || G.mode === "settle") t.v.push(...verts("settle"));
      if (!G.mode || G.mode === "town") t.v.push(...verts("town"));
      break;
  }
  return t;
}

// board targets are real buttons to a keyboard or a screen reader
const button = (label) => ({ role: "button", tabindex: 0, "aria-label": label });

export function onBoardKey(ev) {
  if (ev.key !== "Enter") return;
  const t = ev.target.closest("[role=button]");
  if (!t) return;
  ev.preventDefault();
  ev.stopPropagation();
  const r = t.getBoundingClientRect();
  onBoardClick({ target: t, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 });
}

// ------------------------------------------------------------------ targets
// The board never moves under you: the whole island stays in view, so every choice is
// made with the full picture. Emphasis belongs to the controls (the build buttons and the
// venture cards grow when they are yours to use), not to a camera.
export function renderTargets() {
  const g = els.targets;
  const t = targetsNow();
  const coached = coachEnabled();
  // the same choices as last time: leave them alone, so hover, focus and their entrance survive a re-render
  const sig = JSON.stringify([t, S.human, S.turn, S.phase, S.bandit, coached]);
  if (sig === els.targetSig) return;
  els.targetSig = sig;
  // Every spot-picking decision starts on a clean, raw board on both desktop and phone:
  // uniform targets with zero unsolicited pip sums or heat shading (Space reveals letters on desktop).
  G.aids = false;
  $("#board").classList.toggle("aids", G.aids);
  if ($("#board").classList.contains("hl-build")) clearSpotlight();
  g.replaceChildren();
  g.classList.toggle("quick", t.quick);
  let order = 0;
  const enter = (el) => el.style.setProperty("--i", Math.min(order++, 40));
  for (const h of t.h) {
    const hx = B.hexes[h], hit = banditHits(h);
    const who = Object.keys(hit).map(Number).sort((a, b) => (a === S.human) - (b === S.human) || hit[b] - hit[a]);
    const cls = coached ? (hit[S.human] ? "hurts" : who.length ? "" : "empty") : "";
    const label = coached
      ? `Move the bandit to ${hx.res ? `${hx.num} ${hx.res}` : "the badlands"}: blocks ${who.length ? who.map((p) => `${p === S.human ? "you" : S.players[p].name} (${hit[p]} pips)`).join(", ") : "nobody"}`
      : `Move the bandit to ${hx.res ? `${hx.num} ${hx.res}` : "the badlands"}`;
    enter(svg("polygon", { class: `hex-target ${cls}`.trim(), "data-h": h, points: els.hexPts(hx.x, hx.y, 0.9), ...button(label) }, g));
    // one chip per player it would block, with the pips they'd lose (coach mode only)
    if (coached) {
      who.forEach((p, i) => {
        const cg = svg("g", { class: `rb-chip ${p === S.human ? "me" : ""}`, transform: `translate(${(hx.x + (i - (who.length - 1) / 2) * 22).toFixed(1)} ${hx.y + 40})` }, g);
        svg("circle", { r: 9, style: `fill:${pc(p)}` }, cg);
        const tx = svg("text", { y: 3.5 }, cg); tx.textContent = hit[p];
      });
    }
  }
  for (const e of t.e) {
    const at = edgeLine(e, 0.2);
    const tg = svg("g", { class: "e-target", "data-e": e, ...button(`Build a trail toward ${trailsToward([e])}`) }, g);
    enter(tg);
    svg("line", { class: "bed", ...at }, tg);
    svg("line", { class: "vis", ...at }, tg);
    svg("line", { class: "hit", ...at }, tg);
  }
  for (const [v, kind] of t.v) {
    const p = B.vertices[v];
    const aria = coached
      ? `${kind === "town" ? "Upgrade to a town" : "Build a village"}: ${spotName(v)}, ${p.pips} pips`
      : `${kind === "town" ? "Upgrade to a town" : "Build a village"}: ${spotName(v)}`;
    const tg = svg("g", { class: `v-target k-${kind}`, "data-v": v, "data-kind": kind, ...button(aria) }, g);
    enter(tg);
    svg("circle", { class: "hit", cx: p.x, cy: p.y, r: 18 }, tg);
    if (kind === "settle") {
      if (coached) {
        // label each spot with its pip total; hotter spots read brighter (only when coach is on & aids shown)
        tg.style.setProperty("--heat", Math.min(1, p.pips / 13).toFixed(2));
        if (p.pips >= 10) tg.classList.add("t-hi");
        else if (p.pips <= 5) tg.classList.add("t-lo");
        svg("circle", { class: "halo", cx: p.x, cy: p.y, r: 13 }, tg);
        svg("circle", { class: "ring scored", cx: p.x, cy: p.y, r: 13 }, tg);
        const tx = svg("text", { class: "v-pips", x: p.x, y: p.y + 4.2 }, tg);
        tx.textContent = p.pips;
      } else {
        svg("circle", { class: "ring plain", cx: p.x, cy: p.y, r: 13 }, tg);
      }
    } else {
      if (coached) svg("circle", { class: "halo", cx: p.x, cy: p.y, r: 19 }, tg);
      svg("circle", { class: "ring", cx: p.x, cy: p.y, r: 19 }, tg);
      svg("path", { class: "up", d: `M${f1(p.x)} ${f1(p.y - 31)}l5.5 6.5h-3.4v5h-4.2v-5h-3.4z` }, tg);
    }
  }
}

export function glowFor(a, keep = false, badge = "", badgeDy = 0) {
  if (!keep) clearGlow();
  if (!a || a[0] === "macro") return false;
  const g = els.glow;
  let bx = null, by = null;
  if ((a[0] === "settle" || a[0] === "town") && B.vertices[a[1]]) {
    const p = B.vertices[a[1]];
    svg("circle", { class: "glow-mark", cx: p.x, cy: p.y, r: 17 }, g);
    bx = p.x; by = p.y - 26;
  } else if (a[0] === "trail" && B.edges[a[1]]) {
    const [p, q] = B.edges[a[1]].map((v) => B.vertices[v]);
    svg("line", { class: "glow-mark", x1: p.x, y1: p.y, x2: q.x, y2: q.y, "stroke-width": 9, "stroke-linecap": "round" }, g);
    bx = (p.x + q.x) / 2; by = (p.y + q.y) / 2 - 18;
  } else if (a[0] === "bandit") {
    const h = B.hexes[a[1]];
    svg("polygon", { class: "glow-mark", points: els.hexPts(h.x, h.y, 0.88) }, g);
    bx = h.x; by = h.y - 34;
  }
  if (bx === null) return false;
  if (badge) {
    const bg = svg("g", { class: "glow-badge", transform: `translate(${f1(bx)} ${f1(by + badgeDy)})` }, g);
    const w = 14 + badge.length * 6.5;
    svg("rect", { x: -w / 2, y: -9, width: w, height: 18, rx: 9 }, bg);
    const tx = svg("text", { y: 3.5 }, bg);
    tx.textContent = badge;
  }
  return true;
}
export function glowCompare(best, mine) {
  if (best) glowFor(best, true, "Best");
  if (!mine || JSON.stringify(mine) === JSON.stringify(best)) return;
  const sameSpot = best && mine[0] === best[0] && mine[1] === best[1];
  const before = els.glow.children.length;
  glowFor(mine, true, "Yours", sameSpot ? 20 : 0);
  [...els.glow.children].slice(before).forEach((m) => m.classList.add("mine"));
}
export function clearGlow() { els.glow?.replaceChildren(); }

// ------------------------------------------------------------------ interactive board spotlights
// Hovering a resource card, income number, player card, or build button highlights
// the matching elements directly on the island so strategy reads spatially at a glance.
let hlPlayer = null;
export function clearSpotlight() {
  hlPlayer = null;
  const b = $("#board");
  if (!b) return;
  b.classList.remove("hl-res", "hl-num", "hl-player", "hl-build");
  for (const el of b.querySelectorAll(".lit")) el.classList.remove("lit");
}

export function highlightResource(resName) {
  clearSpotlight();
  if (!resName || !B) return;
  const b = $("#board");
  b.classList.add("hl-res");
  B.hexes.forEach((h, i) => {
    if (h.res === resName) {
      els.hex[i]?.classList.add("lit");
      els.token[i]?.classList.add("lit");
    }
  });
  for (const d of b.querySelectorAll(`.dock-badge[data-dock="${resName}"]`)) d.classList.add("lit");
}

export function highlightNumber(num) {
  clearSpotlight();
  if (!num || !B) return;
  const b = $("#board");
  b.classList.add("hl-num");
  B.hexes.forEach((h, i) => {
    if (h.num === num) {
      els.hex[i]?.classList.add("lit");
      els.token[i]?.classList.add("lit");
    }
  });
}

export function highlightPlayer(p) {
  clearSpotlight();
  if (p === null || p === undefined || !S) return;
  hlPlayer = p;
  const b = $("#board");
  b.classList.add("hl-player");
  for (const [e, el] of Object.entries(els.trailEls || {})) {
    if (S.e_owner[Number(e)] === p) el.classList.add("lit");
  }
  for (const [v, el] of Object.entries(els.pieceEls || {})) {
    if (S.v_owner[Number(v)] === p) el.classList.add("lit");
  }
}

export function previewBuild(mode) {
  clearSpotlight();
  if (!mode || G.mode || !els.targets) return;
  const b = $("#board");
  const matches = mode === "trail"
    ? [...els.targets.querySelectorAll(".e-target")]
    : [...els.targets.querySelectorAll(`.v-target.k-${mode}`)];
  if (!matches.length) return;
  b.classList.add("hl-build");
  for (const el of matches) el.classList.add("lit");
}

// ------------------------------------------------------------------ board input
export function onBoardClick(ev) {
  if (cam.dragged || G.busy || !myDecision()) return;
  const v = ev.target.closest("[data-v]");
  const e = ev.target.closest(".e-target");
  const h = ev.target.closest(".hex-target");
  if (v) act([v.dataset.kind, Number(v.dataset.v)]); // kind: settle | town
  else if (e) act(["trail", Number(e.dataset.e)]);
  else if (h) moveBandit(Number(h.dataset.h), ev);
  else if (G.mode) {
    G.mode = null;
    render();
  }
}

// with two or more players to rob, ask which one (menu at the click point)
export function moveBandit(hex, at) {
  const vics = S.legal.bandit[hex] || [];
  if (vics.length <= 1) act(["bandit", hex, vics[0] ?? -1]);
  else chooseVictim(hex, vics, at);
}

export function chooseVictim(hex, vics, ev) {
  const pop = $("#victims");
  const coached = coachEnabled();
  // When coaching is on, rank the leader with the most cards first (key 1 / Space); otherwise keep seat order.
  const worth = (q) => 2 * S.players[q].fame + S.players[q].cards;
  vics = coached ? [...vics].sort((a, b) => worth(b) - worth(a)) : [...vics];
  const kid = !!prefs.minimal;
  pop.innerHTML = `<h3>${kid ? "Take a card from…" : "Steal from…"}</h3>` + vics.map((q, i) => `<button class="btn ghost" data-q="${q}" data-key="${i + 1}" style="--pc:${pc(q)}"><span class="dot"></span>${esc(S.players[q].name)} <span class="muted">${S.players[q].cards} cards · ${S.players[q].fame} ${kid ? "★" : "fame"}</span></button>`).join("");
  pop.style.left = `${Math.min(ev.clientX + 8, innerWidth - 240)}px`;
  pop.style.top = `${Math.min(ev.clientY + 8, innerHeight - 160)}px`;
  pop.onclick = (e) => {
    const b = e.target.closest("[data-q]");
    if (!b) return;
    pop.hidePopover();
    act(["bandit", hex, Number(b.dataset.q)]);
  };
  setObvious(pop, coached ? pop.querySelector("button") : null);
  pop.showPopover();
  pop.querySelector("button")?.focus();
}

export function onBoardHover(ev) {
  const tip = $("#tip");
  if (cam.dragged) { tip.classList.remove("show"); return; }
  const v = ev.target.closest("[data-v]");
  const hx = ev.target.closest("[data-h]");
  const kid = !!prefs.minimal;
  const coached = coachEnabled();
  let html = null;
  if (v) {
    const vx = B.vertices[Number(v.dataset.v)];
    const what = { settle: kid ? "Build a village here!" : "Build a village", town: kid ? "Upgrade to a town!" : "Upgrade to a town" }[v.dataset.kind];
    const lines = (vx.hexes || []).map((h) => B.hexes[h]).filter((h) => h.res)
      .map((h) => `<span class="tt-line">${resIcon(RES.indexOf(h.res))}<b>${h.num}</b> ${h.res}${coached ? ` <span class="tt-pips">${"•".repeat(h.pips)}</span>` : ""}</span>`).join("");
    const dock = vx.dock ? `<span class="tt-line muted">⚓ ${vx.dock === "any" ? "3:1 dock" : `2:1 ${vx.dock} dock`}</span>` : "";
    const gain = !coached ? "" : what ? `<span class="muted">+${vx.pips} pips to your income</span>` : `<span class="muted">${vx.pips} pips</span>`;
    html = `${what ? `<b style="color:var(--accent)">${what}</b><br>` : ""}${lines || "<span class='muted'>coast</span>"}${dock}${gain}`;
  } else if (ev.target.closest(".e-target")) {
    html = `<b style="color:var(--accent)">${kid ? "Build a trail here!" : "Build a trail"}</b><br><span class="muted">timber + clay</span>`;
  } else if (hx) {
    const i = Number(hx.dataset.h), h = B.hexes[i];
    const robbing = !!ev.target.closest(".hex-target");
    html = h.res ? `${robbing ? `<b style="color:var(--accent)">Move the bandit here</b><br>` : ""}<b>${h.num} ${h.res}</b>${coached ? ` <span class="muted">(${h.pips} pips)</span>` : ""}` : "<b>Badlands</b>";
    const hit = banditHits(i);
    const who = Object.keys(hit).map(Number);
    if (who.length) html += who.map((p) => `<span class="tt-line"><span class="dot" style="background:${pc(p)}"></span>${esc(S.players[p].name)} <span class="muted">${coached ? `${robbing ? "loses" : "earns"} ${hit[p]} pips` : (robbing ? "blocked" : "collects here")}</span></span>`).join("");
    else if (h.res) html += `<span class="tt-line muted">no buildings</span>`;
    if (coached && robbing && hit[S.human]) html += `<span class="tt-line" style="color:var(--bad)">blocks your own income</span>`;
    const vics = robbing ? S.legal.bandit?.[i] || [] : [];
    if (vics.some((q) => q !== -1)) html += `<span class="tt-line muted">${kid ? "take a card from" : "steal from"} ${vics.filter((q) => q !== -1).map((q) => `${esc(S.players[q].name)} (${S.players[q].cards})`).join(" or ")}</span>`;
    if (i === S?.bandit) html += `<span class="tt-line muted">bandit is here</span>`;
  }
  if (!html) { tip.classList.remove("show"); return; }
  tip.innerHTML = html;
  tip.style.left = `${Math.min(ev.clientX + 14, innerWidth - 290)}px`;
  tip.style.top = `${ev.clientY + 26}px`;
  tip.classList.add("show");
}
