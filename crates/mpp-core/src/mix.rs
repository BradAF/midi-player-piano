// SPDX-License-Identifier: GPL-3.0-or-later
//! The mix: each channel's level (volume, controller 7), place across the stereo field (pan,
//! 10), reverb (91) and chorus (93), as chosen in the app's channel list or orchestra view.
//!
//! Pan, reverb and chorus chosen for a channel replace the file's own settings of them. A level
//! scales the file's own volume changes, so a part that fades in or out still does, from the
//! new level.

use anyhow::{Result, anyhow, bail};
use midly::num::{u4, u7, u28};
use midly::{MidiMessage, Smf, TrackEvent, TrackEventKind};

/// The controllers a mix sets, with their names and the value a channel starts with when the
/// file sets none (the General MIDI defaults; reverb and chorus off on the built-in synth).
pub const CONTROLS: &[(&str, u8, u8)] = &[
    ("level", 7, 100),
    ("pan", 10, 64),
    ("reverb", 91, 0),
    ("chorus", 93, 0),
];

/// The controller for a mix setting's name.
pub fn cc_of(name: &str) -> Option<u8> {
    CONTROLS.iter().find(|c| c.0 == name).map(|c| c.1)
}

/// One channel's settings; `None` leaves the file's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChannelMix {
    pub level: Option<u8>,
    pub pan: Option<u8>,
    pub reverb: Option<u8>,
    pub chorus: Option<u8>,
    /// Left out: its notes don't play (or get saved).
    pub muted: bool,
}

impl ChannelMix {
    fn get(&self, cc: u8) -> Option<u8> {
        match cc {
            7 => self.level,
            10 => self.pan,
            91 => self.reverb,
            93 => self.chorus,
            _ => None,
        }
    }

    fn slot(&mut self, cc: u8) -> Option<&mut Option<u8>> {
        match cc {
            7 => Some(&mut self.level),
            10 => Some(&mut self.pan),
            91 => Some(&mut self.reverb),
            93 => Some(&mut self.chorus),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == ChannelMix::default()
    }
}

/// Every channel's mix (0-based channels).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mix {
    pub channels: [ChannelMix; 16],
}

impl Mix {
    pub fn is_empty(&self) -> bool {
        self.channels.iter().all(ChannelMix::is_empty)
    }

    /// Sets one channel's "level", "pan", "reverb" or "chorus" (0–127), or `None` for the
    /// file's own.
    pub fn set(&mut self, channel: u8, name: &str, value: Option<u8>) -> Result<()> {
        if channel > 15 {
            bail!("channels are 1–16");
        }
        if value.is_some_and(|v| v > 127) {
            bail!("{name} goes from 0 to 127");
        }
        let cc = cc_of(name).ok_or_else(|| {
            anyhow!("unknown mix setting \"{name}\"; use level, pan, reverb or chorus")
        })?;
        *self.channels[channel as usize].slot(cc).unwrap() = value;
        Ok(())
    }

    /// Leaves a channel out (`true`) or plays it again.
    pub fn set_muted(&mut self, channel: u8, muted: bool) -> Result<()> {
        if channel > 15 {
            bail!("channels are 1–16");
        }
        self.channels[channel as usize].muted = muted;
        Ok(())
    }

    /// "channel 2: pan 30, reverb 70; channel 5: level 90".
    pub fn describe(&self) -> String {
        self.channels
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.is_empty())
            .map(|(c, m)| {
                let mut parts: Vec<String> = CONTROLS
                    .iter()
                    .filter_map(|&(n, cc, _)| m.get(cc).map(|v| format!("{n} {v}")))
                    .collect();
                if m.muted {
                    parts.insert(0, "muted".into());
                }
                format!("channel {}: {}", c + 1, parts.join(", "))
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Applies the mix. Each setting goes just before the channel's first note (after any
    /// reset at the start, which would undo it); the file's own pan, reverb and chorus on that
    /// channel are removed, and its volume changes are scaled to the new level. Applying the
    /// same mix again changes nothing more.
    pub fn apply(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        if self.is_empty() {
            return Ok(bytes.to_vec());
        }
        let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
        // Each channel's first note (tick, track, index), and the volume in effect then.
        let mut first: [Option<(u64, usize, usize)>; 16] = [None; 16];
        let mut events: Vec<(u64, usize, usize, u8, MidiMessage)> = Vec::new();
        for (ti, t) in smf.tracks.iter().enumerate() {
            let mut tick = 0u64;
            for (ei, e) in t.iter().enumerate() {
                tick += e.delta.as_int() as u64;
                if let TrackEventKind::Midi { channel, message } = e.kind {
                    events.push((tick, ti, ei, channel.as_int(), message));
                }
            }
        }
        events.sort_by_key(|e| (e.0, e.1, e.2));
        for &(tick, ti, ei, ch, m) in &events {
            if matches!(m, MidiMessage::NoteOn { vel, .. } if vel > 0)
                && first[ch as usize].is_none()
            {
                first[ch as usize] = Some((tick, ti, ei));
            }
        }
        // The volume each channel starts at, and its loudest setting (for a part that starts
        // silent and fades in).
        let mut start_volume: [Option<u8>; 16] = [None; 16];
        let mut loudest: [Option<u8>; 16] = [None; 16];
        for &(tick, ti, ei, ch, m) in &events {
            if let MidiMessage::Controller { controller, value } = m
                && controller.as_int() == 7
            {
                let c = ch as usize;
                loudest[c] = Some(loudest[c].unwrap_or(0).max(value.as_int()));
                if first[c].is_some_and(|f| (tick, ti, ei) < f) {
                    start_volume[c] = Some(value.as_int());
                }
            }
        }
        let scale: [Option<f64>; 16] = std::array::from_fn(|c| {
            let level = self.channels[c].level? as f64;
            let reference = match start_volume[c] {
                Some(0) | None => loudest[c].filter(|&v| v > 0).unwrap_or(100),
                Some(v) => v,
            };
            Some(level / reference as f64)
        });

        let mut tracks: Vec<Vec<TrackEvent>> = Vec::with_capacity(smf.tracks.len());
        for (ti, t) in smf.tracks.iter().enumerate() {
            // (tick, event), rebuilt into deltas at the end.
            let mut out: Vec<(u64, TrackEventKind)> = Vec::with_capacity(t.len() + 8);
            let mut tick = 0u64;
            for (ei, e) in t.iter().enumerate() {
                tick += e.delta.as_int() as u64;
                let mut kind = e.kind;
                if let TrackEventKind::Midi { channel, message } = e.kind {
                    let c = channel.as_int() as usize;
                    // A muted channel's notes are left out.
                    if self.channels[c].muted
                        && matches!(
                            message,
                            MidiMessage::NoteOn { .. }
                                | MidiMessage::NoteOff { .. }
                                | MidiMessage::Aftertouch { .. }
                        )
                    {
                        continue;
                    }
                    // The mix's settings, just before the channel's first note.
                    if first[c].is_some_and(|f| f.1 == ti && f.2 == ei) {
                        for &(_, cc, _) in CONTROLS {
                            let value = match (cc, self.channels[c].get(cc)) {
                                // A level the file sets before the first note is scaled below.
                                (7, Some(_)) if start_volume[c].is_some() => continue,
                                (_, Some(v)) => v,
                                (_, None) => continue,
                            };
                            out.push((tick, controller(channel, cc, value)));
                        }
                    }
                    if let MidiMessage::Controller {
                        controller: k,
                        value,
                    } = message
                    {
                        let cc = k.as_int();
                        if cc == 7 {
                            if let Some(f) = scale[c] {
                                let v = (value.as_int() as f64 * f).round().clamp(0.0, 127.0);
                                kind = controller(channel, 7, v as u8);
                            }
                        } else if self.channels[c].get(cc).is_some() {
                            continue;
                        }
                    }
                }
                out.push((tick, kind));
            }
            let mut last = 0u64;
            tracks.push(
                out.into_iter()
                    .map(|(t, kind)| {
                        let delta = u28::new((t - last) as u32);
                        last = t;
                        TrackEvent { delta, kind }
                    })
                    .collect(),
            );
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

fn controller<'a>(channel: u4, cc: u8, value: u8) -> TrackEventKind<'a> {
    TrackEventKind::Midi {
        channel,
        message: MidiMessage::Controller {
            controller: u7::new(cc),
            value: u7::new(value),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    /// A reset, then channel 1 at volume 50 panned left, fading to 25; channel 2 with nothing set.
    fn song() -> Vec<u8> {
        let mut t = Track::default();
        t.push(
            0,
            EventKind::SysEx(vec![0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        );
        t.push(0, EventKind::Channel(vec![0xB0, 7, 50]));
        t.push(0, EventKind::Channel(vec![0xB0, 10, 0]));
        t.push(10, EventKind::Channel(vec![0x90, 60, 90]));
        t.push(10, EventKind::Channel(vec![0x91, 48, 90]));
        t.push(400, EventKind::Channel(vec![0xB0, 7, 25]));
        t.push(480, EventKind::Channel(vec![0x80, 60, 0]));
        t.push(480, EventKind::Channel(vec![0x81, 48, 0]));
        sort_track(&mut t, true);
        write(&[t], 480)
    }

    /// (tick, status, data...) for every event, in order.
    fn events(bytes: &[u8]) -> Vec<(u64, Vec<u8>)> {
        let s = crate::song::Song::from_smf_bytes(bytes, "").unwrap();
        s.messages
            .iter()
            .map(|m| (m.at_us, m.msg.clone()))
            .collect()
    }

    #[test]
    fn a_mix_sets_its_values_after_the_reset_and_scales_fades() {
        let mut m = Mix::default();
        m.set(0, "level", Some(100)).unwrap();
        m.set(0, "pan", Some(127)).unwrap();
        m.set(1, "reverb", Some(60)).unwrap();
        m.set(1, "level", Some(90)).unwrap();
        assert!(m.set(16, "pan", Some(1)).is_err() && m.set(0, "tone", Some(1)).is_err());
        let out = m.apply(&song()).unwrap();
        let ev = events(&out);
        let cc = |ch: u8, c: u8| -> Vec<u8> {
            ev.iter()
                .filter(|e| e.1.len() == 3 && e.1[0] == 0xB0 | ch && e.1[1] == c)
                .map(|e| e.1[2])
                .collect()
        };
        assert_eq!(
            cc(0, 7),
            vec![100, 50],
            "the fade scaled from the new level"
        );
        assert_eq!(cc(0, 10), vec![127], "the file's pan replaced");
        assert_eq!(cc(1, 91), vec![60]);
        assert_eq!(cc(1, 7), vec![90], "a level where the file sets none");
        // Everything set comes after the reset, which would undo it.
        let reset = ev.iter().position(|e| e.1[0] == 0xF0).unwrap();
        let pan = ev.iter().position(|e| e.1 == vec![0xB0, 10, 127]).unwrap();
        assert!(pan > reset);
        assert_eq!(
            m.apply(&out).unwrap(),
            out,
            "applying it again changes nothing"
        );
        assert_eq!(
            m.describe(),
            "channel 1: level 100, pan 127; channel 2: level 90, reverb 60"
        );
        assert_eq!(Mix::default().apply(&song()).unwrap(), song());
        // Muted: channel 2's notes are gone, channel 1's stay.
        let mut m = Mix::default();
        m.set_muted(1, true).unwrap();
        let ev = events(&m.apply(&song()).unwrap());
        assert!(!ev.iter().any(|e| e.1[0] & 0xEF == 0x81));
        assert!(ev.iter().any(|e| e.1 == vec![0x90, 60, 90]));
        assert_eq!(m.describe(), "channel 2: muted");
    }
}
