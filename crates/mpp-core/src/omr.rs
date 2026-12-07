// SPDX-License-Identifier: GPL-3.0-or-later
//! Optical music recognition: turning sheet music (PDF, photos, scans) into MusicXML with an
//! open-source engine installed on this computer.
//!
//! The engines run as separate programs, so their licences (Audiveris is AGPL-3.0) don't affect
//! this one, and each can be installed and updated on its own:
//!
//! | Engine    | Best for                          | Reads                     |
//! |-----------|-----------------------------------|---------------------------|
//! | Audiveris | Printed scores, PDFs, clean scans | PDF, PNG, JPEG, TIFF, BMP |
//! | homr      | Phone photos of printed music     | images                    |
//! | oemer     | Phone photos and skewed scans     | images                    |
//!
//! Other formats (HEIC from iPhones, WebP, GIF, and PDF for the photo engines) are converted
//! first with tools found on the system (`sips` on macOS, ImageMagick, poppler's `pdftoppm`).

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Audiveris,
    Homr,
    Oemer,
}

pub const ALL: [Engine; 3] = [Engine::Audiveris, Engine::Homr, Engine::Oemer];

impl std::str::FromStr for Engine {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "audiveris" => Ok(Engine::Audiveris),
            "homr" => Ok(Engine::Homr),
            "oemer" => Ok(Engine::Oemer),
            _ => Err(format!(
                "unknown engine \"{s}\"; use audiveris, homr or oemer"
            )),
        }
    }
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Audiveris => "Audiveris",
            Engine::Homr => "homr",
            Engine::Oemer => "oemer",
        }
    }

    fn env_var(self) -> &'static str {
        match self {
            Engine::Audiveris => "MPP_AUDIVERIS",
            Engine::Homr => "MPP_HOMR",
            Engine::Oemer => "MPP_OEMER",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Engine::Audiveris => "printed scores, PDFs and scans; most complete (AGPL-3.0, Java)",
            Engine::Homr => "phone photos of printed music (Python)",
            Engine::Oemer => "phone photos and skewed scans (Python)",
        }
    }

    pub fn install_hint(self) -> &'static str {
        match self {
            Engine::Audiveris => {
                "Download the installer for your system from https://github.com/Audiveris/audiveris/releases \
                 (macOS .dmg, Windows .msi, Linux .deb or Flatpak). If it's installed somewhere unusual, set \
                 MPP_AUDIVERIS to the program's path."
            }
            Engine::Homr => {
                "Needs Python 3.10–3.13 (its onnxruntime dependency lags new Python releases): \
                 `pipx install \"homr[cpu]\"` or `uv tool install \"homr[cpu]\"`. See https://github.com/liebharc/homr. \
                 Or set MPP_HOMR to the command that runs it."
            }
            Engine::Oemer => {
                "Needs Python 3.8 or later: `pipx install oemer` (or `pip install oemer`). See \
                 https://github.com/BreezeWhite/oemer. Or set MPP_OEMER to the command that runs it."
            }
        }
    }

    /// Whether the engine reads PDFs itself.
    fn reads_pdf(self) -> bool {
        self == Engine::Audiveris
    }

    /// The command that runs this engine, if it's installed.
    pub fn command(self) -> Option<Vec<String>> {
        if let Ok(v) = std::env::var(self.env_var()) {
            let v = v.trim();
            if !v.is_empty() {
                // A full path (which may contain spaces) or a command with arguments.
                if Path::new(v).exists() {
                    return Some(vec![v.to_string()]);
                }
                return Some(v.split_whitespace().map(str::to_string).collect());
            }
        }
        let names: &[&str] = match self {
            Engine::Audiveris => &["audiveris", "Audiveris"],
            Engine::Homr => &["homr"],
            Engine::Oemer => &["oemer"],
        };
        for n in names {
            if let Some(p) = which(n) {
                return Some(vec![p.to_string_lossy().into_owned()]);
            }
        }
        let home = home_dir();
        let mut candidates: Vec<PathBuf> = Vec::new();
        match self {
            Engine::Audiveris => {
                candidates.push("/Applications/Audiveris.app/Contents/MacOS/Audiveris".into());
                candidates.push(home.join("Applications/Audiveris.app/Contents/MacOS/Audiveris"));
                candidates.push("/opt/audiveris/bin/Audiveris".into());
                candidates.push("/opt/audiveris/bin/audiveris".into());
                for base in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
                    if let Ok(b) = std::env::var(base) {
                        candidates.push(Path::new(&b).join("Audiveris").join("Audiveris.exe"));
                        candidates.push(
                            Path::new(&b)
                                .join("Audiveris")
                                .join("bin")
                                .join("Audiveris.bat"),
                        );
                    }
                }
            }
            Engine::Homr | Engine::Oemer => {
                let n = if self == Engine::Homr {
                    "homr"
                } else {
                    "oemer"
                };
                candidates.push(home.join(".local/bin").join(n));
                if let Ok(b) = std::env::var("APPDATA") {
                    candidates.push(
                        Path::new(&b)
                            .join("Python")
                            .join("Scripts")
                            .join(format!("{n}.exe")),
                    );
                }
                candidates.push(home.join(".local/pipx/venvs").join(n).join("bin").join(n));
            }
        }
        candidates
            .into_iter()
            .find(|p| p.is_file())
            .map(|p| vec![p.to_string_lossy().into_owned()])
    }
}

/// The first installed engine, preferring Audiveris for PDFs and the photo engines for photos.
pub fn choose_engine(inputs: &[PathBuf]) -> Result<Engine> {
    let any_photo = inputs
        .iter()
        .any(|p| matches!(kind(p), Kind::Heic | Kind::Image | Kind::OtherImage));
    let preference: [Engine; 3] = if any_photo && !inputs.iter().any(|p| kind(p) == Kind::Pdf) {
        [Engine::Homr, Engine::Audiveris, Engine::Oemer]
    } else {
        [Engine::Audiveris, Engine::Homr, Engine::Oemer]
    };
    preference
        .into_iter()
        .find(|e| e.command().is_some())
        .ok_or_else(|| {
            anyhow!(
                "no sheet-music recognition engine is installed. Install one of these:\n{}",
                ALL.iter()
                    .map(|e| format!(
                        "  • {} — {}\n    {}",
                        e.name(),
                        e.description(),
                        e.install_hint()
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pdf,
    /// Read directly by every engine.
    Image,
    Heic,
    /// Other images that are converted to PNG first.
    OtherImage,
    Unknown,
}

fn kind(p: &Path) -> Kind {
    match p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "pdf" => Kind::Pdf,
        "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp" => Kind::Image,
        "heic" | "heif" => Kind::Heic,
        "webp" | "gif" | "avif" => Kind::OtherImage,
        _ => Kind::Unknown,
    }
}

pub const SHEET_EXTENSIONS: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "tif", "tiff", "bmp", "heic", "heif", "webp", "gif", "avif",
];

#[derive(Debug, Clone)]
pub struct RecognizeOptions {
    pub engine: Option<Engine>,
    /// Folder for intermediate files.
    pub work_dir: PathBuf,
    /// Show the engine's own output.
    pub verbose: bool,
}

#[derive(Debug, Clone)]
pub struct Recognition {
    pub engine: Engine,
    /// MusicXML files in page order.
    pub musicxml: Vec<PathBuf>,
}

/// Recognises the given pages, in order, and returns MusicXML files.
pub fn recognize(inputs: &[PathBuf], options: &RecognizeOptions) -> Result<Recognition> {
    if inputs.is_empty() {
        bail!("no sheet music given");
    }
    for p in inputs {
        if !p.is_file() {
            bail!("{} doesn't exist", p.display());
        }
        if kind(p) == Kind::Unknown {
            bail!(
                "{} isn't a PDF or image ({})",
                p.display(),
                SHEET_EXTENSIONS.join(", ")
            );
        }
    }
    let engine = match options.engine {
        Some(e) => e,
        None => choose_engine(inputs)?,
    };
    let cmd = engine.command().ok_or_else(|| {
        anyhow!(
            "{} isn't installed. {}",
            engine.name(),
            engine.install_hint()
        )
    })?;
    std::fs::create_dir_all(&options.work_dir)?;

    // Prepare pages in a form the engine reads.
    let mut pages = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        let k = kind(input);
        match k {
            Kind::Pdf if engine.reads_pdf() => pages.push(input.clone()),
            Kind::Pdf => pages.extend(pdf_to_pngs(
                input,
                &options.work_dir.join(format!("input-{:02}", i + 1)),
            )?),
            Kind::Image => pages.push(input.clone()),
            Kind::Heic | Kind::OtherImage => {
                let out = options.work_dir.join(format!("input-{:02}.png", i + 1));
                to_png(input, &out)?;
                pages.push(out);
            }
            Kind::Unknown => unreachable!(),
        }
    }

    let mut musicxml = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        let out_dir =
            options
                .work_dir
                .join(format!("{}-{:02}", engine.name().to_lowercase(), i + 1));
        let _ = std::fs::remove_dir_all(&out_dir);
        std::fs::create_dir_all(&out_dir)?;
        let mut c = Command::new(&cmd[0]);
        c.args(&cmd[1..]);
        match engine {
            Engine::Audiveris => {
                c.args(["-batch", "-export", "-output"])
                    .arg(&out_dir)
                    .arg("--")
                    .arg(page);
            }
            Engine::Homr => {
                // homr writes the MusicXML next to the image, so work on a copy.
                let ext = page.extension().and_then(|e| e.to_str()).unwrap_or("png");
                let copy = out_dir.join(format!("page.{ext}"));
                std::fs::copy(page, &copy)
                    .with_context(|| format!("copying {}", page.display()))?;
                c.arg(&copy);
            }
            Engine::Oemer => {
                c.arg(page).arg("-o").arg(&out_dir);
            }
        }
        run(&mut c, engine.name(), options.verbose)?;
        let mut found = find_musicxml(&out_dir);
        if found.is_empty() {
            bail!(
                "{} didn't recognise any music in {}. Try a sharper, straighter, well-lit image, or another engine with --engine",
                engine.name(),
                page.display()
            );
        }
        musicxml.append(&mut found);
    }
    Ok(Recognition { engine, musicxml })
}

fn run(c: &mut Command, what: &str, verbose: bool) -> Result<()> {
    if verbose {
        c.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    } else {
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let out = c.output().with_context(|| format!("starting {what}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err
            .lines()
            .rev()
            .take(15)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        bail!(
            "{what} failed ({}){}",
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

fn find_musicxml(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if crate::musicxml::is_musicxml_path(&p) {
                out.push(p);
            }
        }
    }
    out.sort_by(|a, b| crate::playlist::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    out
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or(".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|e| e.to_lowercase())
            .chain([String::new()])
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let p = dir.join(format!("{name}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Converts an image (HEIC, WebP...) to PNG.
fn to_png(input: &Path, out: &Path) -> Result<()> {
    if cfg!(target_os = "macos") && which("sips").is_some() {
        let mut c = Command::new("sips");
        c.args(["-s", "format", "png"])
            .arg(input)
            .arg("--out")
            .arg(out);
        return run(&mut c, "sips", false);
    }
    if let Some(m) = which("magick") {
        return run(Command::new(m).arg(input).arg(out), "ImageMagick", false);
    }
    if kind(input) == Kind::Heic
        && let Some(h) = which("heif-convert").or_else(|| which("heif-dec"))
    {
        return run(Command::new(h).arg(input).arg(out), "heif-convert", false);
    }
    if let Some(c) = which("convert") {
        return run(Command::new(c).arg(input).arg(out), "ImageMagick", false);
    }
    bail!(
        "can't convert {} to PNG: install ImageMagick (https://imagemagick.org){}, or convert it to PNG or JPEG yourself",
        input.display(),
        if kind(input) == Kind::Heic {
            " or libheif (heif-convert)"
        } else {
            ""
        }
    )
}

/// Renders each PDF page to a 300 dpi PNG.
fn pdf_to_pngs(input: &Path, dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    if let Some(p) = which("pdftoppm") {
        run(
            Command::new(p)
                .args(["-r", "300", "-png"])
                .arg(input)
                .arg(dir.join("page")),
            "pdftoppm",
            false,
        )?;
    } else if let Some(m) = which("mutool") {
        run(
            Command::new(m)
                .args(["draw", "-r", "300", "-o"])
                .arg(dir.join("page-%03d.png"))
                .arg(input),
            "mutool",
            false,
        )?;
    } else if let Some(m) = which("magick") {
        run(
            Command::new(m)
                .args(["-density", "300"])
                .arg(input)
                .arg(dir.join("page-%03d.png")),
            "ImageMagick",
            false,
        )?;
    } else {
        bail!(
            "the photo engines can't read PDFs, and no PDF tool was found to split it into images. \
             Install Audiveris (reads PDFs directly), or poppler (`brew install poppler`, `apt install poppler-utils`)"
        );
    }
    let mut pages: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    pages.sort_by(|a, b| crate::playlist::natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    if pages.is_empty() {
        bail!("{} has no pages", input.display());
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_names() {
        assert_eq!(kind(Path::new("a.PDF")), Kind::Pdf);
        assert_eq!(kind(Path::new("IMG_0001.HEIC")), Kind::Heic);
        assert_eq!(kind(Path::new("x.jpeg")), Kind::Image);
        assert_eq!(kind(Path::new("x.doc")), Kind::Unknown);
        assert_eq!("Audiveris".parse::<Engine>(), Ok(Engine::Audiveris));
        assert!("tesseract".parse::<Engine>().is_err());
    }

    // A shell script stands in for homr, so this runs where shell scripts do.
    #[cfg(unix)]
    #[test]
    fn fake_engine_end_to_end() {
        // A stand-in "homr" that writes a MusicXML file next to the image, as homr does.
        let dir = std::env::temp_dir().join(format!("mpp-omr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-homr.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nout=\"${1%.*}.musicxml\"\ncat > \"$out\" <<'X'\n<score-partwise><part-list><score-part id=\"P1\"><part-name>Music</part-name></score-part></part-list><part id=\"P1\"><measure number=\"1\"><attributes><divisions>1</divisions></attributes><note><pitch><step>A</step><octave>4</octave></pitch><duration>4</duration></note></measure></part></score-partwise>\nX\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let img = dir.join("sheet.png");
        std::fs::write(&img, b"not really a png").unwrap();
        // SAFETY: tests in this module don't read MPP_HOMR concurrently.
        unsafe { std::env::set_var("MPP_HOMR", &script) };
        let r = recognize(
            &[img],
            &RecognizeOptions {
                engine: Some(Engine::Homr),
                work_dir: dir.join("work"),
                verbose: false,
            },
        )
        .unwrap();
        unsafe { std::env::remove_var("MPP_HOMR") };
        assert_eq!(r.musicxml.len(), 1);
        let c = crate::musicxml::convert_files(&r.musicxml, &Default::default()).unwrap();
        assert_eq!(c.notes, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
