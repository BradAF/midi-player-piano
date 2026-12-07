// SPDX-License-Identifier: GPL-3.0-or-later
//! SoundFonts for the built-in synth ([`crate::synth`]): finding them, choosing one and
//! installing them (`mpp soundfont`).
//!
//! SoundFonts are looked for in the install folder (`[soundfont] folder` in the config file,
//! else a `soundfonts` folder next to it) and in the usual system places. The one used is
//! `--soundfont`, else `[soundfont] default`, else the only one there is.

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::config::{Config, expand_home};

/// A SoundFont `mpp soundfont install` can download.
pub struct Download {
    /// The name to install it by.
    pub name: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    pub license: &'static str,
    pub about: &'static str,
}

/// The SoundFonts offered for download. Each is freely redistributable and checked against
/// its known checksum after downloading.
pub const DOWNLOADS: &[Download] = &[Download {
    name: "musescore-general",
    file: "MuseScore_General.sf2",
    url: "https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/MuseScore_General.sf2",
    sha256: "ee51d2c4b1525e70f19a45909c4fd7a2e26d91d115fa89dbf5a6bc413d8b9bf3",
    bytes: 215_614_036,
    license: "MIT",
    about: "MuseScore's General MIDI set (based on FluidR3): all 128 instruments and drum kits",
}];

/// The SoundFont installed when none is named.
pub const DEFAULT_DOWNLOAD: &str = "musescore-general";

/// A SoundFont found on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The file name without `.sf2`.
    pub name: String,
    pub path: PathBuf,
    /// In the install folder (so `mpp soundfont remove` can delete it).
    pub installed: bool,
    /// A format the synth reads: `.sf2`, or compressed `.sf3`.
    pub usable: bool,
}

/// Where `mpp soundfont install` saves SoundFonts.
pub fn folder(config: &Config) -> PathBuf {
    match &config.soundfont_folder {
        Some(f) => f.clone(),
        None => crate::config::path()
            .parent()
            .map(|p| p.join("soundfonts"))
            .unwrap_or_else(|| PathBuf::from("soundfonts")),
    }
}

/// Other places SoundFonts are commonly kept.
pub fn system_folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        out.push(expand_home("~/Library/Audio/Sounds/Banks"));
        out.push(PathBuf::from("/Library/Audio/Sounds/Banks"));
    } else if cfg!(windows) {
        out.push(expand_home("~/SoundFonts"));
    } else {
        out.push(expand_home("~/.local/share/soundfonts"));
        out.push(PathBuf::from("/usr/share/soundfonts"));
        out.push(PathBuf::from("/usr/share/sounds/sf2"));
        out.push(PathBuf::from("/usr/local/share/soundfonts"));
    }
    out
}

/// Every SoundFont in the install folder and the system folders (and their subfolders).
pub fn find(config: &Config) -> Vec<Found> {
    let mine = folder(config);
    let mut out: Vec<Found> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut dirs = vec![(mine.clone(), true)];
    dirs.extend(system_folders().into_iter().map(|d| (d, false)));
    for (dir, installed) in dirs {
        let mut files = Vec::new();
        collect(&dir, 0, &mut files);
        files.sort();
        for path in files {
            let real = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !seen.insert(real) {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            out.push(Found {
                name: path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                installed,
                usable: ext == "sf2" || ext == "sf3",
                path,
            });
        }
    }
    out
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 2 {
                collect(&p, depth + 1, out);
            }
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("sf2") || e.eq_ignore_ascii_case("sf3"))
            && !p.to_string_lossy().ends_with(".part")
        {
            out.push(p);
        }
    }
}

/// Finds a SoundFont by name: a file, a download's name, or a found SoundFont's name (or a
/// unique part of it), ignoring case.
pub fn lookup(found: &[Found], name: &str) -> Result<PathBuf> {
    let as_path = expand_home(name);
    if as_path.is_file() {
        return Ok(as_path);
    }
    let want = name.trim().to_lowercase();
    let want = DOWNLOADS
        .iter()
        .find(|d| d.name == want)
        .map(|d| d.file.trim_end_matches(".sf2").to_lowercase())
        .unwrap_or(want);
    let want = want
        .trim_end_matches(".sf2")
        .trim_end_matches(".sf3")
        .to_string();
    let usable: Vec<&Found> = found.iter().filter(|f| f.usable).collect();
    if let Some(f) = usable.iter().find(|f| f.name.to_lowercase() == want) {
        return Ok(f.path.clone());
    }
    let hits: Vec<&&Found> = usable
        .iter()
        .filter(|f| f.name.to_lowercase().contains(&want))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.path.clone()),
        [] => {
            let names: Vec<&str> = usable.iter().map(|f| f.name.as_str()).collect();
            if names.is_empty() {
                bail!(
                    "no SoundFont called \"{name}\": none is installed. Run `mpp soundfont install` to download one"
                )
            }
            bail!(
                "no SoundFont called \"{name}\". Found: {} (`mpp soundfont list`)",
                names.join(", ")
            )
        }
        _ => bail!(
            "\"{name}\" matches several SoundFonts: {}; be more specific",
            hits.iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The SoundFont to use, and where that choice came from: `choice` (--soundfont), else the
/// config's default, else the only SoundFont there is.
pub fn resolve(config: &Config, choice: Option<&str>) -> Result<(PathBuf, &'static str)> {
    let found = find(config);
    if let Some(c) = choice {
        return Ok((lookup(&found, c)?, "--soundfont"));
    }
    if let Some(c) = &config.soundfont {
        let p = lookup(&found, c)
            .context("the config file's [soundfont] default; change it with `mpp soundfont set`")?;
        return Ok((p, "config file"));
    }
    let usable: Vec<&Found> = found.iter().filter(|f| f.usable).collect();
    let installed: Vec<&Found> = usable.iter().copied().filter(|f| f.installed).collect();
    match (installed.as_slice(), usable.as_slice()) {
        ([one], _) | ([], [one]) => Ok((one.path.clone(), "the only one installed")),
        (_, []) => {
            let d = &DOWNLOADS[0];
            bail!(
                "the built-in synth needs a SoundFont, and none is installed. Run `mpp soundfont install` to download {} ({} MB, {} license), or `mpp soundfont install <file.sf2>` to use your own",
                d.file,
                d.bytes / 1_000_000,
                d.license
            )
        }
        _ => bail!(
            "several SoundFonts found: {}. Choose one with `mpp soundfont set <name>`",
            usable
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// What `install` did.
pub enum Installed {
    New(PathBuf),
    Already(PathBuf),
}

/// Installs a SoundFont into the install folder: a download's name, a web address (https) or a
/// file on this computer. Downloads use `curl`, which shows its progress; `announce` is called
/// with the web address just before.
pub fn install(config: &Config, what: &str, announce: impl FnOnce(&str)) -> Result<Installed> {
    let dir = folder(config);
    let known = DOWNLOADS.iter().find(|d| {
        d.name.eq_ignore_ascii_case(what)
            || d.file.eq_ignore_ascii_case(what)
            || d.file.trim_end_matches(".sf2").eq_ignore_ascii_case(what)
    });
    let is_url = what.starts_with("https://") || what.starts_with("http://");
    if known.is_none() && !is_url {
        let src = expand_home(what);
        if !src.is_file() {
            bail!(
                "\"{what}\" isn't a SoundFont to download ({}), a web address or a file",
                DOWNLOADS
                    .iter()
                    .map(|d| d.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        crate::synth::load_font(&src)?;
        let dest = dir.join(src.file_name().unwrap());
        if dest.exists() {
            return Ok(Installed::Already(dest));
        }
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        std::fs::copy(&src, &dest).with_context(|| format!("copying to {}", dest.display()))?;
        return Ok(Installed::New(dest));
    }
    let (url, file) = match known {
        Some(d) => (d.url.to_string(), d.file.to_string()),
        None => {
            let last = what
                .split(['?', '#'])
                .next()
                .unwrap_or(what)
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let lower = last.to_ascii_lowercase();
            let file = if lower.ends_with(".sf2") || lower.ends_with(".sf3") {
                last
            } else {
                bail!("the web address should end in a .sf2 or .sf3 file's name");
            };
            (what.to_string(), file)
        }
    };
    let dest = dir.join(&file);
    if dest.exists() {
        match known {
            Some(d) if sha256_file(&dest)? != d.sha256 => {
                bail!(
                    "{} exists but isn't the expected file; remove it with `mpp soundfont remove {}` and try again",
                    dest.display(),
                    d.name
                )
            }
            _ => return Ok(Installed::Already(dest)),
        }
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let part = dir.join(format!("{file}.part"));
    announce(&url);
    let status = std::process::Command::new("curl")
        .args(["-fL", "--progress-bar", "--retry", "2", "-o"])
        .arg(&part)
        .arg(&url)
        .status()
        .map_err(|e| {
            anyhow!(
                "downloading needs curl ({e}). Download {url} yourself and run `mpp soundfont install <file>`"
            )
        })?;
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        bail!("downloading {url} failed");
    }
    let check = || -> Result<()> {
        if let Some(d) = known {
            if sha256_file(&part)? != d.sha256 {
                bail!("the download from {url} isn't the expected file (its checksum differs)");
            }
        } else {
            crate::synth::load_font(&part)?;
        }
        Ok(())
    };
    if let Err(e) = check() {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &dest).with_context(|| format!("saving {}", dest.display()))?;
    Ok(Installed::New(dest))
}

/// Deletes an installed SoundFont (only from the install folder). Returns its path.
pub fn remove(config: &Config, name: &str) -> Result<PathBuf> {
    let mine: Vec<Found> = find(config).into_iter().filter(|f| f.installed).collect();
    let path = lookup(&mine, name).map_err(|_| {
        anyhow!(
            "no installed SoundFont called \"{name}\" in {}",
            folder(config).display()
        )
    })?;
    if !mine.iter().any(|f| f.path == path) {
        bail!(
            "{} isn't in the install folder; only SoundFonts installed with `mpp soundfont install` can be removed",
            path.display()
        );
    }
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    Ok(path)
}

/// A file's SHA-256 checksum, in hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(names: &[&str]) -> Vec<Found> {
        names
            .iter()
            .map(|n| Found {
                name: n.to_string(),
                path: PathBuf::from(format!("/fonts/{n}.sf2")),
                installed: true,
                usable: true,
            })
            .collect()
    }

    #[test]
    fn soundfonts_are_found_by_name_download_name_or_part_of_it() {
        let f = found(&["MuseScore_General", "GeneralUser GS v1.471", "Piano"]);
        assert_eq!(
            lookup(&f, "musescore-general").unwrap(),
            PathBuf::from("/fonts/MuseScore_General.sf2")
        );
        assert_eq!(
            lookup(&f, "piano").unwrap(),
            PathBuf::from("/fonts/Piano.sf2")
        );
        assert_eq!(
            lookup(&f, "generaluser").unwrap(),
            PathBuf::from("/fonts/GeneralUser GS v1.471.sf2")
        );
        assert!(lookup(&f, "general").is_err(), "matches two");
        assert!(lookup(&f, "organ").is_err());
    }

    #[test]
    fn checksums_are_sha256() {
        let p = std::env::temp_dir().join(format!("mpp-sha-{}", std::process::id()));
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(&p);
    }
}
