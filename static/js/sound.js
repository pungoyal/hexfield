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

// Optional off-by-default Kid Mode read-aloud narration using built-in Web Speech API (zero deps, works offline).
let lastSpoken = "";
let lastSpokenAt = 0;
export function speak(text) {
  if (!prefs.voice || !prefs.minimal || document.hidden || !("speechSynthesis" in window)) return;
  const clean = String(text || "").replace(/[^\p{L}\p{N}\s,!?.★'-]/gu, "").trim();
  if (!clean) return;
  const now = Date.now();
  if (clean === lastSpoken && now - lastSpokenAt < 3500) return;
  lastSpoken = clean;
  lastSpokenAt = now;
  try {
    window.speechSynthesis.cancel();
    const u = new SpeechSynthesisUtterance(clean);
    u.rate = 0.96;
    u.pitch = 1.06;
    window.speechSynthesis.speak(u);
  } catch { /* unsupported browser speech engine */ }
}

export function stopSpeech() {
  if ("speechSynthesis" in window) {
    try { window.speechSynthesis.cancel(); } catch { /* ignore */ }
  }
}
