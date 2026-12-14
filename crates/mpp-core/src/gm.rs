// SPDX-License-Identifier: GPL-3.0-or-later
//! General MIDI instrument names and lookup.

/// The 128 General MIDI Level 1 instruments, indexed by program number (0-based).
pub const INSTRUMENTS: [&str; 128] = [
    "Acoustic Grand Piano",
    "Bright Acoustic Piano",
    "Electric Grand Piano",
    "Honky-tonk Piano",
    "Electric Piano 1",
    "Electric Piano 2",
    "Harpsichord",
    "Clavinet",
    "Celesta",
    "Glockenspiel",
    "Music Box",
    "Vibraphone",
    "Marimba",
    "Xylophone",
    "Tubular Bells",
    "Dulcimer",
    "Drawbar Organ",
    "Percussive Organ",
    "Rock Organ",
    "Church Organ",
    "Reed Organ",
    "Accordion",
    "Harmonica",
    "Tango Accordion",
    "Acoustic Guitar (nylon)",
    "Acoustic Guitar (steel)",
    "Electric Guitar (jazz)",
    "Electric Guitar (clean)",
    "Electric Guitar (muted)",
    "Overdriven Guitar",
    "Distortion Guitar",
    "Guitar Harmonics",
    "Acoustic Bass",
    "Electric Bass (finger)",
    "Electric Bass (pick)",
    "Fretless Bass",
    "Slap Bass 1",
    "Slap Bass 2",
    "Synth Bass 1",
    "Synth Bass 2",
    "Violin",
    "Viola",
    "Cello",
    "Contrabass",
    "Tremolo Strings",
    "Pizzicato Strings",
    "Orchestral Harp",
    "Timpani",
    "String Ensemble 1",
    "String Ensemble 2",
    "Synth Strings 1",
    "Synth Strings 2",
    "Choir Aahs",
    "Voice Oohs",
    "Synth Voice",
    "Orchestra Hit",
    "Trumpet",
    "Trombone",
    "Tuba",
    "Muted Trumpet",
    "French Horn",
    "Brass Section",
    "Synth Brass 1",
    "Synth Brass 2",
    "Soprano Sax",
    "Alto Sax",
    "Tenor Sax",
    "Baritone Sax",
    "Oboe",
    "English Horn",
    "Bassoon",
    "Clarinet",
    "Piccolo",
    "Flute",
    "Recorder",
    "Pan Flute",
    "Blown Bottle",
    "Shakuhachi",
    "Whistle",
    "Ocarina",
    "Lead 1 (square)",
    "Lead 2 (sawtooth)",
    "Lead 3 (calliope)",
    "Lead 4 (chiff)",
    "Lead 5 (charang)",
    "Lead 6 (voice)",
    "Lead 7 (fifths)",
    "Lead 8 (bass + lead)",
    "Pad 1 (new age)",
    "Pad 2 (warm)",
    "Pad 3 (polysynth)",
    "Pad 4 (choir)",
    "Pad 5 (bowed)",
    "Pad 6 (metallic)",
    "Pad 7 (halo)",
    "Pad 8 (sweep)",
    "FX 1 (rain)",
    "FX 2 (soundtrack)",
    "FX 3 (crystal)",
    "FX 4 (atmosphere)",
    "FX 5 (brightness)",
    "FX 6 (goblins)",
    "FX 7 (echoes)",
    "FX 8 (sci-fi)",
    "Sitar",
    "Banjo",
    "Shamisen",
    "Koto",
    "Kalimba",
    "Bagpipe",
    "Fiddle",
    "Shanai",
    "Tinkle Bell",
    "Agogo",
    "Steel Drums",
    "Woodblock",
    "Taiko Drum",
    "Melodic Tom",
    "Synth Drum",
    "Reverse Cymbal",
    "Guitar Fret Noise",
    "Breath Noise",
    "Seashore",
    "Bird Tweet",
    "Telephone Ring",
    "Helicopter",
    "Applause",
    "Gunshot",
];

/// Common names people use that don't appear in the GM names.
const ALIASES: &[(&str, u8)] = &[
    ("piano", 0),
    ("grand piano", 0),
    ("keyboard", 0),
    ("organ", 19),
    ("guitar", 24),
    ("acoustic guitar", 24),
    ("electric guitar", 27),
    ("bass", 32),
    ("double bass", 43),
    ("upright bass", 32),
    ("strings", 48),
    ("harp", 46),
    ("choir", 52),
    ("voice", 53),
    ("vocals", 53),
    ("sax", 65),
    ("saxophone", 65),
    ("horn", 60),
    ("trumpet", 56),
    ("bells", 14),
    ("chimes", 14),
    ("synth", 80),
    ("pad", 88),
];

/// Display name for a program number.
pub fn name(program: u8) -> &'static str {
    INSTRUMENTS[(program & 0x7F) as usize]
}

/// Looks up an instrument by GM number (1–128, as printed in manuals) or by name.
/// Names match exactly, then by alias, then as a unique substring, ignoring case.
pub fn lookup(query: &str) -> Result<u8, String> {
    let q = query.trim().to_lowercase();
    if let Ok(n) = q.parse::<u16>() {
        return if (1..=128).contains(&n) {
            Ok((n - 1) as u8)
        } else {
            Err(format!("instrument number {n} is out of range; use 1–128"))
        };
    }
    if let Some(i) = INSTRUMENTS.iter().position(|n| n.to_lowercase() == q) {
        return Ok(i as u8);
    }
    if let Some(&(_, p)) = ALIASES.iter().find(|(a, _)| *a == q) {
        return Ok(p);
    }
    let matches: Vec<usize> = (0..128)
        .filter(|&i| INSTRUMENTS[i].to_lowercase().contains(&q))
        .collect();
    match matches.as_slice() {
        [one] => Ok(*one as u8),
        [] => Err(format!(
            "no instrument matches \"{query}\"; run `mpp instruments` for the list"
        )),
        many => Err(format!(
            "\"{query}\" matches several instruments: {}",
            many.iter()
                .map(|&i| INSTRUMENTS[i])
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

const NAMES: [&str; 12] = [
    "C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B",
];

/// A note's name with its octave, where middle C (MIDI note 60) is C4.
pub fn note_name(key: u8) -> String {
    format!("{}{}", NAMES[(key % 12) as usize], key as i32 / 12 - 1)
}

/// Parses a note: a name with an octave (`C4` is middle C; `C#4`, `Db4`, `Bb3`...) or a MIDI note
/// number (0–127).
pub fn parse_note(s: &str) -> Result<u8, String> {
    let t = s.trim();
    if let Ok(n) = t.parse::<u8>() {
        return if n <= 127 {
            Ok(n)
        } else {
            Err(format!("note {n} is out of range; use 0–127"))
        };
    }
    let bad = || {
        format!(
            "\"{s}\" isn't a note; write a name and octave like C4 (middle C), F#3 or Bb5, or a number 0–127"
        )
    };
    let mut chars = t.chars();
    let letter = chars.next().ok_or_else(bad)?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(bad()),
    };
    let rest: String = chars.collect();
    let (shift, octave) = if let Some(r) = rest.strip_prefix('#').or(rest.strip_prefix('♯')) {
        (1, r)
    } else if let Some(r) = rest.strip_prefix('b').or(rest.strip_prefix('♭')) {
        (-1, r)
    } else {
        (0, rest.as_str())
    };
    let octave: i32 = octave.parse().map_err(|_| bad())?;
    let n = (octave + 1) * 12 + base + shift;
    if (0..=127).contains(&n) {
        Ok(n as u8)
    } else {
        Err(format!("\"{s}\" is outside the MIDI range"))
    }
}

/// General MIDI percussion channel (channel 10, 0-based 9).
pub const DRUM_CHANNEL: u8 = 9;

/// Each channel's instrument as the piece plays it: the instrument chosen when the channel
/// plays its first note. Many files first reset every channel (often to program 1, the piano)
/// and only then choose the real instruments, so the first program change on a channel isn't
/// always its instrument. A channel whose first instrument is chosen after its first note, or
/// that plays no notes, has the first one chosen.
///
/// `T` is what's recorded with each choice: the program, or the program with its bank.
pub struct FirstVoices<T> {
    choices: [Vec<(u64, T)>; 16],
    first_note: [u64; 16],
}

impl<T: Copy> Default for FirstVoices<T> {
    fn default() -> Self {
        FirstVoices {
            choices: Default::default(),
            first_note: [u64::MAX; 16],
        }
    }
}

impl<T: Copy> FirstVoices<T> {
    /// An instrument chosen on a channel at a time (ticks or microseconds; any order).
    pub fn choose(&mut self, channel: u8, at: u64, voice: T) {
        self.choices[channel as usize & 15].push((at, voice));
    }

    /// A note started on a channel.
    pub fn note(&mut self, channel: u8, at: u64) {
        let first = &mut self.first_note[channel as usize & 15];
        *first = (*first).min(at);
    }

    /// The channel's instrument, if the file chooses one. Of choices at the same time, the one
    /// that comes later in the file counts.
    pub fn get(&self, channel: u8) -> Option<T> {
        let c = channel as usize & 15;
        let mut list: Vec<&(u64, T)> = self.choices[c].iter().collect();
        list.sort_by_key(|(at, _)| *at); // stable: file order at equal times
        let first = self.first_note[c];
        list.iter()
            .rev()
            .find(|(at, _)| first != u64::MAX && *at <= first)
            .or(list.first())
            .map(|(_, v)| *v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names() {
        assert_eq!(parse_note("C4"), Ok(60));
        assert_eq!(parse_note("c#4"), Ok(61));
        assert_eq!(parse_note("Db4"), Ok(61));
        assert_eq!(parse_note("Bb3"), Ok(58));
        assert_eq!(parse_note("A4"), Ok(69));
        assert_eq!(parse_note("C-1"), Ok(0));
        assert_eq!(parse_note("60"), Ok(60));
        assert!(parse_note("7C").is_err());
        assert!(parse_note("H2").is_err());
        assert!(parse_note("G9").is_ok() && parse_note("A9").is_err());
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(70), "B♭4");
    }

    #[test]
    fn lookup_by_number_name_alias_and_substring() {
        assert_eq!(lookup("1"), Ok(0));
        assert_eq!(lookup("41"), Ok(40));
        assert_eq!(lookup("Violin"), Ok(40));
        assert_eq!(lookup("piano"), Ok(0));
        assert_eq!(lookup("flute"), Ok(73)); // exact match beats "Pan Flute"
        assert_eq!(lookup("clarinet"), Ok(71));
        assert_eq!(lookup("cello"), Ok(42));
        assert!(lookup("0").is_err());
        assert!(lookup("129").is_err());
        assert!(lookup("kazoo").is_err());
        assert!(lookup("sax").is_ok());
        assert!(lookup("guitar (").is_err()); // ambiguous
    }

    #[test]
    fn a_channels_instrument_is_the_one_its_first_note_plays_on() {
        let mut v = FirstVoices::default();
        // Reset to the piano, then strings chosen before the first note.
        v.choose(0, 0, 0u8);
        v.choose(0, 200, 48);
        v.note(0, 6000);
        v.choose(0, 9000, 56); // a later change doesn't count
        assert_eq!(v.get(0), Some(48));
        // Chosen at the same moment as the first note: counts.
        v.choose(1, 100, 40);
        v.note(1, 100);
        assert_eq!(v.get(1), Some(40));
        // Chosen only after the first note: that first choice.
        v.note(2, 0);
        v.choose(2, 50, 73);
        assert_eq!(v.get(2), Some(73));
        // No notes: the first choice. Nothing chosen: none.
        v.choose(3, 10, 30);
        v.choose(3, 20, 31);
        assert_eq!(v.get(3), Some(30));
        assert_eq!(v.get(4), None);
        // Several tracks: times, not the order they were recorded in.
        v.choose(5, 300, 60);
        v.choose(5, 0, 0);
        v.note(5, 400);
        assert_eq!(v.get(5), Some(60));
    }
}

/// Bank numbers (MSB) that choose a drum kit on channel 10: 120 (General MIDI 2), 126 and 127
/// (Yamaha XG's sound-effect and drum kits).
pub const DRUM_BANKS: [u8; 3] = [120, 126, 127];

/// Removes bank selects on channel 10 that would make it a normal instrument. Files written for
/// General MIDI or GS often send bank 0 there with their drum kit's program change; GM and GS
/// ignore it, but an XG keyboard (most Yamahas) then plays channel 10 as a piano. The LSB that
/// goes with a removed MSB goes too. Returns the file unchanged when there's nothing to remove.
pub fn keep_drums_on_drums(bytes: &[u8]) -> anyhow::Result<std::borrow::Cow<'_, [u8]>> {
    use midly::num::u28;
    use midly::{MidiMessage, Smf, TrackEvent, TrackEventKind};
    let smf = Smf::parse(bytes).map_err(|e| anyhow::anyhow!("not a valid MIDI file: {e}"))?;
    let bank = |e: &TrackEvent| match e.kind {
        TrackEventKind::Midi {
            channel,
            message: MidiMessage::Controller { controller, value },
        } if channel.as_int() == DRUM_CHANNEL && matches!(controller.as_int(), 0 | 32) => {
            Some((controller.as_int(), value.as_int()))
        }
        _ => None,
    };
    let needed = smf
        .tracks
        .iter()
        .flatten()
        .any(|e| matches!(bank(e), Some((0, v)) if !DRUM_BANKS.contains(&v)));
    if !needed {
        return Ok(std::borrow::Cow::Borrowed(bytes));
    }
    let mut tracks = Vec::with_capacity(smf.tracks.len());
    for t in &smf.tracks {
        let mut out: Vec<TrackEvent> = Vec::with_capacity(t.len());
        let mut carry = 0u32;
        // Whether the last MSB here was dropped (so its LSB goes too).
        let mut dropped = false;
        for e in t {
            let drop = match bank(e) {
                Some((0, v)) => {
                    dropped = !DRUM_BANKS.contains(&v);
                    dropped
                }
                Some((32, _)) => dropped,
                _ => false,
            };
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
    let mut buf = Vec::new();
    Smf {
        header: smf.header,
        tracks,
    }
    .write_std(&mut buf)
    .map_err(|e| anyhow::anyhow!("writing MIDI: {e}"))?;
    Ok(std::borrow::Cow::Owned(buf))
}

#[cfg(test)]
mod drum_bank_tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    fn file(msb: u8) -> Vec<u8> {
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xB9, 0, msb]));
        t.push(0, EventKind::Channel(vec![0xB9, 32, 0]));
        t.push(0, EventKind::Channel(vec![0xC9, 0]));
        t.push(0, EventKind::Channel(vec![0xB0, 0, 0]));
        t.push(10, EventKind::Channel(vec![0x99, 36, 100]));
        t.push(100, EventKind::Channel(vec![0x89, 36, 0]));
        sort_track(&mut t, true);
        write(&[t], 480)
    }

    #[test]
    fn channel_10_stays_drums_but_keeps_real_kits() {
        let fixed = keep_drums_on_drums(&file(0)).unwrap().into_owned();
        let song = crate::song::Song::from_smf_bytes(&fixed, "").unwrap();
        let msgs: Vec<&Vec<u8>> = song.messages.iter().map(|m| &m.msg).collect();
        assert!(
            !msgs
                .iter()
                .any(|m| m[0] == 0xB9 && (m[1] == 0 || m[1] == 32))
        );
        assert!(
            msgs.contains(&&vec![0xB0, 0, 0]),
            "other channels' banks stay"
        );
        assert!(msgs.contains(&&vec![0xC9, 0]) && msgs.contains(&&vec![0x99, 36, 100]));
        // An XG drum kit is left alone, byte for byte.
        let kit = file(127);
        assert!(matches!(
            keep_drums_on_drums(&kit).unwrap(),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
