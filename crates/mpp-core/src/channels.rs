// SPDX-License-Identifier: GPL-3.0-or-later
//! Choosing which channels of a MIDI file to hear, and which instrument each plays.
//!
//! `-c 1,3,5 -i piano,violin` keeps channels 1, 3 and 5; channel 1 plays piano and the rest
//! violin (the last instrument repeats). `-i piano` alone puts every channel on piano, except
//! channel 10, which General MIDI reserves for drums. More instruments than channels is an error.

use anyhow::{Result, anyhow, bail};
use midly::num::{u4, u7, u24, u28};
use midly::{MetaMessage, MidiMessage, Smf, TrackEvent, TrackEventKind};

use crate::gm;

/// What to change in a song. The default changes nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChannelMap {
    /// Channels to keep (0-based); `None` keeps all.
    pub keep: Option<[bool; 16]>,
    /// New instrument for each channel.
    pub programs: [Option<Voice>; 16],
    /// Semitones to shift pitched notes.
    pub transpose: i8,
    /// Replace every tempo with this one.
    pub tempo_bpm: Option<f64>,
}

/// An instrument: a General MIDI program, or a program in a specific bank (a device's own
/// voices, e.g. a Yamaha keyboard's extra sounds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    /// Bank select MSB and LSB; `None` is the standard General MIDI bank (0/0).
    pub bank: Option<(u8, u8)>,
    /// 0-based program number.
    pub program: u8,
}

impl Voice {
    pub fn gm(program: u8) -> Voice {
        Voice {
            bank: None,
            program,
        }
    }

    /// Messages that select this voice on a channel: bank MSB, bank LSB, program change.
    pub fn messages(&self, ch: u8) -> [Vec<u8>; 3] {
        let (msb, lsb) = self.bank.unwrap_or((0, 0));
        [
            vec![0xB0 | ch, 0, msb],
            vec![0xB0 | ch, 32, lsb],
            vec![0xC0 | ch, self.program],
        ]
    }

    /// "Violin", or "bank 64/0 program 27" for a device's own voice.
    pub fn describe(&self) -> String {
        match self.bank {
            None => gm::name(self.program).to_string(),
            Some((msb, lsb)) => format!("bank {msb}/{lsb} program {}", self.program + 1),
        }
    }
}

/// Parses an instrument: a General MIDI name or number (1–128), or `MSB/LSB/program` for a
/// voice in another bank (bank numbers 0–127, program 1–128), e.g. `64/0/27`.
pub fn parse_voice(s: &str) -> Result<Voice> {
    let s = s.trim();
    if s.contains('/') {
        let parts: Vec<&str> = s.split('/').map(str::trim).collect();
        if parts.iter().any(|p| {
            p.chars()
                .any(|c| c.is_ascii_hexdigit() && c.is_ascii_alphabetic())
        }) {
            bail!(
                "\"{s}\" looks like raw message bytes (hexadecimal). Use the decimal -i value that \
                 `mpp monitor` prints on a VOICE line, e.g. 0/112/1"
            );
        }
        let [msb, lsb, program] = parts.as_slice() else {
            bail!("\"{s}\": a bank voice is written bank MSB/bank LSB/program, e.g. 64/0/27");
        };
        let byte = |v: &str, what: &str| -> Result<u8> {
            match v.parse::<u8>() {
                Ok(n) if n <= 127 => Ok(n),
                _ => bail!("\"{s}\": {what} must be 0–127 (got {v})"),
            }
        };
        let program = match program.parse::<u16>() {
            Ok(n) if (1..=128).contains(&n) => (n - 1) as u8,
            _ => bail!("\"{s}\": the program must be 1–128 (got {program})"),
        };
        return Ok(Voice {
            bank: Some((byte(msb, "bank MSB")?, byte(lsb, "bank LSB")?)),
            program,
        });
    }
    gm::lookup(s).map(Voice::gm).map_err(|e| anyhow!(e))
}

/// Parses an instrument as a person might type or paste it, for the app: anything
/// [`parse_voice`] takes, plus a bank voice in any notation (`0-112-1`, `0:112:1`, `0.112.1`,
/// `0 112 1`, `0,112,1`, `bank 0/112 program 1`, `MSB 0 LSB 112 PC 1`), and the forms the app
/// shows: `Violin (41)`, `41 Violin`, `Acoustic Grand Piano (0/112/1)`. Something in brackets
/// that is a voice wins over the words before it.
pub fn parse_voice_text(s: &str) -> Result<Voice> {
    let s = s.trim();
    if let Some(open) = s.rfind('(')
        && let Some(inner) = s[open + 1..].strip_suffix(')')
    {
        if let Ok(v) = parse_voice_text(inner) {
            return Ok(v);
        }
        let outer = s[..open].trim();
        if !outer.is_empty() {
            return parse_voice_text(outer);
        }
    }
    // Three numbers, with any separators and the usual words between them: a bank voice.
    const WORDS: [&str; 9] = [
        "bank", "msb", "lsb", "program", "prog", "pc", "p", "voice", "pgm",
    ];
    let tokens: Vec<&str> = s
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let numbers: Vec<&str> = tokens
        .iter()
        .copied()
        .filter(|t| t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    let words_ok = tokens.iter().all(|t| {
        t.chars().all(|c| c.is_ascii_digit()) || WORDS.contains(&t.to_ascii_lowercase().as_str())
    });
    if numbers.len() == 3 && words_ok {
        return parse_voice(&numbers.join("/"));
    }
    if let Ok(v) = parse_voice(s) {
        return Ok(v);
    }
    // "41 Violin" or "41. Violin": the number, if the name agrees (or there is none to check).
    if let Some((num, rest)) = s.split_once(|c: char| !c.is_ascii_digit())
        && let Ok(n) = num.parse::<u16>()
    {
        let rest = rest.trim_start_matches(['.', ':', ')', '-', ' ']).trim();
        let v = parse_voice(&n.to_string())?;
        if rest.is_empty() || gm::lookup(rest).ok() == Some(v.program) {
            return Ok(v);
        }
    }
    parse_voice(s)
}

/// 0-based channels as 1-based ranges: [0,1,2,3,5] → "1–4, 6".
pub fn channel_ranges(chans: &[u8]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chans.len() {
        let mut j = i;
        while j + 1 < chans.len() && chans[j + 1] == chans[j] + 1 {
            j += 1;
        }
        out.push(match j - i {
            0 => format!("{}", chans[i] + 1),
            1 => format!("{}, {}", chans[i] + 1, chans[j] + 1),
            _ => format!("{}–{}", chans[i] + 1, chans[j] + 1),
        });
        i = j + 1;
    }
    out.join(", ")
}

/// Replaces General MIDI programs with the config file's `[substitute]` voices, for playing to
/// a keyboard. Programs already in another bank are left alone, and channels that never choose
/// an instrument (General MIDI program 1) are covered too. Returns the new file and what changed.
pub fn substitute(bytes: &[u8], config: &crate::config::Config) -> Result<(Vec<u8>, Vec<String>)> {
    substitute_with_solos(bytes, config, &[])
}

/// Like [`substitute`], using the `[solo]` voice on channels found to be solo lines (see
/// [`crate::solo`]).
pub fn substitute_with_solos(
    bytes: &[u8],
    config: &crate::config::Config,
    solos: &[crate::solo::Solo],
) -> Result<(Vec<u8>, Vec<String>)> {
    if config.substitute.is_empty() && solos.is_empty() && !config.to_keyboard {
        return Ok((bytes.to_vec(), Vec::new()));
    }
    let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let mut bank = [(0u8, 0u8); 16];
    let mut changed = [false; 16];
    let mut first_program = [u64::MAX; 16];
    let mut first_note = [u64::MAX; 16];
    for t in &smf.tracks {
        let mut tick = 0u64;
        for e in t {
            tick += e.delta.as_int() as u64;
            if let TrackEventKind::Midi { channel, message } = e.kind {
                let c = channel.as_int() as usize;
                match message {
                    MidiMessage::ProgramChange { .. } => {
                        first_program[c] = first_program[c].min(tick)
                    }
                    MidiMessage::NoteOn { vel, .. } if vel > 0 => {
                        first_note[c] = first_note[c].min(tick)
                    }
                    _ => {}
                }
            }
        }
    }
    let mut used: Vec<(u8, Voice, Voice)> = Vec::new(); // channel, voice asked for, voice used
    let select = |ch: u8, v: Voice| -> Vec<TrackEventKind<'static>> {
        let channel = u4::new(ch);
        let (msb, lsb) = v.bank.unwrap_or((0, 0));
        vec![
            TrackEventKind::Midi {
                channel,
                message: MidiMessage::Controller {
                    controller: u7::new(0),
                    value: u7::new(msb),
                },
            },
            TrackEventKind::Midi {
                channel,
                message: MidiMessage::Controller {
                    controller: u7::new(32),
                    value: u7::new(lsb),
                },
            },
            TrackEventKind::Midi {
                channel,
                message: MidiMessage::ProgramChange {
                    program: u7::new(v.program),
                },
            },
        ]
    };
    let mut tracks: Vec<Vec<TrackEvent>> = Vec::new();
    for (ti, t) in smf.tracks.iter().enumerate() {
        let mut out: Vec<TrackEvent> = Vec::new();
        if ti == 0 {
            // Channels that play before (or without) choosing an instrument use program 1.
            for ch in 0..16u8 {
                let c = ch as usize;
                if ch != gm::DRUM_CHANNEL
                    && first_note[c] != u64::MAX
                    && first_program[c] > first_note[c]
                    && let Some(v) = config.substitute_for(0)
                {
                    out.extend(select(ch, v).into_iter().map(|kind| TrackEvent {
                        delta: u28::new(0),
                        kind,
                    }));
                    changed[ch as usize] = true;
                    used.push((ch, Voice::gm(0), v));
                }
            }
        }
        for e in t {
            match e.kind {
                TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::Controller { controller, value },
                } if matches!(controller.as_int(), 0 | 32) => {
                    let c = channel.as_int() as usize;
                    if controller.as_int() == 0 {
                        bank[c].0 = value.as_int();
                    } else {
                        bank[c].1 = value.as_int();
                    }
                    out.push(*e);
                }
                TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::ProgramChange { program },
                } if channel.as_int() != gm::DRUM_CHANNEL => {
                    let ch = channel.as_int();
                    let b = bank[ch as usize];
                    let asked = Voice {
                        bank: (b != (0, 0)).then_some(b),
                        program: program.as_int(),
                    };
                    let solo = solos
                        .iter()
                        .find(|s| s.channel == ch && same_voice(s.asked, asked))
                        .map(|s| s.voice);
                    // A bank voice the keyboard doesn't have would be silent: its General
                    // MIDI program instead (as a GS device plays a variation it lacks), with
                    // that program's [substitute], if any.
                    let fallback = (solo.is_none()
                        && config.substitute_voice(asked).is_none()
                        && config.bank_falls_back(asked))
                    .then(|| {
                        config.substitute_for(asked.program).unwrap_or(Voice {
                            bank: Some((0, 0)),
                            program: asked.program,
                        })
                    });
                    let mut kinds =
                        match solo.or_else(|| config.substitute_voice(asked)).or(fallback) {
                            Some(v) => {
                                changed[ch as usize] = true;
                                if !used.iter().any(|u| u.0 == ch && u.1 == asked) {
                                    used.push((ch, asked, v));
                                }
                                select(ch, v)
                            }
                            None if changed[ch as usize] => {
                                // Back to the song's own bank after a substituted voice.
                                changed[ch as usize] = false;
                                select(
                                    ch,
                                    Voice {
                                        bank: Some(b),
                                        program: program.as_int(),
                                    },
                                )
                            }
                            None => vec![e.kind],
                        };
                    out.push(TrackEvent {
                        delta: e.delta,
                        kind: kinds.remove(0),
                    });
                    out.extend(kinds.into_iter().map(|kind| TrackEvent {
                        delta: u28::new(0),
                        kind,
                    }));
                }
                _ => out.push(*e),
            }
        }
        tracks.push(out);
    }
    let new = Smf {
        header: smf.header,
        tracks,
    };
    let mut out = Vec::new();
    new.write_std(&mut out)
        .map_err(|e| anyhow!("writing MIDI: {e}"))?;
    // Describe, grouping channels that got the same substitution.
    let mut lines: Vec<(Voice, Voice, Vec<u8>)> = Vec::new();
    for (ch, asked, v) in used {
        match lines.iter_mut().find(|l| l.0 == asked && l.1 == v) {
            Some(l) => l.2.push(ch),
            None => lines.push((asked, v, vec![ch])),
        }
    }
    let text = lines
        .into_iter()
        .map(|(asked, v, chans)| {
            let solo = chans
                .iter()
                .all(|&c| solos.iter().any(|s| s.channel == c && s.voice == v));
            let lacking = config.substitute_voice(asked).is_none() && config.bank_falls_back(asked);
            format!(
                "{} → {} on channel{} {}{}",
                asked.describe(),
                v.describe(),
                if chans.len() == 1 { "" } else { "s" },
                channel_ranges(&chans),
                if solo {
                    format!(" ({})", crate::solo::REASON)
                } else if lacking {
                    " (the keyboard isn't known to have that bank: its General MIDI instrument)"
                        .to_string()
                } else {
                    String::new()
                }
            )
        })
        .collect();
    Ok((out, text))
}

/// The same voice, counting bank 0/0 as plain General MIDI.
fn same_voice(a: Voice, b: Voice) -> bool {
    let plain = |v: Voice| match v.bank {
        Some((0, 0)) => Voice::gm(v.program),
        _ => v,
    };
    plain(a) == plain(b)
}

/// Program change, or bank select (controllers 0 and 32).
fn selects_instrument(m: &MidiMessage) -> bool {
    match m {
        MidiMessage::ProgramChange { .. } => true,
        MidiMessage::Controller { controller, .. } => matches!(controller.as_int(), 0 | 32),
        _ => false,
    }
}

/// Parses "1,3,5" or "1-4,10" into 0-based channel numbers, in the order given.
pub fn parse_channels(spec: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for c in parse_channel_groups(spec)?.into_iter().flatten() {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    Ok(out)
}

/// Parses "1-3,4-9,11-16" into groups of 0-based channels: each comma-separated item (a single
/// channel or a range) is one group, so it can be given one instrument.
pub fn parse_channel_groups(spec: &str) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let parse = |s: &str| -> Result<u8> {
            match s.parse::<u8>() {
                Ok(n) if (1..=16).contains(&n) => Ok(n - 1),
                _ => bail!("\"{s}\" isn't a MIDI channel; channels are 1–16"),
            }
        };
        let (a, b) = (parse(a)?, parse(b)?);
        if a > b {
            bail!("channel range {part} runs backwards");
        }
        out.push((a..=b).collect::<Vec<u8>>());
    }
    if out.is_empty() {
        bail!("no channels given");
    }
    Ok(out)
}

impl ChannelMap {
    pub fn is_identity(&self) -> bool {
        *self == ChannelMap::default()
    }

    /// Builds a map from `-c` and `-i` as typed. `keep` in the instrument list (or `-`) leaves
    /// a channel's own instrument.
    pub fn from_args(channels: Option<&str>, instruments: Option<&str>) -> Result<ChannelMap> {
        Self::from_args_with(channels, instruments, None)
    }

    /// Like [`from_args`](Self::from_args), also accepting the names defined in the config
    /// file's `[voices]`.
    pub fn from_args_with(
        channels: Option<&str>,
        instruments: Option<&str>,
        config: Option<&crate::config::Config>,
    ) -> Result<ChannelMap> {
        let mut map = ChannelMap::default();
        let groups = channels.map(parse_channel_groups).transpose()?;
        if let Some(g) = &groups {
            let mut keep = [false; 16];
            for &ch in g.iter().flatten() {
                keep[ch as usize] = true;
            }
            map.keep = Some(keep);
        }
        let Some(instruments) = instruments else {
            return Ok(map);
        };
        let list: Vec<Option<Voice>> = instruments
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| match s.to_ascii_lowercase().as_str() {
                "keep" | "-" | "same" | "original" => Ok(None),
                _ => match config.and_then(|c| c.voice(s)) {
                    Some(v) => Ok(Some(v)),
                    None => parse_voice(s).map(Some),
                },
            })
            .collect::<Result<_>>()?;
        if list.is_empty() {
            bail!("no instruments given");
        }
        match groups {
            None if list.len() > 1 => bail!(
                "{} instruments but no channels: say which channels play them with -c, e.g. -c 1,2 -i {}",
                list.len(),
                instruments
            ),
            None => {
                for ch in 0..16 {
                    if ch != gm::DRUM_CHANNEL {
                        map.programs[ch as usize] = list[0];
                    }
                }
            }
            Some(g) => {
                if list.len() > g.len() {
                    bail!(
                        "{} instruments for {} channel group(s): give at most one instrument per group \
                         (a single channel, or a range such as 4-9)",
                        list.len(),
                        g.len()
                    );
                }
                for (i, group) in g.iter().enumerate() {
                    let given = i < list.len();
                    let program = list[i.min(list.len() - 1)];
                    for &ch in group {
                        // Channel 10 is drums. Only channel 10 named on its own may change, and
                        // only to a bank voice (a drum kit); ranges leave it alone.
                        if ch == gm::DRUM_CHANNEL {
                            let alone = group.len() == 1;
                            if alone && given && program.is_some_and(|v| v.bank.is_none()) {
                                bail!(
                                    "channel 10 is the drum channel; it can't play another instrument. Use `keep` for it, e.g. -i piano,keep"
                                );
                            }
                            if !(alone && given && program.is_some()) {
                                continue;
                            }
                        }
                        map.programs[ch as usize] = program;
                    }
                }
            }
        }
        Ok(map)
    }

    fn keeps(&self, ch: u8) -> bool {
        self.keep.is_none_or(|k| k[ch as usize])
    }

    /// Applies the changes to a Standard MIDI File and returns the new file.
    pub fn apply(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        if self.is_identity() {
            return Ok(bytes.to_vec());
        }
        let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
        let mut tracks: Vec<Vec<TrackEvent>> = Vec::with_capacity(smf.tracks.len());
        let mut kept_notes = 0usize;
        for track in &smf.tracks {
            let mut out = Vec::with_capacity(track.len());
            let mut carry = 0u32;
            for e in track {
                let delta = e.delta.as_int() + carry;
                let kind = match e.kind {
                    TrackEventKind::Midi { channel, message } => {
                        let ch = channel.as_int();
                        // Drop unwanted channels, and instrument changes being replaced.
                        let replaced =
                            self.programs[ch as usize].is_some() && selects_instrument(&message);
                        if !self.keeps(ch) || replaced {
                            None
                        } else {
                            let message = self.shift(ch, message);
                            if let MidiMessage::NoteOn { vel, .. } = message
                                && vel > 0
                            {
                                kept_notes += 1;
                            }
                            Some(TrackEventKind::Midi { channel, message })
                        }
                    }
                    TrackEventKind::Meta(MetaMessage::Tempo(_)) if self.tempo_bpm.is_some() => None,
                    other => Some(other),
                };
                match kind {
                    Some(kind) => {
                        out.push(TrackEvent {
                            delta: u28::new(delta),
                            kind,
                        });
                        carry = 0;
                    }
                    None => carry = delta,
                }
            }
            tracks.push(out);
        }
        if kept_notes == 0 {
            bail!(
                "none of the chosen channels has any notes; `mpp info <file>` lists the channels"
            );
        }
        // New instruments and tempo at the start of the first track.
        let mut start = Vec::new();
        if let Some(bpm) = self.tempo_bpm {
            let us = (60_000_000.0 / bpm.clamp(1.0, 1000.0)).round() as u32;
            start.push(TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us))));
        }
        for ch in 0..16u8 {
            if let Some(v) = self.programs[ch as usize]
                && self.keeps(ch)
            {
                let channel = u4::new(ch);
                let (msb, lsb) = v.bank.unwrap_or((0, 0));
                for (controller, value) in [(0u8, msb), (32, lsb)] {
                    start.push(TrackEventKind::Midi {
                        channel,
                        message: MidiMessage::Controller {
                            controller: u7::new(controller),
                            value: u7::new(value),
                        },
                    });
                }
                start.push(TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::ProgramChange {
                        program: u7::new(v.program),
                    },
                });
            }
        }
        if let Some(first) = tracks.first_mut() {
            let insert: Vec<TrackEvent> = start
                .into_iter()
                .map(|kind| TrackEvent {
                    delta: u28::new(0),
                    kind,
                })
                .collect();
            first.splice(0..0, insert);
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

    fn shift(&self, ch: u8, m: MidiMessage) -> MidiMessage {
        if self.transpose == 0 || ch == gm::DRUM_CHANNEL {
            return m;
        }
        let t = |k: u7| u7::new((k.as_int() as i16 + self.transpose as i16).clamp(0, 127) as u8);
        match m {
            MidiMessage::NoteOn { key, vel } => MidiMessage::NoteOn { key: t(key), vel },
            MidiMessage::NoteOff { key, vel } => MidiMessage::NoteOff { key: t(key), vel },
            MidiMessage::Aftertouch { key, vel } => MidiMessage::Aftertouch { key: t(key), vel },
            other => other,
        }
    }

    /// A one-line description, e.g. "channels 1, 3, 5; 1 → Acoustic Grand Piano, 3 → Violin".
    pub fn describe(&self) -> Option<String> {
        if self.is_identity() {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(k) = self.keep {
            let list: Vec<u8> = (0..16u8).filter(|&c| k[c as usize]).collect();
            parts.push(format!(
                "channel{} {}",
                if list.len() == 1 { "" } else { "s" },
                channel_ranges(&list)
            ));
        }
        // Group channels that share a voice: "1–9, 11–16 → Violin".
        let mut groups: Vec<(Voice, Vec<u8>)> = Vec::new();
        for c in (0..16u8).filter(|&c| self.keeps(c)) {
            if let Some(v) = self.programs[c as usize] {
                match groups.iter_mut().find(|(gv, _)| *gv == v) {
                    Some((_, chans)) => chans.push(c),
                    None => groups.push((v, vec![c])),
                }
            }
        }
        let progs: Vec<String> = groups
            .iter()
            .map(|(v, chans)| format!("{} → {}", channel_ranges(chans), v.describe()))
            .collect();
        let progs_count: usize = groups.iter().map(|(_, c)| c.len()).sum();
        if progs_count == 15 && groups.len() == 1 && self.keep.is_none() {
            parts.push(format!(
                "all → {} (channel 10 stays drums: it's always drums in General MIDI; add -c 1-9,11-16 to drop them)",
                self.programs[0].unwrap_or(Voice::gm(0)).describe()
            ));
        } else if !progs.is_empty() {
            parts.push(progs.join(", "));
        }
        if self.transpose != 0 {
            parts.push(format!("transposed {:+} semitones", self.transpose));
        }
        if let Some(b) = self.tempo_bpm {
            parts.push(format!("tempo {b} BPM"));
        }
        Some(parts.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voices_as_people_type_them() {
        let bank = Voice {
            bank: Some((0, 112)),
            program: 0,
        };
        for t in [
            "0/112/1",
            "0-112-1",
            "0:112:1",
            "0.112.1",
            "0 112 1",
            "0,112,1",
            "bank 0/112 program 1",
            "MSB 0 LSB 112 PC 1",
            "Acoustic Grand Piano (0/112/1)",
            "piano (0-112-1)",
        ] {
            assert_eq!(parse_voice_text(t).unwrap(), bank, "{t}");
        }
        for t in [
            "Violin",
            "violin",
            "41",
            "Violin (41)",
            "41 Violin",
            "41. Violin",
            " 41 ",
        ] {
            assert_eq!(parse_voice_text(t).unwrap(), Voice::gm(40), "{t}");
        }
        // A name that disagrees with its number is a mistake, not a guess.
        assert!(parse_voice_text("41 Flute").is_err());
        assert!(parse_voice_text("0/112/129").is_err());
        assert!(parse_voice_text("not an instrument").is_err());
        // Words around a bank voice that aren't about banks: not a bank voice.
        assert!(parse_voice_text("1 2 3 violins").is_err());
    }
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    fn song() -> Vec<u8> {
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(120.0));
        let mut tracks = vec![t0];
        for ch in [0u8, 2, 4, 9] {
            let mut t = Track::default();
            t.push(0, EventKind::Channel(vec![0xC0 | ch, 30]));
            t.push(0, EventKind::Channel(vec![0x90 | ch, 60, 100]));
            t.push(480, EventKind::Channel(vec![0x80 | ch, 60, 0]));
            sort_track(&mut t, true);
            tracks.push(t);
        }
        write(&tracks, 480)
    }

    type Summary = (Vec<u8>, Vec<(u8, u8)>, Vec<(u8, u8)>, Option<f64>);

    fn summary(bytes: &[u8]) -> Summary {
        let s = crate::song::Song::from_smf_bytes(bytes, "x").unwrap();
        let notes: Vec<(u8, u8)> = s
            .messages
            .iter()
            .filter(|m| m.msg[0] & 0xF0 == 0x90)
            .map(|m| (m.msg[0] & 0x0F, m.msg[1]))
            .collect();
        let programs: Vec<(u8, u8)> = s
            .messages
            .iter()
            .filter(|m| m.msg[0] & 0xF0 == 0xC0)
            .map(|m| (m.msg[0] & 0x0F, m.msg[1]))
            .collect();
        (
            s.info.channels.clone(),
            notes,
            programs,
            s.info.first_tempo_bpm,
        )
    }

    #[test]
    fn parses_channel_lists() {
        assert_eq!(parse_channels("1,3,5").unwrap(), vec![0, 2, 4]);
        assert_eq!(parse_channels("1-3, 10").unwrap(), vec![0, 1, 2, 9]);
        assert!(parse_channels("0").is_err());
        assert!(parse_channels("17").is_err());
        assert!(parse_channels("5-2").is_err());
        assert!(parse_channels("").is_err());
    }

    #[test]
    fn channel_groups_and_descriptions() {
        assert_eq!(channel_ranges(&[0, 1, 2, 3, 5, 7, 8]), "1–4, 6, 8, 9");
        let all = ChannelMap::from_args(Some("1-9,11-16"), Some("0/112/1")).unwrap();
        assert_eq!(
            all.describe().unwrap(),
            "channels 1–9, 11–16; 1–9, 11–16 → bank 0/112 program 1"
        );
        // Each item of -c is a group: a pseudo string quartet.
        let q = ChannelMap::from_args(Some("1-3,4-9,11-16"), Some("violin,viola,cello")).unwrap();
        assert_eq!(q.programs[2], Some(Voice::gm(40)));
        assert_eq!(q.programs[3], Some(Voice::gm(41)));
        assert_eq!(q.programs[8], Some(Voice::gm(41)));
        assert_eq!(q.programs[9], None);
        assert_eq!(q.programs[15], Some(Voice::gm(42)));
        assert!(!q.keep.unwrap()[9]);
        // A range that includes channel 10 leaves the drums alone.
        let wide = ChannelMap::from_args(Some("1-16"), Some("piano")).unwrap();
        assert_eq!(wide.programs[9], None);
        assert_eq!(wide.programs[10], Some(Voice::gm(0)));
        assert!(ChannelMap::from_args(Some("1-3,4-9"), Some("violin,viola,cello")).is_err());
        assert!(
            parse_voice("90/3C/5A")
                .unwrap_err()
                .to_string()
                .contains("raw message bytes")
        );
    }

    #[test]
    fn a_bank_the_keyboard_lacks_plays_as_its_general_midi_program() {
        // Strings in bank 8 (a GS variation), as in many GS-era files.
        let mut t = Track::default();
        for m in [[0xB0u8, 0, 8], [0xB0, 32, 0]] {
            t.push(0, EventKind::Channel(m.to_vec()));
        }
        t.push(0, EventKind::Channel(vec![0xC0, 48]));
        t.push(0, EventKind::Channel(vec![0x90, 60, 90]));
        t.push(480, EventKind::Channel(vec![0x80, 60, 0]));
        sort_track(&mut t, true);
        let file = write(&[t], 480);
        let chose = |cfg: &crate::config::Config| -> (Vec<u8>, Vec<String>) {
            let (out, text) = substitute(&file, cfg).unwrap();
            let s = crate::song::Song::from_smf_bytes(&out, "x").unwrap();
            let msgs: Vec<Vec<u8>> = s.messages.iter().map(|m| m.msg.clone()).collect();
            let i = msgs.iter().position(|m| m[0] == 0xC0).unwrap();
            // The bank last selected before the program, and the program.
            let bank = |cc: u8| {
                msgs[..i]
                    .iter()
                    .rev()
                    .find(|m| m[0] == 0xB0 && m[1] == cc)
                    .unwrap()[2]
            };
            (vec![bank(0), bank(32), msgs[i][1]], text)
        };
        let parse = |t: &str| crate::config::parse(t).unwrap();

        // No config at all: plain General MIDI Strings.
        assert_eq!(chose(&parse("").for_keyboard()).0, [0, 0, 48]);
        // With the program's [substitute]: the keyboard's own Strings.
        let (sent, text) = chose(&parse("[substitute]\n49 = \"0/112/49\"\n").for_keyboard());
        assert_eq!(sent, [0, 112, 48]);
        assert_eq!(
            text,
            [
                "bank 8/0 program 49 → bank 0/112 program 49 on channel 1 (the keyboard isn't known \
              to have that bank: its General MIDI instrument)"
            ]
        );
        // As written: asked for, or the keyboard is known to have it, or not a keyboard.
        assert_eq!(
            chose(&parse("[defaults]\nsong_banks = \"as-written\"\n").for_keyboard()).0,
            [8, 0, 48]
        );
        assert_eq!(
            chose(&parse("[voices]\nstrings = \"8/0/49\"\n").for_keyboard()).0,
            [8, 0, 48]
        );
        assert_eq!(
            chose(&parse("").for_keyboard().without_keyboard()).0,
            [8, 0, 48]
        );
        assert_eq!(chose(&parse("")).0, [8, 0, 48]);
    }

    #[test]
    fn config_voices_and_substitution() {
        let cfg = crate::config::parse(
            "[voices]\npiano = \"0/112/1\"\n[substitute]\n1 = \"0/112/1\"\n41 = \"0/112/41\"\n",
        )
        .unwrap();
        let m = ChannelMap::from_args_with(Some("1"), Some("piano"), Some(&cfg)).unwrap();
        assert_eq!(
            m.programs[0],
            Some(Voice {
                bank: Some((0, 112)),
                program: 0
            })
        );
        // Only the programs listed are changed (this song uses program 31).
        let (out, text) = substitute(&song(), &cfg).unwrap();
        let s = crate::song::Song::from_smf_bytes(&out, "x").unwrap();
        assert!(text.is_empty(), "program 31 isn't listed: {text:?}");
        assert_eq!(s.info.notes, 4);
        // A violin part (program 41) and a channel with no program at all (plays program 1).
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xC1, 40]));
        t.push(0, EventKind::Channel(vec![0x91, 60, 90]));
        t.push(0, EventKind::Channel(vec![0x92, 64, 90]));
        t.push(480, EventKind::Channel(vec![0x81, 60, 0]));
        t.push(480, EventKind::Channel(vec![0x82, 64, 0]));
        t.push(500, EventKind::Channel(vec![0xC1, 41])); // viola: not substituted, back to bank 0
        sort_track(&mut t, true);
        let (out, text) = substitute(&write(&[t], 480), &cfg).unwrap();
        let s = crate::song::Song::from_smf_bytes(&out, "x").unwrap();
        let msgs: Vec<Vec<u8>> = s.messages.iter().map(|m| m.msg.clone()).collect();
        assert!(
            msgs.windows(3)
                .any(|w| w[0] == [0xB1, 0, 0] && w[1] == [0xB1, 32, 112] && w[2] == [0xC1, 40])
        );
        assert!(
            msgs.windows(3)
                .any(|w| w[0] == [0xB2, 0, 0] && w[1] == [0xB2, 32, 112] && w[2] == [0xC2, 0])
        );
        assert!(
            msgs.windows(3)
                .any(|w| w[0] == [0xB1, 0, 0] && w[1] == [0xB1, 32, 0] && w[2] == [0xC1, 41])
        );
        assert_eq!(text.len(), 2, "{text:?}");
        // A song's own bank voice can be substituted too, and its bank comes back afterwards.
        let cfg = crate::config::parse("[substitute]\n\"0/1/1\" = \"0/112/1\"\n").unwrap();
        let mut t = Track::default();
        for m in [[0xB0u8, 0, 0], [0xB0, 32, 1]] {
            t.push(0, EventKind::Channel(m.to_vec()));
        }
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0x90, 60, 90]));
        t.push(480, EventKind::Channel(vec![0x80, 60, 0]));
        t.push(500, EventKind::Channel(vec![0xC0, 5])); // another voice in bank 0/1
        sort_track(&mut t, true);
        let (out, text) = substitute(&write(&[t], 480), &cfg).unwrap();
        let s = crate::song::Song::from_smf_bytes(&out, "x").unwrap();
        let msgs: Vec<Vec<u8>> = s.messages.iter().map(|m| m.msg.clone()).collect();
        assert!(
            msgs.windows(3)
                .any(|w| w[0] == [0xB0, 0, 0] && w[1] == [0xB0, 32, 112] && w[2] == [0xC0, 0])
        );
        assert!(
            msgs.windows(3)
                .any(|w| w[0] == [0xB0, 0, 0] && w[1] == [0xB0, 32, 1] && w[2] == [0xC0, 5])
        );
        assert_eq!(
            text,
            vec!["bank 0/1 program 1 → bank 0/112 program 1 on channel 1".to_string()]
        );
    }

    #[test]
    fn instrument_shorthand_rules() {
        let m = ChannelMap::from_args(Some("1,3,5"), Some("piano,violin")).unwrap();
        assert_eq!(m.programs[0], Some(Voice::gm(0)));
        assert_eq!(m.programs[2], Some(Voice::gm(40)));
        assert_eq!(m.programs[4], Some(Voice::gm(40))); // last instrument repeats
        assert!(ChannelMap::from_args(Some("1"), Some("piano,violin")).is_err());
        assert!(ChannelMap::from_args(None, Some("piano,violin")).is_err());
        let all = ChannelMap::from_args(None, Some("piano")).unwrap();
        assert_eq!(all.programs[9], None); // drums untouched
        assert_eq!(all.programs[15], Some(Voice::gm(0)));
        assert!(ChannelMap::from_args(Some("1,10"), Some("piano,violin")).is_err());
        let keep = ChannelMap::from_args(Some("1,10"), Some("violin,keep")).unwrap();
        assert_eq!(keep.programs[9], None);
        let repeat = ChannelMap::from_args(Some("1,10"), Some("violin")).unwrap();
        assert_eq!(repeat.programs[9], None); // repeated instrument skips drums
        assert!(ChannelMap::from_args(None, Some("kazoo")).is_err());
        // Bank voices.
        let bank = ChannelMap::from_args(Some("1,10"), Some("64/0/27,127/0/1")).unwrap();
        assert_eq!(
            bank.programs[0],
            Some(Voice {
                bank: Some((64, 0)),
                program: 26
            })
        );
        assert_eq!(
            bank.programs[9],
            Some(Voice {
                bank: Some((127, 0)),
                program: 0
            })
        ); // a drum kit
        assert!(parse_voice("64/0").is_err());
        assert!(parse_voice("128/0/1").is_err());
        assert!(parse_voice("64/0/0").is_err());
        assert!(parse_voice("64/0/129").is_err());
        assert!(
            parse_voice("90/3C/5A")
                .unwrap_err()
                .to_string()
                .contains("raw message bytes")
        );
        assert_eq!(
            Voice {
                bank: Some((64, 0)),
                program: 26
            }
            .messages(2),
            [vec![0xB2, 0, 64], vec![0xB2, 32, 0], vec![0xC2, 26]]
        );
    }

    #[test]
    fn applies_filter_instruments_transpose_and_tempo() {
        let mut m = ChannelMap::from_args(Some("1,5,10"), Some("piano,violin,keep")).unwrap();
        m.transpose = 12;
        m.tempo_bpm = Some(90.0);
        let out = m.apply(&song()).unwrap();
        let (channels, notes, programs, tempo) = summary(&out);
        let bank = ChannelMap::from_args(Some("1"), Some("64/3/27"))
            .unwrap()
            .apply(&song())
            .unwrap();
        let s = crate::song::Song::from_smf_bytes(&bank, "x").unwrap();
        assert!(s.messages.iter().any(|m| m.msg == [0xB0, 0, 64]));
        assert!(s.messages.iter().any(|m| m.msg == [0xB0, 32, 3]));
        assert!(s.messages.iter().any(|m| m.msg == [0xC0, 26]));
        assert_eq!(channels, vec![0, 4, 9]);
        assert_eq!(notes, vec![(0, 72), (4, 72), (9, 60)]); // drums not transposed
        assert_eq!(programs, vec![(0, 0), (4, 40), (9, 30)]);
        assert_eq!(tempo.map(f64::round), Some(90.0));
        assert_eq!(
            m.describe().unwrap(),
            "channels 1, 5, 10; 1 → Acoustic Grand Piano, 5 → Violin; transposed +12 semitones; tempo 90 BPM"
        );

        assert!(
            ChannelMap::from_args(Some("7"), None)
                .unwrap()
                .apply(&song())
                .is_err()
        );
        assert_eq!(ChannelMap::default().apply(&song()).unwrap(), song());
    }
}
