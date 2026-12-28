// SPDX-License-Identifier: GPL-3.0-or-later
// The window: shows what the engine reports and sends it what's clicked. No music logic here.

import { createViz, channelColor } from "./viz.js";
import { picker, pickerBusy, voiceOptions } from "./picker.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const dialog = window.__TAURI__.dialog;
const $ = (id) => document.getElementById(id);

let st = null; // the engine's state (get_state)
let position = 0;
let duration = 0;
let paused = false;
let seeking = false;
let renaming = null; // a song's new name being typed in the list ({ pending })

const fmt = (ms) => {
  const s = Math.floor(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};

function toast(message, good = false) {
  const t = $("toast");
  t.textContent = message;
  t.classList.toggle("good", good);
  t.classList.add("on");
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.remove("on"), 6000);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(String(e));
    throw e;
  }
}

// ---- Playlist ----

// `follow`: scroll so the song playing is in view (a new song started).
function renderPlaylist(follow = false) {
  // A name being typed in: the list is drawn again once it's done.
  if (renaming) {
    renaming.pending = true;
    return;
  }
  const ol = $("items");
  // Emptying the list would scroll it to the top: keep the place.
  const scroll = ol.scrollTop;
  ol.innerHTML = "";
  $("empty").style.display = st.items.length ? "none" : "block";
  st.items.forEach((item, i) => {
    const li = document.createElement("li");
    li.dataset.i = i;
    if (i === st.current) li.classList.add("current");
    li.innerHTML = `<span class="grip" title="Drag to reorder">⋮⋮</span><span class="n">${i + 1}</span>`;
    const t = document.createElement("span");
    t.className = "t";
    t.textContent = item.title;
    t.title = item.path;
    const x = document.createElement("button");
    x.className = "x";
    x.textContent = "×";
    x.title = "Remove from playlist";
    x.onclick = (e) => {
      e.stopPropagation();
      reorder(st.items.map((_, j) => j).filter((j) => j !== i));
    };
    li.append(t, x);
    // A click plays the song; the handle drags it and × removes it.
    li.onclick = (e) => {
      if (e.target.closest(".grip, .x, .rename")) return;
      call("play", { index: i });
    };
    li.querySelector(".grip").onpointerdown = (e) => startDrag(e, li, i);
    li.oncontextmenu = (e) => {
      e.preventDefault();
      itemMenu(i, li);
    };
    ol.append(li);
  });
  ol.scrollTop = scroll;
  // Scrolled only as far as needed: a song further down ends up as the last one showing.
  if (follow) ol.querySelector("li.current")?.scrollIntoView({ block: "nearest" });
}

// ---- A song's right-click menu: playlist and file operations ----

const isWindows = navigator.userAgent.includes("Windows");
const trashName = isWindows ? "Recycle Bin" : "Trash";
// The file's name without its folder or extension.
const fileStem = (path) => path.split(/[\\/]/).pop().replace(/\.[^.]*$/, "");
const fileName = (path) => path.split(/[\\/]/).pop();

async function itemMenu(i, li) {
  const { Menu, MenuItem, PredefinedMenuItem } = window.__TAURI__.menu;
  const item = st.items[i];
  const update = (next) => {
    st = next;
    renderPlaylist();
  };
  const menu = await Menu.new({
    items: [
      await MenuItem.new({ text: "Play", action: () => call("play", { index: i }) }),
      await PredefinedMenuItem.new({ item: "Separator" }),
      await MenuItem.new({ text: "Rename…", action: () => startRename(i, li) }),
      await MenuItem.new({
        text: "Duplicate in playlist",
        action: async () => update(await call("duplicate_item", { index: i })),
      }),
      await MenuItem.new({
        text: "Duplicate on disk",
        action: async () => update(await call("copy_item", { index: i })),
      }),
      await PredefinedMenuItem.new({ item: "Separator" }),
      await MenuItem.new({
        text: "Remove from playlist",
        action: () => reorder(st.items.map((_, j) => j).filter((j) => j !== i)),
      }),
      await MenuItem.new({
        text: `Move to ${trashName}…`,
        action: async () => {
          const listed = st.items.filter((x) => x.path === item.path).length;
          const ok = await dialog.ask(
            `Move "${fileName(item.path)}" to the ${trashName}?` +
              (listed > 1 ? ` It's in the playlist ${listed} times; all are removed.` : ""),
            { title: `Move to ${trashName}`, kind: "warning", okLabel: `Move to ${trashName}`, cancelLabel: "Cancel" },
          );
          if (ok) update(await call("trash_item", { index: i }));
        },
      }),
    ],
  });
  await menu.popup();
}

// Renaming in place: the title becomes a box with the file's name. Enter or clicking away
// renames; Escape leaves it as it was.

function startRename(i, li) {
  const item = st.items[i];
  const t = li.querySelector(".t");
  const box = document.createElement("input");
  box.className = "rename";
  box.value = fileStem(item.path);
  box.spellcheck = false;
  t.replaceWith(box);
  box.focus();
  box.select();
  renaming = { pending: false };
  let done = false;
  const finish = async (save) => {
    if (done) return;
    done = true;
    const name = box.value.trim();
    renaming = null;
    if (save && name && name !== fileStem(item.path)) {
      try {
        st = await call("rename_item", { index: i, name });
      } catch {
        // The reason is shown; the list goes back as it was.
      }
    }
    renderPlaylist();
  };
  box.onkeydown = (e) => {
    e.stopPropagation(); // not the player's keyboard shortcuts
    if (e.key === "Enter") finish(true);
    if (e.key === "Escape") finish(false);
  };
  box.onblur = () => finish(true);
}

async function reorder(order) {
  st = await call("set_order", { order });
  renderPlaylist();
}

// Reordering by dragging the grip (pointer events: the window's file drop owns HTML drag and drop).
function startDrag(e, li, from) {
  e.preventDefault();
  li.classList.add("dragging");
  let to = from;
  const rows = [...$("items").children];
  const move = (ev) => {
    rows.forEach((r) => r.classList.remove("over"));
    const over = document.elementFromPoint(ev.clientX, ev.clientY)?.closest("#items li");
    if (over) {
      to = Number(over.dataset.i);
      over.classList.add("over");
    }
  };
  const up = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    rows.forEach((r) => r.classList.remove("over", "dragging"));
    if (to !== from) {
      const order = st.items.map((_, j) => j).filter((j) => j !== from);
      order.splice(to, 0, from);
      reorder(order);
    }
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
}

const songFilters = [
  { name: "Songs and playlists", extensions: ["mid", "midi", "kar", "rmi", "musicxml", "mxl", "xml", "m3u", "m3u8", "csv"] },
];

$("add").onclick = async () => {
  const paths = await dialog.open({ multiple: true, filters: songFilters });
  if (paths?.length) {
    st = await call("add_paths", { paths });
    renderPlaylist();
  }
};
$("add-folder").onclick = async () => {
  const picked = await dialog.open({ directory: true, multiple: true });
  const paths = picked === null ? [] : [].concat(picked);
  if (paths.length) {
    const before = st.items.length;
    st = await call("add_paths", { paths });
    renderPlaylist();
    if (st.items.length === before) toast("No MIDI or MusicXML files there.");
  }
};
$("open").onclick = async () => {
  const path = await dialog.open({ filters: [{ name: "Playlists", extensions: ["m3u", "m3u8", "csv"] }] });
  if (path) {
    st = await call("open_playlist", { path });
    renderPlaylist();
  }
};
$("save").onclick = async () => {
  const path = await dialog.save({ defaultPath: "Playlist.m3u", filters: [{ name: "Playlist", extensions: ["m3u"] }] });
  if (path) await call("save_playlist", { path });
};
$("shuffle").onclick = async () => {
  st = await call("shuffle_list");
  renderPlaylist();
};
$("clear").onclick = () => reorder([]);

// Files dropped on the window.
window.__TAURI__.webviewWindow.getCurrentWebviewWindow().onDragDropEvent(async (e) => {
  const kind = e.payload.type;
  $("drop").classList.toggle("on", kind === "enter" || kind === "over");
  if (kind === "drop" && e.payload.paths?.length) {
    // Sheet music to read (PDFs, pictures) goes to the converter; songs to the list.
    const scans = e.payload.paths.filter(isScan);
    const songs = e.payload.paths.filter((p) => !isScan(p));
    if (songs.length) {
      st = await call("add_paths", { paths: songs });
      renderPlaylist();
      if (st.current === null && st.items.length) call("play", { index: 0 });
    }
    if (scans.length) openConvert(scans);
  }
});

// ---- Transport ----

$("pause").onclick = () => {
  if (st.current === null && st.items.length) call("play", { index: 0 });
  else call("transport", { action: "pause" });
};
$("prev").onclick = () => call("transport", { action: "previous" });
$("next").onclick = () => call("transport", { action: "next" });
$("panic").onclick = () => call("transport", { action: "panic" });
$("seekbar").oninput = () => {
  seeking = true;
  $("pos").textContent = fmt(Number($("seekbar").value));
};
$("seekbar").onchange = () => {
  seeking = false;
  call("seek", { ms: Number($("seekbar").value) });
};
$("repeat").onchange = $("random").onchange = () =>
  call("set_toggles", { repeat: $("repeat").checked, random: $("random").checked });

function renderPosition() {
  $("dur").textContent = fmt(duration);
  $("seekbar").max = Math.max(1, duration);
  if (!seeking) {
    $("seekbar").value = position;
    $("pos").textContent = fmt(position);
  }
  $("pause").textContent = st.current === null || paused ? "▶" : "⏸";
}

// ---- Modes ----

/// The style the song is actually played in: Live plays a piece for piano alone as Pianist.
const playedAs = () => (st.style === "written" ? "written" : st.view?.playedAs ?? st.style);

function renderModes() {
  for (const [group, value] of [["style", st.style], ["arrangement", st.arrangement]]) {
    for (const b of $(group).children) b.classList.toggle("on", b.dataset.v === value);
  }
  // Live chosen, a piano piece playing: Pianist is what's heard, so it's marked too. Live stays
  // chosen for the next song with other instruments.
  const asPianist = st.style === "live" && playedAs() === "pianist";
  const pianist = $("style").querySelector('[data-v="pianist"]');
  pianist.classList.toggle("via", asPianist);
  pianist.title = asPianist
    ? "Playing now: this piece is for piano alone, so Live plays it as one pianist"
    : "Everything on the piano, played like a pianist";
  $("mode-hint").textContent = st.kept_from
    ? `Playing the kept ${st.kept_from} performance with your mix. A mode plays the file again.`
    : asPianist
      ? "Piano piece: Live plays it as Pianist (one pianist). Songs with other instruments play Live."
      : "Switches mid-song, from the same beat";
  $("mode-hint").classList.toggle("note-on", asPianist || !!st.kept_from);
  $("mode-hint").title = $("mode-hint").textContent;
  $("normalize").checked = !!st.normalize;
  $("skip-intro").checked = !!st.skip_intro;
}
for (const group of ["style", "arrangement"]) {
  for (const b of $(group).children) {
    b.onclick = async () => {
      st[group] = b.dataset.v;
      st.kept_from = null;
      renderModes();
      await call("set_mode", { style: st.style, arrangement: st.arrangement });
      if (st.arrangement === "none") st.keep_octave = false;
      renderPerformance();
      if (!$("perf").hidden) renderRules();
    };
  }
}

// ---- Channels ----

/// "Violin (41)", "piano (0/112/1)": the instrument with its number, as the box shows it.
function voiceLabel(c) {
  if (!c.voice) return c.channel === 9 ? "Drums (the device's own kit)" : `${c.name} (the device's default)`;
  return `${c.alias ?? c.name} (${c.voice})`;
}

// ---- The mix: level, pan, reverb, chorus ----

const MIX = [
  ["level", 100, "Volume, 0–127"],
  ["pan", 64, "Where it sits: L100 hard left, C the middle, R100 hard right (or 0–127)"],
  ["reverb", 0, "Reverb, 0–127"],
  ["chorus", 0, "Chorus, 0–127"],
];

/// Pan as shown: "L30", "C", "R45" (percent of the way to that side).
const panText = (v) => (v === 64 ? "C" : v < 64 ? `L${Math.round(((64 - v) / 64) * 100)}` : `R${Math.round(((v - 64) / 63) * 100)}`);

/// A typed value: "" for the song's own, 0–127, or for pan also L/C/R.
function parseMix(name, text) {
  const t = text.trim().toUpperCase();
  if (!t) return null;
  if (name === "pan") {
    if (t === "C") return 64;
    const m = t.match(/^([LR])\s*(\d{1,3})%?$/);
    if (m) {
      const n = Math.min(100, Number(m[2]));
      return m[1] === "L" ? Math.round(64 - (n / 100) * 64) : Math.round(64 + (n / 100) * 63);
    }
  }
  const n = Number(t);
  if (!Number.isInteger(n) || n < 0 || n > 127) throw new Error(`${name}: 0–127${name === "pan" ? ", or L100–C–R100" : ""}`);
  return n;
}

/// Sends mix changes; in a mode, the performance is kept and the window says so.
async function setMix(changes) {
  const kept = await call("set_mix", { changes });
  if (kept && kept !== st.kept_from) {
    st.kept_from = kept;
    st.style = "written";
    st.arrangement = "none";
    renderModes();
    toast(`Kept the ${kept} performance to play as written, with your mix. Save as MIDI keeps it.`, true);
  }
}

function mixCell(c, name, fallback, about) {
  const input = document.createElement("input");
  input.className = "mix";
  input.dataset.ch = c.channel;
  input.dataset.k = name;
  const v = c[name];
  const show = (x) => (name === "pan" ? panText(x) : String(x));
  input.value = v === null || v === undefined ? "" : show(v);
  input.placeholder = show(fallback);
  input.classList.toggle("chosen", !!c.mixed?.[name]);
  const moves = (name === "level" && c.levelMoves) || (name === "pan" && c.panMoves);
  input.title = `${about}${moves ? ". The song changes this later; a new value " + (name === "level" ? "scales those changes" : "replaces them") : ""}${v === null || v === undefined ? ". Not set: plays at " + show(fallback) : ""}`;
  input.onchange = async () => {
    let value;
    try {
      value = parseMix(name, input.value);
    } catch (e) {
      toast(e.message);
      input.value = v === null || v === undefined ? "" : show(v);
      return;
    }
    await setMix([{ channel: c.channel, name, value }]);
  };
  input.onkeydown = (e) => {
    if (e.key === "Enter") input.blur();
  };
  return input;
}

function renderChannels() {
  // Not while an instrument list is open (it would vanish under the pointer), or while a
  // number is being typed.
  const typing = document.activeElement?.classList.contains("mix") && document.activeElement.value !== document.activeElement.defaultValue;
  if (pickerBusy() || typing) {
    clearTimeout(renderChannels.later);
    renderChannels.later = setTimeout(renderChannels, 400);
    return;
  }
  const body = $("channels").querySelector("tbody");
  const active = document.activeElement;
  const focus = active?.classList.contains("mix") && body.contains(active) ? { ...active.dataset } : null;
  body.innerHTML = "";
  const view = st.view;
  if (!view) {
    body.innerHTML = `<tr><td colspan="10" class="note">Play a song to see its channels.</td></tr>`;
    return;
  }
  for (const c of view.channels) {
    const tr = document.createElement("tr");
    if (c.chosen) tr.classList.add("chosen");
    if (c.muted) tr.classList.add("muted");
    const plays = Object.assign(document.createElement("input"), { type: "checkbox", checked: !c.muted });
    plays.className = "plays";
    plays.title = c.muted ? "Left out of this song: tick to play it again" : "Untick to leave this channel out of this song";
    plays.onchange = () => call("set_mute", { channel: c.channel, muted: !plays.checked }).catch(() => (plays.checked = !plays.checked));
    const input = document.createElement("input");
    input.dataset.ch = c.channel;
    input.title = c.chosen ? "Chosen here; ↺ for the song's own" : "Click for the list, or type and press Enter";
    picker(input, {
      options: () => voiceOptions(st, { drums: c.channel === 9 }),
      shown: () => voiceLabel(c),
      hint:
        c.channel === 9
          ? "Channel 10 is drums: type a drum kit as a bank voice, e.g. 127/0/1 on Yamaha (XG) keyboards"
          : "Or type a number, name or bank voice (0/112/1) and press Enter",
      pick: async (text) => {
        const now = await call("set_voice", { channel: c.channel, text });
        toast(`Channel ${c.channel + 1}: ${now}`, true);
      },
    });
    const mixed = Object.values(c.mixed ?? {}).some((v) => v === true);
    const reset = document.createElement("button");
    reset.textContent = "↺";
    reset.title = "Back to the song's own instrument and mix";
    reset.disabled = !c.chosen && !mixed;
    reset.onclick = async () => {
      if (c.chosen) await call("set_voice", { channel: c.channel, text: "" });
      if (mixed) await call("clear_mix", { channel: c.channel });
    };
    tr.innerHTML = `<td></td><td class="num"><span class="swatch" style="background:${channelColor(c.channel)}"></span>${c.channel + 1}</td><td></td><td></td><td></td><td></td><td></td><td>${c.section}</td><td class="num">${c.muted ? "muted" : c.notes}</td><td></td>`;
    tr.children[0].append(plays);
    tr.children[2].append(input);
    MIX.forEach(([name, fallback, about], i) => tr.children[3 + i].append(mixCell(c, name, fallback, about)));
    tr.children[9].append(reset);
    body.append(tr);
  }
  // The box that had the focus keeps it (the table is rebuilt when the song changes).
  if (focus) body.querySelector(`input.mix[data-ch="${focus.ch}"][data-k="${focus.k}"]`)?.focus();
}

$("mix-reset").onclick = () => call("clear_mix", { channel: null });
$("normalize").onchange = async () => {
  const on = $("normalize").checked;
  try {
    await call("set_normalize", { on });
    st.normalize = on;
  } catch {
    $("normalize").checked = !on;
  }
};

$("skip-intro").onchange = async () => {
  const on = $("skip-intro").checked;
  try {
    await call("set_skip_intro", { on });
    st.skip_intro = on;
  } catch {
    $("skip-intro").checked = !on;
  }
};

$("save-midi").onclick = async () => {
  const title = st.view?.title ?? "Song";
  const path = await dialog.save({ defaultPath: `${title} (edited).mid`, filters: [{ name: "MIDI", extensions: ["mid"] }] });
  if (path) {
    await call("save_midi", { path });
    toast(`Saved ${path}`, true);
  }
};

// ---- Outputs ----

// The side panel, folded or not (kept across restarts). Folded, it shows the output's name.
function foldSide(folded) {
  document.querySelector("main").classList.toggle("side-folded", folded);
  $("side-toggle").textContent = folded ? "‹" : "›";
  $("side-toggle").title = folded ? "Show outputs and About" : "Hide this panel";
  try {
    localStorage.setItem("sideFolded", folded ? "1" : "");
  } catch {}
}
$("side-toggle").onclick = () => foldSide(!document.querySelector("main").classList.contains("side-folded"));
$("side-closed").onclick = () => foldSide(false);
try {
  if (localStorage.getItem("sideFolded")) foldSide(true);
} catch {}

function renderOutputs() {
  const ul = $("outputs");
  ul.innerHTML = "";
  const add = (name, label, sub, enabled) => {
    const li = document.createElement("li");
    li.innerHTML = `<span></span><small></small>`;
    li.firstChild.textContent = label;
    li.lastChild.textContent = sub;
    if (name === st.output) li.classList.add("on");
    if (!enabled) li.classList.add("off");
    else
      li.onclick = async () => {
        await call("set_output", { name });
        st.output = name;
        viz.output(name);
        wantLevels();
        renderOutputs();
      };
    ul.append(li);
  };
  for (const o of st.outputs) add(o, o, "MIDI", true);
  add("synth", "Built-in synth", st.synth ? `the computer's speakers, with ${st.synth}` : "needs a SoundFont: run `mpp soundfont install`", !!st.synth);
  $("side-closed").textContent = `Plays to: ${st.output === "synth" ? "Built-in synth" : st.output}`;
  const ins = $("inputs");
  ins.innerHTML = "";
  for (const i of st.inputs) ins.append(Object.assign(document.createElement("li"), { textContent: i }));
  if (!st.inputs.length) ins.innerHTML = "<li>(none)</li>";
}

// ---- Tabs and details ----

// The tab stays as chosen, across songs, modes and restarts: nothing switches it by itself.
const TABS = ["channels", "piano", "orchestra", "levels", "details"];
let tab = "channels";

function showTab(name) {
  tab = name;
  try {
    localStorage.setItem("tab", name);
  } catch {}
  wantLevels(name);
  for (const x of $("tabs").querySelectorAll("button")) x.classList.toggle("on", x.dataset.tab === name);
  for (const t of document.querySelectorAll(".tab")) t.classList.toggle("on", t.id === `tab-${name}`);
}
for (const b of $("tabs").querySelectorAll("button")) {
  b.onclick = () => showTab(b.dataset.tab);
}

const viz = createViz({
  piano: $("piano-canvas"),
  orchestra: $("orchestra-canvas"),
  levels: $("levels-canvas"),
  shown: () => tab,
  onChannelClick: (ch) => {
    showTab("channels");
    $("channels").querySelector(`input[data-ch="${ch}"]:not(.mix)`)?.focus();
  },
  // A player dragged to a new place: its pan, reverb and level follow.
  onChannelMove: (changes) => setMix(changes).catch(() => {}),
});

// ---- The title, edited in place ----

// The title as the song has it, and which song it's for: an unsaved edit stays through a mode
// change and is dropped when another song starts.
let titleShown = "";
let titleSong = null;

function renderTitle() {
  const t = $("title");
  const song = st.current === null ? null : st.items[st.current]?.path ?? null;
  const title = song === null ? "Nothing playing" : st.view?.title ?? "";
  const edited = t.classList.contains("edited") && song === titleSong;
  titleShown = title;
  titleSong = song;
  if (song === null) t.removeAttribute("contenteditable");
  else {
    t.setAttribute("contenteditable", "plaintext-only");
    t.title = "Click to change the title";
  }
  if (!edited) {
    t.textContent = title;
    titleEdited();
  }
}

function titleEdited() {
  const t = $("title");
  const changed = titleSong !== null && t.textContent !== titleShown;
  t.classList.toggle("edited", changed);
  $("title-save").hidden = !changed;
  $("title-reset").hidden = !changed;
}

async function saveTitle() {
  const t = $("title");
  const text = t.textContent.replace(/\s+/g, " ").trim();
  if (!text) return resetTitle();
  try {
    const saved = await call("set_title", { title: text });
    if (st.view) st.view.title = saved;
    titleShown = saved;
    t.textContent = saved;
    titleEdited();
    t.blur();
    toast("Title saved into the song's file.", true);
  } catch {
    // The reason is shown; the edit stays, to change or put back.
  }
}

function resetTitle() {
  const t = $("title");
  t.textContent = titleShown;
  titleEdited();
  t.blur();
}

$("title").oninput = titleEdited;
$("title").onkeydown = (e) => {
  e.stopPropagation(); // not the player's keyboard shortcuts
  if (e.key === "Enter") {
    e.preventDefault();
    saveTitle();
  } else if (e.key === "Escape") {
    e.preventDefault();
    resetTitle();
  }
};
// Pasted text arrives as one line.
$("title").onpaste = (e) => {
  e.preventDefault();
  const text = (e.clipboardData?.getData("text/plain") ?? "").replace(/\s+/g, " ");
  document.execCommand("insertText", false, text);
};
$("title-save").onclick = saveTitle;
$("title-reset").onclick = resetTitle;

function renderSong() {
  const view = st.view;
  renderTitle();
  $("subtitle").textContent =
    st.current === null
      ? st.items.length
        ? "Click a song to play it"
        : "Drop MIDI files, folders or playlists here"
      : `${st.current + 1} of ${st.items.length}`;
  const info = $("info");
  info.innerHTML = "";
  for (const l of st.info) info.append(Object.assign(document.createElement("li"), { textContent: l }));
  renderChannels();
}

function renderAll() {
  renderPlaylist();
  renderModes();
  renderOutputs();
  renderSong();
  renderPosition();
  $("repeat").checked = st.repeat;
  $("random").checked = st.random;
}

// ---- Engine events ----

listen("session", ({ payload: e }) => {
  switch (e.type) {
    case "started":
      // Another song: the mode a kept performance came from is back.
      if (st.current !== e.index && st.kept_from) {
        st.kept_from = null;
        invoke("get_state").then((x) => {
          Object.assign(st, { style: x.style, arrangement: x.arrangement, kept_from: x.kept_from });
          renderModes();
        });
      }
      st.current = e.index;
      st.view = e.view;
      st.info = e.info;
      duration = e.view.duration;
      position = 0;
      paused = false;
      viz.song(e.view, true);
      renderModes();
      if (!$("perf").hidden) renderRules();
      renderPlaylist(true);
      renderSong();
      renderPosition();
      break;
    case "changed":
      st.view = e.view;
      st.info = e.info;
      duration = e.view.duration;
      viz.song(e.view, false);
      renderModes();
      if (!$("perf").hidden) renderRules();
      renderSong();
      break;
    case "position":
      position = e.position;
      duration = e.duration;
      viz.position(e.position);
      renderPosition();
      break;
    case "paused":
      paused = e.paused;
      viz.paused(e.paused);
      renderPosition();
      break;
    case "stopped":
      viz.stopped();
      st.current = null;
      if (st.kept_from) {
        st.kept_from = null;
        invoke("get_state").then((x) => {
          Object.assign(st, { style: x.style, arrangement: x.arrangement });
          renderModes();
        });
      }
      position = 0;
      renderPlaylist();
      renderSong();
      renderPosition();
      break;
    case "error":
      toast(e.message);
      break;
  }
});

listen("ports", ({ payload }) => {
  st.outputs = payload.outputs;
  st.inputs = payload.inputs;
  renderOutputs();
});

st = await call("get_state");
duration = st.view?.duration ?? 0;
viz.output(st.output);
renderPerformance();
// The tab chosen last time.
try {
  const saved = localStorage.getItem("tab");
  if (TABS.includes(saved)) showTab(saved);
} catch {}
if (st.view) {
  viz.song(st.view, false);
  if (st.current !== null) viz.paused(false);
}
renderAll();

// ---- Measured levels ----

// With the built-in synth, the level meter measures the sound itself.
function wantLevels(name = tab) {
  call("want_levels", { on: name === "levels" && st?.output === "synth" }).catch(() => {});
}
listen("levels", ({ payload }) => viz.measured(payload));

// ---- Performance: strength, take, rules ----

function renderPerformance() {
  for (const b of $("strength").children) b.classList.toggle("on", b.dataset.v === st.strength);
  $("take").value = st.take;
  $("keep-octave").checked = st.keep_octave;
  $("soften-repeats").checked = !st.keep_repeats;
  $("max-parts").value = st.max_parts;
  for (const id of ["keep-octave", "soften-repeats", "max-parts"]) $(id).disabled = st.arrangement === "none";
}

async function renderRules() {
  const box = $("rules");
  if (st.style === "written") {
    $("rules-for").textContent = "";
    box.innerHTML = `<p class="note">Rules shape Pianist and Live. Choose one of them to change its rules.</p>`;
    $("rules-config").textContent = "";
    return;
  }
  // The rules of the style being heard: a piano piece in Live is played with Pianist's.
  const style = playedAs();
  const r = await call("get_rules", { style });
  $("rules-for").textContent =
    style === st.style ? `(${style === "live" ? "Live" : "Pianist"})` : "(Pianist: this piece is for piano alone)";
  $("rules-config").textContent = r.config ? `Your config file's rules apply first: ${r.config}` : "";
  // Build the new list before swapping it in, so the panel never empties and keeps its place.
  const focused = document.activeElement?.dataset?.name;
  const rows = r.rules.map((rule) => {
    const row = document.createElement("label");
    row.className = "rule" + (rule.on !== rule.default ? " changed" : "") + (rule.replacedBy ? " replaced" : "");
    const check = Object.assign(document.createElement("input"), {
      type: "checkbox",
      checked: rule.on,
      disabled: !!rule.replacedBy,
    });
    check.dataset.name = rule.name;
    check.dataset.default = rule.default;
    // Kept off by another rule: not a change of its own.
    if (rule.replacedBy) check.dataset.replaced = "true";
    check.onchange = applyPerformance;
    const name = document.createElement("b");
    name.textContent = rule.name + (rule.research ? " · research" : "");
    const about = document.createElement("small");
    about.textContent = rule.about + (rule.replaces ? ` Replaces ${rule.replaces}.` : "");
    row.append(check, name, about);
    if (rule.replacedBy) {
      const why = document.createElement("i");
      why.className = "why";
      why.textContent = `Off while ${rule.replacedBy} is on, which replaces it. Switch ${rule.replacedBy} off to use this one.`;
      row.append(why);
    }
    return row;
  });
  // Keep the drawer and the page where they were.
  const drawer = box.closest(".drawer");
  const [inDrawer, inPage] = [drawer?.scrollTop ?? 0, document.scrollingElement.scrollTop];
  box.replaceChildren(...rows);
  if (drawer) drawer.scrollTop = inDrawer;
  document.scrollingElement.scrollTop = inPage;
  if (focused) box.querySelector(`input[data-name="${focused}"]`)?.focus({ preventScroll: true });
}

/// The rule boxes as changes from the defaults: "+phrase-arch,-pedal". Rules of the other
/// style keep their changes.
function rulesText() {
  const changes = new Map();
  for (const part of (st.rules || "").split(",").filter(Boolean)) changes.set(part.replace(/^[+-]/, ""), part);
  for (const b of $("rules").querySelectorAll("input[type=checkbox]")) {
    if (b.dataset.replaced) continue;
    const def = b.dataset.default === "true";
    if (b.checked === def) changes.delete(b.dataset.name);
    else changes.set(b.dataset.name, `${b.checked ? "+" : "-"}${b.dataset.name}`);
  }
  return [...changes.values()].join(",");
}

async function applyPerformance() {
  const next = {
    strength: $("strength").querySelector(".on")?.dataset.v ?? "normal",
    take: Math.max(0, Math.floor(Number($("take").value) || 0)),
    rules: rulesText(),
    keepOctave: $("keep-octave").checked,
    keepRepeats: !$("soften-repeats").checked,
    maxParts: $("max-parts").value,
  };
  try {
    await call("set_performance", next);
    Object.assign(st, {
      strength: next.strength,
      take: next.take,
      rules: next.rules,
      keep_octave: next.keepOctave,
      keep_repeats: next.keepRepeats,
      max_parts: next.maxParts,
    });
  } finally {
    renderPerformance();
    renderRules();
  }
}

$("perf-open").onclick = () => {
  $("perf").hidden = !$("perf").hidden;
  if (!$("perf").hidden) {
    renderPerformance();
    renderRules();
  }
};
for (const b of $("strength").children) {
  b.onclick = () => {
    for (const x of $("strength").children) x.classList.toggle("on", x === b);
    applyPerformance();
  };
}
$("take").onchange = applyPerformance;
$("take-new").onclick = () => {
  $("take").value = Number($("take").value || 0) + 1;
  applyPerformance();
};
for (const id of ["keep-octave", "soften-repeats", "max-parts"]) $(id).onchange = applyPerformance;
$("rules-reset").onclick = () => {
  for (const b of $("rules").querySelectorAll("input[type=checkbox]")) b.checked = b.dataset.default === "true";
  st.rules = "";
  applyPerformance();
};
for (const b of document.querySelectorAll("[data-close]")) {
  b.onclick = () => {
    $(b.dataset.close).hidden = true;
  };
}
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape" || pickerBusy()) return;
  if (!$("modal").hidden && !busy) $("modal").hidden = true;
  else $("perf").hidden = true;
});

// ---- Sheet music → MIDI ----

const SCAN = ["pdf", "png", "jpg", "jpeg", "tif", "tiff", "bmp", "heic", "heif", "webp", "gif", "avif"];
const XML = ["musicxml", "mxl", "xml"];
const ext = (p) => p.split(".").pop().toLowerCase();
const isScan = (p) => SCAN.includes(ext(p));
let busy = false;
let convertFiles = [];
let convertedIndex = null;
let convertVoice = ""; // as sent
let convertLabel = ""; // as shown

function showDialog(id) {
  for (const d of document.querySelectorAll(".dialog")) d.hidden = d.id !== id;
  $("modal").hidden = false;
}

picker($("convert-instrument"), {
  options: () => voiceOptions(st, { keep: true }),
  shown: () => convertLabel,
  hint: "Every part on this instrument; leave it for the score's own",
  pick: (text, label) => {
    convertVoice = text === "keep" ? "" : text;
    convertLabel = convertVoice ? label : "";
  },
});

async function openConvert(paths) {
  convertFiles = paths;
  convertedIndex = null;
  $("convert-files").innerHTML = "";
  for (const p of paths) $("convert-files").append(Object.assign(document.createElement("li"), { textContent: p }));
  $("convert-result").innerHTML = "";
  $("convert-progress").hidden = true;
  $("convert-play").hidden = true;
  $("convert-go").disabled = false;
  $("convert-engines").textContent = "";
  showDialog("convert-dialog");
  if (paths.some(isScan)) {
    const tools = await call("sheet_tools");
    const have = tools.engines.filter((e) => e.installed);
    if (have.length) {
      $("convert-engines").textContent = `Read by ${have.map((e) => e.name).join(" or ")}. Recognition makes mistakes, especially with photos; the MusicXML it read is saved too, to correct in MuseScore.`;
    } else {
      $("convert-engines").innerHTML = "";
      const p = document.createElement("div");
      p.textContent = "No sheet-music reader is installed. Install one, then try again:";
      const ul = document.createElement("ul");
      for (const e of tools.engines) ul.append(Object.assign(document.createElement("li"), { textContent: `${e.name}: ${e.install}` }));
      $("convert-engines").append(p, ul);
      $("convert-go").disabled = true;
    }
  }
}

$("scan").onclick = async () => {
  const paths = await dialog.open({
    multiple: true,
    filters: [{ name: "Sheet music", extensions: [...SCAN, ...XML] }],
  });
  if (paths?.length) openConvert([].concat(paths));
};

listen("task", ({ payload }) => {
  for (const id of ["convert-progress", "sheet-progress"]) if (!$(id).hidden) $(id).textContent = payload;
});

$("convert-go").onclick = async () => {
  busy = true;
  $("convert-go").disabled = true;
  $("convert-progress").hidden = false;
  $("convert-progress").textContent = "Starting…";
  $("convert-result").innerHTML = "";
  try {
    const r = await call("convert_sheet", { paths: convertFiles, instrument: convertVoice });
    const lines = [`Saved ${r.midi}`, ...r.summary];
    if (r.recognised.length) lines.push(`What was read, to correct if needed: ${r.recognised.join(", ")}`);
    lines.forEach((l, i) => $("convert-result").append(Object.assign(document.createElement("li"), { textContent: l, className: i ? "" : "ok" })));
    convertedIndex = r.index;
    st = await call("get_state");
    renderPlaylist();
    $("convert-play").hidden = false;
  } catch {
    $("convert-go").disabled = false;
  } finally {
    busy = false;
    $("convert-progress").hidden = true;
  }
};
$("convert-play").onclick = () => {
  if (convertedIndex !== null) call("play", { index: convertedIndex });
  $("modal").hidden = true;
};

// ---- Song → sheet music ----

let sheet = null; // the song's channels as written, and the instrument chosen for each

$("sheet").onclick = async () => {
  let info;
  try {
    info = await call("song_channels", { index: null });
  } catch {
    return;
  }
  // For each channel: [instrument as sent, as shown]; empty for the song's own.
  sheet = { ...info, choice: new Map(info.channels.map((c) => [c.channel, ["", ""]])) };
  $("sheet-title").textContent = info.title;
  $("sheet-result").innerHTML = "";
  $("sheet-progress").hidden = true;
  $("sheet-go").disabled = false;
  $("sheet-format").querySelector('[value="pdf"]').disabled = !info.musescore;
  $("sheet-pdf-note").textContent = info.musescore ? "" : "PDF needs MuseScore (free, musescore.org); MusicXML opens in it and most notation apps.";
  if (!info.musescore) $("sheet-format").value = "musicxml";
  const body = $("sheet-channels").querySelector("tbody");
  body.innerHTML = "";
  for (const c of info.channels) {
    const tr = document.createElement("tr");
    const on = Object.assign(document.createElement("input"), { type: "checkbox", checked: c.channel !== 9 });
    on.dataset.ch = c.channel;
    on.disabled = c.channel === 9;
    on.title = c.channel === 9 ? "Drums aren't written as sheet music" : "Write this channel";
    const write = document.createElement("input");
    if (c.channel === 9) {
      write.disabled = true;
      write.placeholder = "drums aren't written";
    }
    else
      picker(write, {
        options: () => voiceOptions(st, { keep: true }),
        shown: () => sheet.choice.get(c.channel)[1] || "the song's own",
        hint: "Its rules apply: range, clef, written pitch, one line or chords",
        pick: async (text, label) => {
          const keep = text === "keep";
          sheet.choice.set(c.channel, keep ? ["", ""] : [text, label]);
          on.checked = true;
        },
      });
    tr.innerHTML = `<td></td><td class="num">${c.channel + 1}</td><td></td><td></td><td class="num">${c.notes}</td>`;
    tr.children[0].append(on);
    tr.children[2].textContent = `${c.name}${c.voice ? ` (${c.voice})` : ""}`;
    tr.children[3].append(write);
    body.append(tr);
  }
  showDialog("sheet-dialog");
};

$("sheet-go").onclick = async () => {
  const parts = [...$("sheet-channels").querySelectorAll("input[type=checkbox]")]
    .filter((b) => b.checked)
    .map((b) => [Number(b.dataset.ch), sheet.choice.get(Number(b.dataset.ch))[0]]);
  if (!parts.length) return toast("Choose at least one channel.");
  const format = $("sheet-format").value;
  const shownAs = parts.length === 1 ? sheet.choice.get(parts[0][0])[1] : "";
  const label = shownAs ? ` - ${shownAs.replace(/\s*\(.*\)$/, "").replace(/[\/:]/g, "-")}` : "";
  const path = await dialog.save({
    defaultPath: `${sheet.title}${label}.${format}`,
    filters: [{ name: format === "pdf" ? "PDF" : "MusicXML", extensions: [format] }],
  });
  if (!path) return;
  busy = true;
  $("sheet-go").disabled = true;
  $("sheet-progress").hidden = false;
  $("sheet-progress").textContent = format === "pdf" ? "Writing, then engraving with MuseScore…" : "Writing…";
  $("sheet-result").innerHTML = "";
  try {
    const summary = await call("export_sheet", {
      index: null,
      parts,
      transpose: Math.round(Number($("sheet-transpose").value) || 0),
      grid: Number($("sheet-grid").value),
      timeSignature: $("sheet-time").value.trim() || null,
      path,
    });
    [`Saved ${path}`, ...summary].forEach((l, i) =>
      $("sheet-result").append(Object.assign(document.createElement("li"), { textContent: l, className: i ? "" : "ok" })),
    );
  } finally {
    busy = false;
    $("sheet-go").disabled = false;
    $("sheet-progress").hidden = true;
  }
};

// ---- Updates and settings ----

let updatePage = null;

/// Looks for a newer release. Quietly at startup (only a newer version is shown); from the
/// button, the answer either way.
async function checkUpdates(quiet) {
  $("updates-result").textContent = quiet ? "" : "Checking…";
  let r;
  try {
    r = quiet ? await invoke("check_updates") : await call("check_updates");
  } catch (e) {
    $("updates-result").textContent = quiet ? "" : String(e);
    return;
  }
  if (r.newer) {
    updatePage = r.page;
    $("update-text").textContent = `Version ${r.latest} is available (you have ${r.current}).`;
    $("update-open").hidden = !r.page;
    $("update-banner").hidden = false;
    $("updates-result").textContent = `Version ${r.latest} is available.`;
  } else {
    $("updates-result").textContent = quiet ? "" : `Up to date: ${r.current} is the latest.`;
  }
}

function renderAbout() {
  $("version").textContent = st.version;
  $("config-path").textContent = st.config_path;
  $("updates-startup").checked = st.check_updates_on_startup;
  if (!st.update_url_set) {
    $("updates-result").textContent =
      "No update address yet: the project's releases aren't published. It can be set in the settings file, under [updates] url.";
  }
}

$("updates-check").onclick = () => checkUpdates(false);
$("updates-startup").onchange = async () => {
  const on = $("updates-startup").checked;
  try {
    await call("set_check_updates_on_startup", { on });
    st.check_updates_on_startup = on;
  } catch {
    $("updates-startup").checked = !on;
  }
};
$("update-open").onclick = () => {
  if (updatePage) window.__TAURI__.opener.openUrl(updatePage).catch((e) => toast(String(e)));
};
$("update-dismiss").onclick = () => {
  $("update-banner").hidden = true;
};

renderAbout();
if (st.config_created) toast(`Created your settings file: ${st.config_created}`, true);
if (st.check_updates_on_startup && st.update_url_set) checkUpdates(true);
