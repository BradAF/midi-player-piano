// SPDX-License-Identifier: GPL-3.0-or-later
//! Arrangements and loudness.
//!
//! - **Relax:** background "study mode": softer, slower with a gently wandering tempo, longer
//!   notes, warmer instruments, a darker tone, more reverb, no crash cymbals, and high music
//!   moved down to a calmer register.
//! - **Lo-fi:** a lo-fi beats version: a relaxed 70–90 BPM, swung timing, electric piano,
//!   seventh chords, a soft boom-bap drum pattern, a bass line if the song has none, a slight
//!   tape wobble in pitch, and a lower register.
//! - **Both** keep the tune in front: at most a few instruments at once, and repeating
//!   accompaniment figures softened (see [`balance`]).
//! - **Normalize:** brings every song to the same estimated loudness, so a playlist doesn't
//!   jump between quiet and loud songs; optionally evens out loudness within a song too.
//!
//! Loudness is estimated from the notes: General MIDI's recommended curves make a note's level
//! 40·log10(velocity/127) dB, and volume (CC 7) and expression (CC 11) the same, so the estimate
//! works in decibels as hearing does. It can't know that one of a keyboard's voices is simply
//! louder than another; that needs the audio.

use anyhow::{Result, anyhow, bail};
use midly::num::{u4, u7, u14, u15, u24, u28};
use midly::{
    Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, TrackEvent, TrackEventKind,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::gm;

mod balance;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Relax,
    Lofi,
}

#[derive(Debug, Clone)]
pub struct ArrangeOptions {
    pub style: Style,
    /// Don't change instruments (for example when -i or --pianist chose them).
    pub keep_instruments: bool,
    /// Don't move high music down to a lower octave.
    pub keep_octave: bool,
    /// Relax: the brightness (CC 74) ceiling, 0–127 with 64 neutral; `None` leaves the tone
    /// alone. Lower values cut high frequencies (a warmer but more muffled sound).
    pub relax_brightness: Option<u8>,
    /// Relax: the reverb (CC 91) floor, 0–127. High values sound like a large hall.
    pub relax_reverb: u8,
    /// Relax: how much the tempo wanders, 0–3. 1 is a gentle ±3% drift; 0 is steady; above 1,
    /// each section of the song also takes its own pace (sections with related melodies share
    /// it), up to ±6% at 2 and ±12% at 3.
    pub relax_wander: f64,
    /// Lo-fi: keep the song's tempo (one chosen with --tempo) instead of moving the beat into
    /// the 70–90 BPM range.
    pub keep_tempo: bool,
    /// Play a repeating accompaniment figure at 75% of its loudness while another part has the
    /// tune.
    pub soften_repeats: bool,
    /// The most instruments playing at once, besides drums.
    pub max_parts: MaxParts,
}

/// How many instruments may play at once, besides drums.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxParts {
    /// [`ArrangeOptions::MAX_PARTS`], or more for a song that would lose its high notes.
    Auto,
    Most(u8),
    All,
}

impl ArrangeOptions {
    /// The default brightness ceiling for relax: a little warmer than neutral (64).
    pub const RELAX_BRIGHTNESS: u8 = 58;
    /// The most instruments at once, unless the song needs more (see [`MaxParts::Auto`]).
    pub const MAX_PARTS: u8 = 4;
    /// The default reverb for relax.
    pub const RELAX_REVERB: u8 = 85;

    pub fn new(style: Style) -> ArrangeOptions {
        ArrangeOptions {
            style,
            keep_instruments: false,
            keep_octave: false,
            relax_brightness: Some(Self::RELAX_BRIGHTNESS),
            relax_reverb: Self::RELAX_REVERB,
            relax_wander: 1.0,
            keep_tempo: false,
            soften_repeats: true,
            max_parts: MaxParts::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NormalizeOptions {
    /// Also even out loudness within the song (gentle 2:1 compression).
    pub compress: bool,
}

/// A transformed file and what changed.
#[derive(Debug, Clone)]
pub struct Arranged {
    pub smf: Vec<u8>,
    pub summary: Vec<String>,
    /// Notes for [`finish`] to play softer.
    pub softer: Softer,
}

/// Notes to play softer once any performance has shaped them: for each (channel, key), the
/// strikes in order as (beat, share of the loudness), in quarter notes.
#[derive(Debug, Clone, Default)]
pub struct Softer(HashMap<(u8, u8), Vec<(f64, f64)>>);

impl Softer {
    fn of(m: &Model) -> Softer {
        let mut all: HashMap<(u8, u8), Vec<(f64, f64)>> = HashMap::new();
        for n in &m.notes {
            all.entry((n.ch, n.key))
                .or_default()
                .push((n.start as f64 / m.ppq as f64, n.level));
        }
        all.retain(|_, v| v.iter().any(|x| x.1 < 1.0));
        for v in all.values_mut() {
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        Softer(all)
    }

    /// The share for a note, from the nearest strike of its key (a performance moves notes by a
    /// little).
    fn level(&self, ch: u8, key: u8, at: f64) -> f64 {
        let Some(v) = self.0.get(&(ch, key)) else {
            return 1.0;
        };
        let k = v.partition_point(|x| x.0 < at);
        v[k.saturating_sub(1)..v.len().min(k + 1)]
            .iter()
            .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
            .map_or(1.0, |x| x.1)
    }
}

// ---------------------------------------------------------------------------------------------
// A simple model of a file: notes taken out, tempo taken out, everything else kept.

#[derive(Debug, Clone)]
struct N {
    track: usize,
    ch: u8,
    key: u8,
    vel: u8,
    start: u64,
    end: u64,
    /// The share of its loudness to play it at (see [`Softer`]).
    level: f64,
}

struct Ev<'a> {
    tick: u64,
    order: u8,
    kind: TrackEventKind<'a>,
}

const ORDER_META: u8 = 0;
const ORDER_CONTROL: u8 = 2;
const ORDER_OFF: u8 = 3;
const ORDER_ON: u8 = 4;

struct Model<'a> {
    format: Format,
    ppq: u64,
    tracks: Vec<Vec<Ev<'a>>>,
    notes: Vec<N>,
    tempo: Vec<(u64, u32)>,
    num: u64,
    den: u64,
    /// Every time signature: (tick, numerator, denominator), in order.
    meters: Vec<(u64, u64, u64)>,
    program: [Option<u8>; 16],
    has_pitch_bend: [bool; 16],
    note_track: [Option<usize>; 16],
}

impl<'a> Model<'a> {
    /// Reads a file, re-timing it to at least `min_ppq` ticks per beat.
    fn read(smf: &Smf<'a>, min_ppq: u64) -> Result<Model<'a>> {
        let ppq0 = match smf.header.timing {
            Timing::Metrical(p) => p.as_int().max(1) as u64,
            Timing::Timecode(..) => {
                bail!("arrangements need a file timed in beats, not SMPTE frames")
            }
        };
        let k = if ppq0 < min_ppq {
            (min_ppq / ppq0).max(1)
        } else {
            1
        };
        let mut m = Model {
            format: smf.header.format,
            ppq: (ppq0 * k).min(32767),
            tracks: Vec::new(),
            notes: Vec::new(),
            tempo: Vec::new(),
            num: 4,
            den: 4,
            meters: Vec::new(),
            program: [None; 16],
            has_pitch_bend: [false; 16],
            note_track: [None; 16],
        };
        let mut time_sig = None;
        // The instruments each channel plays (see gm::Voices).
        let mut voices = crate::gm::Voices::<u8>::default();
        for (ti, track) in smf.tracks.iter().enumerate() {
            let mut out = Vec::new();
            let mut tick = 0u64;
            let mut open: HashMap<(u8, u8), Vec<(u64, u8)>> = HashMap::new();
            for e in track {
                tick += e.delta.as_int() as u64 * k;
                match e.kind {
                    TrackEventKind::Midi { channel, message } => {
                        let ch = channel.as_int();
                        match message {
                            MidiMessage::NoteOn { key, vel } if vel > 0 => {
                                open.entry((ch, key.as_int()))
                                    .or_default()
                                    .push((tick, vel.as_int()));
                                m.note_track[ch as usize].get_or_insert(ti);
                                continue;
                            }
                            MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                                if let Some(list) = open.get_mut(&(ch, key.as_int()))
                                    && !list.is_empty()
                                {
                                    let (start, vel) = list.remove(0);
                                    m.notes.push(N {
                                        track: ti,
                                        ch,
                                        key: key.as_int(),
                                        vel,
                                        start,
                                        end: tick.max(start + 1),
                                        level: 1.0,
                                    });
                                }
                                continue;
                            }
                            MidiMessage::ProgramChange { program } => {
                                voices.choose(ch, tick, program.as_int());
                            }
                            MidiMessage::PitchBend { .. } => m.has_pitch_bend[ch as usize] = true,
                            _ => {}
                        }
                        out.push(Ev {
                            tick,
                            order: ORDER_CONTROL,
                            kind: e.kind,
                        });
                    }
                    TrackEventKind::Meta(MetaMessage::Tempo(t)) => m.tempo.push((tick, t.as_int())),
                    TrackEventKind::Meta(MetaMessage::EndOfTrack) => {}
                    TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, ..)) => {
                        time_sig.get_or_insert((n.max(1) as u64, 1u64 << d.min(6)));
                        m.meters.push((tick, n.max(1) as u64, 1u64 << d.min(6)));
                        out.push(Ev {
                            tick,
                            order: ORDER_META,
                            kind: e.kind,
                        });
                    }
                    _ => out.push(Ev {
                        tick,
                        order: ORDER_META,
                        kind: e.kind,
                    }),
                }
            }
            for ((ch, key), list) in open {
                for (start, vel) in list {
                    m.notes.push(N {
                        track: ti,
                        ch,
                        key,
                        vel,
                        start,
                        end: tick.max(start + 1),
                        level: 1.0,
                    });
                }
            }
            m.tracks.push(out);
        }
        for n in &m.notes {
            voices.note(n.ch, n.start, n.end);
        }
        m.program = std::array::from_fn(|c| voices.main(c as u8));
        m.tempo.sort_by_key(|t| t.0);
        if m.tempo.first().is_none_or(|t| t.0 > 0) {
            m.tempo.insert(0, (0, 500_000));
        }
        if let Some((n, d)) = time_sig {
            (m.num, m.den) = (n, d);
        }
        m.meters.sort_by_key(|x| x.0);
        m.meters.dedup_by_key(|x| x.0);
        m.notes
            .sort_by_key(|n| (n.start, n.key, n.ch, n.end, n.vel, n.track));
        Ok(m)
    }

    fn beat(&self) -> u64 {
        if self.den == 8 && self.num.is_multiple_of(3) && self.num > 3 {
            self.ppq * 3 / 2
        } else {
            (self.ppq * 4 / self.den).max(1)
        }
    }

    fn bar(&self) -> u64 {
        (self.ppq * 4 * self.num / self.den).max(1)
    }

    /// The bars, following every time signature change: (start, length, numerator,
    /// denominator), up to `end`.
    fn bars(&self, end: u64) -> Vec<(u64, u64, u64, u64)> {
        let mut out = Vec::new();
        let (mut num, mut den) = (self.num, self.den);
        let mut i = 0;
        let mut t = 0u64;
        while t <= end {
            while i < self.meters.len() && self.meters[i].0 <= t {
                (num, den) = (self.meters[i].1, self.meters[i].2);
                i += 1;
            }
            let mut len = (self.ppq * 4 * num / den).max(1);
            // A change part-way through a bar starts a new bar there.
            if let Some(&(next, ..)) = self.meters.get(i)
                && next < t + len
            {
                len = next - t;
            }
            out.push((t, len.max(1), num, den));
            t += len.max(1);
        }
        out
    }

    /// A channel's pitch-bend range in semitones: 2 unless the song sets another (registered
    /// parameter 0, data entry 6 for semitones and 38 for cents). The widest the song sets.
    fn bend_range(&self, ch: u8) -> f64 {
        let mut widest: Option<f64> = None;
        for track in &self.tracks {
            let (mut msb, mut lsb) = (127u8, 127u8);
            let mut semis = 0f64;
            for e in track {
                if let TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::Controller { controller, value },
                } = e.kind
                {
                    if channel.as_int() != ch {
                        continue;
                    }
                    let v = value.as_int();
                    match controller.as_int() {
                        101 => msb = v,
                        100 => lsb = v,
                        6 if (msb, lsb) == (0, 0) => {
                            semis = v as f64;
                            widest = Some(widest.map_or(semis, |w: f64| w.max(semis)));
                        }
                        38 if (msb, lsb) == (0, 0) => {
                            let r = semis + v as f64 / 100.0;
                            widest = Some(widest.map_or(r, |w: f64| w.max(r)));
                        }
                        _ => {}
                    }
                }
            }
        }
        widest.filter(|&r| r > 0.0).unwrap_or(2.0)
    }

    fn us_at(&self, t: u64) -> f64 {
        let i = self.tempo.partition_point(|x| x.0 <= t).saturating_sub(1);
        self.tempo[i].1 as f64
    }

    fn ms(&self, m: f64, t: u64) -> f64 {
        m * 1000.0 * self.ppq as f64 / self.us_at(t)
    }

    fn end(&self) -> u64 {
        self.notes.iter().map(|n| n.end).max().unwrap_or(0)
    }

    /// Adds a controller event at `tick` on `ch`, in the channel's own track.
    fn control(&mut self, ch: u8, tick: u64, controller: u8, value: u8) {
        let ti = self.note_track[ch as usize]
            .unwrap_or(0)
            .min(self.tracks.len().saturating_sub(1));
        self.tracks[ti].push(Ev {
            tick,
            order: ORDER_CONTROL,
            kind: TrackEventKind::Midi {
                channel: u4::new(ch),
                message: MidiMessage::Controller {
                    controller: u7::new(controller),
                    value: u7::new(value.min(127)),
                },
            },
        });
    }

    /// Changes every value of a controller on a channel, and sets `initial` at the start if the
    /// channel never sets it before its first note.
    fn map_controller(&mut self, ch: u8, controller: u8, initial: u8, f: impl Fn(u8) -> u8) {
        let first_note = self
            .notes
            .iter()
            .filter(|n| n.ch == ch)
            .map(|n| n.start)
            .min()
            .unwrap_or(0);
        let mut set_early = false;
        for t in self.tracks.iter_mut() {
            for e in t.iter_mut() {
                if let TrackEventKind::Midi {
                    channel,
                    message:
                        MidiMessage::Controller {
                            controller: c,
                            value,
                        },
                } = e.kind
                    && channel.as_int() == ch
                    && c.as_int() == controller
                {
                    if e.tick <= first_note {
                        set_early = true;
                    }
                    e.kind = TrackEventKind::Midi {
                        channel,
                        message: MidiMessage::Controller {
                            controller: c,
                            value: u7::new(f(value.as_int()).min(127)),
                        },
                    };
                }
            }
        }
        if !set_early {
            self.control(ch, 0, controller, f(initial));
        }
    }

    /// Rebuilds the tempo map so that the music at tick `t` plays `speed(t)` times as fast as
    /// written (below 1 is slower), checked every half beat and at the given extra ticks (where
    /// a change starts or ends between half beats).
    fn retime_at(&mut self, extra: &[u64], speed: impl Fn(u64) -> f64) {
        let end = self.end() + self.bar();
        let step = (self.beat() / 2).max(1);
        let mut points: BTreeSet<u64> = self.tempo.iter().map(|t| t.0).collect();
        points.extend(extra.iter().copied().filter(|&t| t <= end));
        let mut t = 0;
        while t <= end {
            points.insert(t);
            t += step;
        }
        let new: Vec<(u64, u32)> = points
            .into_iter()
            .map(|t| {
                (
                    t,
                    (self.us_at(t) / speed(t).max(0.1))
                        .round()
                        .min(16_777_215.0) as u32,
                )
            })
            .collect();
        self.tempo = new;
    }

    fn write(mut self, extra_tracks: Vec<Vec<Ev<'a>>>) -> Result<Vec<u8>> {
        for n in &self.notes {
            let channel = u4::new(n.ch);
            let key = u7::new(n.key);
            let t = n.track.min(self.tracks.len() - 1);
            self.tracks[t].push(Ev {
                tick: n.start,
                order: ORDER_ON,
                kind: TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::NoteOn {
                        key,
                        vel: u7::new(n.vel.clamp(1, 127)),
                    },
                },
            });
            self.tracks[t].push(Ev {
                tick: n.end.max(n.start + 1),
                order: ORDER_OFF,
                kind: TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::NoteOff {
                        key,
                        vel: u7::new(64),
                    },
                },
            });
        }
        self.tempo.dedup_by_key(|t| t.0);
        for &(tick, us) in &self.tempo {
            self.tracks[0].push(Ev {
                tick,
                order: ORDER_META,
                kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us.min(0xFF_FFFF)))),
            });
        }
        let mut all = self.tracks;
        let format = if !extra_tracks.is_empty() && self.format == Format::SingleTrack {
            Format::Parallel
        } else {
            self.format
        };
        all.extend(extra_tracks);
        let mut out_tracks = Vec::with_capacity(all.len());
        for mut t in all {
            t.sort_by_key(|e| (e.tick, e.order));
            let mut last = 0u64;
            let mut events: Vec<TrackEvent> = Vec::with_capacity(t.len() + 1);
            for e in t {
                events.push(TrackEvent {
                    delta: u28::new((e.tick - last).min(0x0FFF_FFFF) as u32),
                    kind: e.kind,
                });
                last = e.tick;
            }
            events.push(TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            });
            out_tracks.push(events);
        }
        let smf = Smf {
            header: Header {
                format,
                timing: Timing::Metrical(u15::new(self.ppq as u16)),
            },
            tracks: out_tracks,
        };
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes)
            .map_err(|e| anyhow!("writing MIDI: {e}"))?;
        Ok(bytes)
    }
}

/// A note can't overlap its own next strike; fixes any that would.
fn untangle(notes: &mut [N]) {
    let mut by_key: HashMap<(u8, u8), Vec<usize>> = HashMap::new();
    for (i, n) in notes.iter().enumerate() {
        by_key.entry((n.ch, n.key)).or_default().push(i);
    }
    for list in by_key.values_mut() {
        list.sort_by_key(|&i| (notes[i].start, i));
        for w in 1..list.len() {
            let (a, b) = (list[w - 1], list[w]);
            if notes[a].end >= notes[b].start {
                notes[a].end = notes[b].start.saturating_sub(1).max(notes[a].start + 1);
                if notes[a].end >= notes[b].start {
                    notes[b].start = notes[a].end + 1;
                    notes[b].end = notes[b].end.max(notes[b].start + 1);
                }
            }
        }
    }
}

fn is_bass(program: u8) -> bool {
    (32..=39).contains(&program) || program == 43
}

fn median(mut v: Vec<u8>) -> Option<u8> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// Moves high music down by whole octaves so its melody sits at or below `target`, keeping bass
/// lines where they are and folding anything below the piano's lowest E back up.
fn lower_register(m: &mut Model, target: u8) -> Option<String> {
    let tol = (m.ppq / 16).max(1);
    // The melody: the top note of each group of pitched notes starting together.
    let mut tops = Vec::new();
    let mut i = 0;
    let pitched: Vec<usize> = (0..m.notes.len())
        .filter(|&i| m.notes[i].ch != gm::DRUM_CHANNEL)
        .collect();
    while i < pitched.len() {
        let start = m.notes[pitched[i]].start;
        let mut top = 0u8;
        while i < pitched.len() && m.notes[pitched[i]].start <= start + tol {
            top = top.max(m.notes[pitched[i]].key);
            i += 1;
        }
        tops.push(top);
    }
    let mel = median(tops)?;
    if mel <= target + 4 {
        return None;
    }
    let octaves = ((mel - target) as u32).div_ceil(12).min(2) as u8;
    let shift = octaves * 12;
    // Bass lines (by instrument, or by sitting low) stay put.
    let bass_channel: Vec<bool> = (0..16u8)
        .map(|c| {
            m.program[c as usize].is_some_and(is_bass)
                || median(
                    m.notes
                        .iter()
                        .filter(|n| n.ch == c)
                        .map(|n| n.key)
                        .collect(),
                )
                .is_some_and(|k| k < 48)
        })
        .collect();
    for n in m.notes.iter_mut() {
        if n.ch == gm::DRUM_CHANNEL || bass_channel[n.ch as usize] {
            continue;
        }
        let mut k = n.key.saturating_sub(shift);
        while k < 28 && k + 12 <= 127 {
            k += 12;
        }
        n.key = k;
    }
    untangle(&mut m.notes);
    Some(format!(
        "Register: moved down {} (the melody sat high, around {}); bass left in place",
        if octaves == 1 {
            "an octave".to_string()
        } else {
            format!("{octaves} octaves")
        },
        gm::note_name(mel)
    ))
}

/// Instruments with a gentler sound, for relax mode.
fn softer(program: u8) -> Option<u8> {
    Some(match program {
        1 | 3 => 0,              // bright and honky-tonk piano → grand piano
        29 | 30 => 24,           // overdriven and distortion guitar → nylon guitar
        56..=59 | 61..=63 => 60, // trumpets, trombone, tuba, brass → French horn
        80..=87 => 89,           // synth leads → warm pad
        55 => 48,                // orchestra hit → strings
        _ => return None,
    })
}

/// Changes instruments on channels, writing the bank select and program at the start.
fn set_instruments(bytes: &[u8], programs: &[(u8, u8)]) -> Result<Vec<u8>> {
    let mut map = crate::channels::ChannelMap::default();
    for &(ch, p) in programs {
        map.programs[ch as usize] = Some(crate::channels::Voice::gm(p));
    }
    map.apply(bytes)
}

/// The arrangement's tempo, applied after any performance mode so the performer's own phrasing
/// and ending stay intact: relax plays about 15% slower with a gently wandering tempo (±3% over
/// eight bars); lo-fi brings the beat to 70–90 BPM.
/// Repeating figures are softened here too, by the same share whatever the performance did.
pub fn finish(bytes: &[u8], options: &ArrangeOptions, softer: &Softer) -> Result<Arranged> {
    let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let mut m = Model::read(&smf, 1)?;
    if m.notes.is_empty() {
        return Ok(Arranged {
            smf: bytes.to_vec(),
            summary: Vec::new(),
            softer: Softer::default(),
        });
    }
    let ppq = m.ppq as f64;
    for n in m.notes.iter_mut() {
        let level = softer.level(n.ch, n.key, n.start as f64 / ppq);
        n.vel = (n.vel as f64 * level).round() as u8;
    }
    let mut summary = Vec::new();
    match options.style {
        Style::Relax => {
            let w = options.relax_wander.clamp(0.0, 3.0);
            let period = 8.0 * m.bar() as f64;
            // Above 1, each section takes its own pace, gliding into it over a beat.
            let shape = if w > 1.0 {
                Some(section_paces(&m, 0.06 * (w - 1.0)))
            } else {
                None
            };
            let pace: Vec<Pace> = shape
                .as_ref()
                .map(|sh| sh.paces.clone())
                .unwrap_or_default();
            let beat = m.beat();
            let offset = |t: u64| -> f64 {
                let Some(i) = pace.iter().rposition(|p| p.0 <= t).or(if pace.is_empty() {
                    None
                } else {
                    Some(0)
                }) else {
                    return 0.0;
                };
                let (start, _, _, off) = pace[i];
                if i > 0 && t < start + beat {
                    let prev = pace[i - 1].3;
                    prev + (off - prev) * (t - start) as f64 / beat as f64
                } else {
                    off
                }
            };
            // Rubato lives in the held notes and the breaths, not the runs: where notes move
            // quickly, a slower section's pace mostly falls away (a faster one keeps its push).
            // Before a run, the player hesitates; at a phrase's end, they ease into it.
            let tol = (m.ppq / 16).max(1);
            let mut onsets: Vec<u64> = m
                .notes
                .iter()
                .filter(|n| n.ch != gm::DRUM_CHANNEL)
                .map(|n| n.start)
                .collect();
            onsets.sort_unstable();
            onsets.dedup_by(|a, b| *a <= *b + tol);
            let count = |a: u64, b: u64| {
                onsets.partition_point(|&x| x < b) - onsets.partition_point(|&x| x < a)
            };
            let busy = |t: u64| -> f64 {
                // 1 where notes move slowly, 0 in runs (three or more onsets in the beat ahead, or
                // 16ths in the half beat ahead).
                if count(t, t + beat) >= 3 || count(t, t + beat / 2) >= 2 {
                    0.0
                } else if count(t, t + beat) == 2 {
                    0.5
                } else {
                    1.0
                }
            };
            let a = ((w - 1.0) / 2.0).clamp(0.0, 1.0);
            let mut spans: Vec<(u64, u64, f64)> = Vec::new(); // (from, to, how much slower)
            let mut hesitations = 0;
            if a > 0.0 {
                // Runs: four or more onsets in a row, each at most half a beat apart.
                let mut i = 0;
                while i + 3 < onsets.len() {
                    let mut j = i;
                    while j + 1 < onsets.len() && onsets[j + 1] - onsets[j] <= beat / 2 {
                        j += 1;
                    }
                    if j - i >= 3 && i > 0 {
                        let (p, start) = (onsets[i - 1], onsets[i]);
                        spans.push((start - (start - p).min(beat), start, 1.0 + 0.10 * a));
                        hesitations += 1;
                    }
                    i = j.max(i + 1);
                }
                if let Some(sh) = &shape {
                    for &c in &sh.cuts {
                        // Only a held last note is eased; a phrase ending in quick notes isn't.
                        if let Some(&(ns, _, _)) = sh.line.iter().rfind(|n| n.0 < c)
                            && c - ns >= beat / 2
                        {
                            spans.push((ns.max(c.saturating_sub(beat)), c, 1.0 + 0.08 * a));
                        }
                    }
                }
            }
            if !pace.is_empty() {
                let groups = pace.iter().map(|p| p.2).collect::<BTreeSet<_>>().len();
                let widest = pace.iter().map(|p| p.3.abs()).fold(0.0, f64::max);
                summary.push(format!(
                    "Tempo: {} sections ({groups} kinds of material) each at its own pace, up to {:.0}% faster or slower in held notes (runs stay near tempo); {hesitations} hesitations before runs; phrase endings eased",
                    pace.len(),
                    widest * 100.0
                ));
            }
            let points: Vec<u64> = spans.iter().flat_map(|s| [s.0, s.1]).collect();
            m.retime_at(&points, |t| {
                let drift = 0.85
                    * (1.0 + 0.03 * w.min(1.0) * (std::f64::consts::TAU * t as f64 / period).sin());
                if pace.is_empty() {
                    return drift;
                }
                let off = offset(t);
                let off = if off < 0.0 {
                    off * (0.15 + 0.85 * busy(t))
                } else {
                    off
                };
                // Overlapping hesitations and easings don't stack: the strongest applies. They
                // only take time where nothing else is moving quickly (another hand's run keeps
                // going).
                let slower: f64 = spans
                    .iter()
                    .filter(|s| s.0 <= t && t < s.1)
                    .map(|s| s.2)
                    .fold(1.0, f64::max);
                let slower = 1.0 + (slower - 1.0) * busy(t);
                drift * (1.0 + off) / slower
            });
        }
        Style::Lofi if options.keep_tempo => {}
        Style::Lofi => {
            let speed = lofi_speed(&m).0;
            for t in m.tempo.iter_mut() {
                t.1 = (t.1 as f64 / speed).round().min(16_777_215.0) as u32;
            }
        }
    }
    Ok(Arranged {
        smf: m.write(Vec::new())?,
        summary,
        softer: Softer::default(),
    })
}

/// Sections of a song for relax's tempo wander, each with its own pace: (start, end, group,
/// offset), where offset is the fraction faster (positive) or slower (negative), within
/// ±`amp`. Sections come from the melody's phrases (split at rests and long notes), grouped
/// into 4–16 bars. Sections whose melodies use the same notes in similar amounts are the same
/// material and share a pace; neighbouring sections are kept noticeably different.
type Pace = (u64, u64, usize, f64);

/// The melody line (start, end, key) and the phrase boundaries found in it, with each
/// section's pace (see `section_paces`).
struct Shape {
    paces: Vec<Pace>,
    line: Vec<(u64, u64, u8)>,
    cuts: Vec<u64>,
}

fn section_paces(m: &Model, amp: f64) -> Shape {
    let (tol, bar, beat) = ((m.ppq / 16).max(1), m.bar(), m.beat());
    // The melody: the top note of each group of pitched notes starting together.
    let mut line: Vec<(u64, u64, u8)> = Vec::new();
    for n in m.notes.iter().filter(|n| n.ch != gm::DRUM_CHANNEL) {
        match line.last_mut() {
            Some(l) if n.start <= l.0 + tol => {
                if n.key > l.2 {
                    *l = (l.0, n.end, n.key);
                }
            }
            _ => line.push((n.start, n.end, n.key)),
        }
    }
    if line.len() < 8 {
        return Shape {
            paces: Vec::new(),
            line,
            cuts: Vec::new(),
        };
    }
    let mut lens: Vec<u64> = line.iter().map(|n| n.1 - n.0).collect();
    lens.sort_unstable();
    let typical = lens[lens.len() / 2].max(1);
    let cuts: Vec<u64> = line
        .windows(2)
        .filter(|w| {
            w[1].0.saturating_sub(w[0].1) >= beat
                || (w[0].1 - w[0].0 >= beat && w[0].1 - w[0].0 >= 2 * typical)
        })
        .map(|w| w[1].0)
        .collect();
    let (first, last) = (line[0].0, line.iter().map(|n| n.1).max().unwrap());
    let mut spans = Vec::new();
    let mut start = first;
    for &c in &cuts {
        if c - start >= 4 * bar {
            spans.push((start, c));
            start = c;
        }
    }
    match spans.last_mut() {
        Some(prev) if last - start < 2 * bar => prev.1 = last,
        _ => spans.push((start, last)),
    }
    let mut sections = Vec::new();
    for (a, b) in spans {
        let mut t = a;
        while b - t > 16 * bar {
            sections.push((t, t + 8 * bar));
            t += 8 * bar;
        }
        sections.push((t, b));
    }
    // Fingerprints: how much of each pitch class the melody spends in the section.
    let print = |(a, b): (u64, u64)| -> [f64; 12] {
        let mut h = [0.0; 12];
        for n in line.iter().filter(|n| n.0 >= a && n.0 < b) {
            h[(n.2 % 12) as usize] += (n.1 - n.0) as f64;
        }
        let norm = h.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-9);
        h.map(|x| x / norm)
    };
    let prints: Vec<[f64; 12]> = sections.iter().map(|&s| print(s)).collect();
    // A deterministic generator seeded from the melody.
    let mut seed = line.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, n| {
        (h ^ (n.2 as u64) ^ (n.0 << 8)).wrapping_mul(0x100_0000_01b3)
    }) | 1;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    };
    let mut out: Vec<(u64, u64, usize, f64)> = Vec::new();
    let mut group_pace: Vec<f64> = Vec::new();
    for (i, &(a, b)) in sections.iter().enumerate() {
        let len = (b - a) as f64;
        let related = (0..i).find(|&j| {
            let (ja, jb) = sections[j];
            let ratio = len / (jb - ja) as f64;
            let cos: f64 = (0..12).map(|k| prints[i][k] * prints[j][k]).sum();
            cos >= 0.92 && (0.67..=1.5).contains(&ratio)
        });
        let (group, off) = match related {
            Some(j) => (out[j].2, group_pace[out[j].2]),
            None => {
                let prev = out.last().map(|o| o.3).unwrap_or(0.0);
                let r = rand();
                let mut off = r * amp;
                if (off - prev).abs() < 0.5 * amp {
                    let size = amp * (0.5 + 0.5 * r.abs());
                    off = if prev >= 0.0 { -size } else { size };
                }
                group_pace.push(off);
                (group_pace.len() - 1, off)
            }
        };
        out.push((a, b, group, off));
    }
    Shape {
        paces: out,
        line,
        cuts,
    }
}

/// Lo-fi tempo: (speed factor, drum beat in ticks, "half-time"/"double-time"/"", target BPM).
/// The beat lands at 70–90 BPM; fast songs get a half-time beat (one drum beat per two written
/// beats), slow ones double-time. "Fast" and "slow" count the song's own beat: in 6/8 the
/// dotted quarter, in 2/2 the half note (a file's tempo is always in quarter notes).
fn lofi_speed(m: &Model) -> (f64, u64, &'static str, f64) {
    let beat = m.beat();
    let quarter_bpm = main_bpm(m);
    let bpm = quarter_bpm * m.ppq as f64 / beat as f64;
    let (unit, feel) = if bpm > 140.0 {
        (2 * beat, "half-time")
    } else if bpm < 50.0 {
        (beat / 2, "double-time")
    } else {
        (beat, "")
    };
    let drum_bpm = quarter_bpm * m.ppq as f64 / unit as f64;
    let target = drum_bpm.clamp(70.0, 90.0);
    (target / drum_bpm, unit, feel, target)
}

/// Arranges a Standard MIDI File in the chosen style. Call [`finish`] on the result (after any
/// performance mode) for the arrangement's tempo.
pub fn arrange(bytes: &[u8], options: &ArrangeOptions) -> Result<Arranged> {
    // Instruments first (through the channel map, which handles bank selects).
    let smf0 = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let probe = Model::read(&smf0, 1)?;
    if probe.notes.iter().all(|n| n.ch == gm::DRUM_CHANNEL) {
        return Ok(Arranged {
            smf: bytes.to_vec(),
            summary: vec!["Only drums: nothing to arrange".into()],
            softer: Softer::default(),
        });
    }
    let used: Vec<u8> = (0..16u8)
        .filter(|&c| c != gm::DRUM_CHANNEL && probe.note_track[c as usize].is_some())
        .collect();
    let mut changes: Vec<(u8, u8)> = Vec::new();
    if !options.keep_instruments {
        for &c in &used {
            let p = probe.program[c as usize].unwrap_or(0);
            let new = match options.style {
                Style::Relax => softer(p),
                Style::Lofi if is_bass(p) => (p != 33).then_some(33),
                Style::Lofi => (p != 4).then_some(4),
            };
            if let Some(n) = new {
                changes.push((c, n));
            }
        }
    }
    let staged = if changes.is_empty() {
        bytes.to_vec()
    } else {
        set_instruments(bytes, &changes)?
    };
    let smf = Smf::parse(&staged).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let mut m = Model::read(&smf, 480)?;
    let mut summary = Vec::new();
    if !changes.is_empty() {
        let mut names: Vec<String> = changes
            .iter()
            .map(|&(_, p)| gm::name(p).to_string())
            .collect();
        names.sort();
        names.dedup();
        summary.push(format!("Instruments: {}", names.join(", ")));
    }
    // Who is heard, judged by the song as written.
    let speed = match options.style {
        Style::Relax => 0.85,
        Style::Lofi if options.keep_tempo => 1.0,
        Style::Lofi => lofi_speed(&m).0,
    };
    if options.max_parts != MaxParts::All {
        // Lo-fi's own bass line is one of them.
        let own_bass = (options.style == Style::Lofi && !has_bass(&m)) as usize;
        let balance = balance::Balance::of(&m, speed, probe.program);
        summary.extend(match options.max_parts {
            MaxParts::Most(n) => balance.thin(&mut m, (n as usize).saturating_sub(own_bass).max(1)),
            _ => balance.thin_to_suit(&mut m, ArrangeOptions::MAX_PARTS as usize - own_bass),
        });
    }
    if options.soften_repeats {
        summary.extend(balance::Balance::of(&m, speed, probe.program).soften(&mut m));
    }
    let extra = match options.style {
        Style::Relax => relax(&mut m, options, &mut summary),
        Style::Lofi => lofi(&mut m, options, &mut summary),
    };
    let softer = Softer::of(&m);
    Ok(Arranged {
        smf: m.write(extra)?,
        summary,
        softer,
    })
}

fn relax<'a>(
    m: &mut Model<'a>,
    options: &ArrangeOptions,
    summary: &mut Vec<String>,
) -> Vec<Vec<Ev<'a>>> {
    if !options.keep_octave
        && let Some(s) = lower_register(m, 74)
    {
        summary.push(s);
    }
    // Soft: the whole range squeezed into pianissimo to mezzo-forte, keeping its shape.
    let before = m.notes.len();
    m.notes
        .retain(|n| !(n.ch == gm::DRUM_CHANNEL && matches!(n.key, 49 | 52 | 55 | 57)));
    let crashes = before - m.notes.len();
    for n in m.notes.iter_mut() {
        n.vel = if n.ch == gm::DRUM_CHANNEL {
            20.0 + n.vel as f64 * 0.3
        } else {
            32.0 + n.vel as f64 * 0.35
        }
        .round() as u8;
    }
    // Long, connected notes: gaps of up to half a beat are filled.
    let half = m.beat() / 2;
    let mut by_ch: HashMap<u8, Vec<u64>> = HashMap::new();
    for n in &m.notes {
        by_ch.entry(n.ch).or_default().push(n.start);
    }
    for v in by_ch.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    for n in m.notes.iter_mut().filter(|n| n.ch != gm::DRUM_CHANNEL) {
        let starts = &by_ch[&n.ch];
        let k = starts.partition_point(|&t| t <= n.start);
        if let Some(&next) = starts.get(k)
            && next > n.end
            && next - n.end <= half
        {
            n.end = next;
        }
    }
    untangle(&mut m.notes);
    // (The slower, wandering tempo is applied by `finish`, after any performance.)
    // Warmer room: more reverb, and (unless switched off) a slightly warmer tone.
    let chans: Vec<u8> = (0..16u8)
        .filter(|&c| m.note_track[c as usize].is_some())
        .collect();
    let reverb = options.relax_reverb.min(127);
    for &c in &chans {
        m.map_controller(c, 91, reverb, |v| v.max(reverb));
        if let Some(b) = options.relax_brightness.filter(|_| c != gm::DRUM_CHANNEL) {
            let b = b.min(127);
            m.map_controller(c, 74, b, |v| v.min(b));
        }
    }
    let pace = match options.relax_wander {
        w if w <= 0.0 => "a steady tempo",
        w if w <= 1.0 => "a gently wandering tempo",
        _ => "a wandering tempo, each section at its own pace",
    };
    let tone = match options.relax_brightness {
        None => "the keyboard's own tone".to_string(),
        Some(b) if b < 64 => format!("warmer tone (brightness {b})"),
        Some(b) => format!("tone at brightness {b}"),
    };
    summary.push(format!(
        "Relax: softer (loudness 32–76), about 15% slower with {pace}, longer notes, {tone}, reverb {reverb}{}",
        if crashes > 0 { format!(", {crashes} cymbal crashes left out") } else { String::new() }
    ));
    Vec::new()
}

/// The main tempo of a song: the tempo in effect for the most note time.
fn main_bpm(m: &Model) -> f64 {
    let mut time: BTreeMap<u32, u64> = BTreeMap::new();
    let end = m.end();
    for (i, &(t, us)) in m.tempo.iter().enumerate() {
        let next = m.tempo.get(i + 1).map(|x| x.0).unwrap_or(end).min(end);
        if next > t {
            *time.entry(us).or_default() += next - t;
        }
    }
    let us = time
        .into_iter()
        .max_by_key(|&(us, d)| (d, us))
        .map(|(us, _)| us)
        .unwrap_or(500_000);
    60_000_000.0 / us as f64
}

/// A bass instrument, or anything low: lo-fi adds no bass line then.
fn has_bass(m: &Model) -> bool {
    m.notes.iter().any(|n| {
        n.ch != gm::DRUM_CHANNEL && (n.key < 48 || m.program[n.ch as usize].is_some_and(is_bass))
    })
}

/// The key where lo-fi's high notes start to ease off (D5), and where they're softest (A#6).
const HIGH: (u8, u8) = (74, 94);
/// How loud the highest notes stay (their velocity).
const HIGH_SOFTEST: f64 = 0.5;

/// Softens high notes for lo-fi, where everything is an electric piano: up there it's a bright
/// ping, and parts that double a note (a flute and a piccolo) add up to a louder one.
fn ease_highs(m: &mut Model) -> Option<String> {
    let tol = (m.ppq / 8).max(1);
    let mut struck: BTreeMap<u8, Vec<u64>> = BTreeMap::new();
    for n in m.notes.iter().filter(|n| n.key > HIGH.0) {
        struck.entry(n.key).or_default().push(n.start);
    }
    for v in struck.values_mut() {
        v.sort_unstable();
    }
    let mut eased = 0;
    for n in m.notes.iter_mut().filter(|n| n.key > HIGH.0) {
        let up = (n.key.min(HIGH.1) - HIGH.0) as f64 / (HIGH.1 - HIGH.0) as f64;
        // Together, notes doubling each other are as loud as one (loudness goes by the square
        // of the velocity, and adds up by power).
        let same = &struck[&n.key];
        let from = same.partition_point(|&t| t + tol < n.start);
        let together = same[from..].partition_point(|&t| t <= n.start + tol);
        n.level *= (1.0 - (1.0 - HIGH_SOFTEST) * up) * (together.max(1) as f64).powf(-0.25);
        eased += 1;
    }
    (eased > 0).then(|| {
        format!(
            "High notes: {eased} above {} softened, more the higher they are",
            gm::note_name(HIGH.0)
        )
    })
}

fn lofi<'a>(
    m: &mut Model<'a>,
    options: &ArrangeOptions,
    summary: &mut Vec<String>,
) -> Vec<Vec<Ev<'a>>> {
    if !options.keep_octave
        && let Some(s) = lower_register(m, 72)
    {
        summary.push(s);
    }
    let beat = m.beat();
    let bar = m.bar();
    // Tempo: the beat lands at 70–90 BPM. Fast songs get a half-time beat (one drum beat per
    // two written beats); slow ones double-time.
    let (speed, unit, feel, _) = lofi_speed(m);
    // Swing works on pairs of eighth notes, each quarter note: its off-beat eighth is pushed
    // late, to 58% of the pair. When sixteenth notes are a regular part of the rhythm (one note
    // in five), the sixteenths swing instead (pairs of an eighth) and the eighths stay
    // straight, as a sixteenth-note groove is swung; swinging the eighths would squeeze each
    // off-beat against the sixteenth after it. A double-time beat also swings sixteenths.
    // Music that already has a lilt of its own keeps it, and the hi-hat follows it: a compound
    // meter (6/8, 12/8) or music moving in triplets (one note in five on a triplet), and a
    // shuffle written out as dotted eighths and sixteenths (the "a" of the beat used more than
    // the "and"). Adding a straight swing to either would put two lilts against each other.
    // Positions are counted from each bar's start, following time signature changes (after a
    // bar of 7/8, the quarter-note grid starts half a beat later).
    let tol = (m.ppq / 24).max(1);
    // (Two bars to spare: swing and the bass line can end a little later.)
    let bars = m.bars(m.end() + 2 * m.bar());
    let bar_at = |t: u64| bars[bars.partition_point(|b| b.0 <= t).saturating_sub(1)];
    let is_compound = |num: u64, den: u64| den == 8 && num.is_multiple_of(3) && num > 3;
    let compound = is_compound(m.num, m.den);
    let q = m.ppq;
    let at = |frac: f64, len: u64| -> usize {
        m.notes
            .iter()
            .filter(|n| n.ch != gm::DRUM_CHANNEL)
            .filter(|n| {
                let (bs, _, num, den) = bar_at(n.start);
                let pos = ((n.start - bs) % len) as f64;
                !is_compound(num, den) && (pos - frac * len as f64).abs() <= tol as f64
            })
            .count()
    };
    let pitched = m
        .notes
        .iter()
        .filter(|n| n.ch != gm::DRUM_CHANNEL)
        .count()
        .max(1);
    let (lilt, off_frac) = if compound {
        ("compound meter, no swing added", 1.0 / 3.0)
    } else if (at(1.0 / 3.0, q) + at(2.0 / 3.0, q)) * 5 >= pitched {
        ("in triplets, no swing added", 2.0 / 3.0)
    } else if at(0.75, q) * 100 >= pitched * 15 && at(0.75, q) > at(0.5, q) {
        ("already shuffled, no swing added", 0.75)
    } else {
        ("", 0.58)
    };
    let sixteenths = lilt.is_empty() && (at(0.25, q) + at(0.75, q)) * 5 >= pitched;
    let swing_pair = if sixteenths { q / 2 } else { q }.min(unit);
    // In a song that swings eighths, a beat (quarter note) where sixteenths are played swings
    // its sixteenths instead, beat by beat: pushing the off-beat eighth of a run of sixteenths
    // would leave its neighbours behind ("1 23 4"). The quarters holding a sixteenth, by
    // their start tick.
    let beat_of = |t: u64| {
        let (bs, ..) = bar_at(t);
        bs + (t - bs) / q * q
    };
    let sixteenth_beats: BTreeSet<u64> = if swing_pair == q {
        m.notes
            .iter()
            .filter(|n| n.ch != gm::DRUM_CHANNEL)
            .filter(|n| {
                let (bs, _, num, den) = bar_at(n.start);
                let pos = (n.start - bs) % q;
                !is_compound(num, den)
                    && (pos.abs_diff(q / 4) <= tol || pos.abs_diff(q * 3 / 4) <= tol)
            })
            .map(|n| beat_of(n.start))
            .collect()
    } else {
        BTreeSet::new()
    };
    let pair_at = |t: u64| {
        if sixteenth_beats.contains(&beat_of(t)) {
            q / 2
        } else {
            swing_pair
        }
    };
    let mut swung = 0;
    if lilt.is_empty() {
        // Notes struck together (starting within the tolerance of each other, in any part)
        // move together: if one is on the off-beat, the whole chord swings, so a chord played
        // slightly loose isn't split into separate attacks.
        let mut order: Vec<usize> = (0..m.notes.len())
            .filter(|&i| m.notes[i].ch != gm::DRUM_CHANNEL)
            .collect();
        order.sort_by_key(|&i| m.notes[i].start);
        let mut k = 0;
        while k < order.len() {
            let mut e = k + 1;
            while e < order.len() && m.notes[order[e]].start <= m.notes[order[e - 1]].start + tol {
                e += 1;
            }
            let pair = pair_at(m.notes[order[k]].start);
            let on_off_beat = order[k..e].iter().any(|&i| {
                let (bs, _, num, den) = bar_at(m.notes[i].start);
                !is_compound(num, den) && ((m.notes[i].start - bs) % pair).abs_diff(pair / 2) <= tol
            });
            if on_off_beat {
                let push = (pair as f64 * 0.08) as u64;
                for &i in &order[k..e] {
                    m.notes[i].start += push;
                    m.notes[i].end += push;
                    swung += 1;
                }
            }
            k = e;
        }
    }
    // Drums: the song's own drums give way to a soft lo-fi kit.
    m.notes.retain(|n| n.ch != gm::DRUM_CHANNEL);
    // Soft and even.
    for n in m.notes.iter_mut() {
        n.vel = (40.0 + n.vel as f64 * 0.35).round() as u8;
    }
    // Seventh chords: held chords of three or more notes gain a seventh.
    let mut added = Vec::new();
    {
        let mut i = 0;
        let notes = &m.notes;
        while i < notes.len() {
            let (ch, start) = (notes[i].ch, notes[i].start);
            let group: Vec<usize> = (i..notes.len())
                .take_while(|&j| notes[j].start <= start + tol)
                .filter(|&j| notes[j].ch == ch)
                .collect();
            let next = (i..notes.len())
                .find(|&j| notes[j].start > start + tol)
                .unwrap_or(notes.len());
            let long = group.iter().all(|&j| notes[j].end - notes[j].start >= beat);
            if group.len() >= 3 && long && !m.program[ch as usize].is_some_and(is_bass) {
                let keys: Vec<u8> = group.iter().map(|&j| notes[j].key).collect();
                let pcs: BTreeSet<u8> = keys.iter().map(|k| k % 12).collect();
                let triad = (0..12u8).find_map(|r| {
                    if pcs.contains(&r) && pcs.contains(&((r + 7) % 12)) {
                        if pcs.contains(&((r + 4) % 12)) {
                            return Some((r, 11u8));
                        }
                        if pcs.contains(&((r + 3) % 12)) {
                            return Some((r, 10u8));
                        }
                    }
                    None
                });
                if let Some((root, seventh)) = triad {
                    let pc = (root + seventh) % 12;
                    if !pcs.contains(&pc) {
                        let top = *keys.iter().max().unwrap();
                        let low = *keys.iter().min().unwrap();
                        // The nearest place above the chord's lowest note, within the chord or
                        // just above it.
                        let k = low + (pc + 12 - low % 12) % 12;
                        let k = if k == low { k + 12 } else { k };
                        if k <= top.saturating_add(12) && k <= 127 {
                            let src = &notes[group[0]];
                            let vel = group
                                .iter()
                                .map(|&j| notes[j].vel)
                                .min()
                                .unwrap()
                                .saturating_sub(5)
                                .max(1);
                            added.push(N {
                                track: src.track,
                                ch,
                                key: k,
                                vel,
                                start: src.start,
                                end: src.end,
                                level: src.level,
                            });
                        }
                    }
                }
            }
            i = next.max(i + 1);
        }
    }
    let sevenths = added.len();
    m.notes.extend(added);
    // A bass line from the chord roots, if the song has no bass.
    let free = (0..16u8).find(|&c| {
        c != gm::DRUM_CHANNEL
            && m.note_track[c as usize].is_none()
            && !m.notes.iter().any(|n| n.ch == c)
    });
    let end = m.end();
    let first = m.notes.iter().map(|n| n.start).min().unwrap_or(0);
    let mut bass_notes = 0;
    let mut extra: Vec<Vec<Ev<'a>>> = Vec::new();
    if !has_bass(m)
        && let Some(bc) = free
    {
        let mut t = Vec::new();
        t.push(Ev {
            tick: 0,
            order: ORDER_META,
            kind: TrackEventKind::Meta(MetaMessage::TrackName(b"Lo-fi bass")),
        });
        for (c, v) in [(0u8, 0u8), (32, 0), (91, 60), (74, 45)] {
            t.push(Ev {
                tick: 0,
                order: ORDER_CONTROL,
                kind: TrackEventKind::Midi {
                    channel: u4::new(bc),
                    message: MidiMessage::Controller {
                        controller: u7::new(c),
                        value: u7::new(v),
                    },
                },
            });
        }
        t.push(Ev {
            tick: 0,
            order: ORDER_CONTROL,
            kind: TrackEventKind::Midi {
                channel: u4::new(bc),
                message: MidiMessage::ProgramChange {
                    program: u7::new(33),
                },
            },
        });
        let seg = if bar.is_multiple_of(2) && m.num.is_multiple_of(2) {
            bar / 2
        } else {
            bar
        };
        let roots = chord_roots(&m.notes, seg, end);
        let ch = u4::new(bc);
        let mut s = first - first % bar;
        while s < end {
            if let Some(r) = roots.get((s / seg) as usize).copied().flatten() {
                // The root in the octave from G1 to F#2, held for most of the segment.
                let key = if 36 + r > 42 { 24 + r } else { 36 + r };
                let len = (seg * 3 / 4).max(1);
                t.push(Ev {
                    tick: s,
                    order: ORDER_ON,
                    kind: TrackEventKind::Midi {
                        channel: ch,
                        message: MidiMessage::NoteOn {
                            key: u7::new(key),
                            vel: u7::new(70),
                        },
                    },
                });
                t.push(Ev {
                    tick: s + len,
                    order: ORDER_OFF,
                    kind: TrackEventKind::Midi {
                        channel: ch,
                        message: MidiMessage::NoteOff {
                            key: u7::new(key),
                            vel: u7::new(64),
                        },
                    },
                });
                bass_notes += 1;
            }
            s += seg;
        }
        extra.push(t);
    }
    untangle(&mut m.notes);
    summary.extend(ease_highs(m));
    // The drum pattern, a soft boom-bap groove on the drum beat, in its own track.
    let mut d = Vec::new();
    d.push(Ev {
        tick: 0,
        order: ORDER_META,
        kind: TrackEventKind::Meta(MetaMessage::TrackName(b"Lo-fi drums")),
    });
    for (c, v) in [(7u8, 90u8), (91, 50)] {
        d.push(Ev {
            tick: 0,
            order: ORDER_CONTROL,
            kind: TrackEventKind::Midi {
                channel: u4::new(9),
                message: MidiMessage::Controller {
                    controller: u7::new(c),
                    value: u7::new(v),
                },
            },
        });
    }
    let hit = |d: &mut Vec<Ev<'a>>, t: u64, key: u8, vel: u8| {
        let ch = u4::new(9);
        d.push(Ev {
            tick: t,
            order: ORDER_ON,
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::NoteOn {
                    key: u7::new(key),
                    vel: u7::new(vel),
                },
            },
        });
        d.push(Ev {
            tick: t + (unit / 8).max(1),
            order: ORDER_OFF,
            kind: TrackEventKind::Midi {
                channel: ch,
                message: MidiMessage::NoteOff {
                    key: u7::new(key),
                    vel: u7::new(64),
                },
            },
        });
    };
    // The pattern follows each bar's own time signature. The drum beat keeps the song's ratio
    // to the written beat (two written beats in a half-time beat).
    let ratio = unit as f64 / beat as f64;
    let mut i = 0u64;
    let mut hits = 0;
    let mut bar_no = 0u64;
    for &(bs, blen, num, den) in bars.iter().filter(|b| b.0 + b.1 > first && b.0 < end) {
        let comp = is_compound(num, den);
        let beat_b = if comp {
            q * 3 / 2
        } else {
            (q * 4 / den).max(1)
        };
        let unit_b = ((beat_b as f64 * ratio).round() as u64).max(1);
        // Hi-hats: on each quarter (each compound beat) and its off-beat(s): swung eighths,
        // straight eighths when the sixteenths swing, or the music's own lilt.
        let pair = if comp { beat_b } else { q }.min(unit_b);
        let offs: Vec<u64> = if comp {
            vec![pair / 3, pair * 2 / 3]
        } else if lilt.is_empty() && !sixteenths {
            vec![pair / 2 + (pair as f64 * 0.08) as u64]
        } else if lilt.is_empty() {
            vec![pair / 2]
        } else {
            vec![(pair as f64 * off_frac).round() as u64]
        };
        let off = offs[offs.len() - 1];
        let beats_per_bar = blen.div_ceil(unit_b).max(1);
        let bar_end = bs + blen;
        let put = |d: &mut Vec<Ev<'a>>, t: u64, key: u8, vel: u8| {
            if t < bar_end {
                hit(d, t, key, vel);
            }
        };
        for in_bar in 0..beats_per_bar {
            let t = bs + in_bar * unit_b;
            if t + unit_b <= first || t >= end {
                continue; // before the music starts or after it ends
            }
            // The drum beat's own off-beat: the second pair in a half-time beat, else the
            // off-beat of the (only) pair.
            // (A beat where sixteenths swing keeps its eighths straight.)
            let straight = |at: u64| lilt.is_empty() && !comp && sixteenth_beats.contains(&at);
            let and = if pair < unit_b {
                pair
            } else if straight(t) {
                pair / 2
            } else {
                off
            };
            // Kick on 1 and a syncopated "and"; snare (side stick) on the backbeats (2 and 4).
            if in_bar == 0 {
                put(&mut d, t, 36, 80);
            }
            // (In two-beat bars, the syncopated kick falls on the "and" of 1.)
            if (in_bar == 1 && beats_per_bar >= 3) || (in_bar == 0 && beats_per_bar == 2) {
                put(&mut d, t + and, 36, 62);
            }
            if (beats_per_bar % 2 == 0 && in_bar % 2 == 1) || (beats_per_bar == 3 && in_bar == 2) {
                put(&mut d, t, 37, 66);
            }
            if beats_per_bar >= 4 && in_bar == 2 && bar_no % 4 == 3 {
                put(&mut d, t + and, 36, 50); // a ghost kick every fourth bar
            }
            // Closed hi-hat on each pair's beat and off-beat(s), accent on the beat; an open hat
            // to end each 4th bar.
            let mut p = 0;
            while p < unit_b {
                let last = p + pair >= unit_b;
                put(
                    &mut d,
                    t + p,
                    42,
                    if in_bar % 2 == 0 && p == 0 { 50 } else { 42 },
                );
                for (k, &o) in offs.iter().enumerate() {
                    let o = if straight(t + p) { pair / 2 } else { o };
                    let final_off = last && k + 1 == offs.len();
                    if final_off && in_bar == beats_per_bar - 1 && bar_no % 4 == 3 {
                        put(&mut d, t + p + o, 46, 38);
                    } else {
                        put(
                            &mut d,
                            t + p + o,
                            42,
                            32 + ((i * 7 + p / pair.max(1)) % 9) as u8,
                        );
                    }
                }
                p += pair;
            }
            hits += 1;
            i += 1;
        }
        bar_no += 1;
    }
    extra.push(d);
    // Tape wobble: a slow, slight pitch drift (about ±12 cents), scaled to each channel's
    // pitch-bend range: a song that widens the range (often to 12 semitones) would otherwise
    // get six times the drift, close to a semitone.
    let mut wobbled = Vec::new();
    for c in 0..16u8 {
        if c == gm::DRUM_CHANNEL
            || m.has_pitch_bend[c as usize]
            || !m.notes.iter().any(|n| n.ch == c)
        {
            continue;
        }
        wobbled.push(c);
        let ti = m.note_track[c as usize]
            .unwrap_or(0)
            .min(m.tracks.len() - 1);
        let phase = c as f64 * 0.7;
        let amp = 500.0 * 2.0 / m.bend_range(c);
        let mut t = 0u64;
        while t <= end {
            let secs = t as f64 * m.us_at(t) / 1e6 / m.ppq as f64;
            let v = 8192.0 + amp * (std::f64::consts::TAU * 0.6 * secs + phase).sin();
            m.tracks[ti].push(Ev {
                tick: t,
                order: ORDER_CONTROL,
                kind: TrackEventKind::Midi {
                    channel: u4::new(c),
                    message: MidiMessage::PitchBend {
                        bend: PitchBend(u14::new(v.round() as u16)),
                    },
                },
            });
            t += m.ms(200.0, t).max(1.0) as u64;
        }
        m.tracks[ti].push(Ev {
            tick: end + 1,
            order: ORDER_CONTROL,
            kind: TrackEventKind::Midi {
                channel: u4::new(c),
                message: MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(8192)),
                },
            },
        });
    }
    // Room: some reverb, a darker tone.
    for c in 0..16u8 {
        if c != gm::DRUM_CHANNEL && m.notes.iter().any(|n| n.ch == c) {
            m.map_controller(c, 91, 65, |v| v.max(65));
            m.map_controller(c, 74, 45, |v| v.min(45));
        }
    }
    // The tempo is applied by `finish`, after any performance. Two numbers can differ: the
    // song's tempo (the file's, as --tempo sets it, in quarter notes) and the drum beat's (half
    // of it with a half-time beat).
    let song_from = main_bpm(m);
    let song_bpm = if options.keep_tempo {
        song_from
    } else {
        song_from * speed
    };
    let drum_bpm = song_bpm * m.ppq as f64 / unit as f64;
    summary.push(format!(
        "Lo-fi: the song at {:.0} BPM{}{}, {}, soft, {} beats of drums{}{}, tape wobble on {} channel{}, reverb 65, darker tone (brightness 45)",
        song_bpm,
        if options.keep_tempo {
            " (the tempo you chose)".to_string()
        } else if (song_bpm - song_from).abs() < 0.5 {
            " (as written)".to_string()
        } else {
            format!(" (from {song_from:.0})")
        },
        if feel.is_empty() {
            String::new()
        } else {
            format!(", a {feel} drum beat at {drum_bpm:.0} BPM")
        },
        if lilt.is_empty() { format!("swung ({swung} notes)") } else { lilt.to_string() },
        hits,
        if sevenths > 0 { format!(", {sevenths} chords given a seventh") } else { String::new() },
        if bass_notes > 0 { format!(", a bass line ({bass_notes} notes)") } else { String::new() },
        wobbled.len(),
        if wobbled.len() == 1 { "" } else { "s" }
    ));
    extra
}

/// The root of the most likely triad in each segment.
fn chord_roots(notes: &[N], len: u64, end: u64) -> Vec<Option<u8>> {
    let n = (end / len.max(1) + 1) as usize;
    let mut w = vec![[0u64; 12]; n];
    for x in notes.iter().filter(|x| x.ch != gm::DRUM_CHANNEL) {
        let mut seg = (x.start / len) as usize;
        while seg < n && (seg as u64) * len < x.end {
            let s0 = seg as u64 * len;
            w[seg][(x.key % 12) as usize] += x.end.min(s0 + len) - x.start.max(s0);
            seg += 1;
        }
    }
    w.iter()
        .map(|pc| {
            if pc.iter().all(|&v| v == 0) {
                return None;
            }
            (0..12u8).max_by_key(|&r| {
                let s = pc[r as usize] * 2
                    + pc[((r + 7) % 12) as usize]
                    + pc[((r + 4) % 12) as usize].max(pc[((r + 3) % 12) as usize]);
                (s, std::cmp::Reverse(r))
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Loudness

/// Estimated loudness in dB (relative): an energy average over 400 ms windows, ignoring silence
/// and passages more than 10 dB below the average (like broadcast loudness meters).
pub fn loudness(bytes: &[u8]) -> Result<Option<f64>> {
    let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let m = Model::read(&smf, 1)?;
    Ok(window_levels(&m).map(|(l, _, _)| l))
}

/// (song loudness, window length in seconds, per-window power), from notes, volume and
/// expression.
fn window_levels(m: &Model) -> Option<(f64, f64, Vec<f64>)> {
    if m.notes.is_empty() {
        return None;
    }
    // Seconds at each tick.
    let mut marks: Vec<(u64, f64)> = Vec::new();
    let mut secs = 0.0;
    let mut last = 0u64;
    let mut us = 500_000.0;
    for &(t, u) in &m.tempo {
        secs += (t - last) as f64 * us / 1e6 / m.ppq as f64;
        marks.push((t, secs));
        last = t;
        us = u as f64;
    }
    let to_secs = |t: u64| -> f64 {
        let i = marks.partition_point(|x| x.0 <= t).saturating_sub(1);
        let (t0, s0) = marks[i];
        let u = m.tempo[i].1 as f64;
        s0 + (t - t0) as f64 * u / 1e6 / m.ppq as f64
    };
    // Volume and expression at any time, per channel.
    let mut cc: HashMap<(u8, u8), Vec<(u64, u8)>> = HashMap::new();
    for t in &m.tracks {
        for e in t {
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::Controller { controller, value },
            } = e.kind
                && matches!(controller.as_int(), 7 | 11)
            {
                cc.entry((channel.as_int(), controller.as_int()))
                    .or_default()
                    .push((e.tick, value.as_int()));
            }
        }
    }
    for v in cc.values_mut() {
        v.sort_by_key(|x| x.0);
    }
    let level = |ch: u8, c: u8, t: u64, default: u8| -> f64 {
        let v = cc
            .get(&(ch, c))
            .and_then(|l| l.iter().take_while(|x| x.0 <= t).last().map(|x| x.1))
            .unwrap_or(default);
        (v as f64 / 127.0).powi(2)
    };
    const WIN: f64 = 0.4;
    let total = to_secs(m.end());
    let n = (total / WIN).ceil() as usize + 1;
    let mut power = vec![0.0f64; n];
    for x in &m.notes {
        let amp = (x.vel as f64 / 127.0).powi(2)
            * level(x.ch, 7, x.start, 100)
            * level(x.ch, 11, x.start, 127);
        let p = amp * amp;
        let (a, b) = (to_secs(x.start), to_secs(x.end).min(to_secs(x.start) + 1.0));
        let (wa, wb) = ((a / WIN) as usize, ((b / WIN) as usize).min(n - 1));
        for w in power.iter_mut().take(wb + 1).skip(wa) {
            *w += p;
        }
    }
    let max = power.iter().cloned().fold(0.0, f64::max);
    if max <= 0.0 {
        return None;
    }
    let audible: Vec<f64> = power.iter().cloned().filter(|&p| p > max * 1e-4).collect();
    let mean = audible.iter().sum::<f64>() / audible.len() as f64;
    let gated: Vec<f64> = audible
        .iter()
        .cloned()
        .filter(|&p| p >= mean * 0.1)
        .collect();
    let l = 10.0 * (gated.iter().sum::<f64>() / gated.len() as f64).log10();
    Some((l, WIN, power))
}

/// The common level `--normalize` aims for: ten notes at velocity 90 and volume 100 sounding
/// together, about a full piano texture played fairly strongly. Typical MIDI files sit within a
/// few decibels of it.
pub fn reference_level() -> f64 {
    let amp = (90.0f64 / 127.0).powi(2) * (100.0f64 / 127.0).powi(2);
    10.0 * (10.0 * amp * amp).log10()
}

/// Brings a song to the common loudness, by each channel's volume (CC 7) and, where volume runs
/// out, its notes' velocity. With `compress`, also evens out loud and soft passages (2:1).
pub fn normalize(bytes: &[u8], options: &NormalizeOptions) -> Result<Arranged> {
    let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let mut m = Model::read(&smf, 1)?;
    let Some((l, win, power)) = window_levels(&m) else {
        return Ok(Arranged {
            smf: bytes.to_vec(),
            summary: vec![],
            softer: Softer::default(),
        });
    };
    let mut summary = Vec::new();
    if options.compress {
        // Even out: each note moves halfway toward the song's level (from its 2 s neighbourhood),
        // by at most 12 dB.
        let per = (2.0 / win).round().max(1.0) as usize;
        let smooth: Vec<f64> = (0..power.len())
            .map(|i| {
                let (a, b) = (
                    i.saturating_sub(per / 2),
                    (i + per / 2 + 1).min(power.len()),
                );
                let p = power[a..b].iter().sum::<f64>() / (b - a) as f64;
                if p > 0.0 { 10.0 * p.log10() } else { l }
            })
            .collect();
        let mut marks: Vec<(u64, f64)> = Vec::new();
        let (mut secs, mut last, mut us) = (0.0, 0u64, 500_000.0);
        for &(t, u) in &m.tempo {
            secs += (t - last) as f64 * us / 1e6 / m.ppq as f64;
            marks.push((t, secs));
            last = t;
            us = u as f64;
        }
        for x in m.notes.iter_mut() {
            let i = marks.partition_point(|y| y.0 <= x.start).saturating_sub(1);
            let s = marks[i].1
                + (x.start - marks[i].0) as f64 * m.tempo[i].1 as f64 / 1e6 / m.ppq as f64;
            let d = smooth[((s / win) as usize).min(smooth.len() - 1)];
            let change = (-(d - l) * 0.5).clamp(-12.0, 12.0);
            x.vel = (x.vel as f64 * 10f64.powf(change / 40.0))
                .round()
                .clamp(1.0, 127.0) as u8;
        }
        summary.push("Loudness evened out within the song (2:1)".to_string());
    }
    let gain_db = (reference_level() - l).clamp(-30.0, 30.0);
    let g = 10f64.powf(gain_db / 40.0);
    let chans: Vec<u8> = (0..16u8)
        .filter(|&c| m.notes.iter().any(|n| n.ch == c))
        .collect();
    let mut residual = [1.0f64; 16];
    for &c in &chans {
        // Where volume would pass 127, the notes make up the rest.
        let want_max = cc_max(&m, c) as f64 * g;
        if want_max > 127.0 {
            residual[c as usize] = want_max / 127.0;
        }
        m.map_controller(c, 7, 100, |v| (v as f64 * g).round().min(127.0) as u8);
    }
    for x in m.notes.iter_mut() {
        let r = residual[x.ch as usize];
        if r > 1.0 {
            x.vel = (x.vel as f64 * r).round().clamp(1.0, 127.0) as u8;
        }
    }
    summary.push(format!(
        "Loudness: {} {:.1} dB to the common level",
        if gain_db >= 0.0 { "raised" } else { "lowered" },
        gain_db.abs()
    ));
    Ok(Arranged {
        smf: m.write(Vec::new())?,
        summary,
        softer: Softer::default(),
    })
}

/// The highest volume (CC 7) a channel uses, counting General MIDI's default of 100 if it
/// plays before setting one.
fn cc_max(m: &Model, ch: u8) -> u8 {
    let first_note = m
        .notes
        .iter()
        .filter(|n| n.ch == ch)
        .map(|n| n.start)
        .min()
        .unwrap_or(0);
    let mut max: Option<u8> = None;
    let mut early = false;
    for t in &m.tracks {
        for e in t {
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::Controller { controller, value },
            } = e.kind
                && channel.as_int() == ch
                && controller.as_int() == 7
            {
                max = Some(max.unwrap_or(0).max(value.as_int()));
                early |= e.tick <= first_note;
            }
        }
    }
    let max = max.unwrap_or(100);
    if early { max } else { max.max(100) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    /// Notes: (channel, start, length, key, velocity) at 480 PPQ, with programs and a tempo.
    fn file(bpm: f64, programs: &[(u8, u8)], notes: &[(u8, u64, u64, u8, u8)]) -> Vec<u8> {
        file_in((4, 4), bpm, programs, notes)
    }

    fn file_in(
        (num, den): (u8, u8),
        bpm: f64,
        programs: &[(u8, u8)],
        notes: &[(u8, u64, u64, u8, u8)],
    ) -> Vec<u8> {
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(bpm));
        t0.push(0, EventKind::time_signature(num, den));
        let mut t1 = Track::default();
        for &(ch, p) in programs {
            t1.push(0, EventKind::Channel(vec![0xC0 | ch, p]));
        }
        for &(ch, s, len, key, vel) in notes {
            t1.push(s, EventKind::Channel(vec![0x90 | ch, key, vel]));
            t1.push(s + len, EventKind::Channel(vec![0x80 | ch, key, 0]));
        }
        sort_track(&mut t1, true);
        write(&[t0, t1], 480)
    }

    fn song_info(bytes: &[u8]) -> crate::song::Song {
        crate::song::Song::from_smf_bytes(bytes, "x").unwrap()
    }

    /// A high melody over chords, with a distortion guitar, drums with crashes, at 120 BPM.
    fn high_song() -> Vec<u8> {
        let mut n = Vec::new();
        for bar in 0..8u64 {
            let t = bar * 1920;
            for k in 0..4u64 {
                n.push((0, t + k * 480, 480, 84 + ((bar + k) % 5) as u8, 110));
            }
            for key in [60u8, 64, 67] {
                n.push((1, t, 1920, key, 100));
            }
            n.push((2, t, 960, 40, 100));
            n.push((9, t, 120, 49, 120));
            n.push((9, t + 480, 120, 38, 110));
        }
        file(120.0, &[(0, 1), (1, 0), (2, 30)], &n)
    }

    /// Arrangement plus its tempo, as the pipeline does with no performance mode.
    fn full(bytes: &[u8], o: &ArrangeOptions) -> (Vec<u8>, Vec<String>) {
        let a = arrange(bytes, o).unwrap();
        let f = finish(&a.smf, o, &a.softer).unwrap();
        (f.smf, a.summary.into_iter().chain(f.summary).collect())
    }

    #[test]
    fn relax_wander_by_section() {
        // Sections A (C major tune), B (a different tune), A again, B again; 8 bars each,
        // separated by a rest so they read as phrases.
        let mut n = Vec::new();
        let tune_a = [60u8, 64, 67, 72, 67, 64, 62, 60];
        let tune_b = [69u8, 70, 73, 75, 73, 70, 66, 63];
        for (s, tune) in [tune_a, tune_b, tune_a, tune_b].iter().enumerate() {
            let base = s as u64 * 8 * 1920;
            for bar in 0..8u64 {
                for (k, key) in tune.iter().enumerate().take(if bar == 7 { 2 } else { 8 }) {
                    n.push((0, base + bar * 1920 + k as u64 * 240, 240, *key, 90));
                }
            }
        }
        let f = file(100.0, &[(0, 0)], &n);
        let tempo_in = |bytes: &[u8], bar: u64| -> u32 {
            let smf = Smf::parse(bytes).unwrap();
            let mut tick = 0u64;
            let mut us = 0;
            for e in &smf.tracks[0] {
                tick += e.delta.as_int() as u64;
                if let TrackEventKind::Meta(MetaMessage::Tempo(t)) = e.kind
                    && tick <= bar * 1920
                {
                    us = t.as_int();
                }
            }
            us
        };
        // Default (1): only the gentle drift, the same as before this setting existed.
        let (d1, s1) = full(&f, &opts(Style::Relax));
        assert!(!s1.iter().any(|l| l.starts_with("Tempo:")), "{s1:?}");
        // Stronger: each section has its own pace, and the repeats match their originals.
        let strong = ArrangeOptions {
            relax_wander: 3.0,
            ..opts(Style::Relax)
        };
        let (d3, s3) = full(&f, &strong);
        assert!(
            s3.iter()
                .any(|l| l.contains("4 sections (2 kinds of material)")),
            "{s3:?}"
        );
        let (a1, b1, a2, b2) = (
            tempo_in(&d3, 4),
            tempo_in(&d3, 12),
            tempo_in(&d3, 20),
            tempo_in(&d3, 28),
        );
        let rel = |x: u32, y: u32| (x as f64 / y as f64 - 1.0).abs();
        // Bars 4/20 and 12/28 sit at the same point of the gentle 8-bar drift.
        assert!(
            rel(a1, a2) < 0.002 && rel(b1, b2) < 0.002,
            "repeats share a pace: {a1} {a2} {b1} {b2}"
        );
        assert!(rel(a1, b1) > 0.05, "A and B differ: {a1} vs {b1}");
        // 0: steady.
        let (d0, _) = full(
            &f,
            &ArrangeOptions {
                relax_wander: 0.0,
                ..opts(Style::Relax)
            },
        );
        assert_eq!(tempo_in(&d0, 4), tempo_in(&d0, 12));
        let _ = d1;
    }

    /// Notes as (channel, start tick, key, velocity), after the arrangement.
    fn played(bytes: &[u8]) -> Vec<(u8, u64, u8, u8)> {
        let smf = Smf::parse(bytes).unwrap();
        let m = Model::read(&smf, 1).unwrap();
        m.notes
            .iter()
            .map(|n| (n.ch, n.start, n.key, n.vel))
            .collect()
    }

    /// 16 bars at 120 BPM: a varied tune (channel 1), an eighth-note figure that follows the
    /// chords (2), and a bass (3).
    fn tune_over_a_figure() -> Vec<(u8, u64, u64, u8, u8)> {
        let tune = [72u8, 76, 74, 79, 77, 72, 81, 79, 76, 71, 74, 72, 69];
        let mut n = Vec::new();
        for bar in 0..16u64 {
            let (t, root) = (bar * 1920, [48u8, 53, 55, 48][bar as usize % 4]);
            for k in 0..3 {
                let len = [960, 480, 480][((k + bar) % 3) as usize];
                let at: u64 = (0..k)
                    .map(|j| [960, 480, 480][((j + bar) % 3) as usize])
                    .sum();
                let key = tune[((bar * 3 + k) * 5 % 13) as usize];
                n.push((0, t + at, len - 20, key, 100));
            }
            for k in 0..8u64 {
                let key = root + [0u8, 7, 12, 7][k as usize % 4];
                n.push((1, t + k * 240, 200, key, 100));
            }
            n.push((2, t, 1900, root - 12, 100));
        }
        n
    }

    #[test]
    fn a_repeating_figure_is_softened_under_the_tune() {
        for style in [Style::Relax, Style::Lofi] {
            let f = file(120.0, &[(0, 73), (1, 0), (2, 33)], &tune_over_a_figure());
            let kept = ArrangeOptions {
                soften_repeats: false,
                ..opts(style)
            };
            let (soft, summary) = full(&f, &opts(style));
            let (loud, plain) = full(&f, &kept);
            assert!(
                summary.iter().any(|l| l.contains("on channel 2")),
                "{summary:?}"
            );
            assert!(!plain.iter().any(|l| l.starts_with("Repeating")));
            let bar = 1920 * (Model::read(&Smf::parse(&soft).unwrap(), 1).unwrap().ppq / 480);
            let (soft, loud) = (played(&soft), played(&loud));
            assert_eq!(soft.len(), loud.len());
            for (s, l) in soft.iter().zip(&loud) {
                let share = s.3 as f64 / l.3 as f64;
                if s.0 == 1 && s.1 >= 3 * bar {
                    assert!((share - 0.75).abs() < 0.02, "{style:?}: {s:?} {l:?}");
                } else if s.0 != 1 || s.1 < bar / 2 {
                    assert_eq!(
                        s, l,
                        "{style:?}: the tune, the bass and the first time through"
                    );
                }
            }
        }
    }

    #[test]
    fn a_figure_with_no_tune_over_it_or_too_short_is_left_alone() {
        let softened = |n: &[(u8, u64, u64, u8, u8)]| {
            let f = file(120.0, &[(0, 73), (1, 0), (2, 33)], n);
            let a = arrange(&f, &opts(Style::Relax)).unwrap();
            a.summary.iter().any(|l| l.starts_with("Repeating"))
        };
        let all = tune_over_a_figure();
        assert!(softened(&all));
        let alone: Vec<_> = all.iter().copied().filter(|n| n.0 != 0).collect();
        assert!(!softened(&alone), "nothing to make way for");
        // Two bars of the figure: 4.7 seconds at relax's pace.
        let short: Vec<_> = all
            .iter()
            .copied()
            .filter(|n| n.0 != 1 || n.1 < 2 * 1920)
            .collect();
        assert!(!softened(&short), "under five seconds");
    }

    #[test]
    fn softening_survives_a_performance() {
        let f = file(120.0, &[(0, 73), (1, 24), (2, 33)], &tune_over_a_figure());
        let mean = |soften_repeats: bool| {
            let options = crate::song::LoadOptions {
                arrange: Some(ArrangeOptions {
                    soften_repeats,
                    ..opts(Style::Relax)
                }),
                perform: Some(crate::perform::PerformOptions {
                    style: crate::perform::Style::Live,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let (bytes, _) = crate::song::transform(&f, &options).unwrap();
            let notes = played(&bytes);
            let later: Vec<f64> = notes
                .iter()
                .filter(|n| n.0 == 1)
                .skip(32)
                .map(|n| n.3 as f64)
                .collect();
            later.iter().sum::<f64>() / later.len() as f64
        };
        let share = mean(true) / mean(false);
        assert!((share - 0.75).abs() < 0.02, "{share}");
    }

    /// The channels playing in each bar of a lo-fi arrangement of three parts, besides drums.
    fn lofi_parts(programs: &[(u8, u8)], notes: &[(u8, u64, u64, u8, u8)]) -> Vec<BTreeSet<u8>> {
        let options = ArrangeOptions {
            max_parts: MaxParts::Most(3),
            ..opts(Style::Lofi)
        };
        let a = arrange(&file(120.0, programs, notes), &options).unwrap();
        let mut bars = vec![BTreeSet::new(); 16];
        for n in played(&a.smf).iter().filter(|n| n.0 != 9) {
            bars[(n.1 / 1920) as usize].insert(n.0);
        }
        bars
    }

    #[test]
    fn a_moving_line_stays_over_harmony_and_held_effects() {
        // The tune, figure and bass; from bar 5, the tune in harmony on two more parts, and a
        // long reverse cymbal.
        let mut n = tune_over_a_figure();
        let tune: Vec<_> = n.iter().filter(|x| x.0 == 0).copied().collect();
        for (ch, below) in [(3u8, 4u8), (4, 9)] {
            let later = tune.iter().filter(|x| x.1 >= 4 * 1920);
            n.extend(later.map(|x| (ch, x.1, x.2, x.3 - below, 90)));
        }
        n.extend([4u64, 10].map(|bar| (5, bar * 1920, 4 * 1920, 60, 127)));
        let programs = [(0, 73), (1, 46), (2, 33), (3, 68), (4, 71), (5, 119)];
        for (bar, on) in lofi_parts(&programs, &n).iter().enumerate() {
            assert_eq!(on, &BTreeSet::from([0, 1, 2]), "bar {bar}");
        }
    }

    #[test]
    fn a_part_already_playing_carries_on_when_others_come_in() {
        // At bar 9, a pad and a second figure come in.
        let mut n = tune_over_a_figure();
        for bar in 8..16u64 {
            n.push((3, bar * 1920, 1900, 64, 110));
            for k in 0..4u64 {
                n.push((
                    4,
                    bar * 1920 + k * 480 + 240,
                    200,
                    67 + (k % 2) as u8 * 3,
                    110,
                ));
            }
        }
        let programs = [(0, 73), (1, 46), (2, 33), (3, 48), (4, 11)];
        for (bar, on) in lofi_parts(&programs, &n).iter().enumerate() {
            assert!(on.contains(&1), "bar {bar}: {on:?}");
        }
    }

    #[test]
    fn a_written_out_echo_stays_with_its_part() {
        // The tune passed on to two more channels, two and four beats later, over a figure and
        // bass: more channels than may play at once, but one instrument.
        let mut n = tune_over_a_figure();
        let tune: Vec<_> = n.iter().filter(|x| x.0 == 0).copied().collect();
        for (ch, later, vel) in [(3u8, 960, 80), (4, 1920, 60)] {
            let on = tune.iter().filter(|x| x.1 < 15 * 1920);
            n.extend(on.map(|x| (ch, x.1 + later, x.2, x.3, vel)));
        }
        let programs = [(0, 81), (1, 46), (2, 33), (3, 81), (4, 81)];
        for (bar, on) in lofi_parts(&programs, &n).iter().enumerate().skip(1) {
            assert_eq!(on, &BTreeSet::from([0, 1, 2, 3, 4]), "bar {bar}");
        }
    }

    #[test]
    fn parts_sharing_a_loop_are_not_both_echoes() {
        // One loop on two channels, half a beat apart, so each has the other's notes before it.
        let mut n = Vec::new();
        for k in 0..120u64 {
            let key = [62u8, 58, 55, 57, 50, 57][k as usize % 6];
            n.push((0, k * 240, 220, key, 100));
            n.push((1, k * 240 + 120, 100, key, 100));
        }
        for bar in 0..15u64 {
            for (ch, key) in [(2u8, 36u8), (3, 70), (4, 74), (5, 77)] {
                n.push((ch, bar * 1920, 1900, key, 100));
            }
        }
        let programs = [(0, 11), (1, 11), (2, 33), (3, 48), (4, 48), (5, 48)];
        for (bar, on) in lofi_parts(&programs, &n).iter().enumerate().take(15) {
            assert!(on.contains(&0), "bar {bar}: {on:?}");
        }
    }

    #[test]
    fn a_part_cut_off_fades_out() {
        // A pad plays throughout; from bar 9 another part takes up the tune, louder and higher.
        let mut n = tune_over_a_figure();
        for x in &mut n {
            if x.0 == 0 {
                x.4 = 70;
            }
        }
        for bar in 0..16u64 {
            for k in 0..4u64 {
                n.push((3, bar * 1920 + k * 480, 440, 64, 60));
            }
            for k in (0..4u64).filter(|_| bar >= 8) {
                let key = 79 + ((bar * 5 + k * k * 3) % 11) as u8;
                n.push((4, bar * 1920 + k * 480 + 240, 440, key, 127));
            }
        }
        let programs = [(0, 73), (1, 46), (2, 33), (3, 48), (4, 11)];
        let options = ArrangeOptions {
            max_parts: MaxParts::Most(4),
            soften_repeats: false,
            ..opts(Style::Lofi)
        };
        let a = arrange(&file(120.0, &programs, &n), &options).unwrap();
        // Which part gives way is the rule's business; whichever it is, it recedes.
        let m = Model::read(&Smf::parse(&a.smf).unwrap(), 1).unwrap();
        let softer: Vec<(u8, u64, f64)> = (m.notes.iter())
            .filter(|n| n.key <= HIGH.0)
            .map(|n| {
                (
                    n.ch,
                    n.start,
                    a.softer.level(n.ch, n.key, n.start as f64 / m.ppq as f64),
                )
            })
            .filter(|x| x.2 < 1.0)
            .collect();
        assert!(!softer.is_empty(), "{:?}", a.summary);
        assert!(softer.iter().all(|x| x.0 == softer[0].0), "{softer:?}");
        assert!(softer.windows(2).all(|w| w[1].2 <= w[0].2), "{softer:?}");
        let (first, last) = (softer[0].1, softer[softer.len() - 1].1);
        assert!(first >= 8 * 1920 && last < first + 2 * 1920, "{softer:?}");
        assert!(
            !m.notes
                .iter()
                .any(|n| n.ch == softer[0].0 && n.start > last)
        );
    }

    #[test]
    fn a_line_moving_against_the_tune_is_not_its_shadow() {
        // Two parts in the tune's rhythm, one moving with it and one against it, and room for one.
        let mut n = tune_over_a_figure();
        let tune: Vec<_> = n.iter().filter(|x| x.0 == 0).copied().collect();
        n.extend(tune.iter().map(|x| (3, x.1, x.2, x.3 - 4, 100)));
        n.extend(tune.iter().map(|x| (4, x.1, x.2, 135 - x.3, 80)));
        let programs = [(0, 73), (1, 46), (2, 33), (3, 68), (4, 71)];
        let options = ArrangeOptions {
            max_parts: MaxParts::Most(4),
            ..opts(Style::Lofi)
        };
        let a = arrange(&file(120.0, &programs, &n), &options).unwrap();
        let on: BTreeSet<u8> = played(&a.smf).iter().map(|x| x.0).collect();
        assert_eq!(on, BTreeSet::from([0, 1, 2, 4, 9]));
    }

    #[test]
    fn automatic_makes_room_for_an_orchestras_top_line() {
        // The tune over a loud, busy band; in the second song, quiet high notes that three more
        // instruments pass between them.
        let song = |high: bool| {
            let mut n = tune_over_a_figure();
            for x in n.iter_mut().filter(|x| x.0 == 1) {
                x.3 -= 12; // below the top line
            }
            for bar in 0..16u64 {
                for (ch, off) in [(3u8, 0u64), (4, 120), (5, 240)] {
                    for k in 0..4u64 {
                        let key = 46 + ch + ((bar * ch as u64 + k * k) % 7) as u8;
                        n.push((ch, bar * 1920 + k * 480 + off, 400, key, 120));
                    }
                }
                for k in (0..4u64).filter(|_| high) {
                    let key = 86 + ((bar * 5 + k * k * 3) % 11) as u8;
                    n.push((6 + (bar / 2 % 3) as u8, bar * 1920 + k * 480, 460, key, 30));
                }
            }
            let programs = [73, 46, 33, 48, 48, 48, 73, 72, 68];
            let programs: Vec<(u8, u8)> = (0u8..).zip(programs).collect();
            let a = arrange(&file(120.0, &programs, &n), &opts(Style::Relax)).unwrap();
            let high = played(&a.smf)
                .iter()
                .filter(|x| (6..9).contains(&x.0))
                .count();
            (high, a.summary.join("\n"))
        };
        let (_, says) = song(false);
        assert!(says.contains("at most 4 at once, besides drums"), "{says}");
        assert!(!says.contains("chosen for this song"), "{says}");
        let (high, says) = song(true);
        assert_eq!(high, 64, "{says}");
        assert!(
            says.contains("of its highest notes") || says.contains("Every instrument stays"),
            "{says}"
        );
    }

    #[test]
    fn lofi_eases_high_notes_and_relax_does_not() {
        // One part climbs two octaves from D5; another doubles its top note.
        let mut n: Vec<_> = (0..9u64)
            .map(|k| (0u8, k * 480, 440u64, 74 + 3 * k as u8, 100u8))
            .collect();
        n.push((1, 8 * 480, 440, 98, 100));
        let f = file(120.0, &[(0, 73), (1, 72)], &n);
        let vel = |style| {
            let options = ArrangeOptions {
                keep_octave: true,
                ..opts(style)
            };
            let a = arrange(&f, &options).unwrap();
            let a = finish(&a.smf, &options, &a.softer).unwrap();
            let mut v: Vec<(u64, u8)> =
                (Model::read(&Smf::parse(&a.smf).unwrap(), 1).unwrap().notes)
                    .iter()
                    .filter(|n| n.ch == 0)
                    .map(|n| (n.start, n.vel))
                    .collect();
            v.sort_unstable();
            v.into_iter().map(|x| x.1).collect::<Vec<u8>>()
        };
        let relax = vel(Style::Relax);
        assert!(relax.iter().all(|&v| v == relax[0]), "{relax:?}");
        let lofi = vel(Style::Lofi);
        assert_eq!(lofi[0], 75, "D5 itself is left alone: {lofi:?}");
        assert!(lofi.windows(2).all(|w| w[1] < w[0]), "{lofi:?}");
        // 75 × 0.5, and less again for being doubled.
        assert_eq!(lofi[8], (75.0 * 0.5 * 2f64.powf(-0.25)).round() as u8);
    }

    #[test]
    fn fewer_parts_play_at_once() {
        // The tune, figure and bass, with four more parts: the tune doubled, and three pads.
        let mut n = tune_over_a_figure();
        let doubled: Vec<_> = n.iter().filter(|x| x.0 == 0).copied().collect();
        n.extend(doubled.iter().map(|x| (3, x.1, x.2, x.3 - 12, 60)));
        for (ch, key) in [(4u8, 60u8), (5, 64), (6, 67)] {
            n.extend((0..16u64).map(|bar| (ch, bar * 1920, 1900, key, 50 + ch)));
        }
        let programs: Vec<(u8, u8)> = [73, 0, 33, 48, 48, 48, 48]
            .iter()
            .enumerate()
            .map(|(c, &p)| (c as u8, p))
            .collect();
        let f = file(120.0, &programs, &n);
        for (style, parts, most) in [
            (Style::Relax, MaxParts::Most(4), 4),
            (Style::Lofi, MaxParts::Most(3), 3),
            (Style::Relax, MaxParts::Most(2), 2),
            (Style::Relax, MaxParts::All, 7),
        ] {
            let a = arrange(
                &f,
                &ArrangeOptions {
                    max_parts: parts,
                    ..opts(style)
                },
            )
            .unwrap();
            let notes = played(&a.smf);
            for bar in 0..16u64 {
                let on: BTreeSet<u8> = notes
                    .iter()
                    .filter(|x| x.0 != 9 && x.1 / 1920 == bar)
                    .map(|x| x.0)
                    .collect();
                assert_eq!(on.len(), most, "{style:?} {parts:?} bar {bar}: {on:?}");
                assert!(on.contains(&0) && on.contains(&2), "tune and bass: {on:?}");
                assert!(most == 7 || !on.contains(&3), "the double goes: {on:?}");
            }
            let says = a.summary.iter().any(|l| l.starts_with("Fewer instruments"));
            assert_eq!(says, parts != MaxParts::All, "{:?}", a.summary);
        }
    }

    fn opts(style: Style) -> ArrangeOptions {
        ArrangeOptions::new(style)
    }

    #[test]
    fn relax_wander_keeps_runs_at_tempo() {
        // Six different sections, each: two bars of held notes, then two bars of 16th-note runs.
        let mut n = Vec::new();
        for sec in 0..6u64 {
            let base = sec * 4 * 1920;
            let root = 60 + (sec * 5 % 12) as u8;
            for bar in 0..2u64 {
                n.push((0, base + bar * 1920, 1900, root + 7 * (bar as u8 % 2), 80));
            }
            for k in 0..32u64 {
                n.push((
                    0,
                    base + 2 * 1920 + k * 120,
                    120,
                    root + [0u8, 2, 4, 7][k as usize % 4],
                    80,
                ));
            }
            // A rest ends each section's phrase.
            n.retain(|x: &(u8, u64, u64, u8, u8)| {
                !(x.1 >= base + 4 * 1920 - 240 && x.1 < base + 4 * 1920)
            });
        }
        let f = file(100.0, &[(0, 0)], &n);
        let o1 = opts(Style::Relax);
        let o3 = ArrangeOptions {
            relax_wander: 3.0,
            ..opts(Style::Relax)
        };
        let (b1, _) = full(&f, &o1);
        let (b3, s3) = full(&f, &o3);
        assert!(
            s3.iter().any(|l| l.contains("runs stay near tempo")),
            "{s3:?}"
        );
        let us_at = |bytes: &[u8], tick: u64| -> f64 {
            let smf = Smf::parse(bytes).unwrap();
            let mut t = 0u64;
            let mut us = 500_000u32;
            for e in &smf.tracks[0] {
                t += e.delta.as_int() as u64;
                if t > tick {
                    break;
                }
                if let TrackEventKind::Meta(MetaMessage::Tempo(x)) = e.kind {
                    us = x.as_int();
                }
            }
            us as f64
        };
        let ratio = |tick: u64| us_at(&b3, tick) / us_at(&b1, tick);
        let mut slow_sections = 0;
        for sec in 0..6u64 {
            let base = sec * 4 * 1920;
            let held = ratio(base + 1920 + 240);
            if held > 1.03 {
                slow_sections += 1;
                for k in [4u64, 12, 20] {
                    let run = ratio(base + 2 * 1920 + k * 120);
                    assert!(
                        run < 1.025,
                        "section {sec}: held notes {held:.3} slower, but its run is {run:.3}"
                    );
                }
            }
        }
        assert!(slow_sections >= 1, "some section is slower");
    }

    #[test]
    fn relax_tone_settings() {
        let cc74 = |o: &ArrangeOptions| -> Vec<u8> {
            let a = arrange(&high_song(), o).unwrap();
            song_info(&a.smf)
                .messages
                .iter()
                .filter(|m| m.msg[0] & 0xF0 == 0xB0 && m.msg[1] == 74)
                .map(|m| m.msg[2])
                .collect()
        };
        let reverb = |o: &ArrangeOptions| -> Vec<u8> {
            let a = arrange(&high_song(), o).unwrap();
            song_info(&a.smf)
                .messages
                .iter()
                .filter(|m| m.msg[0] & 0xF0 == 0xB0 && m.msg[1] == 91)
                .map(|m| m.msg[2])
                .collect()
        };
        let default = opts(Style::Relax);
        assert!(!cc74(&default).is_empty() && cc74(&default).iter().all(|&v| v == 58));
        assert!(
            cc74(&ArrangeOptions {
                relax_brightness: None,
                ..opts(Style::Relax)
            })
            .is_empty()
        );
        assert!(reverb(&default).iter().all(|&v| v == 85));
        assert!(
            reverb(&ArrangeOptions {
                relax_reverb: 50,
                ..opts(Style::Relax)
            })
            .iter()
            .all(|&v| v == 50)
        );
    }

    #[test]
    fn relax_is_softer_slower_lower_and_calmer() {
        let (bytes, summary) = full(&high_song(), &opts(Style::Relax));
        let a = Arranged {
            smf: bytes,
            summary,
            softer: Softer::default(),
        };
        let s = song_info(&a.smf);
        let before = song_info(&high_song());
        assert!(
            a.summary.iter().any(|l| l.contains("moved down an octave")),
            "{:?}",
            a.summary
        );
        assert!(
            s.duration_us as f64 > before.duration_us as f64 * 1.12,
            "slower"
        );
        let vels: Vec<u8> = s
            .messages
            .iter()
            .filter(|m| m.msg[0] & 0xF0 == 0x90 && m.msg[2] > 0)
            .map(|m| m.msg[2])
            .collect();
        assert!(vels.iter().all(|&v| v <= 76), "soft");
        assert!(
            !s.messages
                .iter()
                .any(|m| m.msg[0] == 0x99 && m.msg[1] == 49),
            "no crash cymbals"
        );
        assert!(
            s.messages.iter().any(|m| m.msg == [0xC0, 0]),
            "bright piano → grand"
        );
        assert!(
            s.messages.iter().any(|m| m.msg == [0xC2, 24]),
            "distortion guitar → nylon"
        );
        // The melody moved down; the bass (channel 3, low) stayed.
        assert!(
            s.messages
                .iter()
                .any(|m| m.msg[0] == 0x90 && m.msg[1] == 72)
        );
        assert!(
            s.messages
                .iter()
                .any(|m| m.msg[0] == 0x92 && m.msg[1] == 40)
        );
        assert!(s.info.tempo_changes > 20, "wandering tempo");
        let keep = arrange(
            &high_song(),
            &ArrangeOptions {
                keep_octave: true,
                keep_instruments: true,
                ..opts(Style::Relax)
            },
        )
        .unwrap();
        let k = song_info(&keep.smf);
        assert!(
            k.messages.iter().any(|m| m.msg == [0xC0, 1]),
            "instruments kept"
        );
        assert!(
            k.messages
                .iter()
                .any(|m| m.msg[0] == 0x90 && m.msg[1] == 84),
            "octave kept"
        );
    }

    #[test]
    fn lofi_adds_a_groove() {
        // A fast song (180 BPM) with no bass and held chords: half-time at 90.
        let mut n = Vec::new();
        for bar in 0..8u64 {
            let t = bar * 1920;
            for key in [60u8, 64, 67] {
                n.push((1, t, 1900, key, 90));
            }
            for k in 0..8u64 {
                n.push((0, t + k * 240, 240, 76 + (k % 3) as u8, 100));
            }
        }
        let f = file(180.0, &[(0, 0), (1, 48)], &n);
        let (bytes, summary) = full(&f, &opts(Style::Lofi));
        let a = Arranged {
            smf: bytes,
            summary,
            softer: Softer::default(),
        };
        let s = song_info(&a.smf);
        assert!(
            a.summary
                .iter()
                .any(|l| l
                    .contains("the song at 180 BPM (as written), a half-time drum beat at 90 BPM")),
            "{:?}",
            a.summary
        );
        assert!(
            a.summary.iter().any(|l| l.contains("a bass line")),
            "{:?}",
            a.summary
        );
        assert!(
            a.summary
                .iter()
                .any(|l| l.contains("chords given a seventh")),
            "{:?}",
            a.summary
        );
        let drums: Vec<u8> = s
            .messages
            .iter()
            .filter(|m| m.msg[0] == 0x99 && m.msg[2] > 0)
            .map(|m| m.msg[1])
            .collect();
        assert!(drums.contains(&36) && drums.contains(&37) && drums.contains(&42));
        assert!(
            s.messages.iter().any(|m| m.msg == [0xC0, 4]),
            "electric piano"
        );
        assert!(s.messages.iter().any(|m| m.msg[0] == 0xE0), "tape wobble");
        // 180 BPM with a half-time beat is already 90 drum BPM, so the tempo stays.
        assert!(
            (s.info.first_tempo_bpm.unwrap() - 180.0).abs() < 1.0,
            "{:?}",
            s.info.first_tempo_bpm
        );
        // B, the major seventh of C, added to the chord.
        assert!(
            s.messages
                .iter()
                .any(|m| m.msg[0] == 0x91 && m.msg[2] > 0 && m.msg[1] % 12 == 11)
        );
        // A slow song is pulled up into the lo-fi range.
        let slow = arrange(&file(60.0, &[], &n), &opts(Style::Lofi)).unwrap();
        assert!(
            slow.summary
                .iter()
                .any(|l| l.contains("the song at 70 BPM (from 60)")),
            "{:?}",
            slow.summary
        );
    }

    #[test]
    fn lofi_swings_eighths_and_keeps_the_music_s_own_lilt() {
        let onsets = |a: &Arranged, ch: u8| -> Vec<u64> {
            song_info(&a.smf)
                .messages
                .iter()
                .filter(|m| m.msg[0] == 0x90 | ch && m.msg[2] > 0)
                .map(|m| m.at_us)
                .collect()
        };
        // A fast song (180 BPM, half-time beat) in straight eighths: the off-beat eighths
        // swing; the quarter beats stay where they are (they used to be pushed late, the
        // swing landing a level too high).
        let n: Vec<_> = (0..32u64).map(|k| (0u8, k * 240, 240, 72, 90)).collect();
        let a = arrange(&file(180.0, &[], &n), &opts(Style::Lofi)).unwrap();
        let on = onsets(&a, 0);
        let beat = 60_000_000u64 / 180;
        assert!(on.iter().any(|&t| t.abs_diff(beat) < 100), "beat 2 on time");
        assert!(
            on.iter()
                .any(|&t| t.abs_diff(beat / 2 + beat * 8 / 100) < 300),
            "off-beat eighth swung"
        );
        assert!(!on.iter().any(|&t| t.abs_diff(beat * 116 / 100) < 300));
        // The hi-hat plays the same swung eighths.
        let hats = onsets(&a, 9);
        assert!(
            hats.iter()
                .any(|&t| t.abs_diff(beat / 2 + beat * 8 / 100) < 300)
        );
        // A shuffle written as dotted eighth + sixteenth gets no second swing.
        let sh: Vec<_> = (0..16u64)
            .flat_map(|b| [(0u8, b * 480, 360, 72, 90), (0, b * 480 + 360, 120, 74, 90)])
            .collect();
        let a = arrange(&file(100.0, &[], &sh), &opts(Style::Lofi)).unwrap();
        assert!(
            a.summary
                .iter()
                .any(|l| l.contains("already shuffled, no swing added")),
            "{:?}",
            a.summary
        );
        // 6/8 at 200 quarter notes a minute is 133 dotted-quarter beats: not half-time, and
        // its eighths in threes get hi-hats in threes, no swing.
        let c: Vec<_> = (0..48u64).map(|k| (0u8, k * 240, 240, 72, 90)).collect();
        let a = arrange(&file_in((6, 8), 200.0, &[], &c), &opts(Style::Lofi)).unwrap();
        assert!(
            a.summary
                .iter()
                .any(|l| l
                    .contains("the song at 135 BPM (from 200), compound meter, no swing added")),
            "{:?}",
            a.summary
        );
        let q = 60_000_000u64 / 200; // a quarter note
        let hats = onsets(&a, 9);
        assert!(
            hats.iter().any(|&t| t.abs_diff(q / 2) < 300),
            "an eighth into the beat"
        );
        assert!(
            hats.iter().any(|&t| t.abs_diff(q) < 300),
            "two eighths into the beat"
        );
    }

    #[test]
    fn lofi_follows_meter_changes_and_swings_sixteenths() {
        let at = |a: &Arranged, ch: u8, key: Option<u8>| -> Vec<u64> {
            song_info(&a.smf)
                .messages
                .iter()
                .filter(|m| {
                    m.msg[0] == 0x90 | ch && m.msg[2] > 0 && key.is_none_or(|k| m.msg[1] == k)
                })
                .map(|m| m.at_us)
                .collect()
        };
        // 4/4, one bar of 7/8, then 4/4 again: the kick keeps landing on each bar's first beat.
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(100.0));
        t0.push(0, EventKind::time_signature(4, 4));
        t0.push(1920, EventKind::time_signature(7, 8));
        t0.push(1920 + 1680, EventKind::time_signature(4, 4));
        let mut t1 = Track::default();
        for k in 0..30u64 {
            t1.push(k * 240, EventKind::Channel(vec![0x90, 72, 90]));
            t1.push(k * 240 + 200, EventKind::Channel(vec![0x80, 72, 0]));
        }
        sort_track(&mut t1, true);
        let a = arrange(&write(&[t0, t1], 480), &opts(Style::Lofi)).unwrap();
        let q = 600_000u64; // a quarter note at 100 BPM
        let kicks = at(&a, 9, Some(36));
        let after = 4 * q + q * 7 / 2; // the bar after the 7/8 bar
        assert!(
            kicks.iter().any(|&t| t.abs_diff(after) < 500),
            "kick on the downbeat after the 7/8 bar: {kicks:?}"
        );
        assert!(!kicks.iter().any(|&t| t.abs_diff(after + q / 2) < 500));
        // Sixteenth notes throughout: the sixteenths swing, the eighths stay on the beat.
        let n: Vec<_> = (0..64u64).map(|k| (0u8, k * 120, 120, 72, 90)).collect();
        let a = arrange(&file(100.0, &[], &n), &opts(Style::Lofi)).unwrap();
        let on = at(&a, 0, None);
        assert!(
            on.iter().any(|&t| t.abs_diff(q / 2) < 300),
            "the eighth on time"
        );
        let swung = q / 4 + q / 2 * 8 / 100;
        assert!(
            on.iter().any(|&t| t.abs_diff(swung) < 300),
            "the sixteenth swung"
        );
        // A loose chord on the off-beat swings as one chord: its late note (30 ticks after the
        // off-beat, outside the tolerance) moves with the one beside it.
        let mut n: Vec<_> = (0..16u64).map(|k| (0u8, k * 480, 200, 60, 90)).collect();
        n.extend((0..16u64).flat_map(|k| {
            [
                (0u8, k * 480 + 252, 200, 64, 90),
                (1, k * 480 + 270, 200, 67, 90),
            ]
        }));
        let a = arrange(&file(100.0, &[], &n), &opts(Style::Lofi)).unwrap();
        let e = at(&a, 0, Some(64))[0];
        let g = at(&a, 1, Some(67))[0];
        assert!(g > e && g - e < q / 20, "still together: {e} {g}");
    }

    #[test]
    fn lofi_swings_a_run_of_sixteenths_evenly_in_an_eighth_note_song() {
        // Eighth notes throughout, with one beat of four sixteenths in every other bar (too
        // few to make it a sixteenth-note song): the eighths swing, and the run stays even.
        let mut n: Vec<(u8, u64, u64, u8, u8)> = Vec::new();
        for bar in 0..8u64 {
            for k in 0..8u64 {
                let t = bar * 1920 + k * 240;
                if bar % 2 == 1 && (k == 4 || k == 5) {
                    continue; // beat 3 of odd bars: sixteenths instead
                }
                n.push((0, t, 200, 72, 90));
            }
            if bar % 2 == 1 {
                for s16 in 0..4u64 {
                    n.push((0, bar * 1920 + 960 + s16 * 120, 100, 74, 90));
                }
            }
        }
        let a = arrange(&file(100.0, &[], &n), &opts(Style::Lofi)).unwrap();
        let on: Vec<u64> = song_info(&a.smf)
            .messages
            .iter()
            .filter(|m| m.msg[0] == 0x90 && m.msg[2] > 0)
            .map(|m| m.at_us)
            .collect();
        let q = 600_000u64;
        // An ordinary beat: the off-beat eighth is late (swung).
        assert!(on.iter().any(|&t| t.abs_diff(q / 2 + q * 8 / 100) < 1000));
        // The run in bar 2, beat 3: its second and fourth sixteenths a little late, its
        // middle note (the off-beat eighth) on time, so the gaps stay close.
        let beat = 4 * q + 2 * q;
        let run: Vec<u64> = on
            .iter()
            .copied()
            .filter(|&t| t >= beat && t < beat + q - q / 8)
            .collect();
        assert_eq!(run.len(), 4, "{run:?}");
        assert!(
            run[2].abs_diff(beat + q / 2) < 1000,
            "the middle of the run on time"
        );
        let gaps: Vec<u64> = run.windows(2).map(|w| w[1] - w[0]).collect();
        let (lo, hi) = (*gaps.iter().min().unwrap(), *gaps.iter().max().unwrap());
        assert!(hi * 10 < lo * 14, "no stumble: {gaps:?}");
    }

    #[test]
    fn lofi_wobble_respects_the_bend_range_and_a_chosen_tempo_wins() {
        let n: Vec<_> = (0..16u64).map(|k| (0u8, k * 480, 400, 72, 90)).collect();
        let widest_bend = |bytes: &[u8]| -> u16 {
            song_info(bytes)
                .messages
                .iter()
                .filter(|m| m.msg[0] == 0xE0)
                .map(|m| ((m.msg[2] as u16) << 7 | m.msg[1] as u16).abs_diff(8192))
                .max()
                .unwrap()
        };
        let plain = arrange(&file(100.0, &[], &n), &opts(Style::Lofi)).unwrap();
        // The same song with its bend range set to 12 semitones (registered parameter 0).
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(100.0));
        t0.push(0, EventKind::time_signature(4, 4));
        let mut t1 = Track::default();
        for (c, v) in [(101u8, 0u8), (100, 0), (6, 12), (38, 0)] {
            t1.push(0, EventKind::Channel(vec![0xB0, c, v]));
        }
        for &(_, st, len, key, vel) in &n {
            t1.push(st, EventKind::Channel(vec![0x90, key, vel]));
            t1.push(st + len, EventKind::Channel(vec![0x80, key, 0]));
        }
        sort_track(&mut t1, true);
        let wide = arrange(&write(&[t0, t1], 480), &opts(Style::Lofi)).unwrap();
        // About ±12 cents either way: six times fewer bend steps over a 12-semitone range.
        let (p, w) = (widest_bend(&plain.smf), widest_bend(&wide.smf));
        assert!((495..=500).contains(&p), "{p}");
        assert!((80..=86).contains(&w), "{w}");
        // A tempo chosen with --tempo is kept.
        let o = ArrangeOptions {
            keep_tempo: true,
            ..opts(Style::Lofi)
        };
        let (bytes, summary) = full(&file(120.0, &[], &n), &o);
        assert!((song_info(&bytes).info.first_tempo_bpm.unwrap() - 120.0).abs() < 0.5);
        assert!(
            summary
                .iter()
                .any(|l| l.contains("the song at 120 BPM (the tempo you chose)")),
            "{summary:?}"
        );
    }

    #[test]
    fn normalize_brings_songs_to_one_level() {
        let soft = file(
            100.0,
            &[],
            &(0..32u64)
                .map(|i| (0u8, i * 480, 480, 60 + (i % 5) as u8, 35u8))
                .collect::<Vec<_>>(),
        );
        let mut dense = Vec::new();
        for i in 0..32u64 {
            for k in [48u8, 55, 60, 64, 67, 72] {
                dense.push((0u8, i * 480, 480, k, 120u8));
            }
        }
        let loud = file(100.0, &[], &dense);
        let (ls, ll) = (
            loudness(&soft).unwrap().unwrap(),
            loudness(&loud).unwrap().unwrap(),
        );
        assert!(
            ll - ls > 20.0,
            "very different to start: {ls:.1} vs {ll:.1}"
        );
        let ns = normalize(&soft, &NormalizeOptions::default()).unwrap();
        let nl = normalize(&loud, &NormalizeOptions::default()).unwrap();
        let (a, b) = (
            loudness(&ns.smf).unwrap().unwrap(),
            loudness(&nl.smf).unwrap().unwrap(),
        );
        assert!(
            (a - reference_level()).abs() < 1.5 && (b - reference_level()).abs() < 1.5,
            "{a:.1} {b:.1} vs {:.1}",
            reference_level()
        );
        assert!(nl.summary[0].starts_with("Loudness: lowered"));
        // Compression narrows a song's swings.
        let mut swing = Vec::new();
        for i in 0..64u64 {
            swing.push((
                0u8,
                i * 480,
                480,
                60u8,
                if (i / 16) % 2 == 0 { 30u8 } else { 120 },
            ));
        }
        let sw = file(100.0, &[], &swing);
        let c = normalize(&sw, &NormalizeOptions { compress: true }).unwrap();
        let vels = |b: &[u8]| -> (u8, u8) {
            let v: Vec<u8> = song_info(b)
                .messages
                .iter()
                .filter(|m| m.msg[0] == 0x90 && m.msg[2] > 0)
                .map(|m| m.msg[2])
                .collect();
            (*v.iter().min().unwrap(), *v.iter().max().unwrap())
        };
        let (lo, hi) = vels(&c.smf);
        assert!(
            (hi as f64 / lo as f64) < 120.0 / 30.0,
            "evened out: {lo}–{hi}"
        );
    }
}
