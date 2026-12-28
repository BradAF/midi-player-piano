// SPDX-License-Identifier: GPL-3.0-or-later
//! Instant start: plays a song from its first real note, leaving out the silence, count-in or
//! metronome before it.
//!
//! A count-in is at least three hits from the very start, all on count-in sounds (side stick,
//! sticks, hi-hat, metronome, cowbell, claves, woodblock), whole beats apart, over at most eight
//! beats ("1, 2, 3, 4", or "1 . 2 . 1 2 3 4"). Anything else is music: a drum fill or groove that
//! opens a song stays.

use anyhow::{Result, anyhow};
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use std::collections::{BTreeMap, HashMap};

use crate::gm;

/// The drum sounds songs are counted in with.
fn counts_in(ch: u8, key: u8, program: Option<u8>) -> bool {
    if ch == gm::DRUM_CHANNEL {
        // Sticks, metronome click and bell, side stick, hi-hats, cowbell, claves, woodblocks.
        matches!(key, 31 | 33 | 34 | 37 | 42 | 44 | 46 | 56 | 75..=77)
    } else {
        program == Some(115) // Woodblock
    }
}

/// A song without its lead-in.
pub struct Trimmed {
    pub smf: Vec<u8>,
    /// How many quarter notes earlier everything now falls.
    pub beats: f64,
    /// What was left out, for the song details.
    pub summary: String,
}

/// Leaves out what comes before a song's first real note. `None` if it starts (almost) at once,
/// or isn't timed in beats on one timeline.
pub fn trim(bytes: &[u8]) -> Result<Option<Trimmed>> {
    let mut smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let Timing::Metrical(ppq) = smf.header.timing else {
        return Ok(None);
    };
    if smf.header.format == midly::Format::Sequential {
        return Ok(None);
    }
    let ppq = ppq.as_int().max(1) as u64;
    let Some((cut, hits)) = first_real_note(&smf, ppq) else {
        return Ok(None);
    };
    // The voices and settings sent before it keep their order in a moment at the start (a
    // sixteenth note), so a keyboard has time to take them in.
    let lead = cut.min(ppq / 4);
    if cut <= ppq / 2 {
        return Ok(None);
    }
    let secs = seconds(&smf, cut, ppq);
    for track in smf.tracks.iter_mut() {
        let mut dropped: HashMap<(u8, u8), usize> = HashMap::new();
        let (mut tick, mut last) = (0u64, 0u64);
        let mut kept = Vec::with_capacity(track.len());
        for e in track.iter() {
            tick += e.delta.as_int() as u64;
            if let TrackEventKind::Midi { channel, message } = e.kind {
                let note = |key: midly::num::u7| (channel.as_int(), key.as_int());
                match message {
                    MidiMessage::NoteOn { key, vel } if vel > 0 => {
                        if tick < cut {
                            *dropped.entry(note(key)).or_default() += 1;
                            continue;
                        }
                    }
                    MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                        if let Some(n) = dropped.get_mut(&note(key)).filter(|n| **n > 0) {
                            *n -= 1;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            let at = if tick < cut {
                tick * lead / cut
            } else {
                tick - cut + lead
            };
            let mut e = *e;
            e.delta = midly::num::u28::new((at - last) as u32);
            last = at;
            kept.push(e);
        }
        *track = kept;
    }
    let mut out = Vec::new();
    smf.write_std(&mut out)
        .map_err(|e| anyhow!("writing MIDI: {e}"))?;
    Ok(Some(Trimmed {
        smf: out,
        beats: (cut - lead) as f64 / ppq as f64,
        summary: format!(
            "Instant start: {secs:.1} seconds before the music left out{}",
            if hits > 0 {
                format!(" (a count-in of {hits})")
            } else {
                String::new()
            }
        ),
    }))
}

/// Where the music starts, and how many count-in hits come before it.
fn first_real_note(smf: &Smf, ppq: u64) -> Option<(u64, usize)> {
    let tol = (ppq / 8).max(1);
    // The beat a count-in counts: the time signature's, up to a quarter note.
    let mut unit = ppq;
    let mut programs: BTreeMap<(u64, u8), u8> = BTreeMap::new();
    let mut notes: Vec<(u64, u8, u8)> = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0u64;
        for e in track {
            tick += e.delta.as_int() as u64;
            match e.kind {
                TrackEventKind::Midi { channel, message } => match message {
                    MidiMessage::NoteOn { key, vel } if vel > 0 => {
                        notes.push((tick, channel.as_int(), key.as_int()));
                    }
                    MidiMessage::ProgramChange { program } => {
                        programs.insert((tick, channel.as_int()), program.as_int());
                    }
                    _ => {}
                },
                TrackEventKind::Meta(MetaMessage::TimeSignature(_, d, ..)) if tick == 0 => {
                    unit = ((ppq * 4) >> d.min(6)).clamp(1, ppq);
                }
                _ => {}
            }
        }
    }
    notes.sort_unstable();
    let first = notes.first()?.0;
    let program = |ch: u8, t: u64| {
        let before = programs.range(..=(t, u8::MAX)).rev();
        before.filter(|(k, _)| k.1 == ch).map(|(_, &p)| p).next()
    };
    let mut hits = Vec::new();
    let mut music = None;
    for &(t, ch, key) in &notes {
        if !counts_in(ch, key, program(ch, t)) {
            // Music struck together with a count-in sound starts there.
            while hits.last().is_some_and(|&h| h + tol >= t) {
                music = hits.pop();
            }
            music = music.or(Some(t));
            break;
        }
        if hits.last().is_none_or(|&h| t > h + tol) {
            hits.push(t);
        }
    }
    let whole_beats = hits.windows(2).all(|w| {
        let gap = w[1] - w[0];
        let beats = (gap + unit / 2) / unit;
        beats >= 1 && gap.abs_diff(beats * unit) <= tol
    });
    match music {
        Some(m) if hits.len() >= 3 && whole_beats && m - first <= 8 * unit + tol => {
            Some((m, hits.len()))
        }
        _ => Some((first, 0)),
    }
}

/// The time a tick falls at.
fn seconds(smf: &Smf, at: u64, ppq: u64) -> f64 {
    let mut tempo = BTreeMap::from([(0, 500_000u32)]);
    for track in &smf.tracks {
        let mut tick = 0u64;
        for e in track {
            tick += e.delta.as_int() as u64;
            if let TrackEventKind::Meta(MetaMessage::Tempo(t)) = e.kind {
                tempo.insert(tick, t.as_int());
            }
        }
    }
    let changes: Vec<(u64, u32)> = tempo.into_iter().filter(|t| t.0 < at).collect();
    let mut us = 0.0;
    for (i, &(t, per)) in changes.iter().enumerate() {
        let next = changes.get(i + 1).map_or(at, |c| c.0);
        us += (next - t) as f64 * per as f64 / ppq as f64;
    }
    us / 1e6
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};
    use crate::song::Song;

    /// Drum hits (beat, key) and a four-note tune from beat `tune`, at 120 BPM.
    fn song(drums: &[(f64, u8)], tune: u64) -> Vec<u8> {
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(120.0));
        t.push(0, EventKind::time_signature(4, 4));
        t.push(240, EventKind::Channel(vec![0xC0, 40]));
        for &(b, key) in drums {
            let at = (b * 480.0) as u64;
            t.push(at, EventKind::Channel(vec![0x99, key, 90]));
            t.push(at + 60, EventKind::Channel(vec![0x89, key, 0]));
        }
        for k in 0..4 {
            t.push((tune + k) * 480, EventKind::Channel(vec![0x90, 60, 90]));
            t.push(
                (tune + k) * 480 + 400,
                EventKind::Channel(vec![0x80, 60, 0]),
            );
        }
        sort_track(&mut t, true);
        write(&[t], 480)
    }

    /// Notes as (time in ms, channel, key).
    fn notes(bytes: &[u8]) -> Vec<(u64, u8, u8)> {
        let s = Song::from_smf_bytes(bytes, "").unwrap();
        s.messages
            .iter()
            .filter(|m| m.msg[0] & 0xF0 == 0x90 && m.msg[2] > 0)
            .map(|m| (m.at_us / 1000, m.msg[0] & 15, m.msg[1]))
            .collect()
    }

    #[test]
    fn silence_goes_and_the_voices_stay() {
        let t = trim(&song(&[], 8)).unwrap().unwrap();
        assert_eq!(notes(&t.smf)[0], (125, 0, 60));
        assert_eq!(notes(&t.smf).len(), 4);
        assert_eq!(t.beats, 7.75);
        assert!(t.summary.contains("4.0 seconds"), "{}", t.summary);
        let s = Song::from_smf_bytes(&t.smf, "").unwrap();
        let voice = s.messages.iter().find(|m| m.msg == [0xC0, 40]).unwrap();
        assert!(voice.at_us < 125_000, "the voice is chosen before the tune");
        assert!(trim(&t.smf).unwrap().is_none(), "nothing more to do");
        assert!(trim(&song(&[], 0)).unwrap().is_none());
    }

    #[test]
    fn count_ins_go() {
        for drums in [
            vec![(4.0, 37), (5.0, 37), (6.0, 37), (7.0, 37)],
            // "1 . 2 . 1 2 3 4", a little loose.
            vec![
                (0.0, 42),
                (2.02, 42),
                (4.0, 42),
                (5.0, 42),
                (6.0, 42),
                (7.03, 42),
            ],
            vec![(4.0, 34), (5.0, 33), (6.0, 33), (7.0, 33)],
        ] {
            let t = trim(&song(&drums, 8)).unwrap().unwrap();
            assert_eq!(notes(&t.smf).len(), 4, "{drums:?}");
            assert_eq!(notes(&t.smf)[0], (125, 0, 60), "{drums:?}");
            assert!(t.summary.contains("count-in"), "{}", t.summary);
        }
        // A fill after the count belongs to the song.
        let fill = [(4.0, 42), (5.0, 42), (6.0, 42), (7.0, 42), (7.5, 38)];
        let t = trim(&song(&fill, 8)).unwrap().unwrap();
        assert_eq!(notes(&t.smf)[0], (125, 9, 38));
        // The hi-hat that plays with the band's first note does too.
        let joined = [(4.0, 42), (5.0, 42), (6.0, 42), (7.0, 42), (8.0, 42)];
        let t = trim(&song(&joined, 8)).unwrap().unwrap();
        assert_eq!(notes(&t.smf).len(), 5);
    }

    #[test]
    fn drum_intros_stay() {
        let groove: Vec<(f64, u8)> = (0..16).map(|k| (k as f64 / 2.0, 42)).collect();
        let long: Vec<(f64, u8)> = (0..16).map(|k| (k as f64, 42)).collect();
        for (drums, tune) in [
            (groove, 8),
            (long, 16),
            (vec![(0.0, 36), (1.0, 38), (2.0, 36), (3.0, 38)], 4),
            (vec![(0.0, 42), (1.0, 42)], 2),
        ] {
            assert!(trim(&song(&drums, tune)).unwrap().is_none(), "{drums:?}");
        }
    }

    #[test]
    fn the_same_beat_is_the_same_place_with_and_without_the_lead_in() {
        let dir = std::env::temp_dir().join(format!("mpp-intro-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mid");
        std::fs::write(&path, song(&[], 8)).unwrap();
        let load = |skip_intro| {
            let options = crate::song::LoadOptions {
                skip_intro,
                ..Default::default()
            };
            Song::load(&path, &options).unwrap()
        };
        let (whole, short) = (load(false), load(true));
        let last = |s: &Song| {
            let on = |m: &&crate::song::TimedMessage| m.msg[0] == 0x90 && m.msg[2] > 0;
            s.messages.iter().rfind(on).unwrap().at_us
        };
        assert_eq!(last(&whole) - last(&short), 3_875_000);
        assert_eq!(
            short.beats.us_at(whole.beats.beat_at(last(&whole))),
            last(&short)
        );
        // Switched on during the silence: from the top.
        assert_eq!(short.beats.us_at(whole.beats.beat_at(1_000_000)), 0);
        assert!(
            short
                .info
                .performance
                .iter()
                .any(|l| l.contains("Instant start"))
        );
        assert!(whole.info.performance.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
