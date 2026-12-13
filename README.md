# MIDI Player Piano

[![CI](https://github.com/BradAF/midi-player-piano/actions/workflows/ci.yml/badge.svg)](https://github.com/BradAF/midi-player-piano/actions/workflows/ci.yml)
[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

**Turn a MIDI keyboard into a player piano, save what it plays, and play sheet music on it.**

MIDI Player Piano (`mpp`) runs on macOS, Windows and Linux. It works with any keyboard or synth
that has a MIDI or USB-MIDI connection. It was built and tested with a Yamaha DGX-205.

- **Play** MIDI files, folders and playlists on the keyboard's own sounds. Between songs it
  resets the keyboard, so one song's instruments and effects don't carry into the next.
- **Record** what the keyboard plays into a `.mid` file. This includes the keyboard's User songs,
  with their instrument, tempo and bars.
- **Sheet music → MIDI:** recognise a PDF, scan or phone photo with a free recognition engine,
  pick an instrument, save the `.mid` and play it on the keyboard.
- **Remix:** choose which channels to hear and which instruments play them, for example just
  the piano parts of a pop song, or the melody on a violin. Then save the result as a new file.
- **MIDI → sheet music:** transcribe a MIDI file or a recording from the keyboard into MusicXML,
  and print it as PDF with MuseScore.
- **MusicXML → MIDI:** convert MusicXML from MuseScore, Finale, Sibelius, Dorico or the web, then
  save it or play it straight away.
- **No keyboard?** The built-in synth plays everything through the computer's speakers, and
  `mpp convert song.mid --lofi -o song.wav` saves any version as audio to share.

> **Not affiliated with Yamaha** or any other keyboard maker. Names are used only to identify
> compatible hardware.

## Install

**Download** the app (`.dmg`, `.msi` or setup `.exe`, `.deb`, `.rpm`, `.AppImage`) or the `mpp`
command for macOS, Windows or Linux from the
[latest release](https://github.com/BradAF/midi-player-piano/releases/latest).

**Or build from source** with [Rust](https://rustup.rs) 1.96 or later (on Linux, also
`sudo apt install libasound2-dev`):

```sh
cargo install --path crates/mpp-cli   # the `mpp` command
cargo install --path crates/mpp-gui   # the app, `mpp-app`
```

**Connecting the keyboard:** keyboards that follow the USB-MIDI standard work as they are on
macOS, Windows and Linux. Older Yamaha USB keyboards (DGX, PSR and others) need
[Legacy MIDI](https://github.com/BradAF/legacy-midi) on macOS, or Yamaha's USB-MIDI driver on
Windows. `mpp ports` shows what `mpp` found and which port it uses.

**No keyboard?** `mpp soundfont install` downloads a set of instruments once, and then
everything plays through the computer's speakers.

## Quick start

```sh
mpp play song.mid                  # play a song on the keyboard
mpp play ~/Music/MIDI --shuffle    # a folder, shuffled
mpp play song.mid --pianist        # played like a person would, not exactly as typed
mpp play song.mid --lofi           # as a lo-fi arrangement
mpp record -o take.mid --now       # save what you play, from the first note
mpp scan score.pdf --play          # sheet music: recognise it, then play it
mpp --help                         # everything else
```

While a song plays, Space pauses, `n` and `p` move between songs, and `q` stops.

**The app** (`mpp-app`) does the same with a window: a playlist, the modes, each channel's
instrument and mix, pictures of what's playing, and the keyboard's media keys.

## Documentation

- **[User guide](docs/GUIDE.md):** every command, setting and feature of the app, in detail.
- **[Questions and answers](docs/FAQ.md):** how and why things work, and troubleshooting.
- **[What "Changes made" means](docs/CHANGES-MADE.md):** the exact numbers behind each line.
- **[Contributing](CONTRIBUTING.md):** building, testing and the project's layout.

## License

Copyright © MIDI Player Piano contributors.

MIDI Player Piano is free software: you can redistribute it and/or modify it under the terms of
the **GNU General Public License** as published by the Free Software Foundation, either
**version 3** of the License, or (at your option) any later version. It is distributed WITHOUT
ANY WARRANTY. See [LICENSE](LICENSE).

**The recognition engines are separate programs** with their own licences: Audiveris is
AGPL-3.0, and homr and oemer have their own. `mpp` runs them as separate programs and includes
none of their code.

**Rust libraries:**
- [midir](https://github.com/Boddlnagg/midir): MIDI ports.
- [midly](https://github.com/kovaxis/midly): reading MIDI files.
- [roxmltree](https://github.com/RazrFalcon/roxmltree): XML.
- [zip](https://github.com/zip-rs/zip2): `.mxl` files.
- [clap](https://github.com/clap-rs/clap): the command line.
- [crossterm](https://github.com/crossterm-rs/crossterm): keys.
- [ctrlc](https://github.com/Detegr/rust-ctrlc): Ctrl-C handling.
- [cpal](https://github.com/RustAudio/cpal): sound output for the built-in synth.
- [OxiSynth](https://github.com/PolyMeilex/oxisynth): the built-in synth (a Rust port of
  FluidSynth).
- [Tauri](https://tauri.app): the app's window.

These are MIT, Apache-2.0 or Unlicense, except OxiSynth, which is LGPL-2.1 (usable in a GPL
program); Tauri's web view brings some MPL-2.0 code. `deny.toml` lists every licence allowed.
