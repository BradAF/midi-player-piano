// SPDX-License-Identifier: GPL-3.0-or-later
//! The optional config file (`mpp config` shows where it is).
//!
//! ```toml
//! [voices]        # your own names for -i
//! piano = "0/112/1"
//!
//! [substitute]    # when playing to the keyboard, use these voices for General MIDI programs
//! 1 = "0/112/1"
//!
//! [solo]        # ...and these for a part that is a solo line (see `crate::solo`)
//! 74 = "0/114/74"
//!
//! [defaults]
//! port = "DGX"
//! ```
//!
//! Nothing here is applied unless the file exists. Substitutions only affect what is sent to the
//! keyboard; saved files stay standard General MIDI.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

use crate::channels::{Voice, parse_voice};
use crate::gm;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    /// Where it was read from, if a file exists.
    pub path: Option<PathBuf>,
    /// Names for -i: (lower-case name, voice).
    pub voices: Vec<(String, Voice)>,
    /// When playing: General MIDI program (0-based) → voice to use instead.
    /// Voice asked for (a General MIDI program, or a bank voice) → voice to use instead.
    pub substitute: Vec<(Voice, Voice)>,
    /// When playing: voice asked for → voice to use instead on a channel that is a solo line
    /// (one note at a time, not doubled, with held notes), e.g. a keyboard's expressive solo
    /// voices. Takes the place of [`Config::substitute`] on those channels.
    pub solo: Vec<(Voice, Voice)>,
    /// Default MIDI port (part of its name).
    pub port: Option<String>,
    /// Performance rule changes for --pianist and --live, in `--rules` form (applied before
    /// any --rules on the command line, which win).
    pub rules: Option<String>,
    /// Effect settings for playing to the keyboard, e.g. chorus = 0.
    pub effects: crate::effects::Effects,
    /// The built-in synth's SoundFont: a name from `mpp soundfont list`, or a file.
    pub soundfont: Option<String>,
    /// Where `mpp soundfont install` saves SoundFonts (and a place to look for them).
    pub soundfont_folder: Option<PathBuf>,
    /// `[updates] url`: where to look for new releases, instead of the built-in address.
    pub update_url: Option<String>,
    /// `[updates] check_on_startup`: the app looks for a new release when it starts. On unless
    /// set to false.
    pub check_updates_on_startup: Option<bool>,
    /// `[defaults] song_banks = "as-written"`: send a song's bank voices to the keyboard as
    /// they are, for a keyboard that has the banks songs ask for. Otherwise a bank voice the
    /// keyboard isn't known to have plays as its General MIDI program.
    pub song_banks_as_written: bool,
    /// These are the settings for playing to a keyboard (see [`Config::for_keyboard`]).
    pub to_keyboard: bool,
}

/// A starting point written by `mpp config --init`.
pub const TEMPLATE: &str = r#"# MIDI Player Piano settings. Lines starting with # are comments.
# Voices are a General MIDI name or number (1-128), or a keyboard's own voice as
# bank MSB/bank LSB/program, e.g. "0/112/1" (`mpp monitor` shows a voice's numbers).

[voices]
# Your own names for -i. Example: -i piano plays the keyboard's own grand piano.
# piano = "0/112/1"
# bright = "0/112/2"

[substitute]
# When playing to the keyboard, use these voices whenever a song (or -i, or --pianist) asks
# for a General MIDI program. Saved files are not changed; they stay standard.
# 1 = "0/112/1"        # Acoustic Grand Piano -> the keyboard's grand piano
# "0/1/1" = "0/112/1"  # a song's own bank voice 0/1/1 -> the keyboard's grand piano

[solo]
# When playing to the keyboard, use these voices instead for a part that is a solo line: one
# note at a time, not doubled by another part on the same instrument, with held notes. Meant
# for a keyboard's expressive solo voices, such as Yamaha's "Sweet!" voices, whose vibrato
# and breath suit a lone melody but not harmony or section parts. Elsewhere [substitute]
# applies. With --live, no vibrato is added to these parts: the voice has its own.
# 74 = "0/114/74"      # Flute -> Sweet! Flute (DGX-205)

[effects]
# When playing to the keyboard, set these effects on every channel (0–127): reverb, chorus,
# detune, tremolo, phaser, brightness. An explicit --effects wins.
# chorus = 0

[defaults]
# The MIDI port to use when there's a choice (part of its name).
# port = "DGX"
# Performance rules for --pianist and --live, written as for --rules (see `mpp rules`): added to
# the built-in rules, and --rules on the command line adds to these (later wins). A pianist: or
# live: prefix limits a rule to piano solos or to ensembles.
# rules = "pianist:hand-balance,pianist:ostinato"
# When playing to the keyboard, a bank voice a song asks for that this file doesn't name (in
# [voices], or as a [substitute] or [solo] voice) plays as its General MIDI instrument, so a
# bank the keyboard lacks isn't silent. "as-written" sends songs' bank voices as they are.
# song_banks = "standard"

[soundfont]
# The built-in synth, for playing without a MIDI device (--port synth) and for .wav files.
# `mpp soundfont install` downloads one; `mpp soundfont set` chooses which is used.
# default = "MuseScore_General"   # a name from `mpp soundfont list`, or a .sf2 file
# folder = "~/Music/SoundFonts"   # where install saves them; also searched for .sf2 files

[updates]
# The app can look for a newer release (its "Check for updates" button, or `mpp updates`).
# It only asks the address below for the latest version; nothing about you is sent.
# url = "https://api.github.com/repos/OWNER/REPO/releases/latest"   # instead of the built-in one
# check_on_startup = false   # don't look each time the app starts
"#;

/// Where the config file lives: `MPP_CONFIG`, else `%APPDATA%\mpp\config.toml` on Windows,
/// else `$XDG_CONFIG_HOME/mpp/config.toml` or `~/.config/mpp/config.toml`.
pub fn path() -> PathBuf {
    if let Some(p) = std::env::var_os("MPP_CONFIG") {
        return PathBuf::from(p);
    }
    if cfg!(windows)
        && let Some(a) = std::env::var_os("APPDATA")
    {
        return Path::new(&a).join("mpp").join("config.toml");
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("mpp").join("config.toml")
}

/// Loads the config file, or an empty config if there isn't one.
pub fn load() -> Result<Config> {
    let p = path();
    if !p.exists() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    let mut c = parse(&text).with_context(|| format!("in {}", p.display()))?;
    c.path = Some(p);
    Ok(c)
}

/// Parses the config format: `[section]` headers and `key = "value"` lines.
pub fn parse(text: &str) -> Result<Config> {
    let mut c = Config::default();
    let mut section = String::new();
    for (n, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }
        let at = || format!("line {}", n + 1);
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_ascii_lowercase();
            if !matches!(
                section.as_str(),
                "voices" | "substitute" | "solo" | "defaults" | "effects" | "soundfont" | "updates"
            ) {
                bail!(
                    "{}: unknown section [{section}]; use [voices], [substitute], [solo], [effects], [defaults], [soundfont] or [updates]",
                    at()
                );
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            bail!("{}: expected `name = \"value\"`", at());
        };
        let key = unquote(key.trim()).to_ascii_lowercase();
        let value = unquote(value.trim());
        match section.as_str() {
            "voices" => {
                let v = parse_voice(&value).with_context(at)?;
                c.voices.retain(|(k, _)| *k != key);
                c.voices.push((key, v));
            }
            "substitute" | "solo" => {
                // A General MIDI name or number, or a bank voice such as 0/1/1.
                let from = if key.contains('/') {
                    parse_voice(&key).with_context(at)?
                } else {
                    Voice::gm(
                        gm::lookup(&key)
                            .map_err(anyhow::Error::msg)
                            .with_context(at)?,
                    )
                };
                let v = parse_voice(&value).with_context(at)?;
                let list = if section == "solo" {
                    &mut c.solo
                } else {
                    &mut c.substitute
                };
                list.retain(|(f, _)| *f != from);
                list.push((from, v));
            }
            "effects" => c.effects.set(&key, &value).with_context(at)?,
            "defaults" => match key.as_str() {
                "port" => c.port = Some(value),
                "rules" => {
                    crate::perform::Rules::parse(&value).with_context(at)?;
                    c.rules = Some(value);
                }
                "song_banks" => {
                    c.song_banks_as_written = match value.to_ascii_lowercase().as_str() {
                        "as-written" | "as written" => true,
                        "standard" => false,
                        _ => bail!("{}: song_banks is \"standard\" or \"as-written\"", at()),
                    }
                }
                _ => bail!("{}: unknown setting \"{key}\" in [defaults]", at()),
            },
            "soundfont" => match key.as_str() {
                "default" => c.soundfont = Some(value).filter(|v| !v.is_empty()),
                "folder" => c.soundfont_folder = Some(expand_home(&value)),
                _ => bail!(
                    "{}: unknown setting \"{key}\" in [soundfont]; use default or folder",
                    at()
                ),
            },
            "updates" => match key.as_str() {
                "url" => c.update_url = Some(value).filter(|v| !v.trim().is_empty()),
                "check_on_startup" => {
                    c.check_updates_on_startup = Some(match value.to_ascii_lowercase().as_str() {
                        "true" | "yes" | "on" => true,
                        "false" | "no" | "off" => false,
                        _ => bail!("{}: check_on_startup is true or false", at()),
                    })
                }
                _ => bail!(
                    "{}: unknown setting \"{key}\" in [updates]; use url or check_on_startup",
                    at()
                ),
            },
            _ => bail!(
                "{}: settings must come after a section such as [voices]",
                at()
            ),
        }
    }
    Ok(c)
}

/// `~/x` → the home folder's `x`.
pub fn expand_home(path: &str) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match (path.strip_prefix("~/").or(path.strip_prefix("~\\")), home) {
        (Some(rest), Some(h)) => Path::new(&h).join(rest),
        _ if path == "~" => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default(),
        _ => PathBuf::from(path),
    }
}

/// Writes the starter config file ([`TEMPLATE`]) if there isn't one yet. Returns its path if
/// it was written.
pub fn create_if_missing() -> Result<Option<PathBuf>> {
    let p = path();
    if p.exists() {
        return Ok(None);
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&p, TEMPLATE).with_context(|| format!("writing {}", p.display()))?;
    Ok(Some(p))
}

/// Sets `key = "value"` in a section of the config file, keeping everything else (comments
/// included). Creates the file from [`TEMPLATE`] if there isn't one. Returns its path.
pub fn set_value(section: &str, key: &str, value: &str) -> Result<PathBuf> {
    let p = path();
    let text = if p.exists() {
        std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?
    } else {
        TEMPLATE.to_string()
    };
    let new = with_value(&text, section, key, value);
    parse(&new).context("the changed config file wouldn't be valid")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&p, new).with_context(|| format!("writing {}", p.display()))?;
    Ok(p)
}

/// Removes `key` from a section of the config file, keeping everything else. Returns the
/// file's path if the setting was there.
pub fn unset_value(section: &str, key: &str) -> Result<Option<PathBuf>> {
    let p = path();
    if !p.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    let Some(new) = without_value(&text, section, key) else {
        return Ok(None);
    };
    std::fs::write(&p, new).with_context(|| format!("writing {}", p.display()))?;
    Ok(Some(p))
}

fn is_header(l: &str) -> Option<String> {
    let t = strip_comment(l).trim();
    t.strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .map(|n| n.trim().to_ascii_lowercase())
}

fn is_setting(l: &str, key: &str) -> bool {
    strip_comment(l)
        .split_once('=')
        .is_some_and(|(k, _)| unquote(k.trim()).eq_ignore_ascii_case(key))
}

/// The text without `key`'s line in `[section]`, or `None` if it isn't set there.
fn without_value(text: &str, section: &str, key: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| is_header(l).as_deref() == Some(section))?;
    let end = (start + 1..lines.len())
        .find(|&i| is_header(lines[i]).is_some())
        .unwrap_or(lines.len());
    let i = (start + 1..end).find(|&i| is_setting(lines[i], key))?;
    let mut out: Vec<&str> = lines;
    out.remove(i);
    let mut out = out.join("\n");
    out.push('\n');
    Some(out)
}

/// The text with `key = "value"` set in `[section]`: replacing the key's line, else added
/// after the section's last setting or comment, else in a new section at the end.
fn with_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = \"{}\"", value.replace('"', "'"));
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let header = is_header;
    let Some(start) = lines
        .iter()
        .position(|l| header(l).as_deref() == Some(section))
    else {
        let mut out = text.trim_end().to_string();
        out.push_str(&format!("\n\n[{section}]\n{line}\n"));
        return out;
    };
    let end = (start + 1..lines.len())
        .find(|&i| header(&lines[i]).is_some())
        .unwrap_or(lines.len());
    let is_key = |l: &str| is_setting(l, key);
    if let Some(i) = (start + 1..end).find(|&i| is_key(&lines[i])) {
        lines[i] = line;
    } else {
        let last = (start + 1..end)
            .rev()
            .find(|&i| !lines[i].trim().is_empty())
            .unwrap_or(start);
        lines.insert(last + 1, line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    s.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(s)
        .to_string()
}

/// Looks a voice up in a [substitute]-style list; bank 0/0 counts as plain General MIDI.
fn find(list: &[(Voice, Voice)], from: Voice) -> Option<Voice> {
    let from = match from.bank {
        Some((0, 0)) => Voice::gm(from.program),
        _ => from,
    };
    list.iter().find(|(f, _)| *f == from).map(|(_, v)| *v)
}

impl Config {
    /// A voice name from [voices], if defined.
    pub fn voice(&self, name: &str) -> Option<Voice> {
        let n = name.trim().to_ascii_lowercase();
        self.voices.iter().find(|(k, _)| *k == n).map(|(_, v)| *v)
    }

    /// The substitute for a General MIDI program when playing, if any.
    pub fn substitute_for(&self, program: u8) -> Option<Voice> {
        self.substitute_voice(Voice::gm(program))
    }

    /// The substitute for any voice (a General MIDI program or a bank voice), if any.
    pub fn substitute_voice(&self, from: Voice) -> Option<Voice> {
        find(&self.substitute, from)
    }

    /// The voice for a solo line asked to play `from`, if [solo] has one.
    pub fn solo_voice(&self, from: Voice) -> Option<Voice> {
        find(&self.solo, from)
    }

    /// These settings without the keyboard's own ones (`[substitute]`, `[solo]`, `[effects]`):
    /// for the built-in synth, which plays standard General MIDI.
    pub fn without_keyboard(&self) -> Config {
        Config {
            substitute: Vec::new(),
            solo: Vec::new(),
            effects: Default::default(),
            to_keyboard: false,
            ..self.clone()
        }
    }

    /// These settings for playing to a MIDI device (a keyboard): as they are, and a song's
    /// bank voices the keyboard isn't known to have play as their General MIDI program.
    pub fn for_keyboard(&self) -> Config {
        Config {
            to_keyboard: true,
            ..self.clone()
        }
    }

    /// Whether a bank voice a song asks for goes to the keyboard as its General MIDI program
    /// instead. Kept: with `song_banks = "as-written"`, and a voice this file uses itself
    /// ([voices], or a voice put in place by [substitute] or [solo]), which the keyboard has.
    pub fn bank_falls_back(&self, asked: Voice) -> bool {
        let known = |v: &Voice| v.bank == asked.bank && v.program == asked.program;
        self.to_keyboard
            && !self.song_banks_as_written
            && asked.bank.is_some_and(|b| b != (0, 0))
            && !self.voices.iter().any(|(_, v)| known(v))
            && !self
                .substitute
                .iter()
                .chain(&self.solo)
                .any(|(_, v)| known(v))
    }

    /// Lines describing the settings, for `mpp config`.
    pub fn describe(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (k, v) in &self.voices {
            out.push(format!("-i {k} → {}", v.describe()));
        }
        for (f, v) in &self.substitute {
            let from = match f.bank {
                None => format!("{} ({})", gm::name(f.program), f.program + 1),
                Some(_) => f.describe(),
            };
            out.push(format!("when playing, {from} → {}", v.describe()));
        }
        for (f, v) in &self.solo {
            let from = match f.bank {
                None => format!("{} ({})", gm::name(f.program), f.program + 1),
                Some(_) => f.describe(),
            };
            out.push(format!(
                "when playing a solo line, {from} → {}",
                v.describe()
            ));
        }
        if !self.effects.is_empty() {
            out.push(format!(
                "when playing, effects: {}",
                self.effects.describe()
            ));
        }
        if let Some(p) = &self.port {
            out.push(format!("default port: {p}"));
        }
        if let Some(r) = &self.rules {
            out.push(format!("with --pianist or --live, rules: {r}"));
        }
        if let Some(f) = &self.soundfont {
            out.push(format!("built-in synth's SoundFont: {f}"));
        }
        if let Some(f) = &self.soundfont_folder {
            out.push(format!("SoundFont folder: {}", f.display()));
        }
        if let Some(u) = &self.update_url {
            out.push(format!("checks for updates at: {u}"));
        }
        if self.check_updates_on_startup == Some(false) {
            out.push("the app doesn't check for updates when it starts".into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_config_format() {
        let c = parse(
            r#"
# comment
[voices]
piano = "0/112/1"   # the DGX grand
"Bright" = 0/112/2
strings = violin

[substitute]
1 = "0/112/1"
Violin = "0/112/41"
"0/1/1" = "0/112/1"

[defaults]
port = "DGX # not a comment"
"#,
        )
        .unwrap();
        assert_eq!(
            c.voice("Piano"),
            Some(Voice {
                bank: Some((0, 112)),
                program: 0
            })
        );
        assert_eq!(
            c.voice("bright"),
            Some(Voice {
                bank: Some((0, 112)),
                program: 1
            })
        );
        assert_eq!(c.voice("strings"), Some(Voice::gm(40)));
        assert_eq!(c.voice("organ"), None);
        assert_eq!(
            c.substitute_for(0),
            Some(Voice {
                bank: Some((0, 112)),
                program: 0
            })
        );
        assert_eq!(
            c.substitute_for(40),
            Some(Voice {
                bank: Some((0, 112)),
                program: 40
            })
        );
        assert_eq!(c.port.as_deref(), Some("DGX # not a comment"));
        // Rules are checked when the file is read.
        let r = parse("[defaults]\nrules = \"pianist:hand-balance,ostinato\"").unwrap();
        assert_eq!(r.rules.as_deref(), Some("pianist:hand-balance,ostinato"));
        assert!(parse("[defaults]\nrules = \"kazoo\"").is_err());
        let solo = parse("[solo]\nflute = \"0/114/74\"\n").unwrap();
        assert_eq!(
            solo.solo_voice(Voice {
                bank: Some((0, 0)),
                program: 73
            }),
            Some(Voice {
                bank: Some((0, 114)),
                program: 73
            })
        );
        assert_eq!(solo.substitute_for(73), None);
        assert_eq!(
            c.substitute_voice(Voice {
                bank: Some((0, 1)),
                program: 0
            }),
            Some(Voice {
                bank: Some((0, 112)),
                program: 0
            })
        );
        assert_eq!(
            c.substitute_voice(Voice {
                bank: Some((0, 0)),
                program: 0
            }),
            c.substitute_for(0)
        );
        assert_eq!(
            c.substitute_voice(Voice {
                bank: Some((0, 2)),
                program: 0
            }),
            None
        );
        assert_eq!(c.describe().len(), 7);
        assert!(parse("[colours]\n").is_err());
        assert!(parse("piano = 1\n").is_err());
        assert!(parse("[voices]\npiano = 0/112\n").is_err());
        assert!(parse("[substitute]\nkazoo = 1\n").is_err());
        assert_eq!(parse(TEMPLATE).unwrap(), Config::default());
    }

    #[test]
    fn soundfont_settings_are_read_and_set_in_place() {
        let c = parse("[soundfont]\ndefault = \"Mine\"\nfolder = \"/x/fonts\"\n").unwrap();
        assert_eq!(c.soundfont.as_deref(), Some("Mine"));
        assert_eq!(c.soundfont_folder, Some(PathBuf::from("/x/fonts")));
        assert!(parse("[soundfont]\ncolour = \"x\"\n").is_err());
        let u = parse("[updates]\nurl = \"https://x/latest\"\ncheck_on_startup = false\n").unwrap();
        assert_eq!(u.update_url.as_deref(), Some("https://x/latest"));
        assert_eq!(u.check_updates_on_startup, Some(false));
        assert_eq!(parse(TEMPLATE).unwrap().check_updates_on_startup, None);
        assert!(parse("[updates]\ncheck_on_startup = \"maybe\"\n").is_err());
        // An older file without the section gets one when the app changes the setting.
        let added = with_value(
            "[defaults]\nport = \"DGX\"\n",
            "updates",
            "check_on_startup",
            "false",
        );
        assert_eq!(parse(&added).unwrap().check_updates_on_startup, Some(false));

        // Replaces the setting, keeping comments and other sections.
        let text =
            "[defaults]\nport = \"DGX\"\n\n[soundfont]\n# a comment\ndefault = \"Old\"  # note\n";
        let new = with_value(text, "soundfont", "default", "New");
        assert!(new.contains("port = \"DGX\"") && new.contains("# a comment"));
        assert_eq!(parse(&new).unwrap().soundfont.as_deref(), Some("New"));
        assert!(!new.contains("Old"));
        // Adds it to the template's commented-out section.
        let new = with_value(TEMPLATE, "soundfont", "default", "MuseScore_General");
        assert_eq!(
            parse(&new).unwrap().soundfont.as_deref(),
            Some("MuseScore_General")
        );
        let after = new.split("[soundfont]").nth(1).unwrap();
        assert!(after.contains("default = \"MuseScore_General\""));
        // Adds a section when there isn't one.
        let new = with_value("[voices]\npiano = \"1\"\n", "soundfont", "default", "A");
        assert_eq!(parse(&new).unwrap().soundfont.as_deref(), Some("A"));
        assert_eq!(parse(&new).unwrap().voices.len(), 1);
        // And removes it again, leaving the rest.
        let text = "[defaults]\n# the port\nport = \"DGX\"\nrules = \"+weight\"\n";
        let new = without_value(text, "defaults", "port").unwrap();
        assert_eq!(new, "[defaults]\n# the port\nrules = \"+weight\"\n");
        assert_eq!(without_value(&new, "defaults", "port"), None);
        assert_eq!(
            without_value(TEMPLATE, "defaults", "port"),
            None,
            "commented out"
        );
    }
}
