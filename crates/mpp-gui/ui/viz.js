// SPDX-License-Identifier: GPL-3.0-or-later
// The pictures: falling notes on a piano, the orchestra's seats, and levels by pitch. They draw
// the notes the engine sent with the song (already arranged for the chosen mode) against a clock
// kept in step with the engine's position reports. Nothing here changes what plays.

const DRUMS = 9;

/// A channel's colour, the same in every picture and in the channels table.
export function channelColor(ch, alpha = 1) {
  const hues = [32, 200, 140, 285, 0, 55, 175, 320, 95, 18, 230, 160, 260, 340, 75, 120];
  return `hsla(${hues[ch % 16]}, 72%, 60%, ${alpha})`;
}

// ---- The clock ----

// Positions arrive about ten times a second (only while notes are being sent), so the picture
// runs on its own clock between them and is nudged back into step, or jumps after a seek.
class Clock {
  constructor() {
    this.pos = 0;
    this.at = performance.now();
    this.running = false;
  }
  now() {
    return this.running ? this.pos + (performance.now() - this.at) : this.pos;
  }
  report(ms) {
    const off = ms - this.now();
    if (!this.running || Math.abs(off) > 150) this.set(ms);
    else this.pos += off * 0.25;
  }
  set(ms) {
    this.pos = ms;
    this.at = performance.now();
  }
  run(on) {
    this.set(this.now());
    this.running = on;
  }
}

// ---- The notes, findable by time ----

// Each second of the song lists the notes sounding in it, so a frame only looks at a few.
class Notes {
  constructor(view) {
    this.notes = view?.notes ?? [];
    this.bars = view?.bars ?? [];
    // Channels left out (muted) aren't drawn.
    this.channels = (view?.channels ?? []).filter((c) => !c.muted);
    this.duration = view?.duration ?? 0;
    this.buckets = [];
    for (let i = 0; i < this.notes.length; i++) {
      const [, , , s, e] = this.notes[i];
      for (let b = Math.floor(s / 1000); b <= Math.floor(e / 1000); b++) (this.buckets[b] ??= []).push(i);
    }
    this.seen = new Uint32Array(this.notes.length);
    this.stamp = 0;
    let lo = 127;
    let hi = 0;
    for (const n of this.notes) {
      if (n[0] === DRUMS) continue;
      lo = Math.min(lo, n[1]);
      hi = Math.max(hi, n[1]);
    }
    // The 88 keys, wider if the song goes beyond them.
    this.lo = Math.min(21, lo);
    this.hi = Math.max(108, hi);
  }
  /// Calls `f` for each note sounding at some time between `from` and `to` (ms).
  each(from, to, f) {
    this.stamp++;
    const last = Math.floor(Math.max(from, to) / 1000);
    for (let b = Math.max(0, Math.floor(from / 1000)); b <= last; b++) {
      const list = this.buckets[b];
      if (!list) continue;
      for (const i of list) {
        if (this.seen[i] === this.stamp) continue;
        this.seen[i] = this.stamp;
        const n = this.notes[i];
        if (n[4] >= from && n[3] <= to) f(n);
      }
    }
  }
}

/// How loud a note looks at `t`: a quick rise, a slow fade while held, a short tail after.
function loudness(n, t) {
  const [ch, , vel, s, e] = n;
  if (t < s) return 0;
  const v = vel / 127;
  if (ch === DRUMS) return v * Math.exp(-(t - s) / 180);
  const held = Math.min(t, e) - s;
  const level = v * Math.min(1, held / 15 + 0.3) * (0.45 + 0.55 * Math.exp(-held / 1200));
  return t <= e ? level : level * Math.exp(-(t - e) / 140);
}

// ---- Canvas helpers ----

function fit(canvas) {
  const r = window.devicePixelRatio || 1;
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  if (canvas.width !== Math.round(w * r) || canvas.height !== Math.round(h * r)) {
    canvas.width = Math.round(w * r);
    canvas.height = Math.round(h * r);
  }
  const g = canvas.getContext("2d");
  g.setTransform(r, 0, 0, r, 0, 0);
  g.clearRect(0, 0, w, h);
  return [g, w, h];
}

function roundRect(g, x, y, w, h, r) {
  r = Math.max(0, Math.min(r, w / 2, h / 2));
  g.beginPath();
  g.moveTo(x + r, y);
  g.arcTo(x + w, y, x + w, y + h, r);
  g.arcTo(x + w, y + h, x, y + h, r);
  g.arcTo(x, y + h, x, y, r);
  g.arcTo(x, y, x + w, y, r);
  g.closePath();
}

const BLACK = new Set([1, 3, 6, 8, 10]);
const isBlack = (key) => BLACK.has(key % 12);

// ---- Falling notes ----

const AHEAD = 3000; // ms of music shown above the keys
const FLASH = 60; // ms a key shows released before it's struck again with (almost) no gap

function drawPiano(canvas, notes, t) {
  const [g, w, h] = fit(canvas);
  // Key positions.
  const whites = [];
  for (let k = notes.lo; k <= notes.hi; k++) if (!isBlack(k)) whites.push(k);
  const ww = w / whites.length;
  const kbH = Math.min(h * 0.2, ww * 6);
  const fallH = h - kbH;
  const x = new Map();
  let i = 0;
  for (let k = notes.lo; k <= notes.hi; k++) {
    if (isBlack(k)) x.set(k, [i * ww - ww * 0.3, ww * 0.6]);
    else x.set(k, [i++ * ww, ww]);
  }
  // Bar lines.
  g.strokeStyle = "rgba(255,255,255,0.06)";
  g.lineWidth = 1;
  for (const b of notes.bars) {
    if (b < t || b > t + AHEAD) continue;
    const y = Math.round(fallH - ((b - t) / AHEAD) * fallH) + 0.5;
    g.beginPath();
    g.moveTo(0, y);
    g.lineTo(w, y);
    g.stroke();
  }
  // C lines, faint, so the eye can find its place.
  g.fillStyle = "rgba(255,255,255,0.03)";
  for (let k = notes.lo; k <= notes.hi; k++) if (k % 12 === 0) g.fillRect(x.get(k)[0], 0, 1, fallH);

  // Each key held now (the channel and start of its latest note), and when each key is
  // struck next, if soon.
  const lit = new Map();
  const next = new Map();
  notes.each(t, t + AHEAD, (n) => {
    const [ch, key, vel, s, e] = n;
    if (ch === DRUMS) return;
    if (s > t && s <= t + FLASH && !(next.get(key) < s)) next.set(key, s);
    const [kx, kw] = x.get(key);
    const y0 = fallH - ((Math.min(e, t + AHEAD) - t) / AHEAD) * fallH;
    const y1 = fallH - ((Math.max(s, t) - t) / AHEAD) * fallH;
    // A sliver off each note's end, so a note played again right after reads as two.
    const h = y1 - y0;
    const top = h > 6 ? y0 + 2 : y0;
    g.fillStyle = channelColor(ch, 0.45 + 0.55 * (vel / 127));
    roundRect(g, kx + 1, top, kw - 2, Math.max(2, y1 - top), Math.min(4, kw / 3));
    g.fill();
    if (s <= t && t < e && !(lit.get(key)?.s > s)) lit.set(key, { ch, s });
  });
  // A key about to be struck again rises first, as a real key does: it shows released for the
  // last moment before the next strike (at most half the note, so a quick note still lights).
  // With a gap between the notes it already shows released.
  for (const [key, { s }] of lit) {
    const n = next.get(key);
    if (n !== undefined && t >= Math.max(n - FLASH, s + (n - s) / 2)) lit.delete(key);
  }

  // The keys.
  const gap = Math.max(1, ww * 0.06);
  for (const k of whites) {
    const [kx, kw] = x.get(k);
    g.fillStyle = lit.has(k) ? channelColor(lit.get(k).ch) : "#ece9e0";
    roundRect(g, kx + gap / 2, fallH + 2, kw - gap, kbH - 2, 3);
    g.fill();
  }
  for (let k = notes.lo; k <= notes.hi; k++) {
    if (!isBlack(k)) continue;
    const [kx, kw] = x.get(k);
    g.fillStyle = lit.has(k) ? channelColor(lit.get(k).ch) : "#1b1c26";
    roundRect(g, kx, fallH + 2, kw, kbH * 0.62, 2);
    g.fill();
  }
  // A glow where notes meet the keys.
  for (const [k, { ch }] of lit) {
    const [kx, kw] = x.get(k);
    const grad = g.createLinearGradient(0, fallH - 14, 0, fallH + 2);
    grad.addColorStop(0, channelColor(ch, 0));
    grad.addColorStop(1, channelColor(ch, 0.8));
    g.fillStyle = grad;
    g.fillRect(kx - 2, fallH - 14, kw + 4, 16);
  }
  g.fillStyle = "#f0aa3c";
  g.fillRect(0, fallH, w, 2);
}

// ---- The orchestra ----

// Each player sits where its pan and reverb put it, seen from the audience: pan across the hall,
// reverb as distance (more reverb sounds further away). The standard stage's places are drawn
// faintly as a guide; mpp-core's stage.rs uses the same numbers, and Live's `stage` rule seats
// parts there. Dragging a player moves it: pan and reverb follow, and the level drops a little
// further back.
const PLACES = {
  Strings: [0.36, 90, 150],
  Keyboards: [0.54, 140, 36],
  Woodwinds: [0.54, 90, 50],
  "Guitars and bass": [0.54, 40, 44],
  "Synths and effects": [0.71, 128, 50],
  Brass: [0.71, 60, 56],
  Percussion: [0.86, 90, 70],
  Voices: [1.0, 90, 120],
};
const SEATS = { Strings: 6, Woodwinds: 2, Brass: 3, Percussion: 3, Keyboards: 1, "Guitars and bass": 2, "Synths and effects": 2, Voices: 6 };
const LEFT = 172;
const RIGHT = 8;
const NEAR = 0.3; // the front row's depth, as close as a player comes
const FAR = 1.0;

const clamp = (x, a, b) => Math.min(b, Math.max(a, x));
/// Direction across the hall (degrees) for a pan, and back.
const degOfPan = (pan) => clamp((Math.acos(clamp((pan - 64) / 63, -1, 1)) * 180) / Math.PI, RIGHT, LEFT);
const panOfDeg = (deg) => clamp(Math.round(64 + Math.cos((deg * Math.PI) / 180) * 63), 0, 127);
/// Depth for a reverb, and back: 42 in the front row, 80 at the back.
const depthOfReverb = (rev) => clamp((rev - 20) / 60, NEAR, FAR);
const reverbOfDepth = (d) => clamp(Math.round(20 + 60 * d), 0, 127);
/// The level change for moving from one depth to another: 6 dB quieter from front to back.
function levelFor(level, from, to) {
  const db = (-(to - from) / (FAR - 0.36)) * 6;
  return clamp(Math.round(level * Math.pow(10, db / 40)), 1, 127);
}

class Orchestra {
  constructor() {
    this.level = new Float32Array(16);
    this.hits = []; // [x, y, r, channel] for clicks
    this.moved = new Map(); // channel → [deg, depth]: dragged, until the engine has it
    this.drag = null; // {ch, x, y, from: [deg, depth], start: [x, y], moved}
    this.geom = null;
  }
  /// Each channel's place: where its pan and reverb put it (or where it was dragged).
  places(channels) {
    const out = channels.map((c) => {
      const m = this.moved.get(c.channel);
      return { c, deg: m ? m[0] : degOfPan(c.pan ?? 64), depth: m ? m[1] : depthOfReverb(c.reverb ?? 0) };
    });
    return out;
  }
  draw(canvas, notes, t, dt) {
    const [g, w, h] = fit(canvas);
    const R = Math.min(w * 0.46, h * 0.86);
    const cx = w / 2;
    const cy = h * 0.5 + R * 0.5;
    const at = (r, deg) => [cx + Math.cos((deg * Math.PI) / 180) * r * R, cy - Math.sin((deg * Math.PI) / 180) * r * R];
    this.geom = { R, cx, cy };

    // Each channel's loudness now, rising at once and falling smoothly.
    const now = new Float32Array(16);
    notes.each(t - 700, t, (n) => (now[n[0]] += loudness(n, t)));
    for (let c = 0; c < 16; c++) {
      const v = 1 - Math.exp(-now[c] * 1.4);
      this.level[c] = Math.max(v, this.level[c] - dt / 450);
    }

    // The stage: faint rows, and each section's standard place.
    g.lineWidth = 1;
    g.strokeStyle = "rgba(255,255,255,0.05)";
    for (const r of new Set(Object.values(PLACES).map((p) => p[0]))) {
      g.beginPath();
      g.arc(cx, cy, r * R, (-(LEFT - 1) * Math.PI) / 180, (-(RIGHT + 1) * Math.PI) / 180);
      g.stroke();
    }
    g.font = "10px system-ui, sans-serif";
    g.textAlign = "center";
    g.fillStyle = "rgba(141,144,166,0.28)";
    for (const [name, [r, mid]] of Object.entries(PLACES)) {
      const [lx, ly] = at(r, mid);
      g.fillText(name.toUpperCase(), lx, ly - 9);
    }
    // The conductor.
    g.fillStyle = "#2c2f45";
    g.beginPath();
    g.arc(cx, cy - R * 0.1, Math.max(5, R * 0.035), 0, Math.PI * 2);
    g.fill();

    // The players. Several in one place (a file that pans nothing) are spread a little so each
    // can be seen and picked up.
    this.hits = [];
    const dot = Math.max(3, R * 0.02);
    const gap = dot * 7;
    const placed = [];
    g.font = "11px system-ui, sans-serif";
    for (const p of this.places(notes.channels)) {
      let [x, y] = at(p.depth, p.deg);
      if (this.drag?.ch === p.c.channel && this.drag.moved) [x, y] = [this.drag.x, this.drag.y];
      else {
        for (let k = 1; k < 40 && placed.some(([px, py]) => Math.hypot(px - x, py - y) < gap); k++) {
          const side = k % 2 ? 1 : -1;
          const step = ((Math.ceil(k / 2) * gap) / (p.depth * R)) * (180 / Math.PI);
          [x, y] = at(p.depth, clamp(p.deg + side * step, RIGHT, LEFT));
        }
      }
      placed.push([x, y]);
      const c = p.c;
      const lv = this.level[c.channel];
      const n = c.channel === DRUMS ? 4 : SEATS[c.section] ?? 2;
      // The level shown by the size of the seats: 100 is the usual size.
      const size = dot * clamp(Math.sqrt((c.level ?? 100) / 100), 0.6, 1.25);
      for (let k = 0; k < n; k++) {
        const ox = (k - (n - 1) / 2) * size * 2.4;
        const oy = k % 2 ? size * 1.2 : 0;
        g.beginPath();
        g.arc(x + ox, y + oy, size * (1 + lv * 0.35), 0, Math.PI * 2);
        if (lv > 0.02) {
          g.shadowColor = channelColor(c.channel, 0.9);
          g.shadowBlur = 18 * lv;
          g.fillStyle = channelColor(c.channel, 0.25 + 0.75 * lv);
        } else {
          g.shadowBlur = 0;
          g.fillStyle = channelColor(c.channel, 0.3);
        }
        g.fill();
      }
      g.shadowBlur = 0;
      const label = c.alias ?? c.name;
      g.fillStyle = lv > 0.02 ? "rgba(232,230,223,0.95)" : "rgba(141,144,166,0.85)";
      g.fillText(label, x, y + size * 2 + 14);
      this.hits.push([x, y, Math.max(22, size * 5), c.channel, p.deg, p.depth]);
    }
    if (this.drag?.moved) {
      g.fillStyle = "rgba(232,230,223,0.8)";
      g.fillText(this.dragText ?? "", this.drag.x, this.drag.y - dot * 3 - 6);
    }
    if (!notes.channels.length) {
      g.fillStyle = "#8d90a6";
      g.textAlign = "center";
      g.font = "13px system-ui, sans-serif";
      g.fillText("Play a song to see who's playing.", w / 2, h / 2);
    }
  }
  hitAt(x, y) {
    let best = null;
    let bestD = Infinity;
    for (const hit of this.hits) {
      const d = Math.hypot(hit[0] - x, hit[1] - y);
      if (d < hit[2] && d < bestD) [best, bestD] = [hit, d];
    }
    return best;
  }
  channelAt(x, y) {
    return this.hitAt(x, y)?.[3] ?? null;
  }
  /// The place (degrees, depth) under a point.
  placeAt(x, y) {
    const { R, cx, cy } = this.geom;
    const dx = x - cx;
    const dy = cy - y;
    const deg = clamp((Math.atan2(Math.max(dy, 0.001), dx) * 180) / Math.PI, RIGHT, LEFT);
    return [deg, clamp(Math.hypot(dx, dy) / R, NEAR, FAR)];
  }
}

// ---- Levels by pitch ----

const BANDS = 28;

// Drums by the part of the range they fill: kicks low, toms low-middle, snares middle, hi-hats
// and cymbals high.
function drumBands(key) {
  if (key === 35 || key === 36) return [[0, 1], [1, 0.8], [2, 0.35]];
  if ([41, 43, 45, 47, 48, 50].includes(key)) return [[4, 0.7], [6, 0.7], [8, 0.4]];
  if ([37, 38, 39, 40].includes(key)) return [[10, 0.8], [12, 0.6], [20, 0.35]];
  if ([42, 44, 46, 51, 53, 54, 59, 70].includes(key)) return [[22, 0.5], [24, 0.6], [26, 0.45]];
  if ([49, 52, 55, 57].includes(key)) return [[18, 0.4], [21, 0.6], [24, 0.7], [27, 0.6]];
  return [[14, 0.45], [16, 0.35]];
}

class Levels {
  constructor() {
    // Levels measured from the built-in synth's sound, when it's playing: [time, bands].
    this.heard = null;
    this.bar = new Float32Array(BANDS);
    this.peak = new Float32Array(BANDS);
    this.peakAt = new Float32Array(BANDS);
  }
  draw(canvas, notes, t, dt) {
    const [g, w, h] = fit(canvas);
    const sum = new Float32Array(BANDS);
    const band = (key) => Math.max(0, Math.min(BANDS - 1, Math.floor(((key - 24) / 84) * BANDS)));
    notes.each(t - 700, t, (n) => {
      const v = loudness(n, t);
      if (v <= 0.001) return;
      if (n[0] === DRUMS) {
        for (const [b, k] of drumBands(n[1])) sum[b] += v * k;
        return;
      }
      const b = band(n[1]);
      sum[b] += v;
      // A little of each note's overtones higher up, and the band next to it.
      if (b + 1 < BANDS) sum[b + 1] += v * 0.35;
      if (b > 0) sum[b - 1] += v * 0.2;
      if (b + 4 < BANDS) sum[b + 4] += v * 0.18;
    });
    const now = performance.now();
    const heard = this.heard && now - this.heard[0] < 250 ? this.heard[1] : null;
    for (let b = 0; b < BANDS; b++) {
      const v = heard ? heard[b] ?? 0 : 1 - Math.exp(-sum[b] * 1.1);
      this.bar[b] = Math.max(v, this.bar[b] - dt / 600);
      if (this.bar[b] >= this.peak[b]) {
        this.peak[b] = this.bar[b];
        this.peakAt[b] = now;
      } else if (now - this.peakAt[b] > 700) {
        this.peak[b] = Math.max(this.bar[b], this.peak[b] - dt / 900);
      }
    }
    // Blocks, green to amber to red as they rise.
    const pad = 16;
    const bw = (w - pad * 2) / BANDS;
    const rows = Math.max(8, Math.floor((h - pad * 2 - 18) / 9));
    const bh = (h - pad * 2 - 18) / rows;
    for (let b = 0; b < BANDS; b++) {
      const x = pad + b * bw;
      const lit = Math.round(this.bar[b] * rows);
      for (let r = 0; r < rows; r++) {
        const y = h - pad - 18 - (r + 1) * bh;
        const f = r / rows;
        const hue = f < 0.6 ? 120 - f * 120 : f < 0.85 ? 45 : 8;
        g.fillStyle = r < lit ? `hsl(${hue}, 70%, 55%)` : "rgba(255,255,255,0.035)";
        g.fillRect(x + 2, y + 1, bw - 4, bh - 2);
      }
      const p = Math.round(this.peak[b] * rows);
      if (p > 0) {
        g.fillStyle = "#e8e6df";
        g.fillRect(x + 2, h - pad - 18 - p * bh + 1, bw - 4, 2);
      }
    }
    g.fillStyle = "#8d90a6";
    g.font = "11px system-ui, sans-serif";
    g.textAlign = "left";
    g.fillText("Low", pad, h - pad);
    g.textAlign = "right";
    g.fillText("High", w - pad, h - pad);
    g.textAlign = "center";
    g.fillStyle = "rgba(141,144,166,0.7)";
    g.fillText(heard ? "Measured from the built-in synth's sound" : "Estimated from the notes", w / 2, h - pad);
  }
}

// ---- Putting it together ----

/// Draws into the canvases of the shown tab. `shown()` names it ("piano", "orchestra",
/// "levels" or anything else for none).
export function createViz({ piano, orchestra, levels, shown, onChannelClick, onChannelMove }) {
  const clock = new Clock();
  // A new song is announced before it starts (the output settles after its reset first); the
  // clock starts with the engine's first position report.
  let waiting = false;
  let notes = new Notes(null);
  let delay = 0;
  const band = new Orchestra();
  const meter = new Levels();
  let last = performance.now();

  // A click on a player opens its instrument; dragging moves it.
  const local = (e) => {
    const r = orchestra.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  orchestra.addEventListener("pointerdown", (e) => {
    const [x, y] = local(e);
    const hit = band.hitAt(x, y);
    if (!hit) return;
    orchestra.setPointerCapture(e.pointerId);
    band.drag = { ch: hit[3], x, y, start: [x, y], from: [hit[4], hit[5]], moved: false };
  });
  orchestra.addEventListener("pointermove", (e) => {
    const [x, y] = local(e);
    const d = band.drag;
    if (!d) {
      orchestra.style.cursor = band.channelAt(x, y) === null ? "default" : "grab";
      return;
    }
    if (!d.moved && Math.hypot(x - d.start[0], y - d.start[1]) < 5) return;
    d.moved = true;
    d.x = x;
    d.y = y;
    orchestra.style.cursor = "grabbing";
    const [deg, depth] = band.placeAt(x, y);
    const pan = panOfDeg(deg);
    const ptext = pan === 64 ? "C" : pan < 64 ? `L${Math.round(((64 - pan) / 64) * 100)}` : `R${Math.round(((pan - 64) / 63) * 100)}`;
    band.dragText = `pan ${ptext} · reverb ${reverbOfDepth(depth)}`;
  });
  orchestra.addEventListener("pointerup", (e) => {
    const d = band.drag;
    band.drag = null;
    if (!d) return;
    if (!d.moved) return onChannelClick?.(d.ch);
    const [x, y] = local(e);
    const [deg, depth] = band.placeAt(x, y);
    band.moved.set(d.ch, [deg, depth]);
    const c = notes.channels.find((c) => c.channel === d.ch);
    const changes = [
      { channel: d.ch, name: "pan", value: panOfDeg(deg) },
      { channel: d.ch, name: "reverb", value: reverbOfDepth(depth) },
    ];
    const level = c?.level ?? 100;
    const next = levelFor(level, d.from[1], depth);
    if (next !== level) changes.push({ channel: d.ch, name: "level", value: next });
    onChannelMove?.(changes);
  });
  orchestra.addEventListener("pointercancel", () => (band.drag = null));

  function frame() {
    const now = performance.now();
    const dt = Math.min(100, now - last);
    last = now;
    const t = Math.max(0, Math.min(clock.now(), notes.duration) - delay);
    switch (shown()) {
      case "piano":
        drawPiano(piano, notes, t);
        break;
      case "orchestra":
        band.draw(orchestra, notes, t, dt);
        break;
      case "levels":
        meter.draw(levels, notes, t, dt);
        break;
    }
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  return {
    /// A new song (at its start) or the same song in a new mode (the position follows).
    song(view, started) {
      notes = new Notes(view);
      // The engine has the places now.
      band.moved.clear();
      if (started) {
        clock.run(false);
        clock.set(0);
        waiting = true;
      }
    },
    position(ms) {
      if (waiting) {
        waiting = false;
        clock.set(ms);
        clock.run(true);
      } else {
        clock.report(ms);
      }
    },
    paused(p) {
      waiting = false;
      clock.run(!p);
    },
    stopped() {
      notes = new Notes(null);
      waiting = false;
      clock.run(false);
      clock.set(0);
    },
    /// The built-in synth sounds a little after the note is sent; the picture waits for it.
    output: (name) => (delay = name === "synth" ? 60 : 0),
    /// Levels measured from the synth's sound (0–1 per band, low to high).
    measured: (bands) => (meter.heard = [performance.now(), bands]),
    now: () => clock.now(),
  };
}

/// The picture that suits the mode: the piano for the pianist and for piano music, levels for
/// lo-fi and for bands, the orchestra when there are orchestral sections.
export function suitedPicture(style, arrangement, view) {
  if (style === "pianist") return "piano";
  if (arrangement === "lofi") return "levels";
  const sections = new Set((view?.channels ?? []).map((c) => c.section));
  const melodic = (view?.channels ?? []).filter((c) => c.channel !== DRUMS);
  if (melodic.length && melodic.every((c) => c.section === "Keyboards")) return "piano";
  const orchestral = ["Strings", "Woodwinds", "Brass"].filter((s) => sections.has(s)).length;
  return orchestral >= 2 ? "orchestra" : "levels";
}
