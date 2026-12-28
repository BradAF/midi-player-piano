# MIDI Player Piano: user guide

Everything `mpp` and the app can do, in detail. For installing and a quick start, see the
[README](../README.md); for how and why things work, the [FAQ](FAQ.md); for the exact numbers
behind a song's "Changes made" list, [CHANGES-MADE.md](CHANGES-MADE.md).

- [Connecting the keyboard](#connecting-the-keyboard)
- [No keyboard: the built-in synth](#no-keyboard-the-built-in-synth)
- [Playing](#playing)
- [Your keyboard's voices: the config file](#your-keyboards-voices-the-config-file)
- [Finding a keyboard's own voices](#finding-a-keyboards-own-voices)
- [Recording the keyboard](#recording-the-keyboard)
- [Sheet music → MIDI](#sheet-music--midi)
- [Converting: MIDI, MusicXML and PDF](#converting-midi-musicxml-and-pdf)
- [More commands](#more-commands)
- [The app](#the-app)

## Connecting the keyboard

| System | What you need |
|---|---|
| macOS | Class-compliant keyboards work as they are. Older Yamaha USB keyboards (DGX, PSR and others) need [Legacy MIDI](https://github.com/BradAF/legacy-midi). |
| Windows | Class-compliant keyboards work as they are. Older Yamaha keyboards need Yamaha's USB-MIDI driver for Windows (not yet tested with `mpp`). |
| Linux | Works as it is (`snd-usb-audio` supports these keyboards). |

Run `mpp ports` (or `mpp ports list`) to check. It shows what `mpp` plays to and records from,
which port is used and why. A USB keyboard appears in both lists, because `mpp` plays to it and
records from it over the same cable.

If a port looks like a keyboard (its name contains DGX, PSR, Yamaha, Casio, Roland and so on),
or it's the only port, `mpp` uses it automatically. To choose:
- **for one command:** `--port <part of its name>`;
- **from now on:** `mpp ports set <part of its name>`, saved in the config file
  (`mpp ports set synth` for the speakers; `mpp ports set --auto` to go back to automatic);
- **for a terminal session:** the `MPP_PORT` environment variable, which wins over the config.

`record`, `monitor` and `panic` always use the keyboard, even with `synth` saved.

## No keyboard: the built-in synth

`mpp` can also play through the computer's speakers with a built-in synthesizer, on macOS,
Windows and Linux. Everything works the same: `--live`, `--lofi`, playlists and the playback
keys. The synth needs a SoundFont (a set of recorded instruments) once:

```sh
mpp soundfont install           # downloads MuseScore General (215 MB, MIT licence)
mpp play song.mid --port synth  # play through the speakers
```

When no MIDI device is connected, `mpp` uses the synth on its own and says so. With a keyboard
connected, `--port synth` (or `--soundfont <name>`) chooses the synth instead. An explicit
`--port` never falls back to the synth: if that port is missing, `mpp` says so.

| Command | What it does |
|---|---|
| `mpp soundfont` or `mpp soundfont list` | The SoundFonts on this computer (marking the one used), the install folder, and those available to download |
| `mpp soundfont install [name]` | Downloads one (default `musescore-general`) and checks its checksum. Also takes a web address (`https://….sf2`) or a `.sf2` file. The first one installed becomes the default |
| `mpp soundfont set <name>` | Chooses the SoundFont the synth uses, saved in the config file's `[soundfont]` section |
| `mpp soundfont remove <name>` | Deletes one that `install` added |

- **Where they're kept:** installed SoundFonts go in a `soundfonts` folder next to the config
  file, or in `[soundfont] folder`. `mpp` also finds `.sf2` files in the usual system places
  (`~/Library/Audio/Sounds/Banks` on macOS, `/usr/share/soundfonts` and
  `/usr/share/sounds/sf2` on Linux, `~/SoundFonts` on Windows).
- **Which one is used:** `--soundfont` for one command, else `[soundfont] default`, else the
  only one there is.
- **Formats:** `.sf2`, and compressed `.sf3` (smaller downloads, a little slower to load).
- **Standard voices:** the synth plays standard General MIDI, so the config file's keyboard
  settings (`[substitute]`, `[solo]`, `[effects]`) are left out. A keyboard's own voices, such
  as `-i 0/112/1`, play the General MIDI instrument with the same program number.
- **Tone:** lo-fi's and relax's darker tone (brightness) is applied to the whole mix, following
  the brightest instrument playing, since the synth itself ignores brightness.
- **Loudness of performances:** `--pianist` and `--live` bring a file typed at one loud level
  down to a real player's level, which softens the tone and lowers the volume. The synth turns
  up by the estimated difference, at most 6 dB, so the song keeps its loudness with the gentler
  tone. Song details say by how much. A keyboard keeps its own volume knob. With `--normalize`
  the synth doesn't do this, since normalizing sets the loudness itself.
- **Timing:** sound starts 60 ms after the player sends each note, and every note is placed at
  its exact sample, so timing doesn't depend on the sound card.

## Playing

```sh
mpp play song.mid
mpp play ~/Music/MIDI                    # a folder, in name order ("2" before "10")
mpp play ~/Music/MIDI -r --shuffle       # with subfolders, shuffled
mpp play favourites.m3u party.csv extra.mid --repeat
mpp play score.musicxml -i violin        # MusicXML is converted as it plays
```

To build a playlist, drag files or folders into the terminal after `mpp play`.

| Key | Action |
|---|---|
| Space | Pause / resume |
| `n` or → | Next song |
| `p` or ← | Restart the song; press within 3 seconds to go to the previous one |
| `[` / `]` | Back / forward 10 seconds |
| `!` | Silence stuck notes |
| `q`, Esc or Ctrl-C | Stop |
| `0` / `1` / `2` | As written / `--pianist` / `--live`, switched mid-song |
| `l` / `r` | Lo-fi / relax on or off, mid-song |

Switching modes carries on from the same beat: lo-fi and relax change the tempo, so `mpp`
finds the same place in the new version. The keyboard gets each channel's instrument and
controllers again before the next note.

**Choosing channels and instruments** (`play` and `convert`):

```sh
mpp info song.mid                        # lists the channels, their instruments and note counts
mpp play song.mid -c 1,3,5               # only channels 1, 3 and 5
mpp play song.mid -c 1,3,5 -i piano      # ...all on piano
mpp play song.mid -c 1,3,5 -i piano,violin       # 1 on piano, 3 and 5 on violin
mpp play song.mid -c 1-4,10 -i piano,keep        # 1–4 on piano, drums kept
mpp play song.mid -c 1-3,4-9,11-16 -i violin,viola,cello   # three groups, three instruments
mpp play song.mid -i piano               # every channel on piano, but drums stay (channel 10)
mpp play song.mid -c 1-9,11-16 -i piano  # piano only, no drums
mpp play song.mid --transpose -12 -t 90  # an octave lower, at 90 BPM
```

> **Instrument numbers are General MIDI numbers.** `mpp instruments` lists the standard 128
> that every MIDI device understands. A keyboard's display usually numbers its voices in its own
> menu order: a DGX-205 shows Church Organ as voice 23, but over MIDI, program 20 is Church Organ
> on every keyboard, including the DGX.

> **A keyboard's own voices** (beyond the standard 128) are chosen by **bank** and program:
> `-i 64/0/27` means bank MSB 64, bank LSB 0, program 27. Bank voices are part of the MIDI
> standard, but which voice is where depends on the keyboard. A file using one sounds right on
> that keyboard (and usually its siblings); other devices play something else.
> [Finding a voice's numbers](#finding-a-keyboards-own-voices) explains how to look them up.

> **Channel 10 is always drums.** This is a General MIDI standard that every keyboard and app
> follows: channel 10 plays drum sounds whatever instrument it's given, so `-i` never changes it.
> `mpp play song.mid -i piano` still plays the drums. For piano only, leave channel 10 out:
> `mpp play song.mid -c 1-9,11-16 -i piano`.

- **Pairing:** instruments pair with the items of `-c`, in order. Each item, a single channel
  or a range such as `4-9`, is one group, and all its channels get that instrument. The last
  instrument repeats for any remaining groups.
- **Ranges and drums:** a range that includes channel 10 (like `1-16`) leaves the drums alone.
- **`keep`:** leaves a channel's own instrument.
- **Errors:**
  - More instruments than groups (`-c 1 -i piano,violin`).
  - Several instruments without `-c`.
  - An instrument for channel 10 on its own, which General MIDI reserves for drums. A bank
    voice such as a drum kit is allowed.
- **Saving:** run `mpp convert` with the same options:
  `mpp convert song.mid -c 1,3,5 -i piano -o "song (piano).mid"`.

**Playing like people: `--pianist` and `--live`.** Many MIDI files were typed in note by note,
so they sound robotic: every note at the same loudness, exactly on the beat, no pedal and no
breathing. `mpp info` says whether a file is like that. Two modes make any song sound played:

```sh
mpp play song.mid --pianist -i 0/112/1   # one pianist plays it all on your keyboard's grand piano
mpp play song.mid --live                 # live musicians, each playing their own instrument
mpp play song.mid -c 1-3,4-9,11-16 -i violin,viola,cello --live   # a string ensemble
mpp convert song.mid --live -o "song (live).mid"                  # save the performance
```

- **`--pianist`:** a pianist plays the whole piece on the piano.
  - **Instruments:** every part moves to the piano; choose which piano with `-i`.
  - **Drums:** left out, since a pianist can't play them. Add `-c 1-16` to keep them.
  - **Dynamics:** the melody is brought out above the accompaniment, downbeats are accented,
    and phrases swell toward their high points and relax at their ends.
  - **Touch:** the melody sounds a hair before its chord, wide held chords are rolled, and
    notes join legato. A chord is rolled only when one part writes it wide (four or more
    notes, an octave or more, held a beat): when the whole band hits a chord together, it
    stays a block.
  - **Pedal:** the sustain pedal is changed with the harmony.
  - **No pitch bend:** a piano's keys can't bend a note, so the file's pitch bend and vibrato
    (the modulation wheel) are removed (`no-bend`). A bend on a piano part often stands in for a glissando, which a pianist
    plays as a run of separate keys; it isn't added, since that would add notes.
  - **Hands:** the accompaniment played under a held melody note stays softer, so the melody
    sings out (`skyline`).
  - **Weight:** loud playing keeps headroom and broadens slightly, and big jumps take a moment
    (`weight`).
  - **Tempo:** each four-bar phrase breathes, and the piece slows at the end.
- **`--live`:** live musicians.
  - **Piano solos:** a piece for piano alone (at least 80% of its bars only pianos, on up to
    four channels) is played by **one pianist**, exactly as with `--pianist`. Its hands are
    voiced together. A short passage for other instruments or drums doesn't change that, and
    a short piano passage doesn't make an ensemble piece a piano solo.
  - **Instrument changes:** each note is played as the instrument its part has at that moment,
    so a tuba part that turns to pizzicato strings for a few bars plucks those bars, and a
    part that turns to piano is pedalled only while it's a piano. Judgements about the whole
    piece (orchestra or band, seating) go by each part's main instrument, the one it plays
    longest. Many files set every part to the piano before choosing the real instruments;
    only the instrument a part actually plays counts.
  - **Everything else:** every part keeps its instrument and is played the way that instrument
    is played:
  - **Piano parts:** the pianist's habits, including pedalling. Pitch bend and vibrato (the
    modulation wheel) are removed from pianos and other keyboards (electric pianos, harpsichord, clavinet, organs), whose keys
    can't bend; guitars, strings, winds, voices and synths keep theirs (`no-bend`).
  - **Guitars and harps:** strum chords, down on the beat and up off it.
  - **Strings:** bow legato, and long notes swell with vibrato.
  - **Winds, brass and voices:** breathe between phrases, and long notes swell with vibrato.
  - **Drums:** stay tight, with accents and a backbeat. In an orchestral piece, the
    percussion sits at the back of the stage instead: the snare softer (75%) and the drums
    given more of the hall (reverb 80), with cymbals and bass drum as written
    (`percussion-back`). Not when the file balances its percussion itself, by choosing the
    orchestral drum kit or shaping the drums' volume over the song.
  - **Players:** each has their own small timing variations.
  - **The conductor:** shapes the phrases and the ending; the part carrying the tune in each
    bar is brought forward.
  - **Room:** the parts are seated across the stereo field in a hall, unless the file already
    sets panning and reverb. The play info lists the reverb levels and each part's position;
    [docs/CHANGES-MADE.md](CHANGES-MADE.md) has the exact values of every change.
- **Playlists:** with `--live`, each song gets the right treatment. With both `--live` and
  `--pianist`, `--live` wins, since it already handles piano solos. `--pianist` on its own
  plays *everything* on the piano.
- **Strength:** `--pianist=gentle`, `=strong`, or a number from 0 to 3. See
  [Strength](#strength) below.
- **Takes:** `--take 2` gives another take, different in its small details. The same take is
  always identical.
- **Files that already sound played:** random variation isn't added on top of a real
  performance's own. A file's regular pedalling and its own slow-down at the end are kept.
- **Never softer than pianissimo:** several rules each lower accompaniment a little, and
  together they could take a note to a barely audible touch no pianist would use by accident.
  So the rules never soften a note below pianissimo (loudness 33, easing toward it from 45).
  Notes the file itself writes softer are left as written (`soft-floor`).

<a id="strength"></a>**Strength.** `gentle` (0.6), normal (1.0, a plain `--pianist` or `--live`),
`strong` (1.5) or any number from 0 to 3. It's the same dial in both modes: it scales how
strongly the rules are applied, not which rules are used. The mode decides the rules; the
strength decides how large their effects are.

| Effect | 0.6 | 1.0 | 1.5 | 3 | Mode |
|---|---|---|---|---|---|
| Melody louder than inner chord notes (loudness steps of 127) | 8 | 14 | 21 | 42 | both |
| Downbeat accent | +4 | +6 | +10 | +19 | both (half for strings, winds, organ) |
| Random loudness variation (typed-in files only) | ±3 | ±5 | ±8 | ±15 | both |
| Random timing variation (files exactly on the grid only) | ±5 ms | ±8 ms | ±12 ms | ±24 ms | both |
| Melody ahead of its chord | 11 ms | 18 ms | 27 ms | 54 ms | both (piano parts) |
| Rolled chord, per note | 8 ms | 14 ms | 21 ms | 42 ms | both (piano parts) |
| Strum, per string | 5 ms | 8 ms | 12 ms | 24 ms | live |
| Legato overlap (piano) | 15 ms | 25 ms | 38 ms | 75 ms | both; strings 40 ms and winds 30 ms at normal |
| Wind breath | 42 ms | 70 ms | 105 ms | 210 ms | live |
| Slowing on a phrase's last beat | 3% | 5% | 7.5% | 15% | both |
| Final slow-down | 18% | 30% | 45% | 60% (capped) | both |
| Vibrato depth, strings | 24 | 40 | 60 | 90 (capped) | live; winds at about ⅝ of these |
| Swell range on long notes | narrower | normal | wider | widest | live |

The research rules, such as the phrase arch and duration contrast, are scaled the same way.

**Not affected by strength:**
- **Pedalling:** when the pedal changes depends on the harmony, not on strength.
- **Final chord:** held 50% longer.
- **Softest note:** pianissimo (33), whatever the strength.
- **Room:** hall reverb and stereo seating.
- **Typed-in loudness:** the overall level of a uniformly loud file is lowered to a gentler
  average.

**The ends of the dial:**
- **0 doesn't mean "off".** The pedal, reverb, seating and held final chord remain; all the
  shaping goes flat. To turn something off, use `--rules`, e.g. `--rules -pedal`.
- **3 is deliberately exaggerated.** It's useful for hearing what each rule does, but likely
  too much for listening. Loudness is capped at MIDI's range, the final slow-down at 60%, and
  vibrato depth at 90.

**One effect at a time:** give a rule its own amount, for example
`--live --rules strum=2,vibrato=0.5`. A rule's amount multiplies with the overall strength.

**Effects:**
- **Removed by both modes:** chorus, detune, tremolo and phaser, because real acoustic
  instruments don't have them. A chorus, for example, mixes in a slightly detuned copy of the
  sound, which makes a piano sound a little out of tune.
- **Kept:** in `--live`, electric piano, organ, electric guitar and bass, and synths keep
  theirs, since it's part of their real sound. Reverb is kept too, since real rooms have it.
- **`mpp info`** shows a file's effects and warns about a chorus or detune on an acoustic
  instrument.
- **`--effects`** sets effects on every channel, for example `--effects chorus=0,reverb=40`.
  Names: reverb, chorus, detune, tremolo, phaser, brightness, from 0 to 127. It's applied after
  the performance, so it always wins.
- **An `[effects]` section in the config file** does the same whenever you play to the keyboard
  (saved files aren't affected); an explicit `--effects` wins over it.

**Choosing the rules.** Each habit above is a named rule. `mpp rules` lists them all, and
`--rules` switches them on or off, or scales them:

```sh
mpp play song.mid --pianist --rules -pedal              # no pedal
mpp play song.mid --live --rules roll=1.5,-seating      # more rolled chords, no stereo seating
mpp play song.mid --pianist --rules research            # all the research rules (below)
mpp convert song.mid --pianist --rules research -o "song (research).mid"   # keep the one you like
mpp play ~/Music --live --rules pianist:research,live:+weight   # per style, see below
```

**Rules for one style only:** prefix a change with `pianist:` or `live:`. With `--live`,
`pianist:` changes apply to the piano solos it plays as a pianist, and `live:` changes to
ensembles. A change without a prefix applies to both. Throughout `mpp`, `:` says who a change
is for and `=` says how much, so both can appear together: `live:roll=1.5`.

**Rules that replace another:** `phrase-arch` replaces `phrase-breath`, `runner-ritard`
replaces `final-ritard`, `touch-timing` replaces `melody-lead`, and `stage` replaces `seating`.
With both of a pair switched on, the replacing rule wins, whatever order they're given in, and
the rules line says so ("phrase-breath stays off: phrase-arch replaces it").

**Research rules** are off unless you switch them on, except `skyline` and `weight`, which are
on by default with `--pianist`. Those two describe what a pianist's hands do, so they belong to
that mode; turn them off with `--rules -skyline,-weight`. They follow published studies of how
musicians play:
- **`phrase-arch`:** finds phrases in the music (from rests and long notes) instead of assuming
  four bars. Each phrase pushes forward and grows into its middle, then eases off. This follows
  the phrase arch of the
  [KTH rule system](https://www.speech.kth.se/music/performance/performance_intro.html).
- **`runner-ritard`:** the final slow-down follows Friberg and Sundberg's model of
  [a runner coming to a stop](https://www.speech.kth.se/~rolf/MyKTHpapers_6/www.speech.kth.se/prod/publications/files/1776.pdf).
- **`touch-timing`:** louder piano notes sound slightly sooner, because a faster hammer reaches
  the string first. Research finds this causes most of a pianist's
  ["melody lead"](https://iwk.mdw.ac.at/goebl/papers/Goebl_JASA2001_melodyLead.pdf).
- **`melody-detect`:** finds the melody from track names such as *melody*, *lead*, *vocal* or
  *solo*, instead of assuming it's the top note.
- **`duration-contrast`:** short notes a little shorter and softer, long notes a little louder.
- **`balance`** (live only): loud sections such as brass and drums are held back, and quiet ones
  such as woodwinds and plucked strings lifted.
- **`lead-mix`** (live only): `lead-part` brings forward the highest part in each bar. With
  `lead-mix`, only parts that could be the tune may lead:
  - **Mixed in front:** no more than 10 dB (about half as loud) below the file's loudest part.
  - **Able to carry a tune:** not pads, sound effects, bells or orchestra hits.

  A quiet sparkle above the tune then no longer leads. On a typed-in TV theme, a bell part the
  file turns down to 40 led a third of the bars, with the guitar tune pulled back; with
  `lead-mix` the guitar leads.
- **`drive`** (live only): live mode brings a file typed at one loud level down to a real
  player's level, which also softens the tone. In a band piece (drums with electric guitars or
  an electric bass), `drive` lets the rhythm section (drums, guitars and basses) keep three
  quarters of the file's loudness. The rest of the band still comes down to a player's level.
- **`stage`** (live only, replaces `seating`): every part sits on one standard stage, whatever
  the file sets, so pieces are laid out alike:
  - **Front:** strings, higher parts to the left (violins left of cellos).
  - **Behind them:** keyboards and harp on the left, woodwinds in the middle, guitars and
    basses on the right.
  - **Further back:** synths on the left and brass on the right, then the percussion (the
    drum kit in the middle), then voices at the back.

  Each part's pan follows its seat, and its reverb its depth (42 in front to 80 at the back).
  The app's Orchestra view draws these places.
- **`skyline`:** the melody is the highest note *still sounding*, a standard way of finding the
  melody in music analysis. Accompaniment played under a held melody note, often the left hand
  between melody notes, is kept softer, and the held melody note sings out above it. Without
  it, a left-hand note that starts on its own can be mistaken for melody.
- **`weight`:** loud playing has weight:
  - **Headroom:** the loudest notes keep some, instead of all hitting MIDI's maximum and
    sounding equally hard.
  - **Broadening:** loud passages broaden slightly.
  - **Big jumps:** a loud chord after a jump of more than an octave arrives a moment later, as
    the hand travels.

  On Highwind, `skyline` and `weight` cut the left-hand notes as loud as the melody above them
  from 13% to 8%. `research` cut them to 4%, and notes at maximum loudness from 496 to none.
- **In `--live`:** both rules can be switched on.
  - **`skyline`** works within each part, for example a piano or harp carrying both tune and
    accompaniment. Between instruments, `lead-part` does that job.
  - **`weight`'s delay after a big jump** applies only to keyboards, guitars and harps, since
    it's about a hand travelling.

**Balance between the hands:**
- **`hand-balance`:** everything that isn't the melody is accompaniment, and stays clearly
  under it (about 10 steps at normal strength). It works whether the hands are on separate
  channels or share one.
- **`ostinato`:** a repeating accompaniment figure (a bar that repeats its neighbour) is played
  lightly and evenly, with a little weight on its first note to keep the pulse.
- **`bass-weight`:** low notes carry more energy and ring longer, so notes below C3 are played
  gradually lighter, by up to 8 steps.

On JENOVA, whose left hand is a low ostinato (82% of its notes are four pitches), the three
together widened the gap between the hands from 3 to 16 steps. No left-hand note was left as
loud as the melody above it, against 5% before.

```sh
mpp play JENOVA.mid --pianist --rules hand-balance,ostinato,bass-weight
```

**From the KTH rule system:** these use a key and chords guessed from the notes, since a MIDI
file doesn't name them.
- **`melodic-charge`:** melody notes far from the current chord around the circle of fifths
  are a little louder. This uses KTH's melodic charge values.
- **`harmonic-charge`:** passages on chords far from the key are louder and slightly broader.
- **`faster-uphill`:** rising runs in the melody move a little faster.
- **`leap-duration`:** before an upward leap the note is a little shorter, before a downward
  leap a little longer.
- **`leap-articulation`:** a tiny break before a melodic leap.
- **`repetition-articulation`:** a tiny break between repeated notes.

`research` switches on all of these, plus the six above.

**Guarantees:**
- **Defaults:** the default rules are frozen by a test, so they can only change deliberately.
- **Variety:** another test runs both styles over 80 varied generated songs (different metres,
  resolutions, instruments, chords and overlaps). Every note must survive and every
  performance must be repeatable.

These are rules, not a musician: they take away most of the mechanical feel, but they don't
understand the music the way a player does. Turning 15 channels into three instruments gives a
string *ensemble* rather than a quartet. A true quartet needs one line per instrument.

**Relax, lo-fi and even loudness:**

```sh
mpp play ~/Music --live --normalize            # every song at the same loudness
mpp play ~/Music --relax --live --normalize    # relaxed background listening
mpp play song.mid --lofi                       # a lo-fi beats version
mpp convert song.mid --lofi --live -o "song (lofi).mid"
```

- **`--normalize`:** brings every song to the same estimated loudness, so a playlist doesn't jump
  between quiet and loud songs.
  - **How:** loudness is estimated in decibels from the notes, volume and expression, as
    hearing works. Each channel's volume is then adjusted, so a song's own soft and loud
    passages keep their shape.
  - **`--normalize=compress`:** also evens out loud and soft passages within a song.
  - **`mpp info`** shows each song's estimated loudness. On a set of 19 songs the spread was
    13 dB; after normalising, every song was within 0.1 dB.
  - **Limitation:** it can't know that one of the keyboard's voices is simply louder than
    another.
- **`--skip-intro`:** starts each song at its first real note, leaving out silence, a count-in or
  a metronome before it. It works with every mode, and in saved `.mid` and `.wav` files.
  - **A count-in** is three or more hits from the very start, whole beats apart, over at most
    eight beats, all on count-in sounds (side stick, sticks, hi-hat, metronome, cowbell,
    claves, woodblock). A drum fill or groove that opens the song stays.
- **`--relax`:** "study mode" background listening.
  - **Sound:** everything softer, longer and more connected notes, a darker tone, more reverb,
    and no crash cymbals.
  - **Tempo:** about 15% slower, with a gently wandering tempo. `--relax-wander 0–3` sets how
    much it wanders:
    - **1 (the default):** a gentle drift of about 3%.
    - **0:** steady.
    - **Above 1:** each *section* of the song also takes its own pace, up to 6% faster or
      slower at 2 and 12% at 3. Sections are found from the melody's phrases. Related sections,
      such as a verse and its repeat, share a pace, and the tempo glides from one section's pace
      to the next over a beat. The same song always wanders the same way.
    - **Like a pianist's rubato,** the slowing lives in held notes and breaths, not in runs:
      - **Quick notes stay near tempo:** 16ths, or three or more notes in a beat, in any hand.
        A faster section keeps its push in them.
      - **Hesitations:** the player hesitates briefly before a run.
      - **Phrase endings:** held notes at the end of a phrase ease off.
      - **No piling up:** these don't stack, and they don't stretch time while another hand is
        mid-run.
  - **Tone:** `--relax-brightness 0–127` sets how warm the tone is (64 neutral, default 58;
    lower is warmer but more muffled), or `off` keeps the keyboard's own tone.
    `--relax-reverb 0–127` sets the reverb (default 85, like a large hall; lower sounds like a
    smaller room, closer to you).
  - **Instruments:** gentler ones where a song uses harsh ones. Bright piano becomes grand
    piano, distorted guitar nylon guitar, brass French horn, synth leads a warm pad.
- **`--lofi`:** a lo-fi beats version.
  - **Tempo:** a relaxed 70–90 BPM; fast songs get a half-time beat.
  - **Feel:** swung timing, and a soft boom-bap drum pattern replacing the song's own drums.
    The swing is on eighth notes (each off-beat eighth a little late), also when a fast song
    gets a half-time beat; in a song where sixteenth notes are a regular part of the rhythm
    (one note in five), the sixteenths swing and the eighths stay straight, so no off-beat is
    squeezed against the sixteenth after it. Elsewhere the same holds beat by beat: a beat
    where sixteenths are played swings its sixteenths, so a quick run stays even instead of
    stumbling ("1 23 4"). Notes struck together swing together, so a
    loosely played chord isn't split into separate attacks. Drums and swing follow every
    time signature change (a bar of 7/8 or 5/4 in a 4/4 song). Music with a lilt of its own keeps it, with the hi-hat following
    it instead of adding a second swing: compound meters such as 6/8 (hi-hats on each eighth,
    in threes), music moving in triplets, and shuffles written as dotted eighths and
    sixteenths. Fast and slow are judged by the song's own beat, so a 6/8 song counts its
    dotted quarters and a 2/2 song its half notes.
  - **Sound:** electric piano, with seventh chords added to held chords; a bass line from the
    chords if the song has none; a slight tape wobble in pitch (about ±12 cents, whatever
    pitch-bend range the song sets). High notes, piercing on an electric piano, ease off
    above D5: the higher they are the softer, down to half strength at A#6, and parts
    doubling a high note sound as loud as one.
  - **Tempo:** the drum beat lands at 70–90 BPM. A fast song keeps its own tempo and gets a
    half-time drum beat instead (Cha-La Head-Cha-La plays at its written 160 BPM, drums at
    80); the summary gives both. To choose another, add `--tempo`, which sets the song's tempo,
    the same number as the file's own: `--lofi -t 160` plays that song as written, while
    `-t 80` would play it at half speed. With `--relax`, relax slows down from it.
  - **Not possible yet:** vinyl crackle isn't possible through General MIDI sounds. It's in
    the plans for the built-in synthesizer.
- **Register:** `--relax` and `--lofi` move music that sits high down an octave or two, to a
  calmer register. Bass lines stay where they are, and nothing goes below the piano's lowest E.
  `--keep-octave` keeps the song's own octave.
- **The tune in front:** both keep accompaniment from crowding the melody.
  - **Repeating figures are softened.** A short figure (up to eight beats) that keeps coming
    round for more than 5 seconds plays at 75% of its loudness while another part has the tune.
    Its first time through is at full loudness, then it eases down. It may follow the chords:
    the same rhythm and shape counts. Bass instruments aren't softened. `--keep-repeats` turns
    this off.
  - **Fewer instruments at once:** at most 4, besides drums, or more where the song needs it
    (see below). The tune stays, then the bass, then the parts that add most: a line of its
    own over a loop, a loop over held notes, and sound effects last. A part that doubles the
    tune, or comes in shadowing its rhythm in harmony (moving the same way), gives way to
    one with its own line. A part already playing is preferred to one coming in, so sections
    flow into each other. Parts are left out by whole phrases; one cut off while it plays on
    fades out over two bars, so for that long there can be one or two more. A part comes
    back where the others would leave a silence. An echo written out on channels of its own
    counts as one instrument with the part it echoes. **Automatic:** an orchestral score
    passes its top line from part to part, so with 4 much of it can go missing. If 4 would
    lose over 30% of a song's highest notes, the limit rises until at least 85% of them
    stay, and the summary says so. `--max-parts 6` chooses a number, `--max-parts all` keeps
    everyone, and `--max-parts auto` is the default.
  - **Limitation:** the tune is judged from loudness, height, movement and track names, every
    two bars. Where that guess is wrong, use these options.
- **Combining:** they work with `--pianist` and `--live`. The arrangement comes first, then the
  performance, then relax or lo-fi's tempo, then normalising.
  - **Instruments:** an instrument chosen with `-i` (or `--pianist`'s piano) is kept instead of
    being swapped for a gentler one or an electric piano.

**Other options:**
- `--gap 2`: seconds between songs.
- `--speed 0.75`: slower or faster playback.
- `--reset gm-xg|gm|xg|gs|none`: the reset sent before each song. The default, `gm-xg`, sends a
  General MIDI reset and a Yamaha XG reset; keyboards ignore the one they don't understand.
- `mpp panic`: silences everything if notes get stuck.

**Playlists:**
- **M3U** (`.m3u`, `.m3u8`): one file per line, relative to the playlist. `#EXTINF:-1,Title`
  sets the title of the next entry.
- **CSV** (`.csv`): with a header row, the `path` (or `file`) column holds the file and an
  optional `title` column holds the title. Without a header, the first column is the file and
  the second is the title.
- **Saving:** `mpp playlist <files, folders, playlists> -o list.m3u` saves everything as one
  playlist.

## Your keyboard's voices: the config file

Everything uses standard General MIDI voices unless you create a config file. `mpp config`
shows where it lives, and `mpp config --init` creates a starter file with every setting
commented out. The app creates the same starter file the first time it runs, and shows where
it is under About:

```toml
[voices]          # your own names for -i
piano = "0/112/1"        # -i piano now means the DGX's grand piano

[substitute]      # when playing to the keyboard, use these voices instead
1 = "0/112/1"            # anything asking for Acoustic Grand Piano gets the DGX grand
"0/1/1" = "0/112/1"      # a song asking for the keyboard's bank voice 0/1/1 gets it too

[solo]            # ...and these instead on a part that is a solo line
74 = "0/114/74"          # a lone flute melody gets the DGX's Sweet! Flute

[effects]         # when playing to the keyboard, on every channel
chorus = 0

[defaults]
port = "DGX"
rules = "pianist:hand-balance,pianist:ostinato"   # your usual --rules
song_banks = "standard"   # or "as-written": see below

[soundfont]       # the built-in synth (set by `mpp soundfont install` and `set`)
default = "MuseScore_General"
folder = "~/Music/SoundFonts"   # where install saves them

[updates]         # looking for a newer release
url = "https://api.github.com/repos/OWNER/REPO/releases/latest"   # where to look
check_on_startup = false        # the app looks each time it starts unless this is false
```

- **`[updates]`:** where to look for a newer release (`mpp updates`, and the app's **Check for
  updates**), and whether the app looks when it starts. The address answers like GitHub's
  "latest release" API, or with `{"version": "1.2.3", "url": "…"}`. Only that address is
  asked, for its latest version; nothing about you is sent.

- **`[voices]`:** names for `-i`. A file saved with `-i piano` uses the voice you named.
- **`[substitute]` keys:** a General MIDI program, or a bank voice that songs ask for, such as
  `"0/1/1"`. A song that chooses a specific bank isn't affected by a plain `1 = …` line,
  because it asked for that exact voice. Add its bank voice as its own line, as above.
- **Bank voices the keyboard lacks** (`[defaults] song_banks`): many files ask for banks from
  the keyboard they were made on, such as Roland's variation banks. A keyboard without that
  bank would leave the part silent, so when playing to a keyboard, a bank voice that isn't a
  `[substitute]` key plays as its plain General MIDI instrument, then any `[substitute]` line
  for that program applies. Roland's own devices do the same with a variation they lack. Bank
  voices this file names itself, in `[voices]` or as a `[substitute]` or `[solo]` voice, are
  known to be there and are sent as they are. For a keyboard that has the banks your songs ask
  for, `song_banks = "as-written"` sends every bank voice as the song wrote it. The built-in
  synth and saved files aren't affected.
- **`[substitute]`:** applies whenever that voice is asked for while playing. That
  covers a song's own parts, `-i 1`, and the piano chosen by `--pianist`. It only changes what's
  sent to the keyboard: saved files stay standard General MIDI, so they sound right anywhere.
  While a song plays, a "Your voice (config)" line shows each substitution.
- **`[solo]`:** voices for a part that is a **solo line**, such as Yamaha's "Sweet!" voices,
  whose built-in vibrato and breath suit a lone melody but waver against each other in
  harmony. A channel is a solo line when, for the whole song:
  - **it plays one note at a time:** at most 5% of its notes sound with another of its own;
  - **it isn't doubled:** at most 25% of its notes sound while another channel on the same
    instrument plays (two trumpets in harmony keep the ordinary voice; two taking turns are
    both solo lines);
  - **it has held notes:** at least 10% last a beat or longer, so the vibrato can come in;
  - **it stays on one instrument,** with at least 8 notes.

  Elsewhere `[substitute]` applies. The choice is per channel for the whole song, because
  switching voices mid-song would be heard as a seam. `mpp info song.mid` shows which parts
  qualify. With `--live`, no vibrato is added to these parts, since the voice has its own. Like
  `[substitute]`, it only applies when playing; saved files stay standard.
- **Slurs on solo voices:** these voices start every note with the sample's attack (on a
  flute, the breath of the tongue), and a keyboard without a legato mode, like the DGX-205,
  restarts it on every note. So on a `[solo]` part, a note joined to the one before is struck
  at 64% of its loudness, which softens the attack; the first note after a rest or a breath
  keeps it, as a player tongues the first note and slurs the rest. (Chosen by ear on the
  DGX-205's Sweet! Flute, over a slower attack time and over portamento control.)
- **`--no-config`:** ignores the file for one command. `MPP_CONFIG=other.toml mpp …` uses another
  config file instead, for example to compare before and after a change.
- **Port precedence:** the port given with `--port`, then `MPP_PORT`, then `[defaults] port`.
  If an `MPP_PORT` or `[defaults] port` isn't connected and a SoundFont is installed, the
  built-in synth plays instead (and says why).
- **`[soundfont]`:** the built-in synth's SoundFont (`default`, a name from `mpp soundfont
  list` or a `.sf2` file) and where `mpp soundfont install` saves them (`folder`). `mpp
  soundfont set` edits `default` for you, keeping the rest of the file and its comments.
- **`[defaults] rules`:** performance rule changes you always want with `--pianist` or `--live`,
  written as for `--rules` (`pianist:` or `live:` limits one to piano solos or ensembles). They
  add to the built-in rules, and `--rules` on the command line adds to them, winning where they
  disagree. The "Rules:" line says where each change came from, e.g.
  `Rules: +hand-balance, +ostinato (config file); -pedal (--rules)`; `mpp rules` and
  `mpp config` show the setting too.

## Finding a keyboard's own voices

Every keyboard has a voice list in its manual giving each voice's **bank MSB, bank LSB and
program**. Without the manual, you can ask the keyboard, or try voices by ear.

**Ask the keyboard:** run `mpp monitor`, then choose the voice on the keyboard's panel. Most
keyboards report the choice, and `mpp` prints the `-i` value that selects it:

```
ch  1  VOICE bank 64/0 program 27  →  the keyboard's own voice: use -i 64/0/27
```

`mpp monitor` also shows notes, pedals, controls and Start/Stop as they arrive; Ctrl-C stops it.

**Try voices by ear** with `mpp note`. It plays a note or chord on any voice:

```sh
mpp note                          # middle C on voice 1
mpp note C4 E4 G4 -i 64/0/27      # a C major chord on bank voice 64/0/27
mpp note C4 -i 64/0/1-128         # each program in bank 64/0 in turn, printing its -i value
mpp note C2 -c 10 -i 1-8 -l 1     # drums: each kit, one second each
```

- **Note names:** use scientific pitch, where `C4` is middle C (MIDI note 60). Sharps and flats
  are written `F#3`, `Bb5`; MIDI numbers 0–127 work too. Yamaha keyboards label middle C as
  `C3`, so their manuals' note names are an octave lower than `mpp`'s.
- **Empty slots:** a bank voice the keyboard doesn't have usually falls back to a standard
  voice or stays silent. `-i` sends the voice you give as it is; for songs' own bank voices,
  see `song_banks` under the config file.

## Recording the keyboard

```sh
mpp record -o "Our song.mid"
```

1. Start `mpp record` first.
2. Then select the song on the keyboard, such as a User song. The keyboard sends the song's
   instrument settings at the moment it's selected, so if it was selected before `mpp record`
   started, the file falls back to Acoustic Grand Piano.
3. Press **START/STOP**.

Recording starts when the keyboard sends **Start** and ends when it sends **Stop**. The keyboard
sends Stop at the end of the song, or when you press START/STOP again.

The file gets everything the keyboard sends:

- **Instruments:** the voice for each part, including Yamaha's own voices (bank select), plus
  pitch-bend range, volume, pan, reverb and chorus send. These setup messages arrive when the
  song is selected, before Start, and `mpp` keeps them.
- **Effects:** the reverb and chorus types (XG SysEx).
- **Notes, pedals and controllers:** on every channel. Each channel gets its own track, named
  after its instrument.
  Like most MIDI files, the first track holds the title and tempo; GarageBand shows it as an
  empty track.
- **Tempo and bars:** from the keyboard's MIDI clock (24 ticks per beat). Notes land on the beat
  grid and tempo changes are recorded, so bars line up in GarageBand, Logic and other editors.
  If no clock arrives, `--bpm` sets the tempo the file uses.
- **Time signature:** set it with `--time-sig 3/4`. MIDI doesn't carry the time signature, so it
  can't be read from the keyboard; the default is 4/4.

**Other options:**
- `--now`: start at the first note instead of waiting for Start, for recording live playing.
  Finish with Ctrl-C, or add `--silence 5` to stop after 5 seconds without notes.
- `--multiple`: record song after song into numbered files until Ctrl-C.
- `-o song.musicxml` (or `.mxl`, `.pdf`): also write the recording out as sheet music (see
  [MIDI → sheet music](#midi--sheet-music)); the `.mid` is saved alongside. `--grid 8` writes
  nothing shorter than eighth notes.
- `--raw-log capture.txt`: also save every byte received, with timestamps, for troubleshooting
  or research. `mpp record --from-log capture.txt -o song.mid` rebuilds the recording from that
  log later, for example after an update to `mpp`.

**What a Yamaha keyboard sends:**
- **User songs** (recorded on the keyboard): sends everything, so they record completely.
- **Built-in songs and songs loaded into flash memory:** send only Start, Stop and effect
  settings, not their notes, so they can't be recorded this way.

## Sheet music → MIDI

```sh
mpp scan "Moon River.pdf" -i flute                # → "Moon River - Flute.mid"
mpp scan page1.heic page2.heic -i cello --play    # several pages, in order, then play it
mpp scan photo.jpg -i violin --tempo 90 -o violin.mid
```

`mpp scan` hands the pages to a free, open-source **optical music recognition** engine installed
on your computer. It converts the result to MIDI with the instrument you choose
(`mpp instruments` lists them; names like "violin" or GM numbers 1–128 both work).

Check what's installed with `mpp engines`:

| Engine | Best for | Install |
|---|---|---|
| [Audiveris](https://github.com/Audiveris/audiveris) | Printed scores, PDFs, clean scans | Installer for macOS, Windows or Linux from its [releases](https://github.com/Audiveris/audiveris/releases) |
| [homr](https://github.com/liebharc/homr) | Phone photos of printed music | `pipx install "homr[cpu]"` (Python 3.10–3.13) |
| [oemer](https://github.com/BreezeWhite/oemer) | Phone photos, skewed scans | `pipx install oemer` |

**Which engine runs:**
- **Choosing automatically:** `mpp` uses Audiveris for PDFs and homr for photos, falling back to
  whichever engine is installed.
- **Choosing yourself:** pass `--engine`.
- **Unusual install locations:** set `MPP_AUDIVERIS`, `MPP_HOMR` or `MPP_OEMER` to the command.

**Input formats:** PDF, PNG, JPEG, TIFF, BMP, HEIC (iPhone photos), WebP and GIF.
- **HEIC and other formats** are converted to PNG first. macOS has the converter built in; on
  Windows and Linux install [ImageMagick](https://imagemagick.org).
- **PDFs with homr or oemer:** these engines read images, so `mpp` splits the PDF into page
  images first. That needs poppler (`brew install poppler`, `apt install poppler-utils`).
  Audiveris reads PDFs itself.

`scan` takes the same `-c`, `-i`, `-o` and `--to` options as `convert`, so it can also produce a
PDF or MusicXML directly.

**Check the result:** recognition always makes some mistakes, especially with photos. In
testing, homr read a clean page correctly except for one dotted note. So `mpp scan` also saves
what it recognised as **MusicXML** next to the MIDI file. To fix mistakes:
1. Open the MusicXML in [MuseScore](https://musescore.org) (free) and correct it.
2. Convert it again:
   ```sh
   mpp convert "Moon River - Flute (recognised).musicxml" -i flute
   ```

**Tips for photos:**
- Take them flat and straight, in good light.
- Use one page per photo.
- Fill the frame with the music.

**One sheet and instrument per file:** to combine instruments, scan each part with its
instrument, then put the `.mid` files on separate tracks in GarageBand or another editor. A piano
part with two staves stays in one file.

## Converting: MIDI, MusicXML and PDF

`mpp convert` turns one file into another. The extension of `-o` decides what's written:
`.mid`, `.musicxml`, `.mxl` (compressed MusicXML), `.pdf` or `.wav` (audio, from the built-in
synth). Without `-o`, use `--to pdf` (and so on) and the file is saved next to the input.

```sh
mpp convert song.mid -c 1,3,5 -i piano -o "song (piano).mid"   # remix and save
mpp convert score.musicxml                                     # MusicXML → MIDI
mpp convert score.mxl -i "french horn" -t 72 --play            # ...on horn, then play it
mpp convert page1.musicxml page2.musicxml -i violin            # pages joined in order
mpp convert song.mid --to musicxml --sheet-time-sig 3/4        # MIDI → sheet music
mpp convert song.mid --to pdf                                  # MIDI → PDF (needs MuseScore)
mpp convert score.musicxml --to pdf                            # print a MusicXML score
mpp convert song.mid --lofi -o "song (lo-fi).wav"              # an audio file to share
```

**WAV files** are rendered by the built-in synth (see [No keyboard](#no-keyboard-the-built-in-synth))
with `--soundfont` or the default SoundFont, as 44.1 kHz 16-bit stereo. Each is set so its
loudest moment is at -1 dB, and the notes ring out at the end. `--pianist`, `--live`,
`--relax`, `--lofi` and `--normalize` apply, as they do to `.mid`. A 3-minute song takes about
a second.

**MusicXML → MIDI handles:**
- Parts, chords, multiple voices and ties.
- Tuplets, grace notes and pickup bars.
- Repeats with 1st and 2nd endings (`--no-repeats` plays each bar once).
- Transposing instruments, such as a B♭ clarinet, which sound at concert pitch.
- Tempo marks and dynamics (_p_, _mf_, _ff_…).
- Time and key signatures.

### MIDI → sheet music

**The steps, in order:**
1. **Choose and change channels** with `-c` and `-i`, as for playing (for example
   `-c 2 -i viola` for channel 2's melody as a viola part). `--transpose` moves every note.
2. **Round note times to a grid:** 16th notes by default; `--grid 8` gives cleaner but coarser
   music.
3. **Measures and key:** the time signature and tempo from the file (`--sheet-time-sig 3/4` if
   it has none); the key from the file, or estimated from the notes.
4. **Decide the parts:**
   - **A piano piece** spread over several channels (often one per hand) becomes one "Piano"
     part on a grand staff: the higher channel on the treble staff as the right hand, the lower
     on the bass staff as the left hand. A note far outside its hand's staff (below F3 on the
     treble staff, above A4 on the bass staff) goes on the other one. When a hand moves into
     the other clef's range for a passage (two bars or more, judged by the middle note of each
     bar), its staff gets a clef change there, as printed piano music does: a left hand that
     climbs above middle C switches to treble clef rather than piling up ledger lines. A single
     bar or a stray note doesn't change the clef. The summary lists the changes.
   - **A piano part on one channel** (both hands together, as many files have it) is split
     between the hands on a grand staff when it uses both clefs. Each group of notes struck
     together is divided where it best fits two hands: each hand within reach (a ninth, five
     notes at most) and near where it was just playing, and a lone note goes to the nearer
     hand. A left hand playing chords just above middle C stays on the lower staff (in treble
     clef if it sits there), rather than being piled onto the right hand's staff as a fixed
     split at middle C would. It's a good guess, not a certainty: where the hands cross or
     overlap, a note can land on the other staff.
   - **Otherwise each channel is a part,** all in one score (one MusicXML file, one PDF).
     Separate sheets for each player can be made in MuseScore (its Parts feature).
5. **Apply each instrument's rules** (table below), where they're standard:
   - **One line:** an instrument that plays one note at a time gets the melody (the bass line
     for a bass instrument), even from a piano channel holding both hands: the top note of
     each chord; no note that starts while a higher melody note is still held (the other hand
     moving underneath); and no note that leaps a seventh or more below the melody and
     straight back (a bass note filling a gap while the melody rests). Each note ends where
     the next begins. The summary says how many notes were left out. This is a good guess,
     not a certainty: a melody that really does dip that far, or a low note right at the
     start, may need a person's eye.
   - **Range:** notes the instrument can't play are counted, and the summary suggests an octave
     move (`--transpose 12`) when that would fit every note. Nothing is moved automatically:
     which octave works is a musical choice.
   - **Written pitch:** transposing instruments are written at the pitch the player reads, with
     their own key signature (a B♭ clarinet reads two more sharps), and marked as transposing
     so notation apps play them at the right pitch.
   - **Staff and clef:** one staff, in the instrument's clef. Viola, cello, bassoon and
     trombone change clef for higher passages, as their parts do: viola alto → treble, cello
     bass → tenor → treble, bassoon and trombone bass → tenor. A bar suits a clef when all its
     notes sit within about two ledger lines of the staff (viola: alto up to D5, treble from
     D4); the clef changes where two bars or more in a row suit only the other one, and
     changes back when the part comes down.
   - **Name:** the part name players expect, such as "Clarinet in B♭" or "Horn in F".
6. **Lay out each staff:** notes that start together form a chord; notes are split at barlines
   and into written values, tied where needed; sharps, flats and naturals are printed where the
   key signature doesn't already give them, and last to the end of the bar. Very high piano,
   violin and flute passages (reaching G6 or above, every note above the staff) go under an
   "8va" line (play an octave higher) instead of a stack of ledger lines; piano passages at the
   very bottom (D1 and below) get "8vb". One line covers the whole passage; a single bar that
   only touches G6 keeps its ledger lines.
7. **Dynamics** (_p_, _mf_, _f_…) come from how loudly the notes are played, written sparingly:
   a mark at the start and wherever the level changes and stays changed for at least two bars;
   a gradual build or fade becomes a hairpin. A part where every note has the same loudness gets
   none: that's an editor's default, not an instruction.
8. **Pedal** (piano parts): "con Ped." once at the start if the file pedals throughout (at least
   once every two bars on average), as printed piano music usually does; otherwise each press
   ("Ped."), change and release ("*").
9. **Title:** from the file, else its file name.

**Instrument rules** (standard orchestration practice; ranges are practical sounding ranges):

| Instrument (General MIDI) | Part name | Clef | Written | Range (sounding) | Chords |
|---|---|---|---|---|---|
| Violin | Violin | treble | as it sounds | G3–G7 | top note |
| Viola | Viola | alto (treble for high passages) | as it sounds | C3–E6 | top note |
| Cello | Cello | bass (tenor, then treble, for high passages) | as it sounds | C2–A5 | top note |
| Contrabass | Contrabass | bass | an octave higher | E1–G4 | bottom note |
| Acoustic Bass, Electric Basses | Acoustic Bass / Bass Guitar | bass | an octave higher | E1–G4 | bottom note |
| Nylon/Steel Guitar, Electric Guitars | Guitar / Electric Guitar | treble with an 8 below | an octave higher | E2–E6 | kept |
| Flute | Flute | treble | as it sounds | C4–C7 | top note |
| Piccolo | Piccolo | treble | an octave lower | D5–C8 | top note |
| Oboe | Oboe | treble | as it sounds | B♭3–A6 | top note |
| English Horn | English Horn | treble | a 5th higher | E3–C6 | top note |
| Clarinet | Clarinet in B♭ | treble | a major 2nd higher | D3–B♭6 | top note |
| Bassoon | Bassoon | bass (tenor for high passages) | as it sounds | B♭1–E5 | top note |
| Soprano Sax | Soprano Saxophone | treble | a major 2nd higher | A♭3–E6 | top note |
| Alto Sax | Alto Saxophone | treble | a major 6th higher | D♭3–A♭5 | top note |
| Tenor Sax | Tenor Saxophone | treble | an octave and a major 2nd higher | A♭2–E5 | top note |
| Baritone Sax | Baritone Saxophone | treble | an octave and a major 6th higher | D♭2–A♭4 | bottom note |
| Trumpet, Muted Trumpet | Trumpet in B♭ | treble | a major 2nd higher | E3–B♭5 | top note |
| French Horn | Horn in F | treble | a 5th higher | B1–F5 | top note |
| Trombone | Trombone | bass (tenor for high passages) | as it sounds | E2–F5 | top note |
| Tuba | Tuba | bass | as it sounds | D1–F4 | bottom note |
| Timpani | Timpani | bass | as it sounds | C2–C4 | kept |
| Glockenspiel | Glockenspiel | treble | two octaves lower | G5–C8 | kept |
| Xylophone | Xylophone | treble | an octave lower | F4–C8 | kept |
| Vibraphone | Vibraphone | treble | as it sounds | F3–F6 | kept |
| Marimba | Marimba | two staves | as it sounds | A2–C7 | kept |
| Celesta | Celesta | two staves | an octave lower | C4–C8 | kept |

Trumpets are written for B♭ trumpet, the most common; orchestral players often use C trumpet
(at concert pitch). The range check uses the common four-string bass for bass guitar.

**Not covered: written at sounding pitch, chords as played, treble or bass clef (or two staves
when the part uses both):**
- **Pianos and other keyboards** (electric pianos, harpsichord, clavinet, organs, accordion):
  keyboard notation already, and piano pieces get the grand staff above.
- **Sections and choirs** (String Ensembles, Tremolo and Pizzicato Strings, Brass Section,
  Choir Aahs, Voice Oohs, Synth Voice, Orchestra Hit): these stand for several players, so
  there's no single instrument to write for; the parts need dividing among players by hand.
- **Synthesizers and sound effects** (synth leads, pads, effects, synth bass and brass,
  Seashore, Helicopter…): no standard notation.
- **Instruments whose notation varies**: Recorder (soprano and alto recorders are written
  differently), Banjo, Tubular Bells, Harmonica and the other folk instruments (Sitar, Koto,
  Shamisen, Kalimba, Bagpipe, Fiddle, Shanai, Pan Flute, Shakuhachi, Whistle, Ocarina, Blown
  Bottle), Music Box, Dulcimer, Guitar Harmonics.
- **Harp**: written on two staves when the part uses both clefs, but without a range check or
  pedal settings.
- **Drums** (channel 10) aren't transcribed.

**Not written:** slurs and staccato. In a MIDI file, how long a note sounds depends as much on
the player's habits as on intent, so these would be guesses, and would land almost everywhere.
The written note values already read as connected playing.

**Performance modes don't apply:** `--pianist`, `--live`, `--relax`, `--lofi` and `--normalize`
shape how music is *played*, so they only apply to MIDI output. Sheet music is the instructions;
the player does the interpreting.

**Limitations:** each staff is written as one voice. Notes that start together become chords,
and a long note held under a moving melody is shortened. Short gaps between notes are written as
longer notes rather than tiny rests. Recordings made with `mpp record` line up well, because
their timing comes from the keyboard's clock; freely played music is harder to transcribe
(`--grid 8` helps). Octave lines are used only for piano, violin and flute; other parts write
high or low notes with ledger lines or a clef change.

**Tidying up:** treat the result as a draft. MuseScore (free) is the usual tool for tidying it.

### PDF

PDFs are engraved by [MuseScore](https://musescore.org) (free, for macOS, Windows and Linux),
which `mpp` runs in the background.
- **From MusicXML:** the score is engraved as it is.
- **From MIDI:** the file is transcribed first, as described above.
- **Unusual install locations:** set `MPP_MUSESCORE` to the program's path.

## More commands

```sh
mpp info song.mid      # tracks, tempo, time signature, channels, length, and an assessment of how it was written
mpp rules              # the performance rules for --rules
mpp config             # the config file's location and settings
mpp instruments        # General MIDI instruments for --instrument
mpp note C4 -i violin  # hear a voice
mpp soundfont          # SoundFonts for the built-in synth
mpp ports              # MIDI ports, and which is used (`mpp ports set` chooses)
mpp updates            # look for a newer release
mpp monitor            # see what the keyboard sends (and its voices' -i values)
mpp --help             # everything; `mpp <command> --help` for details
```

## The app

`mpp-app` is a window onto the same engine as `mpp`: it plays the same way, uses the same
config file and SoundFonts, and every choice it offers is a choice the command line offers.
It runs on macOS, Windows and Linux (built with [Tauri](https://tauri.app)).

```sh
cargo install --path crates/mpp-gui   # installs `mpp-app`
mpp-app
```

- **Playlist:** drag files, folders or playlists onto the window, or use **Add files…** or
  **Add folder…** (a folder brings every song in it and its subfolders). Click a song to play
  it, drag it by its handle (⋮⋮) to reorder, and × removes it. **Open playlist…** and **Save…** read and write
  `.m3u` playlists. **Shuffle** reorders the list once; **Random play** leaves the list alone and
  picks each next song at random, each once. The list scrolls to keep the song playing in view.
- **The title:** click the song's title at the top to change it. ✓ (or Enter) saves it into
  the song's file, where other players see it too: a MIDI file's title (its first track's
  name), or a MusicXML score's work title. ↺ (or Escape) puts it back. Compressed MusicXML
  (`.mxl`) and `.rmi` files can't be retitled.
- **A song's menu:** right-click a song for **Rename…** (renames its file; type the new name
  in the list, Enter to keep it, Escape to cancel), **Duplicate in playlist**, **Duplicate on
  disk** (a copy of the file beside it, "Song copy.mid", added after it), **Remove from
  playlist** and **Move to Trash…** (Recycle Bin on Windows; asks first). A song that's playing
  carries on through a rename, and plays to its end when it's removed or moved to the Trash.
- **Modes:** As written, Pianist or Live, with no arrangement, Relax or Lo-fi. They switch
  mid-song, from the same beat. Live plays a piece for piano alone as one pianist. When it
  does, Pianist is outlined and a note says so, and the Performance panel shows Pianist's
  rules. Live stays chosen for the next song with other instruments.
- **Even loudness:** brings every song to the same loudness (as `--normalize` does), so a
  playlist doesn't jump between quiet and loud songs.
- **Instant start:** starts each song at its first real note, without silence, a count-in or a
  metronome before it (as `--skip-intro` does). Drum intros stay.
- **Performance…:** the strength of Pianist and Live (gentle, normal, strong), the take
  (**Another take** plays the same music a little differently), Relax and Lo-fi's choices
  (softening repeating background figures, how many instruments play at once, keeping the
  song's octave), and each performance rule on or off (as `--pianist=strong --take 2 --rules
  -pedal` does). Changes play from the same beat. Your config file's `[defaults] rules` apply
  first. A rule kept off by one that replaces it is greyed out, with a note saying which.
- **Plays to:** (in the side panel, with Records from and About; **›** folds the panel to a
  strip showing the output's name, **‹** or a click on the strip opens it again, and the app
  remembers which) every MIDI output, plus the built-in synth. A keyboard switched on appears
  within a second, and clicking another output carries on from the same place. The keyboard
  you're playing to is reconnected by itself when it's switched back on or plugged back in,
  and when the computer wakes from sleep.
- **Media keys and Now Playing:** the play/pause, next and previous keys work while the app
  plays, even when its window isn't in front: a Mac's keyboard, keyboards and macro pads that
  send media keys, headphone buttons. Play/pause with nothing playing starts the list, as the
  window's play button does. The song shows as playing where the system shows it: on macOS,
  Now Playing in Control Center (and in the menu bar, if **System Settings → Control Center →
  Now Playing** is set to show there), with play/pause, next, previous and the time; on
  Windows, the media overlay; on Linux, the desktop's media controls (MPRIS). If another app
  (Music, a browser) played more recently, the keys go to it until this one plays again.
- **Channels:** each channel's instrument, shown with its number ("Flute (74)", "piano
  (0/112/1)"), changeable while it plays:
  - **Choosing:** click the box for every General MIDI instrument by family, with your
    config's `[voices]` first. Type to narrow the list; ↑ ↓ and Enter, or a click, choose.
  - **Typing:** anything else works too, then Enter: a name, a number (`41`, `41 Violin`,
    `Violin (41)`) or a keyboard's voice in any notation (`0/112/1`, `0-112-1`, `0:112:1`,
    `0 112 1`, `bank 0/112 program 1`).
  - **Taking effect:** from the next note. ↺ goes back to the song's own instrument and mix.

  **The mix:** each channel's **Level**, **Pan**, **Reverb** and **Chorus**, in any mode, also
  changeable while it plays:
  - **Values:** 0–127. Pan can also be typed as `L30`, `C` or `R45` (how far to that side).
  - **Grey numbers:** what plays when nothing sets that value.
  - **A level** scales the song's own volume changes, so a part that fades still fades.
  - **Pan, reverb and chorus** replace the song's own.
  - **Plays:** untick it to leave a channel out of the song. It stays listed (to tick again)
    but disappears from the pictures, and a saved file leaves it out. Unlike the rest of the
    mix, muting in a mode doesn't keep the performance: the mode carries on without it.
  - **Song's own mix** puts every channel back, muted ones included.

  **Changing the mix in Pianist, Live, Relax or Lo-fi** keeps the song exactly as that mode is
  playing it:
  - **Kept as written:** the performance carries on as written, with your mix on top. The take
    can't change under you, and a note says which performance is kept.
  - **Choosing a mode:** plays the file in that mode again, from scratch.
  - **The next song:** goes back to the mode you were in.

  The mix belongs to its song; the next song starts with its own.

  **Save as MIDI…** writes the song as it plays now (mode or kept performance, instruments and
  mix), as standard General MIDI (like `mpp convert`), never over the original.
- **Sheet music…** (on the Channels tab) writes the song as sheet music, from the file as
  written (modes don't apply to sheet music):
  - **Channels:** tick the ones to write.
  - **Instrument:** for each, write it for its own instrument or another. That instrument's
    rules apply (see [MIDI → sheet music](#midi--sheet-music)): a melody from a piano channel
    written for clarinet becomes one line for clarinet in B♭, in its key.
  - **Options:** transpose, the shortest note, and a time signature for files without one.
  - **Saving:** as MusicXML, or as PDF if MuseScore is installed. The summary lists anything
    to check, such as notes outside the instrument's range.
- **Sheet music → MIDI…** (or drop a PDF or photos on the window) turns sheet music into a MIDI
  file next to it and adds it to the playlist:
  - **MusicXML** is read directly.
  - **A PDF or photos** go through a recognition engine, as `mpp scan` does. The window lists
    which engines are installed, with how to install one if none is. What was recognised is
    saved as MusicXML too, to correct in MuseScore.
  - **Instrument:** optionally, every part goes on one instrument.
- **Pictures:** **Piano** shows the notes falling onto the keys they play, coloured by channel;
  **Orchestra** seats each channel where its pan and reverb put it, seen from the hall (pan
  across, more reverb further back), and lights it as it plays. The standard stage's places
  (see the `stage` rule) are marked faintly. Click a player to change its instrument; drag it
  to move it: its pan and reverb follow, and its level drops a little further back (6 dB from
  front to back). A song that pans nothing has everyone in the middle; **Levels** shows how loud each part of the range
  is, drums included. They follow what's playing, so a change of mode or instrument shows at
  once. The tab you choose stays chosen, through new songs and modes and the next time the app
  opens; nothing switches it by itself. They're drawn from the notes as sent. With the
  built-in synth, **Levels** measures the sound itself; with a keyboard (whose sound the
  computer never hears) it's estimated from the notes. It says which.
- **About:** the version, **Check for updates**, and **Check when the app starts** (saved in
  the settings file as `[updates] check_on_startup`). A newer version shows a notice with a
  button that opens its download page. Only the update address is asked, for its latest
  version: this project's latest published release on GitHub, or `[updates] url` in the
  settings file.
- **Installers** for macOS, Windows and Linux are built by the Release workflow, signed when the
  keys are set up; see [docs/RELEASING.md](RELEASING.md).

The window is plain HTML and JavaScript in `crates/mpp-gui/ui/`, with no build step;
`crates/mpp-gui/src/main.rs` passes clicks to the engine and its events back.
