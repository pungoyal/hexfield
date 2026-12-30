// Board artwork: illustrated WebP terrain tiles + crisp SVG pieces, tokens, docks and sea compass.
// Everything is lit from the upper left; shadows are plain offset shapes (no SVG filters) so the
// board stays cheap to repaint while targets pulse on top of it.

export const f1 = (n) => Math.round(n * 10) / 10;

// Deterministic PRNG so the same board always deals the same tile variants and crop offsets.
export function seeded(a) {
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export const hexPoints = (cx, cy, r) => Array.from({ length: 6 }, (_, i) => {
  const a = (Math.PI / 180) * (60 * i - 90);
  return `${f1(cx + Math.cos(a) * r)},${f1(cy + Math.sin(a) * r)}`;
}).join(" ");

// Fallback base fills visible only before WebP tiles decode.
const TERRAIN_BASE = {
  timber: ["#547f5d", "#3f6a4b", "#2d5138"],
  clay: ["#d4815c", "#bc6743", "#984a2c"],
  wool: ["#a6c478", "#8eb05f", "#709246"],
  grain: ["#ebd070", "#dbad3e", "#ba8d26"],
  stone: ["#9aa6b2", "#7c8b99", "#5c6a78"],
  badlands: ["#e9dfc9", "#d9ccb1", "#c2b393"],
};

export function boardDefs() {
  const base = Object.entries(TERRAIN_BASE).map(([id, [hi, mid, lo]]) =>
    `<radialGradient id="g-${id}" cx="36%" cy="26%" r="92%"><stop offset="0" stop-color="${hi}"/><stop offset=".58" stop-color="${mid}"/><stop offset="1" stop-color="${lo}"/></radialGradient>`).join("");
  return `
    ${base}
    <clipPath id="hexclip"><polygon points="${hexPoints(0, 0, 59)}"/></clipPath>
    <clipPath id="dockclip"><circle cx="0" cy="-4.2" r="10.2"/></clipPath>
    <linearGradient id="rim" x1=".18" y1="0" x2=".82" y2="1"><stop offset="0" stop-color="#f7f1e3" stop-opacity=".38"/><stop offset=".42" stop-color="#f7f1e3" stop-opacity="0"/><stop offset=".58" stop-color="#0d171a" stop-opacity="0"/><stop offset="1" stop-color="#0d171a" stop-opacity=".32"/></linearGradient>
    <radialGradient id="vignette" cx="50%" cy="48%" r="64%"><stop offset=".64" stop-color="#0d171a" stop-opacity="0"/><stop offset="1" stop-color="#0d171a" stop-opacity=".24"/></radialGradient>
    <radialGradient id="g-token" cx="35%" cy="28%" r="76%"><stop offset="0" stop-color="#fbf7ee"/><stop offset=".65" stop-color="#efe6d3"/><stop offset="1" stop-color="#d8cbb2"/></radialGradient>
    <linearGradient id="g-bandit" x1=".15" y1="0" x2=".85" y2="1"><stop offset="0" stop-color="#485358"/><stop offset=".45" stop-color="#222a2e"/><stop offset="1" stop-color="#0f1518"/></linearGradient>
    <linearGradient id="g-brass" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#f5d27e"/><stop offset=".5" stop-color="#c99535"/><stop offset="1" stop-color="#865d17"/></linearGradient>
    <linearGradient id="g-wood-ring" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#9c754d"/><stop offset="1" stop-color="#5d4026"/></linearGradient>
    <pattern id="waves" width="96" height="96" patternUnits="userSpaceOnUse">
      <path d="M96 0H0V96" fill="none" stroke="#9bc2cf" stroke-opacity=".045" stroke-width="1" stroke-dasharray="3 5"/>
      <path d="M12 24q10-4 20 0t20 0" fill="none" stroke="#b9dce6" stroke-opacity=".09" stroke-width="1.15" stroke-linecap="round"/>
      <path d="M54 72q9-3.5 18 0t18 0" fill="none" stroke="#b9dce6" stroke-opacity=".065" stroke-width="1.05" stroke-linecap="round"/>
    </pattern>`;
}

// One illustrated hex tile around the origin (radius 60), deterministic per (hex, index).
export function terrain(hex, index) {
  const res = hex.res || "badlands";
  const rand = seeded(7919 * (index + 1) + 131 * (hex.num || 0) + res.length);
  const variant = ((index + (hex.num || 0)) & 1) + 1;
  const zoom = 1.03 + rand() * 0.06;
  const size = f1(124 * zoom);
  const half = size / 2;
  const dx = (rand() * 2 - 1) * 2.6;
  const dy = (rand() * 2 - 1) * 2.6;
  return `
    <polygon class="tile" points="${hexPoints(0, 0, 59)}" fill="url(#g-${res})"/>
    <g class="scene" clip-path="url(#hexclip)">
      <image href="art/tile-${res}-${variant}.webp" x="${f1(-half + dx)}" y="${f1(-half + dy)}" width="${size}" height="${size}" preserveAspectRatio="xMidYMid slice"/>
      <polygon points="${hexPoints(0, 0, 60)}" fill="url(#vignette)"/>
    </g>
    <polygon class="rim" points="${hexPoints(0, 0, 57.6)}" fill="none" stroke="url(#rim)" stroke-width="2.2" stroke-linejoin="round"/>
    <polygon class="edge" points="${hexPoints(0, 0, 59)}" fill="none" stroke="#e8dfce" stroke-opacity=".56" stroke-width="1.5" stroke-linejoin="round"/>
    <polygon class="flash" points="${hexPoints(0, 0, 59)}"/>`;
}

// Engraved cartographic compass rose placed in the sea margin.
export function compassRose() {
  return `
    <circle r="34" fill="none" stroke="#9bc2cf" stroke-width=".9" stroke-dasharray="2 3"/>
    <circle r="27" fill="none" stroke="#9bc2cf" stroke-width="1"/>
    <circle r="7.5" fill="none" stroke="#9bc2cf" stroke-width=".9"/>
    <path d="M0-32 4.5-6 0 0Z M32 0 6 4.5 0 0Z M0 32-4.5 6 0 0Z M-32 0-6-4.5 0 0Z" fill="#a8cad6"/>
    <path d="M0-32-4.5-6 0 0Z M32 0 6-4.5 0 0Z M0 32 4.5 6 0 0Z M-32 0-6 4.5 0 0Z" fill="#183038" stroke="#9bc2cf" stroke-width=".75"/>
    <path d="M-19-19-5.5-2.5 0 0Z M19-19 2.5-5.5 0 0Z M19 19 5.5 2.5 0 0Z M-19 19-2.5 5.5 0 0Z" fill="#a8cad6" opacity=".55"/>
    <path d="M-19-19-2.5-5.5 0 0Z M19-19 5.5-2.5 0 0Z M19 19 2.5 5.5 0 0Z M-19 19-5.5 2.5 0 0Z" fill="#183038" stroke="#9bc2cf" stroke-width=".6" opacity=".75"/>
    <circle r="3" fill="url(#g-brass)" stroke="#9bc2cf" stroke-width=".7"/>
    <text y="-38" class="compass-dir">N</text><text y="45" class="compass-dir">S</text>
    <text x="41" y="3.5" class="compass-dir">E</text><text x="-41" y="3.5" class="compass-dir">W</text>`;
}

// ------------------------------------------------------------------ playing pieces
// Carved wooden pieces in the owner's seat colour (--pc), shaded away from upper-left light.
export function villageArt() {
  return `
    <ellipse class="p-shadow" cx="2.6" cy="9.8" rx="14" ry="4.2"/>
    <path class="p-dark" d="M3.6 9.4V-2.2l8.6-3.1v11.6z"/>
    <path class="p-face" d="M-10.8 9.4V-2.2l7.2-8.4 7.2 8.4V9.4z"/>
    <path class="p-roof" d="M-3.6-10.6 5-13.7l7.2 8.4-8.6 3.1z"/>
    <path class="p-line" d="M-10.8 9.4V-2.2l7.2-8.4 8.6-3.1 7.2 8.4v11.6l-8.6 3.1z"/>
    <path class="p-edge" d="M-3.6-10.6l7.2 8.4V9.4M3.6-2.2l8.6-3.1"/>
    <path class="p-door" d="M-5.7 9.4V3.5a2.1 2.1 0 0 1 4.2 0v5.9z"/>
    <path class="p-shine" d="M-9.5-1.9-3.6-8.8"/>`;
}

export function townArt() {
  return `
    <ellipse class="p-shadow" cx="3.2" cy="11.8" rx="19.6" ry="4.8"/>
    <path class="p-dark" d="M10.8 11.4V.2l6.6-2.7v11.2z"/>
    <path class="p-face" d="M-2.4 11.4V.2h13.2v11.2z"/>
    <path class="p-roof" d="M-2.4.2 4.2-2.5h13.2L10.8.2z"/>
    <path class="p-dark" d="M-2.4.2V-7.2l6.6-2.7v7.4z"/>
    <path class="p-face" d="M-15.6 11.4V-7.2l6.6-8 6.6 8v18.6z"/>
    <path class="p-roof" d="M-9-15.2-2.4-17.9l6.6 8-6.6 2.7z"/>
    <path class="p-line" d="M-15.6 11.4V-7.2l6.6-8 6.6-2.7 6.6 8v7.4h13.2v11.2l-6.6 2.7z"/>
    <path class="p-edge" d="M-9-15.2l6.6 8v18.6M-2.4-7.2 4.2-9.9M-2.4.2h13.2v11.2M10.8.2 17.4-2.5"/>
    <path class="p-door" d="M-11.2 11.4V5.4a2.2 2.2 0 0 1 4.4 0v6zM1.6 4.2h2.5v3.2H1.6zM6.1 4.2h2.5v3.2H6.1z"/>
    <path class="p-win" d="M-10.4-5.2h2.8v3.6h-2.8z"/>
    <path class="p-shine" d="M-14.4-6.8-9-13.4"/>`;
}

export function trailArt({ x1, y1, x2, y2 }) {
  const len = Math.hypot(x2 - x1, y2 - y1) || 1;
  let nx = -(y2 - y1) / len, ny = (x2 - x1) / len;
  if (ny > 0 || (ny === 0 && nx > 0)) { nx = -nx; ny = -ny; }
  const off = (k) => `x1="${f1(x1 + nx * k)}" y1="${f1(y1 + ny * k)}" x2="${f1(x2 + nx * k)}" y2="${f1(y2 + ny * k)}"`;
  return `<line class="r-shadow" ${off(-2.6)}/><line class="under" ${off(0)}/><line class="top" ${off(0)}/>
    <line class="low" ${off(-2.3)}/><line class="shine" ${off(2.1)}/>`;
}

export const BANDIT = `
  <ellipse cx="1.8" cy="15.8" rx="13.5" ry="4" fill="#091114" opacity=".48"/>
  <path d="M-11.4 14.4c1.1-6.8 3.6-12.8 5.6-16.8h11.6c2 4 4.5 10 5.6 16.8z" fill="url(#g-bandit)" stroke="#faf6ee" stroke-width="2" stroke-linejoin="round"/>
  <ellipse cx="0" cy="14.4" rx="11.5" ry="2.7" fill="#181f22" stroke="#faf6ee" stroke-width="1.3"/>
  <path d="M-6.4-2.2c2.2 2 10.6 2 12.8 0" fill="none" stroke="url(#g-brass)" stroke-width="2.3" stroke-linecap="round"/>
  <circle cx="0" cy="-8.2" r="7" fill="url(#g-bandit)" stroke="#faf6ee" stroke-width="2"/>
  <path d="M-2.8-10.4a3.6 3.6 0 0 1 4-1.8" fill="none" stroke="#e4ecee" stroke-width="1.4" stroke-linecap="round" opacity=".68"/>`;

export function tokenArt(num, pips) {
  let s = `<circle class="t-shadow" cy="2.4" r="19.6"/><circle class="disc" r="19"/><circle class="t-ring" r="16.2"/>
    <text y="-3">${num}</text>`;
  for (let k = 0; k < 5; k++) s += `<circle class="pip ${k < pips ? "on" : ""}" cx="${f1((k - 2) * 4.5)}" cy="9.4" r="1.55"/>`;
  return s;
}

export function dockBadge(kind) {
  const inner = kind === "any"
    ? `<text class="rate big" y="4.5">3:1</text><text class="any" y="-6.6">any</text>`
    : `<g clip-path="url(#dockclip)"><image href="art/card-${kind}.webp" x="-11" y="-15.2" width="22" height="22" preserveAspectRatio="xMidYMid slice"/></g><circle class="dock-ring" cx="0" cy="-4.2" r="10.2"/><text class="rate" y="12.4">2:1</text>`;
  return `<circle class="pb-shadow" cy="2.4" r="19.6"/><circle class="pb-wood" r="19"/><circle class="pb-brass" r="16.9"/><circle class="pb-face" r="15.5"/>${inner}`;
}
