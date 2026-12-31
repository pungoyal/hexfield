// End-to-end check of offline bot play, WASM engine, IndexedDB saves, and Service Worker
// offline reload in headless Chrome.
//
//   HEXFIELD_HOME=$(mktemp -d) cargo run --release --bin hexfield-web -- --accounts --host-key <key> --no-browser &
//   node tools/e2e-offline.mjs http://localhost:8765/

import { launch, startGame } from "./browser.mjs";

const URL = process.argv[2] || "http://localhost:8765/";
let step = "start";
let page = null;

try {
  page = await launch(URL);

  step = "service worker caches app shell and wasm";
  await page.waitFor(`navigator.serviceWorker?.controller !== null`, 15000, "active service worker");
  await page.waitFor(`(async () => {
    const c = await caches.open("hexfield-v1");
    return Boolean(await c.match("/") && await c.match("/hexfield.wasm") && await c.match("/js/offline-worker.js"));
  })()`, 15000, "cached shell and wasm");

  step = "unauthenticated visitor starts offline mode from account dialog";
  await page.waitFor(`document.querySelector("#dlg-account").open && !!document.querySelector("#acct-offline")`, 10000, "Play offline button");
  if (!(await page.eval(`document.querySelector("#btn-new").hidden`))) {
    throw new Error("New game should stay hidden before choosing offline mode");
  }
  await page.eval(`document.querySelector("#acct-offline").click()`);
  await page.waitFor(`document.querySelector("#dlg-new").open && !document.querySelector("#btn-offline").hidden`, 10000, "new game dialog in offline mode");
  if (!(await page.eval(`document.querySelector('#form-new input[name="mode"][value="online"]').disabled`))) {
    throw new Error("Online mode radio should be disabled in offline mode");
  }

  step = "start solo bot game in offline wasm engine";
  await startGame(page, { level: "easy", seat: "1", seed: "42" });
  await page.waitFor(`document.querySelectorAll("#board .hex-tile").length === 19`, 15000, "offline board rendered");
  await page.waitFor(`document.querySelectorAll("#board .v-target").length > 0`, 10000, "setup village targets");

  step = "ask coach for hint and place village + trail";
  await page.eval(`document.querySelector("#btn-hint").click()`);
  await page.waitFor(`document.querySelectorAll("#coach-out .opt").length > 0`, 10000, "offline coach hint");
  await page.eval(`document.querySelector("#board .v-target").dispatchEvent(new MouseEvent("click", { bubbles: true }))`);
  await page.waitFor(`document.querySelectorAll("#board .e-target").length > 0`, 10000, "setup trail targets");
  await page.eval(`document.querySelector("#board .e-target").dispatchEvent(new MouseEvent("click", { bubbles: true }))`);

  step = "bots step and background review finishes";
  await page.waitFor(`document.querySelectorAll("#log li").length >= 4`, 15000, "bot setup actions");
  await page.waitFor(`document.querySelectorAll("#reviews .rev").length >= 1`, 15000, "offline background coach review");

  step = "undo works offline";
  await page.eval(`document.querySelector("#btn-undo").click()`);
  await page.waitFor(`document.querySelectorAll("#board .e-target").length > 0`, 10000, "undone back to setup trail");
  await page.eval(`document.querySelector("#board .e-target").dispatchEvent(new MouseEvent("click", { bubbles: true }))`);
  await page.waitFor(`document.querySelectorAll("#log li").length >= 4`, 15000, "bots stepped again after undo");
  const logsBeforeReload = await page.eval(`document.querySelectorAll("#log li").length`);

  step = "true airplane mode reload immediately (< 3s) after bot turns from service worker and IndexedDB resume";
  await page.cdp("Network.enable");
  await page.cdp("Network.emulateNetworkConditions", {
    offline: true,
    latency: 0,
    downloadThroughput: 0,
    uploadThroughput: 0,
  });
  await page.goto(URL);
  await page.waitFor(`!document.querySelector("#btn-offline").hidden && document.querySelectorAll("#board .hex-tile").length === 19`, 15000, "resumed board while completely offline");
  await page.waitFor(`document.querySelectorAll("#log li").length >= ${logsBeforeReload}`, 10000, "bot turns persisted across immediate offline reload");

  step = "saved games and replay work completely offline";
  await page.eval(`document.querySelector("#btn-games").click()`);
  await page.waitFor(`document.querySelector("#dlg-games").open && document.querySelectorAll("#games-body tbody tr").length >= 1`, 10000, "saved game listed offline");
  await page.eval(`document.querySelector('#games-body button[data-do="replay"]').click()`);
  await page.waitFor(`!document.querySelector("#replay-bar").hidden`, 10000, "replay opened offline");
  await page.eval(`document.querySelector("#rp-close").click()`);

  step = "check page errors";
  if (page.errors.length) throw new Error(page.errors.join(" | "));
  console.log("ok: offline WASM play, coach hints/reviews, undo, Service Worker airplane-mode reload, IndexedDB resume & replay");
} catch (e) {
  console.error(`FAILED ${step}: ${e.message}`);
  if (page) {
    console.error("errors:", page.errors, "logs:", page.logs);
  }
  process.exitCode = 1;
} finally {
  if (page) await page.close();
}
