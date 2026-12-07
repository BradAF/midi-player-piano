// SPDX-License-Identifier: GPL-3.0-or-later
//! Conversions the app offers, made from the same pieces as `mpp convert` and `mpp scan`:
//! sheet music (MusicXML, or a PDF or photos through a recognition engine) to MIDI, and a song
//! to sheet music with chosen channels and instruments.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::channels::{ChannelMap, Voice};
use crate::song::LoadOptions;
use crate::transcribe::TranscribeOptions;
use crate::{engrave, musicxml, omr, transcribe};

/// `p`, or "name 2.ext", "name 3.ext"… if it exists, so nothing is overwritten.
pub fn unused_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("Song");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("mid");
    (2..)
        .map(|i| p.with_file_name(format!("{stem} {i}.{ext}")))
        .find(|c| !c.exists())
        .unwrap()
}

/// Next to `first`: "<name> - <label>.<ext>" (or "<name>.<ext>"), never an existing file.
pub fn beside(first: &Path, label: Option<&str>, ext: &str) -> PathBuf {
    let stem = first
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Score");
    let name = match label {
        Some(l) => format!("{stem} - {l}.{ext}"),
        None => format!("{stem}.{ext}"),
    };
    unused_path(&first.with_file_name(name.replace(['/', '\\', ':'], "-")))
}

/// Whether a file is sheet music to recognise (a PDF or a picture).
pub fn is_scan_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| omr::SHEET_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// What came of turning sheet music into MIDI.
#[derive(Debug, Clone)]
pub struct ToMidi {
    pub midi: PathBuf,
    /// What the file holds, in a few lines.
    pub summary: Vec<String>,
    /// For recognised pages: the MusicXML recognised, kept so mistakes can be corrected.
    pub recognised: Vec<PathBuf>,
}

/// Sheet music to a MIDI file next to the first page: MusicXML pages are read directly; a
/// PDF or photos go through a recognition engine first (`progress` hears what's happening,
/// as it can take a minute or more a page). `instrument` puts every part on one instrument.
pub fn sheet_to_midi(
    pages: &[PathBuf],
    instrument: Option<Voice>,
    engine: Option<omr::Engine>,
    progress: &dyn Fn(&str),
) -> Result<ToMidi> {
    let Some(first) = pages.first() else {
        bail!("no sheet music given");
    };
    let xml = pages
        .iter()
        .filter(|p| musicxml::is_musicxml_path(p))
        .count();
    let scans = pages.iter().filter(|p| is_scan_path(p)).count();
    if xml + scans != pages.len() || (xml > 0 && scans > 0) {
        bail!("choose MusicXML files, or a PDF and pictures of sheet music, not a mix");
    }
    let label = instrument.map(|v| v.describe());
    let midi = beside(first, label.as_deref(), "mid");
    let options = LoadOptions {
        channels: ChannelMap {
            programs: instrument.map_or([None; 16], |v| {
                let mut p = [Some(v); 16];
                p[crate::gm::DRUM_CHANNEL as usize] = None;
                p
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut recognised = Vec::new();
    let joined = if scans > 0 {
        let engine = match engine {
            Some(e) => e,
            None => omr::choose_engine(pages)?,
        };
        progress(&format!(
            "Reading {} page(s) with {}. This can take a minute or more a page…",
            pages.len(),
            engine.name()
        ));
        let work_dir = std::env::temp_dir().join(format!(
            "mpp-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis())
        ));
        let result = omr::recognize(
            pages,
            &omr::RecognizeOptions {
                engine: Some(engine),
                work_dir: work_dir.clone(),
                verbose: false,
            },
        );
        let joined = result.and_then(|r| {
            // Keep what was recognised: it can be corrected in MuseScore and converted again.
            let stem = midi.file_stem().and_then(|s| s.to_str()).unwrap_or("Score");
            let many = r.musicxml.len() > 1;
            for (i, x) in r.musicxml.iter().enumerate() {
                let ext = x.extension().and_then(|e| e.to_str()).unwrap_or("musicxml");
                let name = if many {
                    format!("{stem} page {}.{ext}", i + 1)
                } else {
                    format!("{stem} (recognised).{ext}")
                };
                let dest = unused_path(&midi.with_file_name(name));
                std::fs::copy(x, &dest).with_context(|| format!("saving {}", dest.display()))?;
                recognised.push(dest);
            }
            musicxml::convert_files(&r.musicxml, &Default::default())
        });
        let _ = std::fs::remove_dir_all(&work_dir);
        joined?
    } else {
        progress("Reading the MusicXML…");
        musicxml::convert_files(pages, &Default::default())?
    };
    let (smf, _) = crate::song::transform(&joined.smf, &options)?;
    std::fs::write(&midi, &smf).with_context(|| format!("writing {}", midi.display()))?;
    let summary = crate::song::Song::from_smf_bytes(&smf, "")
        .map(|s| s.info.describe(s.duration_us))
        .unwrap_or_default();
    Ok(ToMidi {
        midi,
        summary,
        recognised,
    })
}

/// What to put on the sheet: which channels (0-based), each with its own instrument or a new
/// one (whose rules then apply: range, clef, written pitch, one line or chords).
#[derive(Debug, Clone, Default)]
pub struct SheetChoice {
    pub parts: Vec<(u8, Option<Voice>)>,
    pub transpose: i8,
    /// Shortest written note: 4, 8, 16 or 32.
    pub grid: u32,
    /// For a file without a time signature.
    pub time_signature: Option<(u8, u8)>,
}

/// Writes `source` (MIDI or MusicXML) as sheet music: MusicXML (`.musicxml`, `.mxl`) or a PDF
/// (engraved by MuseScore), by `dest`'s extension. Returns the transcription's summary (parts,
/// range warnings, clef changes, what was left out).
pub fn to_sheet(source: &Path, choice: &SheetChoice, dest: &Path) -> Result<Vec<String>> {
    if source == dest {
        bail!("saving over the original isn't allowed; choose another name");
    }
    if choice.parts.is_empty() {
        bail!("choose at least one channel");
    }
    let ext = dest
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "musicxml" | "xml" | "mxl" | "pdf") {
        bail!("sheet music is saved as .musicxml, .mxl or .pdf");
    }
    let mut keep = [false; 16];
    let mut programs = [None; 16];
    for &(ch, voice) in &choice.parts {
        if ch > 15 {
            bail!("channels are 1–16");
        }
        keep[ch as usize] = true;
        programs[ch as usize] = voice;
    }
    let map = ChannelMap {
        keep: Some(keep),
        programs,
        transpose: choice.transpose,
        tempo_bpm: None,
    };
    let options = LoadOptions {
        channels: map.clone(),
        ..Default::default()
    };
    let (smf, _) = crate::song::load_smf_described(source, &options)?;
    // A MusicXML file kept whole is engraved as written, not transcribed back from MIDI.
    let whole = musicxml::is_musicxml_path(source)
        && choice.transpose == 0
        && programs.iter().all(Option::is_none)
        && channels_with_notes(source)?
            .iter()
            .all(|&c| keep[c as usize]);
    let (xml, summary) = if whole {
        (musicxml::read_file(source)?, Vec::new())
    } else {
        let t = transcribe::transcribe(
            &smf,
            &TranscribeOptions {
                grid: if choice.grid == 0 { 16 } else { choice.grid },
                time_signature: choice.time_signature,
                title: None,
                fallback_title: source
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.replace('_', " ")),
            },
        )?;
        (t.xml, t.summary)
    };
    if ext == "pdf" {
        let temp = std::env::temp_dir().join(format!(
            "mpp-engrave-{}-{}.musicxml",
            std::process::id(),
            dest.file_stem().and_then(|s| s.to_str()).unwrap_or("score")
        ));
        transcribe::save(&xml, &temp)?;
        let result = engrave::export(&temp, dest);
        let _ = std::fs::remove_file(&temp);
        result?;
    } else {
        transcribe::save(&xml, dest)?;
    }
    Ok(summary)
}

/// The channels of a file that play notes (0-based), as written.
pub fn channels_with_notes(source: &Path) -> Result<Vec<u8>> {
    let song = crate::song::Song::load(source, &LoadOptions::default())?;
    Ok(crate::session::SongView::of(
        &song,
        &crate::config::Config::default(),
        &[None; 16],
        &Default::default(),
    )
    .channels
    .iter()
    .map(|c| c.channel)
    .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, write};

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mpp-convert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Channel 1: piano chords low down; channel 2: a melody on flute.
    fn two_parts() -> Vec<u8> {
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0xC1, 73]));
        for bar in 0..4u64 {
            let at = bar * 1920;
            for k in [48, 52, 55] {
                t.push(at, EventKind::Channel(vec![0x90, k, 70]));
                t.push(at + 1900, EventKind::Channel(vec![0x80, k, 0]));
            }
            for (i, k) in [72u8, 74, 76, 77].iter().enumerate() {
                let s = at + i as u64 * 480;
                t.push(s, EventKind::Channel(vec![0x91, *k, 90]));
                t.push(s + 460, EventKind::Channel(vec![0x81, *k, 0]));
            }
        }
        write(&[t], crate::PPQ)
    }

    #[test]
    fn a_chosen_channel_becomes_another_instrument_s_part() {
        let d = temp_dir("sheet");
        let song = d.join("song.mid");
        std::fs::write(&song, two_parts()).unwrap();
        assert_eq!(channels_with_notes(&song).unwrap(), vec![0, 1]);
        // The flute melody, written for clarinet: one part, transposed for a B♭ instrument.
        let out = d.join("melody.musicxml");
        let choice = SheetChoice {
            parts: vec![(1, Some(Voice::gm(71)))],
            ..Default::default()
        };
        to_sheet(&song, &choice, &out).unwrap();
        let xml = std::fs::read_to_string(&out).unwrap();
        assert!(xml.contains("Clarinet in B"), "the clarinet's part name");
        assert_eq!(
            xml.matches("<score-part ").count(),
            1,
            "only the chosen channel"
        );
        assert!(xml.contains("<transpose>"), "written for a B♭ instrument");
        // Both channels as they are: two parts.
        let both = d.join("both.musicxml");
        let all = SheetChoice {
            parts: vec![(0, None), (1, None)],
            ..Default::default()
        };
        to_sheet(&song, &all, &both).unwrap();
        let xml = std::fs::read_to_string(&both).unwrap();
        assert!(xml.matches("<score-part ").count() >= 1);
        // Never over the original, never nothing, never an unknown kind.
        assert!(to_sheet(&song, &all, &song).is_err());
        assert!(to_sheet(&song, &SheetChoice::default(), &both).is_err());
        assert!(to_sheet(&song, &all, &d.join("x.txt")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn musicxml_becomes_midi_beside_it_on_the_chosen_instrument() {
        let d = temp_dir("tomidi");
        let score = d.join("ode.musicxml");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../examples/ode-to-joy.musicxml"
            ),
            &score,
        )
        .unwrap();
        let heard = std::cell::RefCell::new(Vec::new());
        let r = sheet_to_midi(
            std::slice::from_ref(&score),
            Some(Voice::gm(73)),
            None,
            &|m| heard.borrow_mut().push(m.to_string()),
        )
        .unwrap();
        assert_eq!(r.midi, d.join("ode - Flute.mid"));
        assert!(r.recognised.is_empty());
        assert!(!heard.borrow().is_empty());
        let smf = std::fs::read(&r.midi).unwrap();
        let song = crate::song::Song::from_smf_bytes(&smf, "x").unwrap();
        assert!(
            song.messages
                .iter()
                .any(|m| m.msg[0] & 0xF0 == 0xC0 && m.msg[1] == 73),
            "on flute"
        );
        // Again: a new name, not over the first.
        let again = sheet_to_midi(
            std::slice::from_ref(&score),
            Some(Voice::gm(73)),
            None,
            &|_| {},
        )
        .unwrap();
        assert_eq!(again.midi, d.join("ode - Flute 2.mid"));
        // MusicXML and a PDF together: refused.
        assert!(sheet_to_midi(&[score, d.join("page.pdf")], None, None, &|_| {}).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
