// SPDX-License-Identifier: GPL-3.0-or-later
//! Building playlists from files, folders, M3U and CSV playlists.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

use crate::song::is_playable;

/// One entry in a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    /// Title from the playlist, if it gave one.
    pub title: Option<String>,
}

impl Item {
    pub fn display_title(&self) -> String {
        self.title.clone().unwrap_or_else(|| {
            self.path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Untitled")
                .to_string()
        })
    }
}

fn ext(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn is_playlist(path: &Path) -> bool {
    matches!(ext(path).as_str(), "m3u" | "m3u8" | "csv")
}

/// Expands files, folders and playlists into a list of songs, in the order given. Folders are
/// sorted by name (numbers in natural order: "2" before "10").
pub fn expand(inputs: &[PathBuf], recursive: bool) -> Result<Vec<Item>> {
    let mut out = Vec::new();
    for input in inputs {
        expand_one(input, recursive, &mut out, 0)?;
    }
    Ok(out)
}

fn expand_one(path: &Path, recursive: bool, out: &mut Vec<Item>, depth: usize) -> Result<()> {
    if depth > 8 {
        bail!("playlists nest too deeply at {}", path.display());
    }
    if path.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .with_context(|| format!("reading folder {}", path.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                !p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
            })
            .collect();
        entries.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        for e in entries {
            if e.is_dir() {
                if recursive {
                    expand_one(&e, recursive, out, depth + 1)?;
                }
            } else if is_playable(&e) {
                out.push(Item {
                    path: e,
                    title: None,
                });
            }
        }
        return Ok(());
    }
    if !path.exists() {
        bail!("{} doesn't exist", path.display());
    }
    match ext(path).as_str() {
        "m3u" | "m3u8" => {
            for item in read_m3u(path)? {
                push_entry(item, recursive, out, depth)?;
            }
        }
        "csv" => {
            for item in read_csv(path)? {
                push_entry(item, recursive, out, depth)?;
            }
        }
        _ if is_playable(path) => out.push(Item {
            path: path.to_path_buf(),
            title: None,
        }),
        _ => bail!("{} isn't a MIDI, MusicXML or playlist file", path.display()),
    }
    Ok(())
}

fn push_entry(item: Item, recursive: bool, out: &mut Vec<Item>, depth: usize) -> Result<()> {
    if item.path.is_dir() || is_playlist(&item.path) {
        expand_one(&item.path, recursive, out, depth + 1)
    } else if item.path.exists() {
        out.push(item);
        Ok(())
    } else {
        bail!("playlist entry {} doesn't exist", item.path.display())
    }
}

/// Resolves a playlist entry relative to the playlist's folder.
fn resolve(base: &Path, entry: &str) -> PathBuf {
    let entry = entry.trim();
    let entry = entry.strip_prefix("file://").unwrap_or(entry);
    let p = if let Some(rest) = entry.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(rest)
    } else {
        PathBuf::from(entry)
    };
    if p.is_absolute() { p } else { base.join(p) }
}

/// Reads an M3U playlist: one path per line; `#EXTINF:<seconds>,<title>` sets the next title.
pub fn read_m3u(path: &Path) -> Result<Vec<Item>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut out = Vec::new();
    let mut title = None;
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            title = info
                .split_once(',')
                .map(|(_, t)| t.trim().to_string())
                .filter(|t| !t.is_empty());
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        out.push(Item {
            path: resolve(base, line),
            title: title.take(),
        });
    }
    Ok(out)
}

/// Reads a CSV playlist. With a header row, the path comes from a column named `path`, `file`
/// or `filename`, and the title from `title` or `name`; without one, the first column is the
/// path and the second (if any) the title.
pub fn read_csv(path: &Path) -> Result<Vec<Item>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut rows = text
        .lines()
        .map(|l| l.trim_start_matches('\u{feff}'))
        .filter(|l| !l.trim().is_empty())
        .map(split_csv_line);
    let Some(first) = rows.next() else {
        return Ok(Vec::new());
    };
    let lower: Vec<String> = first.iter().map(|c| c.trim().to_lowercase()).collect();
    let path_col = lower
        .iter()
        .position(|c| matches!(c.as_str(), "path" | "file" | "filename" | "file name"));
    let title_col = lower
        .iter()
        .position(|c| matches!(c.as_str(), "title" | "name" | "song"));
    let (pc, tc, data): (usize, Option<usize>, Vec<Vec<String>>) = match path_col {
        Some(pc) => (pc, title_col, rows.collect()),
        None => (0, Some(1), std::iter::once(first).chain(rows).collect()),
    };
    Ok(data
        .into_iter()
        .filter_map(|row| {
            let p = row.get(pc)?.trim().to_string();
            if p.is_empty() || p.starts_with('#') {
                return None;
            }
            let title = tc
                .and_then(|t| row.get(t))
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty());
            Some(Item {
                path: resolve(base, &p),
                title,
            })
        })
        .collect())
}

/// Splits one CSV line, honouring double quotes ("" is a literal quote).
fn split_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Writes an M3U playlist with paths relative to the playlist where possible.
pub fn write_m3u(path: &Path, items: &[Item]) -> Result<()> {
    let base = path.parent().unwrap_or(Path::new("."));
    let base = std::fs::canonicalize(base).unwrap_or(base.to_path_buf());
    let mut text = String::from("#EXTM3U\n");
    for item in items {
        let abs = std::fs::canonicalize(&item.path).unwrap_or(item.path.clone());
        let rel = abs
            .strip_prefix(&base)
            .map(Path::to_path_buf)
            .unwrap_or(abs);
        text.push_str(&format!(
            "#EXTINF:-1,{}\n{}\n",
            item.display_title(),
            rel.display()
        ));
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Compares strings with runs of digits compared by value, case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then(ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Shuffles in place with a simple time-seeded generator (no extra dependency needed).
pub fn shuffle(items: &mut [Item]) {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        | 1;
    for i in (1..items.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        items.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mpp-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["Song 10.mid", "song 2.mid", "Song 1.mid"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["Song 1.mid", "song 2.mid", "Song 10.mid"]);
    }

    #[test]
    fn folder_m3u_and_csv() {
        let d = temp_dir("playlist");
        for f in ["b 10.mid", "b 2.mid", "notes.txt", "score.musicxml"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        std::fs::create_dir(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/c.mid"), b"x").unwrap();

        let items = expand(std::slice::from_ref(&d), false).unwrap();
        let names: Vec<String> = items
            .iter()
            .map(|i| i.path.file_name().unwrap().to_string_lossy().into())
            .collect();
        assert_eq!(names, ["b 2.mid", "b 10.mid", "score.musicxml"]);
        assert_eq!(expand(std::slice::from_ref(&d), true).unwrap().len(), 4);

        std::fs::write(
            d.join("list.m3u"),
            "#EXTM3U\n#EXTINF:12,Second song\nb 10.mid\n# comment\nsub/c.mid\n",
        )
        .unwrap();
        let items = expand(&[d.join("list.m3u")], false).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title.as_deref(), Some("Second song"));
        assert_eq!(items[1].path, d.join("sub/c.mid"));

        std::fs::write(
            d.join("list.csv"),
            "Title,Path\n\"Hello, world\",b 2.mid\n,sub/c.mid\n",
        )
        .unwrap();
        let items = expand(&[d.join("list.csv")], false).unwrap();
        assert_eq!(items[0].title.as_deref(), Some("Hello, world"));
        assert_eq!(items[0].path, d.join("b 2.mid"));
        assert_eq!(items[1].title, None);

        std::fs::write(d.join("bare.csv"), "b 10.mid,Ten\n").unwrap();
        assert_eq!(
            expand(&[d.join("bare.csv")], false).unwrap()[0]
                .title
                .as_deref(),
            Some("Ten")
        );

        std::fs::write(d.join("missing.m3u"), "nope.mid\n").unwrap();
        assert!(expand(&[d.join("missing.m3u")], false).is_err());

        write_m3u(
            &d.join("out.m3u"),
            &expand(&[d.join("list.csv")], false).unwrap(),
        )
        .unwrap();
        assert_eq!(expand(&[d.join("out.m3u")], false).unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }
}
