// SPDX-License-Identifier: GPL-3.0-or-later
//! Records what a keyboard sends while it plays a song (or while someone plays it) into a
//! Standard MIDI File.
//!
//! When a Yamaha keyboard plays a User song it sends, in order:
//! 1. when the song is selected: All Sound Off on the song's channels, then each channel's
//!    setup (bank, program, pitch-bend range, reverb, chorus, pan...);
//! 2. Start (`FA`), then MIDI clock (`F8`, 24 per beat) with the notes;
//! 3. Stop (`FC`) at the end, or when Stop is pressed.
//!
//! The recorder keeps the setup seen before Start so the file sounds the same, records from
//! Start to Stop (or a second Start), and uses the clock to place notes on the beat grid with
//! the song's real tempo, so bars line up in GarageBand and other editors. MIDI doesn't carry
//! the time signature; it's an option (4/4 by default).

use anyhow::{Result, bail};
use std::time::{Duration, Instant};

use crate::PPQ;
use crate::gm;
use crate::smf_writer::{EventKind, Track, sort_track, write};

#[derive(Debug, Clone)]
pub struct RecorderOptions {
    /// Begin at Start (`FA`/`FB`). Otherwise begin at the first note played.
    pub wait_for_start: bool,
    /// End at Stop (`FC`) or a second Start.
    pub stop_on_stop: bool,
    /// End after this long without notes, once something has been played.
    pub silence_timeout: Option<Duration>,
    pub time_signature: (u8, u8),
    /// Tempo for the file when the keyboard sends no clock.
    pub fallback_bpm: f64,
    pub title: String,
    pub source: String,
}

impl Default for RecorderOptions {
    fn default() -> Self {
        Self {
            wait_for_start: true,
            stop_on_stop: true,
            silence_timeout: None,
            time_signature: (4, 4),
            fallback_bpm: 120.0,
            title: "Recording".into(),
            source: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Waiting,
    Recording,
    Done,
}

/// The result of a recording.
#[derive(Debug, Clone)]
pub struct Recording {
    pub smf: Vec<u8>,
    pub notes: usize,
    pub duration: Duration,
    pub bars: f64,
    /// Tempo from the clock: first value and the number of changes.
    pub tempo: Option<(f64, usize)>,
    pub summary: Vec<String>,
}

/// Splits a byte stream into complete messages, handling running status, SysEx that arrives in
/// pieces, and real-time bytes in the middle of other messages.
#[derive(Default)]
pub struct MessageParser {
    current: Vec<u8>,
    running: Option<u8>,
    in_sysex: bool,
}

impl MessageParser {
    pub fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(Vec<u8>)) {
        for &b in bytes {
            if b >= 0xF8 {
                emit(vec![b]); // real-time: may appear anywhere
                continue;
            }
            if self.in_sysex {
                if b == 0xF7 {
                    self.current.push(b);
                    self.in_sysex = false;
                    emit(std::mem::take(&mut self.current));
                    continue;
                } else if b & 0x80 == 0 {
                    self.current.push(b);
                    continue;
                }
                // A status byte ends an unterminated SysEx; drop it.
                self.in_sysex = false;
                self.current.clear();
            }
            if b == 0xF0 {
                self.in_sysex = true;
                self.current = vec![b];
                self.running = None;
                continue;
            }
            if b & 0x80 != 0 {
                self.current = vec![b];
                self.running = if b < 0xF0 { Some(b) } else { None };
            } else if self.current.is_empty() {
                match self.running {
                    Some(s) => self.current = vec![s, b],
                    None => continue, // stray data byte
                }
            } else {
                self.current.push(b);
            }
            let status = self.current[0];
            if let Some(n) = crate::messages::data_len(status) {
                if self.current.len() == n + 1 {
                    emit(std::mem::take(&mut self.current));
                }
            } else {
                self.current.clear(); // undefined status
            }
        }
    }
}

pub struct Recorder {
    options: RecorderOptions,
    status: Status,
    parser: MessageParser,
    /// Setup messages seen before recording began.
    setup: Vec<Vec<u8>>,
    start: Option<Instant>,
    end: Option<Instant>,
    events: Vec<(Instant, Vec<u8>)>,
    clocks: Vec<Instant>,
    last_note: Option<Instant>,
}

const MAX_SETUP: usize = 4096;

impl Recorder {
    pub fn new(options: RecorderOptions) -> Self {
        Recorder {
            options,
            status: Status::Waiting,
            parser: MessageParser::default(),
            setup: Vec::new(),
            start: None,
            end: None,
            events: Vec::new(),
            clocks: Vec::new(),
            last_note: None,
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn notes(&self) -> usize {
        self.events.iter().filter(|(_, m)| is_note_on(m)).count()
    }

    /// Feeds bytes received at time `t`. Returns the new status.
    pub fn feed(&mut self, t: Instant, bytes: &[u8]) -> Status {
        let mut msgs = Vec::new();
        self.parser.feed(bytes, |m| msgs.push(m));
        for m in msgs {
            self.handle(t, m);
        }
        self.status
    }

    /// Checks the silence timeout. Call regularly.
    pub fn tick(&mut self, now: Instant) -> Status {
        if self.status == Status::Recording
            && let (Some(limit), Some(last)) = (self.options.silence_timeout, self.last_note)
            && now.duration_since(last) >= limit
        {
            self.end = Some(last + Duration::from_secs(1));
            self.status = Status::Done;
        }
        self.status
    }

    fn handle(&mut self, t: Instant, m: Vec<u8>) {
        if self.status == Status::Done {
            return;
        }
        match m[0] {
            0xF8 => {
                if self.status == Status::Recording {
                    self.clocks.push(t);
                }
            }
            0xFA | 0xFB => match self.status {
                Status::Waiting if self.options.wait_for_start => self.begin(t),
                Status::Recording if self.options.wait_for_start && self.options.stop_on_stop => {
                    self.finish_at(t)
                }
                _ => {}
            },
            0xFC => {
                if self.status == Status::Recording && self.options.stop_on_stop {
                    self.finish_at(t);
                }
            }
            0x80..=0xF0 => match self.status {
                Status::Waiting => {
                    if !self.options.wait_for_start && is_note_on(&m) {
                        self.begin(t);
                        self.record(t, m);
                    } else if is_setup(&m) {
                        if self.setup.len() >= MAX_SETUP {
                            self.setup.remove(0);
                        }
                        self.setup.push(m);
                    }
                }
                Status::Recording => self.record(t, m),
                Status::Done => {}
            },
            _ => {} // active sensing, song position, tune request...
        }
    }

    fn begin(&mut self, t: Instant) {
        self.status = Status::Recording;
        self.start = Some(t);
    }

    fn finish_at(&mut self, t: Instant) {
        self.end = Some(t);
        self.status = Status::Done;
    }

    fn record(&mut self, t: Instant, m: Vec<u8>) {
        if m[0] & 0xE0 == 0x80 {
            self.last_note = Some(t);
        }
        self.events.push((t, m));
    }

    /// Builds the MIDI file. Works whether or not recording ended on its own.
    pub fn finish(mut self, now: Instant) -> Result<Recording> {
        let Some(start) = self.start else {
            bail!("nothing was recorded: the keyboard never sent Start or a note");
        };
        if self.notes() == 0 {
            bail!("nothing was recorded: no notes arrived between Start and Stop");
        }
        let end = self.end.unwrap_or_else(|| {
            self.last_note
                .map(|l| l + Duration::from_secs(1))
                .unwrap_or(now)
                .min(now)
        });
        let ppq = PPQ as f64;
        let (num, den) = self.options.time_signature;

        // Map real time to ticks: by the clock when there's enough of it, else by a fixed tempo.
        let clocks: Vec<Instant> = self
            .clocks
            .iter()
            .copied()
            .filter(|&c| c >= start && c <= end)
            .collect();
        let use_clock = clocks.len() >= 48;
        let ticks_per_clock = ppq / 24.0;
        let fallback = self.options.fallback_bpm.clamp(10.0, 400.0);
        let to_tick = |t: Instant| -> u64 {
            if use_clock {
                let c0 = clocks[0];
                if t <= c0 {
                    return 0;
                }
                let k = clocks.partition_point(|&c| c <= t) - 1;
                let interval = if k + 1 < clocks.len() {
                    clocks[k + 1].duration_since(clocks[k])
                } else {
                    let back = k.min(24);
                    clocks[k].duration_since(clocks[k - back]) / back as u32
                };
                let frac =
                    t.duration_since(clocks[k]).as_secs_f64() / interval.as_secs_f64().max(1e-6);
                ((k as f64 + frac) * ticks_per_clock).round() as u64
            } else {
                (t.duration_since(start).as_secs_f64() * fallback / 60.0 * ppq).round() as u64
            }
        };

        let mut conductor = Track::default();
        conductor.push(0, EventKind::track_name(&self.options.title));
        let mut note = String::from("Recorded by MIDI Player Piano");
        if !self.options.source.is_empty() {
            note.push_str(&format!(" from {}", self.options.source));
        }
        conductor.push(0, EventKind::text(0x01, &note));
        conductor.push(0, EventKind::time_signature(num, den));

        let mut summary = Vec::new();
        let mut tempo_result = None;
        if use_clock {
            let tempos = clock_tempos(&clocks);
            for (beat, bpm) in &tempos {
                conductor.push(*beat as u64 * PPQ as u64, EventKind::tempo_bpm(*bpm));
            }
            if let Some((_, first)) = tempos.first() {
                tempo_result = Some((*first, tempos.len() - 1));
                summary.push(if tempos.len() > 1 {
                    format!(
                        "Tempo {first} BPM from the keyboard's clock, with {} change(s)",
                        tempos.len() - 1
                    )
                } else {
                    format!("Tempo {first} BPM from the keyboard's clock")
                });
            }
        } else {
            conductor.push(0, EventKind::tempo_bpm(fallback));
            summary.push(format!(
                "No MIDI clock received, so the file uses {fallback} BPM and bars may not line up with the music. \
                 Pass --bpm with the song's tempo to fix that"
            ));
        }

        // Group by channel; SysEx goes in the conductor track.
        let mut channels: Vec<Track> = vec![Track::default(); 16];
        let mut has_notes = [false; 16];
        for m in &self.setup {
            if m[0] == 0xF0 {
                conductor.push(0, EventKind::SysEx(m.clone()));
            } else {
                channels[(m[0] & 0x0F) as usize].push(0, EventKind::Channel(m.clone()));
            }
        }
        let mut held = crate::messages::HeldNotes::default();
        let mut sysex = 0;
        for (t, m) in &self.events {
            let tick = to_tick(*t);
            if m[0] == 0xF0 {
                sysex += 1;
                conductor.push(tick, EventKind::SysEx(m.clone()));
            } else {
                let ch = (m[0] & 0x0F) as usize;
                if is_note_on(m) {
                    has_notes[ch] = true;
                }
                held.observe(m);
                channels[ch].push(tick, EventKind::Channel(m.clone()));
            }
        }
        let end_tick = to_tick(end).max(self.events.last().map(|(t, _)| to_tick(*t)).unwrap_or(0));
        for m in held.release_all() {
            if m[0] & 0xF0 == 0x80 {
                channels[(m[0] & 0x0F) as usize].push(end_tick, EventKind::Channel(m));
            }
        }
        conductor.push(end_tick, EventKind::text(0x06, "End"));

        let mut instruments = Vec::new();
        for ch in 0..16u8 {
            if !has_notes[ch as usize] {
                continue;
            }
            let mut track = std::mem::take(&mut channels[ch as usize]);
            if ch != gm::DRUM_CHANNEL && program_and_bank(&track).0.is_none() {
                // Without a program change, every app picks its own default sound (GarageBand
                // chose a guitar). Name the instrument explicitly.
                summary.push(format!(
                    "Channel {}: the keyboard didn't send its instrument, so the file uses Acoustic Grand Piano. \
                     To capture the real instrument, start `mpp record` before selecting the song on the keyboard",
                    ch + 1
                ));
                for (i, m) in [[0xB0 | ch, 0, 0], [0xB0 | ch, 32, 0]]
                    .into_iter()
                    .enumerate()
                {
                    track.events.insert(
                        i,
                        crate::smf_writer::TrackEvent {
                            tick: 0,
                            kind: EventKind::Channel(m.to_vec()),
                        },
                    );
                }
                track.events.insert(
                    2,
                    crate::smf_writer::TrackEvent {
                        tick: 0,
                        kind: EventKind::Channel(vec![0xC0 | ch, 0]),
                    },
                );
            } else {
                summary.push(format!(
                    "Channel {}: {}",
                    ch + 1,
                    describe_voice(ch, &track)
                ));
            }
            let name = format!("{} (Ch {})", voice_name(ch, &track), ch + 1);
            track.events.insert(
                0,
                crate::smf_writer::TrackEvent {
                    tick: 0,
                    kind: EventKind::track_name(&name),
                },
            );
            instruments.push(track);
        }
        // Standard layout: a tempo track (title, tempo, time signature, SysEx), then one track per
        // channel.
        let mut tracks = vec![conductor];
        tracks.extend(instruments);
        for t in &mut tracks {
            sort_track(t, false);
        }

        let notes = self.notes();
        let duration = end.duration_since(start);
        let bars = end_tick as f64 / (ppq * 4.0 * num as f64 / den.max(1) as f64);
        summary.insert(
            0,
            format!(
                "{notes} notes, {} long, {bars:.1} bars of {num}/{den}",
                crate::song::format_time(duration.as_micros() as u64)
            ),
        );
        if sysex + self.setup.iter().filter(|m| m[0] == 0xF0).count() > 0 {
            summary.push("Effect settings (SysEx) were saved too".into());
        }
        self.events.clear();
        Ok(Recording {
            smf: write(&tracks, PPQ),
            notes,
            duration,
            bars,
            tempo: tempo_result,
            summary,
        })
    }
}

fn is_note_on(m: &[u8]) -> bool {
    m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0
}

/// Whether a message seen before recording should be kept as setup: everything except notes and
/// the "all sound/notes off" the keyboard sends when a song is selected.
fn is_setup(m: &[u8]) -> bool {
    match m[0] & 0xF0 {
        0x80 | 0x90 | 0xA0 => false,
        0xB0 => !matches!(m.get(1), Some(120) | Some(123)),
        _ => true,
    }
}

/// Per-beat tempo from clock times: one value for each full beat (24 clocks), rounded to whole
/// BPM (keyboards set tempo in whole BPM). A change is only kept when the next beat agrees, so
/// USB timing jitter doesn't create spurious changes. Returns (beat index, BPM).
fn clock_tempos(clocks: &[Instant]) -> Vec<(usize, f64)> {
    let beats: Vec<f64> = (0..)
        .take_while(|b| 24 * (b + 1) < clocks.len())
        .map(|b| {
            let us = clocks[24 * (b + 1)]
                .duration_since(clocks[24 * b])
                .as_secs_f64()
                * 1e6;
            (60e6 / us.max(1.0)).round()
        })
        .collect();
    let mut out: Vec<(usize, f64)> = Vec::new();
    for (i, &bpm) in beats.iter().enumerate() {
        match out.last() {
            None => out.push((i, bpm)),
            Some(&(_, last))
                if (bpm - last).abs() >= 1.0
                    && beats
                        .get(i + 1)
                        .is_none_or(|&next| (next - bpm).abs() < 1.0) =>
            {
                out.push((i, bpm));
            }
            _ => {}
        }
    }
    out
}

fn program_and_bank(track: &Track) -> (Option<u8>, u8, u8) {
    let (mut program, mut msb, mut lsb) = (None, 0, 0);
    for e in &track.events {
        if let EventKind::Channel(m) = &e.kind {
            match (m[0] & 0xF0, m.get(1)) {
                (0xC0, Some(&p)) if program.is_none() => program = Some(p),
                (0xB0, Some(0)) if program.is_none() => msb = m[2],
                (0xB0, Some(32)) if program.is_none() => lsb = m[2],
                _ => {}
            }
        }
    }
    (program, msb, lsb)
}

fn voice_name(ch: u8, track: &Track) -> String {
    if ch == gm::DRUM_CHANNEL {
        return "Drums".into();
    }
    match program_and_bank(track).0 {
        Some(p) => gm::name(p).to_string(),
        None => "Piano".into(),
    }
}

fn describe_voice(ch: u8, track: &Track) -> String {
    let (program, msb, lsb) = program_and_bank(track);
    let name = voice_name(ch, track);
    match program {
        Some(p) if msb != 0 || lsb != 0 => format!(
            "{name} (program {}, bank MSB {msb} LSB {lsb}: the keyboard's own voice; other devices play the nearest General MIDI sound)",
            p + 1
        ),
        Some(p) => format!("{name} (program {})", p + 1),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use midly::{MetaMessage, Smf, TrackEventKind};

    fn ms(base: Instant, ms: f64) -> Instant {
        base + Duration::from_secs_f64(ms / 1000.0)
    }

    #[test]
    fn parser_handles_running_status_split_sysex_and_realtime() {
        let mut p = MessageParser::default();
        let mut out = Vec::new();
        p.feed(&[0x90, 60, 100, 62, 100, 0xF8, 0xB0, 7], |m| out.push(m));
        p.feed(&[100, 0xF0, 0x43, 0x10], |m| out.push(m));
        p.feed(&[0x4C, 0xF8, 0x00, 0xF7, 0xC3, 5], |m| out.push(m));
        assert_eq!(
            out,
            vec![
                vec![0x90, 60, 100],
                vec![0x90, 62, 100],
                vec![0xF8],
                vec![0xB0, 7, 100],
                vec![0xF8],
                vec![0xF0, 0x43, 0x10, 0x4C, 0x00, 0xF7],
                vec![0xC3, 5],
            ]
        );
    }

    /// Imitates a Yamaha User song: setup on channel 4 at selection, Start, clock at 100 BPM for
    /// four beats then 150 BPM, a note on each beat, Stop.
    #[test]
    fn records_user_song_with_clock_tempo_and_setup() {
        let base = Instant::now();
        let mut r = Recorder::new(RecorderOptions {
            title: "User song 1".into(),
            time_signature: (3, 4),
            ..Default::default()
        });
        for ch in 3..8u8 {
            r.feed(base, &[0xB0 | ch, 0x78, 0]);
        }
        r.feed(base, &[0xB3, 0x00, 0x00, 0xB3, 0x20, 0x70, 0xC3, 0x00]);
        r.feed(
            base,
            &[0xF0, 0x43, 0x10, 0x4C, 0x02, 0x01, 0x00, 0x01, 0x00, 0xF7],
        );
        r.feed(base, &[0x93, 50, 90]); // a note while waiting is ignored
        assert_eq!(r.status(), Status::Waiting);

        let start = 1000.0;
        r.feed(ms(base, start), &[0xFA]);
        assert_eq!(r.status(), Status::Recording);
        // 8 beats: 4 at 100 BPM (25 ms per clock), 4 at 150 BPM (16.667 ms per clock).
        let mut t = start + 1.0;
        let mut beat_times = Vec::new();
        for beat in 0..8 {
            let step = if beat < 4 { 25.0 } else { 1000.0 / 60.0 };
            for c in 0..24 {
                if c == 0 {
                    beat_times.push(t);
                }
                r.feed(ms(base, t), &[0xF8]);
                t += step;
            }
        }
        for (i, &bt) in beat_times.iter().enumerate() {
            r.feed(ms(base, bt + 0.3), &[0x93, 60 + i as u8, 100]);
            r.feed(ms(base, bt + 100.0), &[0x83, 60 + i as u8, 0]);
        }
        r.feed(ms(base, t), &[0xFC]);
        assert_eq!(r.status(), Status::Done);
        r.feed(ms(base, t + 10.0), &[0x93, 90, 90]); // after Stop: ignored

        let rec = r.finish(ms(base, t + 20.0)).unwrap();
        assert_eq!(rec.notes, 8);
        assert_eq!(rec.tempo, Some((100.0, 1)));

        let smf = Smf::parse(&rec.smf).unwrap();
        assert_eq!(smf.tracks.len(), 2); // tempo track + channel 4
        let mut tempos = Vec::new();
        let mut tick = 0u64;
        let mut has_sysex = false;
        let mut time_sig = None;
        for e in &smf.tracks[0] {
            tick += e.delta.as_int() as u64;
            match e.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => tempos.push((tick, us.as_int())),
                TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, ..)) => {
                    time_sig = Some((n, d))
                }
                TrackEventKind::SysEx(_) => has_sysex = true,
                _ => {}
            }
        }
        assert_eq!(tempos, vec![(0, 600_000), (4 * 480, 400_000)]);
        assert!(has_sysex);
        assert_eq!(time_sig, Some((3, 2)));

        let mut tick = 0u64;
        let mut on_ticks = Vec::new();
        let mut setup = Vec::new();
        for e in &smf.tracks[1] {
            tick += e.delta.as_int() as u64;
            match e.kind {
                TrackEventKind::Midi {
                    message: midly::MidiMessage::NoteOn { vel, .. },
                    ..
                } if vel > 0 => on_ticks.push(tick),
                TrackEventKind::Midi { message, .. } if tick == 0 => setup.push(message),
                _ => {}
            }
        }
        // Every note lands within a few ticks of its beat despite the tempo change.
        for (i, &t) in on_ticks.iter().enumerate() {
            assert!(
                (t as i64 - i as i64 * 480).abs() <= 6,
                "note {i} at tick {t}"
            );
        }
        assert!(
            setup.iter().any(
                |m| matches!(m, midly::MidiMessage::ProgramChange { program } if *program == 0)
            )
        );
        assert!(!setup.iter().any(|m| matches!(m, midly::MidiMessage::Controller { controller, .. } if *controller == 0x78)));
        assert!(
            rec.summary
                .iter()
                .any(|s| s.contains("Channel 4") && s.contains("LSB 112"))
        );
        assert!((rec.bars - 8.0 / 3.0).abs() < 0.1, "bars {}", rec.bars);
    }

    #[test]
    fn without_clock_uses_fallback_tempo_and_live_start() {
        let base = Instant::now();
        let mut r = Recorder::new(RecorderOptions {
            wait_for_start: false,
            silence_timeout: Some(Duration::from_secs(3)),
            fallback_bpm: 60.0,
            ..Default::default()
        });
        r.feed(ms(base, 0.0), &[0xC0, 40]);
        r.feed(ms(base, 500.0), &[0x90, 60, 100]);
        assert_eq!(r.status(), Status::Recording);
        r.feed(ms(base, 1500.0), &[0x90, 62, 100]); // held until the end
        assert_eq!(r.tick(ms(base, 3000.0)), Status::Recording);
        assert_eq!(r.tick(ms(base, 4600.0)), Status::Done);
        let rec = r.finish(ms(base, 5000.0)).unwrap();
        let smf = Smf::parse(&rec.smf).unwrap();
        let mut tick = 0;
        let mut ons = Vec::new();
        let mut offs = 0;
        for e in &smf.tracks[1] {
            tick += e.delta.as_int();
            if let TrackEventKind::Midi { message, .. } = e.kind {
                match message {
                    midly::MidiMessage::NoteOn { vel, .. } if vel > 0 => ons.push(tick),
                    midly::MidiMessage::NoteOff { .. } => offs += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(ons, vec![0, 480]); // 1 s at 60 BPM = 1 beat
        assert_eq!(offs, 2); // hanging notes released at the end
        assert!(rec.tempo.is_none());
        assert!(rec.summary.iter().any(|s| s.contains("No MIDI clock")));
    }

    #[test]
    fn missing_instrument_becomes_grand_piano() {
        let base = Instant::now();
        let mut r = Recorder::new(RecorderOptions::default());
        r.feed(ms(base, 0.0), &[0xFA, 0xB3, 0x78, 0x00, 0x93, 60, 90]);
        r.feed(ms(base, 500.0), &[0x83, 60, 0, 0xFC]);
        let rec = r.finish(ms(base, 600.0)).unwrap();
        let smf = Smf::parse(&rec.smf).unwrap();
        assert_eq!(smf.tracks.len(), 2);
        let first_program = smf.tracks[1].iter().find_map(|e| match e.kind {
            TrackEventKind::Midi {
                channel,
                message: midly::MidiMessage::ProgramChange { program },
            } => Some((channel.as_int(), program.as_int())),
            _ => None,
        });
        assert_eq!(first_program, Some((3, 0)));
        assert!(
            rec.summary
                .iter()
                .any(|s| s.contains("didn't send its instrument"))
        );
        let name = |t: usize| {
            smf.tracks[t].iter().find_map(|e| match e.kind {
                TrackEventKind::Meta(MetaMessage::TrackName(n)) => {
                    Some(String::from_utf8_lossy(n).into_owned())
                }
                _ => None,
            })
        };
        assert_eq!(name(0).as_deref(), Some("Recording"));
        assert_eq!(name(1).as_deref(), Some("Acoustic Grand Piano (Ch 4)"));
    }

    #[test]
    fn nothing_recorded_is_an_error() {
        let r = Recorder::new(RecorderOptions::default());
        assert!(r.finish(Instant::now()).is_err());
    }
}
