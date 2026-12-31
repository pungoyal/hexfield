// End-to-end check of accounts in headless Chrome, with its virtual passkey authenticator.
//
//   HEXFIELD_HOME=$(mktemp -d) cargo run --release --bin hexfield-web -- --accounts --host-key <key> --no-browser &
//   node tools/e2e-accounts.mjs http://localhost:8765/ <key>
//
// Ada signs up and can't host until the admin allows it; then she starts an online game,
// Bob signs up from her invite link and joins under his own name, signs out and back in.
// The address must be localhost (a passkey can't belong to an IP address).

import { launch, startGame } from "./browser.mjs";

const URL = process.argv[2] || "http://localhost:8765/";
const KEY = process.argv[3];
let step = "start";
const pages = [];

async function browser() {
  const p = await launch(URL);
  pages.push(p);
  await p.cdp("WebAuthn.enable", { enableUI: false });
  await p.cdp("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal",
    hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await p.goto(URL);
  return p;
}
const me = (p) => p.eval(`fetch("/api/me").then((r) => r.json())`);
const title = (p, text) => p.waitFor(`document.querySelector("#dlg-account").open && document.querySelector("#account-title").textContent === ${JSON.stringify(text)}`, 10000, `the account dialog: ${text}`);
async function signUp(p, name) {
  await title(p, "Sign in to play");
  await p.eval(`(() => { const f = document.querySelector("#acct-signup"); f.elements.name.value = ${JSON.stringify(name)}; f.requestSubmit(); })()`);
}

try {
  const ada = await browser();
  step = "sign up";
  await signUp(ada, "Ada");
  await title(ada, "Hi, Ada");
  if (!(await ada.eval(`document.querySelector("#btn-new").hidden`))) throw new Error("Ada sees New game before she may host");

  step = "the admin lets Ada host and creates their own player account";
  const admin = await browser();
  await admin.goto(URL + "#host=" + encodeURIComponent(KEY));
  await admin.waitFor(`document.querySelector("#btn-account span").textContent === "Admin"`, 10000, "the admin button");
  await admin.eval(`document.querySelector("#dlg-new").close(); document.querySelector("#btn-account").click()`);
  await admin.waitFor(`document.querySelector('#acct-users [data-approve]')`, 8000, "the pending approval list");
  await admin.eval(`document.querySelector('#acct-users [data-approve]').click()`);
  await admin.waitFor(`document.querySelector('#acct-users input[type=checkbox]')?.checked`, 8000, "Ada may host");
  // Admin can create their own passkey player account directly from the Admin modal and gets auto-approved to host
  await admin.eval(`(() => { const f = document.querySelector("#acct-signup"); f.elements.name.value = "Owner"; f.requestSubmit(); })()`);
  await admin.waitFor(`document.querySelector("#btn-account span").textContent === "Owner"`, 10000, "admin signed in as Owner");
  const adminMe = await me(admin);
  if (!adminMe.admin || !adminMe.host || adminMe.user?.name !== "Owner" || !adminMe.user?.host) {
    throw new Error(`admin account state unexpected: ${JSON.stringify(adminMe)}`);
  }

  step = "Ada hosts";
  await ada.goto(URL);
  await ada.waitFor(`document.querySelector("#dlg-new").open`, 8000, "the new game dialog");
  if (await ada.eval(`document.querySelector("#form-new").elements.name.value`) !== "Ada") throw new Error("the new game doesn't use Ada's name");
  await startGame(ada, { mode: "online", humans: "2", opponents: "1" }, { waitBoard: false });
  await ada.waitFor(`!document.querySelector("#lobby").hidden`, 8000, "the lobby");
  const link = await ada.eval(`document.querySelector("#invite-link").value`);

  step = "Bob joins from the invite";
  const bob = await browser();
  await bob.goto(link);
  await signUp(bob, "Bob");
  await bob.waitFor(`document.querySelector("#dlg-join").open && document.querySelector("#join-ok").textContent.startsWith("Join as Bob")`, 10000, "the join dialog");
  await bob.eval(`document.querySelector("#join-ok").click()`);
  await bob.waitFor(`document.querySelectorAll("#board .hex-tile").length === 19`, 8000, "Bob's board");
  await ada.waitFor(`document.querySelector("#lobby").hidden && document.querySelector("#players").innerText.includes("Bob")`, 8000, "Ada sees Bob arrive");

  step = "Bob saves preferences, signs out and back in, and preferences hydrate";
  await bob.eval(`document.querySelector("#btn-prefs").click()`);
  await bob.waitFor(`document.querySelector("#dlg-prefs").open`, 5000, "Bob opens preferences");
  await bob.eval(`document.querySelector('#pref-emblems [data-emblem="🦊"]').click(); document.querySelector('#pref-colors [data-color="2"]').click(); document.querySelector("#dlg-prefs").close()`);
  await bob.waitFor(`fetch("/api/me").then((r) => r.json()).then((m) => m.prefs?.emblem === "🦊" && m.prefs?.color === 2)`, 8000, "Bob's preferences saved on server");
  await bob.eval(`document.querySelector("#btn-account").click()`);
  await bob.waitFor(`document.querySelector("#acct-signout")`, 8000, "the sign out button");
  await bob.eval(`document.querySelector("#acct-signout").click()`);
  await bob.waitFor(`document.querySelector("#btn-account span").textContent === "Sign in"`, 10000, "signed out");
  if (await bob.eval(`localStorage.getItem("hexfield.emblem")`) !== null) {
    throw new Error("sign-out did not clear user-scoped localStorage prefs");
  }
  await bob.waitFor(`document.querySelectorAll("#board .hex-tile").length === 19`, 8000, "still in the game, by its seat key");
  await bob.eval(`document.querySelector("#btn-account").click()`);
  await bob.waitFor(`document.querySelector("#acct-signin")`, 8000, "the sign in button");
  await bob.eval(`document.querySelector("#acct-signin").click()`);
  await bob.waitFor(`document.querySelector("#btn-account span").textContent === "Bob"`, 10000, "signed in again");
  if ((await me(bob)).user?.name !== "Bob") throw new Error("the server doesn't know Bob");
  await bob.waitFor(`JSON.parse(localStorage.getItem("hexfield.emblem") || '""') === "🦊" && JSON.parse(localStorage.getItem("hexfield.color") || "-1") === 2`, 8000, "Bob's account preferences hydrated on sign-in");

  step = "Ada syncs an offline save into her account without duplicating";
  const adaGamesBefore = await ada.eval(`fetch("/api/games").then((r) => r.json()).then((d) => d.games)`);
  await ada.eval(`(async () => {
    const { offlineApi } = await import("/js/offline.js");
    await offlineApi("new", { mode: "solo", opponents: 2, level: "easy", seed: "55" });
  })()`);
  await ada.eval(`document.querySelector("#btn-games").click()`);
  await ada.waitFor(`document.querySelector("#dlg-games").open && !!document.querySelector('#games-body [data-do="sync-offline"]')`, 8000, "sync offline button");
  await ada.eval(`document.querySelector('#games-body [data-do="sync-offline"]').click()`);
  await ada.waitFor(`!document.querySelector('#games-body [data-do="sync-offline"]')`, 10000, "offline save synced and button cleared");
  const adaGamesAfter = await ada.eval(`fetch("/api/games").then((r) => r.json()).then((d) => d.games)`);
  if (adaGamesAfter.length !== adaGamesBefore.length + 1) {
    throw new Error(`expected ${adaGamesBefore.length + 1} server games after offline sync, got ${adaGamesAfter.length}`);
  }
  await ada.eval(`document.querySelector("#dlg-games").close()`);

  step = "page errors";
  for (const p of pages) if (p.errors.length) throw new Error(p.errors.join(" | "));
  console.log("ok: sign up, approval, admin player account, hosting, joining by invite, prefs sync, offline save sync, sign out and in");
} catch (e) {
  console.error(`FAILED ${step}: ${e.message}`);
  for (const p of pages) {
    console.error(await p.eval(`JSON.stringify({ at: location.href, open: [...document.querySelectorAll("dialog[open]")].map((d) => d.id),
      account: document.querySelector("#account-title").textContent, join: document.querySelector("#join-ok").textContent })`).catch(() => "?"), p.errors, p.logs);
  }
  process.exitCode = 1;
} finally {
  for (const p of pages) await p.close();
}
