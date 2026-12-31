// Kid Trophy & Sticker Shelf — local milestone badges stored in localStorage.
// Celebrates curiosity and progress across games with zero accounts or tracking.

import { esc, save, store } from "./util.js";

export const TROPHIES = [
  { id: "first_win", ico: "🏆", name: "First Victory", desc: "Win your first island adventure", target: 1, key: "wins" },
  { id: "streak_3", ico: "🔥", name: "3-Win Streak", desc: "Win 3 games in a row", target: 3, key: "bestStreak" },
  { id: "towns_5", ico: "🏰", name: "Town Builder", desc: "Build 5 towns across your games", target: 5, key: "towns" },
  { id: "great_trail", ico: "🛤️", name: "Trailblazer", desc: "Claim the Great Trail award", target: 1, key: "longest" },
  { id: "great_patrol", ico: "🛡️", name: "Island Guardian", desc: "Claim the Great Patrol award", target: 1, key: "patrol" },
  { id: "swaps_10", ico: "🤝", name: "Master Swapper", desc: "Complete 10 trades or swaps", target: 10, key: "trades" },
  { id: "stars_50", ico: "🌟", name: "Star Collector", desc: "Earn 50 total stars across games", target: 50, key: "stars" },
  { id: "grand_win", ico: "🗺️", name: "Grand Explorer", desc: "Win on a 6-player 30-hex island", target: 1, key: "grandWins" },
];

const EMPTY = () => ({
  games: 0, wins: 0, streak: 0, bestStreak: 0, towns: 0, longest: 0, patrol: 0, trades: 0, stars: 0, grandWins: 0,
  unlocked: {}, seenGids: [],
});

export function loadTrophies() {
  const raw = store("trophies", null);
  return raw && typeof raw === "object" ? { ...EMPTY(), ...raw, unlocked: { ...(raw.unlocked || {}) }, seenGids: Array.isArray(raw.seenGids) ? raw.seenGids : [] } : EMPTY();
}

// Record a finished game for the human seat and return newly unlocked trophy definitions.
export function recordGameTrophies(S) {
  if (!S || S.phase !== "game_over" || S.spectator || S.human < 0 || !S.summary) return [];
  const data = loadTrophies();
  if (S.gid && data.seenGids.includes(S.gid)) return [];
  if (S.gid) data.seenGids = [...data.seenGids.slice(-99), S.gid];

  const myRow = (S.summary.rows || []).find((r) => r.p === S.human);
  const won = S.winner === S.human;
  data.games += 1;
  if (won) {
    data.wins += 1;
    data.streak += 1;
    data.bestStreak = Math.max(data.bestStreak, data.streak);
    if (S.large) data.grandWins += 1;
  } else {
    data.streak = 0;
  }
  if (myRow) {
    data.towns += myRow.towns || 0;
    data.stars += myRow.fame || 0;
    if (myRow.longest) data.longest += 1;
    if (myRow.patrol) data.patrol += 1;
  }
  if (myRow && typeof myRow.trades === "number") {
    data.trades += myRow.trades;
  } else {
    const traderAward = (S.summary.awards || []).find((a) => a.id === "trader" && (a.players || []).includes(S.human));
    if (traderAward?.value) data.trades += traderAward.value;
    else data.trades += Math.min(3, (S.events || []).filter((e) => e.kind === "trade" && e.p === S.human).length);
  }

  const newly = [];
  for (const t of TROPHIES) {
    if (!data.unlocked[t.id] && (data[t.key] || 0) >= t.target) {
      data.unlocked[t.id] = Date.now();
      newly.push(t);
    }
  }
  save("trophies", data);
  return newly;
}

export function renderTrophyShelf() {
  const data = loadTrophies();
  const got = TROPHIES.filter((t) => data.unlocked[t.id]).length;
  const cards = TROPHIES.map((t) => {
    const val = Math.min(t.target, data[t.key] || 0);
    const done = !!data.unlocked[t.id];
    const pct = Math.round((val / t.target) * 100);
    return `<div class="trophy-card ${done ? "done" : ""}">
      <span class="tr-ico" aria-hidden="true">${t.ico}</span>
      <div class="tr-body">
        <div class="tr-name">${esc(t.name)}</div>
        <div class="tr-desc">${esc(t.desc)}</div>
        ${done ? `<span class="tr-done">★ Unlocked!</span>` : `<div class="tr-bar"><i style="width:${pct}%"></i></div><span class="tr-num">${val} / ${t.target}</span>`}
      </div>
    </div>`;
  }).join("");
  return `<div class="trophy-head">
    <div><b>${got} / ${TROPHIES.length}</b><span>Stickers unlocked</span></div>
    <div><b>${data.wins}</b><span>Victories</span></div>
    <div><b>${data.stars} ★</b><span>Stars earned</span></div>
    <div><b>${data.bestStreak}</b><span>Best win streak</span></div>
  </div>
  <div class="trophy-grid">${cards}</div>`;
}
