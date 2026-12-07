// SPDX-License-Identifier: GPL-3.0-or-later
//! Effect settings: reverb, chorus, detune (celeste), tremolo, phaser and brightness.
//!
//! These are General MIDI "effects depth" controllers (CC 91–95) plus brightness (CC 74). A file
//! can turn effects on that change an instrument's sound unexpectedly: a chorus, for example,
//! mixes in a slightly detuned, wavering copy, which makes a piano sound slightly out of tune.

use anyhow::{Result, anyhow, bail};
use midly::num::{u4, u7, u28};
use midly::{MidiMessage, Smf, TrackEvent, TrackEventKind};

use crate::gm;

/// The effect controllers `mpp` knows by name.
pub const NAMES: &[(&str, u8)] = &[
    ("reverb", 91),
    ("tremolo", 92),
    ("chorus", 93),
    ("detune", 94),
    ("celeste", 94),
    ("phaser", 95),
    ("brightness", 74),
];

/// The controller for an effect's name (`chorus` → 93).
pub fn cc_of(name: &str) -> Option<u8> {
    NAMES.iter().find(|(n, _)| *n == name).map(|&(_, c)| c)
}

fn name_of(cc: u8) -> String {
    match cc {
        91 => "reverb".into(),
        92 => "tremolo".into(),
        93 => "chorus".into(),
        94 => "detune".into(),
        95 => "phaser".into(),
        74 => "brightness".into(),
        c => format!("cc{c}"),
    }
}

/// Effect settings to apply to every channel: (controller, value).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effects {
    pub values: Vec<(u8, u8)>,
}

impl Effects {
    /// Parses `chorus=0,reverb=40`. Names: reverb, chorus, detune (or celeste), tremolo,
    /// phaser, brightness; or any controller as `cc94=0`. Values 0–127.
    pub fn parse(spec: &str) -> Result<Effects> {
        let mut e = Effects::default();
        for item in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (name, value) = item
                .split_once('=')
                .ok_or_else(|| anyhow!("\"{item}\": write effects as name=value, e.g. chorus=0"))?;
            e.set(name, value)?;
        }
        Ok(e)
    }

    /// Adds one setting by name (as in the config file's [effects] section).
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        let n = name.trim().to_ascii_lowercase();
        let cc = match NAMES.iter().find(|(k, _)| *k == n) {
            Some(&(_, cc)) => cc,
            None => match n.strip_prefix("cc").and_then(|x| x.parse::<u8>().ok()) {
                Some(c) if c <= 127 => c,
                _ => bail!(
                    "unknown effect \"{name}\"; use reverb, chorus, detune, tremolo, phaser, brightness or ccN"
                ),
            },
        };
        let v: u8 = match value.trim().parse::<u8>() {
            Ok(v) if v <= 127 => v,
            _ => bail!("\"{name}={value}\": effect values go from 0 to 127"),
        };
        self.values.retain(|(c, _)| *c != cc);
        self.values.push((cc, v));
        Ok(())
    }

    /// Whether these settings include controller `cc`.
    pub fn sets(&self, cc: u8) -> bool {
        self.values.iter().any(|(c, _)| *c == cc)
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The same settings without the controllers `other` sets (so `other` wins).
    pub fn without(&self, other: &Effects) -> Effects {
        Effects {
            values: self
                .values
                .iter()
                .copied()
                .filter(|(c, _)| !other.values.iter().any(|(o, _)| o == c))
                .collect(),
        }
    }

    pub fn describe(&self) -> String {
        self.values
            .iter()
            .map(|(c, v)| format!("{} {v}", name_of(*c)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Sets these effects on every channel that plays: the file's own settings of these
    /// controllers are removed and the new values set at the start.
    pub fn apply(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        if self.is_empty() {
            return Ok(bytes.to_vec());
        }
        let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
        let mut used = [false; 16];
        for t in &smf.tracks {
            for e in t {
                if let TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::NoteOn { vel, .. },
                } = e.kind
                    && vel > 0
                {
                    used[channel.as_int() as usize] = true;
                }
            }
        }
        let mut tracks: Vec<Vec<TrackEvent>> = Vec::new();
        for t in &smf.tracks {
            let mut out = Vec::with_capacity(t.len());
            let mut carry = 0u32;
            for e in t {
                let drop = matches!(e.kind, TrackEventKind::Midi { message: MidiMessage::Controller { controller, .. }, .. }
                    if self.values.iter().any(|(c, _)| *c == controller.as_int()));
                if drop {
                    carry += e.delta.as_int();
                } else {
                    out.push(TrackEvent {
                        delta: u28::new(e.delta.as_int() + carry),
                        kind: e.kind,
                    });
                    carry = 0;
                }
            }
            tracks.push(out);
        }
        let mut start = Vec::new();
        for ch in (0..16u8).filter(|&c| used[c as usize]) {
            for &(c, v) in &self.values {
                start.push(TrackEvent {
                    delta: u28::new(0),
                    kind: TrackEventKind::Midi {
                        channel: u4::new(ch),
                        message: MidiMessage::Controller {
                            controller: u7::new(c),
                            value: u7::new(v),
                        },
                    },
                });
            }
        }
        if let Some(first) = tracks.first_mut() {
            first.splice(0..0, start);
        }
        let new = Smf {
            header: smf.header,
            tracks,
        };
        let mut out = Vec::new();
        new.write_std(&mut out)
            .map_err(|e| anyhow!("writing MIDI: {e}"))?;
        Ok(out)
    }
}

/// The effect settings each playing channel starts with (after everything at the moment its
/// first note sounds), for `mpp info` and song details. Reverb is summarised on one line; other
/// effects (chorus, detune, tremolo, phaser, brightness) get a line per channel, with a warning
/// where a chorus or detune would make an acoustic instrument sound out of tune.
pub fn describe_file(bytes: &[u8]) -> Vec<String> {
    let Ok(smf) = Smf::parse(bytes) else {
        return Vec::new();
    };
    // Merge all tracks in time order (track order at equal times), as playback does.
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
    events.sort_by_key(|e| (e.0, e.1));
    let mut first_note = [u64::MAX; 16];
    for (t, _, ch, m) in &events {
        if matches!(m, MidiMessage::NoteOn { vel, .. } if *vel > 0) {
            let c = *ch as usize;
            first_note[c] = first_note[c].min(*t);
        }
    }
    let watched = [91u8, 93, 94, 92, 95, 74];
    let mut current: [[Option<u8>; 128]; 16] = [[None; 128]; 16];
    let mut start: [Option<Vec<(u8, u8)>>; 16] = Default::default();
    let mut program: [u8; 16] = [0; 16];
    let mut changes = [0usize; 16];
    let snapshot = |cur: &[Option<u8>; 128]| -> Vec<(u8, u8)> {
        watched
            .iter()
            .filter_map(|&w| cur[w as usize].map(|v| (w, v)))
            .collect()
    };
    for (t, _, ch, m) in &events {
        let c = *ch as usize;
        // Everything up to and including the first note's moment counts as the start.
        if start[c].is_none() && *t > first_note[c] {
            start[c] = Some(snapshot(&current[c]));
        }
        match m {
            MidiMessage::Controller { controller, value }
                if watched.contains(&controller.as_int()) =>
            {
                if start[c].is_some() {
                    changes[c] += 1;
                }
                current[c][controller.as_int() as usize] = Some(value.as_int());
            }
            MidiMessage::ProgramChange { program: p } if start[c].is_none() => {
                program[c] = p.as_int()
            }
            _ => {}
        }
    }
    for c in 0..16 {
        if start[c].is_none() && first_note[c] != u64::MAX {
            start[c] = Some(snapshot(&current[c]));
        }
    }
    let mut out = Vec::new();
    // Reverb, grouped by value.
    let mut reverb: Vec<(u8, Vec<u8>)> = Vec::new();
    for c in 0..16u8 {
        if let Some(v) = start[c as usize]
            .as_ref()
            .and_then(|s| s.iter().find(|x| x.0 == 91).map(|x| x.1))
        {
            match reverb.iter_mut().find(|r| r.0 == v) {
                Some(r) => r.1.push(c),
                None => reverb.push((v, vec![c])),
            }
        }
    }
    if !reverb.is_empty() {
        let parts: Vec<String> = reverb
            .iter()
            .map(|(v, chans)| {
                format!(
                    "{v} on channel{} {}",
                    if chans.len() == 1 { "" } else { "s" },
                    crate::channels::channel_ranges(chans)
                )
            })
            .collect();
        out.push(format!("Reverb: {}", parts.join("; ")));
    }
    for c in 0..16usize {
        let Some(set) = &start[c] else { continue };
        let shown: Vec<&(u8, u8)> = set
            .iter()
            .filter(|(cc, v)| *cc == 74 || (*cc != 91 && *v > 0))
            .collect();
        if shown.is_empty() {
            continue;
        }
        let text = shown
            .iter()
            .map(|(cc, v)| format!("{} {v}", name_of(*cc)))
            .collect::<Vec<_>>()
            .join(", ");
        let detuned = set.iter().any(|(cc, v)| matches!(cc, 93 | 94) && *v > 0);
        let acoustic = c as u8 != gm::DRUM_CHANNEL && is_acoustic(program[c]);
        let warn = if detuned && acoustic {
            " (a chorus or detune makes an acoustic instrument sound slightly out of tune; --effects chorus=0 or --pianist removes it)"
        } else {
            ""
        };
        let later = if changes[c] > 0 {
            format!(", changed {} time(s) later", changes[c])
        } else {
            String::new()
        };
        out.push(format!("Effects on channel {}: {text}{later}{warn}", c + 1));
    }
    out
}

/// Whether a General MIDI program is an acoustic instrument (no chorus in real life), as
/// opposed to electric or electronic ones (electric piano, organ, electric guitar and bass,
/// synths), where chorus is part of the sound.
pub fn is_acoustic(program: u8) -> bool {
    matches!(program, 0..=3 | 6 | 8..=15 | 21..=25 | 32 | 40..=60 | 64..=79 | 104..=119)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    fn chorus_song() -> Vec<u8> {
        // Two tracks set chorus at the start: 0 then 64; the last wins.
        let mut t1 = Track::default();
        t1.push(0, EventKind::Channel(vec![0xC0, 0]));
        t1.push(0, EventKind::Channel(vec![0xB0, 91, 54]));
        t1.push(0, EventKind::Channel(vec![0xB0, 93, 0]));
        t1.push(0, EventKind::Channel(vec![0x90, 60, 90]));
        t1.push(480, EventKind::Channel(vec![0x80, 60, 0]));
        let mut t2 = Track::default();
        t2.push(0, EventKind::Channel(vec![0xB0, 93, 64]));
        t2.push(0, EventKind::Channel(vec![0xB0, 95, 127]));
        sort_track(&mut t1, false);
        sort_track(&mut t2, false);
        write(&[Track::default(), t1, t2], 480)
    }

    #[test]
    fn describes_and_overrides_effects() {
        let lines = describe_file(&chorus_song());
        // The chorus is set after the first note, at the same moment, by a later track.
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0], "Reverb: 54 on channel 1");
        assert!(
            lines[1].contains("chorus 64")
                && lines[1].contains("phaser 127")
                && lines[1].contains("out of tune"),
            "{lines:?}"
        );
        let e = Effects::parse("chorus=0, phaser=0, reverb=40").unwrap();
        let fixed = e.apply(&chorus_song()).unwrap();
        let after = describe_file(&fixed);
        assert_eq!(after, vec!["Reverb: 40 on channel 1".to_string()]);
        assert!(Effects::parse("chorus").is_err());
        assert!(Effects::parse("wobble=3").is_err());
        assert!(Effects::parse("chorus=200").is_err());
        assert_eq!(Effects::parse("cc94=0").unwrap().values, vec![(94, 0)]);
        let explicit = Effects::parse("chorus=20").unwrap();
        assert_eq!(
            Effects::parse("chorus=0,reverb=30")
                .unwrap()
                .without(&explicit)
                .values,
            vec![(91, 30)]
        );
    }
}
