# What each line under "Changes made" means

`mpp play`, `mpp convert` and `mpp info` list what was changed in a song under **Changes
made:**. This page says exactly what each line does, with its numbers.

- [How to read the numbers](#how-to-read-the-numbers)
- [Performance (`--pianist`, `--live`)](#performance---pianist---live)
- [Arrangements (`--relax`, `--lofi`)](#arrangements---relax---lofi)
- [Effects and loudness](#effects-and-loudness)
- [Other lines in the song details](#other-lines-in-the-song-details)

## How to read the numbers

- **Loudness** is MIDI velocity, from 1 to 127. "+8" means 8 steps louder.
- **Times** are milliseconds, converted to the song's tempo at that moment.
- **Strength:** the values here are at normal strength (1.0, a plain `--pianist` or `--live`).
  `gentle` multiplies most of them by 0.6 and `strong` by 1.5. Values that strength doesn't
  scale are marked "always". See the user guide's [Strength](GUIDE.md#strength) table.
- **Rules:** the name in `code` is the rule that does it. Switch it off with
  `--rules -name`, scale it with `--rules name=0.5`, and list them all with `mpp rules`.
  Rules marked *research* are off unless switched on (except `skyline` and `weight`, which
  `--pianist` uses by default).
- **"Only if the file doesn't already":** a file's own settings are respected. For example,
  a channel that sets its own reverb keeps it.
- **Random variations** are triangular: small amounts are common, the stated maximum is rare.
  The same file and `--take` always give the same result.

## Performance (`--pianist`, `--live`)

### Players

| Line | Meaning |
|---|---|
| `Players: one pianist (the piece is for piano alone)` | `--live` found a piano solo (at least 80% of its bars only pianos, on up to four channels) and played it as `--pianist` would. |
| `Players: bowed strings, keyboard, …` | `--live`: the instrument families found. Each family plays with its own habits, below. |

### Dynamics

Every change below adds to or subtracts from a note's loudness. The line ends with the
resulting range, e.g. `(loudness now 66–108)`.

| Words in the line | Rule | Exactly what happens |
|---|---|---|
| *(always, files typed in at one loudness)* | — | If the file's loudness hardly varies (4 or fewer levels, or almost all the same), the average is first lowered to 84 if it's above that. |
| melody brought out | `voicing` | In each chord, the melody (top) note +8, the bass +2, the notes in between −6. |
| downbeats accented | `accents` | By position in the bar: first beat +6.4; third beat of 4/4 (or the middle of 6/8, 12/8) +3.2; other beats +1.6; eighth-note off-beats 0; sixteenths −2.4. Half as much for strings, winds and organ. Snare on beats 2 and 4: another +3.2 (backbeat). |
| phrases shaped | `contour` | Along the melody, +0.8 per semitone above the average of the surrounding nine notes, −0.8 per semitone below (at most ±6). A phrase's last note (followed by at least a beat of silence) −6, and the note before it −3. |
| snare softer (percussion at the back of the stage) | `percussion-back` (live) | In an orchestral piece (at least half the parts strings, harp, timpani, choir, brass or winds, and no electric guitars, electric basses, electric pianos, organs or synths), the snare sounds (snare, side stick: keys 37, 38, 40) are played at 75% of their loudness, and the drums get reverb 80 instead of 40, where the file sets none. Cymbals and bass drum are left as written. Skipped when the file balances its percussion itself: it chooses the orchestral drum kit (program 49 on channel 10), changes the drums' volume during the song, or uses expression on them. Chosen by ear on *Terra*. |
| no note softened below pianissimo | `soft-floor` | However the other rules add up, a note isn't made softer than pianissimo (33, the usual MIDI value for *pp*). Below 45 the softening eases off smoothly toward 33, so a softer note still stays softer than its neighbour. A note the file itself writes softer than 33 keeps its own loudness as the floor. Not scaled by strength. |
| every note varied | `variation` | Only for files typed in at one loudness: each note varies randomly up to ±5. |
| the leading part brought forward | `lead-part` (live) | In each bar with two or more parts, the part playing highest on average +5, the others −2. |
| accompaniment under held melody notes kept softer | `skyline` (*research*; on for `--pianist`) | A chord struck while a higher melody note is still held is accompaniment: all its notes −6, and its top note loses the melody's +8. The held melody note above it +6. |
| loud notes given headroom | `weight` (*research*; on for `--pianist`) | Loudness above 100 is compressed smoothly: 110 becomes about 108, 120 about 114, 127 about 117. |
| accompaniment kept under the melody | `hand-balance` (*research*) | Every note that isn't the melody −10. |
| repeated figures played lightly and evenly | `ostinato` (*research*) | A bar of accompaniment that repeats a neighbouring bar (at least 3 notes, 80% the same pitches and positions): each note moves halfway to the bar's average and −6; the bar's first note then +4. |
| low notes lightened | `bass-weight` (*research*) | Below C3: −0.4 per semitone lower, at most −8 (reached at E1 and below). |
| phrase arches | `phrase-arch` (*research*) | Phrases found from rests and long notes (2–8 bars): up to +6 in the middle, falling to 0 at the ends, and −4 in the last 15%. Also changes the tempo; see [Phrasing](#phrasing). |
| duration contrast | `duration-contrast` (*research*) | Notes shorter than half a beat −3; notes a beat or longer +2. |
| sections balanced | `balance` (*research*, live) | Drums −3, brass −4, woodwinds +3, guitars and harps +2. |
| melody notes far from the harmony emphasised | `melodic-charge` (*research*) | Melody notes far from the current chord's root on the circle of fifths: up to +6. The chord is guessed from the notes every half bar. |
| remote chords emphasised | `harmonic-charge` (*research*) | Every note on a chord far from the song's key: up to +6. Also broadens the tempo; see [Tempo](#tempo). |
| melody part found from its track name | `melody-detect` (*research*) | A channel whose track is named melody, lead, vocal, voice, solo, tune, sing or theme is the melody whenever it plays, instead of the highest note. |

### Timing

| Words in the line | Rule | Exactly what happens |
|---|---|---|
| small irregularities (pianist) / each player slightly free (live) | `jitter` | Only for files with at least 85% of notes exactly on the grid. Each chord moves randomly up to ±8 ms, each of its notes up to another ±2.5 ms. Drums up to ±3 ms. |
| melody slightly ahead of its chords | `melody-lead` | Piano parts: the other notes of a chord sound 18 ms after the melody note. |
| louder notes sound slightly sooner | `touch-timing` (*research*; replaces `melody-lead`) | Piano parts: each note sounds 1 ms earlier per step louder than its chord's average (at most 30 ms). |
| N wide chords rolled | `roll` | Piano chords of 4 or more notes, spanning an octave or more, held at least a beat: struck from the bottom up, 14 ms apart. |
| N chords strummed | `strum` (live) | Guitar and harp chords of 3 or more notes: 8 ms apart per string, low to high on the beat, high to low off it. |
| *(not listed)* | `section-spread` (live) | Each note of a string part varies randomly up to ±6 ms, other non-piano parts up to ±3 ms, as players in a section aren't exactly together. |
| *(a loud jump)* | `weight` | A loud chord (average above 100) after a jump of more than an octave, on piano, guitar or harp, arrives 15 ms late, as the hand travels. |
| legato | `legato` | A note that ends where the next note starts is held into it: piano 25 ms, strings 40 ms, winds, voices and organ 30 ms. Plucked and struck instruments are left alone. |
| winds breathe N times | `breaths` (live) | In winds, brass and voices, a note running into the first beat of every second bar ends 70 ms early, instead of being held over. |
| short notes shortened | `duration-contrast` (*research*) | Notes shorter than half a beat are made 15% shorter. |

### Articulation

`Articulation: N leaps and repeated notes shaped`, from the *research* rules:

| Rule | Exactly what happens |
|---|---|
| `leap-duration` | Before a leap of a fourth (5 semitones) or more, the melody note is 12% shorter if the leap goes up, 12% longer if it goes down. |
| `leap-articulation` | A 30 ms break before a leap of a fourth or more. |
| `repetition-articulation` | A 40 ms break between repeated notes of the same pitch. |

### Ending

| Line | Rule | Exactly what happens |
|---|---|---|
| `slows down over the last 2 bars` | `final-ritard` | From the start of the bar before the last note's bar, the tempo eases down, slowly at first, reaching 30% slower at the end. |
| `… like a runner stopping` | `runner-ritard` (*research*) | The same span, but along the curve of a runner coming to a stop (Friberg and Sundberg, curvature 3), ending at 70% of the tempo. |
| `holds the final chord` | `fermata` | The notes of the last chord last 50% longer (always). |
| `Ending: kept the file's own slow-down` | — | The file already slows down within its last four bars, so nothing is added. |

### Phrasing

| Line | Rule | Exactly what happens |
|---|---|---|
| `N four-bar phrases breathe at their ends` | `phrase-breath` | The last beat of every fourth bar is 5% slower. Skipped where the file changes tempo itself. |
| `N phrases found in the music, each shaped as an arch` | `phrase-arch` (*research*) | Within each phrase found (see Dynamics), the tempo pushes up to 4% faster into the middle and eases up to 8% slower over the last quarter. |

### Tempo

`Tempo:` lists research changes to the tempo, beat by beat (none reach into the final slow-down):

| Words in the line | Rule | Exactly what happens |
|---|---|---|
| N loud beats broadened | `weight` | A beat whose notes average above 100 is up to 5% slower (5% at an average of 127). |
| N rising runs pressed forward | `faster-uphill` (*research*) | A beat with 3 or more melody steps, all rising, is 4% faster. |
| N passages on remote chords broadened | `harmonic-charge` (*research*) | Half bars on a chord far from the key are up to a few per cent slower. |

### Strings and winds

`Strings and winds: N long notes swell, with vibrato` (live, strings, winds, brass and voices;
single notes of a beat or longer). Only on channels whose file doesn't already set them:

| Rule | Exactly what happens |
|---|---|
| `swells` | The expression controller (CC 11) rises from 84 to 108 over the first 40% of the note, then falls to about 94. Other notes play at 100. |
| `vibrato` | Vibrato (modulation, CC 1) starts after 300 ms (or 40% of a shorter note), grows over 300 ms to depth 40 for strings or 25 for winds, and stops when the note ends. Not added on a channel getting a config `[solo]` voice, which has vibrato of its own: the line then ends `(none added on channel N, whose solo voice has its own)`. |

### Pedal

| Line | Rule | Exactly what happens |
|---|---|---|
| `legato pedalling added on channel N (P presses)` | `pedal` | Sustain pedal (CC 64) on the piano parts. Pressed 60 ms after the first chord. Changed (lifted 25 ms after a new chord, pressed again 90 ms after it) when the bass note below middle C changes, when a downbeat brings two or more new notes, or after two bars, but never within half a beat. Released 30 ms after the sound stops for more than half a beat, and 150 ms after the last note. |
| `… replaces the file's sparse pedalling …` | `pedal` | The same; the file's own few pedal presses on those channels are removed, as they would fight the new ones. |
| `Pedal: kept the file's own` | — | The file pedals regularly (at least one press per eight bars), so it's left alone. |

### Effects

| Line | Exactly what happens |
|---|---|
| `Effects: chorus, phaser switched off (acoustic instruments don't have them)` | Always, not a rule. Tremolo (CC 92), chorus (CC 93), detune (CC 94) and phaser (CC 95) set to 0: on every part for `--pianist`; on acoustic instruments for `--live` (electric pianos, organs, electric guitars and basses, and synths keep theirs). `--effects` can set one again. |

### Room

| Words in the line | Rule | Exactly what happens |
|---|---|---|
| `hall reverb (reverb 64 on channels 1–3; 40 on channel 10)` | `reverb` | The reverb level (CC 91, 0–127) set at the start on each channel that doesn't set its own: 45 for `--pianist`; for `--live`, 64, and 40 on the drums (80 in an orchestral piece: see `percussion-back` below). The line lists the levels and channels used. Not scaled by strength. |
| `parts seated across the stereo field (left to right: Violin (channel 1) 14% left (pan 55); …)` | `seating` (live) | Each pitched part is placed (pan, CC 10: 0 hard left, 64 centre, 127 hard right) by its average pitch, as an orchestra looks from the hall: high parts left, low parts right. Pan = 64 − 1.2 × (average pitch − F♯4), kept between 28 and 100. Only with two or more parts, and only for channels that don't set their own pan. The line lists each part, left to right, with its position. |

## Arrangements (`--relax`, `--lofi`)

| Line | Exactly what happens |
|---|---|
| `Instruments: …` | `--relax`: bright and honky-tonk pianos become a grand piano, overdriven and distortion guitars a nylon guitar, trumpets, trombone, tuba and brass a French horn, synth leads a warm pad, an orchestra hit strings. `--lofi`: everything becomes an electric piano, and bass parts an electric bass. `--keep-instruments` skips this. |
| `Register: moved down an octave (the melody sat high, around G5); bass left in place` | If the melody's middle note is above F♯5 (relax) or E5 (lo-fi), the music moves down one or two octaves; bass parts stay. `--keep-octave` skips this. |
| `Fewer instruments: at most 4 at once, besides drums (up to 7 as written); N notes left out, the tune and the bass first to stay` | `--max-parts` (`auto` unless you choose; lo-fi's own added bass line counts as one). `auto` tries 4: if at least 70% of the song's highest notes stay (the top note at each moment where several are struck, from middle C up, echoes and sound effects aside), that's the limit. If not, it's the smallest number that keeps 85% of them, and the line ends with `(7 chosen for this song: 4 would lose 38% of its highest notes)`, or reads `Every instrument stays: …` when only all of them will do. Every two bars, the line most like a tune is the lead (loud, high, mostly single notes, moving, not repeating, or on a track named melody, lead, vocal…). Each part is split into phrases (at rests of a beat, and every four bars). The lead's phrases are placed first, then the bass's, then four bars at a time the other parts, by how much they add: movement (up to a note a beat), how much of the song they play in, loudness, less for a loop, and sound effects last. Parts already playing come well before new ones. A part with over half of its music already heard in another part (the same notes at any octave, or, for one coming in, the same rhythm without moving mostly the opposite way) waits until the rest are placed. A part comes in only if two thirds of what it plays in those four bars fits without too many channels sounding in any beat (notes held over from the four bars before aren't counted). Timpani and other percussion never count as the lead or the bass. A channel whose notes are nearly all (95%) another's on the same instrument, up to eight beats later, is an echo: if it's a beat or more later it stays wherever the notes it echoes do, without counting as another instrument; if less, it waits with the doubles. Last, a phrase left out comes back if there's room and at least half the beats it strikes in would otherwise have no notes starting. A part cut off while it plays on (its next note within a beat) plays two more bars, fading from 85% to 25% of its loudness; sound effects just stop. |
| `Repeating figures: N notes softened to 75% under the tune, on channels 2, 5` | A figure of one to eight beats, with at least a note a beat, that comes round at least three times for more than 5 seconds: four fifths of its strikes match the time before, by their notes or by the same step up or down (within a tone). While another part has the tune, its notes' loudness eases down to 75% over four beats, and back up afterwards. A piano part in two registers is judged hand by hand. Bass instruments, and a part in unison or octaves with the tune, aren't softened. Applied after any `--pianist` or `--live` performance. `--keep-repeats` skips this. |
| `Relax: softer (loudness 32–76), …` | Every note's loudness becomes 32 + 0.35 × its loudness (drums 20 + 0.3 ×), keeping the shape. About 15% slower, with the wander below. Gaps of up to half a beat are filled, so notes join. Tone: brightness (CC 74) capped at 58 (`--relax-brightness`; `off` leaves the keyboard's own tone). Reverb at least 85 (`--relax-reverb`). Crash cymbals removed. |
| `Tempo: N sections … each at its own pace, up to X% faster or slower in held notes (runs stay near tempo); N hesitations before runs; phrase endings eased` | `--relax-wander`: see the FAQ, [How does `--relax-wander` decide…](FAQ.md#how-does---relax-wander-decide-which-parts-speed-up-or-slow-down). |
| `High notes: N above D5 softened, more the higher they are` | Lo-fi only, where every part is an electric piano. A note's velocity goes down evenly from 100% at D5 to 50% at A#6 and above. Notes of the same key struck together (within a 32nd note) are scaled to sound as loud as one: 84% each for two, 76% for three. |
| `Lo-fi: the song at 160 BPM (as written), a half-time drum beat at 80 BPM, swung (N notes), soft, N beats of drums, …, tape wobble on N channels, reverb 65, darker tone (brightness 45)` | The beat is set to 70–90 BPM (a fast song, over 140 of its own beats a minute, gets a half-time beat; a slow one, under 50, double-time). Off-beat eighth notes are pushed 8% of a quarter note late (swing). Where at least one note in five falls on a sixteenth, the off-beat sixteenths are pushed instead (8% of an eighth note) and the eighths stay straight, as in a double-time beat. Otherwise the same applies beat by beat: in a beat (quarter note) holding a note on a sixteenth, the sixteenths swing and that beat's eighth and hi-hat stay straight. Notes that start together with a swung note move with it. Positions are counted from each bar's start, following time signature changes, and the drum pattern follows each bar's meter. Instead of "swung": "compound meter, no swing added" (6/8, 9/8, 12/8: hi-hats on each eighth), "in triplets, no swing added" (one note in five on a triplet: hi-hats on the triplet off-beat), or "already shuffled, no swing added" (notes on the last sixteenth of the beat outnumber those on the off-beat eighth and make up 15%: hi-hats at that point). Loudness becomes 40 + 0.35 × its loudness. The song's drums are replaced by a soft kit. Held chords of three or more notes gain a seventh; a bass line is added where there is none. Each channel's pitch drifts slowly by about ±12 cents (tape wobble), scaled to the pitch-bend range the song sets for that channel. The song's tempo is the file's (quarter notes, as `--tempo` sets it), with "(from N)" when lo-fi changed it; a half-time or double-time drum beat is given separately. With `--tempo`, the summary reads "the song at 110 BPM (the tempo you chose)" and the tempo isn't moved into 70–90. Reverb at least 65, brightness at most 45. |
| `Only drums: nothing to arrange` | The file has only drums. |

## Effects and loudness

| Line | Exactly what happens |
|---|---|
| `Effects set: reverb 0` | `--effects`: the named controllers are removed from the whole file and set to these values on every channel at the start. Applied after the performance and arrangement, so it wins, and their lines no longer mention a setting it replaced. |
| `Loudness: raised 5.4 dB to the common level` | `--normalize`: the song's loudness, estimated like a loudness meter, is brought to the common level (ten notes at loudness 90, volume 100), through each channel's volume (CC 7), and note loudness where volume would pass 127. At most ±30 dB. See the FAQ, [How does `--normalize` work?](FAQ.md#how-does---normalize-work). |
| `Loudness evened out within the song (2:1)` | `--normalize=compress`: loud passages are brought down and quiet ones up, halving the differences (at most 12 dB). |

## The start

| Line | Exactly what happens |
|---|---|
| `Instant start: 8.9 seconds before the music left out (a count-in of 4)` | `--skip-intro`: the song starts at its first real note. Voices and settings sent before it are kept, squeezed into the sixteenth note before it. See the guide for what counts as a count-in. |

## Other lines in the song details

| Line | Meaning |
|---|---|
| `As written (assessment only, nothing changed): …` | What the file already does (loudness levels, pedal, timing on the grid). Nothing is changed; it decides which rules add variation. |
| `Your voice (config): Acoustic Grand Piano → bank 0/112 program 1 on channel 2` | A `[substitute]` from your config file, applied only when playing to the keyboard. |
| `Your voice (config): Flute → bank 0/114 program 74 on channel 4 (a solo line: …)` | A `[solo]` voice from your config file: the channel plays one note at a time, isn't doubled by another channel on the same instrument, and has held notes (see the user guide's config section). Applied only when playing to the keyboard. |
| `Your voice (config): slurs on channel 4: 12 notes joined to the one before struck at 64% …` | On a `[solo]` part: each note that starts where the one before ends (or while it still sounds) is struck at 64% of its loudness, but not below pianissimo (33) unless it was already softer. This softens the solo voice's attack; the first note after a rest or a breath keeps it. Applied only when playing to the keyboard. |
| `Solo voice when playing (config [solo]): …` | `mpp info` only: the part would get a `[solo]` voice when played, with its joined notes slurred. |
| `Reverb: 0 on channel 2` | The reverb each channel starts with, after all changes. |
| `Effects on channel N: chorus 64, …` | Other effects a channel starts with, with a warning where they would make an acoustic instrument sound out of tune. |
