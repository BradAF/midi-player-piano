// SPDX-License-Identifier: GPL-3.0-or-later
//! Finding solo lines, for the config's `[solo]` voices.
//!
//! Some keyboards have expressive solo voices, such as Yamaha's "Sweet!" voices: samples with
//! natural vibrato and breath built in. They suit a lone melody, but in harmony or in a section
//! every note wavers on its own, and together they sound out of tune. So a `[solo]` voice is
//! used only on a channel that is a solo line for the whole song:
//!
//! 1. **One note at a time:** at most 5% of its notes sound together with another of its notes
//!    (a chord, or an overlap longer than a sixteenth note).
//! 2. **Not doubled:** at most 25% of its notes sound while another channel on the same
//!    instrument is playing, so two trumpets in harmony keep the ordinary voice, while two
//!    trumpets taking turns are both solo lines.
//! 3. **Held notes:** at least 10% of its notes last a beat or longer, so the voice's vibrato
//!    has time to come in. Short, punchy parts gain nothing from it.
//! 4. **One instrument:** the channel plays the whole song on one instrument, with at least
//!    8 notes.
//!
//! **Slurs.** On these voices every note starts with the sample's attack (on a flute, the
//! breath of the tongue starting the note), and a keyboard without a mono or legato mode, such
//! as the DGX-205, restarts it on every note. A player tongues the first note after a rest and
//! slurs the rest. So, on a solo line, a note joined to the one before is struck softer (64% of
//! its loudness), which softens the attack; the first note after a rest or a breath keeps it.
//! Chosen by ear on the DGX-205's Sweet! Flute, over a slower attack time (CC 73) and over
//! portamento control (CC 84), whose attack came and went unpredictably.
//!
//! The decision is made for the whole song, not section by section: changing voices
//! mid-song can cut off a ringing note, and the two voices differ in loudness and tone, so the
//! change would be heard as a seam.

use anyhow::{Result, anyhow};
use midly::num::u7;
use midly::{MidiMessage, Smf, Timing, TrackEventKind};

use crate::channels::Voice;
use crate::gm;

/// A channel that is a solo line, with the voice it asks for and the `[solo]` voice to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Solo {
    pub channel: u8,
    pub asked: Voice,
    pub voice: Voice,
}

/// How a solo line is described in the song details.
pub const REASON: &str = "a solo line: one note at a time, not doubled, with held notes";

/// How hard a slurred note is struck, relative to its loudness.
pub const SLUR: f64 = 0.64;

/// Notes slurred on each solo channel: (channel, count).
pub type Slurred = Vec<(u8, usize)>;

/// Slurs the solo lines: each note that starts where the one before it ends (or while it still
/// sounds) is struck at [`SLUR`] of its loudness, so only the first note after a rest has the
/// voice's attack. Never below pianissimo (33) unless the note was already softer. Returns
/// the new file and how many notes were slurred on each channel.
pub fn slur(bytes: &[u8], solos: &[Solo]) -> Result<(Vec<u8>, Slurred)> {
    if solos.is_empty() {
        return Ok((bytes.to_vec(), Vec::new()));
    }
    let mut smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let Timing::Metrical(ppq) = smf.header.timing else {
        return Ok((bytes.to_vec(), Vec::new()));
    };
    let tol = (ppq.as_int() as u64 / 16).max(1);
    // Every note on a solo channel: (start, end, track, event index of its note-on).
    let mut out = Vec::new();
    for s in solos {
        let ch = s.channel;
        let mut events: Vec<(u64, usize, usize, bool, u8)> = Vec::new(); // tick, track, index, on, key
        for (ti, t) in smf.tracks.iter().enumerate() {
            let mut tick = 0u64;
            for (ei, e) in t.iter().enumerate() {
                tick += e.delta.as_int() as u64;
                if let TrackEventKind::Midi { channel, message } = e.kind {
                    if channel.as_int() != ch {
                        continue;
                    }
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel > 0 => {
                            events.push((tick, ti, ei, true, key.as_int()))
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            events.push((tick, ti, ei, false, key.as_int()))
                        }
                        _ => {}
                    }
                }
            }
        }
        // Note-offs before note-ons at the same tick.
        events.sort_by_key(|e| (e.0, e.3, e.1, e.2));
        let mut notes: Vec<(u64, u64, usize, usize)> = Vec::new();
        let mut open: Vec<Vec<usize>> = vec![Vec::new(); 128];
        for &(tick, ti, ei, on, key) in &events {
            if on {
                open[key as usize].push(notes.len());
                notes.push((tick, u64::MAX, ti, ei));
            } else if !open[key as usize].is_empty() {
                let i = open[key as usize].remove(0);
                notes[i].1 = tick;
            }
        }
        notes.sort_by_key(|n| (n.0, n.2, n.3));
        let mut slurred = 0;
        let mut latest_end = 0u64; // when the notes so far stop sounding
        for (i, &(start, end, ti, ei)) in notes.iter().enumerate() {
            let joined = i > 0 && latest_end + tol >= start;
            latest_end = latest_end.max(end.min(u64::MAX - tol));
            if !joined {
                continue;
            }
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOn { key, vel },
            } = smf.tracks[ti][ei].kind
            {
                // Not below pianissimo (33), as with the performance's soft floor, unless the
                // note was already softer.
                let v = vel.as_int();
                let v = ((v as f64 * SLUR).round() as u8).max(v.min(33)).max(1);
                smf.tracks[ti][ei].kind = TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::NoteOn {
                        key,
                        vel: u7::new(v),
                    },
                };
                slurred += 1;
            }
        }
        out.push((ch, slurred));
    }
    let mut bytes = Vec::new();
    smf.write_std(&mut bytes)
        .map_err(|e| anyhow!("writing MIDI: {e}"))?;
    Ok((bytes, out))
}

#[derive(Clone, Copy)]
struct Note {
    start: u64,
    end: u64,
}

/// The channels of a Standard MIDI File that are solo lines and have a `[solo]` voice.
pub fn find(bytes: &[u8], config: &crate::config::Config) -> Result<Vec<Solo>> {
    if config.solo.is_empty() {
        return Ok(Vec::new());
    }
    let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let Timing::Metrical(ppq) = smf.header.timing else {
        return Ok(Vec::new());
    };
    let beat = ppq.as_int().max(1) as u64;

    // Every note, with the voice its channel was on when it started.
    let mut events: Vec<(u64, usize, u8, MidiMessage)> = Vec::new();
    for (ti, t) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        for e in t {
            tick += e.delta.as_int() as u64;
            if let TrackEventKind::Midi { channel, message } = e.kind {
                events.push((tick, ti, channel.as_int(), message));
            }
        }
    }
    // Program and bank changes before notes at the same tick; note-offs before note-ons.
    let order = |m: &MidiMessage| match m {
        MidiMessage::Controller { .. } | MidiMessage::ProgramChange { .. } => 0,
        MidiMessage::NoteOff { .. } | MidiMessage::NoteOn { .. } => 1,
        _ => 2,
    };
    events.sort_by_key(|e| (e.0, order(&e.3), e.1));
    let mut bank = [(0u8, 0u8); 16];
    let mut program = [0u8; 16];
    let mut voices: [Vec<Voice>; 16] = Default::default();
    let mut notes: [Vec<Note>; 16] = Default::default();
    let mut open: [[Vec<usize>; 128]; 16] =
        std::array::from_fn(|_| std::array::from_fn(|_| Vec::new()));
    for &(tick, _, ch, m) in &events {
        let c = ch as usize;
        match m {
            MidiMessage::Controller { controller, value } if controller == 0 => {
                bank[c].0 = value.as_int()
            }
            MidiMessage::Controller { controller, value } if controller == 32 => {
                bank[c].1 = value.as_int()
            }
            MidiMessage::ProgramChange { program: p } => program[c] = p.as_int(),
            MidiMessage::NoteOn { key, vel } if vel > 0 => {
                let v = Voice {
                    bank: (bank[c] != (0, 0)).then_some(bank[c]),
                    program: program[c],
                };
                if !voices[c].contains(&v) {
                    voices[c].push(v);
                }
                open[c][key.as_int() as usize].push(notes[c].len());
                notes[c].push(Note {
                    start: tick,
                    end: u64::MAX,
                });
            }
            MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. }
                if !open[c][key.as_int() as usize].is_empty() =>
            {
                let i = open[c][key.as_int() as usize].remove(0);
                notes[c][i].end = tick;
            }
            _ => {}
        }
    }
    for list in notes.iter_mut() {
        let last = list.iter().map(|n| n.start).max().unwrap_or(0);
        for n in list.iter_mut().filter(|n| n.end == u64::MAX) {
            n.end = last.max(n.start) + beat;
        }
    }

    let mut out = Vec::new();
    for ch in 0..16u8 {
        let c = ch as usize;
        if ch == gm::DRUM_CHANNEL || voices[c].len() != 1 || notes[c].len() < 8 {
            continue;
        }
        let asked = voices[c][0];
        let Some(voice) = config.solo_voice(asked) else {
            continue;
        };
        if is_solo_line(ch, asked, &notes, &voices, beat) {
            out.push(Solo {
                channel: ch,
                asked,
                voice,
            });
        }
    }
    Ok(out)
}

fn is_solo_line(
    ch: u8,
    asked: Voice,
    notes: &[Vec<Note>; 16],
    voices: &[Vec<Voice>; 16],
    beat: u64,
) -> bool {
    let mine = &notes[ch as usize];
    let n = mine.len();
    // 1. One note at a time.
    let chord = (beat / 16).max(1);
    let overlap = (beat / 4).max(1);
    let together = (0..n)
        .filter(|&i| {
            mine.iter().enumerate().any(|(j, o)| {
                j != i
                    && (o.start.abs_diff(mine[i].start) <= chord
                        || (o.start < mine[i].start && o.end > mine[i].start + overlap))
            })
        })
        .count();
    if together * 20 > n {
        return false;
    }
    // 2. Not doubled by another channel on the same instrument.
    let same: Vec<&Vec<Note>> = (0..16usize)
        .filter(|&o| o != ch as usize && voices[o].iter().any(|v| v.program == asked.program))
        .filter(|&o| o != gm::DRUM_CHANNEL as usize)
        .map(|o| &notes[o])
        .collect();
    let doubled = mine
        .iter()
        .filter(|m| {
            same.iter().any(|other| {
                other.iter().any(|o| {
                    o.start < m.end
                        && o.end > m.start
                        && overlap_len(o, m) > overlap.min((m.end - m.start) / 2)
                })
            })
        })
        .count();
    if doubled * 4 > n {
        return false;
    }
    // 3. Held notes.
    let held = mine.iter().filter(|m| m.end - m.start >= beat).count();
    held * 10 >= n
}

fn overlap_len(a: &Note, b: &Note) -> u64 {
    a.end.min(b.end).saturating_sub(a.start.max(b.start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    fn config() -> crate::config::Config {
        crate::config::parse(
            r#"
[solo]
74 = "0/114/74"
57 = "0/115/57"
"#,
        )
        .unwrap()
    }

    /// A track on `ch` playing `program`, with (start, length, key) notes in beats (ppq 480).
    fn part(ch: u8, program: u8, notes: &[(f64, f64, u8)]) -> Track {
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xC0 | ch, program]));
        for &(s, l, k) in notes {
            let a = (s * 480.0) as u64;
            let b = ((s + l) * 480.0) as u64;
            t.push(a, EventKind::Channel(vec![0x90 | ch, k, 90]));
            t.push(b, EventKind::Channel(vec![0x80 | ch, k, 0]));
        }
        sort_track(&mut t, true);
        t
    }

    fn melody(offset: u8) -> Vec<(f64, f64, u8)> {
        // Eight bars of a tune: quarters, with a held half note every bar.
        let mut v = Vec::new();
        for bar in 0..8 {
            let b = bar as f64 * 4.0;
            v.push((b, 1.0, 72 + offset));
            v.push((b + 1.0, 1.0, 74 + offset));
            v.push((b + 2.0, 2.0, 76 + offset - (bar % 3) as u8));
        }
        v
    }

    fn solos(tracks: Vec<Track>) -> Vec<u8> {
        find(&write(&tracks, 480), &config())
            .unwrap()
            .iter()
            .map(|s| s.channel)
            .collect()
    }

    #[test]
    fn a_lone_flute_melody_is_a_solo_line() {
        let chords: Vec<(f64, f64, u8)> = (0..8)
            .flat_map(|b| [48u8, 52, 55].map(|k| (b as f64 * 4.0, 4.0, k)))
            .collect();
        let s = find(
            &write(&[part(3, 73, &melody(0)), part(0, 0, &chords)], 480),
            &config(),
        )
        .unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].channel, 3);
        assert_eq!(s[0].asked, Voice::gm(73));
        assert_eq!(
            s[0].voice,
            Voice {
                bank: Some((0, 114)),
                program: 73
            }
        );
    }

    #[test]
    fn chords_harmony_and_short_notes_are_not_solo_lines() {
        // Flute playing chords.
        let chords: Vec<(f64, f64, u8)> = melody(0)
            .into_iter()
            .flat_map(|(s, l, k)| [(s, l, k), (s, l, k - 4)])
            .collect();
        assert!(solos(vec![part(0, 73, &chords)]).is_empty());
        // Two trumpets in harmony: doubled.
        assert!(
            solos(vec![
                part(0, 56, &melody(0)),
                part(
                    1,
                    56,
                    &melody(0)
                        .iter()
                        .map(|&(s, l, k)| (s, l, k - 3))
                        .collect::<Vec<_>>()
                )
            ])
            .is_empty()
        );
        // Short, punchy notes only.
        let stabs: Vec<(f64, f64, u8)> = (0..32).map(|i| (i as f64, 0.25, 72)).collect();
        assert!(solos(vec![part(0, 56, &stabs)]).is_empty());
        // An instrument without a [solo] voice.
        assert!(solos(vec![part(0, 40, &melody(0))]).is_empty());
    }

    #[test]
    fn trumpets_taking_turns_are_both_solo_lines() {
        let first: Vec<(f64, f64, u8)> = melody(0).into_iter().filter(|n| n.0 < 16.0).collect();
        let second: Vec<(f64, f64, u8)> = melody(0).into_iter().filter(|n| n.0 >= 16.0).collect();
        let s = solos(vec![
            part(
                0,
                56,
                &[
                    first.clone(),
                    first.iter().map(|&(s, l, k)| (s + 32.0, l, k)).collect(),
                ]
                .concat(),
            ),
            part(1, 56, &second),
        ]);
        assert_eq!(s, vec![0, 1]);
    }

    #[test]
    fn slurs_soften_joined_notes_but_not_the_first_after_a_rest() {
        // Two phrases of joined quarter notes, separated by a beat's rest.
        let notes: Vec<(f64, f64, u8)> = vec![
            (0.0, 1.0, 72),
            (1.0, 1.0, 74),
            (2.0, 1.08, 76), // held a little into the next, as legato does
            (3.0, 1.0, 77),
            (5.0, 1.0, 79), // after a rest
            (6.0, 2.0, 77),
        ];
        let bytes = write(&[part(3, 73, &notes)], 480);
        let solos = find(&bytes, &config()).unwrap_or_default();
        // Too few notes to count as a solo line; slur it as if it were one.
        assert!(solos.is_empty());
        let solo = Solo {
            channel: 3,
            asked: Voice::gm(73),
            voice: Voice::gm(73),
        };
        let (out, counts) = slur(&bytes, &[solo]).unwrap();
        assert_eq!(counts, vec![(3, 4)]);
        let smf = Smf::parse(&out).unwrap();
        let vels: Vec<u8> = smf.tracks[0]
            .iter()
            .filter_map(|e| match e.kind {
                TrackEventKind::Midi {
                    message: MidiMessage::NoteOn { vel, .. },
                    ..
                } if vel > 0 => Some(vel.as_int()),
                _ => None,
            })
            .collect();
        assert_eq!(vels, vec![90, 58, 58, 58, 90, 58]);
    }

    #[test]
    fn legato_overlaps_still_count_as_one_note_at_a_time() {
        // Each note held a little into the next, as a performance's legato does.
        let legato: Vec<(f64, f64, u8)> = melody(0)
            .into_iter()
            .map(|(s, l, k)| (s, l + 0.08, k))
            .collect();
        assert_eq!(solos(vec![part(2, 73, &legato)]), vec![2]);
    }
}
