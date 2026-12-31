// Tactile tabletop sound effects synthesized with Web Audio API (zero external assets).
// Quiet, organic Foley cues: wood thocks, dice clacks, parchment cards, brass chimes.

import { prefs } from "./state.js";

let ctx = null;
let noiseBuf = null;

function audio(allowHidden = false) {
  if (!prefs.sound || (document.hidden && !allowHidden)) return null;
  const AC = window.AudioContext || window.webkitAudioContext;
  if (!AC) return null;
  if (!ctx) {
    try { ctx = new AC(); } catch { return null; }
  }
  if (ctx.state === "suspended") {
    ctx.resume().catch(() => {});
  }
  return ctx.state === "running" ? ctx : null;
}

function getNoise(ac) {
  if (noiseBuf && noiseBuf.sampleRate === ac.sampleRate) return noiseBuf;
  const len = Math.floor(ac.sampleRate * 0.14);
  const buf = ac.createBuffer(1, len, ac.sampleRate);
  const data = buf.getChannelData(0);
  for (let i = 0; i < len; i++) data[i] = Math.random() * 2 - 1;
  noiseBuf = buf;
  return buf;
}

function tone(ac, { freq, to = freq, type = "sine", start = 0, dur = 0.12, gain = 0.08 }) {
  const t0 = ac.currentTime + start;
  const osc = ac.createOscillator();
  const g = ac.createGain();
  osc.type = type;
  osc.frequency.setValueAtTime(freq, t0);
  if (to !== freq) osc.frequency.exponentialRampToValueAtTime(Math.max(20, to), t0 + dur);
  g.gain.setValueAtTime(0.0001, t0);
  g.gain.linearRampToValueAtTime(gain, t0 + Math.min(0.012, dur * 0.25));
  g.gain.exponentialRampToValueAtTime(0.0001, t0 + dur);
  osc.connect(g);
  g.connect(ac.destination);
  osc.start(t0);
  osc.stop(t0 + dur + 0.01);
}

function burst(ac, { freq = 1400, q = 2.2, start = 0, dur = 0.045, gain = 0.06 }) {
  const t0 = ac.currentTime + start;
  const src = ac.createBufferSource();
  src.buffer = getNoise(ac);
  const flt = ac.createBiquadFilter();
  flt.type = "bandpass";
  flt.frequency.setValueAtTime(freq, t0);
  flt.Q.setValueAtTime(q, t0);
  const g = ac.createGain();
  g.gain.setValueAtTime(0.0001, t0);
  g.gain.linearRampToValueAtTime(gain, t0 + 0.005);
  g.gain.exponentialRampToValueAtTime(0.0001, t0 + dur);
  src.connect(flt);
  flt.connect(g);
  g.connect(ac.destination);
  src.start(t0);
  src.stop(t0 + dur + 0.01);
}

// Unlock audio context smoothly on user gesture; resolves true once running.
export async function unlockAudio() {
  const AC = window.AudioContext || window.webkitAudioContext;
  if (!AC || !prefs.sound) return false;
  if (!ctx) { try { ctx = new AC(); } catch { return false; } }
  if (ctx.state === "suspended") {
    try { await ctx.resume(); } catch { return false; }
  }
  return ctx.state === "running";
}

const HAPTICS = {
  roll: 12,
  seven: [18, 28, 22],
  build: 16,
  town: [14, 24, 24],
  trade: [10, 20, 12],
  venture: 14,
  award: [16, 26, 28],
  win: [20, 36, 20, 36, 48],
};

function haptic(kind) {
  if (!prefs.sound || document.hidden || !navigator.vibrate) return;
  const pat = HAPTICS[kind];
  if (pat) { try { navigator.vibrate(pat); } catch { /* ignore */ } }
}

export function playSound(kind, allowHidden = false) {
  haptic(kind);
  const ac = audio(allowHidden);
  if (!ac) return;
  switch (kind) {
    case "roll":
      // Wooden dice tumble: 3 crisp clacks
      burst(ac, { freq: 1850, q: 3.0, start: 0.0, dur: 0.032, gain: 0.065 });
      tone(ac, { freq: 420, to: 210, type: "triangle", start: 0.0, dur: 0.035, gain: 0.05 });
      burst(ac, { freq: 2150, q: 3.2, start: 0.065, dur: 0.03, gain: 0.055 });
      tone(ac, { freq: 520, to: 260, type: "triangle", start: 0.065, dur: 0.032, gain: 0.045 });
      burst(ac, { freq: 1650, q: 2.6, start: 0.135, dur: 0.04, gain: 0.075 });
      tone(ac, { freq: 380, to: 180, type: "triangle", start: 0.135, dur: 0.045, gain: 0.06 });
      break;
    case "seven":
      // Dice rattle followed by tense low resonant warning
      playSound("roll");
      tone(ac, { freq: 196, to: 155.5, type: "triangle", start: 0.19, dur: 0.28, gain: 0.07 });
      tone(ac, { freq: 146.8, to: 138.6, type: "sine", start: 0.22, dur: 0.3, gain: 0.06 });
      break;
    case "produce":
      // Light parchment rustle + warm rising wood chime
      burst(ac, { freq: 2800, q: 1.4, start: 0, dur: 0.045, gain: 0.032 });
      tone(ac, { freq: 523.25, type: "sine", start: 0.03, dur: 0.13, gain: 0.045 });
      tone(ac, { freq: 659.25, type: "sine", start: 0.09, dur: 0.16, gain: 0.04 });
      break;
    case "build":
      // Warm carved wood piece placed on the map
      burst(ac, { freq: 920, q: 2.0, start: 0, dur: 0.035, gain: 0.065 });
      tone(ac, { freq: 240, to: 115, type: "triangle", start: 0, dur: 0.075, gain: 0.085 });
      tone(ac, { freq: 440, type: "sine", start: 0.035, dur: 0.11, gain: 0.035 });
      break;
    case "town":
      // Deeper resonant double-thock + brass harmonic for town upgrade
      burst(ac, { freq: 860, q: 1.8, start: 0, dur: 0.04, gain: 0.07 });
      tone(ac, { freq: 220, to: 110, type: "triangle", start: 0, dur: 0.09, gain: 0.085 });
      tone(ac, { freq: 440, type: "sine", start: 0.05, dur: 0.14, gain: 0.045 });
      tone(ac, { freq: 659.25, type: "sine", start: 0.11, dur: 0.2, gain: 0.05 });
      break;
    case "trade":
      // Crisp antique brass double chime
      tone(ac, { freq: 698.46, type: "sine", start: 0, dur: 0.14, gain: 0.05 });
      tone(ac, { freq: 880, type: "sine", start: 0.075, dur: 0.2, gain: 0.055 });
      break;
    case "venture":
      // Card draw flutter + warm gold triad
      burst(ac, { freq: 3100, q: 1.5, start: 0, dur: 0.05, gain: 0.04 });
      tone(ac, { freq: 587.33, type: "triangle", start: 0.04, dur: 0.14, gain: 0.04 });
      tone(ac, { freq: 739.99, type: "sine", start: 0.1, dur: 0.18, gain: 0.045 });
      break;
    case "bandit":
      // Muted low thud for robber / steal / discard
      burst(ac, { freq: 480, q: 1.6, start: 0, dur: 0.055, gain: 0.06 });
      tone(ac, { freq: 165, to: 92, type: "triangle", start: 0, dur: 0.14, gain: 0.075 });
      break;
    case "turn":
      // Soft attentive bell when your turn starts
      tone(ac, { freq: 587.33, type: "sine", start: 0, dur: 0.16, gain: 0.038 });
      tone(ac, { freq: 880, type: "sine", start: 0.07, dur: 0.22, gain: 0.032 });
      break;
    case "award":
      // Celebratory major triad
      [523.25, 659.25, 783.99, 1046.5].forEach((f, i) =>
        tone(ac, { freq: f, type: "sine", start: i * 0.065, dur: 0.24, gain: 0.045 }));
      break;
    case "win":
      [523.25, 659.25, 783.99, 1046.5, 1318.5].forEach((f, i) =>
        tone(ac, { freq: f, type: "triangle", start: i * 0.08, dur: 0.34, gain: 0.05 }));
      break;
    case "tick":
      burst(ac, { freq: 2400, q: 3.5, start: 0, dur: 0.018, gain: 0.025 });
      break;
  }
}

// Expressive read-aloud narration using built-in Web Speech API (zero deps, works offline).
export const VOICE_STYLES = [
  { id: "cheerful", icon: "🌟", name: "Cheerful", rate: 1.0, pitch: 1.15, sample: "Woohoo! Tap a glowing spot to build your island!" },
  { id: "captain", icon: "🏴‍☠️", name: "Captain", rate: 0.94, pitch: 0.88, sample: "Ahoy matey! Roll them dice and claim yer treasure!" },
  { id: "robot", icon: "🤖", name: "Robot", rate: 1.08, pitch: 1.34, sample: "Beep boop! Island sensors ready. Let us build!" },
  { id: "storyteller", icon: "🧚", name: "Gentle", rate: 0.87, pitch: 1.05, sample: "Once upon an island, a bright new village awaited." },
  { id: "classic", icon: "📢", name: "Classic", rate: 0.98, pitch: 1.0, sample: "Your turn! Roll the dice, build, or trade." },
];

const styleById = (id) => VOICE_STYLES.find((v) => v.id === id) || VOICE_STYLES[0];

function voiceRank(v) {
  const n = `${v.name || ""} ${v.voiceURI || ""}`.toLowerCase();
  const lang = (v.lang || "").toLowerCase();
  let sc = lang.startsWith("en") ? 40 : 0;
  if (lang === "en-us" || lang === "en-gb" || lang === "en-au" || lang === "en-in") sc += 10;
  if (/enhanced|premium|natural|neural|siri|google|samantha|karen|moira|daniel|tessa|nicky|aaron/.test(n)) sc += 30;
  if (/compact|espeak|albert|bad news|bells|boing|bubbles|cellos|good news|jester|organ|superstar|trinoids|whisper|wobble|zarvox/.test(n)) sc -= 35;
  if (v.localService) sc += 5;
  return sc;
}

export function listVoices() {
  if (!("speechSynthesis" in window)) return [];
  let raw = [];
  try { raw = window.speechSynthesis.getVoices() || []; } catch { return []; }
  const seen = new Set();
  const out = [];
  for (const v of raw) {
    if (!v.name || seen.has(v.name)) continue;
    seen.add(v.name);
    out.push(v);
  }
  out.sort((a, b) => voiceRank(b) - voiceRank(a) || a.name.localeCompare(b.name));
  // Prefer English voices first, keeping up to 30 crisp options so the dropdown stays friendly.
  const en = out.filter((v) => (v.lang || "").toLowerCase().startsWith("en"));
  return (en.length ? en : out).slice(0, 30);
}

const voiceListeners = new Set();
export function onVoicesReady(fn) {
  voiceListeners.add(fn);
  if ("speechSynthesis" in window && !onVoicesReady._wired) {
    onVoicesReady._wired = true;
    const notify = () => { for (const cb of voiceListeners) cb(); };
    if (window.speechSynthesis.addEventListener) window.speechSynthesis.addEventListener("voiceschanged", notify);
    else window.speechSynthesis.onvoiceschanged = notify;
  }
}

function pickVoice(wantedName) {
  const voices = listVoices();
  if (!voices.length) return null;
  if (wantedName) {
    const exact = voices.find((v) => v.name === wantedName);
    if (exact) return exact;
  }
  return voices[0];
}

function stylizeLine(clean, styleId) {
  if (styleId === "classic" || styleId === "storyteller") return clean;
  const low = clean.toLowerCase();
  const isIncomingOffer = /offers you a trade|wants to swap/.test(low);
  if (styleId === "captain") {
    if (isIncomingOffer) return `Ahoy! ${clean}`;
    if (/roll/.test(low)) return "Ahoy! Spin them dice, captain!";
    if (/1st village|first village/.test(low)) return "Ahoy! Pick a fine harbor for yer first village!";
    if (/2nd village|second village/.test(low)) return "Now plant yer second village on rich shores!";
    if (/bandit/.test(low)) return "Arr! Move that sneaky bandit to another island!";
    if (/your turn|build, swap|nothing to build/.test(low)) return "Your turn, matey! Build, swap treasure, or tap Done!";
    if (/win/.test(low)) return `Shiver me timbers! ${clean}`;
    return `Ahoy! ${clean}`;
  }
  if (styleId === "robot") {
    if (isIncomingOffer) return `Incoming trade signal! ${clean}`;
    if (/roll/.test(low)) return "Beep boop! Dice launcher ready. Tap Roll!";
    if (/village/.test(low)) return "Beep! Select a glowing spot for your village!";
    if (/bandit/.test(low)) return "Alert! Beep! Relocate the bandit!";
    if (/your turn|build, swap|nothing to build/.test(low)) return "Systems online! Build, swap cards, or tap Done!";
    if (/win/.test(low)) return `Victory detected! Beep boop! ${clean}`;
    return `Beep boop! ${clean}`;
  }
  // Cheerful Guide
  if (isIncomingOffer) return clean;
  if (/roll/.test(low)) return "Yay, your turn! Tap Roll dice!";
  if (/1st village|first village/.test(low)) return "Let's go! Tap a glowing spot for your first village!";
  if (/2nd village|second village/.test(low)) return "Awesome! Pick one more glowing spot for your second village!";
  if (/trail/.test(low)) return "Tap a glowing path to build your trail!";
  if (/bandit/.test(low)) return "Whoa, a seven! Tap a hex to move the bandit!";
  if (/done/.test(low)) return "Your turn! Build something cool, swap cards, or tap Done!";
  return clean;
}

let lastSpoken = "";
let lastSpokenKey = "";
let lastSpokenAt = 0;
let eventHoldUntil = 0;
export function speak(text, { force = false, style = null, voiceName = null, raw = false, priority = false, key = null } = {}) {
  if ((!force && !prefs.voice) || document.hidden || !("speechSynthesis" in window)) return;
  const now = Date.now();
  // Don't let a synchronous status render() immediately cut off a build/award/win celebration cheer.
  if (!force && !priority && now < eventHoldUntil) return;
  const clean = String(text || "")
    .replace(/★/g, " stars ")
    .replace(/[^\p{L}\p{N}\s,!?.''-]/gu, "")
    .replace(/\s+/g, " ")
    .trim();
  if (!clean) return;
  const st = styleById(style ?? prefs.voiceStyle);
  const spoken = raw ? clean : stylizeLine(clean, st.id);
  if (!force) {
    if (key && key === lastSpokenKey && spoken === lastSpoken) return;
    if (spoken === lastSpoken && now - lastSpokenAt < 3500) return;
  }
  lastSpoken = spoken;
  if (key) lastSpokenKey = key;
  lastSpokenAt = now;
  try {
    window.speechSynthesis.cancel();
    const u = new SpeechSynthesisUtterance(spoken);
    const v = pickVoice(voiceName ?? prefs.voiceName);
    if (v) u.voice = v;
    u.rate = st.rate;
    u.pitch = st.pitch;
    window.speechSynthesis.speak(u);
  } catch { /* unsupported browser speech engine */ }
}

export function previewVoice(styleId = prefs.voiceStyle, voiceName = prefs.voiceName) {
  const st = styleById(styleId);
  speak(st.sample, { force: true, style: st.id, voiceName, raw: true });
}

export function speakEvent(kind) {
  if (!prefs.voice || !prefs.minimal) return;
  const st = prefs.voiceStyle;
  const lines = {
    village: st === "captain" ? "Fine village, captain!" : st === "robot" ? "Beep! Village constructed!" : "Yay! New village!",
    town: st === "captain" ? "A grand harbor town! Double loot!" : st === "robot" ? "Upgrade complete! Shiny town online!" : "Woohoo! Shiny new town!",
    award: st === "captain" ? "Blimey! Two bonus stars!" : st === "robot" ? "Bonus star award unlocked!" : "Awesome! You won a star trophy!",
    win: st === "captain" ? "Huzzah! Ruler of the seven seas!" : st === "robot" ? "Mission complete! You win!" : "Woohoo! You built the greatest island!",
  };
  if (lines[kind]) {
    eventHoldUntil = Date.now() + 2600;
    speak(lines[kind], { raw: true, priority: true });
  }
}

export function stopSpeech() {
  if ("speechSynthesis" in window) {
    try { window.speechSynthesis.cancel(); } catch { /* ignore */ }
  }
}
