// Accounts on a public server (hexfield-web --accounts): passkey sign-up and sign-in,
// and the admin's list of who may host. The server checks everything; this asks and shows.

import { openNewGame } from "./dialogs.js";
import { modal, toast } from "./effects.js";
import { offline, setOfflineMode, wantManualOffline } from "./offline.js";
import { G, S, api, flushPrefsSync, hydrateAccountPrefs, resetLocalPrefs, useOfflineSession } from "./state.js";
import { $, esc } from "./util.js";

let onPlayOffline = null;
export function setOfflineHandler(fn) { onPlayOffline = fn; }

const DEFAULT_ME = Object.freeze({ accounts: false, admin: false, host: true, user: null, lan: null });
const hasInviteParam = () => new URLSearchParams(location.search).has("g");

export function activateOffline(reason) {
  setOfflineMode(true, reason);
  useOfflineSession(true);
  G.me = { ...DEFAULT_ME, offline: true };
  syncAccountUI();
  return G.me;
}

const b64u = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf))).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
const bytes = (s) => Uint8Array.from(atob(s.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));

export function syncAccountUI() {
  const me = G.me || DEFAULT_ME;
  const btn = $("#btn-account");
  btn.hidden = offline.active || !me.accounts;
  btn.querySelector("span").textContent = me.user ? me.user.name : me.admin ? "Admin" : "Sign in";
  const offBtn = $("#btn-offline");
  if (offBtn) {
    offBtn.hidden = !offline.active;
    offBtn.title = offline.reason === "manual"
      ? "Playing offline on this device — click to return online"
      : "No server connection — playing offline on this device (click to reconnect)";
  }
  // the new game dialog can't be closed before there is a game: the account is reachable from it too
  $("#new-account").hidden = offline.active || !me.accounts || !(me.user || me.admin);
  $("#new-account").textContent = me.admin ? "Accounts…" : "Account…";
  $("#new-account").title = me.user ? `Signed in as ${me.user.name}` : "Approve who may host";
  // what only a host (or offline player) can use (the server refuses the rest anyway)
  const canHost = offline.active || !!me.host;
  for (const id of ["#btn-new", "#btn-games", "#over-replay", "#over-new"]) {
    const el = $(id);
    if (el) el.hidden = !canHost;
  }
}

// who this browser is: { accounts, admin, host, lan, user: { name, host } | null }.
// When offline or unreachable on boot, switches cleanly to the local in-browser engine.
export async function loadMe() {
  if (!G.me && (navigator.onLine === false || (!hasInviteParam() && wantManualOffline()))) {
    return activateOffline(navigator.onLine === false ? "network" : "manual");
  }
  if (offline.active) {
    syncAccountUI();
    return G.me;
  }
  try {
    G.me = await api("me");
    if (G.me?.user && G.me?.prefs) hydrateAccountPrefs(G.me.prefs, G.me.user.name);
  } catch (e) {
    if (G.me) throw e;
    if (!e.status || e.status >= 502) return activateOffline("network");
    G.me = { ...DEFAULT_ME };
  }
  syncAccountUI();
  return G.me;
}

async function passkey(fn) {
  if (!window.PublicKeyCredential || !isSecureContext) {
    return toast("Passkeys need a secure page", "Open this site over HTTPS.", "var(--worst)");
  }
  try {
    await fn();
    location.reload();
  } catch (e) {
    if (e.name === "NotAllowedError" || e.name === "AbortError") toast("No passkey used", "", "var(--muted)", 2200);
    else toast("Couldn't sign in", e.message, "var(--worst)");
  }
}

const signIn = () => passkey(async () => {
  const o = await api("signin-options", {});
  const c = await navigator.credentials.get({ publicKey: { ...o, challenge: bytes(o.challenge) } });
  await api("signin", { id: b64u(c.rawId), clientData: b64u(c.response.clientDataJSON),
    authData: b64u(c.response.authenticatorData), signature: b64u(c.response.signature) });
});

const signUp = (name) => passkey(async () => {
  const o = await api("signup-options", { name });
  const c = await navigator.credentials.create({ publicKey: { ...o, challenge: bytes(o.challenge), user: { ...o.user, id: bytes(o.user.id) } } });
  const r = c.response;
  await api("signup", { clientData: b64u(r.clientDataJSON), authData: b64u(r.getAuthenticatorData()),
    publicKey: b64u(r.getPublicKey()), alg: r.getPublicKeyAlgorithm() });
});

// approved yet? then on to the new game dialog, without a reload
async function checkAgain() {
  let me;
  try { me = await loadMe(); } catch (e) { return toast("Couldn't check", e.message, "var(--worst)"); }
  if (!me.host) return toast("Not yet", `The admin hasn't let ${me.user?.name ?? "you"} host yet.`, "var(--muted)", 2600);
  $("#dlg-account").close();
  if (!S) openNewGame(false); // the new game dialog is the news: no toast on top of it
}

async function signOut() {
  await flushPrefsSync({ keepalive: true });
  resetLocalPrefs();
  try { await api("signout", {}); } catch { /* the cookie goes either way on reload */ }
  location.reload();
}

// The account dialog: sign in or up, a note for someone who can't host yet, or (from the
// top bar) who you are, with the admin's list of accounts.
export function openAccount() {
  const me = G.me, dlg = $("#dlg-account"), body = $("#account-body");
  const invited = hasInviteParam();
  // closable once there is something behind it: a game, or the means to start one
  const closable = me.host || !!S;
  dlg.setAttribute("closedby", closable ? "any" : "none");
  $("#account-close").hidden = !closable;
  const offlineBlock = `<div class="acct-offline">
    <p class="muted">Just want to play against bots? Run Hexfield offline right in your browser — saved on this device.</p>
    <div class="dlg-actions"><button class="btn ghost" id="acct-offline" type="button">Play offline against bots</button></div>
  </div>`;
  if (!me.user && !me.admin) {
    $("#account-title").textContent = "Sign in to play";
    body.innerHTML = `<p class="muted">${invited ? "You've been invited to a game: sign in to take your seat." : "Accounts here use passkeys: no password, no email."}</p>
      <div class="dlg-actions"><button class="btn primary obvious" id="acct-signin" autofocus>Sign in with a passkey</button></div>
      <form id="acct-signup" class="acct-new"><h3>New here?</h3>
        <label class="field">Your name<input name="name" maxlength="14" autocomplete="nickname" required></label>
        <div class="dlg-actions"><button class="btn">Create an account</button></div></form>${invited ? "" : offlineBlock}`;
  } else if (!me.host) {
    $("#account-title").textContent = `Hi, ${me.user.name}`;
    body.innerHTML = `<p>You can play in any game you're invited to: open its invite link.</p>
      <p class="muted">Starting your own games needs the admin's approval. Ask them to let <b>${esc(me.user.name)}</b> host.</p>
      <div class="dlg-actions"><button class="btn ghost" id="acct-signout">Sign out</button><button class="btn primary obvious" id="acct-check" autofocus>Check again</button></div>${offlineBlock}`;
  } else {
    $("#account-title").textContent = me.admin ? "Accounts & Admin" : `Signed in as ${me.user.name}`;
    const myAccountBlock = me.user
      ? `<div class="acct-self">
          <div>
            <b>${esc(me.user.name)}</b>
            <span class="muted">${me.admin ? " · Admin & Host" : " · Host"} · Games and preferences sync across your devices.</span>
          </div>
          <button class="btn ghost" id="acct-signout">Sign out</button>
        </div>`
      : `<div class="acct-self acct-self-prompt">
          <div>
            <b>Play as your own player account</b>
            <p class="muted" style="margin:3px 0 0">Sign in or create a passkey so your games, progress, and preferences sync across all your devices while you also approve other players.</p>
          </div>
          <div class="dlg-actions" style="margin-top:10px"><button class="btn primary" id="acct-signin" type="button">Sign in with passkey</button></div>
          <form id="acct-signup" class="acct-new"><h3>Create your admin player account</h3>
            <label class="field">Your name<input name="name" maxlength="14" autocomplete="nickname" required></label>
            <div class="dlg-actions"><button class="btn">Create &amp; auto-approve</button></div></form>
        </div>`;
    const adminBlock = me.admin
      ? `<div class="acct-admin">
          <h3>Manage users</h3>
          <p class="muted">Anyone can sign up to join invited games. Approve players who may host their own tables, or reject/remove accounts.</p>
          <div id="acct-users" class="table-x"><p class="muted">Loading…</p></div>
        </div>`
      : "";
    body.innerHTML = myAccountBlock + adminBlock;
    if (me.admin) loadUsers();
  }
  modal(dlg);
}

async function loadUsers(data) {
  try {
    const { users } = data || await api("accounts");
    const myName = (G.me?.user?.name || "").toLowerCase();
    const pending = users.filter((u) => !u.host);
    const approved = users.filter((u) => u.host);
    const pendingHtml = pending.length
      ? `<div class="acct-pending">
          <div class="sec-kicker" style="margin-top:0">Pending approval (${pending.length})</div>
          <div class="acct-req-list">${pending.map((u) => `<div class="acct-req">
            <div><b>${esc(u.name)}</b> <span class="muted">joined ${new Date(u.created * 1000).toLocaleDateString()}</span></div>
            <div class="acct-req-acts">
              <button class="btn primary" type="button" data-approve="${esc(u.id)}">Approve</button>
              <button class="btn ghost danger" type="button" data-delete="${esc(u.id)}" data-name="${esc(u.name)}" data-reject="1">Reject</button>
            </div>
          </div>`).join("")}</div>
        </div>`
      : "";
    const tableHtml = users.length
      ? `<table class="info-table"><thead><tr><th>Name</th><th>Joined</th><th>Last sign-in</th><th>May host</th><th></th></tr></thead><tbody>${
        [...pending, ...approved].map((u) => {
          const isMe = !!myName && u.name.toLowerCase() === myName;
          return `<tr>
            <td>${esc(u.name)}${isMe ? ` <span class="p-tag">you</span>` : ""}</td>
            <td>${new Date(u.created * 1000).toLocaleDateString()}</td>
            <td>${u.seen ? new Date(u.seen * 1000).toLocaleDateString() : "—"}</td>
            <td><input type="checkbox" data-user="${esc(u.id)}" ${u.host ? "checked" : ""} aria-label="${esc(u.name)} may host"></td>
            <td>${isMe ? `<span class="muted" style="font-size:12px">—</span>` : `<button class="btn ghost danger" type="button" data-delete="${esc(u.id)}" data-name="${esc(u.name)}">Delete</button>`}</td>
          </tr>`;
        }).join("")}</tbody></table>`
      : `<p class="muted">No accounts yet.</p>`;
    $("#acct-users").innerHTML = pendingHtml + tableHtml;
  } catch (e) {
    $("#acct-users").innerHTML = `<p class="muted">Couldn't load the accounts: ${esc(e.message)}</p>`;
  }
}

export function wireAccount() {
  $("#btn-account").onclick = () => openAccount();
  $("#new-account").onclick = () => openAccount();
  const body = $("#account-body");
  body.addEventListener("click", (e) => {
    if (e.target.id === "acct-signin") signIn();
    else if (e.target.id === "acct-signout") signOut();
    else if (e.target.id === "acct-check") checkAgain();
    else if (e.target.id === "acct-offline") onPlayOffline?.();
    else if (e.target.dataset.approve) {
      api("accounts", { id: e.target.dataset.approve, host: true })
        .then((d) => { loadUsers(d); toast("Player approved to host", "", "var(--good)", 2200); },
          (err) => toast("Couldn't approve", err.message, "var(--worst)"));
    } else if (e.target.dataset.delete) {
      const verb = e.target.dataset.reject ? "Reject and delete" : "Delete";
      if (confirm(`${verb} ${e.target.dataset.name}'s account and saved games?`)) {
        api("accounts", { id: e.target.dataset.delete, delete: true }).then(loadUsers, (err) => toast("Couldn't delete", err.message, "var(--worst)"));
      }
    }
  });
  body.addEventListener("submit", (e) => {
    e.preventDefault();
    signUp(e.target.elements.name.value);
  });
  body.addEventListener("change", async (e) => {
    const id = e.target.dataset.user;
    if (!id) return;
    try { await loadUsers(await api("accounts", { id, host: e.target.checked })); } catch (err) {
      toast("Couldn't change that", err.message, "var(--worst)");
      e.target.checked = !e.target.checked;
    }
  });
}
