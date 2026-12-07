// SPDX-License-Identifier: GPL-3.0-or-later
//! Converts MusicXML (`.musicxml`, `.xml`, compressed `.mxl`) to a Standard MIDI File.
//!
//! Handles what sheet music needs to sound right: parts and instruments, chords, voices
//! (`backup`/`forward`), ties, tuplets, pickup bars, repeats and 1st/2nd endings, transposing
//! instruments, tempo marks and dynamics. Several files (for example one per scanned page) can be
//! joined into one piece, part by part.

use anyhow::{Context, Result, anyhow, bail};
use roxmltree::{Document, Node};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::PPQ;
use crate::gm;
use crate::smf_writer::{EventKind, Track, sort_track, write};

#[derive(Debug, Clone, Default)]
pub struct ConvertOptions {
    /// Instrument (0-based GM program) for every pitched part, overriding the score.
    pub program: Option<u8>,
    /// Tempo to use instead of the score's tempo marks.
    pub tempo_bpm: Option<f64>,
    /// Tempo when the score has none (default 100).
    pub default_tempo_bpm: Option<f64>,
    /// Shift every pitched note by this many semitones.
    pub transpose: i8,
    /// Ignore repeat signs and play each bar once.
    pub no_repeats: bool,
    /// Title for the file, overriding the score's.
    pub title: Option<String>,
}

/// The converted file and a description of it.
#[derive(Debug, Clone)]
pub struct Converted {
    pub smf: Vec<u8>,
    pub title: String,
    pub summary: Vec<String>,
    pub notes: usize,
}

pub fn is_musicxml_path(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "musicxml" | "mxl" => true,
        // .xml is also used for other things; check it's a score.
        "xml" => std::fs::File::open(path)
            .and_then(|mut f| {
                let mut buf = vec![0u8; 4096];
                let n = f.read(&mut buf)?;
                let head = decode_text(&buf[..n]);
                Ok(head.contains("<score-partwise")
                    || head.contains("<score-timewise")
                    || head.contains("MusicXML"))
            })
            .unwrap_or(false),
        _ => false,
    }
}

/// Reads the MusicXML text from a file, unpacking `.mxl`.
pub fn read_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.starts_with(b"PK") {
        return read_mxl(&bytes).with_context(|| format!("unpacking {}", path.display()));
    }
    Ok(decode_text(&bytes))
}

fn read_mxl(bytes: &[u8]) -> Result<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut root = None;
    if let Ok(mut c) = zip.by_name("META-INF/container.xml") {
        let mut s = String::new();
        c.read_to_string(&mut s)?;
        if let Ok(doc) = Document::parse(&s) {
            root = doc
                .descendants()
                .find(|n| n.has_tag_name("rootfile"))
                .and_then(|n| n.attribute("full-path"))
                .map(str::to_string);
        }
    }
    let name = match root {
        Some(r) => r,
        None => (0..zip.len())
            .filter_map(|i| {
                zip.by_index(i)
                    .ok()
                    .and_then(|f| f.name().ok().map(|n| n.to_string()))
            })
            .find(|n| {
                !n.starts_with("META-INF") && (n.ends_with(".xml") || n.ends_with(".musicxml"))
            })
            .ok_or_else(|| anyhow!("no score inside the .mxl file"))?,
    };
    let mut f = zip.by_name(&name)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    Ok(decode_text(&buf))
}

/// Decodes UTF-8 or UTF-16 (with a byte-order mark) text.
fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |be: bool| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if be {
                    u16::from_be_bytes([c[0], c[1]])
                } else {
                    u16::from_le_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => utf16(false),
        [0xFE, 0xFF, ..] => utf16(true),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

// ---------------------------------------------------------------------------------------------
// Parsed model. Times are in ticks (PPQ per quarter note) relative to the start of the measure.

#[derive(Debug, Clone, Default)]
struct Score {
    title: Option<String>,
    composer: Option<String>,
    parts: Vec<Part>,
}

#[derive(Debug, Clone, Default)]
struct Part {
    name: String,
    program: Option<u8>,
    volume: Option<u8>,
    pan: Option<u8>,
    percussion: bool,
    measures: Vec<Measure>,
}

#[derive(Debug, Clone, Default)]
struct Measure {
    length: u64,
    notes: Vec<Note>,
    tempos: Vec<(u64, f64)>,
    time: Option<(u8, u8)>,
    key: Option<(i8, bool)>,
    repeat_forward: bool,
    repeat_backward: Option<u32>,
    /// Ending numbers when this measure starts a 1st/2nd ending.
    ending_start: Option<Vec<u32>>,
    ending_stop: bool,
}

#[derive(Debug, Clone)]
struct Note {
    start: u64,
    duration: u64,
    key: u8,
    velocity: u8,
    tie_start: bool,
    tie_stop: bool,
}

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(name))
}

fn child_text<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(n, name).and_then(|c| c.text()).map(str::trim)
}

fn parse_num<T: std::str::FromStr>(s: Option<&str>) -> Option<T> {
    s.and_then(|s| s.trim().parse().ok())
}

fn dynamic_velocity(name: &str) -> Option<u8> {
    Some(match name {
        "pppppp" | "ppppp" | "pppp" => 16,
        "ppp" => 24,
        "pp" => 36,
        "p" => 49,
        "mp" => 64,
        "mf" => 80,
        "f" => 96,
        "ff" => 112,
        "fff" | "ffff" | "fffff" | "ffffff" => 124,
        "sf" | "sfz" | "fz" | "sffz" | "rf" | "rfz" | "fp" | "sfp" => return None,
        _ => return None,
    })
}

const DEFAULT_VELOCITY: u8 = 80;

fn parse_score(text: &str) -> Result<Score> {
    let opts = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let doc =
        Document::parse_with_options(text, opts).map_err(|e| anyhow!("not valid XML: {e}"))?;
    let root = doc.root_element();
    if root.has_tag_name("score-timewise") {
        bail!("timewise MusicXML isn't supported yet; export the score as partwise MusicXML");
    }
    if !root.has_tag_name("score-partwise") {
        bail!(
            "not a MusicXML score (root element is <{}>)",
            root.tag_name().name()
        );
    }

    let mut score = Score {
        title: None,
        composer: None,
        parts: Vec::new(),
    };
    score.title = child(root, "work")
        .and_then(|w| child_text(w, "work-title"))
        .or_else(|| child_text(root, "movement-title"))
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    score.composer = child(root, "identification")
        .and_then(|i| {
            i.children()
                .find(|c| c.has_tag_name("creator") && c.attribute("type") == Some("composer"))
        })
        .and_then(|c| c.text())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    // Instruments from the part list.
    struct PartInfo {
        name: String,
        program: Option<u8>,
        channel: Option<u8>,
        volume: Option<u8>,
        pan: Option<u8>,
        unpitched: BTreeMap<String, u8>,
    }
    let mut infos: BTreeMap<String, PartInfo> = BTreeMap::new();
    if let Some(list) = child(root, "part-list") {
        for sp in list.children().filter(|c| c.has_tag_name("score-part")) {
            let id = sp.attribute("id").unwrap_or("").to_string();
            let mut info = PartInfo {
                name: child_text(sp, "part-name").unwrap_or("").to_string(),
                program: None,
                channel: None,
                volume: None,
                pan: None,
                unpitched: BTreeMap::new(),
            };
            for mi in sp.children().filter(|c| c.has_tag_name("midi-instrument")) {
                let inst_id = mi.attribute("id").unwrap_or("").to_string();
                if info.program.is_none() {
                    info.program = parse_num::<u8>(child_text(mi, "midi-program"))
                        .map(|p| p.saturating_sub(1).min(127));
                }
                if info.channel.is_none() {
                    info.channel = parse_num::<u8>(child_text(mi, "midi-channel"))
                        .map(|c| c.saturating_sub(1));
                }
                if info.volume.is_none() {
                    info.volume = parse_num::<f64>(child_text(mi, "volume"))
                        .map(|v| (v.clamp(0.0, 100.0) * 1.27).round() as u8);
                }
                if info.pan.is_none() {
                    info.pan = parse_num::<f64>(child_text(mi, "pan"))
                        .map(|p| ((p.clamp(-90.0, 90.0) + 90.0) / 180.0 * 127.0).round() as u8);
                }
                if let Some(u) = parse_num::<u8>(child_text(mi, "midi-unpitched")) {
                    info.unpitched.insert(inst_id, u.saturating_sub(1));
                }
            }
            infos.insert(id, info);
        }
    }

    for part_node in root.children().filter(|c| c.has_tag_name("part")) {
        let id = part_node.attribute("id").unwrap_or("");
        let info = infos.remove(id);
        let mut part = Part::default();
        let mut unpitched_map = BTreeMap::new();
        if let Some(info) = info {
            part.name = info.name;
            part.program = info.program;
            part.volume = info.volume;
            part.pan = info.pan;
            part.percussion = info.channel == Some(gm::DRUM_CHANNEL);
            unpitched_map = info.unpitched;
        }

        let mut divisions = 1.0f64;
        let mut transpose = 0i32;
        let mut velocity = DEFAULT_VELOCITY;
        for m in part_node.children().filter(|c| c.has_tag_name("measure")) {
            let mut measure = Measure::default();
            let mut pos = 0i64; // in divisions
            let mut max_pos = 0i64;
            let mut last_start = 0i64;
            let to_ticks =
                |d: i64, div: f64| -> u64 { ((d.max(0) as f64) * PPQ as f64 / div).round() as u64 };
            for el in m.children().filter(|c| c.is_element()) {
                match el.tag_name().name() {
                    "attributes" => {
                        if let Some(d) =
                            parse_num::<f64>(child_text(el, "divisions")).filter(|d| *d > 0.0)
                        {
                            divisions = d;
                        }
                        if let Some(t) = child(el, "time") {
                            let beats: u8 = child_text(t, "beats")
                                .map(|b| {
                                    b.split('+')
                                        .filter_map(|x| x.trim().parse::<u8>().ok())
                                        .sum()
                                })
                                .unwrap_or(4);
                            let beat_type =
                                parse_num::<u8>(child_text(t, "beat-type")).unwrap_or(4);
                            if beats > 0 && beat_type.is_power_of_two() {
                                measure.time = Some((beats, beat_type));
                            }
                        }
                        if let Some(k) = child(el, "key")
                            && let Some(f) = parse_num::<i8>(child_text(k, "fifths"))
                        {
                            measure.key =
                                Some((f.clamp(-7, 7), child_text(k, "mode") == Some("minor")));
                        }
                        if let Some(t) = child(el, "transpose") {
                            transpose = parse_num::<i32>(child_text(t, "chromatic")).unwrap_or(0)
                                + 12 * parse_num::<i32>(child_text(t, "octave-change"))
                                    .unwrap_or(0);
                        }
                    }
                    "backup" => pos -= parse_num::<i64>(child_text(el, "duration")).unwrap_or(0),
                    "forward" => {
                        pos += parse_num::<i64>(child_text(el, "duration")).unwrap_or(0);
                        max_pos = max_pos.max(pos);
                    }
                    "direction" => {
                        for d in el.descendants() {
                            if d.has_tag_name("dynamics")
                                && let Some(v) = d
                                    .children()
                                    .filter(|c| c.is_element())
                                    .find_map(|c| dynamic_velocity(c.tag_name().name()))
                            {
                                velocity = v;
                            }
                            if d.has_tag_name("metronome")
                                && !el.descendants().any(|s| {
                                    s.has_tag_name("sound") && s.attribute("tempo").is_some()
                                })
                                && let Some(bpm) = metronome_bpm(d)
                            {
                                measure.tempos.push((to_ticks(pos, divisions), bpm));
                            }
                        }
                        if let Some(s) = el.descendants().find(|d| d.has_tag_name("sound")) {
                            apply_sound(s, to_ticks(pos, divisions), &mut measure, &mut velocity);
                        }
                    }
                    "sound" => {
                        apply_sound(el, to_ticks(pos, divisions), &mut measure, &mut velocity)
                    }
                    "barline" => {
                        if let Some(r) = child(el, "repeat") {
                            match r.attribute("direction") {
                                Some("forward") => measure.repeat_forward = true,
                                Some("backward") => {
                                    measure.repeat_backward = Some(
                                        parse_num::<u32>(r.attribute("times"))
                                            .unwrap_or(2)
                                            .clamp(1, 16),
                                    );
                                }
                                _ => {}
                            }
                        }
                        if let Some(e) = child(el, "ending") {
                            match e.attribute("type") {
                                Some("start") => {
                                    let nums: Vec<u32> = e
                                        .attribute("number")
                                        .unwrap_or("1")
                                        .split([',', ' '])
                                        .filter_map(|x| x.trim().parse().ok())
                                        .collect();
                                    measure.ending_start =
                                        Some(if nums.is_empty() { vec![1] } else { nums });
                                }
                                Some("stop") | Some("discontinue") => measure.ending_stop = true,
                                _ => {}
                            }
                        }
                    }
                    "note" => {
                        let duration = parse_num::<i64>(child_text(el, "duration")).unwrap_or(0);
                        let is_chord = child(el, "chord").is_some();
                        if child(el, "grace").is_some() || child(el, "cue").is_some() {
                            continue; // grace notes take no time; cue notes aren't played
                        }
                        let start = if is_chord { last_start } else { pos };
                        if !is_chord {
                            last_start = pos;
                            pos += duration;
                            max_pos = max_pos.max(pos);
                        }
                        if child(el, "rest").is_some() {
                            continue;
                        }
                        let key = if let Some(p) = child(el, "pitch") {
                            let step = match child_text(p, "step").unwrap_or("C") {
                                "C" => 0,
                                "D" => 2,
                                "E" => 4,
                                "F" => 5,
                                "G" => 7,
                                "A" => 9,
                                "B" => 11,
                                _ => 0,
                            };
                            let alter = parse_num::<f64>(child_text(p, "alter"))
                                .unwrap_or(0.0)
                                .round() as i32;
                            let octave = parse_num::<i32>(child_text(p, "octave")).unwrap_or(4);
                            (octave + 1) * 12 + step + alter + transpose
                        } else if let Some(u) = child(el, "unpitched") {
                            part.percussion = true;
                            let mapped = child(el, "instrument")
                                .and_then(|i| i.attribute("id"))
                                .and_then(|id| unpitched_map.get(id));
                            match mapped {
                                Some(k) => *k as i32,
                                None => {
                                    let step = match child_text(u, "display-step").unwrap_or("C") {
                                        "C" => 0,
                                        "D" => 2,
                                        "E" => 4,
                                        "F" => 5,
                                        "G" => 7,
                                        "A" => 9,
                                        "B" => 11,
                                        _ => 0,
                                    };
                                    (parse_num::<i32>(child_text(u, "display-octave")).unwrap_or(4)
                                        + 1)
                                        * 12
                                        + step
                                }
                            }
                        } else {
                            continue;
                        };
                        let ties: Vec<&str> = el
                            .children()
                            .filter(|c| c.has_tag_name("tie"))
                            .chain(el.descendants().filter(|c| c.has_tag_name("tied")))
                            .filter_map(|t| t.attribute("type"))
                            .collect();
                        let note_velocity = parse_num::<f64>(el.attribute("dynamics"))
                            .map(|d| (d * 0.9).round().clamp(1.0, 127.0) as u8)
                            .unwrap_or(velocity);
                        measure.notes.push(Note {
                            start: to_ticks(start, divisions),
                            duration: to_ticks(start + duration, divisions)
                                - to_ticks(start, divisions),
                            key: key.clamp(0, 127) as u8,
                            velocity: note_velocity,
                            tie_start: ties.contains(&"start") || ties.contains(&"continue"),
                            tie_stop: ties.contains(&"stop") || ties.contains(&"continue"),
                        });
                    }
                    _ => {}
                }
            }
            measure.length = to_ticks(max_pos, divisions);
            part.measures.push(measure);
        }
        score.parts.push(part);
    }
    if score.parts.is_empty() {
        bail!("the score has no parts");
    }
    Ok(score)
}

fn apply_sound(s: Node, at: u64, measure: &mut Measure, velocity: &mut u8) {
    if let Some(t) = parse_num::<f64>(s.attribute("tempo")).filter(|t| *t > 0.0) {
        measure.tempos.push((at, t));
    }
    if let Some(d) = parse_num::<f64>(s.attribute("dynamics")) {
        *velocity = (d * 0.9).round().clamp(1.0, 127.0) as u8;
    }
}

fn metronome_bpm(m: Node) -> Option<f64> {
    let per_minute: f64 = child_text(m, "per-minute")?
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .find(|s| !s.is_empty())?
        .parse()
        .ok()?;
    let unit = child_text(m, "beat-unit").unwrap_or("quarter");
    let mut quarters = match unit {
        "whole" => 4.0,
        "half" => 2.0,
        "quarter" => 1.0,
        "eighth" => 0.5,
        "16th" => 0.25,
        _ => 1.0,
    };
    if child(m, "beat-unit-dot").is_some() {
        quarters *= 1.5;
    }
    Some(per_minute * quarters)
}

/// Order in which measures are played, expanding repeats and 1st/2nd endings.
fn playback_order(measures: &[Measure], no_repeats: bool) -> Vec<usize> {
    let n = measures.len();
    if no_repeats {
        return (0..n).collect();
    }
    // Which ending numbers each measure belongs to.
    let mut ending: Vec<Option<Vec<u32>>> = vec![None; n];
    let mut current: Option<Vec<u32>> = None;
    for (i, m) in measures.iter().enumerate() {
        if let Some(nums) = &m.ending_start {
            current = Some(nums.clone());
        }
        ending[i] = current.clone();
        if m.ending_stop {
            current = None;
        }
    }
    let mut order = Vec::new();
    let mut jumps: BTreeMap<usize, u32> = BTreeMap::new();
    let (mut i, mut section_start, mut pass) = (0usize, 0usize, 1u32);
    let mut section_done = false;
    while i < n && order.len() < n * 20 {
        let m = &measures[i];
        if m.repeat_forward && i != section_start {
            section_start = i;
            pass = 1;
        }
        match &ending[i] {
            Some(nums) if !nums.contains(&pass) => {
                i += 1;
                continue;
            }
            Some(_) => {}
            None if section_done => {
                // Past the endings of a finished repeat.
                pass = 1;
                section_done = false;
            }
            None => {}
        }
        order.push(i);
        if let Some(times) = m.repeat_backward {
            let done = jumps.entry(i).or_insert(0);
            if *done + 1 < times {
                *done += 1;
                pass += 1;
                i = section_start;
                continue;
            }
            // Keep `pass` so the matching ending after the repeat plays.
            section_start = i + 1;
            section_done = true;
        }
        i += 1;
    }
    order
}

/// Converts MusicXML text to MIDI.
pub fn convert_str(text: &str, options: &ConvertOptions) -> Result<Converted> {
    convert_scores(vec![parse_score(text)?], options)
}

/// Converts one or more MusicXML files, joined in order (for example one file per page).
pub fn convert_files(paths: &[PathBuf], options: &ConvertOptions) -> Result<Converted> {
    let mut scores = Vec::new();
    for p in paths {
        let text = read_file(p)?;
        scores.push(parse_score(&text).with_context(|| format!("reading {}", p.display()))?);
    }
    let mut converted = convert_scores(scores, options)?;
    if (converted.title.is_empty() || converted.title == "Untitled")
        && let Some(stem) = paths
            .first()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
    {
        converted.title = stem.to_string();
    }
    Ok(converted)
}

fn convert_scores(scores: Vec<Score>, options: &ConvertOptions) -> Result<Converted> {
    // Join scores part by part (page 2's first part continues page 1's first part).
    let mut iter = scores.into_iter();
    let mut score = iter.next().ok_or_else(|| anyhow!("no score to convert"))?;
    for next in iter {
        for (i, part) in next.parts.into_iter().enumerate() {
            match score.parts.get_mut(i) {
                Some(p) => p.measures.extend(part.measures),
                None => score.parts.push(part),
            }
        }
    }

    // Measure lengths must agree across parts; take the longest at each index.
    let count = score
        .parts
        .iter()
        .map(|p| p.measures.len())
        .max()
        .unwrap_or(0);
    let mut lengths = vec![0u64; count];
    for p in &score.parts {
        for (i, m) in p.measures.iter().enumerate() {
            lengths[i] = lengths[i].max(m.length);
        }
    }
    let structure = &score.parts[0].measures;
    let order = playback_order(structure, options.no_repeats);
    let mut offsets = Vec::with_capacity(order.len());
    let mut t = 0u64;
    for &i in &order {
        offsets.push(t);
        t += lengths[i];
    }
    let end_tick = t;

    let title = options
        .title
        .clone()
        .or(score.title.clone())
        .unwrap_or_else(|| "Untitled".into());
    let mut conductor = Track::default();
    conductor.push(0, EventKind::track_name(&title));
    if let Some(c) = &score.composer {
        conductor.push(0, EventKind::text(0x02, c));
    }
    conductor.push(
        0,
        EventKind::text(0x01, "Converted from MusicXML by MIDI Player Piano"),
    );

    // Time and key signatures and tempo, from every part (later parts only fill gaps).
    let mut tempos: BTreeMap<u64, f64> = BTreeMap::new();
    let mut times: BTreeMap<u64, (u8, u8)> = BTreeMap::new();
    let mut keys: BTreeMap<u64, (i8, bool)> = BTreeMap::new();
    for part in &score.parts {
        for (k, &i) in order.iter().enumerate() {
            let Some(m) = part.measures.get(i) else {
                continue;
            };
            if let Some(ts) = m.time {
                times.entry(offsets[k]).or_insert(ts);
            }
            if let Some(ks) = m.key {
                keys.entry(offsets[k]).or_insert(ks);
            }
            for &(at, bpm) in &m.tempos {
                tempos.entry(offsets[k] + at).or_insert(bpm);
            }
        }
    }
    let default_tempo = options.default_tempo_bpm.unwrap_or(100.0);
    if let Some(bpm) = options.tempo_bpm {
        tempos.clear();
        tempos.insert(0, bpm);
    } else if !tempos.contains_key(&0) {
        let first = tempos.values().next().copied().unwrap_or(default_tempo);
        tempos.insert(0, first);
    }
    let had_tempo_mark = options.tempo_bpm.is_none()
        && score
            .parts
            .iter()
            .any(|p| p.measures.iter().any(|m| !m.tempos.is_empty()));
    let mut last_bpm = None;
    for (&at, &bpm) in &tempos {
        if last_bpm != Some(bpm) {
            conductor.push(at, EventKind::tempo_bpm(bpm));
            last_bpm = Some(bpm);
        }
    }
    let mut last_ts = None;
    for (&at, &(n, d)) in &times {
        if last_ts != Some((n, d)) {
            conductor.push(at, EventKind::time_signature(n, d));
            last_ts = Some((n, d));
        }
    }
    let mut last_key = None;
    for (&at, &k) in &keys {
        if last_key != Some(k) {
            conductor.push(at, EventKind::key_signature(k.0, k.1));
            last_key = Some(k);
        }
    }
    conductor.push(end_tick, EventKind::text(0x06, "End"));

    let mut tracks = vec![conductor];
    let mut summary = Vec::new();
    let mut total_notes = 0;
    let mut next_channel = 0u8;
    for (pi, part) in score.parts.iter().enumerate() {
        let channel = if part.percussion {
            gm::DRUM_CHANNEL
        } else {
            if next_channel == gm::DRUM_CHANNEL {
                next_channel += 1;
            }
            let c = next_channel.min(15);
            next_channel = next_channel.saturating_add(1);
            c
        };
        let program = if part.percussion {
            0
        } else {
            options.program.or(part.program).unwrap_or(0)
        };
        let shift = if part.percussion {
            0
        } else {
            options.transpose as i32
        };
        let name = if part.name.is_empty() {
            format!("Part {}", pi + 1)
        } else {
            part.name.clone()
        };
        let mut track = Track::default();
        track.push(0, EventKind::track_name(&name));
        if !part.percussion {
            track.push(0, EventKind::Channel(vec![0xB0 | channel, 0, 0]));
            track.push(0, EventKind::Channel(vec![0xB0 | channel, 32, 0]));
            track.push(0, EventKind::Channel(vec![0xC0 | channel, program]));
        }
        track.push(
            0,
            EventKind::Channel(vec![0xB0 | channel, 7, part.volume.unwrap_or(100)]),
        );
        track.push(
            0,
            EventKind::Channel(vec![0xB0 | channel, 10, part.pan.unwrap_or(64)]),
        );

        // Lay notes out in playback order, joining tied notes.
        struct Placed {
            start: u64,
            end: u64,
            key: u8,
            velocity: u8,
        }
        let mut placed: Vec<Placed> = Vec::new();
        let mut open_ties: BTreeMap<u8, usize> = BTreeMap::new();
        for (k, &i) in order.iter().enumerate() {
            let Some(m) = part.measures.get(i) else {
                continue;
            };
            for n in &m.notes {
                let key = (n.key as i32 + shift).clamp(0, 127) as u8;
                let start = offsets[k] + n.start;
                let end = start + n.duration.max(1);
                if n.tie_stop
                    && let Some(&idx) = open_ties.get(&key)
                    && placed[idx].end + 2 >= start
                {
                    placed[idx].end = placed[idx].end.max(end);
                    if !n.tie_start {
                        open_ties.remove(&key);
                    }
                    continue;
                }
                placed.push(Placed {
                    start,
                    end,
                    key,
                    velocity: n.velocity.max(1),
                });
                if n.tie_start {
                    open_ties.insert(key, placed.len() - 1);
                } else {
                    open_ties.remove(&key);
                }
            }
        }
        // Repeated notes of the same pitch: end the earlier one before the next starts.
        placed.sort_by_key(|p| (p.key, p.start));
        for w in 1..placed.len() {
            if placed[w].key == placed[w - 1].key && placed[w - 1].end > placed[w].start {
                placed[w - 1].end = placed[w].start.max(placed[w - 1].start + 1);
            }
        }
        for p in &placed {
            track.push(
                p.start,
                EventKind::Channel(vec![0x90 | channel, p.key, p.velocity]),
            );
            track.push(p.end, EventKind::Channel(vec![0x80 | channel, p.key, 0]));
        }
        total_notes += placed.len();
        let instrument = if part.percussion {
            "Drums".to_string()
        } else {
            format!("{} ({})", gm::name(program), program + 1)
        };
        summary.push(format!(
            "{name}: {instrument}, {} notes, channel {}",
            placed.len(),
            channel + 1
        ));
        tracks.push(track);
    }
    for t in &mut tracks {
        sort_track(t, true);
    }

    let bars = order.len();
    let repeats = if order.len() != count {
        format!(" ({count} written, with repeats)")
    } else {
        String::new()
    };
    summary.insert(0, format!("{bars} bars{repeats}, {total_notes} notes"));
    summary.insert(
        1,
        match (options.tempo_bpm, had_tempo_mark) {
            (Some(b), _) => format!("Tempo {b} BPM (chosen)"),
            (None, true) => format!(
                "Tempo {} BPM from the score{}",
                tempos[&0],
                if tempos.len() > 1 {
                    format!(", {} change(s)", tempos.len() - 1)
                } else {
                    String::new()
                }
            ),
            (None, false) => format!(
                "No tempo in the score; using {default_tempo} BPM (choose one with --tempo)"
            ),
        },
    );
    if let Some((n, d)) = times.values().next() {
        summary.insert(2, format!("Time signature {n}/{d}"));
    }
    if total_notes == 0 {
        bail!("the score has no notes");
    }
    Ok(Converted {
        smf: write(&tracks, PPQ),
        title,
        summary,
        notes: total_notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use midly::{MetaMessage, MidiMessage, Smf, TrackEventKind};

    fn wrap(parts: &str, part_list: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE score-partwise PUBLIC "-//Recordare//DTD MusicXML 4.0 Partwise//EN" "http://www.musicxml.org/dtds/partwise.dtd">
<score-partwise version="4.0"><work><work-title>Test Piece</work-title></work>
<part-list>{part_list}</part-list>{parts}</score-partwise>"#
        )
    }

    /// (tick, key, velocity, is_on) for each note event in track `t`, plus its program.
    fn notes(smf: &Smf, t: usize) -> (Vec<(u64, u8, bool)>, Option<u8>) {
        let mut tick = 0;
        let mut out = Vec::new();
        let mut program = None;
        for e in &smf.tracks[t] {
            tick += e.delta.as_int() as u64;
            if let TrackEventKind::Midi { message, .. } = e.kind {
                match message {
                    MidiMessage::NoteOn { key, vel } if vel > 0 => {
                        out.push((tick, key.as_int(), true))
                    }
                    MidiMessage::NoteOff { key, .. } => out.push((tick, key.as_int(), false)),
                    MidiMessage::ProgramChange { program: p } => program = Some(p.as_int()),
                    _ => {}
                }
            }
        }
        (out, program)
    }

    #[test]
    fn chords_ties_backup_tempo_and_instrument() {
        let xml = wrap(
            r#"<part id="P1">
  <measure number="1">
    <attributes><divisions>2</divisions><key><fifths>-1</fifths></key><time><beats>3</beats><beat-type>4</beat-type></time></attributes>
    <direction><direction-type><metronome><beat-unit>quarter</beat-unit><per-minute>90</per-minute></metronome></direction-type><sound tempo="90"/></direction>
    <direction><direction-type><dynamics><f/></dynamics></direction-type></direction>
    <note><pitch><step>C</step><octave>4</octave></pitch><duration>2</duration><voice>1</voice></note>
    <note><chord/><pitch><step>E</step><octave>4</octave></pitch><duration>2</duration></note>
    <note><pitch><step>B</step><alter>-1</alter><octave>4</octave></pitch><duration>4</duration><tie type="start"/></note>
    <backup><duration>6</duration></backup>
    <note><pitch><step>C</step><octave>3</octave></pitch><duration>6</duration><voice>2</voice></note>
  </measure>
  <measure number="2">
    <note><pitch><step>B</step><alter>-1</alter><octave>4</octave></pitch><duration>2</duration><tie type="stop"/></note>
    <note><rest/><duration>4</duration></note>
  </measure>
</part>"#,
            r#"<score-part id="P1"><part-name>Piano</part-name><midi-instrument id="P1-I1"><midi-channel>1</midi-channel><midi-program>1</midi-program></midi-instrument></score-part>"#,
        );
        let options = ConvertOptions {
            program: Some(40),
            ..Default::default()
        };
        let c = convert_str(&xml, &options).unwrap();
        assert_eq!(c.title, "Test Piece");
        assert_eq!(c.notes, 4);
        let smf = Smf::parse(&c.smf).unwrap();
        assert_eq!(smf.tracks.len(), 2);
        let (n, program) = notes(&smf, 1);
        assert_eq!(program, Some(40)); // violin chosen
        let ons: Vec<(u64, u8)> = n.iter().filter(|e| e.2).map(|e| (e.0, e.1)).collect();
        assert_eq!(ons, vec![(0, 48), (0, 60), (0, 64), (480, 70)]);
        // The tied B-flat lasts two beats in bar 1 plus one beat in bar 2.
        assert!(n.contains(&(480 + 1440, 70, false)));
        assert!(n.contains(&(1440, 48, false)));

        let mut tempo = None;
        let mut ts = None;
        let mut key = None;
        for e in &smf.tracks[0] {
            match e.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(t)) => tempo = Some(t.as_int()),
                TrackEventKind::Meta(MetaMessage::TimeSignature(a, b, ..)) => ts = Some((a, b)),
                TrackEventKind::Meta(MetaMessage::KeySignature(f, m)) => key = Some((f, m)),
                _ => {}
            }
        }
        assert_eq!(tempo, Some(666_667));
        assert_eq!(ts, Some((3, 2)));
        assert_eq!(key, Some((-1, false)));
        let velocities: Vec<u8> = smf.tracks[1]
            .iter()
            .filter_map(|e| match e.kind {
                TrackEventKind::Midi {
                    message: MidiMessage::NoteOn { vel, .. },
                    ..
                } if vel > 0 => Some(vel.as_int()),
                _ => None,
            })
            .collect();
        assert!(velocities.iter().all(|&v| v == 96)); // forte
    }

    #[test]
    fn repeats_endings_transposition_and_pickup() {
        // Pickup (1 beat), bar 1 |: bar 2 [1. bar 3 :|] [2. bar 4] — plays P,1,2,3,2,4.
        let m = |num: &str, step: &str, extra: &str, dur: u32| {
            format!(
                r#"<measure number="{num}">{extra}<note><pitch><step>{step}</step><octave>4</octave></pitch><duration>{dur}</duration></note></measure>"#
            )
        };
        let parts = format!(
            r#"<part id="P1">{}{}{}{}{}</part>"#,
            m(
                "0",
                "G",
                r#"<attributes><divisions>1</divisions><time><beats>4</beats><beat-type>4</beat-type></time><transpose><diatonic>-1</diatonic><chromatic>-2</chromatic></transpose></attributes>"#,
                1
            ),
            m("1", "C", "", 4),
            m(
                "2",
                "D",
                r#"<barline location="left"><repeat direction="forward"/></barline>"#,
                4
            ),
            m(
                "3",
                "E",
                r#"<barline location="left"><ending number="1" type="start"/></barline><barline location="right"><ending number="1" type="stop"/><repeat direction="backward"/></barline>"#,
                4
            ),
            m(
                "4",
                "F",
                r#"<barline location="left"><ending number="2" type="start"/></barline><barline location="right"><ending number="2" type="discontinue"/></barline>"#,
                4
            ),
        );
        let xml = wrap(
            &parts,
            r#"<score-part id="P1"><part-name>Clarinet in B♭</part-name></score-part>"#,
        );
        let c = convert_str(&xml, &ConvertOptions::default()).unwrap();
        let smf = Smf::parse(&c.smf).unwrap();
        let (n, program) = notes(&smf, 1);
        assert_eq!(program, Some(0));
        let ons: Vec<(u64, u8)> = n.iter().filter(|e| e.2).map(|e| (e.0, e.1)).collect();
        // Written G C D E D F, sounding a whole tone lower.
        assert_eq!(
            ons,
            vec![
                (0, 65),
                (480, 58),
                (2400, 60),
                (4320, 62),
                (6240, 60),
                (8160, 63)
            ]
        );
        assert!(c.summary[0].starts_with("6 bars (5 written, with repeats)"));
        assert!(c.summary.iter().any(|s| s.contains("No tempo")));

        let flat = convert_str(
            &xml,
            &ConvertOptions {
                no_repeats: true,
                tempo_bpm: Some(60.0),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(flat.notes, 5);
    }

    #[test]
    fn multiple_pages_join_and_mxl_unpacks() {
        let page = |step: &str| {
            wrap(
                &format!(
                    r#"<part id="P1"><measure number="1"><attributes><divisions>1</divisions></attributes><note><pitch><step>{step}</step><octave>5</octave></pitch><duration>4</duration></note></measure></part>"#
                ),
                r#"<score-part id="P1"><part-name>Flute</part-name></score-part>"#,
            )
        };
        let dir = std::env::temp_dir().join(format!("mpp-mxl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("page1.musicxml");
        std::fs::write(&p1, page("C")).unwrap();
        // Page 2 as a compressed .mxl.
        let p2 = dir.join("page2.mxl");
        {
            let f = std::fs::File::create(&p2).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            z.start_file("META-INF/container.xml", o).unwrap();
            std::io::Write::write_all(&mut z, br#"<container><rootfiles><rootfile full-path="score.xml"/></rootfiles></container>"#).unwrap();
            z.start_file("score.xml", o).unwrap();
            std::io::Write::write_all(&mut z, page("D").as_bytes()).unwrap();
            z.finish().unwrap();
        }
        assert!(is_musicxml_path(&p1) && is_musicxml_path(&p2));
        let c = convert_files(
            &[p1, p2],
            &ConvertOptions {
                program: Some(73),
                ..Default::default()
            },
        )
        .unwrap();
        let smf = Smf::parse(&c.smf).unwrap();
        let (n, program) = notes(&smf, 1);
        assert_eq!(program, Some(73));
        let ons: Vec<(u64, u8)> = n.iter().filter(|e| e.2).map(|e| (e.0, e.1)).collect();
        assert_eq!(ons, vec![(0, 72), (1920, 74)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn percussion_and_bad_input() {
        let xml = wrap(
            r#"<part id="P1"><measure number="1"><attributes><divisions>1</divisions></attributes>
<note><unpitched><display-step>C</display-step><display-octave>5</display-octave></unpitched><duration>1</duration><instrument id="P1-X1"/></note></measure></part>"#,
            r#"<score-part id="P1"><part-name>Drums</part-name><midi-instrument id="P1-X1"><midi-channel>10</midi-channel><midi-unpitched>39</midi-unpitched></midi-instrument></score-part>"#,
        );
        let c = convert_str(
            &xml,
            &ConvertOptions {
                program: Some(40),
                ..Default::default()
            },
        )
        .unwrap();
        let smf = Smf::parse(&c.smf).unwrap();
        let ch = smf.tracks[1].iter().find_map(|e| match e.kind {
            TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOn { key, .. },
            } => Some((channel.as_int(), key.as_int())),
            _ => None,
        });
        assert_eq!(ch, Some((9, 38)));
        assert!(convert_str("<html/>", &ConvertOptions::default()).is_err());
        assert!(convert_str("not xml", &ConvertOptions::default()).is_err());
    }
}
