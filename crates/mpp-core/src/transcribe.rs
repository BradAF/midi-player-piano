// SPDX-License-Identifier: GPL-3.0-or-later
//! Transcribes a MIDI file into MusicXML sheet music.
//!
//! - Note times are rounded to a grid (16th notes by default).
//! - Each channel becomes a part. Parts with plenty of notes both above and below middle C get
//!   two staves (treble and bass), split at middle C.
//! - Each staff is one voice: notes that start together form a chord, and a chord lasts until the
//!   next one starts (gaps of up to a beat are absorbed rather than written as rests). Long
//!   notes under a moving melody are therefore shortened, which suits melodies and simple
//!   accompaniment.
//! - Notes are split at barlines and into written values (dotted where possible) and tied.
//! - The key signature is taken from the file or estimated from the notes; the tempo and time
//!   signature from the file (4/4 if missing).
//!
//! The result is a starting point to tidy in a notation app such as MuseScore.

use anyhow::{Result, anyhow, bail};
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::gm;

#[derive(Debug, Clone)]
pub struct TranscribeOptions {
    /// Shortest note: 4 (quarter), 8, 16 (default) or 32.
    pub grid: u32,
    /// Time signature to use instead of the file's.
    pub time_signature: Option<(u8, u8)>,
    pub title: Option<String>,
    /// The title if neither `title` nor the file gives one (e.g. the file's name).
    pub fallback_title: Option<String>,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            grid: 16,
            time_signature: None,
            title: None,
            fallback_title: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Transcription {
    pub xml: String,
    pub summary: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct RawNote {
    start: u64,
    end: u64,
    key: u8,
    vel: u8,
}

#[derive(Debug, Clone)]
struct Measure {
    start: u64,
    len: u64,
    time: (u8, u8),
    show_time: bool,
}

/// One written element in a staff: a chord (keys) or a rest (no keys), with ties.
#[derive(Debug, Clone)]
struct Piece {
    keys: Vec<u8>,
    len: u64,
    tie_stop: bool,
    tie_start: bool,
}

pub fn transcribe(smf_bytes: &[u8], options: &TranscribeOptions) -> Result<Transcription> {
    let grid = match options.grid {
        4 | 8 | 16 | 32 => options.grid as u64,
        g => bail!("grid must be 4, 8, 16 or 32 (got {g})"),
    };
    let smf = Smf::parse(smf_bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let ppq = match smf.header.timing {
        Timing::Metrical(p) => p.as_int().max(1) as u64,
        Timing::Timecode(..) => bail!("MIDI files timed in SMPTE frames can't be transcribed"),
    };
    if smf.header.format == midly::Format::Sequential {
        bail!("format 2 MIDI files can't be transcribed");
    }
    // One grid unit in ticks; MusicXML divisions are units per quarter note.
    let unit = ppq as f64 * 4.0 / grid as f64;
    let q = |tick: u64| -> u64 { (tick as f64 / unit).round() as u64 };
    let divisions = grid / 4;

    // Collect notes, tempo, time and key signatures, instruments and the title.
    let mut notes: [Vec<RawNote>; 16] = Default::default();
    let mut open: BTreeMap<(u8, u8), Vec<(u64, u8)>> = BTreeMap::new();
    // Sustain pedal per channel: (tick, down).
    let mut pedal: [Vec<(u64, bool)>; 16] = Default::default();
    let mut tempos: BTreeMap<u64, f64> = BTreeMap::new();
    let mut times: BTreeMap<u64, (u8, u8)> = BTreeMap::new();
    let mut key_meta: Option<(i8, bool)> = None;
    let mut programs: [Option<u8>; 16] = [None; 16];
    let mut title: Option<String> = None;
    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        for e in track {
            tick += e.delta.as_int() as u64;
            match e.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel > 0 => {
                            open.entry((ch, key.as_int()))
                                .or_default()
                                .push((tick, vel.as_int()));
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            if let Some(starts) = open.get_mut(&(ch, key.as_int()))
                                && !starts.is_empty()
                            {
                                let (start, vel) = starts.remove(0);
                                notes[ch as usize].push(RawNote {
                                    start,
                                    end: tick,
                                    key: key.as_int(),
                                    vel,
                                });
                            }
                        }
                        MidiMessage::Controller { controller, value } if controller == 64 => {
                            pedal[ch as usize].push((tick, value >= 64));
                        }
                        MidiMessage::ProgramChange { program }
                            if programs[ch as usize].is_none() =>
                        {
                            programs[ch as usize] = Some(program.as_int());
                        }
                        _ => {}
                    }
                }
                TrackEventKind::Meta(MetaMessage::Tempo(t)) => {
                    tempos.insert(tick, 60_000_000.0 / t.as_int().max(1) as f64);
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, ..)) => {
                    times.insert(tick, (n.max(1), 1u8.checked_shl(d as u32).unwrap_or(4)));
                }
                TrackEventKind::Meta(MetaMessage::KeySignature(f, minor)) if key_meta.is_none() => {
                    key_meta = Some((f.clamp(-7, 7), minor));
                }
                TrackEventKind::Meta(MetaMessage::TrackName(n)) if ti == 0 && title.is_none() => {
                    let t = String::from_utf8_lossy(n).trim().to_string();
                    if !t.is_empty() {
                        title = Some(t);
                    }
                }
                _ => {}
            }
        }
        // Notes still held at the end of the track.
        for ((ch, key), starts) in std::mem::take(&mut open) {
            for (start, vel) in starts {
                notes[ch as usize].push(RawNote {
                    start,
                    end: tick.max(start + 1),
                    key,
                    vel,
                });
            }
        }
    }

    let mut summary = Vec::new();
    if !notes[gm::DRUM_CHANNEL as usize].is_empty() {
        summary.push("Drums (channel 10) aren't transcribed".to_string());
    }
    let channels: Vec<u8> = (0..16u8)
        .filter(|&c| c != gm::DRUM_CHANNEL && !notes[c as usize].is_empty())
        .collect();
    if channels.is_empty() {
        bail!("the file has no notes to transcribe (other than drums)");
    }

    // Quantize.
    let mut qnotes: BTreeMap<u8, Vec<RawNote>> = BTreeMap::new();
    let mut end_units = 0u64;
    for &ch in &channels {
        let mut v: Vec<RawNote> = notes[ch as usize]
            .iter()
            .map(|n| {
                let s = q(n.start);
                let e = q(n.end).max(s + 1);
                RawNote {
                    start: s,
                    end: e,
                    key: n.key,
                    vel: n.vel,
                }
            })
            .collect();
        v.sort_by_key(|n| (n.start, n.key));
        v.dedup_by_key(|n| (n.start, n.key));
        end_units = end_units.max(v.iter().map(|n| n.end).max().unwrap_or(0));
        qnotes.insert(ch, v);
    }

    // Measures, following time signature changes (applied at the next barline).
    let mut ts_changes: Vec<(u64, (u8, u8))> = match options.time_signature {
        Some(ts) => vec![(0, ts)],
        None => times.iter().map(|(&t, &ts)| (q(t), ts)).collect(),
    };
    if ts_changes.first().is_none_or(|(t, _)| *t > 0) {
        ts_changes.insert(0, (0, (4, 4)));
    }
    let mut measures = Vec::new();
    let mut pos = 0u64;
    let mut ts_index = 0;
    let mut current = ts_changes[0].1;
    while pos < end_units.max(1) {
        let mut changed = measures.is_empty();
        while ts_index + 1 < ts_changes.len() && ts_changes[ts_index + 1].0 <= pos {
            ts_index += 1;
            if ts_changes[ts_index].1 != current {
                current = ts_changes[ts_index].1;
                changed = true;
            }
        }
        let (n, d) = current;
        let len = (n as u64 * grid / d.max(1) as u64).max(1);
        measures.push(Measure {
            start: pos,
            len,
            time: current,
            show_time: changed,
        });
        pos += len;
    }
    let total = pos;

    // Key: from the file, or the major key whose scale covers the most note time.
    let (fifths, minor, estimated) = match key_meta {
        Some((f, m)) => (f, m, false),
        None => {
            let mut weight = [0u64; 12];
            for v in qnotes.values() {
                for n in v {
                    weight[(n.key % 12) as usize] += n.end - n.start;
                }
            }
            let best = (-6i8..=6)
                .max_by_key(|&f| {
                    let tonic = (f as i32 * 7).rem_euclid(12);
                    let covered: u64 = [0, 2, 4, 5, 7, 9, 11]
                        .iter()
                        .map(|s| weight[((tonic + s) % 12) as usize])
                        .sum();
                    (covered, std::cmp::Reverse(f.abs()))
                })
                .unwrap_or(0);
            (best, false, true)
        }
    };
    summary.push(format!(
        "Key: {}{}",
        key_name(fifths, minor),
        if estimated {
            " (estimated from the notes)"
        } else {
            ""
        }
    ));
    let (n0, d0) = measures[0].time;
    summary.push(format!(
        "{} bars of {n0}/{d0}, notes rounded to {}",
        measures.len(),
        grid_name(grid)
    ));

    // Write MusicXML.
    let title = options
        .title
        .clone()
        .or(title)
        .or_else(|| options.fallback_title.clone())
        .unwrap_or_else(|| "Untitled".into());
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\"?>\n");
    x.push_str("<!DOCTYPE score-partwise PUBLIC \"-//Recordare//DTD MusicXML 4.0 Partwise//EN\" \"http://www.musicxml.org/dtds/partwise.dtd\">\n");
    x.push_str("<score-partwise version=\"4.0\">\n");
    let _ = writeln!(x, "  <work><work-title>{}</work-title></work>", esc(&title));
    x.push_str("  <identification><encoding><software>MIDI Player Piano</software></encoding></identification>\n");
    // The parts: a piece for piano alone (up to four piano channels and nothing else, as
    // `--live` decides) is one piano part, each hand on its own staff; otherwise one part per
    // channel.
    let plans = plan_parts(
        &channels,
        &qnotes,
        &programs,
        !notes[gm::DRUM_CHANNEL as usize].is_empty(),
    );

    x.push_str("  <part-list>\n");
    for (i, plan) in plans.iter().enumerate() {
        let _ = writeln!(
            x,
            "    <score-part id=\"P{n}\"><part-name>{name}</part-name><score-instrument id=\"P{n}-I1\"><instrument-name>{name}</instrument-name></score-instrument><midi-instrument id=\"P{n}-I1\"><midi-channel>{c}</midi-channel><midi-program>{p}</midi-program></midi-instrument></score-part>",
            n = i + 1,
            name = esc(&plan.name),
            c = plan.channels[0] + 1,
            p = plan.program + 1
        );
    }
    x.push_str("  </part-list>\n");

    let tempo_at: Vec<(u64, f64)> = tempos.iter().map(|(&t, &b)| (q(t), b)).collect();
    for (i, plan) in plans.iter().enumerate() {
        let staves = &plan.staves;
        let grand = staves.len() == 2;
        // A transposing instrument reads its own key: a B♭ clarinet two sharps more.
        let part_fifths = plan
            .notation
            .map_or(fifths, |nt| written_fifths(fifths, nt.written));
        let laid: Vec<Vec<Vec<Piece>>> = staves
            .iter()
            .map(|s| layout(&s.notes, &measures, total, grid))
            .collect();
        let all: Vec<RawNote> = staves
            .iter()
            .flat_map(|s| s.notes.iter().copied())
            .collect();
        let dynamics = dynamics(&all, &measures);
        let clefs: Vec<Vec<Clef>> = staves.iter().map(|s| bar_clefs(s, &measures)).collect();
        let lines: Vec<Vec<Ottava>> = staves
            .iter()
            .zip(&clefs)
            .map(|(s, c)| ottavas(s, c, &measures))
            .collect();
        let pedal_marks = if plan.program < 8 {
            pedal_marks(&plan.channels, &pedal, &q, &measures)
        } else {
            PedalMarks::None
        };

        let _ = writeln!(x, "  <part id=\"P{}\">", i + 1);
        let mut last_tempo = None;
        for (mi, m) in measures.iter().enumerate() {
            let _ = writeln!(x, "    <measure number=\"{}\">", mi + 1);
            let clef_changes: Vec<usize> = (0..staves.len())
                .filter(|&si| mi > 0 && clefs[si][mi] != clefs[si][mi - 1])
                .collect();
            if mi == 0 || m.show_time || !clef_changes.is_empty() {
                x.push_str("      <attributes>");
                if mi == 0 {
                    let _ = write!(
                        x,
                        "<divisions>{divisions}</divisions><key><fifths>{part_fifths}</fifths><mode>{}</mode></key>",
                        if minor { "minor" } else { "major" }
                    );
                }
                if mi == 0 || m.show_time {
                    let _ = write!(
                        x,
                        "<time><beats>{}</beats><beat-type>{}</beat-type></time>",
                        m.time.0, m.time.1
                    );
                }
                for &si in &clef_changes {
                    if grand {
                        let _ = write!(
                            x,
                            "<clef number=\"{}\">{}</clef>",
                            si + 1,
                            clef_xml(clefs[si][mi])
                        );
                    } else {
                        let _ = write!(x, "<clef>{}</clef>", clef_xml(clefs[si][mi]));
                    }
                }
                if mi == 0 {
                    if grand {
                        x.push_str("<staves>2</staves>");
                        for (si, c) in clefs.iter().enumerate() {
                            let _ =
                                write!(x, "<clef number=\"{}\">{}</clef>", si + 1, clef_xml(c[0]));
                        }
                    } else {
                        let _ = write!(x, "<clef>{}</clef>", clef_xml(clefs[0][0]));
                    }
                    if let Some(nt) = plan.notation.filter(|nt| nt.written != 0) {
                        let _ = write!(
                            x,
                            "<transpose><diatonic>{}</diatonic><chromatic>{}</chromatic>{}</transpose>",
                            nt.diatonic,
                            nt.chromatic,
                            if nt.octave_change != 0 {
                                format!("<octave-change>{}</octave-change>", nt.octave_change)
                            } else {
                                String::new()
                            }
                        );
                    }
                }
                x.push_str("</attributes>\n");
            }
            if i == 0 {
                // Tempo marks in the first part, at the start of the bar they fall in.
                let bpm = tempo_at
                    .iter()
                    .take_while(|(t, _)| *t < m.start + m.len)
                    .last()
                    .map(|(_, b)| *b)
                    .or(if mi == 0 { Some(120.0) } else { None });
                if let Some(b) = bpm {
                    let rounded = (b * 10.0).round() / 10.0;
                    if last_tempo != Some(rounded) {
                        let _ = writeln!(
                            x,
                            "      <direction placement=\"above\"><direction-type><metronome><beat-unit>quarter</beat-unit><per-minute>{}</per-minute></metronome></direction-type><sound tempo=\"{}\"/></direction>",
                            rounded.round(),
                            rounded
                        );
                        last_tempo = Some(rounded);
                    }
                }
            }
            // Dynamics and hairpins, at the start of the bar, under the (top) staff.
            let staff_tag = if grand { "<staff>1</staff>" } else { "" };
            for mark in dynamics.iter().filter(|d| d.bar == mi) {
                match mark.kind {
                    Mark::Level(level) => {
                        let _ = writeln!(
                            x,
                            "      <direction placement=\"below\"><direction-type><dynamics><{}/></dynamics></direction-type>{staff_tag}<sound dynamics=\"{}\"/></direction>",
                            LEVELS[level].0,
                            (LEVELS[level].1 as f64 / 90.0 * 100.0).round()
                        );
                    }
                    Mark::Wedge(cresc) => {
                        let _ = writeln!(
                            x,
                            "      <direction placement=\"below\"><direction-type><wedge type=\"{}\"/></direction-type>{staff_tag}</direction>",
                            if cresc { "crescendo" } else { "diminuendo" }
                        );
                    }
                    Mark::WedgeEnd => {
                        let _ = writeln!(
                            x,
                            "      <direction placement=\"below\"><direction-type><wedge type=\"stop\"/></direction-type>{staff_tag}</direction>"
                        );
                    }
                }
            }
            // Pedal, under the bottom staff.
            let pedal_staff = if grand { "<staff>2</staff>" } else { "" };
            match &pedal_marks {
                PedalMarks::Throughout if mi == 0 => {
                    let _ = writeln!(
                        x,
                        "      <direction placement=\"below\"><direction-type><words font-style=\"italic\">con Ped.</words></direction-type>{pedal_staff}</direction>"
                    );
                }
                PedalMarks::Each(list) => {
                    for &(at, what) in list
                        .iter()
                        .filter(|p| p.0 >= m.start && p.0 < m.start + m.len)
                    {
                        let _ = writeln!(
                            x,
                            "      <direction placement=\"below\"><direction-type><pedal type=\"{}\" line=\"no\" sign=\"yes\"/></direction-type><offset>{}</offset>{pedal_staff}</direction>",
                            match what {
                                Pedal::Down => "start",
                                Pedal::Up => "stop",
                                Pedal::Change => "change",
                            },
                            at - m.start
                        );
                    }
                }
                _ => {}
            }
            for (si, staff) in laid.iter().enumerate() {
                if si > 0 {
                    let _ = writeln!(x, "      <backup><duration>{}</duration></backup>", m.len);
                }
                // Accidentals in force in this bar on this staff: (step, octave) → alteration.
                let mut in_bar: BTreeMap<(&'static str, i32), i8> = BTreeMap::new();
                let staff_xml = if grand {
                    format!("<staff>{}</staff>", si + 1)
                } else {
                    String::new()
                };
                // An 8va line is "shifted down" in MusicXML terms (printed an octave below the
                // pitch); the notes keep their true pitch.
                for o in lines[si].iter().filter(|o| o.first == mi) {
                    let _ = writeln!(
                        x,
                        "      <direction placement=\"{}\"><direction-type><octave-shift type=\"{}\" size=\"8\" number=\"{}\"/></direction-type>{staff_xml}</direction>",
                        if o.up { "above" } else { "below" },
                        if o.up { "down" } else { "up" },
                        si + 1
                    );
                }
                for p in &staff[mi] {
                    write_piece(
                        &mut x,
                        p,
                        grid,
                        part_fifths,
                        if grand { Some(si + 1) } else { None },
                        si * 4 + 1,
                        &mut in_bar,
                    );
                }
                for _ in lines[si].iter().filter(|o| o.last == mi) {
                    let _ = writeln!(
                        x,
                        "      <direction><direction-type><octave-shift type=\"stop\" size=\"8\" number=\"{}\"/></direction-type>{staff_xml}</direction>",
                        si + 1
                    );
                }
            }
            if mi + 1 == measures.len() {
                x.push_str("      <barline location=\"right\"><bar-style>light-heavy</bar-style></barline>\n");
            }
            x.push_str("    </measure>\n");
        }
        x.push_str("  </part>\n");
        let notes_count: usize = staves.iter().map(|s| s.notes.len()).sum();
        let mut line = if plan.channels.len() > 1 {
            format!(
                "Piano (channels {}): one part, {}, {} notes",
                crate::channels::channel_ranges(&plan.channels),
                plan.hands.as_deref().unwrap_or("two staves"),
                notes_count
            )
        } else {
            let mut l = format!(
                "Channel {}: {}, {} notes{}",
                plan.channels[0] + 1,
                plan.name,
                notes_count,
                match (grand, &plan.hands) {
                    (true, Some(h)) => format!(", two staves: {h}"),
                    (true, None) => ", two staves".to_string(),
                    _ => String::new(),
                }
            );
            if let Some(nt) = plan.notation {
                if !grand {
                    let _ = write!(l, ", {}", clef_name(clefs[0][0]));
                }
                if nt.written != 0 {
                    let _ = write!(l, ", {}", transposition_words(nt.written));
                }
                if plan.dropped > 0 {
                    let _ = write!(
                        l,
                        ", one note at a time: the {} ({} note{} of chords and accompaniment left out)",
                        if nt.line == Line::Top {
                            "melody"
                        } else {
                            "bass line"
                        },
                        plan.dropped,
                        if plan.dropped == 1 { "" } else { "s" }
                    );
                }
                let (below, above) = plan.out_of_range;
                if below + above > 0 {
                    let _ = write!(l, "; {}", range_advice(&nt, below, above, plan.span));
                }
            }
            l
        };
        let mut changes: Vec<String> = Vec::new();
        for (si, c) in clefs.iter().enumerate() {
            for mi in 1..c.len() {
                if c[mi] != c[mi - 1] {
                    changes.push(format!(
                        "{}to {} at bar {}",
                        match (grand, si) {
                            (false, _) => "",
                            (true, 0) => "upper staff ",
                            _ => "lower staff ",
                        },
                        clef_name(c[mi]).trim_end_matches(" clef"),
                        mi + 1
                    ));
                }
            }
        }
        if !changes.is_empty() {
            let more = changes.len().saturating_sub(6);
            changes.truncate(6);
            let _ = write!(
                line,
                "; clef change{} for higher or lower passages: {}{}",
                if changes.len() + more == 1 { "" } else { "s" },
                changes.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            );
        }
        let mut shifted: Vec<String> = Vec::new();
        for (si, ls) in lines.iter().enumerate() {
            for o in ls {
                shifted.push(format!(
                    "{}{} {}",
                    if o.up { "8va" } else { "8vb" },
                    match (grand, si) {
                        (false, _) => "",
                        (true, 0) => " on the upper staff,",
                        _ => " on the lower staff,",
                    },
                    if o.first == o.last {
                        format!("bar {}", o.first + 1)
                    } else {
                        format!("bars {}–{}", o.first + 1, o.last + 1)
                    }
                ));
            }
        }
        if !shifted.is_empty() {
            let more = shifted.len().saturating_sub(6);
            shifted.truncate(6);
            let _ = write!(
                line,
                "; octave lines for very high or low passages: {}{}",
                shifted.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            );
        }
        let levels = dynamics
            .iter()
            .filter(|d| matches!(d.kind, Mark::Level(_)))
            .count();
        let wedges = dynamics
            .iter()
            .filter(|d| matches!(d.kind, Mark::Wedge(_)))
            .count();
        if levels > 0 {
            let _ = write!(
                line,
                "; {levels} dynamic{}{}",
                if levels == 1 { "" } else { "s" },
                if wedges > 0 {
                    format!(
                        " and {wedges} hairpin{}",
                        if wedges == 1 { "" } else { "s" }
                    )
                } else {
                    String::new()
                }
            );
        } else if all.iter().all(|n| n.vel == all[0].vel) {
            line.push_str("; no dynamics (every note at the same loudness: none were entered)");
        }
        match &pedal_marks {
            PedalMarks::Throughout => line.push_str("; \"con Ped.\" (pedalled throughout)"),
            PedalMarks::Each(l) => {
                let presses = l.iter().filter(|p| p.1 != Pedal::Up).count();
                let _ = write!(
                    line,
                    "; {presses} pedal mark{}",
                    if presses == 1 { "" } else { "s" }
                );
            }
            PedalMarks::None => {}
        }
        summary.push(line);
    }
    x.push_str("</score-partwise>\n");
    Ok(Transcription { xml: x, summary })
}

/// A clef.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Clef {
    Treble,
    /// Treble clef with a small 8 below: the music sounds an octave lower (guitar).
    Treble8vb,
    /// C clef on the middle line (viola).
    Alto,
    /// C clef on the fourth line (high cello, bassoon and trombone passages).
    Tenor,
    Bass,
}

/// Which notes a single-line instrument keeps when its channel plays chords.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Line {
    /// The top note: the melody.
    Top,
    /// The bottom note: the bass line (bass instruments).
    Bottom,
    /// Chords are playable (guitar, mallets, timpani, harp, keyboards).
    Chords,
}

/// The clefs a staff can move between, lowest first, each with the notes (MIDI keys,
/// `low..=high`) it reads well for. The ranges overlap, so a passage near the boundary doesn't
/// make the clef flip back and forth.
#[derive(Debug, Clone, Copy)]
struct Ladder {
    clefs: &'static [(Clef, u8, u8)],
    /// True: a bar fits a clef when all its notes do (a one-line instrument: at most about two
    /// ledger lines). False: when the middle note of the bar does (a keyboard staff, whose
    /// chords and spread hands always reach a little outside).
    whole_bar: bool,
}
/// One clef throughout.
const FIXED: Ladder = Ladder {
    clefs: &[],
    whole_bar: false,
};
/// Piano and other keyboard staves: bass for bars centred below E4, treble from G3 up.
const KEYBOARD: Ladder = Ladder {
    clefs: &[(Clef::Bass, 0, 63), (Clef::Treble, 55, 127)],
    whole_bar: false,
};
/// Viola: alto clef up to D5 (two ledger lines above), treble for passages that go higher and
/// stay at D4 or above.
const VIOLA: Ladder = Ladder {
    clefs: &[(Clef::Alto, 0, 74), (Clef::Treble, 62, 127)],
    whole_bar: true,
};
/// Cello: bass clef up to E4, tenor from D3 to A4, treble for passages above that.
const CELLO: Ladder = Ladder {
    clefs: &[
        (Clef::Bass, 0, 64),
        (Clef::Tenor, 50, 69),
        (Clef::Treble, 62, 127),
    ],
    whole_bar: true,
};
/// Bassoon and trombone: bass clef up to E4, tenor for passages from D3 up.
const TENOR_UP: Ladder = Ladder {
    clefs: &[(Clef::Bass, 0, 64), (Clef::Tenor, 50, 127)],
    whole_bar: true,
};

/// How an instrument's part is written: standard orchestration practice.
#[derive(Debug, Clone, Copy)]
struct Notation {
    /// The part name players expect, e.g. "Clarinet in B♭".
    name: &'static str,
    /// None: two staves (keyboard-style) when the part uses both clefs.
    clef: Option<Clef>,
    /// The clefs the part moves between for higher and lower passages (see [`bar_clefs`]);
    /// empty: the one clef throughout.
    ladder: Ladder,
    /// Very high passages go under an "8va" line (violin, flute).
    ottava: bool,
    /// Written pitch minus sounding pitch, in semitones (+2 for a B♭ instrument).
    written: i8,
    /// The MusicXML transposition (written to sounding): diatonic steps, semitones and octaves
    /// within the interval.
    diatonic: i8,
    chromatic: i8,
    octave_change: i8,
    /// Practical sounding range, as MIDI keys.
    range: (u8, u8),
    line: Line,
}

const fn n(
    name: &'static str,
    clef: Option<Clef>,
    ladder: Ladder,
    written: i8,
    (diatonic, chromatic, octave_change): (i8, i8, i8),
    range: (u8, u8),
    line: Line,
) -> Notation {
    Notation {
        name,
        clef,
        ladder,
        ottava: false,
        written,
        diatonic,
        chromatic,
        octave_change,
        range,
        line,
    }
}

/// The notation rules for a General MIDI instrument (0-based program), where they're standard.
/// Instruments without one (pianos and other keyboards, string and choir ensembles, synths,
/// sound effects, and instruments whose notation varies) keep the plain treatment: treble or
/// bass clef, or two staves, at sounding pitch, chords as played.
fn notation(program: u8) -> Option<Notation> {
    use Clef::*;
    use Line::*;
    const C: (i8, i8, i8) = (0, 0, 0); // at concert pitch
    const BFLAT: (i8, i8, i8) = (-1, -2, 0); // sounds a major 2nd lower
    const F: (i8, i8, i8) = (-4, -7, 0); // sounds a perfect 5th lower
    const EFLAT: (i8, i8, i8) = (-5, -9, 0); // sounds a major 6th lower
    const OCT_DOWN: (i8, i8, i8) = (0, 0, -1); // sounds an octave lower
    const OCT_UP: (i8, i8, i8) = (0, 0, 1); // sounds an octave higher
    let guitar = |name| n(name, Some(Treble8vb), FIXED, 12, OCT_DOWN, (40, 88), Chords);
    let bass = |name| n(name, Some(Bass), FIXED, 12, OCT_DOWN, (28, 67), Bottom);
    Some(match program {
        8 => n("Celesta", None, FIXED, -12, OCT_UP, (60, 108), Chords),
        9 => n(
            "Glockenspiel",
            Some(Treble),
            FIXED,
            -24,
            (0, 0, 2),
            (79, 108),
            Chords,
        ),
        11 => n("Vibraphone", Some(Treble), FIXED, 0, C, (53, 89), Chords),
        12 => n("Marimba", None, FIXED, 0, C, (45, 96), Chords),
        13 => n(
            "Xylophone",
            Some(Treble),
            FIXED,
            -12,
            OCT_UP,
            (65, 108),
            Chords,
        ),
        24 | 25 => guitar("Guitar"),
        26..=30 => guitar("Electric Guitar"),
        32 => bass("Acoustic Bass"),
        33..=37 => bass("Bass Guitar"),
        40 => Notation {
            ottava: true,
            ..n("Violin", Some(Treble), FIXED, 0, C, (55, 103), Top)
        },
        41 => n("Viola", Some(Alto), VIOLA, 0, C, (48, 88), Top),
        42 => n("Cello", Some(Bass), CELLO, 0, C, (36, 81), Top),
        43 => n(
            "Contrabass",
            Some(Bass),
            FIXED,
            12,
            OCT_DOWN,
            (28, 67),
            Bottom,
        ),
        47 => n("Timpani", Some(Bass), FIXED, 0, C, (36, 60), Chords),
        56 => n(
            "Trumpet in B♭",
            Some(Treble),
            FIXED,
            2,
            BFLAT,
            (52, 82),
            Top,
        ),
        57 => n("Trombone", Some(Bass), TENOR_UP, 0, C, (40, 77), Top),
        58 => n("Tuba", Some(Bass), FIXED, 0, C, (26, 65), Bottom),
        59 => n(
            "Muted Trumpet in B♭",
            Some(Treble),
            FIXED,
            2,
            BFLAT,
            (52, 82),
            Top,
        ),
        60 => n("Horn in F", Some(Treble), FIXED, 7, F, (35, 77), Top),
        64 => n(
            "Soprano Saxophone",
            Some(Treble),
            FIXED,
            2,
            BFLAT,
            (56, 88),
            Top,
        ),
        65 => n(
            "Alto Saxophone",
            Some(Treble),
            FIXED,
            9,
            EFLAT,
            (49, 80),
            Top,
        ),
        66 => n(
            "Tenor Saxophone",
            Some(Treble),
            FIXED,
            14,
            (-1, -2, -1),
            (44, 76),
            Top,
        ),
        67 => n(
            "Baritone Saxophone",
            Some(Treble),
            FIXED,
            21,
            (-5, -9, -1),
            (37, 68),
            Bottom,
        ),
        68 => n("Oboe", Some(Treble), FIXED, 0, C, (58, 93), Top),
        69 => n("English Horn", Some(Treble), FIXED, 7, F, (52, 84), Top),
        70 => n("Bassoon", Some(Bass), TENOR_UP, 0, C, (34, 76), Top),
        71 => n(
            "Clarinet in B♭",
            Some(Treble),
            FIXED,
            2,
            BFLAT,
            (50, 94),
            Top,
        ),
        72 => n("Piccolo", Some(Treble), FIXED, -12, OCT_UP, (74, 108), Top),
        73 => Notation {
            ottava: true,
            ..n("Flute", Some(Treble), FIXED, 0, C, (60, 96), Top)
        },
        _ => return None,
    })
}

/// The written key for a transposing part: the concert key moved by the same interval
/// (a B♭ instrument reads two more sharps), spelled with at most seven sharps or flats.
fn written_fifths(concert: i8, written: i8) -> i8 {
    let delta = (written as i32 * 7).rem_euclid(12);
    let delta = if delta > 6 { delta - 12 } else { delta };
    let mut f = concert as i32 + delta;
    if f > 7 {
        f -= 12;
    } else if f < -7 {
        f += 12;
    }
    f as i8
}

/// One part of the score: its name, instrument, the channels it comes from, and its staves.
struct PartPlan {
    name: String,
    program: u8,
    channels: Vec<u8>,
    staves: Vec<StaffPlan>,
    /// For a piano solo across channels: which hand is on which staff.
    hands: Option<String>,
    /// The instrument's notation rules, if it has standard ones.
    notation: Option<Notation>,
    /// Notes left out of chords, for a single-line instrument.
    dropped: usize,
    /// Notes below and above the instrument's range, and the lowest and highest notes kept
    /// (sounding).
    out_of_range: (usize, usize),
    span: (u8, u8),
}

struct StaffPlan {
    notes: Vec<RawNote>,
    clef: Clef,
    /// The clefs this staff moves between (empty: `clef` throughout).
    ladder: Ladder,
    /// Very high (or, in bass clef, very low) passages may go under an 8va (8vb) line.
    ottava: bool,
}

/// The clef of each bar. A bar reads well in a clef when the middle note of the bar falls in
/// that clef's range (see [`Ladder`]). The clef changes where two bars or more in a row don't
/// read well in the current one, to the nearest clef that suits them, as printed music does
/// when a hand or an instrument moves up or down for a passage; a single bar or a stray note
/// doesn't change it. A piano's left hand climbing above middle C moves to treble clef; a
/// viola's high passage moves to treble, a cello's to tenor.
fn bar_clefs(staff: &StaffPlan, measures: &[Measure]) -> Vec<Clef> {
    let ladder = staff.ladder.clefs;
    if ladder.is_empty() {
        return vec![staff.clef; measures.len()];
    }
    // Each bar's (lowest, middle, highest) note.
    type Span = (u8, u8, u8);
    let fits = |c: Clef, (lo, mid, hi): Span| {
        ladder.iter().any(|&(l, from, to)| {
            l == c
                && if staff.ladder.whole_bar {
                    lo >= from && hi <= to
                } else {
                    mid >= from && mid <= to
                }
        })
    };
    let index = |c: Clef| ladder.iter().position(|&(l, _, _)| l == c).unwrap_or(0);
    // The suitable clef nearest the current one.
    let nearest = |c: Clef, bar: Span| -> Clef {
        ladder
            .iter()
            .enumerate()
            .filter(|(_, e)| fits(e.0, bar))
            .min_by_key(|(i, _)| i.abs_diff(index(c)))
            .map_or(c, |(_, &(l, _, _))| l)
    };
    let mids: Vec<Option<Span>> = measures
        .iter()
        .map(|m| {
            let mut keys: Vec<u8> = staff
                .notes
                .iter()
                .filter(|n| n.start >= m.start && n.start < m.start + m.len)
                .map(|n| n.key)
                .collect();
            keys.sort_unstable();
            Some((*keys.first()?, keys[keys.len() / 2], *keys.last()?))
        })
        .collect();
    let mut clef = match mids.iter().flatten().next() {
        Some(&bar) if !fits(staff.clef, bar) => nearest(staff.clef, bar),
        // A keyboard staff whose first bar reads in either clef starts in the one whose middle
        // line is nearer (a left hand playing around middle C starts in treble).
        Some(&(_, mid, _)) if !staff.ladder.whole_bar => ladder
            .iter()
            .filter(|e| fits(e.0, (mid, mid, mid)))
            .min_by_key(|e| mid.abs_diff(middle_line(e.0)))
            .map_or(staff.clef, |e| e.0),
        _ => staff.clef,
    };
    let mut out = Vec::with_capacity(measures.len());
    for i in 0..measures.len() {
        if let Some(bar) = mids[i].filter(|&m| !fits(clef, m)) {
            let target = nearest(clef, bar);
            if target == clef {
                out.push(clef);
                continue; // no clef suits this bar better
            }
            // Bars that read well in both clefs neither count nor break the run.
            let mut run = 0;
            for &m in mids[i..].iter().flatten() {
                if !fits(clef, m) && fits(target, m) {
                    run += 1;
                } else if !fits(target, m) {
                    break;
                }
                if run >= 2 {
                    break;
                }
            }
            if run >= 2 {
                clef = target;
            }
        }
        out.push(clef);
    }
    out
}

/// An 8va (or 8vb) line over bars `first..=last`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ottava {
    first: usize,
    last: usize,
    /// True: 8va, played an octave higher than written; false: 8vb, an octave lower.
    up: bool,
}

/// Where an 8va or 8vb line saves the reader a stack of ledger lines, as printed music uses
/// them: over a passage that sits above the treble staff and reaches more than three ledger
/// lines up (G6 or higher), or one below the bass staff reaching five or more down (D1 or
/// lower: pianists read low octaves on ledger lines, so 8vb is kept for the very bottom). Each bar under the line must have all its notes in that high (low) register, so
/// nothing ends up below (above) the staff. Passages join into one line across up to three
/// bars that could sit under it, so the line doesn't stop and start every few bars; a line
/// stops at rests. A lone bar gets a line only when it goes further still (B6 and up, C1 and
/// down); otherwise its few notes are simply written with ledger lines.
fn ottavas(staff: &StaffPlan, clefs: &[Clef], measures: &[Measure]) -> Vec<Ottava> {
    if !staff.ottava {
        return Vec::new();
    }
    #[derive(PartialEq, Clone, Copy)]
    enum Bar {
        /// Needs the line (true: five ledger lines or more).
        Needs(bool),
        /// Could sit under it.
        Fits,
        No,
    }
    let bars: Vec<(Bar, bool)> = measures
        .iter()
        .zip(clefs)
        .map(|(m, &clef)| {
            let keys = staff
                .notes
                .iter()
                .filter(|n| n.start < m.start + m.len && n.end > m.start)
                .map(|n| n.key);
            let (lo, hi) = keys.fold((127, 0), |(lo, hi), k| (lo.min(k), hi.max(k)));
            if lo > hi {
                return (Bar::No, true);
            }
            match clef {
                Clef::Treble if lo >= 76 && hi >= 91 => (Bar::Needs(hi >= 95), true),
                Clef::Treble if lo >= 76 => (Bar::Fits, true),
                Clef::Bass if hi <= 45 && lo <= 26 => (Bar::Needs(lo <= 24), false),
                Clef::Bass if hi <= 45 => (Bar::Fits, false),
                _ => (Bar::No, true),
            }
        })
        .collect();
    // (line, whether a lone bar is far enough out to have one)
    let mut out: Vec<(Ottava, bool)> = Vec::new();
    for (i, &(b, up)) in bars.iter().enumerate() {
        let Bar::Needs(far) = b else { continue };
        match out.last_mut() {
            Some((o, _))
                if o.up == up
                    && i <= o.last + 4
                    && bars[o.last + 1..i]
                        .iter()
                        .all(|&(b, u)| b == Bar::Fits && u == up) =>
            {
                o.last = i
            }
            _ => out.push((
                Ottava {
                    first: i,
                    last: i,
                    up,
                },
                far,
            )),
        }
    }
    out.into_iter()
        .filter(|(o, far)| o.last > o.first || *far)
        .map(|(o, _)| o)
        .collect()
}

fn median_key(notes: &[RawNote]) -> u8 {
    let mut keys: Vec<u8> = notes.iter().map(|n| n.key).collect();
    keys.sort_unstable();
    keys.get(keys.len() / 2).copied().unwrap_or(60)
}

/// The note on a clef's middle line.
fn middle_line(clef: Clef) -> u8 {
    match clef {
        Clef::Treble => 71,
        Clef::Treble8vb => 59,
        Clef::Alto => 60,
        Clef::Tenor => 57,
        Clef::Bass => 50,
    }
}

fn clef_xml(clef: Clef) -> &'static str {
    match clef {
        Clef::Treble => "<sign>G</sign><line>2</line>",
        Clef::Treble8vb => {
            "<sign>G</sign><line>2</line><clef-octave-change>-1</clef-octave-change>"
        }
        Clef::Alto => "<sign>C</sign><line>3</line>",
        Clef::Tenor => "<sign>C</sign><line>4</line>",
        Clef::Bass => "<sign>F</sign><line>4</line>",
    }
}

fn clef_name(clef: Clef) -> &'static str {
    match clef {
        Clef::Treble => "treble clef",
        Clef::Treble8vb => "treble clef an octave down",
        Clef::Alto => "alto clef",
        Clef::Tenor => "tenor clef",
        Clef::Bass => "bass clef",
    }
}

/// A part on two staves split at middle C (treble above, bass below), or one staff.
/// `keyboard`: a piano or other keyboard part, which may use 8va and 8vb lines (other parts
/// without notation rules are written as played).
/// A note far outside its hand's staff is written on the other one, as printed piano music
/// does: below F3 on the treble staff, above A4 on the bass staff (only when the hands mostly
/// sit in different clefs).
fn cross_staff(top: &mut Vec<RawNote>, bottom: &mut Vec<RawNote>) {
    if median_key(top) >= 55 && median_key(bottom) < 62 {
        let (stay_top, down): (Vec<RawNote>, Vec<RawNote>) = top.iter().partition(|n| n.key >= 53);
        let (stay_bottom, up): (Vec<RawNote>, Vec<RawNote>) =
            bottom.iter().partition(|n| n.key <= 69);
        *top = stay_top.into_iter().chain(up).collect();
        *bottom = stay_bottom.into_iter().chain(down).collect();
        for v in [top, bottom] {
            v.sort_by_key(|n| (n.start, n.key));
            v.dedup_by_key(|n| (n.start, n.key));
        }
    }
}

/// Splits a piano part played on one channel between the hands: (right, left). Each group of
/// notes struck together is divided where it best fits two hands: each hand within reach (a
/// ninth, five notes at most) and near where it was just playing (the hands move, but not
/// across the keyboard from one chord to the next). A lone note goes to the nearer hand. Where
/// each hand starts: the upper and lower quarters of the part's notes.
fn split_hands(part: &[RawNote]) -> (Vec<RawNote>, Vec<RawNote>) {
    let mut keys: Vec<u8> = part.iter().map(|n| n.key).collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut right_at = keys[keys.len() * 3 / 4] as f64;
    let mut left_at = keys[keys.len() / 4] as f64;
    let (mut right, mut left) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < part.len() {
        let mut j = i;
        while j + 1 < part.len() && part[j + 1].start == part[i].start {
            j += 1;
        }
        let mut group: Vec<RawNote> = part[i..=j].to_vec();
        group.sort_by_key(|n| n.key);
        group.dedup_by_key(|n| n.key);
        // The cost of one hand playing these notes from where it is.
        let cost = |notes: &[RawNote], at: f64| -> f64 {
            let (Some(lo), Some(hi)) = (notes.first(), notes.last()) else {
                return 0.0;
            };
            let span = (hi.key - lo.key) as f64;
            let centre = (lo.key as f64 + hi.key as f64) / 2.0;
            (centre - at).abs()
                + 100.0 * (span - 14.0).max(0.0)
                + 100.0 * notes.len().saturating_sub(5) as f64
        };
        let split = (0..=group.len())
            .min_by(|&a, &b| {
                let c = |k: usize| cost(&group[..k], left_at) + cost(&group[k..], right_at);
                c(a).total_cmp(&c(b))
            })
            .unwrap_or(0);
        let centre = |notes: &[RawNote]| {
            (notes.first().unwrap().key as f64 + notes.last().unwrap().key as f64) / 2.0
        };
        if split > 0 {
            left_at = 0.5 * left_at + 0.5 * centre(&group[..split]);
        }
        if split < group.len() {
            right_at = 0.5 * right_at + 0.5 * centre(&group[split..]);
        }
        left.extend_from_slice(&group[..split]);
        right.extend_from_slice(&group[split..]);
        i = j + 1;
    }
    (right, left)
}

fn split_staves(part: &[RawNote], keyboard: bool) -> Vec<StaffPlan> {
    let min = part.iter().map(|n| n.key).min().unwrap_or(60);
    let max = part.iter().map(|n| n.key).max().unwrap_or(60);
    // Two staves only when the music really uses both: at least 10% of the notes on each side
    // of middle C, or a range too wide for one clef.
    let low = part.iter().filter(|n| n.key < 60).count();
    let high = part.len() - low;
    let grand = (low * 10 >= part.len() && high * 10 >= part.len()) || (min < 48 && max > 72);
    if grand && keyboard {
        // A piano part on one channel: the hands told apart, as on a grand staff.
        let (mut right, mut left) = split_hands(part);
        cross_staff(&mut right, &mut left);
        vec![
            StaffPlan {
                notes: right,
                clef: Clef::Treble,
                ladder: KEYBOARD,
                ottava: true,
            },
            StaffPlan {
                notes: left,
                clef: Clef::Bass,
                ladder: KEYBOARD,
                ottava: true,
            },
        ]
    } else if grand {
        vec![
            StaffPlan {
                notes: part.iter().filter(|n| n.key >= 60).copied().collect(),
                clef: Clef::Treble,
                ladder: FIXED,
                ottava: false,
            },
            StaffPlan {
                notes: part.iter().filter(|n| n.key < 60).copied().collect(),
                clef: Clef::Bass,
                ladder: FIXED,
                ottava: false,
            },
        ]
    } else {
        vec![StaffPlan {
            notes: part.to_vec(),
            clef: if median_key(part) < 55 {
                Clef::Bass
            } else {
                Clef::Treble
            },
            ladder: KEYBOARD,
            ottava: keyboard,
        }]
    }
}

/// The melody (`top`) or the bass line of a part that may hold chords and accompaniment, for an
/// instrument that plays one note at a time. Returns the line and how many notes were left out.
///
/// 1. Of notes starting together, the top (bottom) one.
/// 2. A note starting while a higher (lower) note is still sounding is under the melody, not
///    part of it (the "skyline"): a piano's left hand moving while the right hand holds a note.
/// 3. A note that leaps a minor 7th or more away from the line and straight back (below both
///    its neighbours for a melody, above both for a bass line) is the other hand filling a
///    gap in the melody, such as a bass note on the downbeat while the melody rests.
/// 4. Each note ends where the next begins: one note at a time.
///
/// For a channel that already holds just one line, nothing is left out.
fn one_line(part: &[RawNote], top: bool) -> (Vec<RawNote>, usize) {
    let above = |a: u8, b: u8| if top { a > b } else { a < b };
    let mut line: Vec<RawNote> = Vec::new();
    for n in part {
        if part.iter().any(|o| {
            above(o.key, n.key) && o.start <= n.start && (o.start == n.start || o.end > n.start)
        }) {
            continue;
        }
        if line.last().is_some_and(|l| l.start == n.start) {
            continue; // the same note twice
        }
        line.push(*n);
    }
    loop {
        let away = |i: usize| {
            i > 0
                && i + 1 < line.len()
                && [line[i - 1].key, line[i + 1].key]
                    .iter()
                    .all(|&k| above(k, line[i].key) && k.abs_diff(line[i].key) >= 10)
        };
        let Some(i) = (0..line.len()).find(|&i| away(i)) else {
            break;
        };
        line.remove(i);
    }
    for i in 0..line.len().saturating_sub(1) {
        let next = line[i + 1].start;
        if line[i].end > next {
            line[i].end = next;
        }
    }
    let dropped = part.len() - line.len();
    (line, dropped)
}

/// A part for an instrument with standard notation rules: chords reduced to one line for a
/// single-line instrument, the range checked, the notes written at the pitch the player reads,
/// on the instrument's staff and clef.
fn instrument_part(ch: u8, program: u8, nt: Notation, part: &[RawNote]) -> PartPlan {
    // 1. One line: the melody (top) or bass line (bottom); see [`one_line`].
    let (line, dropped) = if nt.line == Line::Chords {
        (part.to_vec(), 0)
    } else {
        one_line(part, nt.line == Line::Top)
    };
    // 2. Range, at sounding pitch.
    let below = line.iter().filter(|n| n.key < nt.range.0).count();
    let above = line.iter().filter(|n| n.key > nt.range.1).count();
    // 3. Written pitch.
    let written: Vec<RawNote> = line
        .iter()
        .map(|n| RawNote {
            key: (n.key as i16 + nt.written as i16).clamp(0, 127) as u8,
            ..*n
        })
        .collect();
    // 4. Staff and clef.
    let staves = match nt.clef {
        None => split_staves(&written, false),
        Some(base) => {
            vec![StaffPlan {
                notes: written,
                clef: base,
                ladder: nt.ladder,
                ottava: nt.ottava,
            }]
        }
    };
    PartPlan {
        name: nt.name.to_string(),
        program,
        channels: vec![ch],
        staves,
        hands: None,
        notation: Some(nt),
        dropped,
        out_of_range: (below, above),
        span: (
            line.iter().map(|n| n.key).min().unwrap_or(60),
            line.iter().map(|n| n.key).max().unwrap_or(60),
        ),
    }
}

/// Decides the parts. A piece for piano alone spread over several channels (two or more piano
/// channels, nothing else, no drums) becomes one
/// piano part: the higher channel(s) on the treble staff as the right hand, the lower on the
/// bass staff as the left hand. Otherwise each channel is a part, with two staves (split at
/// middle C) when it uses both clefs.
fn plan_parts(
    channels: &[u8],
    qnotes: &BTreeMap<u8, Vec<RawNote>>,
    programs: &[Option<u8>; 16],
    has_drums: bool,
) -> Vec<PartPlan> {
    let program = |c: u8| programs[c as usize].unwrap_or(0);
    let mean = |c: u8| {
        let v = &qnotes[&c];
        v.iter().map(|n| n.key as f64).sum::<f64>() / v.len().max(1) as f64
    };
    // (`--live` also limits a solo to four channels, to tell a pianist from several pianos
    // playing together; on paper, any number of piano channels with nothing else is a piano
    // piece.)
    let piano_solo = !has_drums && channels.len() >= 2 && channels.iter().all(|&c| program(c) < 8);
    if piano_solo {
        let mut by_pitch: Vec<u8> = channels.to_vec();
        by_pitch.sort_by(|&a, &b| mean(b).total_cmp(&mean(a)));
        let (mut upper, mut lower): (Vec<u8>, Vec<u8>) = if by_pitch.len() == 2 {
            (vec![by_pitch[0]], vec![by_pitch[1]])
        } else {
            by_pitch.iter().partition(|&&c| mean(c) >= 60.0)
        };
        if upper.is_empty() || lower.is_empty() {
            upper = vec![by_pitch[0]];
            lower = by_pitch[1..].to_vec();
        }
        upper.sort_unstable();
        lower.sort_unstable();
        let gather = |chs: &[u8]| -> Vec<RawNote> {
            let mut v: Vec<RawNote> = chs.iter().flat_map(|c| qnotes[c].iter().copied()).collect();
            v.sort_by_key(|n| (n.start, n.key));
            v.dedup_by_key(|n| (n.start, n.key));
            v
        };
        let (mut top, mut bottom) = (gather(&upper), gather(&lower));
        // A note far outside its hand's staff is written on the other one, as printed piano
        // music does: below F3 on the treble staff, above A4 on the bass staff (only when the
        // staves have different clefs).
        cross_staff(&mut top, &mut bottom);
        let describe = |chs: &[u8]| {
            format!(
                "channel{} {}",
                if chs.len() == 1 { "" } else { "s" },
                crate::channels::channel_ranges(chs)
            )
        };
        let hands = format!(
            "right hand ({}) on the upper staff, left hand ({}) on the lower",
            describe(&upper),
            describe(&lower)
        );
        let top_clef = if median_key(&top) < 55 {
            Clef::Bass
        } else {
            Clef::Treble
        };
        let bottom_clef = if median_key(&bottom) < 62 {
            Clef::Bass
        } else {
            Clef::Treble
        };
        let mut all = upper.clone();
        all.extend(&lower);
        all.sort_unstable();
        return vec![PartPlan {
            name: "Piano".into(),
            program: program(upper[0]),
            channels: all,
            staves: vec![
                StaffPlan {
                    notes: top,
                    clef: top_clef,
                    ladder: KEYBOARD,
                    ottava: true,
                },
                StaffPlan {
                    notes: bottom,
                    clef: bottom_clef,
                    ladder: KEYBOARD,
                    ottava: true,
                },
            ],
            hands: Some(hands),
            notation: None,
            dropped: 0,
            out_of_range: (0, 0),
            span: (0, 0),
        }];
    }
    channels
        .iter()
        .map(|&ch| {
            let part = &qnotes[&ch];
            if let Some(nt) = notation(program(ch)) {
                return instrument_part(ch, program(ch), nt, part);
            }
            PartPlan {
                // Printed music says "Piano", not "Acoustic Grand Piano".
                name: if program(ch) < 4 {
                    "Piano".to_string()
                } else {
                    gm::name(program(ch)).to_string()
                },
                program: program(ch),
                channels: vec![ch],
                staves: split_staves(part, program(ch) < 8),
                hands: (program(ch) < 8).then(|| {
                    "right hand on the upper staff, left hand on the lower (told apart by where each hand plays)".to_string()
                }),
                notation: None,
                dropped: 0,
                out_of_range: (0, 0),
                span: (0, 0),
            }
        })
        .collect()
}

/// Dynamic levels and their usual MIDI loudness (as notation programs play them back).
const LEVELS: [(&str, u8); 8] = [
    ("ppp", 16),
    ("pp", 33),
    ("p", 49),
    ("mp", 64),
    ("mf", 80),
    ("f", 96),
    ("ff", 112),
    ("fff", 127),
];

fn nearest_level(vel: f64) -> usize {
    (0..LEVELS.len())
        .min_by(|&a, &b| {
            (LEVELS[a].1 as f64 - vel)
                .abs()
                .total_cmp(&(LEVELS[b].1 as f64 - vel).abs())
        })
        .unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mark {
    Level(usize),
    /// A hairpin starting here: true for crescendo.
    Wedge(bool),
    WedgeEnd,
}

#[derive(Debug, Clone, Copy)]
struct DynMark {
    bar: usize,
    kind: Mark,
}

/// The dynamics to write for a part, from its notes' loudness:
/// - none if every note has the same loudness (no dynamics were entered, only a default);
/// - a mark at the start, then one wherever the level changes and stays changed: the bar's
///   average loudness must be a clear step away (at least 10 from the current level) for two
///   bars running, so small fluctuations don't produce a mark every bar;
/// - several steps in the same direction within a few bars become a hairpin from the first
///   level to the last, instead of a string of letters.
fn dynamics(notes: &[RawNote], measures: &[Measure]) -> Vec<DynMark> {
    if notes.is_empty() || notes.iter().all(|n| n.vel == notes[0].vel) {
        return Vec::new();
    }
    let mut sums = vec![(0.0f64, 0usize); measures.len()];
    for n in notes {
        let mi = measures
            .partition_point(|m| m.start + m.len <= n.start)
            .min(measures.len() - 1);
        sums[mi].0 += n.vel as f64;
        sums[mi].1 += 1;
    }
    let bars: Vec<(usize, f64)> = sums
        .iter()
        .enumerate()
        .filter(|(_, s)| s.1 > 0)
        .map(|(i, s)| (i, s.0 / s.1 as f64))
        .collect();
    if bars.is_empty() {
        return Vec::new();
    }
    // Levels, with hysteresis.
    let start_avg = bars.iter().take(2).map(|b| b.1).sum::<f64>() / bars.len().min(2) as f64;
    let mut current = nearest_level(start_avg);
    let mut levels: Vec<(usize, usize)> = vec![(bars[0].0, current)];
    let mut k = 1;
    while k < bars.len() {
        let center = LEVELS[current].1 as f64;
        let away = |v: f64| (v - center).abs() >= 10.0 && nearest_level(v) != current;
        let (b, v) = bars[k];
        if away(v)
            && let Some(&(_, v2)) = bars.get(k + 1)
        {
            let same_side = (v2 - center).signum() == (v - center).signum();
            if same_side && away(v2) {
                let lvl = nearest_level((v + v2) / 2.0);
                if lvl != current {
                    current = lvl;
                    levels.push((b, current));
                    k += 2;
                    continue;
                }
            }
        }
        k += 1;
    }
    // Gradual changes become hairpins: three or more marks stepping the same way, each
    // within four bars of the last.
    let mut out = Vec::new();
    let mut i = 0;
    while i < levels.len() {
        let mut j = i;
        let dir = |a: usize, b: usize| (levels[b].1 as i32 - levels[a].1 as i32).signum();
        while j + 1 < levels.len()
            && levels[j + 1].0 - levels[j].0 <= 4
            && (j == i || dir(j, j + 1) == dir(i, i + 1))
            && dir(j, j + 1) != 0
        {
            j += 1;
        }
        if j >= i + 2 {
            out.push(DynMark {
                bar: levels[i].0,
                kind: Mark::Level(levels[i].1),
            });
            out.push(DynMark {
                bar: levels[i + 1].0,
                kind: Mark::Wedge(levels[j].1 > levels[i].1),
            });
            out.push(DynMark {
                bar: levels[j].0,
                kind: Mark::WedgeEnd,
            });
            out.push(DynMark {
                bar: levels[j].0,
                kind: Mark::Level(levels[j].1),
            });
            i = j + 1;
        } else {
            out.push(DynMark {
                bar: levels[i].0,
                kind: Mark::Level(levels[i].1),
            });
            i += 1;
        }
    }
    out
}

enum PedalMarks {
    None,
    /// Pedalled throughout: "con Ped." once, as printed piano music usually does.
    Throughout,
    /// Occasional pedalling: each press, release and change, at a position in grid units.
    Each(Vec<(u64, Pedal)>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Pedal {
    Down,
    Up,
    /// Released and pressed again at once (a legato pedal change).
    Change,
}

/// How to mark a piano part's sustain pedal: "con Ped." if it's pressed at least once every
/// two bars on average; otherwise each press ("Ped.") and release ("*").
fn pedal_marks(
    channels: &[u8],
    pedal: &[Vec<(u64, bool)>; 16],
    q: &dyn Fn(u64) -> u64,
    measures: &[Measure],
) -> PedalMarks {
    let mut events: Vec<(u64, bool)> = channels
        .iter()
        .flat_map(|&c| pedal[c as usize].iter().map(|&(t, d)| (q(t), d)))
        .collect();
    events.sort();
    // Presses and releases only (repeated values aren't changes). A release and a press in
    // the same grid step are a pedal change; a press and release in the same step cancel out.
    let mut marks: Vec<(u64, Pedal)> = Vec::new();
    let mut down = false;
    for (t, d) in events {
        if d == down {
            continue;
        }
        down = d;
        match marks.last().copied() {
            Some((lt, Pedal::Up)) if lt == t && d => {
                marks.pop();
                marks.push((t, Pedal::Change));
            }
            Some((lt, Pedal::Down)) if lt == t && !d => {
                marks.pop();
            }
            _ => marks.push((t, if d { Pedal::Down } else { Pedal::Up })),
        }
    }
    let presses = marks.iter().filter(|m| m.1 != Pedal::Up).count();
    if presses == 0 {
        PedalMarks::None
    } else if presses * 2 >= measures.len() {
        PedalMarks::Throughout
    } else {
        PedalMarks::Each(marks)
    }
}

/// "written a major 2nd higher than it sounds", for a transposing instrument.
fn transposition_words(written: i8) -> String {
    let names = [
        "a unison",
        "a minor 2nd",
        "a major 2nd",
        "a minor 3rd",
        "a major 3rd",
        "a perfect 4th",
        "a tritone",
        "a perfect 5th",
        "a minor 6th",
        "a major 6th",
        "a minor 7th",
        "a major 7th",
    ];
    let a = written.unsigned_abs() as usize;
    let interval = match a {
        12 => "an octave".to_string(),
        24 => "two octaves".to_string(),
        _ if a > 12 => format!("an octave and {}", names[a - 12].trim_start_matches("a ")),
        _ => names[a].to_string(),
    };
    format!(
        "written {interval} {} than it sounds",
        if written > 0 { "higher" } else { "lower" }
    )
}

/// What to say about notes outside an instrument's range, suggesting an octave move when that
/// would fit every note.
fn range_advice(nt: &Notation, below: usize, above: usize, span: (u8, u8)) -> String {
    let mut parts = Vec::new();
    if below > 0 {
        parts.push(format!(
            "{below} note{} below its range (lowest {})",
            if below == 1 { "" } else { "s" },
            gm::note_name(nt.range.0)
        ));
    }
    if above > 0 {
        parts.push(format!(
            "{above} note{} above its range (highest {})",
            if above == 1 { "" } else { "s" },
            gm::note_name(nt.range.1)
        ));
    }
    let (lo, hi) = (span.0 as i32, span.1 as i32);
    let fits = |shift: i32| lo + shift >= nt.range.0 as i32 && hi + shift <= nt.range.1 as i32;
    let advice = [12, -12, 24, -24]
        .into_iter()
        .find(|&s| fits(s))
        .map(|s| format!(": --transpose {s} would fit"))
        .unwrap_or_else(|| ": no octave fits all of it".to_string());
    format!("{}{advice}", parts.join(" and "))
}

fn grid_name(grid: u64) -> &'static str {
    match grid {
        4 => "quarter notes",
        8 => "eighth notes",
        16 => "16th notes",
        _ => "32nd notes",
    }
}

fn key_name(fifths: i8, minor: bool) -> String {
    const MAJOR: [&str; 15] = [
        "C♭", "G♭", "D♭", "A♭", "E♭", "B♭", "F", "C", "G", "D", "A", "E", "B", "F♯", "C♯",
    ];
    const MINOR: [&str; 15] = [
        "A♭", "E♭", "B♭", "F", "C", "G", "D", "A", "E", "B", "F♯", "C♯", "G♯", "D♯", "A♯",
    ];
    let i = (fifths.clamp(-7, 7) + 7) as usize;
    if minor {
        format!("{} minor", MINOR[i])
    } else {
        format!("{} major", MAJOR[i])
    }
}

/// Lays a staff's notes out as chords and rests, measure by measure.
fn layout(notes: &[RawNote], measures: &[Measure], total: u64, grid: u64) -> Vec<Vec<Piece>> {
    // Chords: notes starting together; each lasts until the next chord starts.
    let mut onsets: BTreeMap<u64, (Vec<u8>, u64)> = BTreeMap::new();
    for n in notes {
        let e = onsets.entry(n.start).or_insert((Vec::new(), n.end));
        e.0.push(n.key);
        e.1 = e.1.max(n.end);
    }
    let starts: Vec<u64> = onsets.keys().copied().collect();
    let mut timeline: Vec<(u64, u64, Vec<u8>)> = Vec::new(); // start, end, keys (empty = rest)
    let mut cursor = 0;
    for (i, &s) in starts.iter().enumerate() {
        let (mut keys, end) = onsets[&s].clone();
        keys.sort_unstable();
        keys.dedup();
        if s > cursor {
            timeline.push((cursor, s, Vec::new()));
        }
        let next = starts.get(i + 1).copied().unwrap_or(u64::MAX);
        // Detached playing leaves short gaps; written music holds the note instead of adding
        // a tiny rest. Gaps of up to a beat are absorbed.
        let beat = (grid / 4).max(1);
        let end = if next != u64::MAX && next > end && next - end <= beat {
            next
        } else {
            end
        };
        let end = end.min(next).max(s + 1);
        timeline.push((s, end, keys));
        cursor = end;
    }
    if cursor < total {
        timeline.push((cursor, total, Vec::new()));
    }

    // Split at barlines and into written values.
    let mut out: Vec<Vec<Piece>> = vec![Vec::new(); measures.len()];
    for (start, end, keys) in timeline {
        let is_note = !keys.is_empty();
        let mut s = start;
        let mut first = true;
        while s < end {
            let mi = measures
                .partition_point(|m| m.start + m.len <= s)
                .min(measures.len() - 1);
            let m = &measures[mi];
            let seg_end = end.min(m.start + m.len);
            let values = split_values(seg_end - s, s - m.start, m, grid, is_note);
            let count = values.len();
            for (k, v) in values.into_iter().enumerate() {
                let last = seg_end == end && k + 1 == count;
                out[mi].push(Piece {
                    keys: keys.clone(),
                    len: v,
                    tie_stop: is_note && !first,
                    tie_start: is_note && !last,
                });
                first = false;
            }
            s = seg_end;
        }
    }
    out
}

/// Splits a length (in grid units) starting `offset` units into a measure into written values.
/// An empty bar stays one rest. Values are split at the half bar when the bar divides
/// evenly, so syncopations read more clearly.
fn split_values(len: u64, offset: u64, m: &Measure, grid: u64, is_note: bool) -> Vec<u64> {
    if !is_note && offset == 0 && len == m.len && !writable(len, grid) {
        return vec![len]; // an empty 5/4 bar, say: one whole-bar rest
    }
    let mut out = Vec::new();
    let mut pos = offset;
    let end = offset + len;
    let half = if m.len.is_multiple_of(2) && m.time.0.is_multiple_of(2) {
        Some(m.len / 2)
    } else {
        None
    };
    while pos < end {
        let mut limit = end;
        if let Some(h) = half
            && pos < h
            && end > h
            && !(pos == 0 && end == m.len && writable(m.len, grid))
        {
            limit = h;
        }
        // Largest writable value that fits.
        let mut v = limit - pos;
        while v > 1 && !writable(v, grid) {
            v -= 1;
        }
        out.push(v);
        pos += v;
    }
    out
}

/// Note values (in grid units) with a single written symbol: plain or dotted.
fn writable(units: u64, grid: u64) -> bool {
    note_type(units, grid).is_some()
}

fn note_type(units: u64, grid: u64) -> Option<(&'static str, bool)> {
    const TYPES: [(&str, u64); 6] = [
        ("whole", 1),
        ("half", 2),
        ("quarter", 4),
        ("eighth", 8),
        ("16th", 16),
        ("32nd", 32),
    ];
    for (name, per_whole) in TYPES {
        if !grid.is_multiple_of(per_whole) {
            continue;
        }
        let plain = grid / per_whole;
        if units == plain {
            return Some((name, false));
        }
        if plain.is_multiple_of(2) && units == plain + plain / 2 {
            return Some((name, true));
        }
    }
    None
}

fn spell(key: u8, fifths: i8) -> (&'static str, i8, i32) {
    const SHARPS: [(&str, i8); 12] = [
        ("C", 0),
        ("C", 1),
        ("D", 0),
        ("D", 1),
        ("E", 0),
        ("F", 0),
        ("F", 1),
        ("G", 0),
        ("G", 1),
        ("A", 0),
        ("A", 1),
        ("B", 0),
    ];
    const FLATS: [(&str, i8); 12] = [
        ("C", 0),
        ("D", -1),
        ("D", 0),
        ("E", -1),
        ("E", 0),
        ("F", 0),
        ("G", -1),
        ("G", 0),
        ("A", -1),
        ("A", 0),
        ("B", -1),
        ("B", 0),
    ];
    let (step, alter) = if fifths >= 0 {
        SHARPS[(key % 12) as usize]
    } else {
        FLATS[(key % 12) as usize]
    };
    (step, alter, key as i32 / 12 - 1)
}

/// The alteration the key signature gives a note name: sharps in the order F C G D A E B,
/// flats in the order B E A D G C F.
fn key_alter(step: &str, fifths: i8) -> i8 {
    const SHARPS: [&str; 7] = ["F", "C", "G", "D", "A", "E", "B"];
    if fifths > 0 && SHARPS[..fifths.min(7) as usize].contains(&step) {
        1
    } else if fifths < 0
        && SHARPS
            .iter()
            .rev()
            .take((-fifths).min(7) as usize)
            .any(|s| *s == step)
    {
        -1
    } else {
        0
    }
}

fn write_piece(
    x: &mut String,
    p: &Piece,
    grid: u64,
    fifths: i8,
    staff: Option<usize>,
    voice: usize,
    in_bar: &mut BTreeMap<(&'static str, i32), i8>,
) {
    let ty = note_type(p.len, grid);
    let staff_xml = staff
        .map(|s| format!("<staff>{s}</staff>"))
        .unwrap_or_default();
    let type_xml = match ty {
        Some((name, dotted)) => {
            format!("<type>{name}</type>{}", if dotted { "<dot/>" } else { "" })
        }
        None => String::new(),
    };
    if p.keys.is_empty() {
        let whole_bar = if ty.is_none() { " measure=\"yes\"" } else { "" };
        let _ = writeln!(
            x,
            "      <note><rest{whole_bar}/><duration>{}</duration><voice>{voice}</voice>{type_xml}{staff_xml}</note>",
            p.len
        );
        return;
    }
    for (i, &k) in p.keys.iter().enumerate() {
        let (step, alter, octave) = spell(k, fifths);
        let alter_xml = if alter != 0 {
            format!("<alter>{alter}</alter>")
        } else {
            String::new()
        };
        // The printed accidental: needed when the note's alteration differs from what's in
        // force (the key signature, or an earlier accidental in this bar). A note tied over
        // from before keeps its pitch without a new sign.
        let in_force = in_bar
            .get(&(step, octave))
            .copied()
            .unwrap_or_else(|| key_alter(step, fifths));
        let accidental = if !p.tie_stop && alter != in_force {
            in_bar.insert((step, octave), alter);
            format!(
                "<accidental>{}</accidental>",
                match alter {
                    1 => "sharp",
                    -1 => "flat",
                    _ => "natural",
                }
            )
        } else {
            String::new()
        };
        let mut ties = String::new();
        let mut tied = String::new();
        if p.tie_stop {
            ties.push_str("<tie type=\"stop\"/>");
            tied.push_str("<tied type=\"stop\"/>");
        }
        if p.tie_start {
            ties.push_str("<tie type=\"start\"/>");
            tied.push_str("<tied type=\"start\"/>");
        }
        let notations = if tied.is_empty() {
            String::new()
        } else {
            format!("<notations>{tied}</notations>")
        };
        let _ = writeln!(
            x,
            "      <note>{}<pitch><step>{step}</step>{alter_xml}<octave>{octave}</octave></pitch><duration>{}</duration>{ties}<voice>{voice}</voice>{type_xml}{accidental}{staff_xml}{notations}</note>",
            if i > 0 { "<chord/>" } else { "" },
            p.len
        );
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Writes MusicXML to a file: compressed when the name ends in `.mxl`.
pub fn save(xml: &str, path: &std::path::Path) -> Result<()> {
    let is_mxl = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mxl"));
    if !is_mxl {
        return std::fs::write(path, xml).map_err(|e| anyhow!("writing {}: {e}", path.display()));
    }
    use std::io::Write;
    let f = std::fs::File::create(path).map_err(|e| anyhow!("writing {}: {e}", path.display()))?;
    let mut z = zip::ZipWriter::new(f);
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    // The MusicXML spec asks for an uncompressed "mimetype" entry first.
    z.start_file("mimetype", stored)?;
    z.write_all(b"application/vnd.recordare.musicxml")?;
    z.start_file("META-INF/container.xml", deflated)?;
    z.write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<container><rootfiles><rootfile full-path=\"score.musicxml\" media-type=\"application/vnd.recordare.musicxml+xml\"/></rootfiles></container>\n")?;
    z.start_file("score.musicxml", deflated)?;
    z.write_all(xml.as_bytes())?;
    z.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::musicxml::{ConvertOptions, convert_str};
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    /// (start, end, key) of every note in a MIDI file, in ticks at 480 PPQ.
    fn notes_of(smf: &[u8]) -> Vec<(u64, u64, u8)> {
        let s = crate::song::Song::from_smf_bytes(smf, "x").unwrap();
        let us_per_tick = 60_000_000.0 / s.info.first_tempo_bpm.unwrap_or(120.0) / 480.0;
        let mut open = BTreeMap::new();
        let mut out = Vec::new();
        for m in &s.messages {
            let t = (m.at_us as f64 / us_per_tick).round() as u64;
            match (m.msg[0] & 0xF0, m.msg.get(2)) {
                (0x90, Some(v)) if *v > 0 => {
                    open.insert(m.msg[1], t);
                }
                (0x80, _) | (0x90, _) => {
                    if let Some(st) = open.remove(&m.msg[1]) {
                        out.push((st, t, m.msg[1]));
                    }
                }
                _ => {}
            }
        }
        out.sort();
        out
    }

    #[test]
    fn round_trips_the_example_score() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/ode-to-joy.musicxml"
        ))
        .unwrap();
        let midi = convert_str(&xml, &ConvertOptions::default()).unwrap().smf;
        let t = transcribe(&midi, &TranscribeOptions::default()).unwrap();
        assert!(
            t.summary.iter().any(|s| s.contains("C major")),
            "{:?}",
            t.summary
        );
        assert!(
            t.summary.iter().any(|s| s.contains("8 bars of 4/4")),
            "{:?}",
            t.summary
        );
        assert!(t.xml.contains("<type>quarter</type><dot/>")); // the dotted quarter survives
        let again = convert_str(&t.xml, &ConvertOptions::default()).unwrap().smf;
        assert_eq!(notes_of(&again), notes_of(&midi));
    }

    #[test]
    fn piano_staves_ties_key_and_recorded_timing() {
        // F major, slightly early/late like live playing; a note tied over the barline; a bass
        // note on its own staff.
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(90.0));
        t0.push(0, EventKind::time_signature(3, 4));
        let mut t1 = Track::default();
        t1.push(0, EventKind::Channel(vec![0xC0, 0]));
        let melody: [(u64, u64, u8); 5] = [
            (5, 470, 65),
            (478, 960, 70),
            (965, 1430, 69),
            (1440, 2400, 72),
            (2400, 2880, 70),
        ];
        for (s, e, k) in melody {
            t1.push(s, EventKind::Channel(vec![0x90, k, 80]));
            t1.push(e, EventKind::Channel(vec![0x80, k, 0]));
        }
        t1.push(0, EventKind::Channel(vec![0x90, 41, 70]));
        t1.push(2880, EventKind::Channel(vec![0x80, 41, 0]));
        sort_track(&mut t0, true);
        sort_track(&mut t1, true);
        let t = transcribe(
            &write(&[t0, t1], 480),
            &TranscribeOptions {
                title: Some("Test & <Song>".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            t.summary.iter().any(|s| s.contains("F major")),
            "{:?}",
            t.summary
        );
        assert!(t.xml.contains("<staves>2</staves>"));
        assert!(t.xml.contains("<step>B</step><alter>-1</alter>")); // spelled B♭, not A♯
        assert!(t.xml.contains("<tie type=\"start\"/>"));
        assert!(t.xml.contains("Test &amp; &lt;Song&gt;"));
        assert!(t.xml.contains("<sound tempo=\"90\"/>"));
        // Converting back gives the cleaned-up timing.
        let midi = convert_str(&t.xml, &ConvertOptions::default()).unwrap().smf;
        let n = notes_of(&midi);
        assert!(n.contains(&(0, 480, 65)));
        assert!(n.contains(&(1440, 2400, 72))); // tied across the barline
        assert!(n.contains(&(0, 2880, 41)));
    }

    /// A file from (channel, start beat, beats, key, loudness) notes, with optional programs
    /// and pedal (channel, beat, down) events.
    fn song(
        notes: &[(u8, f64, f64, u8, u8)],
        programs: &[(u8, u8)],
        pedal: &[(u8, f64, bool)],
    ) -> Vec<u8> {
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(100.0));
        t.push(0, EventKind::time_signature(4, 4));
        for &(ch, p) in programs {
            t.push(0, EventKind::Channel(vec![0xC0 | ch, p]));
        }
        for &(ch, s, l, k, v) in notes {
            t.push(
                (s * 480.0) as u64,
                EventKind::Channel(vec![0x90 | ch, k, v]),
            );
            t.push(
                ((s + l) * 480.0) as u64,
                EventKind::Channel(vec![0x80 | ch, k, 0]),
            );
        }
        for &(ch, b, down) in pedal {
            t.push(
                (b * 480.0) as u64,
                EventKind::Channel(vec![0xB0 | ch, 64, if down { 127 } else { 0 }]),
            );
        }
        sort_track(&mut t, true);
        write(&[t], 480)
    }

    /// Quarter-note melody (channel 0) and bass (channel 1) for `bars` bars, loudness per bar.
    fn hands(bars: usize, loud: impl Fn(usize) -> u8) -> Vec<(u8, f64, f64, u8, u8)> {
        let mut n = Vec::new();
        for b in 0..bars {
            for k in 0..4 {
                let at = (b * 4 + k) as f64;
                n.push((0, at, 1.0, 72 + (k as u8 % 3) * 2, loud(b)));
                n.push((1, at, 1.0, 48 - (k as u8 % 2) * 5, loud(b)));
            }
        }
        n
    }

    #[test]
    fn a_piano_piece_on_two_channels_is_one_part_with_two_hands() {
        let mut n = hands(4, |_| 70);
        n.push((0, 16.0, 1.0, 40, 70)); // a right-hand note far below the treble staff
        let t = transcribe(
            &song(&n, &[(0, 0), (1, 0)], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert_eq!(t.xml.matches("<score-part ").count(), 1, "one part");
        assert!(t.xml.contains("<part-name>Piano</part-name>"));
        assert!(t.xml.contains("<staves>2</staves>"));
        assert!(t.xml.contains("<clef number=\"1\"><sign>G</sign>"));
        assert!(t.xml.contains("<clef number=\"2\"><sign>F</sign>"));
        assert!(
            t.summary
                .iter()
                .any(|l| l.contains("right hand (channel 1) on the upper staff")),
            "{:?}",
            t.summary
        );
        // The low E2 is written on the bass staff.
        let e2 = t.xml.find("<step>E</step><octave>2</octave>").expect("E2");
        let after = &t.xml[e2..];
        assert!(after[..after.find("</note>").unwrap()].contains("<staff>2</staff>"));
        // With another instrument, each channel stays its own part.
        let t = transcribe(
            &song(&n, &[(0, 0), (1, 40)], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert_eq!(t.xml.matches("<score-part ").count(), 2);
    }

    #[test]
    fn the_left_hand_staff_changes_clef_where_the_hand_moves_up() {
        // Left hand low for six bars, then above middle C for six (with one high bar in the
        // low passage, which doesn't change the clef).
        let mut n = Vec::new();
        for b in 0..12usize {
            for k in 0..4 {
                let at = (b * 4 + k) as f64;
                n.push((0, at, 1.0, 76 + (k as u8 % 3) * 2, 80));
                let left = if b >= 6 || b == 2 { 67 } else { 43 };
                n.push((1, at, 1.0, left - (k as u8 % 2) * 3, 80));
            }
        }
        let t = transcribe(
            &song(&n, &[(0, 0), (1, 0)], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert!(
            t.xml.contains("<clef number=\"2\"><sign>F</sign>"),
            "starts in bass"
        );
        let change = "<clef number=\"2\"><sign>G</sign><line>2</line></clef>";
        assert_eq!(t.xml.matches(change).count(), 1, "one change");
        let at = t.xml.find(change).unwrap();
        let bar = t.xml[..at].rfind("<measure number=\"").unwrap();
        assert!(t.xml[bar..].starts_with("<measure number=\"7\""));
        assert!(
            t.summary
                .iter()
                .any(|l| l.contains("lower staff to treble at bar 7")),
            "{:?}",
            t.summary
        );
    }

    #[test]
    fn both_hands_on_one_channel_are_told_apart() {
        // One piano channel: the left hand's chords sit just above middle C (C4 + E4 G4),
        // the right hand plays a melody an octave and more higher, sometimes with a chord.
        // Split at middle C, the left hand's chords would land on the treble staff.
        let mut n = Vec::new();
        for b in 0..4usize {
            let at = (b * 4) as f64;
            n.push((0, at, 1.0, 48, 80)); // C3
            n.push((0, at + 1.0, 1.0, 60, 80)); // C4
            n.push((0, at + 1.0, 1.0, 64, 80)); // E4
            n.push((0, at + 1.0, 1.0, 67, 80)); // G4
            n.push((0, at + 3.0, 1.0, 64, 80));
            n.push((0, at + 3.0, 1.0, 67, 80));
            n.push((0, at + 1.0, 2.0, 84, 80)); // C6 over them
            n.push((0, at + 1.0, 2.0, 79, 80)); // G5
            n.push((0, at + 3.0, 1.0, 81, 80)); // A5
        }
        let t = transcribe(&song(&n, &[(0, 0)], &[]), &TranscribeOptions::default()).unwrap();
        assert!(t.xml.contains("<staves>2</staves>"));
        let on_staff = |step: &str, octave: u8| -> Vec<bool> {
            let needle = format!("<step>{step}</step><octave>{octave}</octave>");
            t.xml
                .match_indices(&needle)
                .map(|(i, _)| {
                    let rest = &t.xml[i..];
                    rest[..rest.find("</note>").unwrap()].contains("<staff>2</staff>")
                })
                .collect()
        };
        // E4 and G4 belong to the left hand's chords: all on the lower staff.
        assert!(on_staff("E", 4).iter().all(|&low| low));
        assert!(on_staff("G", 4).iter().all(|&low| low));
        // The melody's G5 and A5 stay on the upper staff.
        assert!(on_staff("G", 5).iter().all(|&low| !low));
        assert!(on_staff("A", 5).iter().all(|&low| !low));
        assert!(
            t.summary
                .iter()
                .any(|l| l.contains("told apart by where each hand plays")),
            "{:?}",
            t.summary
        );
    }

    #[test]
    fn a_viola_part_moves_to_treble_clef_for_a_high_passage() {
        // Four bars around middle C, four around D5, four back down.
        let mut n = Vec::new();
        for b in 0..12usize {
            for k in 0..4 {
                let base = if (4..8).contains(&b) { 74 } else { 57 };
                n.push((0, (b * 4 + k) as f64, 1.0, base + (k as u8 % 2) * 2, 80));
            }
        }
        let t = transcribe(&song(&n, &[(0, 41)], &[]), &TranscribeOptions::default()).unwrap();
        let clefs: Vec<&str> = t
            .xml
            .match_indices("<clef>")
            .map(|(i, _)| &t.xml[i + 6..i + 20])
            .collect();
        assert_eq!(
            clefs,
            ["<sign>C</sign>", "<sign>G</sign>", "<sign>C</sign>"],
            "alto, treble, alto"
        );
        assert!(
            t.summary
                .iter()
                .any(|l| l.contains("to treble at bar 5, to alto at bar 9")),
            "{:?}",
            t.summary
        );
    }

    #[test]
    fn a_melody_is_taken_from_both_hands_on_one_channel() {
        // One piano channel: a melody (E5 D5 C5 D5, two bars) over a left hand that moves
        // while the melody holds, and a bass note on the downbeat of bar 3 while the melody
        // rests for a beat before coming back.
        let mut n = Vec::new();
        for (i, &k) in [76u8, 74, 72, 74].iter().enumerate() {
            n.push((0, i as f64 * 2.0, 2.0, k, 80)); // melody, half notes
            n.push((0, i as f64 * 2.0, 0.5, 48, 80)); // left hand with it
            n.push((0, i as f64 * 2.0 + 1.0, 0.5, 55, 80)); // left hand under the held note
        }
        n.push((0, 8.0, 1.0, 43, 80)); // bass note on the downbeat, melody resting
        n.push((0, 9.0, 3.0, 72, 80)); // melody back
        n.push((0, 12.0, 4.0, 72, 80));
        let t = transcribe(&song(&n, &[(0, 41)], &[]), &TranscribeOptions::default()).unwrap();
        // E5 D5 C5 D5 C5 C5 (some tied over barlines): no G2 or G3 from the left hand,
        // nothing in octave 3 or below.
        assert!(!t.xml.contains("<step>G</step>"));
        assert!(!t.xml.contains("<octave>3</octave>") && !t.xml.contains("<octave>2</octave>"));
        assert!(t.summary.iter().any(|l| l.contains("Viola, 6 notes")));
        assert!(
            t.summary
                .iter()
                .any(|l| l.contains("the melody (9 notes of chords and accompaniment left out)")),
            "{:?}",
            t.summary
        );
    }

    #[test]
    fn very_high_piano_passages_go_under_an_8va_line() {
        // Right hand: four bars on the staff, four bars up at G6–C7, four back, then one bar
        // that touches G6 alone (written with ledger lines, no line).
        let mut n = Vec::new();
        for b in 0..13usize {
            for k in 0..4 {
                let at = (b * 4 + k) as f64;
                let right = match b {
                    4..=7 => 91 + (k as u8 % 2) * 5,
                    12 => 79 + (k as u8 % 2) * 12,
                    _ => 72 + (k as u8 % 2) * 4,
                };
                n.push((0, at, 1.0, right, 80));
                n.push((1, at, 1.0, 48, 80));
            }
        }
        let t = transcribe(
            &song(&n, &[(0, 0), (1, 0)], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        let start = "<octave-shift type=\"down\" size=\"8\" number=\"1\"/>";
        assert_eq!(t.xml.matches(start).count(), 1, "one 8va line");
        assert_eq!(t.xml.matches("<octave-shift type=\"stop\"").count(), 1);
        let at = t.xml.find(start).unwrap();
        let bar = t.xml[..at].rfind("<measure number=\"").unwrap();
        assert!(t.xml[bar..].starts_with("<measure number=\"5\""));
        // The notes keep their true pitch: G6 is still octave 6.
        assert!(t.xml.contains("<step>G</step><octave>6</octave>"));
        assert!(
            t.summary
                .iter()
                .any(|l| l.contains("8va on the upper staff, bars 5–8")),
            "{:?}",
            t.summary
        );
    }

    #[test]
    fn dynamics_mark_only_lasting_changes() {
        let dyn_marks = |xml: &str| -> Vec<String> {
            xml.match_indices("<dynamics><")
                .map(|(i, _)| xml[i + 11..].split('/').next().unwrap().to_string())
                .collect()
        };
        // Soft for four bars, loud for four: p then f.
        let t = transcribe(
            &song(&hands(8, |b| if b < 4 { 50 } else { 96 }), &[], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert_eq!(dyn_marks(&t.xml), vec!["p", "f"]);
        // One loud bar among soft ones: no mark for it.
        let t = transcribe(
            &song(&hands(8, |b| if b == 3 { 96 } else { 50 }), &[], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert_eq!(dyn_marks(&t.xml), vec!["p"]);
        // Every note the same: no dynamics at all.
        let t = transcribe(
            &song(&hands(8, |_| 100), &[], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert!(dyn_marks(&t.xml).is_empty());
        assert!(t.summary.iter().any(|l| l.contains("no dynamics")));
        // A gradual build: a hairpin from the first level to the last.
        let steps = [49u8, 49, 64, 64, 80, 80, 96, 96, 96, 96];
        let t = transcribe(
            &song(&hands(10, |b| steps[b]), &[], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert_eq!(dyn_marks(&t.xml), vec!["p", "f"]);
        assert!(t.xml.contains("<wedge type=\"crescendo\"/>"));
        assert!(t.xml.contains("<wedge type=\"stop\"/>"));
    }

    #[test]
    fn pedal_is_con_ped_when_constant_and_marked_when_occasional() {
        let n = hands(8, |_| 70);
        // Changed every bar (a release and press on the same beat): "con Ped." once.
        let every: Vec<(u8, f64, bool)> = (0..8)
            .flat_map(|b| [(0u8, b as f64 * 4.0, false), (0, b as f64 * 4.0, true)])
            .collect();
        let t = transcribe(&song(&n, &[], &every), &TranscribeOptions::default()).unwrap();
        assert_eq!(t.xml.matches("con Ped.").count(), 1);
        assert!(!t.xml.contains("<pedal "));
        // Pressed once in bar 3 and released in bar 4: Ped. and *.
        let once = [(0u8, 8.0, true), (0, 14.0, false)];
        let t = transcribe(&song(&n, &[], &once), &TranscribeOptions::default()).unwrap();
        assert!(!t.xml.contains("con Ped."));
        assert!(t.xml.contains("<pedal type=\"start\""));
        assert!(t.xml.contains("<pedal type=\"stop\""));
        // Not on other instruments.
        let t = transcribe(
            &song(&n, &[(0, 40), (1, 40)], &once),
            &TranscribeOptions::default(),
        )
        .unwrap();
        assert!(!t.xml.contains("<pedal "));
    }

    #[test]
    fn instruments_get_their_own_clef_transposition_and_line() {
        let melody: Vec<(u8, f64, f64, u8, u8)> = (0..16)
            .flat_map(|i| {
                let at = i as f64;
                // A tune with a chord under it on every other beat.
                let mut v = vec![(0u8, at, 1.0, [60u8, 62, 64, 65][i % 4], 80)];
                if i % 2 == 0 {
                    v.push((0, at, 1.0, 55, 80));
                }
                v
            })
            .collect();
        let part = |program: u8| {
            transcribe(
                &song(&melody, &[(0, program)], &[]),
                &TranscribeOptions::default(),
            )
            .unwrap()
        };
        // Viola: alto clef, one line (the top notes), concert pitch.
        let v = part(41);
        assert!(v.xml.contains("<part-name>Viola</part-name>"));
        assert!(v.xml.contains("<clef><sign>C</sign><line>3</line></clef>"));
        assert!(!v.xml.contains("<chord/>"));
        assert!(
            v.summary
                .iter()
                .any(|l| l.contains("the melody (8 notes of chords and accompaniment left out)")),
            "{:?}",
            v.summary
        );
        // Clarinet in B♭: written a major 2nd up, two sharps more, marked as transposing.
        let c = part(71);
        assert!(c.xml.contains("<part-name>Clarinet in B♭</part-name>"));
        assert!(c.xml.contains("<key><fifths>2</fifths>"));
        assert!(
            c.xml.contains(
                "<transpose><diatonic>-1</diatonic><chromatic>-2</chromatic></transpose>"
            )
        );
        assert!(c.xml.contains("<step>D</step><octave>4</octave>")); // C4 sounds, D4 written
        // Read back, every part sounds as the original did.
        for program in [41u8, 71, 60, 65, 66, 72, 24, 43] {
            let t = part(program);
            let back = convert_str(&t.xml, &ConvertOptions::default()).unwrap().smf;
            let keys: Vec<u8> = notes_of(&back).iter().map(|n| n.2).collect();
            assert!(
                keys.iter().all(|k| [60, 62, 64, 65, 55].contains(k)),
                "program {program}: {keys:?}"
            );
        }
        // Guitar: treble clef an octave down, chords kept.
        let g = part(24);
        assert!(
            g.xml
                .contains("<clef-octave-change>-1</clef-octave-change>")
        );
        assert!(g.xml.contains("<chord/>"));
        // Bass guitar keeps the bottom note.
        let b = part(33);
        assert!(b.summary.iter().any(|l| l.contains("the bass line (")));
        // Range: a flute can't play below C4.
        let low: Vec<(u8, f64, f64, u8, u8)> = (0..8)
            .map(|i| (0u8, i as f64, 1.0, 50 + (i % 3) as u8, 80))
            .collect();
        let f = transcribe(&song(&low, &[(0, 73)], &[]), &TranscribeOptions::default()).unwrap();
        assert!(
            f.summary
                .iter()
                .any(|l| l.contains("below its range (lowest C4): --transpose 12 would fit")),
            "{:?}",
            f.summary
        );
        // Instruments without standard rules are left as before.
        let pad = part(88);
        assert!(!pad.xml.contains("<transpose>"));
    }

    #[test]
    fn accidentals_are_printed_and_last_the_bar() {
        // Two bars of C major, then F♯, F♯ again (no new sign), F natural (sign), then F♯
        // (sign again).
        let notes: Vec<(u8, f64, f64, u8, u8)> = [60u8, 64, 65, 67, 65, 64, 65, 62, 66, 66, 65, 66]
            .iter()
            .enumerate()
            .map(|(i, &k)| (0u8, i as f64, 1.0, k, 80))
            .collect();
        let t = transcribe(
            &song(&notes, &[(0, 73)], &[]),
            &TranscribeOptions::default(),
        )
        .unwrap();
        let signs: Vec<&str> = t
            .xml
            .match_indices("<accidental>")
            .map(|(i, _)| t.xml[i + 12..].split('<').next().unwrap())
            .collect();
        assert_eq!(signs, vec!["sharp", "natural", "sharp"]);
    }

    #[test]
    fn written_keys_for_transposing_instruments() {
        assert_eq!(written_fifths(0, 2), 2); // concert C → D for B♭ instruments
        assert_eq!(written_fifths(0, 9), 3); // → A for E♭ alto sax
        assert_eq!(written_fifths(0, 7), 1); // → G for horn in F
        assert_eq!(written_fifths(-3, 2), -1); // concert E♭ → F
        assert_eq!(written_fifths(5, 2), 7); // concert B → C♯
        assert_eq!(written_fifths(0, 12), 0); // octave instruments keep the key
        assert_eq!(key_alter("F", 1), 1);
        assert_eq!(key_alter("B", -1), -1);
        assert_eq!(key_alter("E", -1), 0);
    }

    #[test]
    fn note_values() {
        assert_eq!(note_type(4, 16), Some(("quarter", false)));
        assert_eq!(note_type(6, 16), Some(("quarter", true)));
        assert_eq!(note_type(5, 16), None);
        let m = Measure {
            start: 0,
            len: 16,
            time: (4, 4),
            show_time: true,
        };
        assert_eq!(split_values(5, 0, &m, 16, true), vec![4, 1]);
        assert_eq!(split_values(8, 4, &m, 16, true), vec![4, 4]); // split at the half bar
        assert_eq!(split_values(16, 0, &m, 16, true), vec![16]);
    }

    #[test]
    fn saves_mxl_that_reads_back() {
        let xml = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/ode-to-joy.musicxml"
        ))
        .unwrap();
        let p = std::env::temp_dir().join(format!("mpp-save-{}.mxl", std::process::id()));
        save(&xml, &p).unwrap();
        assert_eq!(crate::musicxml::read_file(&p).unwrap(), xml);
        let _ = std::fs::remove_file(&p);
    }
}
