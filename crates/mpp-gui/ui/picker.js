// SPDX-License-Identifier: GPL-3.0-or-later
// An instrument box: click it for the whole list, type to narrow it, or type anything the
// engine understands (a name, a General MIDI number, one of your voices, a bank voice in any
// notation) and press Enter. Built by hand because a browser's own suggestion list only shows
// entries matching what's already in the box, which is the current instrument.

const FAMILIES = [
  "Piano", "Chromatic percussion", "Organ", "Guitar", "Bass", "Strings", "Ensemble", "Brass",
  "Reed", "Pipe", "Synth lead", "Synth pad", "Synth effects", "Ethnic", "Percussive", "Sound effects",
];

/// The choices: your config's voices, then the 128 General MIDI instruments by family. On the
/// drum channel only your voices, which can be drum kits. `keep` adds "the song's own" first.
export function voiceOptions(state, { drums = false, keep = false } = {}) {
  const out = [];
  if (keep) out.push({ group: "", label: "the song's own", value: "keep" });
  for (const [name, voice] of state.aliases ?? []) {
    out.push({ group: "Your voices (config file)", label: `${name} (${voice})`, value: name });
  }
  if (!drums) {
    (state.instruments ?? []).forEach((name, i) => {
      out.push({ group: FAMILIES[Math.floor(i / 8)], label: `${name} (${i + 1})`, value: String(i + 1) });
    });
  }
  return out;
}

let openPicker = null;
const list = document.createElement("div");
list.className = "picker-list";
list.hidden = true;
document.body.append(list);
window.addEventListener("resize", () => openPicker?.close(false));
document.addEventListener("scroll", (e) => {
  if (openPicker && !list.contains(e.target)) openPicker.place();
}, true);

/// Makes `input` an instrument box. `options()` gives the choices when it opens;
/// `pick(value, label)` is called with the chosen option (or the text typed, as both) and may
/// throw to refuse it;
/// `shown()` is the text to show when not editing. `hint` is a line under the list.
export function picker(input, { options, pick, shown, hint }) {
  let items = [];
  let shownItems = [];
  let active = -1;
  let typed = false;
  let moved = false;
  let picking = false;

  input.autocomplete = "off";
  input.spellcheck = false;
  input.value = shown();

  const self = {
    place() {
      const r = input.getBoundingClientRect();
      const below = window.innerHeight - r.bottom - 12;
      const height = Math.min(340, Math.max(below, r.top - 12));
      list.style.left = `${r.left}px`;
      list.style.minWidth = `${Math.max(r.width, 260)}px`;
      list.style.maxHeight = `${height}px`;
      if (below >= Math.min(200, height)) {
        list.style.top = `${r.bottom + 2}px`;
        list.style.bottom = "";
      } else {
        list.style.top = "";
        list.style.bottom = `${window.innerHeight - r.top + 2}px`;
      }
    },
    close(restore) {
      if (openPicker !== self) return;
      openPicker = null;
      list.hidden = true;
      input.placeholder = "";
      if (restore) input.value = shown();
    },
  };

  function render(filter) {
    const q = (filter ?? "").trim().toLowerCase();
    shownItems = q ? items.filter((o) => o.label.toLowerCase().includes(q) || o.value.toLowerCase() === q) : items;
    list.innerHTML = "";
    let group = null;
    shownItems.forEach((o, i) => {
      if (o.group && o.group !== group) {
        group = o.group;
        list.append(Object.assign(document.createElement("div"), { className: "picker-group", textContent: group }));
      }
      const row = document.createElement("div");
      row.className = "picker-item";
      row.textContent = o.label;
      row.dataset.i = i;
      row.onmousedown = (e) => {
        e.preventDefault(); // keep the focus in the box
        choose(o.value, o.label);
      };
      row.onmousemove = () => highlight(i, false);
      list.append(row);
    });
    if (!shownItems.length) {
      list.append(Object.assign(document.createElement("div"), {
        className: "picker-none",
        textContent: q ? "Press Enter to use what you typed" : "Nothing to choose",
      }));
    }
    if (hint) list.append(Object.assign(document.createElement("div"), { className: "picker-hint", textContent: hint }));
  }

  function highlight(i, scroll = true) {
    active = i;
    for (const row of list.querySelectorAll(".picker-item")) {
      const on = Number(row.dataset.i) === i;
      row.classList.toggle("on", on);
      if (on && scroll) row.scrollIntoView({ block: "nearest" });
    }
  }

  // Opening empties the box (the current instrument stays as its placeholder), so typing
  // starts afresh; selecting the text instead doesn't survive the click in every browser.
  function open() {
    if (openPicker === self) return;
    openPicker?.close(true);
    items = options();
    typed = false;
    moved = false;
    const current = shown();
    input.placeholder = current;
    input.value = "";
    render("");
    openPicker = self;
    list.hidden = false;
    self.place();
    // Start at the current instrument.
    const at = items.findIndex((o) => o.label.toLowerCase() === current.toLowerCase());
    highlight(at, true);
    if (at < 0) list.scrollTop = 0;
  }

  async function choose(value, label = value) {
    if (picking) return;
    picking = true;
    self.close(false);
    input.blur();
    try {
      await pick(value, label);
    } catch {
      // The caller says why; show what was there before.
    } finally {
      picking = false;
      input.value = shown();
    }
  }

  input.addEventListener("focus", open);
  input.addEventListener("mousedown", () => {
    if (document.activeElement === input) open();
  });
  input.addEventListener("input", () => {
    if (openPicker !== self) open();
    typed = input.value.trim() !== "";
    render(input.value);
    highlight(typed && shownItems.length ? 0 : -1);
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (openPicker !== self) open();
      const n = shownItems.length;
      moved = true;
      if (n) highlight(e.key === "ArrowDown" ? (active + 1) % n : (active - 1 + n) % n);
    } else if (e.key === "Enter") {
      e.preventDefault();
      const text = input.value.trim();
      const hit = active >= 0 ? shownItems[active] : null;
      // A choice picked with the arrows, or the first that matches what was typed; otherwise
      // what was typed, as typed (a bank voice, say). Enter on nothing leaves it as it was.
      if (hit && (moved || (typed && hit.label.toLowerCase().includes(text.toLowerCase())))) {
        choose(hit.value, hit.label);
      } else if (text) {
        choose(text);
      } else {
        self.close(true);
        input.blur();
      }
    } else if (e.key === "Escape") {
      e.preventDefault();
      typed = false;
      self.close(true);
      input.blur();
    } else if (e.key === "Tab") {
      self.close(!typed);
    }
  });
  input.addEventListener("blur", () => {
    if (picking) return;
    const text = input.value.trim();
    const changed = typed && text !== "";
    self.close(!changed);
    if (changed) choose(text);
  });
  return {
    refresh() {
      if (document.activeElement !== input) input.value = shown();
    },
  };
}

/// Whether an instrument box is being used (so the table under it shouldn't be rebuilt).
export const pickerBusy = () => openPicker !== null;
