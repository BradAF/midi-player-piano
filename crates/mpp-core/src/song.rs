// SPDX-License-Identifier: GPL-3.0-or-later
//! Loading songs into a timeline of MIDI messages ready to send.

use anyhow::{Context, Result, bail};
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use std::path::{Path, PathBuf};

use crate::gm;
use crate::musicxml;

/// A message and when to send it, in microseconds from the start of the song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedMessage {
    pub at_us: u64,
    pub msg: Vec<u8>,
}

/// A song ready to play.
#[derive(Debug, Clone)]
pub struct Song {
    pub title: String,
    pub path: Option<PathBuf>,
    pub messages: Vec<TimedMessage>,
    pub duration_us: u64,
    pub info: SongInfo,
    /// Where the beats fall: for finding the same place in another version of the song.
    pub beats: BeatMap,
}

/// Converts between time and musical position (quarter notes from the start), following the
/// song's tempo changes. Two versions of a song (say, as written and lo-fi) keep their notes on
/// the same beats while their tempos differ, so the same beat is the same place in the music.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BeatMap {
    /// (time in µs, beat, µs per beat) at the start and at each tempo change, in order.
    points: Vec<(f64, f64, f64)>,
}

impl BeatMap {
    fn segment(&self, by: impl Fn(&(f64, f64, f64)) -> f64, x: f64) -> (f64, f64, f64) {
        let i = self.points.partition_point(|p| by(p) <= x);
        self.points
            .get(i.saturating_sub(1))
            .copied()
            .unwrap_or((0.0, 0.0, 500_000.0))
    }

    /// The beat at a time.
    pub fn beat_at(&self, us: u64) -> f64 {
        let (t, b, per) = self.segment(|p| p.0, us as f64);
        b + (us as f64 - t) / per
    }

    /// The time of a beat.
    pub fn us_at(&self, beat: f64) -> u64 {
        let (t, b, per) = self.segment(|p| p.1, beat);
        (t + (beat - b) * per).max(0.0).round() as u64
    }
}

/// What's in a song, for display.
#[derive(Debug, Clone, Default)]
pub struct SongInfo {
    /// The performance style it was played in, if any (Live plays piano solos as Pianist).
    pub played_as: Option<crate::perform::Style>,
    pub format: u16,
    pub tracks: Vec<String>,
    pub notes: usize,
    pub first_tempo_bpm: Option<f64>,
    pub tempo_changes: usize,
    pub time_signature: Option<(u8, u8)>,
    /// First program seen on each channel (0-based channel, program).
    pub programs: Vec<(u8, u8)>,
    pub channels: Vec<u8>,
    /// Bank (MSB, LSB) in effect at each channel's first program change.
    pub banks: [(u8, u8); 16],
    /// Notes on each channel (0-based).
    pub notes_per_channel: [usize; 16],
    pub sysex: usize,
    /// How expressive the file is (loudness, timing, pedal).
    pub expression: crate::perform::Expression,
    /// What a performance mode changed, if one was applied.
    pub performance: Vec<String>,
    /// Voices replaced by the config file's substitutions while playing.
    pub substitutions: Vec<String>,
    /// Each channel's effect settings (reverb, chorus...), for display.
    pub effects: Vec<String>,
    /// How much a performance turned the song down overall (estimated, in dB, at most 6):
    /// players are gentler than a typed-in file, which also softens their tone. The built-in
    /// synth turns up by this much so the song keeps its loudness and the gentler tone. Zero
    /// when normalising, which sets the loudness itself.
    pub makeup_db: f64,
}

/// Options for files that need converting before they can be played.
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    pub musicxml: musicxml::ConvertOptions,
    /// Channels to keep, instruments, transposition and tempo.
    pub channels: crate::channels::ChannelMap,
    /// Arrange: relax or lo-fi (see [`crate::arrange`]).
    pub arrange: Option<crate::arrange::ArrangeOptions>,
    /// Play like people: dynamics, timing, pedal (see [`crate::perform`]).
    pub perform: Option<crate::perform::PerformOptions>,
    /// Bring the song to the common loudness.
    pub normalize: Option<crate::arrange::NormalizeOptions>,
    /// Effect settings for every channel (`--effects`), applied after any performance.
    pub effects: crate::effects::Effects,
    /// A voice for single channels, applied last (the app's channel view).
    pub voices: [Option<crate::channels::Voice>; 16],
    /// Each channel's level, pan, reverb and chorus (the app's channel view and orchestra),
    /// applied after any performance.
    pub mix: crate::mix::Mix,
    /// The song's notes to play instead of reading its file: a performance kept to carry on
    /// from as written (see [`crate::settings::Settings::keep_as_written`]).
    pub source: Option<std::sync::Arc<Vec<u8>>>,
    /// How much the performance that made `source` turned the song down (dB), to make up on
    /// the built-in synth as for a performance (see [`SongInfo::makeup_db`]).
    pub source_gain_db: f64,
    /// The config file, whose `[substitute]` voices are used when playing (never when saving).
    pub keyboard: crate::config::Config,
    /// Start at the first real note (see [`crate::intro`]).
    pub skip_intro: bool,
}

/// File extensions [`Song::load`] understands.
pub const MIDI_EXTENSIONS: &[&str] = &["mid", "midi", "kar", "smf", "rmi"];

pub fn is_playable(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    MIDI_EXTENSIONS.contains(&ext.as_str()) || musicxml::is_musicxml_path(path)
}

/// Reads a MIDI file (or converts MusicXML) and applies the channel changes, returning MIDI
/// file bytes.
pub fn load_smf(path: &Path, options: &LoadOptions) -> Result<Vec<u8>> {
    Ok(load_smf_described(path, options)?.0)
}

/// Like [`load_smf`], also returning what a performance mode changed.
pub fn load_smf_described(path: &Path, options: &LoadOptions) -> Result<(Vec<u8>, Vec<String>)> {
    started(load_transformed(path, options)?, options)
}

pub(crate) fn load_transformed(path: &Path, options: &LoadOptions) -> Result<Transformed> {
    let bytes = if let Some(source) = &options.source {
        source.to_vec()
    } else if musicxml::is_musicxml_path(path) {
        musicxml::convert_files(&[path.to_path_buf()], &options.musicxml)
            .with_context(|| format!("converting {}", path.display()))?
            .smf
    } else {
        let raw = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        unwrap_riff(&raw).to_vec()
    };
    transform_full(&bytes, options).with_context(|| format!("changing {}", path.display()))
}

/// A song after [`transform_full`].
pub struct Transformed {
    pub smf: Vec<u8>,
    /// The performance style it was played in, if any (Live plays piano solos as Pianist).
    pub played_as: Option<crate::perform::Style>,
    /// What changed, for the song details.
    pub notes: Vec<String>,
    /// Channels that are solo lines with a `[solo]` voice in the keyboard config.
    pub solos: Vec<crate::solo::Solo>,
    /// See [`SongInfo::makeup_db`].
    pub makeup_db: f64,
}

/// Drops what earlier steps said about a setting `--effects` has since replaced, so the list
/// describes what actually plays (`--effects reverb=0` after `--live` means no hall reverb).
fn overridden(notes: &mut Vec<String>, effects: &crate::effects::Effects) {
    let reverb = effects.sets(91);
    let tone = effects.sets(74);
    for n in notes.iter_mut() {
        if let Some(rest) = n.strip_prefix("Room: ") {
            // "hall reverb (…)" is always first, and its details contain no ")".
            if let Some(after) = rest.strip_prefix("hall reverb").filter(|_| reverb) {
                let after = after.find(')').map_or(after, |i| &after[i + 1..]);
                let after = after.strip_prefix(", ").unwrap_or(after);
                *n = if after.is_empty() {
                    String::new()
                } else {
                    format!("Room: {after}")
                };
            }
        } else if n.starts_with("Relax: ") || n.starts_with("Lo-fi: ") {
            let parts: Vec<&str> = n
                .split(", ")
                .filter(|p| !(reverb && p.starts_with("reverb ")))
                .filter(|p| !(tone && (p.ends_with(" tone") || p.contains("brightness "))))
                .collect();
            *n = parts.join(", ");
        } else if let Some(rest) = n.strip_prefix("Effects: ") {
            // "Effects: chorus, phaser switched off (…)": an effect set again isn't off.
            if let Some((list, why)) = rest.split_once(" switched off") {
                let left: Vec<&str> = list
                    .split(", ")
                    .filter(|e| !crate::effects::cc_of(e).is_some_and(|c| effects.sets(c)))
                    .collect();
                *n = if left.is_empty() {
                    String::new()
                } else {
                    format!("Effects: {} switched off{why}", left.join(", "))
                };
            }
        }
    }
    notes.retain(|n| !n.is_empty());
}

/// Applies every change to MIDI file bytes, in order: channels and instruments, arrangement,
/// performance, the arrangement's tempo, then loudness (last, so it measures the final result). Returns the new file
/// and what changed. Keyboard substitutions are not applied here (see [`Song::load`]).
pub fn transform(bytes: &[u8], options: &LoadOptions) -> Result<(Vec<u8>, Vec<String>)> {
    started(transform_full(bytes, options)?, options)
}

/// A transformed song and what changed, without its lead-in if that's chosen.
fn started(t: Transformed, options: &LoadOptions) -> Result<(Vec<u8>, Vec<String>)> {
    let (mut smf, mut notes) = (t.smf, t.notes);
    if options.skip_intro
        && let Some(trimmed) = crate::intro::trim(&smf)?
    {
        smf = trimmed.smf;
        notes.push(trimmed.summary);
    }
    Ok((smf, notes))
}

/// Like [`transform`], also finding the solo lines that the keyboard config's `[solo]` voices
/// apply to. They are found after the arrangement (which may change instruments) and before
/// the performance (whose legato would blur them), and the performance adds no vibrato to
/// them, since those voices have their own.
pub fn transform_full(bytes: &[u8], options: &LoadOptions) -> Result<Transformed> {
    // Channel 10 stays drums (a bank 0 there turns it into a piano on XG keyboards).
    let bytes = crate::gm::keep_drums_on_drums(bytes)?;
    let mut bytes = options.channels.apply(&bytes)?;
    let mut notes = Vec::new();
    let mut softer = Default::default();
    if let Some(a) = &options.arrange {
        let r = crate::arrange::arrange(&bytes, a)?;
        bytes = r.smf;
        softer = r.softer;
        notes.extend(r.summary);
    }
    let solos = crate::solo::find(&bytes, &options.keyboard)?;
    let mut played_as = None;
    let mut makeup_db = if options.source.is_some() {
        options.source_gain_db
    } else {
        0.0
    };
    if let Some(p) = &options.perform {
        let mut p = p.clone();
        p.own_vibrato = solos.iter().map(|s| s.channel).collect();
        let before = crate::arrange::loudness(&bytes).ok().flatten();
        let r = crate::perform::apply(&bytes, &p)?;
        if let (Some(b), Some(a)) = (before, crate::arrange::loudness(&r.smf).ok().flatten()) {
            makeup_db = (b - a).clamp(0.0, 6.0);
        }
        bytes = r.smf;
        notes.extend(r.summary);
        played_as = Some(r.played_as);
    }
    if let Some(a) = &options.arrange {
        let r = crate::arrange::finish(&bytes, a, &softer)?;
        bytes = r.smf;
        notes.extend(r.summary);
    }
    if !options.effects.is_empty() {
        bytes = options.effects.apply(&bytes)?;
        overridden(&mut notes, &options.effects);
        notes.push(format!("Effects set: {}", options.effects.describe()));
    }
    if !options.mix.is_empty() {
        bytes = options.mix.apply(&bytes)?;
        notes.push(format!("Mix chosen: {}", options.mix.describe()));
    }
    if let Some(n) = &options.normalize {
        let r = crate::arrange::normalize(&bytes, n)?;
        bytes = r.smf;
        notes.extend(r.summary);
        makeup_db = 0.0;
    }
    if options.voices.iter().any(Option::is_some) {
        let map = crate::channels::ChannelMap {
            programs: options.voices,
            ..Default::default()
        };
        bytes = map.apply(&bytes)?;
        let changed: Vec<String> = (0..16)
            .filter_map(|c| options.voices[c].map(|v| format!("{} → {}", c + 1, v.describe())))
            .collect();
        notes.push(format!("Voices chosen: {}", changed.join(", ")));
    }
    Ok(Transformed {
        smf: bytes,
        played_as,
        notes,
        solos,
        makeup_db,
    })
}

/// Writes a new title into a song's file: a MIDI file's first track name (what [`Song::load`]
/// shows as its title), or a MusicXML score's work title. The rest of the file is kept.
pub fn set_title(path: &Path, title: &str) -> Result<()> {
    let title = title.trim();
    if title.is_empty() {
        bail!("a title can't be empty");
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let new = match ext.as_str() {
        "mxl" => bail!("compressed MusicXML (.mxl) can't be retitled; save it as .musicxml first"),
        "rmi" => bail!("RIFF MIDI (.rmi) files can't be retitled"),
        _ if musicxml::is_musicxml_path(path) => {
            let text = String::from_utf8(bytes).context("the score isn't UTF-8 text")?;
            set_musicxml_title(&text, title)?.into_bytes()
        }
        _ => set_midi_title(&bytes, title)?,
    };
    // Written beside it, then put in its place: a failed write leaves the file as it was.
    let tmp = path.with_extension(format!("{ext}.mpp-title"));
    std::fs::write(&tmp, new).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        anyhow::anyhow!("replacing {}: {e}", path.display())
    })
}

/// The MIDI file with its first track's name (the title) set.
fn set_midi_title(bytes: &[u8], title: &str) -> Result<Vec<u8>> {
    let mut smf = Smf::parse(bytes).map_err(|e| anyhow::anyhow!("not a valid MIDI file: {e}"))?;
    let Some(first) = smf.tracks.first_mut() else {
        bail!("the file has no tracks");
    };
    let name = MetaMessage::TrackName(title.as_bytes());
    match first
        .iter_mut()
        .find(|e| matches!(e.kind, TrackEventKind::Meta(MetaMessage::TrackName(_))))
    {
        Some(e) => e.kind = TrackEventKind::Meta(name),
        None => first.insert(
            0,
            midly::TrackEvent {
                delta: 0.into(),
                kind: TrackEventKind::Meta(name),
            },
        ),
    }
    let mut out = Vec::new();
    smf.write_std(&mut out)
        .map_err(|e| anyhow::anyhow!("writing MIDI: {e}"))?;
    Ok(out)
}

/// The score with its title set: the work title, else the movement title, else a new work
/// title (where MusicXML puts it, first in the score).
fn set_musicxml_title(text: &str, title: &str) -> Result<String> {
    let escaped = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    for tag in ["work-title", "movement-title"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let Some(a) = text.find(&open)
            && let Some(b) = text[a..].find(&close)
        {
            let start = a + open.len();
            return Ok(format!("{}{escaped}{}", &text[..start], &text[a + b..]));
        }
    }
    let root = ["<score-partwise", "<score-timewise"]
        .iter()
        .find_map(|r| text.find(r))
        .context("not a MusicXML score")?;
    let end = root + text[root..].find('>').context("not a MusicXML score")? + 1;
    let insert = if text[end..].trim_start().starts_with("<work>") {
        // A <work> without a title: the title goes after it, as the movement title.
        let w = end
            + text[end..]
                .find("</work>")
                .context("not a MusicXML score")?
            + 7;
        return Ok(format!(
            "{}<movement-title>{escaped}</movement-title>{}",
            &text[..w],
            &text[w..]
        ));
    } else {
        format!("<work><work-title>{escaped}</work-title></work>")
    };
    Ok(format!("{}{insert}{}", &text[..end], &text[end..]))
}

impl Song {
    /// Loads a MIDI file, or converts a MusicXML file.
    pub fn load(path: &Path, options: &LoadOptions) -> Result<Song> {
        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled");
        // Convert MusicXML if needed, and apply channel and instrument changes.
        let t = load_transformed(path, options)?;
        let mut performance = t.notes;
        let played_as = t.played_as;
        let makeup_db = t.makeup_db;
        let (bytes, mut substitutions) =
            crate::channels::substitute_with_solos(&t.smf, &options.keyboard, &t.solos)?;
        // Solo voices: slur joined notes, so only the first after a rest has the attack.
        let (bytes, slurred) = crate::solo::slur(&bytes, &t.solos)?;
        for (ch, n) in slurred.into_iter().filter(|s| s.1 > 0) {
            substitutions.push(format!(
                "slurs on channel {}: {n} notes joined to the one before struck at {:.0}% \
                 of their loudness, so only the first note after a rest has the solo voice's attack",
                ch + 1,
                crate::solo::SLUR * 100.0
            ));
        }
        // The config's effects, for playing to the keyboard; an explicit --effects wins.
        let mine = options.keyboard.effects.without(&options.effects);
        let bytes = if mine.is_empty() {
            bytes
        } else {
            substitutions.push(format!("effects {}", mine.describe()));
            // The mix chosen in the app wins over the config's effects.
            options.mix.apply(&mine.apply(&bytes)?)?
        };
        // Last, so that everything before has seen the whole song.
        let trimmed = if options.skip_intro {
            crate::intro::trim(&bytes)?
        } else {
            None
        };
        let bytes = trimmed.as_ref().map_or(&bytes, |t| &t.smf);
        let mut song = Song::from_smf_bytes(bytes, fallback_title)
            .with_context(|| format!("reading {}", path.display()))?;
        if let Some(t) = trimmed {
            // Beats count from the song's own start, so switching mid-song finds its place.
            for p in song.beats.points.iter_mut() {
                p.1 += t.beats;
            }
            performance.push(t.summary);
        }
        song.info.performance = performance;
        song.info.played_as = played_as;
        song.info.makeup_db = makeup_db;
        song.info.substitutions = substitutions;
        song.path = Some(path.to_path_buf());
        Ok(song)
    }

    /// Parses a Standard MIDI File (formats 0, 1 and 2; RIFF-wrapped `.rmi` too).
    pub fn from_smf_bytes(bytes: &[u8], fallback_title: &str) -> Result<Song> {
        let bytes = unwrap_riff(bytes);
        let smf = Smf::parse(bytes).map_err(|e| anyhow::anyhow!("not a valid MIDI file: {e}"))?;
        let format = match smf.header.format {
            midly::Format::SingleTrack => 0,
            midly::Format::Parallel => 1,
            midly::Format::Sequential => 2,
        };

        // Gather every event with its absolute tick. Format 2 tracks play one after another.
        struct Ev<'a> {
            tick: u64,
            kind: TrackEventKind<'a>,
        }
        let mut events: Vec<Ev> = Vec::new();
        let mut info = SongInfo {
            format,
            ..Default::default()
        };
        let mut offset = 0u64;
        for track in &smf.tracks {
            let mut tick = if format == 2 { offset } else { 0 };
            let mut name = String::new();
            for e in track {
                tick += e.delta.as_int() as u64;
                if let TrackEventKind::Meta(MetaMessage::TrackName(n)) = e.kind
                    && name.is_empty()
                {
                    name = String::from_utf8_lossy(n).trim().to_string();
                }
                events.push(Ev { tick, kind: e.kind });
            }
            offset = tick;
            info.tracks.push(name);
        }
        events.sort_by_key(|e| e.tick); // stable: keeps track order at equal ticks

        let mut messages = Vec::with_capacity(events.len());
        let mut us_per_q = 500_000f64;
        let mut last_tick = 0u64;
        let mut now_us = 0f64;
        let tick_us = |us_per_q: f64| -> f64 {
            match smf.header.timing {
                Timing::Metrical(ppq) => us_per_q / ppq.as_int().max(1) as f64,
                Timing::Timecode(fps, sub) => {
                    1_000_000.0 / (fps.as_f32() as f64 * sub.max(1) as f64)
                }
            }
        };
        let mut seen_channels = [false; 16];
        let mut bank = [(0u8, 0u8); 16];
        // The instruments each channel plays (see gm::Voices).
        let mut voices = crate::gm::Voices::<(u8, (u8, u8))>::default();
        let mut sounding: std::collections::HashMap<(u8, u8), Vec<u64>> =
            std::collections::HashMap::new();
        // Quarter notes per tick; timecode files have no beats, so count half-seconds.
        let ppq = match smf.header.timing {
            Timing::Metrical(ppq) => Some(ppq.as_int().max(1) as f64),
            Timing::Timecode(..) => None,
        };
        let mut beats = BeatMap {
            points: vec![(0.0, 0.0, if ppq.is_some() { us_per_q } else { 500_000.0 })],
        };
        for ev in &events {
            now_us += (ev.tick - last_tick) as f64 * tick_us(us_per_q);
            last_tick = ev.tick;
            let at_us = now_us.round() as u64;
            match ev.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    let msg = encode(ch, message);
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            info.notes += 1;
                            info.notes_per_channel[ch as usize] += 1;
                            sounding
                                .entry((ch, key.as_int()))
                                .or_default()
                                .push(ev.tick);
                            if !seen_channels[ch as usize] {
                                seen_channels[ch as usize] = true;
                                info.channels.push(ch);
                            }
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            if let Some(starts) = sounding.get_mut(&(ch, key.as_int()))
                                && !starts.is_empty()
                            {
                                voices.note(ch, starts.remove(0), ev.tick);
                            }
                        }
                        MidiMessage::Controller { controller, value }
                            if controller == 0 || controller == 32 =>
                        {
                            if controller == 0 {
                                bank[ch as usize].0 = value.as_int();
                            } else {
                                bank[ch as usize].1 = value.as_int();
                            }
                        }
                        MidiMessage::ProgramChange { program } => {
                            voices.choose(ch, ev.tick, (program.as_int(), bank[ch as usize]));
                        }
                        _ => {}
                    }
                    messages.push(TimedMessage { at_us, msg });
                }
                TrackEventKind::SysEx(data) => {
                    let mut msg = Vec::with_capacity(data.len() + 2);
                    msg.push(0xF0);
                    msg.extend_from_slice(data);
                    if msg.last() != Some(&0xF7) {
                        msg.push(0xF7);
                    }
                    info.sysex += 1;
                    messages.push(TimedMessage { at_us, msg });
                }
                TrackEventKind::Meta(MetaMessage::Tempo(t)) => {
                    us_per_q = t.as_int().max(1) as f64;
                    if let Some(ppq) = ppq {
                        let point = (now_us, ev.tick as f64 / ppq, us_per_q);
                        match beats.points.last_mut() {
                            Some(last) if last.0 == now_us => *last = point,
                            _ => beats.points.push(point),
                        }
                    }
                    let bpm = 60_000_000.0 / us_per_q;
                    if info.first_tempo_bpm.is_none() {
                        info.first_tempo_bpm = Some(bpm);
                    } else {
                        info.tempo_changes += 1;
                    }
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, _, _))
                    if info.time_signature.is_none() =>
                {
                    info.time_signature = Some((n, 1u8.checked_shl(d as u32).unwrap_or(4)));
                }
                _ => {}
            }
        }
        info.channels.sort_unstable();
        for ((ch, _), starts) in sounding {
            for start in starts {
                voices.note(ch, start, last_tick);
            }
        }
        for ch in 0..16u8 {
            if let Some((program, bank)) = voices.main(ch) {
                info.programs.push((ch, program));
                info.banks[ch as usize] = bank;
            }
        }
        info.expression = crate::perform::analyze(&smf);
        info.effects = crate::effects::describe_file(bytes);
        let duration_us = now_us.round() as u64;
        let title = info
            .tracks
            .first()
            .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("untitled"))
            .cloned()
            .unwrap_or_else(|| fallback_title.to_string());
        if messages.is_empty() {
            bail!("the file contains no MIDI messages");
        }
        Ok(Song {
            title,
            path: None,
            messages,
            duration_us,
            info,
            beats,
        })
    }
}

impl SongInfo {
    /// Human-readable summary lines.
    pub fn describe(&self, duration_us: u64) -> Vec<String> {
        let mut out = vec![format!(
            "Format {}, {} track(s), {} notes, length {}",
            self.format,
            self.tracks.len(),
            self.notes,
            format_time(duration_us)
        )];
        match self.first_tempo_bpm {
            Some(bpm) if self.tempo_changes > 0 => out.push(format!(
                "Tempo {bpm:.1} BPM, then {} change(s)",
                self.tempo_changes
            )),
            Some(bpm) => out.push(format!("Tempo {bpm:.1} BPM")),
            None => out.push("Tempo 120 BPM (default; none set)".into()),
        }
        if let Some((n, d)) = self.time_signature {
            out.push(format!("Time signature {n}/{d}"));
        }
        for &ch in &self.channels {
            let program = self
                .programs
                .iter()
                .find(|(c, _)| *c == ch)
                .map(|(_, p)| *p);
            let instrument = match program {
                _ if ch == gm::DRUM_CHANNEL => "Drums".to_string(),
                Some(p) if self.banks[ch as usize] != (0, 0) => {
                    let (msb, lsb) = self.banks[ch as usize];
                    format!(
                        "bank voice {msb}/{lsb}/{} (the device's own sound; on others: {})",
                        p + 1,
                        gm::name(p)
                    )
                }
                Some(p) => format!("{} ({})", gm::name(p), p + 1),
                None => "no instrument set (usually piano)".to_string(),
            };
            out.push(format!(
                "Channel {:>2}: {instrument}, {} notes",
                ch + 1,
                self.notes_per_channel[ch as usize]
            ));
        }
        let names: Vec<&String> = self.tracks.iter().filter(|t| !t.is_empty()).collect();
        if !names.is_empty() {
            out.push(format!(
                "Track names: {}",
                names
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if self.sysex > 0 {
            out.push(format!("{} SysEx message(s)", self.sysex));
        }
        out.extend(self.effects.iter().cloned());
        for l in &self.substitutions {
            out.push(format!("Your voice (config): {l}"));
        }
        if self.performance.is_empty() {
            out.push(self.expression.describe());
        } else {
            out.push("Changes made:".into());
            out.extend(self.performance.iter().map(|l| format!("  {l}")));
        }
        if self.makeup_db >= 0.5 {
            out.push(format!(
                "The built-in synth plays it {:.1} dB louder, so the gentler playing keeps the song's loudness (not on a keyboard)",
                self.makeup_db
            ));
        }
        out
    }
}

pub fn format_time(us: u64) -> String {
    let s = us / 1_000_000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn encode(ch: u8, m: MidiMessage) -> Vec<u8> {
    match m {
        MidiMessage::NoteOff { key, vel } => vec![0x80 | ch, key.as_int(), vel.as_int()],
        MidiMessage::NoteOn { key, vel } => vec![0x90 | ch, key.as_int(), vel.as_int()],
        MidiMessage::Aftertouch { key, vel } => vec![0xA0 | ch, key.as_int(), vel.as_int()],
        MidiMessage::Controller { controller, value } => {
            vec![0xB0 | ch, controller.as_int(), value.as_int()]
        }
        MidiMessage::ProgramChange { program } => vec![0xC0 | ch, program.as_int()],
        MidiMessage::ChannelAftertouch { vel } => vec![0xD0 | ch, vel.as_int()],
        MidiMessage::PitchBend { bend } => {
            let v = bend.0.as_int();
            vec![0xE0 | ch, (v & 0x7F) as u8, (v >> 7) as u8]
        }
    }
}

/// RIFF MIDI (`.rmi`) files wrap a normal MIDI file in a `data` chunk.
fn unwrap_riff(bytes: &[u8]) -> &[u8] {
    if bytes.len() > 20
        && &bytes[0..4] == b"RIFF"
        && &bytes[8..12] == b"RMID"
        && let Some(pos) = bytes.windows(4).position(|w| w == b"MThd")
    {
        return &bytes[pos..];
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    #[test]
    fn a_new_title_is_written_into_the_file() {
        let d = std::env::temp_dir().join(format!("mpp-title-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // A MIDI file with no name gets one; one with a name has it replaced.
        let mut t = crate::smf_writer::Track::default();
        t.push(0, crate::smf_writer::EventKind::Channel(vec![0x90, 60, 90]));
        t.push(
            480,
            crate::smf_writer::EventKind::Channel(vec![0x80, 60, 0]),
        );
        let p = d.join("song.mid");
        std::fs::write(&p, crate::smf_writer::write(&[t], 480)).unwrap();
        let before = Song::from_smf_bytes(&std::fs::read(&p).unwrap(), "song").unwrap();
        assert_eq!(before.title, "song");
        set_title(&p, " First ").unwrap();
        set_title(&p, "Second & more").unwrap();
        let after = Song::from_smf_bytes(&std::fs::read(&p).unwrap(), "song").unwrap();
        assert_eq!(after.title, "Second & more");
        assert_eq!(after.messages.len(), before.messages.len());
        assert_eq!(after.duration_us, before.duration_us);
        assert!(set_title(&p, "  ").is_err());

        // MusicXML: the work title, or a new one first in the score.
        let x = r#"<score-partwise version="4.0"><work><work-title>Old</work-title></work><part-list/></score-partwise>"#;
        assert_eq!(
            set_musicxml_title(x, "A < B").unwrap(),
            x.replace("Old", "A &lt; B")
        );
        let none = r#"<score-partwise version="4.0"><part-list/></score-partwise>"#;
        assert_eq!(
            set_musicxml_title(none, "New").unwrap(),
            r#"<score-partwise version="4.0"><work><work-title>New</work-title></work><part-list/></score-partwise>"#
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tempo_changes_are_applied() {
        // 120 BPM for one beat, then 60 BPM for one beat.
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(120.0));
        t0.push(480, EventKind::tempo_bpm(60.0));
        let mut t1 = Track::default();
        t1.push(0, EventKind::track_name("Melody"));
        t1.push(0, EventKind::Channel(vec![0xC0, 40]));
        t1.push(0, EventKind::Channel(vec![0x90, 60, 100]));
        t1.push(480, EventKind::Channel(vec![0x80, 60, 0]));
        t1.push(480, EventKind::Channel(vec![0x90, 62, 100]));
        t1.push(960, EventKind::Channel(vec![0x80, 62, 0]));
        sort_track(&mut t0, true);
        sort_track(&mut t1, true);
        let song = Song::from_smf_bytes(&write(&[t0, t1], 480), "x").unwrap();
        let at: Vec<u64> = song.messages.iter().map(|m| m.at_us).collect();
        assert_eq!(at, vec![0, 0, 500_000, 500_000, 1_500_000]);
        assert_eq!(song.duration_us, 1_500_000);
        assert_eq!(song.info.notes, 2);
        assert_eq!(song.info.programs, vec![(0, 40)]);
        assert_eq!(song.info.first_tempo_bpm, Some(120.0));
        assert_eq!(song.info.tempo_changes, 1);
        assert_eq!(song.title, "x"); // first track has no name
    }

    #[test]
    fn effects_reverb_replaces_the_performance_reverb() {
        // `--live --effects reverb=0`: no hall reverb plays, and the summary doesn't claim one.
        let mut t = Track::default();
        for ch in [0u8, 1] {
            t.push(
                0,
                EventKind::Channel(vec![0xC0 | ch, if ch == 0 { 40 } else { 42 }]),
            );
            for i in 0..8u64 {
                t.push(
                    i * 480,
                    EventKind::Channel(vec![0x90 | ch, 60 - 12 * ch, 90]),
                );
                t.push(
                    i * 480 + 400,
                    EventKind::Channel(vec![0x80 | ch, 60 - 12 * ch, 0]),
                );
            }
        }
        sort_track(&mut t, true);
        let bytes = write(&[t], 480);
        let mut options = LoadOptions {
            perform: Some(crate::perform::PerformOptions {
                style: crate::perform::Style::Live,
                ..Default::default()
            }),
            ..Default::default()
        };
        let (_, before) = transform(&bytes, &options).unwrap();
        assert!(
            before.iter().any(|n| n.contains("hall reverb")),
            "{before:?}"
        );
        options.effects = crate::effects::Effects::parse("reverb=0").unwrap();
        let (out, notes) = transform(&bytes, &options).unwrap();
        assert!(
            !notes.iter().any(|n| n.contains("hall reverb")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n
                    .starts_with("Room: parts seated across the stereo field (left to right: ")),
            "{notes:?}"
        );
        let smf = midly::Smf::parse(&out).unwrap();
        for e in smf.tracks.iter().flatten() {
            if let midly::TrackEventKind::Midi {
                message: midly::MidiMessage::Controller { controller, value },
                ..
            } = e.kind
                && controller == 91
            {
                assert_eq!(value, 0);
            }
        }
    }

    #[test]
    fn effects_replace_earlier_descriptions() {
        let start = vec![
            "Effects: chorus, phaser switched off (acoustic instruments don't have them)".to_string(),
            "Room: hall reverb (reverb 64 on channels 1–3; 40 on channel 10), parts seated across the stereo field (left to right: Violin (channel 1) 14% left (pan 55))".to_string(),
            "Relax: softer (loudness 32–76), about 15% slower with a gently wandering tempo, longer notes, warmer tone (brightness 58), reverb 85".to_string(),
        ];
        let run = |spec: &str| {
            let mut n = start.clone();
            overridden(&mut n, &crate::effects::Effects::parse(spec).unwrap());
            n
        };
        assert_eq!(
            run("reverb=0,chorus=40,brightness=70"),
            vec![
                "Effects: phaser switched off (acoustic instruments don't have them)",
                "Room: parts seated across the stereo field (left to right: Violin (channel 1) 14% left (pan 55))",
                "Relax: softer (loudness 32–76), about 15% slower with a gently wandering tempo, longer notes",
            ]
        );
        assert_eq!(run("tremolo=0"), start);
        assert_eq!(run("chorus=1,phaser=1").len(), 2);
    }

    #[test]
    fn solo_lines_get_the_solo_voice_without_added_vibrato() {
        // A flute melody over held string notes, played --live with a [solo] flute voice.
        let mut flute = Track::default();
        flute.push(0, EventKind::Channel(vec![0xC3, 73]));
        let mut strings = Track::default();
        strings.push(0, EventKind::Channel(vec![0xC0, 48]));
        for bar in 0..8u64 {
            let b = bar * 1920;
            for (s, l, k) in [(0, 480, 72u8), (480, 480, 74), (960, 960, 76)] {
                flute.push(b + s, EventKind::Channel(vec![0x93, k, 90]));
                flute.push(b + s + l, EventKind::Channel(vec![0x83, k, 0]));
            }
            // A held bass note per bar (strings only get vibrato on single notes).
            strings.push(b, EventKind::Channel(vec![0x90, 48, 80]));
            strings.push(b + 1920, EventKind::Channel(vec![0x80, 48, 0]));
        }
        sort_track(&mut flute, true);
        sort_track(&mut strings, true);
        let path = std::env::temp_dir().join(format!("mpp-solo-{}.mid", std::process::id()));
        std::fs::write(&path, write(&[flute, strings], 480)).unwrap();
        let options = LoadOptions {
            perform: Some(crate::perform::PerformOptions {
                style: crate::perform::Style::Live,
                ..Default::default()
            }),
            keyboard: crate::config::parse("[solo]\n74 = \"0/114/74\"\n").unwrap(),
            ..Default::default()
        };
        let song = Song::load(&path, &options).unwrap();
        std::fs::remove_file(&path).ok();
        let on = |ch: u8, cc: u8| -> Vec<u8> {
            song.messages
                .iter()
                .filter(|m| m.msg.len() == 3 && m.msg[0] == 0xB0 | ch && m.msg[1] == cc)
                .map(|m| m.msg[2])
                .collect()
        };
        assert!(on(3, 32).contains(&114), "the solo voice's bank");
        assert!(
            song.info
                .substitutions
                .iter()
                .any(|l| l.starts_with("slurs on channel 4:")),
            "{:?}",
            song.info.substitutions
        );
        assert!(
            on(3, 1).iter().all(|&v| v == 0),
            "no vibrato added on the solo line"
        );
        assert!(
            on(0, 1).iter().any(|&v| v > 0),
            "the strings still get vibrato"
        );
        assert!(
            song.info
                .substitutions
                .iter()
                .any(|l| l.contains("a solo line")),
            "{:?}",
            song.info.substitutions
        );
        assert!(
            song.info
                .performance
                .iter()
                .any(|l| l.contains("none added on channel 4")),
            "{:?}",
            song.info.performance
        );
    }

    #[test]
    fn load_applies_channel_changes() {
        // What `mpp play -c 1,2 -i violin` relies on.
        let mut t = Track::default();
        for ch in [0u8, 1, 2] {
            t.push(0, EventKind::Channel(vec![0xC0 | ch, 30]));
            t.push(0, EventKind::Channel(vec![0x90 | ch, 60, 100]));
            t.push(480, EventKind::Channel(vec![0x80 | ch, 60, 0]));
        }
        sort_track(&mut t, true);
        let path = std::env::temp_dir().join(format!("mpp-load-{}.mid", std::process::id()));
        std::fs::write(&path, write(&[t], 480)).unwrap();
        let options = LoadOptions {
            channels: crate::channels::ChannelMap::from_args(Some("1,2"), Some("violin")).unwrap(),
            ..Default::default()
        };
        let song = Song::load(&path, &options).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(song.info.channels, vec![0, 1]);
        assert_eq!(song.info.programs, vec![(0, 40), (1, 40)]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Song::from_smf_bytes(b"not midi at all", "x").is_err());
    }
}
