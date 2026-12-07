// SPDX-License-Identifier: GPL-3.0-or-later
//! A small Standard MIDI File (format 1) writer.

/// One event in a track, at an absolute tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackEvent {
    pub tick: u64,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    /// A complete channel message (status byte included).
    Channel(Vec<u8>),
    /// A complete SysEx message from `F0` to `F7`.
    SysEx(Vec<u8>),
    /// A meta event: type and data.
    Meta(u8, Vec<u8>),
}

impl EventKind {
    pub fn text(kind: u8, text: &str) -> Self {
        EventKind::Meta(kind, text.as_bytes().to_vec())
    }
    pub fn track_name(text: &str) -> Self {
        Self::text(0x03, text)
    }
    pub fn tempo_bpm(bpm: f64) -> Self {
        let us = (60_000_000.0 / bpm.clamp(1.0, 1000.0)).round() as u32;
        EventKind::Meta(0x51, us.to_be_bytes()[1..].to_vec())
    }
    /// Time signature, e.g. 6/8. The denominator must be a power of two.
    pub fn time_signature(numerator: u8, denominator: u8) -> Self {
        let pow = denominator.max(1).trailing_zeros() as u8;
        EventKind::Meta(0x58, vec![numerator, pow, 24, 8])
    }
    /// Key signature: sharps (positive) or flats (negative), and minor.
    pub fn key_signature(fifths: i8, minor: bool) -> Self {
        EventKind::Meta(0x59, vec![fifths as u8, minor as u8])
    }
    /// Sort order for events at the same tick: meta first, then SysEx, then controllers and
    /// programs, then note-offs, then note-ons.
    fn order(&self) -> u8 {
        match self {
            EventKind::Meta(..) => 0,
            EventKind::SysEx(_) => 1,
            EventKind::Channel(m) => match m.first().map(|s| s & 0xF0) {
                Some(0x80) => 3,
                Some(0x90) if m.get(2) == Some(&0) => 3,
                Some(0x90) => 4,
                _ => 2,
            },
        }
    }
}

/// A track's events. They don't need to be in order; [`write`] sorts them stably.
#[derive(Debug, Clone, Default)]
pub struct Track {
    pub events: Vec<TrackEvent>,
}

impl Track {
    pub fn push(&mut self, tick: u64, kind: EventKind) {
        self.events.push(TrackEvent { tick, kind });
    }
}

/// Sorts events by tick. With `reorder`, events at the same tick are also put in a safe order
/// (note-offs before note-ons); without it, the order they were added is kept, as a recording
/// needs.
pub fn sort_track(track: &mut Track, reorder: bool) {
    if reorder {
        track.events.sort_by_key(|e| (e.tick, e.kind.order()));
    } else {
        track.events.sort_by_key(|e| e.tick);
    }
}

fn vlq(mut v: u64, out: &mut Vec<u8>) {
    let mut buf = [0u8; 10];
    let mut i = buf.len() - 1;
    buf[i] = (v & 0x7F) as u8;
    v >>= 7;
    while v > 0 {
        i -= 1;
        buf[i] = 0x80 | (v & 0x7F) as u8;
        v >>= 7;
    }
    out.extend_from_slice(&buf[i..]);
}

/// Writes a format 1 file. Each track must already be sorted.
pub fn write(tracks: &[Track], ppq: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&ppq.to_be_bytes());
    for track in tracks {
        let mut data = Vec::new();
        let mut last = 0u64;
        for ev in &track.events {
            let tick = ev.tick.max(last);
            vlq(tick - last, &mut data);
            last = tick;
            match &ev.kind {
                EventKind::Channel(m) => data.extend_from_slice(m),
                EventKind::SysEx(m) => {
                    let body = m.strip_prefix(&[0xF0]).unwrap_or(m);
                    data.push(0xF0);
                    vlq(body.len() as u64, &mut data);
                    data.extend_from_slice(body);
                }
                EventKind::Meta(t, d) => {
                    data.push(0xFF);
                    data.push(*t);
                    vlq(d.len() as u64, &mut data);
                    data.extend_from_slice(d);
                }
            }
        }
        data.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vlq_encodes() {
        let mut v = Vec::new();
        vlq(0, &mut v);
        vlq(0x7F, &mut v);
        vlq(0x80, &mut v);
        vlq(0x0FFF_FFFF, &mut v);
        assert_eq!(v, [0x00, 0x7F, 0x81, 0x00, 0xFF, 0xFF, 0xFF, 0x7F]);
    }

    #[test]
    fn round_trips_through_midly() {
        let mut t = Track::default();
        t.push(0, EventKind::track_name("Test"));
        t.push(0, EventKind::tempo_bpm(100.0));
        t.push(
            0,
            EventKind::SysEx(vec![0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]),
        );
        t.push(480, EventKind::Channel(vec![0x80, 60, 0]));
        t.push(0, EventKind::Channel(vec![0x90, 60, 100]));
        sort_track(&mut t, true);
        let bytes = write(&[t], 480);
        let smf = midly::Smf::parse(&bytes).unwrap();
        assert_eq!(smf.tracks.len(), 1);
        assert_eq!(smf.tracks[0].len(), 6); // 5 events + end of track
        assert!(matches!(
            smf.tracks[0][1].kind,
            midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(t)) if t.as_int() == 600_000
        ));
        assert_eq!(smf.tracks[0][4].delta.as_int(), 480);
    }
}
