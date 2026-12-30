// Unit tests for the browser client's pure logic. Run with: node --test tests/js
import assert from "node:assert/strict";
import test from "node:test";

import {
  RES, accuracy, assignCodes, bestUnlockTrade, boardBox, keyLabel, offerTemplateForBuild, parseCards, windfallPicks, scored, stageViewBox, totalLost, tradesNeeded, unlockTradeFor,
} from "../../static/js/logic.js";

const COSTS = { trail: [1, 1, 0, 0, 0], settle: [1, 1, 1, 1, 0], town: [0, 0, 0, 2, 3], venture: [0, 0, 1, 1, 1] };
const ORDER = ["town", "settle", "venture", "trail"];

test("parseCards reads the log's card lists", () => {
  assert.deepEqual(parseCards("Vera receives 2 grain, 1 stone"), [0, 0, 0, 2, 1]);
  assert.deepEqual(parseCards("You collect timber, timber, wool"), [2, 0, 1, 0, 0]);
  assert.deepEqual(parseCards("nothing here"), [0, 0, 0, 0, 0]);
  assert.deepEqual(parseCards("3 clay and 10 timber"), [10, 3, 0, 0, 0]);
});

test("tradesNeeded counts bank trades at your rates", () => {
  assert.equal(tradesNeeded([1, 1, 1, 1, 0], COSTS.settle, [4, 4, 4, 4, 4]), 0);
  assert.equal(tradesNeeded([5, 1, 1, 0, 0], COSTS.settle, [4, 4, 4, 4, 4]), 1);     // 4 spare timber -> grain
  assert.equal(tradesNeeded([4, 1, 1, 0, 0], COSTS.settle, [4, 4, 4, 4, 4]), Infinity); // only 3 spare
  assert.equal(tradesNeeded([3, 1, 1, 0, 0], COSTS.settle, [2, 4, 4, 4, 4]), 1);     // a 2:1 timber dock
  assert.equal(tradesNeeded([0, 0, 0, 8, 0], COSTS.town, [4, 4, 4, 3, 4]), Infinity); // 6 spare grain at 3:1 = 2 < 3
  assert.equal(tradesNeeded([0, 0, 0, 11, 0], COSTS.town, [4, 4, 4, 3, 4]), 3);
});

test("assignCodes: best spots get one letter and no code is a prefix of another", () => {
  const abc = "asfgjklqwyuiopzxcvbnm";
  for (const n of [1, 5, 21, 22, 54, 80, 109]) {
    const items = assignCodes(Array.from({ length: n }, () => ({})), abc);
    const codes = items.map((it) => it.code);
    assert.equal(new Set(codes).size, n, `${n} spots need ${n} different codes`);
    assert.equal(codes[0], "a", "the best spot is always A");
    for (const a of codes) for (const b of codes) if (a !== b) assert.ok(!b.startsWith(a), `${a} is a prefix of ${b}`);
    assert.ok(codes.every((c) => c.length <= 2));
    if (n <= abc.length) assert.ok(codes.every((c) => c.length === 1));
    // better spots never have longer codes than worse ones
    for (let i = 1; i < n; i++) assert.ok(codes[i - 1].length <= codes[i].length);
  }
});

test("keyLabel names keys the way the badges do", () => {
  const key = (o) => keyLabel({ key: "", code: "", ...o });
  assert.equal(key({ key: "Enter" }), "↵");
  assert.equal(key({ key: "Escape" }), "Esc");
  assert.equal(key({ key: "Backspace" }), "⌫");
  assert.equal(key({ key: "r", code: "KeyR" }), "R");
  assert.equal(key({ key: "R", code: "KeyR", shiftKey: true }), "⇧R");
  assert.equal(key({ key: "!", code: "Digit1", shiftKey: true }), "⇧1");
  assert.equal(key({ key: "¡", code: "Digit1", altKey: true }), "⌥1");
  assert.equal(key({ key: "å", code: "KeyA", altKey: true }), null);
  assert.equal(key({ key: "?", code: "Slash", shiftKey: true }), "?");
  assert.equal(key({ key: "ArrowLeft", code: "ArrowLeft" }), null);
});

test("review arithmetic leaves forced moves out", () => {
  const revs = [{ delta: 0 }, { delta: 0.19 }, { delta: 0.2 }, { delta: 1.5 }, { delta: 0, forced: true }];
  const real = scored(revs);
  assert.equal(real.length, 4);
  assert.equal(accuracy(real), 50);
  assert.ok(Math.abs(totalLost(real) - 1.89) < 1e-9);
  assert.equal(accuracy([]), 100);
});

test("windfallPicks completes the best build it can", () => {
  const bank = [19, 19, 19, 19, 19];
  assert.deepEqual(windfallPicks([0, 0, 0, 2, 1], bank, COSTS, ORDER), [4, 4]);          // two stone for a town
  assert.deepEqual(windfallPicks([1, 1, 0, 0, 0], bank, COSTS, ORDER), [2, 3]);          // wool + grain: village
  assert.deepEqual(windfallPicks([0, 0, 0, 2, 1], [19, 19, 19, 19, 1], COSTS, ORDER).length, 2);
  assert.notDeepEqual(windfallPicks([0, 0, 0, 2, 1], [19, 19, 19, 19, 1], COSTS, ORDER), [4, 4], "the bank has one stone");
  const picks = windfallPicks([3, 3, 3, 3, 3], [0, 0, 5, 0, 0], COSTS, ORDER);
  assert.deepEqual(picks, [2, 2], "only wool left in the bank");
});

test("bestUnlockTrade and unlockTradeFor find optimal 1-click bank/dock trades", () => {
  const bank = [19, 19, 19, 19, 19];
  assert.deepEqual(bestUnlockTrade([6, 0, 0, 1, 0], [4, 4, 4, 4, 4], bank, COSTS, ORDER), { build: "trail", give: 0, get: 1, ratio: 4 });
  assert.deepEqual(unlockTradeFor([5, 0, 2, 1, 1], [4, 4, 2, 4, 4], bank, COSTS.settle), { give: 0, get: 1, ratio: 4 });
  assert.deepEqual(unlockTradeFor([5, 0, 3, 1, 1], [4, 4, 2, 4, 4], bank, COSTS.settle), { give: 2, get: 1, ratio: 2 });
  assert.equal(bestUnlockTrade([6, 0, 0, 1, 0], [4, 4, 4, 4, 4], [19, 0, 19, 19, 19], COSTS, ORDER), null);
  assert.deepEqual(bestUnlockTrade([4, 0, 0, 2, 2], [4, 4, 4, 4, 4], bank, COSTS, ORDER), { build: "town", give: 0, get: 4, ratio: 4 });
  assert.equal(unlockTradeFor([1, 1, 0, 0, 0], [4, 4, 4, 4, 4], bank, COSTS.trail), null);
});

test("offerTemplateForBuild fills missing cards and offers most abundant surplus", () => {
  assert.deepEqual(offerTemplateForBuild([6, 0, 0, 1, 0], COSTS.settle), { give: [1, 0, 0, 0, 0], want: [0, 1, 1, 0, 0] });
  assert.deepEqual(offerTemplateForBuild([0, 0, 0, 2, 1], COSTS.town), { give: [0, 0, 0, 0, 0], want: [0, 0, 0, 0, 2] });
  assert.equal(offerTemplateForBuild([1, 1, 1, 1, 0], COSTS.settle), null);
});

test("stageViewBox centers the island in the clear desktop stage and clamps pan", () => {
  const box = boardBox([{ x: -300, y: -260 }, { x: 300, y: 260 }]);
  const vb = stageViewBox(box, { w: 1920, h: 1080 }, { top: 60, right: 20, bottom: 110, left: 280 }, { zoom: 1, panX: 999, panY: -999 });
  assert.equal(vb.zoom, 1);
  assert.equal(vb.panX, 0, "unzoomed pan stays locked at 0");
  assert.equal(vb.panY, 0);
  // island center should map to the exact pixel center of the unobstructed stage
  const screenCx = (box.cx - vb.x) * vb.scale;
  const screenCy = (box.cy - vb.y) * vb.scale;
  assert.ok(Math.abs(screenCx - (280 + (1920 - 280 - 20) / 2)) < 0.01);
  assert.ok(Math.abs(screenCy - (60 + (1080 - 60 - 110) / 2)) < 0.01);
  // zoomed view clamps zoom to [1, 2.4] and allows bounded pan
  const z = stageViewBox(box, { w: 1920, h: 1080 }, { top: 60, right: 20, bottom: 110, left: 280 }, { zoom: 4, panX: 5000, panY: -5000 });
  assert.equal(z.zoom, 2.4);
  assert.ok(z.panX > 0 && z.panX < box.w, "panX clamped inside island bounds");
  assert.ok(z.panY < 0 && -z.panY < box.h, "panY clamped inside island bounds");
  // mobile zero-pads and tight viewports stay positive and centered
  const mob = stageViewBox(box, { w: 390, h: 390 });
  assert.ok(mob.w > 0 && mob.h > 0 && Math.abs((box.cx - mob.x) * mob.scale - 195) < 0.01);
  const tight = stageViewBox(box, { w: 400, h: 400 }, { top: 150, right: 150, bottom: 150, left: 150 });
  assert.ok(Number.isFinite(tight.scale) && tight.scale > 0);
});

// ---- the artwork (DOM-free)
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { boardDefs, hexPoints, seeded, terrain } from "../../static/js/art.js";

const STATIC_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../static");

test("artwork: a hex is always painted the same way, and only from drawings and files that exist", () => {
  const a = seeded(42), b = seeded(42);
  assert.deepEqual([a(), a(), a()], [b(), b(), b()]);
  const defs = boardDefs();
  for (const res of ["timber", "clay", "wool", "grain", "stone", null]) {
    const hex = { res, num: res ? 8 : 0 };
    const art = terrain(hex, 3);
    assert.equal(art, terrain(hex, 3));
    assert.notEqual(art, terrain(hex, 4), "neighbouring hexes differ");
    for (const m of art.matchAll(/(?:href="#|url\(#)([\w-]+)/g)) assert.ok(defs.includes(`id="${m[1]}"`), `missing drawing ${m[1]}`);
    for (const m of art.matchAll(/href="(art\/[^"]+)"/g)) assert.ok(fs.existsSync(path.join(STATIC_DIR, m[1])), `missing asset ${m[1]}`);
    assert.ok(!/NaN|undefined/.test(art));
  }
  for (const r of RES) assert.ok(fs.existsSync(path.join(STATIC_DIR, `art/card-${r}.webp`)), `missing card-${r}.webp`);
  for (const v of ["ranger", "landmark", "pathfinder", "hoard", "windfall"]) {
    assert.ok(fs.existsSync(path.join(STATIC_DIR, `art/venture-${v}.webp`)), `missing venture-${v}.webp`);
  }
  assert.equal(hexPoints(0, 0, 60).split(" ").length, 6);
});

test("every browser module import resolves to an exported name", () => {
  const jsDir = path.join(STATIC_DIR, "js");
  const files = fs.readdirSync(jsDir).filter((f) => f.endsWith(".js")).sort();
  const exports = new Map();
  for (const name of files) {
    const src = fs.readFileSync(path.join(jsDir, name), "utf8");
    const names = new Set();
    for (const m of src.matchAll(/^export (?:async function|function|const|let) (\$\$?|\w+)/gm)) names.add(m[1]);
    for (const m of src.matchAll(/^export \{([^}]*)\}/gm)) {
      for (const item of m[1].split(",")) {
        const trimmed = item.trim();
        if (trimmed) names.add(trimmed.split(" as ").at(-1).trim());
      }
    }
    exports.set(name, names);
  }
  for (const name of files) {
    const src = fs.readFileSync(path.join(jsDir, name), "utf8");
    for (const m of src.matchAll(/^import \{([^}]*)\} from "\.\/([\w.]+)";/gms)) {
      const target = m[2];
      assert.ok(exports.has(target), `${name} imports from a missing module ${target}`);
      for (const item of m[1].split(",")) {
        const sym = item.trim().split(" as ")[0].trim();
        if (sym) assert.ok(exports.get(target).has(sym), `${name} imports ${sym} from ${target}, which doesn't export it`);
      }
    }
  }
});

test("service worker SHELL_ASSETS stays in sync with static/ files", () => {
  const sw = fs.readFileSync(path.join(STATIC_DIR, "sw.js"), "utf8");
  const m = sw.match(/SHELL_ASSETS = \[([\s\S]*?)\];/);
  assert.ok(m, "SHELL_ASSETS list present in static/sw.js");
  const listed = new Set([...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]));
  const walk = (dir, prefix = "") => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const rel = `${prefix}/${e.name}`;
    return e.isDirectory() ? walk(path.join(dir, e.name), rel) : [rel];
  });
  const onDisk = new Set(
    walk(STATIC_DIR)
      .filter((p) => p !== "/index.html" && p !== "/sw.js" && p !== "/hexfield.wasm")
      .concat(["/"]),
  );
  const missing = [...onDisk].filter((p) => !listed.has(p));
  const stale = [...listed].filter((p) => !onDisk.has(p));
  assert.deepEqual(missing, [], `files missing from static/sw.js SHELL_ASSETS: ${missing.join(", ")}`);
  assert.deepEqual(stale, [], `stale entries in static/sw.js SHELL_ASSETS: ${stale.join(", ")}`);
});
