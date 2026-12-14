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

/// The instruments each channel plays. Files often reset every channel (usually to program 1,
/// the piano) before choosing the real instruments, and some parts change instrument partway
/// through (a tuba part turning to pizzicato strings for a few bars), so a channel's first
/// program change isn't always what it plays.
///
/// [`Voices::at`] is the instrument a note is played on; [`Voices::main`] the one the channel
/// plays most, by how long its notes sound, for judging the piece as a whole.
///
/// `T` is what's recorded with each choice: the program, or the program with its bank.
pub struct Voices<T> {
    choices: [Vec<(u64, T)>; 16],
    notes: [Vec<(u64, u64)>; 16],
}

impl<T: Copy + PartialEq> Default for Voices<T> {
    fn default() -> Self {
        Voices {
            choices: Default::default(),
            notes: Default::default(),
        }
    }
}

impl<T: Copy + PartialEq> Voices<T> {
    /// An instrument chosen on a channel at a time (ticks or microseconds; any order).
    pub fn choose(&mut self, channel: u8, at: u64, voice: T) {
        self.choices[channel as usize & 15].push((at, voice));
    }

    /// A note sounding on a channel from `start` to `end`.
    pub fn note(&mut self, channel: u8, start: u64, end: u64) {
        self.notes[channel as usize & 15].push((start, end.max(start + 1)));
    }

    fn sorted(&self, c: usize) -> Vec<(u64, T)> {
        let mut list = self.choices[c].clone();
        list.sort_by_key(|(at, _)| *at); // stable: file order at equal times
        list
    }

    /// The instrument in effect on a channel at a time: the last one chosen at or before it (of
    /// several at the same time, the later in the file), or the first one chosen if none was yet.
    pub fn at(&self, channel: u8, time: u64) -> Option<T> {
        let list = self.sorted(channel as usize & 15);
        let i = list.partition_point(|(at, _)| *at <= time);
        list.get(i.saturating_sub(1)).map(|(_, v)| *v)
    }

    /// The instrument a channel plays most, by the total time its notes sound (of equal ones,
    /// the one heard first). A channel without notes: the first one chosen.
    pub fn main(&self, channel: u8) -> Option<T> {
        let c = channel as usize & 15;
        let list = self.sorted(c);
        let mut notes = self.notes[c].clone();
        notes.sort_unstable();
        let mut totals: Vec<(T, u64)> = Vec::new();
        for (start, end) in notes {
            let i = list.partition_point(|(at, _)| *at <= start);
            let Some(&(_, v)) = list.get(i.saturating_sub(1)) else {
                continue;
            };
            match totals.iter_mut().find(|(t, _)| *t == v) {
                Some(entry) => entry.1 += end - start,
                None => totals.push((v, end - start)),
            }
        }
        // max_by_key keeps the last of equals; reversed, the first heard.
        totals
            .iter()
            .rev()
            .max_by_key(|(_, d)| *d)
            .map(|(v, _)| *v)
            .or(list.first().map(|(_, v)| *v))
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
    fn instruments_at_a_moment_and_for_the_whole_part() {
        let mut v = Voices::default();
        // Reset to the piano, then strings chosen before the first note; a few bars of
        // trumpet in the middle.
        v.choose(0, 0, 0u8);
        v.choose(0, 200, 48);
        v.choose(0, 9000, 56);
        v.choose(0, 12000, 48);
        v.note(0, 6000, 9000);
        v.note(0, 9000, 10000);
        v.note(0, 12000, 20000);
        assert_eq!(v.at(0, 100), Some(0));
        assert_eq!(v.at(0, 6000), Some(48));
        assert_eq!(v.at(0, 9000), Some(56)); // chosen at the note's moment: counts
        assert_eq!(v.at(0, 15000), Some(48));
        assert_eq!(v.main(0), Some(48));
        // Mostly trumpet by time, though it starts on strings.
        v.choose(1, 0, 48);
        v.choose(1, 1000, 56);
        v.note(1, 0, 1000);
        v.note(1, 1000, 9000);
        assert_eq!(v.main(1), Some(56));
        // Chosen only after the first note: that first choice for the earlier notes.
        v.note(2, 0, 10);
        v.choose(2, 50, 73);
        assert_eq!(v.at(2, 0), Some(73));
        assert_eq!(v.main(2), Some(73));
        // Equal time on each: the one heard first.
        v.choose(3, 0, 40);
        v.choose(3, 100, 41);
        v.note(3, 0, 100);
        v.note(3, 100, 200);
        assert_eq!(v.main(3), Some(40));
        // No notes: the first choice. Nothing chosen: none.
        v.choose(4, 10, 30);
        v.choose(4, 20, 31);
        assert_eq!(v.main(4), Some(30));
        assert_eq!(v.main(5), None);
        assert_eq!(v.at(5, 0), None);
        // Several tracks: by time, not the order they were recorded in.
        v.choose(6, 300, 60);
        v.choose(6, 0, 0);
        v.note(6, 400, 500);
        assert_eq!(v.main(6), Some(60));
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
