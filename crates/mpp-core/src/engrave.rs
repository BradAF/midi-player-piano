// SPDX-License-Identifier: GPL-3.0-or-later
//! Printing sheet music as PDF (and other conversions) with MuseScore, the free notation app,
//! run as a separate program.

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const INSTALL_HINT: &str = "Install MuseScore (free) from https://musescore.org. If it's installed somewhere unusual, \
     set MPP_MUSESCORE to the program's path.";

/// The MuseScore program, if installed.
pub fn musescore() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("MPP_MUSESCORE") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    for name in [
        "mscore",
        "mscore4",
        "musescore",
        "musescore4",
        "MuseScore4",
        "mscore3",
        "MuseScore3",
        "mscore4portable",
    ] {
        if let Some(p) = crate::omr::which(name) {
            return Some(p);
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for app in [
        "MuseScore 4.app",
        "MuseScore 3.app",
        "MuseScore Studio 4.app",
        "MuseScore Studio.app",
    ] {
        candidates.push(
            Path::new("/Applications")
                .join(app)
                .join("Contents/MacOS/mscore"),
        );
        candidates.push(
            home.join("Applications")
                .join(app)
                .join("Contents/MacOS/mscore"),
        );
    }
    for base in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(b) = std::env::var(base) {
            candidates.push(
                Path::new(&b)
                    .join("MuseScore 4")
                    .join("bin")
                    .join("MuseScore4.exe"),
            );
            candidates.push(
                Path::new(&b)
                    .join("MuseScore 3")
                    .join("bin")
                    .join("MuseScore3.exe"),
            );
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Converts `input` (MusicXML, MIDI...) to `output`; the type follows the output's extension
/// (`.pdf`, `.png`, `.musicxml`, `.mxl`, `.mid`, `.mscz`).
pub fn export(input: &Path, output: &Path) -> Result<()> {
    let ms = musescore()
        .ok_or_else(|| anyhow!("printing sheet music needs MuseScore. {INSTALL_HINT}"))?;
    let mut cmd = Command::new(&ms);
    cmd.arg("-o").arg(output).arg(input);
    if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
        cmd.env("QT_QPA_PLATFORM", "offscreen"); // no screen: run without a window
    }
    let out = cmd
        .output()
        .with_context(|| format!("starting {}", ms.display()))?;
    if !out.status.success() || !output.exists() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(10)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        bail!(
            "MuseScore couldn't create {} ({}){}",
            output.display(),
            out.status,
            if tail.is_empty() {
                String::new()
            } else {
                format!(":\n{}", tail.join("\n"))
            }
        );
    }
    Ok(())
}
