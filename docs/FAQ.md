# Questions and answers

Answers to questions that came up while building and using MIDI Player Piano, grouped by
topic. The [user guide](GUIDE.md) explains how to use each feature; this page explains *why*
things work the way they do. [What "Changes made" means](CHANGES-MADE.md) gives the exact
numbers behind each line of a song's list of changes.

- [MIDI basics](#midi-basics)
- [Recording the keyboard](#recording-the-keyboard)
- [Instruments, voices and banks](#instruments-voices-and-banks)
- [The config file](#the-config-file)
- [Channels](#channels)
- [Performance modes (`--pianist`, `--live`)](#performance-modes---pianist---live)
- [Relax, lo-fi and loudness](#relax-lo-fi-and-loudness)
- [Sheet music](#sheet-music)
- [Troubleshooting](#troubleshooting)
- [Not done yet](#not-done-yet)

## MIDI basics

### What is a MIDI "port"?

A named endpoint on the operating system's MIDI service, a bit like a printer or an audio
output, not a number as in networking.
- **Output port:** anything that accepts MIDI messages: a keyboard connected over USB, a
  synthesizer program, or a "virtual cable" that passes messages on to another app.
- **Input port:** anything that sends them.
- **Choosing one:** `mpp ports` lists them; `--port` picks one by part of its name.

MIDI itself is only instructions ("press middle C at loudness 80"); something on the other end
must turn them into sound.

### Can I play without a keyboard or other MIDI device?

Yes, with the built-in synth, on macOS, Windows and Linux. Install a SoundFont once with
`mpp soundfont install`. After that, `mpp` plays through the computer's speakers whenever no
MIDI device is connected, or when you ask with `--port synth`. See
[No keyboard: the built-in synth](GUIDE.md#no-keyboard-the-built-in-synth).

Other synthesizers that appear as MIDI ports work too:
- **Windows:** the **Microsoft GS Wavetable Synth** port (`--port "Microsoft GS"`).
- **Linux:** FluidSynth or TiMidity++, which add a port such as "FLUID Synth".
- **macOS:** the **IAC Driver** into GarageBand (`--port IAC`), though GarageBand plays one
  instrument for everything.

### Why is the synth quieter or brighter than my keyboard?

A SoundFont's instruments were recorded and balanced by its maker, not Yamaha, so some will
sound louder, softer, brighter or darker than the keyboard's. Lo-fi's and relax's darker tone is
applied to the whole mix, because the synth can't change one instrument's brightness. A
different SoundFont (`mpp soundfont install <file or https://….sf2>`, then `mpp soundfont set`)
changes the whole sound.

### Can I save what I hear as an audio file?

Yes: `mpp convert song.mid --lofi -o song.wav` (or `--live`, `--relax`, `-i violin` and so on)
renders it with the built-in synth. The result is a WAV file with its loudest moment at -1 dB.
It's rendered faster than real time (a 3-minute song takes about a second), and each note is
placed at its exact sample.

### Why is there an empty first track in GarageBand?

Most MIDI files keep the title, tempo and time signature in a first track of their own, and
the notes in the tracks after it. `mpp` does the same so its files look like everyone else's.
GarageBand shows that first track as an empty one.

### What do the notes C4, F#3 and so on mean?

`mpp` uses scientific pitch: **C4 is middle C** (MIDI note 60). Sharps and flats are written
`F#3` and `Bb5`, and MIDI note numbers 0–127 work too. Yamaha keyboards and manuals call
middle C "C3", an octave lower in name only.

## Recording the keyboard

### Does recording capture tempo and bars?

Yes, when the keyboard sends **MIDI clock**, 24 ticks per beat, during playback. The DGX-205
does: a 2½-minute User song produced 7,588 clock ticks.
- **Tempo:** comes from the spacing of the ticks.
- **Bars and beats:** Start (`FA`) marks bar 1, beat 1, and the notes are placed on the beat
  grid, so bars line up in GarageBand and other editors.
- **Time signature:** MIDI doesn't send it. Set it with `--time-sig 3/4` (the default is 4/4).

### Why did my recording play on the wrong instrument?

The keyboard sends a song's instrument settings when the song is **selected**, not when it
starts. If the song was selected before `mpp record` started, those settings were never seen.
The file now always names an instrument (Acoustic Grand Piano if none arrived), so apps don't
pick their own; GarageBand had chosen a guitar. Start `mpp record` first, then select the song.

### Why can't built-in or downloaded songs be recorded?

On a Yamaha keyboard, only **User songs** (recorded on the keyboard) send their notes over MIDI.
Built-in songs and songs loaded into flash memory send only Start, Stop and effect settings.

### What does `--from-log` do? Is it transcription?

No. `--raw-log` saves every byte the keyboard sends, and `--from-log` rebuilds the MIDI
recording from that log, for example after an update to `mpp`. Transcription (turning MIDI into
sheet music) is a separate feature: `-o song.musicxml` or `mpp convert … --to musicxml`.

## Instruments, voices and banks

### Is `mpp instruments` my keyboard's list?

No, it's the **General MIDI** list: the standard 128 instruments that every MIDI device
understands, by the same numbers.
- **Your keyboard's display** numbers its voices in its own menu order. On a DGX-205,
  Church Organ is voice 23 on the display.
- **Over MIDI**, the General MIDI number counts: program 20 is Church Organ on every keyboard.

### Can I use my keyboard's own voices, beyond the standard 128?

Yes. They're chosen by **bank** and program, written `MSB/LSB/program`, for example
`-i 0/112/1`. Bank select is part of the MIDI standard, but which voice is where depends on the
keyboard. A file using bank voices sounds right on that keyboard (and usually its siblings);
other devices play something else.

### How do I find a voice's numbers without the manual?

- **Ask the keyboard:** run `mpp monitor` and choose the voice on the keyboard's panel. A
  `VOICE` line shows the `-i` value to use.
- **Try voices by ear:** `mpp note C4 -i 64/0/1-128` plays each program in a bank in turn and
  prints its `-i` value.
- **Reading `monitor` output:** the hex on the right is the raw message (`90 3C 5A` is
  "note on, middle C, velocity 90"). It isn't an `-i` value.

### Why did choosing one voice show two VOICE lines in `monitor`?

Choosing a panel voice also sets a **companion voice** on another channel, the one layered on
top in Dual mode, often strings with a piano. On the DGX-205, Grand Piano is channel 1's
`0/112/1`; channel 2's `0/112/50` is its Dual strings. `monitor` now marks the companion.

### Why does `-i 1` (Acoustic Grand Piano) sound brighter than my keyboard's Grand Piano?

They're different sounds. The panel's Grand Piano is Yamaha's own sample, in bank 0/112
(`-i 0/112/1`). General MIDI program 1 is the keyboard's simpler built-in General MIDI piano.
To use your keyboard's grand piano whenever a song asks for General MIDI piano, see
[the config file](#the-config-file).

## The config file

### Do I still need `-i 0/112/1` once I have a config file?

Not if the file has a `[substitute]` line for it. Nothing is set up automatically: `mpp config --init`
creates a starter file with everything commented out.

### `[voices]` and `[substitute]` both say `0/112/1`; aren't they the same?

No. They're triggered differently:

| | `[voices]` (`piano = "0/112/1"`) | `[substitute]` (`1 = "0/112/1"`) |
|---|---|---|
| Triggered by | Typing the name: `-i piano` | **Anything** asking for that voice: a song's own parts, channels that never choose an instrument, `-i 1`, `--pianist`'s piano |
| Applies when | Playing **and** saving | Only when playing to the keyboard; saved files stay standard |

`[voices]` decides what your *words* mean; `[substitute]` decides what the *keyboard plays*.

### A song still played a different piano despite `1 = "0/112/1"`. Why?

The song asked for a specific **bank voice**, not the standard piano; `tifap.mid`, for example,
chooses `0/1/1`. In Yamaha's XG voice set, bank LSB 1 usually holds a variation of the same
instrument. A plain `1 = …` line only replaces the standard General MIDI piano, so add a line
for the bank voice:

```toml
"0/1/1" = "0/112/1"
```

### A song plays silently, but works with `--pianist`

The file probably asks for a bank voice the keyboard doesn't have. `mpp info` shows it, e.g.
`bank voice 1/0/1`. On Yamaha keyboards, an unknown variation within bank MSB 0 falls back to
the plain voice with the same program number. Bank MSB 1 isn't a voice category at all, so the
part stays silent (the file was likely made for another brand's sound module). `--pianist`
works because it replaces every part's instrument, bank included. The fix is a substitution:

```toml
"1/0/1" = "0/112/1"
```

### My substitution works, but a piano still sounds slightly out of tune or honky-tonk

Look for a **chorus** in the file: `mpp info` shows each channel's effects and warns about it.
A chorus mixes in a slightly detuned, wavering copy of the sound.

**Example:** `tifap.mid` sets chorus to 0 in two tracks and to 64 in a third at the same
moment. Messages at the same moment apply in track order, so 64 wins.

**Fixes:**
- `--pianist` and `--live` remove chorus and similar effects from acoustic instruments.
- `--effects chorus=0` removes it from any song.
- `chorus = 0` under `[effects]` in the config removes it whenever you play to the keyboard.

### When are Yamaha's "Sweet!" voices the right choice?

For a lone melody: a flute theme, a sax solo in a ballad, a trumpet line over the band. The
samples have natural vibrato and breath built in. In harmony or a section, each note wavers on
its own and together they sound out of tune, and short stabs give the vibrato no time to come
in. That's what `[solo]` decides for you: see the user guide's config section. On the test songs,
it picks the flute in *Celes' Theme* and the trumpet in the *FF6 Opening Theme*, and correctly
leaves the two *Tubthumping* trumpets (which always play together) and the *Opening Theme*'s
two flutes (which double each other) on the ordinary voices.

### Why does a Sweet! voice have a harsh attack on every note, and what do slurs do?

The samples start with the player's attack: on the flute, the breath of the tongue starting the
note. A player tongues the first note after a rest and slurs the notes after it, but the
DGX-205 has no mono or legato mode (its MIDI chart lists only poly mode), so every note-on
restarts the sample, attack included. Holding each note into the next doesn't help.

Three ways to imitate a slur were tried on *Celes' Theme* by ear: striking the joined notes
softer, a slower attack time (CC 73), and portamento control (CC 84). Softer won: the attack
only on the first note, and the line sounded natural. With portamento control the attack came
and went unpredictably. So on `[solo]` parts, notes joined to the one before are struck at 64%
of their loudness.

### Why do the drums stand out in orchestral pieces, and what does `--live` do about it?

A drum part in a MIDI file plays the keyboard's drum kit, recorded close-up as for a band, at
the same loudness as the rest. In an orchestra, the percussion sits at the back of the stage:
you hear less of it directly and more of the hall, and the snare is mostly a colour, rarely
played full out. The bass drum's low thump carries across a hall far better than the snare's
crack.

So in an orchestral piece, `--live` softens the snare to 75% and gives the drums reverb 80
(the orchestra gets 64), leaving cymbals and bass drum as written (`percussion-back`). Tried by
ear on *Terra* in four versions: snare softer, more reverb, both, and as written. Both together
sounded most like an orchestra, but the cymbals were better left at full strength.

This only happens when the file hasn't balanced its percussion itself. The original *Terra*
file chooses the orchestral kit and builds the drums' volume from 32 to 127 over the song, a
march's crescendo; softening that again made the snare too quiet. So a file that chooses the
orchestral kit or changes the drums' volume or expression keeps its percussion as written,
as `mpp` already does with a file's own reverb, pan and pedalling.

Also tried and dropped: the keyboard's orchestral kit (General MIDI 2's Orchestra Kit, the
DGX-205's Symphony Kit) lost the bass drum's thump and didn't sound right; shaping snare rolls
to build into their accent made no audible difference.

### If I convert a piano melody with `-i viola`, is the result a real viola part?

Yes: `mpp convert song.mid -c 2 -i viola --to pdf` writes what a violist expects: one staff in
alto clef (changing to treble clef for high passages, as viola parts do), named "Viola", one
note at a time, with a warning for notes below the viola's lowest C. The line is the melody:
even when the piano's two hands share one channel, the left hand's notes under a held melody
note, and bass notes filling the melody's rests, are left out. It's a good guess rather than a
certainty, so it's worth a player's look; the summary says how many notes were left out. The same goes for the
other instruments in the user guide's table, including transposing ones: a B♭ clarinet or trumpet
part is written a whole step higher than it sounds, in its own key, as those players read.
Instruments without standard notation rules (sections, choirs, synths, some folk instruments)
are written at sounding pitch as before; the user guide lists them.

### Why doesn't `--pianist` or `--live` apply to sheet music?

Sheet music is the instructions; `--pianist` and `--live` imitate how a player interprets
them. Written into notation, a performance becomes notes 18 ms early, rolled chords as
separate offset notes, and odd lengths from the legato: messier to read, not more expressive.
What notation can say, the transcription writes from the file itself: dynamics from how
loudly the notes are played, and pedal marks from the sustain pedal (see the user guide's "MIDI →
sheet music"). Slurs and staccato aren't written: in a MIDI file, how long a note sounds
depends as much on the player's habits as on intent.

### Can `mpp` tell whether a file's loudness was meant, or just left at the default?

Mostly. A part where every note has exactly the same loudness has no dynamics entered: a player
never strikes every note the same, and notation programs change the loudness at every dynamic
marking. Of 49 test songs, most have such parts, at the usual editor defaults: 100, 110, 127,
80 or 64. `mpp info` reports a whole file like this as "typed in", and `--pianist` and `--live`
then lower its average to 84 and vary it. What can't be known is whether the *balance between*
parts was meant (a melody at 110 over an accompaniment at 80), so each part's relative level is
kept.

### Would Yamaha's Mega Voices or Super Articulation voices work with `[solo]`?

- **Super Articulation (S.Art and S.Art2, on Tyros, Genos and higher PSR-S models):** these
  add articulation from *how* notes are played: slides and smooth transitions where notes join
  legato, different attacks at different loudness. They are meant for solo melodies, so they
  belong in `[solo]` like the Sweet! voices. A MIDI file triggers the automatic part of this
  through its legato and loudness, which `--live` shapes. The articulations a player adds with
  the keyboard's articulation buttons aren't in an ordinary MIDI file, so those don't happen.
- **Mega Voices (on the same models):** not a drop-in. A Mega Voice packs several sounds into
  one voice and switches between them by loudness: for a guitar, for example, the softer
  range plays open notes, a louder range muted notes, and the loudest range fret and body
  noises. They are made for the keyboard's accompaniment styles, which are written for those
  ranges. An ordinary song's guitar part, with loudness varying freely, would jump between
  articulations and noises at random. Making that work would mean writing each note's
  loudness for the intended articulation, which is closer to rearranging the part than to
  choosing a voice, so `mpp` doesn't offer it. Don't put Mega Voices in `[substitute]` or
  `[solo]`.

The exact loudness ranges and which voices have which features vary by model; the model's
data list gives them.

### Does the config file apply to the built-in synth?

Partly. `[voices]`, `[defaults]` and `[soundfont]` apply. `[substitute]`, `[solo]` and
`[effects]` don't: voice numbers like `0/112/1` are the keyboard's own, and a SoundFont has its
own banks. The synth plays standard General MIDI. A keyboard voice asked for directly (`-i
0/112/1`) plays the General MIDI instrument with the same program number, here the piano.
Separate sections for each device may come later.

## Channels

### Why didn't `-i piano` change the drums?

**Channel 10 is always drums** in General MIDI, whatever instrument it's given, so `-i` never
changes it.
- **Piano only, no drums:** use `-c 1-9,11-16 -i piano`.
- **A drum kit:** a bank voice such as `-i 127/0/1` on channel 10 on its own is allowed.

### Why did a song play a piano on channel 10?

Some files send channel 10 a bank select of 0 along with their drum kit (`axelfthm.mid` does,
from each of its three drum tracks). General MIDI and GS ignore a bank select there, but Yamaha
XG keyboards don't: bank 0 with program 0 turns channel 10 into a piano. `mpp` now removes bank
selects on channel 10 other than the drum banks (120, 126 and 127), when playing and when
saving, so the drums stay drums. A drum kit you choose, such as `127/0/1`, is kept.

### How do `-c` and `-i` pair up?

Each comma-separated item in `-c` is a group: a single channel, or a range such as `4-9`.
- **Pairing:** instruments pair with groups in order, and the last instrument repeats.
- **Example:** `-c 1-3,4-9,11-16 -i violin,viola,cello` plays 1–3 on violin, 4–9 on viola and
  11–16 on cello.
- **Errors:** more instruments than groups, or several instruments without `-c`.

Putting many channels on three instruments gives a string *ensemble*; a true quartet needs one
line per instrument.

### Why is saving under `convert` rather than `play`?

`play` only plays; `convert` writes files. The options are the same, so once a combination sounds
right in `play`, run `convert` with the same options and `-o file.mid`.

## Performance modes (`--pianist`, `--live`)

### Does MIDI even support how hard and when keys are pressed?

Yes.
- **Loudness:** every note has a velocity (1–127).
- **Pedals:** there are messages for the sustain, soft and sostenuto pedals.
- **Timing:** precise to well under a millisecond.

Many downloaded files were typed in note by note, with every note at the same loudness, exactly
on the grid and no pedal, so they sound robotic. `mpp info` shows an assessment ("As written:
typed in…"). That line describes the file; it doesn't change anything.

### Does anything change when I play without `--pianist` or `--live`?

No. The file plays exactly as written. The "Changes made" list appears only when something was
applied.

### What's the difference between `--pianist` and `--live`?

- **`--pianist`:** one pianist plays everything on the piano. Every part moves to the piano,
  and the drums are left out.
- **`--live`:** live musicians.
  - **Piano solos** (at least 80% of the bars only pianos, on up to four channels) are played by
    one pianist, exactly as with `--pianist`.
  - **Everything else:** each part keeps its instrument and plays it the way that instrument is
    played: strings bow and swell, winds breathe, guitars strum, piano pedals, drums stay tight.
    A part that changes instrument partway through plays each passage as the instrument it has
    then.
- **Both flags:** this acts like `--live`.

### Were these performances tuned to particular songs?

No. No rule or number was adjusted to make particular songs sound better.
- **Where the rules come from:** the same kind as the
  [KTH rule system](https://www.speech.kth.se/music/performance/performance_intro.html), the
  best-known research system of this type.
- **Per instrument:** `--live` chooses rules by each channel's General MIDI instrument family.
- **Guarding against overfitting:** a test performs 80 varied generated songs in every style,
  rule set and strength, and every note must survive and every performance must be
  repeatable. Another test freezes the default output, so it can only change deliberately.

### How do our rules compare with KTH's?

| | KTH | Ours |
|---|---|---|
| Purpose | How a performer shapes timing, loudness and articulation when reading a **score** | Same, plus instrument technique written as MIDI controls |
| In both | Phrase arch, final ritard, duration contrast, high-loud, articulation, punctuation, melodic sync | `phrase-arch`, `final-ritard`/`runner-ritard`, `duration-contrast`, `contour`, `legato`, phrase finding, `lead-part` |
| KTH's, added as research rules | Melodic charge, harmonic charge, faster uphill, leap tone duration, leap articulation, repetition articulation | `melodic-charge`, `harmonic-charge`, `faster-uphill`, `leap-duration`, `leap-articulation`, `repetition-articulation` |
| Only ours | none | Pedalling, rolled chords, strumming, swells, vibrato, breaths, seating and reverb, instrument families |

**Why not use KTH's set directly:**
- **Input:** KTH reads scores, where the key, chords and phrase marks are written down; a MIDI
  file only has notes, so `mpp` guesses them.
- **Intonation:** KTH's intonation rules shift pitch, which a fixed-pitch keyboard can't do.
- **Instrument technique:** KTH doesn't cover pedalling, strumming or vibrato as MIDI
  controls.

### Are the "research" rules about transcription?

No. Every rule, default or research, models how musicians *play*. "Research" means a rule based
on a specific published study, off by default so the established sound doesn't change
unexpectedly. `skyline` and `weight` describe what a pianist's hands do, so they're on by
default with `--pianist`.

### Why did the backing notes sometimes sound as loud as the melody?

Two causes, both measured on *Highwind Takes to the Skies*:
- **Melody detection:** by default the melody is the top note among notes that *start
  together*. A left-hand note that starts alone was mistaken for melody. `skyline` treats the
  melody as the highest note *still sounding*, a standard way of finding melodies in music
  analysis.
- **The loudness ceiling:** the file is already loud, and 496 notes hit the maximum, where the
  hands sound equally loud. `weight` keeps headroom.

| Rules | Left-hand notes as loud as the melody above them |
|---|---|
| defaults before `skyline` and `weight` | 13% |
| `skyline,weight` | 8% |
| `research` | 4% |

### Would a pianist play the accompaniment quieter than the melody?

Yes. It's called **voicing** or balance, and it's one of the main things piano teachers work on:
- **Balance the hands:** the melody sits clearly above the accompaniment, perhaps *mf* over *p*.
- **Repeated figures:** an ostinato or broken-chord pattern is played lightly and evenly, in
  the background. Often only the first note of each figure gets a little weight, to keep the
  pulse.
- **The low register:** low notes carry more energy and ring longer at the same force, so
  they're played softer than you might expect, especially with the pedal down.
- **Touch and pedal:** a lighter, slightly detached touch for repeated bass notes, and careful
  pedalling so the low end doesn't boom.

**In `mpp`:** the research rules `hand-balance`, `ostinato` and `bass-weight` do the first
three. They're off by default, so try them with
`--rules hand-balance,ostinato,bass-weight`. On JENOVA, where the hands were only 3 steps apart
after `--pianist`, they widen the gap to 16.

### Does a pianist hitting hard move more slowly?

Partly, yes.
- **Big moves take time:** loud playing uses the whole arm, and big jumps take a moment.
  `weight` broadens loud passages slightly and delays loud chords after jumps of more than an
  octave, but only for keyboards, guitars and harps, since it's about a hand travelling.
- **The opposite in milliseconds:** a harder-struck note sounds slightly *sooner*, because the
  hammer moves faster (Goebl's research on
  ["melody lead"](https://iwk.mdw.ac.at/goebl/papers/Goebl_JASA2001_melodyLead.pdf)).
  That's the `touch-timing` rule.

### Why does `--rules -pedal` work even though it starts with a dash?

`--rules` accepts values that start with a dash. Before this was fixed, `-pedal` was mistaken
for a separate option.

### What exactly do "hall reverb" and "parts seated across the stereo field" do?

"Hall reverb" sets the reverb level (0–127) on each channel that doesn't set its own: 45 for
`--pianist`, 64 for `--live` (40 on the drums). "Seated" places each part from left to right by
its average pitch, high parts left and low parts right, like an orchestra seen from the hall.
The play info now shows the values, for example
`hall reverb (reverb 64 on channels 1–3; 40 on channel 10)` and
`left to right: Violin (channel 1) 14% left (pan 55); …`. Every other line is explained in
[What "Changes made" means](CHANGES-MADE.md).

### What does the strength (`gentle`, `strong`, 0–3) do?

It scales how large every effect is, in both modes; the mode decides which rules apply. The
user guide's [Strength](GUIDE.md#strength) section has the table of values. 0 flattens the
shaping but keeps pedal, reverb, seating and the held final chord; use `--rules -pedal` to switch
something off.

### What did the "Ahead on Our Way" file already have?

It varies loudness, sits off the grid and uses some pedal, so it sounds more alive. But it has no
melody voicing, no downbeat accents, no rolled chords and little legato. Its chord notes land on
exactly the same tick while its timing is loose. A person rarely does that, so it may have been
humanised in a sequencer. That's an inference.

## Relax, lo-fi and loudness

### How does `--normalize` work?

- **Measuring:** it estimates each song's loudness in decibels from the notes, volume and
  expression, using General MIDI's curves. Hearing works on that kind of scale.
- **Adjusting:** it sets each channel's volume to reach a common level, so a song's own soft and
  loud passages keep their shape.
- **On 19 songs:** they spread over 13 dB (−2 to +11 dB from the common level); afterwards,
  all were within 0.1 dB.
- **Limitation:** it can't know that one of the keyboard's voices is simply louder than
  another; measuring the actual audio will need the built-in synthesizer.

### Why do `--relax` and `--lofi` move music down an octave?

High music sounds bright; the same notes an octave or two lower sound warmer and calmer. Music
whose melody sits high moves down by whole octaves.
- **Bass lines** stay where they are.
- **Nothing goes below** the piano's lowest E.
- **`--keep-octave`** turns this off.

### Why does `--relax` sound muffled?

Relax lowers each channel's **brightness** (CC 74). On Yamaha XG keyboards that lowers a filter
that cuts high frequencies.
- **The change:** the first version used 40 (64 is neutral), which sounded muffled on every
  song. 52 was tried next; listening showed 58 is the lowest that doesn't sound muffled, so
  that's now the default.
- **Adjusting it:** `--relax-brightness off` keeps the keyboard's own tone, or try any value.
- **Other causes:** playing softly naturally darkens a piano's sound, and heavy reverb can
  make a player sound far away. `--relax-reverb 50` gives a smaller room.
- **Not the cause:** volume (CC 7) changes loudness, not tone.

Lo-fi keeps its darker tone on purpose; it suits the style.

### How does `--relax-wander` decide which parts speed up or slow down?

- **Finding sections:** the melody (the top line) is split into phrases at rests and long
  notes, and phrases are grouped into sections of 4–16 bars.
- **Related sections:** sections whose melodies spend similar time on the same notes count as
  the same material, such as a chorus and its repeats, and share one pace.
- **Choosing paces:** each new kind of material gets a pace within the range set by the
  strength. Neighbouring sections are kept noticeably different, and the tempo glides between
  them over a beat.
- **Repeatable:** the choice is seeded from the song itself, so the same song always wanders
  the same way.

### Why don't the fast passages slow down with their section?

Because pianists don't play them that way. Slowing a whole section, runs included, sounds like
slow motion; that was the first version. Real rubato takes its time in held notes, before a run
(a brief hesitation) and at phrase endings, while quick notes stay close to tempo or even push
ahead.

**Measured on JENOVA and Highwind at `--relax-wander 3`:**

| Notes inside runs slowed >2% | JENOVA | Highwind |
|---|---|---|
| First version | 39% | 37% |
| Now | 3% | 0.3% |

Held notes in slower sections keep their stretch. In busy textures, such as Highwind's
constantly moving left hand, there's less to stretch, so sections there mostly push forward and
settle back.

### Why is there no `--epic`?

It was discussed (an orchestral, film-score version) and left out for now; it may come later.

## Sheet music

### Who else does optical music recognition (OMR)?

- **Commercial:** PlayScore 2, SmartScore, ScanScore and PhotoScore.
- **Open source:** [Audiveris](https://github.com/Audiveris/audiveris) (printed scores and PDFs)
  and [homr](https://github.com/liebharc/homr) (phone photos).

`mpp` runs an installed engine rather than doing recognition itself. Recognition always makes
some mistakes, so the recognised MusicXML is saved for correction in MuseScore.

### homr fails with "No module named 'onnxruntime'"

Install it with `pipx install "homr[cpu]"`; onnxruntime is an optional extra. onnxruntime also
lags new Python releases: use Python 3.10–3.13.

### Can `mpp` make a PDF?

Yes, through MuseScore (free), from MusicXML or from MIDI (transcribed first). This hasn't been
tested end to end yet. Install MuseScore and try
`mpp convert examples/ode-to-joy.musicxml --to pdf`.

## Troubleshooting

### "MIDI support could not be initialized"

The operating system's MIDI service briefly refused a connection, usually just after a previous
`mpp` closed its own. `mpp` now retries for about 1.5 seconds before giving up.

### The same `--live` command gave slightly different results each time

Fixed. Ties, such as two identical trumpet parts both "leading", were broken in an order that
changed between runs. Ties now go to the lower channel, and every performance is repeatable.

## Not done yet

Ideas for later:
- **Built-in synthesizer:** per-device config sections.
- **Defaults:** possibly more for `--live`.
- **`--epic`.**
- **Song memory:** transferring songs to and from the keyboard's flash memory. Yamaha's
  Musicsoft Downloader is Windows-only and discontinued; its USB traffic would need capturing
  first.
