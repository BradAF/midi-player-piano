// SPDX-License-Identifier: GPL-3.0-or-later
//! The choices that shape how a song plays: performance style, arrangement, channels and
//! instruments. The `mpp` command's flags fill these in, and so does the app, so both turn the
//! same choices into the same [`LoadOptions`].

use anyhow::{Result, bail};

use crate::arrange::{ArrangeOptions, MaxParts, NormalizeOptions, Style as ArrangeStyle};
use crate::channels::{ChannelMap, Voice};
use crate::config::Config;
use crate::perform::{PerformOptions, Rules, Style};
use crate::song::LoadOptions;

/// Every choice, as the `mpp` command's flags give it. The default plays the song as written.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    /// `--pianist`, with its strength ("normal", "gentle", "strong" or 0–3).
    pub pianist: Option<String>,
    /// `--live`, with its strength. Takes precedence over `pianist`.
    pub live: Option<String>,
    /// `--take`.
    pub take: u64,
    /// `--rules`, added after the config file's `[defaults] rules`.
    pub rules: Option<String>,
    /// `--relax`.
    pub relax: bool,
    /// `--lofi`.
    pub lofi: bool,
    /// `--keep-octave`.
    pub keep_octave: bool,
    /// `--keep-repeats`. Like `max_parts`, it waits unused until relax or lo-fi is chosen.
    pub keep_repeats: bool,
    /// `--max-parts`: 1–15, "auto" or "all"; `None` is "auto".
    pub max_parts: Option<String>,
    /// `--relax-brightness`: 0–127 or "off".
    pub relax_brightness: Option<String>,
    /// `--relax-reverb`.
    pub relax_reverb: Option<u8>,
    /// `--relax-wander`.
    pub relax_wander: Option<f64>,
    /// `--effects`, e.g. "chorus=0,reverb=40".
    pub effects: Option<String>,
    /// `--normalize`: "on" or "compress".
    pub normalize: Option<String>,
    /// `--skip-intro`: start at the first real note.
    pub skip_intro: bool,
    /// `-c`.
    pub channels: Option<String>,
    /// `-i`.
    pub instrument: Option<String>,
    /// `--transpose`.
    pub transpose: i8,
    /// `--tempo`.
    pub tempo: Option<f64>,
    /// A voice for single channels, applied last, after the arrangement and performance:
    /// the app's channel view. `None` leaves the channel as everything else made it.
    pub voices: [Option<Voice>; 16],
    /// Each channel's level, pan, reverb and chorus, applied after the performance: the app's
    /// channel view and orchestra.
    pub mix: crate::mix::Mix,
    /// The song as a performance or arrangement played it, kept to play as written from then
    /// on: see [`Settings::keep_as_written`].
    pub source: Option<std::sync::Arc<Vec<u8>>>,
    /// How much the kept performance turned the song down (see
    /// [`crate::song::SongInfo::makeup_db`]).
    pub source_gain_db: f64,
    /// The mode a kept performance came from, to go back to for the next song.
    pub resume: Option<Box<Settings>>,
    /// `--no-repeats` (MusicXML).
    pub no_repeats: bool,
    /// `--title` (MusicXML).
    pub title: Option<String>,
}

impl Settings {
    /// The performance style in use: `--live` wins over `--pianist`.
    pub fn style(&self) -> Option<Style> {
        match (&self.pianist, &self.live) {
            (_, Some(_)) => Some(Style::Live),
            (Some(_), None) => Some(Style::Pianist),
            _ => None,
        }
    }

    /// Where rule changes come from, in the order they apply (later wins): the config file's
    /// `[defaults] rules`, then `--rules`.
    pub fn rule_sources<'a>(&'a self, config: &'a Config) -> Vec<(&'static str, &'a str)> {
        let mut v = Vec::new();
        if let Some(r) = &config.rules {
            v.push(("config file", r.as_str()));
        }
        if let Some(r) = &self.rules {
            v.push(("--rules", r.as_str()));
        }
        v
    }

    /// The rule changes for a style, each with where it came from, e.g.
    /// "+hand-balance, +ostinato (config file); -pedal (--rules)".
    pub fn describe_rules(&self, config: &Config, style: Style) -> Result<Option<String>> {
        let mut parts = Vec::new();
        let sources = self.rule_sources(config);
        for (source, spec) in &sources {
            if let Some(c) = Rules::parse(spec)?.describe_changes(style) {
                parts.push(format!("{c} ({source})"));
            }
        }
        // Rules asked for that a replacing rule keeps off.
        let all: Vec<&str> = sources.iter().map(|(_, r)| *r).collect();
        for (by, replaced) in Rules::parse(&all.join(","))?.conflicts(style) {
            parts.push(format!("{replaced} stays off: {by} replaces it"));
        }
        Ok((!parts.is_empty()).then(|| parts.join("; ")))
    }

    /// A short label for file names, e.g. "lofi, live".
    pub fn label(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.relax {
            parts.push("relax");
        }
        if self.lofi {
            parts.push("lofi");
        }
        if self.live.is_some() {
            parts.push("live");
        } else if self.pianist.is_some() {
            parts.push("pianist");
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// Whether anything changes how the music is played (rather than which notes and voices).
    pub fn shapes_playing(&self) -> bool {
        self.pianist.is_some()
            || self.live.is_some()
            || self.relax
            || self.lofi
            || self.normalize.is_some()
            || self.skip_intro
            || self.effects.is_some()
    }

    fn perform_options(&self, config: &Config) -> Result<Option<PerformOptions>> {
        let (style, level) = match (&self.pianist, &self.live) {
            (_, Some(l)) => (Style::Live, l),
            (Some(l), None) => (Style::Pianist, l),
            (None, None) if self.rules.is_some() => bail!("--rules goes with --pianist or --live"),
            (None, None) => return Ok(None),
        };
        let spec: Vec<&str> = self.rule_sources(config).iter().map(|(_, r)| *r).collect();
        let rules = Rules::parse(&spec.join(","))?;
        Ok(Some(PerformOptions {
            style,
            strength: crate::perform::parse_strength(level)?,
            seed: self.take,
            rules,
            ..Default::default()
        }))
    }

    fn arrange_options(&self) -> Result<Option<ArrangeOptions>> {
        let style = match (self.relax, self.lofi) {
            (true, true) => bail!("choose relax or lo-fi, not both"),
            (true, false) => ArrangeStyle::Relax,
            (false, true) => ArrangeStyle::Lofi,
            (false, false) => return Ok(None),
        };
        // Instruments chosen with -i, or the piano chosen by --pianist alone, are kept.
        let keep_instruments =
            self.instrument.is_some() || (self.pianist.is_some() && self.live.is_none());
        let defaults = ArrangeOptions::new(style);
        Ok(Some(ArrangeOptions {
            keep_instruments,
            keep_octave: self.keep_octave,
            soften_repeats: !self.keep_repeats,
            max_parts: match &self.max_parts {
                Some(n) => parse_max_parts(n).map_err(anyhow::Error::msg)?,
                None => defaults.max_parts,
            },
            relax_brightness: match &self.relax_brightness {
                Some(b) => parse_brightness(b).map_err(anyhow::Error::msg)?,
                None => defaults.relax_brightness,
            },
            relax_reverb: self.relax_reverb.unwrap_or(defaults.relax_reverb),
            relax_wander: match self.relax_wander {
                Some(w) if (0.0..=3.0).contains(&w) => w,
                Some(w) => bail!("--relax-wander goes from 0 to 3 (got {w})"),
                None => defaults.relax_wander,
            },
            // A tempo chosen with --tempo is the lo-fi tempo (relax still slows down from it).
            keep_tempo: self.tempo.is_some(),
            ..defaults
        }))
    }

    fn normalize_options(&self) -> Result<Option<NormalizeOptions>> {
        Ok(match self.normalize.as_deref() {
            None => None,
            Some("on") | Some("") => Some(NormalizeOptions { compress: false }),
            Some("compress") => Some(NormalizeOptions { compress: true }),
            Some(other) => bail!("--normalize takes no value, or =compress (got {other})"),
        })
    }

    fn map(
        &self,
        channels: Option<&str>,
        instrument: Option<&str>,
        config: &Config,
    ) -> Result<ChannelMap> {
        let mut m = ChannelMap::from_args_with(channels, instrument, Some(config))?;
        m.transpose = self.transpose;
        m.tempo_bpm = self.tempo;
        Ok(m)
    }

    /// The channel map for -c and -i, and lines describing it (the rules in use, and what
    /// `--pianist` does to the channels). With `--pianist`, every part moves to the piano and
    /// the drums are left out unless -i or -c say otherwise.
    fn channel_map(&self, config: &Config) -> Result<(ChannelMap, Vec<String>)> {
        let mut lines = Vec::new();
        if self.live.is_some() {
            // Live mode uses the pianist's rules for piano solos, so show both when they differ.
            let (l, pi) = (
                self.describe_rules(config, Style::Live)?,
                self.describe_rules(config, Style::Pianist)?,
            );
            if l == pi {
                if let Some(c) = l {
                    lines.push(format!("Rules: {c}"));
                }
            } else {
                lines.push(format!(
                    "Rules for ensembles: {}",
                    l.unwrap_or_else(|| "defaults".into())
                ));
                lines.push(format!(
                    "Rules for piano solos: {}",
                    pi.unwrap_or_else(|| "defaults".into())
                ));
            }
        } else if self.pianist.is_some()
            && let Some(c) = self.describe_rules(config, Style::Pianist)?
        {
            lines.push(format!("Rules: {c}"));
        }
        // Only --pianist on its own moves everything to the piano; with --live, the piece decides.
        if self.pianist.is_none() || self.live.is_some() {
            let m = self.map(self.channels.as_deref(), self.instrument.as_deref(), config)?;
            return Ok((m, lines));
        }
        let mut notes = Vec::new();
        let instrument = match &self.instrument {
            Some(i) => i.as_str(),
            None => {
                notes.push("every part moves to the piano (choose which piano with -i)");
                "1"
            }
        };
        let channels = match &self.channels {
            Some(c) => c.as_str(),
            None => {
                notes.push("drums are left out (add -c 1-16 to keep them)");
                "1-9,11-16"
            }
        };
        if !notes.is_empty() {
            lines.push(format!("Pianist: {}", notes.join("; ")));
        }
        Ok((self.map(Some(channels), Some(instrument), config)?, lines))
    }

    /// Everything that changes a song before it plays or is saved, and lines describing the
    /// choices (for the `mpp` command to print). `config` gives the rules and voice names;
    /// `keyboard` is the config whose `[substitute]`, `[solo]` and `[effects]` apply while
    /// playing (empty for saving, and for the built-in synth).
    pub fn load_options(
        &self,
        config: &Config,
        keyboard: Config,
    ) -> Result<(LoadOptions, Vec<String>)> {
        if self.keep_octave && !(self.relax || self.lofi) {
            bail!("--keep-octave goes with --relax or --lofi");
        }
        let (channels, lines) = self.channel_map(config)?;
        Ok((
            LoadOptions {
                musicxml: crate::musicxml::ConvertOptions {
                    no_repeats: self.no_repeats,
                    title: self.title.clone(),
                    ..Default::default()
                },
                channels,
                arrange: self.arrange_options()?,
                perform: self.perform_options(config)?,
                normalize: self.normalize_options()?,
                effects: match &self.effects {
                    Some(e) => crate::effects::Effects::parse(e)?,
                    None => Default::default(),
                },
                voices: self.voices,
                mix: self.mix.clone(),
                source: self.source.clone(),
                source_gain_db: self.source_gain_db,
                keyboard,
                skip_intro: self.skip_intro,
            },
            lines,
        ))
    }
}

impl Settings {
    /// Saves `source` as a MIDI file with these choices applied (the channel view's voices
    /// included), as `mpp convert` would: standard General MIDI, without the keyboard's
    /// substitutions. Returns what changed.
    pub fn save(
        &self,
        source: &std::path::Path,
        config: &Config,
        dest: &std::path::Path,
    ) -> Result<Vec<String>> {
        if source == dest {
            bail!("saving over the original isn't allowed; choose another name");
        }
        let (options, _) = self.load_options(config, Config::default())?;
        let (smf, changes) = crate::song::load_smf_described(source, &options)?;
        std::fs::write(dest, smf)
            .map_err(|e| anyhow::anyhow!("writing {}: {e}", dest.display()))?;
        Ok(changes)
    }
}

impl Settings {
    /// The song at `path` exactly as these settings play it (performance, arrangement and all),
    /// kept to carry on from as written: returns settings with no performance or arrangement
    /// that play the kept notes, with the same voices and mix. A take played this way stays as
    /// it is while the mix changes. `keyboard` is the output's config, as for
    /// [`Settings::load_options`].
    pub fn keep_as_written(
        &self,
        path: &std::path::Path,
        config: &Config,
        keyboard: Config,
    ) -> Result<Settings> {
        let (mut options, _) = self.load_options(config, keyboard)?;
        // Voices, mix and loudness stay choices on top of the kept notes.
        options.voices = [None; 16];
        options.mix = Default::default();
        options.normalize = None;
        let kept = crate::song::load_transformed(path, &options)?;
        Ok(Settings {
            pianist: None,
            live: None,
            rules: None,
            relax: false,
            lofi: false,
            keep_octave: false,
            relax_brightness: None,
            relax_reverb: None,
            relax_wander: None,
            effects: None,
            channels: None,
            instrument: None,
            transpose: 0,
            tempo: None,
            source: Some(std::sync::Arc::new(kept.smf)),
            source_gain_db: kept.makeup_db,
            resume: Some(Box::new(Settings {
                mix: Default::default(),
                resume: None,
                ..self.clone()
            })),
            ..self.clone()
        })
    }
}

impl Settings {
    /// Ready for another song: the mix and a kept performance belong to the song they were
    /// made for, so they're dropped, and the mode the performance was kept from comes back
    /// (with the voices, loudness and instant start chosen since).
    pub fn for_next_song(&mut self) {
        if let Some(mode) = self.resume.take() {
            let (voices, normalize) = (self.voices, self.normalize.take());
            let skip_intro = self.skip_intro;
            *self = *mode;
            self.voices = voices;
            self.normalize = normalize;
            self.skip_intro = skip_intro;
        }
        self.mix = Default::default();
        self.source = None;
        self.source_gain_db = 0.0;
    }
}

/// Parses `--relax-brightness`: a value 0–127, or `off`.
pub fn parse_brightness(s: &str) -> Result<Option<u8>, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => Ok(None),
        v => match v.parse::<u8>() {
            Ok(n) if n <= 127 => Ok(Some(n)),
            _ => Err(format!("brightness must be 0–127 or off (got {s})")),
        },
    }
}

/// Parses `--max-parts`: a number of instruments, `auto` or `all`.
pub fn parse_max_parts(s: &str) -> Result<MaxParts, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(MaxParts::Auto),
        "all" => Ok(MaxParts::All),
        v => match v.parse::<u8>() {
            Ok(n) if (1..=15).contains(&n) => Ok(MaxParts::Most(n)),
            _ => Err(format!(
                "instruments at once must be 1–15, auto or all (got {s})"
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    #[test]
    fn a_saved_file_has_the_chosen_voices_and_stays_standard() {
        let dir = std::env::temp_dir().join(format!("mpp-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0xC1, 0]));
        for ch in 0..2u8 {
            t.push(0, EventKind::Channel(vec![0x90 | ch, 60, 90]));
            t.push(480, EventKind::Channel(vec![0x80 | ch, 60, 0]));
        }
        sort_track(&mut t, true);
        let src = dir.join("a.mid");
        std::fs::write(&src, write(&[t], 480)).unwrap();
        let mut s = Settings::default();
        s.voices[1] = Some(Voice::gm(40));
        // A keyboard substitution in the config must not reach the saved file.
        let config = crate::config::parse("[substitute]\n1 = \"0/112/1\"\n").unwrap();
        let dest = dir.join("b.mid");
        let changes = s.save(&src, &config, &dest).unwrap();
        assert!(changes.iter().any(|c| c.contains("2 → ")), "{changes:?}");
        let song = crate::song::Song::from_smf_bytes(&std::fs::read(&dest).unwrap(), "").unwrap();
        let programs: Vec<&Vec<u8>> = song
            .messages
            .iter()
            .map(|m| &m.msg)
            .filter(|m| m[0] & 0xF0 == 0xC0)
            .collect();
        assert!(programs.contains(&&vec![0xC1, 40]));
        assert!(programs.contains(&&vec![0xC0, 0]));
        assert!(!song.messages.iter().any(|m| m.msg == vec![0xB0, 32, 112]));
        assert!(s.save(&src, &config, &src).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Notes as (time, channel, key, velocity).
    fn notes(bytes: &[u8]) -> Vec<(u64, u8, u8, u8)> {
        crate::song::Song::from_smf_bytes(bytes, "")
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.msg[0] & 0xF0 == 0x90 && m.msg[2] > 0)
            .map(|m| (m.at_us, m.msg[0] & 0x0F, m.msg[1], m.msg[2]))
            .collect()
    }

    #[test]
    fn a_kept_performance_plays_the_same_and_the_next_song_gets_the_mode_back() {
        let dir = std::env::temp_dir().join(format!("mpp-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xC0, 40]));
        t.push(0, EventKind::Channel(vec![0xC1, 42]));
        for i in 0..32u64 {
            for (ch, key) in [(0u8, 72 + (i % 5) as u8), (1, 48)] {
                t.push(i * 240, EventKind::Channel(vec![0x90 | ch, key, 100]));
                t.push(i * 240 + 200, EventKind::Channel(vec![0x80 | ch, key, 0]));
            }
        }
        sort_track(&mut t, true);
        let src = dir.join("a.mid");
        std::fs::write(&src, write(&[t], 480)).unwrap();
        let config = Config::default();
        let live = Settings {
            live: Some("normal".into()),
            take: 2,
            ..Default::default()
        };
        let (o, _) = live.load_options(&config, Config::default()).unwrap();
        let performed = crate::song::load_smf(&src, &o).unwrap();

        let mut kept = live
            .keep_as_written(&src, &config, Config::default())
            .unwrap();
        assert_eq!(kept.style(), None, "carries on as written");
        assert!(kept.source_gain_db > 0.5, "the performance was gentler");
        kept.mix.set(0, "pan", Some(10)).unwrap();
        let (o, _) = kept.load_options(&config, Config::default()).unwrap();
        let played = crate::song::load_smf(&src, &o).unwrap();
        assert_eq!(
            notes(&played),
            notes(&performed),
            "the same take, note for note"
        );
        // Saving keeps it, with the mix.
        let dest = dir.join("b.mid");
        kept.save(&src, &config, &dest).unwrap();
        let saved = std::fs::read(&dest).unwrap();
        assert_eq!(notes(&saved), notes(&performed));
        let song = crate::song::Song::from_smf_bytes(&saved, "").unwrap();
        assert!(song.messages.iter().any(|m| m.msg == vec![0xB0, 10, 10]));

        kept.voices[1] = Some(Voice::gm(0));
        kept.for_next_song();
        assert_eq!(
            kept.style(),
            Some(Style::Live),
            "Live again for the next song"
        );
        assert_eq!(kept.take, 2);
        assert!(kept.source.is_none() && kept.mix.is_empty() && kept.resume.is_none());
        assert_eq!(
            kept.voices[1],
            Some(Voice::gm(0)),
            "voices chosen since stay"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
