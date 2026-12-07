# Design notes

## Goals

- **Any computer:** macOS, Windows and Linux. The core library contains no platform code beyond
  what `midir` wraps: CoreMIDI, WinMM and ALSA.
- **The command line first, then a graphical app** that uses the same library, likely with
  [Tauri](https://tauri.app). The library therefore reports progress through events and channels
  rather than printing.
- **Never leave a note stuck:**
  - The player tracks every sounding note and releases each one when it stops, pauses or skips.
    It also sends "all notes off", which some devices ignore.
  - `mpp panic` is always available.

## Playback (`player.rs`)

**Loading:**
- **Timeline:** each song is loaded into a list of `(microseconds, message)` pairs. All tracks
  are merged, and every tempo change is applied while the file loads, not while it plays.
- **MusicXML:** converted in memory when its turn comes.

**Timing:**
- The player thread sleeps in short steps (at most 20 ms), so commands are handled promptly.
- It spins for the final millisecond, because sleeps can overshoot.
- Timing is measured from the song's start time, not from the previous event, so errors don't
  accumulate.

**Between songs:**
- It silences all channels and resets controllers.
- It sends GM System On and XG System On, then waits 250 ms for the reset to finish.

## Recording (`recorder.rs`)

**What a DGX-205 sends**, observed with a USB capture on 2026-12-01:

| When | Messages |
|---|---|
| A User song is selected | CC 120 (all sound off) on channels 4–8, then channel 4's setup: bank 0/112, program, RPN 0 (pitch-bend range), reverb, chorus, pan, release, pitch bend |
| START/STOP pressed | `FA` (Start), CC 7, the notes, then `FC` (Stop) at the end |
| A built-in song plays | XG effect-type SysEx (`F0 43 10 4C 02 01 …`), Start and Stop; no notes |
| A flash-memory song plays | Start and Stop only |

**How the recorder works:**
- **Setup kept:** setup messages that arrive before Start (everything except notes and
  all-sound-off) are written at tick 0.
- **Message parsing:** `MessageParser` reassembles running status and split SysEx, and lets
  real-time bytes interleave.

**Converting time to ticks:**
- **With a clock** (at least two beats of `F8`): clock *k* is tick *k* × 20 (480 PPQ ÷ 24), and
  times between clocks are interpolated.
  - Tempo is measured per beat and rounded to whole BPM, since keyboards set tempo in whole BPM.
  - A change is kept only when the next beat agrees, so USB jitter doesn't add spurious changes.
- **Without a clock:** a fixed `--bpm` is used.
- **Unverified:** whether the DGX-205 sends clock during User song playback. The 2026-12-01
  capture filtered clock out. Run `mpp record --raw-log` and look for `F8`.

**Time signature:** MIDI doesn't carry it, so it's an option.

## Sheet-music recognition (`omr.rs`)

- **Separate processes:** engines run as separate programs, found on PATH, in usual install
  locations, or via `MPP_<ENGINE>` variables. This keeps their licences (Audiveris is AGPL)
  and their large ML dependencies out of this program.
- **Command lines:**
  - Audiveris: `-batch -export -output DIR -- FILE`.
  - homr: `homr IMAGE`, which writes `IMAGE.musicxml` next to the image, so `mpp` works on a
    copy.
  - oemer: `oemer IMAGE -o DIR`.
- **Multi-page scores:** each page is recognised separately, and the pages are joined part by
  part during conversion.

## MusicXML (`musicxml.rs`)

- **Formats:** partwise MusicXML, plain or compressed (`.mxl`), in UTF-8 or UTF-16.
  Timewise files are rejected with a message.
- **Measures:** each part's measures are parsed into ticks relative to the measure. The playback
  order is then worked out once from the first part's repeats and endings, and every part is
  laid out in that order.
- **Pickup bars:** measure lengths come from the longest content across parts, which handles
  pickup bars correctly.

## Channels and instruments (`channels.rs`)

Changes are applied to the MIDI file itself, as bytes in and bytes out, before it plays or is
saved. This means `play` and `convert` behave identically, and `mpp info`-style summaries are
always accurate.
- **Dropped:** channels not chosen.
- **Instruments:** a channel's program changes and bank selects are replaced by the chosen
  program, which is set at the start of the first track.
- **Bank voices:** `MSB/LSB/program` selects a device's own voice; the bank select is written
  with the program change. A plain instrument always writes bank 0/0, so a leftover bank can't
  turn a General MIDI program into a different voice.
- **Groups:** each comma-separated item of `-c` (a channel or a range) is a group that gets one
  instrument.
- **Channel 10:** always drums in General MIDI, so it's never given another instrument or
  transposed (an explicit bank voice may set its drum kit); the CLI's help, its "Changes" line and the README all say so.
- **Transposition:** applies to everything except channel 10.
- **Tempo:** an override replaces every tempo event.

## Performance modes (`perform.rs`)

Rule-based, deterministic: a seed from the file's bytes plus `--take`, so a take is
reproducible.

**Analysis:** `analyze` measures each habit separately, and `mpp info` reports what's missing:
- the spread of velocities;
- the share of notes on a 16th-note grid;
- how much louder melody notes are than the rest of their chord;
- downbeat accent;
- how often chord notes are spread in time;
- legato overlap;
- pedal presses per bar;
- a final slow-down.

**What's always added:**
- **Dynamics:** voicing, accents and phrase shaping.
- **Touch:** chord spreading (melody lead, rolls or strums) and legato.
- **Tempo:** phrase breathing and, unless the file already has one, a final ritardando.
- **Pedal:** unless the file already pedals regularly.

**What's added only to quantized or flat files:** random variation in timing and loudness.

**Piano solos in live mode:** a file whose pitched channels are all piano (programs 1–8, at
most four channels, no drums) is performed in pianist style. `Rules` overrides can be scoped
(`pianist:` / `live:`), and are resolved against the style actually used for that file.

**Pianist vs live:**
- **Players:** a pianist treats all pitched channels as one player, so chords and the melody
  line are found across channels. In live mode each channel is its own player.
- **Instrument families:** live mode chooses rules by General MIDI program family: keyboard,
  struck, plucked, bowed, wind, sustained or drums.
- **Swells and vibrato:** for bowed and wind parts, written as CC 11 (expression) and CC 1
  (modulation) on long, single notes.
- **Seating and reverb:** CC 10 and CC 91, only where the file sets none.

**Resolution:** files are re-timed at 960 PPQ or finer, so that millisecond offsets fit.

**Research rules:**
- **Skyline:** a sweep over chords, keeping notes still held per player. A chord whose top is
  below a held note of the same player is accompaniment (softer, out of the melody line), and
  that held note gets a lift.
- **Weight:** a soft knee above loudness 100 that approaches 127; slower beats where the mean
  loudness is above 100; a 15 ms delay for loud chords after jumps of more than 12 semitones.
- **KTH rules:**
  - Melodic charge uses KTH's table (circle-of-fifths distance, flat side +0.5) relative to a
    per-half-bar triad estimate.
  - Harmonic charge is the mean melodic charge of the chord's notes relative to the estimated
    major key, minus that of the tonic triad.
  - Faster-uphill speeds up beats whose melody steps all rise.
  - The leap and repetition rules adjust note ends along the melody lines.
- **Hand balance:**
  - **`hand-balance`:** −10·s on every pitched note not in a melody line. It follows
    `skyline` and `melody-detect` when they're on.
  - **`ostinato`:** per channel and bar, among non-melody notes, a bar whose (position in
    1/16 beats, key) pattern shares at least 80% with the previous or next bar, with at least
    three notes and lengths within one. It moves each note halfway to the bar's mean, takes
    6·s off, and adds +4·s on the first note.
  - **`bass-weight`:** −min(0.4·(48−key), 8)·s below C3.
- **Lead-mix:** a channel's mixed level is its loudest CC 7 (100 if none) on GM's 40·log10
  curve. A channel may lead only within 10 dB of the loudest pitched channel and outside
  programs 56 (orchestra hit), 89–104 (pads, synth effects) and 113–128 (percussive, sound
  effects), counted 1-based. `melody-detect`'s melody channel still wins when it plays.
- **Drive:** a band has drums and a program among 27–32 (electric guitars) or 34–40 (electric
  and synth basses). On drums and programs 25–40, a negative flat-file lift is multiplied by
  1 − 0.75·amount (at most 1).
- **Stage** (`stage.rs`): each section has a depth, a middle direction and a width
  (`stage::place`). Its parts share the width, highest pitch on the left; the drum kit takes
  the middle of the percussion, the others either side. The harp joins the keyboards. Pan is
  64 + 63·cos(direction) and reverb 20 + 60·depth. The file's CC 10 and 91 on staged channels
  are removed; the reverb rule skips them. `viz.js` inverts the same formulas to draw players.
- **Tempo:** beat-level tempo changes go through `modulate_tempo`, which scales the existing
  tempo map in a span rather than replacing it.

**Strength:** `s` (0–3) multiplies the size of almost every effect, alongside each rule's own
amount: loudness offsets, millisecond offsets, phrase and final tempo changes, and swell and
vibrato depth. Pedal timing, the fermata, reverb, seating and the gentler level for flat files
don't depend on it. The README's "Strength" table lists the values; keep it in step with the
code.

**Rules:**
- **Defaults per style:** `RuleInfo.default_on` holds the `--live` default and
  `pianist_default` the `--pianist` one (`skyline` and `weight` are on for the pianist only).
  `Rules` holds only the user's changes; `Rules::resolve(style)` combines them with that
  style's defaults when a performance runs.
- **Registry:** every habit is a named rule in `RULES`, with an amount from 0 (off) to 3.
- **Research rules:** off by default; some replace a default rule (`phrase-arch` replaces
  `phrase-breath`, `runner-ritard` replaces `final-ritard`, `touch-timing` replaces
  `melody-lead`, `stage` replaces `seating`). `resolve` enforces it: with both on, the
  replaced rule is off, in either order. `Rules::conflicts` lists pairs the user asked for
  both of, for the rules line and the app (`get_rules` gives each rule's `replacedBy`).
- **Rolled chords are judged per part.** A pianist plays every part as one player, so a chord
  group can hold several parts' notes; `roll` looks at each part's own notes in the group
  (four or more, an octave or more, held a beat) and rolls only those. A band hit stays a
  block.
- **Frozen defaults:** `defaults_are_frozen` holds a fingerprint of the default output. Rules
  are written so that with defaults the computation, including the order in which random
  numbers are drawn, is unchanged.
- **Determinism:** everything is sorted totally, and ties (such as doubled parts) are broken by
  channel number, so a take never depends on hash-map order.
- **Robustness:** `robust_on_many_varied_files` performs 80 generated songs in every style, rule
  set and strength.

## Config (`config.rs`)

A small TOML subset with three sections:
- **`[voices]`:** names for `-i`.
- **`[substitute]`:** General MIDI program to voice, applied by `channels::substitute` on the
  playback path only, never to saved files.
- **`[defaults]`:** `port`.

**Location:** `MPP_CONFIG`, else `%APPDATA%` on Windows, else `$XDG_CONFIG_HOME` or `~/.config`.

## Arrangements and loudness (`arrange.rs`)

**Pipeline** (`song::transform`):
0. `gm::keep_drums_on_drums`: bank selects on channel 10 other than 120, 126 and 127 (with
   their LSBs) are removed, since an XG keyboard turns channel 10 into a normal voice on them;
1. channel map;
2. `arrange` (notes, instruments, drums, register);
3. performance;
4. `arrange::finish` (the arrangement's tempo, after the performer, so phrasing and ending
   detection see the music, not relax's wandering tempo);
5. effects (`--effects`);
6. the mix (`mix.rs`, the app's level, pan, reverb and chorus per channel);
7. `normalize`;
8. voices chosen in the app.

**The mix** (`mix::Mix::apply`): its controllers go just before each channel's first note, so a
reset at the start can't undo them. Pan, reverb and chorus replace the file's on that channel;
a level scales every CC 7 by new ÷ the value at the first note (the loudest, if that's 0), so
fades keep their shape. A muted channel's notes (and key pressure) are dropped; its other
events stay, and `SongView` still lists it (`muted`, no notes) so the app can play it again. Applying the same mix twice gives the same bytes, so `Song::load`
applies it again after the keyboard config's effects, which would otherwise override it.

**Kept performances** (`Settings::keep_as_written`): the song as a mode plays it (the same
keyboard config, so solo voices match) becomes `Settings::source`, played as written with the
voices and mix on top; `resume` holds the mode to return to. `Settings::for_next_song` (called
by the session when another song starts, and by the app) drops the mix and source and restores
the mode.

**The synth's make-up gain:** `transform_full` estimates loudness before and after the
performance; the drop (0–6 dB, 0 with `normalize`) becomes `SongInfo::makeup_db`, carried by a
kept performance as `source_gain_db`. The session sends it with `MidiSink::set_gain_db` at
each song start and change; only `SynthSink` acts on it, as a SysEx message with the
non-commercial ID (`F0 7D 'm' 'p' 'g' hi lo F7`) so it changes in step with the notes. Against
rendered audio on seven songs, the estimate was within 0.2 dB on three and 0.8–1.9 dB high on
three; one reached the 6 dB cap against a measured 8.7 dB.

**Loudness:** GM's 40·log10 curves for velocity, CC 7 and CC 11. Notes' power is summed in
400 ms windows (each note counted for up to 1 s), then averaged with an absolute gate at −40 dB
and a relative gate at −10 dB, like broadcast loudness meters.
- **Common level:** ten notes at velocity 90 and volume 100.
- **Adjustment:** gain is applied through CC 7, and velocity where CC 7 runs out, capped at
  ±30 dB.
- **`compress`:** moves each note halfway toward the song level, using its 2 s neighbourhood.

**Relax wander:** at strength 1, the tempo follows 0.85 × (1 + 0.03·sin(2πt / 8 bars)); this
is unchanged from the first version.
- **Below 1:** the drift is scaled down.
- **Above 1:** `section_paces` adds a section-level offset within ±0.06·(w−1).
  - **Sections:** phrases of the melody line, cut at rests of a beat or more and at long
    notes, grouped into 4–16 bars.
  - **Related sections:** grouped by the cosine similarity of their duration-weighted
    pitch-class profiles (≥ 0.92, with lengths within 1.5×).
  - **Offsets:** each new group draws its offset from a generator seeded by the melody. A draw
    too close to the previous section's offset is pushed to the other side.
  - **Transitions:** linear over the first beat of a section.
  - **Shaped by the notes:** a negative (slower) offset is scaled by 0.15 + 0.85·busy, where
    busy is 1 when one note starts in the beat ahead, 0.5 for two, and 0 for three or more
    (or 16ths in the half beat ahead). Positive offsets are unscaled.
  - **Hesitations and easings:** a hesitation (×1.10·a, a = (w−1)/2) covers the gap before
    each run of four or more onsets at most half a beat apart. Phrase-end easing (×1.08·a)
    covers a held last note only.
  - **No piling up:** spans take the maximum, not the product, and are also scaled by busy,
    so no time is taken while another hand is mid-run.
  - **Measurement:** compare a wander-3 render with its wander-1 twin, note by note, counting
    chord notes within 1/16 beat as one onset.

**Register:** the median of the top notes of onset groups. Shift down whole octaves (at most two)
when it's more than 4 semitones above the target: 74 for relax, 72 for lo-fi. Bass channels
(by program, or with a median below 48) stay, and notes below E1 fold up an octave.

## Effects (`effects.rs`)

**Controllers:** reverb 91, tremolo 92, chorus 93, detune/celeste 94, phaser 95,
brightness 74.
- **`describe_file`:** reports each channel's settings after everything at the moment of its
  first note (files often set effects in later tracks at the same tick), plus changes after
  that.
- **`Effects::apply`:** removes a file's own settings of the chosen controllers and sets new
  values at the start.

**Performance modes:** always zero CC 92–95 on acoustic programs (`is_acoustic`), and on every
channel with `--pianist`.

**Pipeline:** `--effects` is applied after the performance and before normalising. The
config's `[effects]` applies on the playback path, after substitution, minus any controllers
`--effects` sets.

## Transcription (`transcribe.rs`)

A deliberately simple, predictable transcriber: quantize, chords per onset, one voice per staff,
gaps of up to a beat absorbed, and greedy splitting into plain or dotted values (at the half bar
when possible) with ties. Key estimation picks the major key whose scale covers the most note
time.
- **Round trip:** score → MIDI → MusicXML → MIDI gives the same notes, as the tests check.
- **MuseScore:** used only to engrave the PDF.
- **Possible improvements:**
  - several voices per staff;
  - triplets;
  - offering MuseScore's own MIDI import as an alternative.

## The built-in synth (`synth.rs`, `soundfonts.rs`)

- **Sound:** [OxiSynth](https://crates.io/crates/oxisynth) (LGPL-2.1), a Rust port of
  FluidSynth, with `.sf3` support. **Speakers:** [cpal](https://crates.io/crates/cpal)
  (Apache-2.0): CoreAudio, WASAPI, ALSA.
- **A `MidiSink`:** `SynthSink` is a third sink beside the MIDI port and the test recorder,
  so the player, performances and arrangements work unchanged.
- **Timestamps:** each message carries the `Instant` it was sent. The audio callback plays it
  `LATENCY` (60 ms) later, at its exact sample. It splits the buffer at that point, so timing
  doesn't depend on buffer size or on when the sound card asks.
  - The callback maps sample count to time from a running origin. That origin follows the
    computer's clock slowly (1% per buffer), to absorb drift between the sound card's clock
    and the computer's without passing on the callback's jitter. A jump over 100 ms (the start,
    or a stall) resets it.
  - A test drives the scheduler with a stand-in engine, with requests up to 3 ms late. Notes
    sent 10 ms apart land 480 samples apart at 48 kHz, within 2 samples.
- **What the synthesizer lacks, added here:**
  - **Resets:** GM, GM2, XG and GS System On (SysEx) reset it.
  - **Brightness (CC 74):** a 2-pole low-pass on the mix. Its cutoff comes from the brightest
    channel that is playing (drums aside): 64 or above means no filter, 45 (lo-fi) about
    5 kHz, 58 (relax) about 12 kHz, 0 about 300 Hz.
- **Why OxiSynth, not rustysynth** (the first synth; switched on 2026-12-05). In Pianist and
  Live, rustysynth made casinooo.mid sound uneven, with some keys much louder and some
  seemingly out of tune. Two causes:
  - **Modulators:** rustysynth reads a SoundFont's modulators but doesn't apply them.
    MuseScore General's piano (from FluidR3) switches off the standard velocity curve and
    gives each velocity layer (about 1–74, 75–107 and 108–127) its own. Without them the
    middle layer played 15–30 dB too quietly: velocity 104 was 25 dB below 108. As written
    (often every note at 110) never reaches that layer; Pianist and Live put the
    accompaniment there.
  - **Re-strikes under the pedal:** rustysynth's pedal holds every note on the channel, so a
    key struck again under the pedal layered a second copy over the first (172 times in that
    song in Pianist mode). OxiSynth releases the earlier note, as FluidSynth, keyboards and a
    piano's string do.

  OxiSynth also reads `.sf3`, applies key and channel pressure, and combines bank MSB and LSB.
  **Measured on the same font:**
  - single notes from velocity 56 to 112 rise smoothly by about 10 dB;
  - casinooo's loudest 1% of moments are 9.4 dB above the median in Pianist (16 before), in
    line with As written's 8.2;
  - every note is within 4 cents.

  It renders a 2-minute song in under a second, font loading included. **What it lacks too:**
  a default CC 74 modulator (FluidSynth has none either), so the brightness filter above
  stays.
- **Volume:** the gain is 0.7. Measured, that gives music played as written the same level
  as before the switch (rustysynth at volume 1.0); Pianist and Live come out about 8 dB
  louder, the notes the quiet layer hid now heard. A soft limiter leaves samples below 0.8
  alone and bends louder ones towards 1. WAV files are scaled so their peak is -1 dB.
- **Unknown banks** (a keyboard's own voices) fall back to bank 0, so they
  never go silent. The keyboard config's substitutions are left out for the synth
  (`Output::keyboard_config`).
- **Choosing the output (CLI):** `--soundfont` or `--port synth` mean the synth. With no port
  asked for, a hardware port is used if one is found; otherwise, when only software ports such
  as IAC are found or there are none, the synth plays if a SoundFont is installed. A port from
  `MPP_PORT` or the config that isn't connected also falls back to the synth. An explicit
  `--port` never does.
  `choose_output` decides without opening anything, so `mpp ports list` shows the same choice
  `play` would make, with its reason. `mpp ports set` writes `[defaults] port`, and
  `set --auto` removes it (`config::unset_value`). A saved `synth` is ignored for inputs and
  `panic` (`keyboard_port`), which need the keyboard.
- **SoundFonts:** the downloads list has MuseScore General (MIT, from osuosl.org, the mirror
  MuseScore uses), checked against its SHA-256. Downloads use `curl`, which comes with macOS,
  Windows 10+ and most Linux systems, and keeps a TLS stack out of the binary. A download is
  written to `.part` and renamed once checked. `set` edits the config file in place and keeps
  comments (`config::set_value`).

## One engine, two front ends (`settings.rs`, `session.rs`, `crates/mpp-gui`)

- **`Settings`** holds every choice as the command line's flags give it (`--pianist`,
  `--lofi`, `-c`, `-i`, …), plus `voices`, a voice per channel from the app's channel view,
  applied last. `Settings::load_options` turns them into `LoadOptions`. The `mpp` command
  and the app both use it, so the same choices always give the same music. Moving this out
  of the CLI changed nothing: 8 songs × 10 option sets, all 80 files byte-for-byte the same.
- **`Session`** replaced `Player`. It plays a playlist on its own thread, takes commands
  while playing, and stays alive at the end of the list (the CLI quits on `Stopped`; the app
  waits).
  - **Mode or voice changes:** the song is prepared again (0–6 ms for the test songs, so
    it's done on the playing thread). Playback carries on at the same beat, through each
    version's `BeatMap` (quarter notes ↔ time from the tempo map). Across modes, a song's
    last note lands within half a beat of the same place.
  - **Jumps** (mode, voice, output, seek): release sounding notes. Then `chase` sends
    defaults (reset all controllers, then volume, pan, expression, modulation, pedal, reverb
    40, chorus 0, the sound controllers including brightness 64, a pitch-bend range of 2, the
    bend centred). Then it sends the song's own state up to that point: non-reset SysEx,
    bank and program, controllers, RPNs and NRPNs, pitch bend, pressure. The defaults are
    needed because "reset all controllers" leaves volume, effects and tone alone on many
    devices, so lo-fi's brightness 45 would otherwise survive a switch back to "as written".
  - **A new output** gets the reset chosen with `--reset`, then the song's own last reset
    (with 150 ms to settle), then the chase. The song's reset matters: after a GS reset, a
    Yamaha XG keyboard keeps channel 10 on drums whatever bank is chosen. Without it, a GS
    file's "bank 0, program 16" on channel 10 became an ordinary instrument on the DGX-205
    (found by the user on "Cha - La Head - Cha - La (GS)"). Mode changes on the same output
    don't resend it: the output is still in the song's mode. The song is prepared again,
    because the synth skips the keyboard's substitutions.
  - **Random play** picks from the songs not yet played in this round. "Previous" walks
    back through the history.
- **`PortWatcher`** lists ports every second, keeping one client of each kind open, and
  reports changes. The MIDI services can't announce new devices on every system. The
  end-to-end test checks that it sees a new virtual port. It also reports waking from sleep
  (a wall-clock gap between checks; `Instant` stops during sleep on macOS): a USB keyboard's
  open connection can stop reaching it then, though its name never leaves the list. The app
  reopens its output port on a wake and when the port returns after vanishing.
- **The app** (`crates/mpp-gui`, Tauri 2) links `mpp-core` directly; it doesn't run `mpp`.
  Rust commands (`set_mode`, `set_voice`, `set_output`, `seek`…) become session commands,
  and session events go to the window as JSON, with notes packed as
  `[channel, key, velocity, start ms, end ms]`. The window is
  plain ES modules with no bundler, so `cargo build` builds everything. Files dropped on the
  window come through Tauri's drag-and-drop event. Reordering uses pointer events, because
  the window's file drop takes over HTML drag and drop on Windows.
- **The app's pictures** (`ui/viz.js`) draw the notes of the song as prepared, so they follow
  mode and instrument changes. Positions arrive about ten times a second, only while notes
  are sent, so the window keeps its own clock between them: small differences are eased
  out, and jumps over 150 ms (a seek, or a mode with another tempo) are followed at once.
  With the built-in synth the picture waits its 60 ms of latency. A key struck again with no gap
  shows released for the last 60 ms before the new strike (at most half the note), as a real
  key rises between strikes; the new strike lights on time. Each falling note loses a sliver
  at its end, so repeated notes read as separate blocks. Each second of the song
  lists the notes sounding in it, so a frame looks at a few dozen notes, not thousands:
  60 frames a second with a 10,000-note song in a headless browser. With a MIDI device,
  Levels are an estimate from the notes (rise, fade while held, short tail; drums by the
  range they fill). With the built-in synth they're measured:
  - the audio thread copies what it plays into a small ring (`synth::Tap`), and skips that
    rather than wait if the meter happens to be reading;
  - about 30 times a second, while the meter is showing, the app takes the last 2,048
    samples and runs a Hann-windowed FFT;
  - the result is grouped into 28 bands spaced evenly in pitch from 40 Hz to 14 kHz, on a
    60 dB scale.
- **The instrument box** (`ui/picker.js`) is built by hand: a browser's suggestion list
  (`<datalist>`) shows only entries matching what's in the box, which is the current
  instrument, so it showed one line. The box empties when opened (the current instrument
  stays as its placeholder), lists every General MIDI instrument by family with the config's
  voices first, narrows as you type, and sends what was typed when nothing matches. The
  engine's `channels::parse_voice_text` reads what people type or paste: the app's own
  "Violin (41)", "41 Violin", and bank voices with any separator or the words bank, MSB,
  LSB and program. A name that disagrees with its number ("41 Flute") is refused rather
  than guessed.
- **Conversions in the app** (`convert.rs`) use the same pieces as `mpp convert` and
  `mpp scan`: `musicxml`, `omr`, `song::transform`, `transcribe` and `engrave`. Sheet music is
  made from the file as written, with a `ChannelMap` keeping the chosen channels and giving
  each its instrument, whose rules the transcription applies. A MusicXML file kept whole is
  engraved as written rather than transcribed back. Slow work (recognition, engraving) runs
  off the window's thread (`#[tauri::command(async)]`) and reports progress as "task" events.
- **Testing the app:** `crates/mpp-gui` builds its commands with `build(builder, start)` on
  any Tauri runtime. The test uses the mock runtime with a silent output:
  - it calls the commands as the window does (through the same permission check) and
    reads the engine's events;
  - it covers adding a folder, playing, instruments in many notations, modes, strength,
    takes and rules, sheet music, MusicXML to MIDI, and reordering.

  The window itself is checked in headless WebKit with the engine stubbed.
- **A song starting doesn't swallow commands.** After a reset the engine waits 250 ms for the
  device to settle. A command arriving then used to be put back where `wait` would hand it
  straight back, so the engine spun on it and stopped playing and answering. Commands are now
  set aside and handled once the song is under way. Core tests used no reset, so they never
  waited; the app test found it.
- **Settings file and updates:** the app writes the starter settings file (`config::TEMPLATE`,
  as `mpp config --init` does) on its first run, so there's one to find and edit; it shows
  where under About.
  - **The check** (`updates.rs`, shared by the app and `mpp updates`) asks one address, with
    `curl` as SoundFont downloads do, and compares version numbers (a pre-release comes before
    its release).
  - **The address:** the config's `[updates] url`, else `updates::DEFAULT_URL`, a placeholder
    (`None`) until the repository is public. With no address, nothing is checked at startup
    and the button says why.
  - **Opening the download page:** Tauri's opener plugin, allowed only `https://` addresses.
- **Releases** (`.github/workflows/release.yml`, [RELEASING.md](RELEASING.md)):
  - **What it builds:** installers for macOS (one app for both kinds of Mac), Windows and
    Linux, as a draft release.
  - **When it runs:** only for a version tag or by hand, never for pull requests.
  - **Keys:** in a `release` environment that maintainers approve.
  - **Actions:** pinned to exact commits.

## Not done yet

See also [TODO.md](TODO.md).

- **A score preview in the app** of recognised music, rendered with [Verovio](https://www.verovio.org), so
    mistakes can be fixed before export.
- **Transferring songs to and from the keyboard's flash memory.** This replaces Yamaha's
  discontinued, Windows-only Musicsoft Downloader. The plan:
  1. Capture its traffic under Wine or on a Windows PC.
  2. Implement reading first.
- **The first signed release:** the workflow is ready (see [RELEASING.md](RELEASING.md)); it
  needs the certificates added as secrets and a version tag. The macOS app and disk image
  were built locally, unsigned; Windows and Linux installers will first be built by the
  workflow.
