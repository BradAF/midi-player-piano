// SPDX-License-Identifier: GPL-3.0-or-later
//! Looking for a newer release: asks one address for the latest version and compares it with
//! this one. Nothing else is sent. The address answers like GitHub's "latest release" API
//! (`tag_name`, `html_url`, `name`, `body`), or with `{"version": "1.2.3", "url": "…"}`.

use anyhow::{Context, Result, anyhow, bail};

use crate::config::Config;

/// This program's version: the one in Cargo.toml, or a development build's (0.1.2-dev.15), set
/// by the Release workflow through `MPP_BUILD_VERSION` when it's built.
pub const CURRENT: &str = match option_env!("MPP_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Where releases are published. GitHub's "latest release" skips drafts and pre-releases.
/// `[updates] url` in the config file overrides it.
pub const DEFAULT_URL: Option<&str> =
    Some("https://api.github.com/repos/BradAF/midi-player-piano/releases/latest");

/// The address to ask: the config's `[updates] url`, else the built-in one.
pub fn url(config: &Config) -> Option<String> {
    config
        .update_url
        .clone()
        .or_else(|| DEFAULT_URL.map(str::to_string))
}

/// Whether the app should look when it starts (on unless the config says otherwise, and only
/// when there's an address to ask).
pub fn check_on_startup(config: &Config) -> bool {
    config.check_updates_on_startup != Some(false) && url(config).is_some()
}

/// The latest release, as the address describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// "1.2.3", without a leading "v".
    pub version: String,
    /// Its download page.
    pub page: Option<String>,
    pub name: Option<String>,
    /// What's new, as written for the release.
    pub notes: Option<String>,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub current: String,
    pub latest: Release,
    /// The latest is newer than this program.
    pub newer: bool,
}

/// Reads a release from the address's answer.
pub fn parse_release(json: &str) -> Result<Release> {
    let v: serde_json::Value = serde_json::from_str(json).context("the answer isn't JSON")?;
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let version = text("tag_name")
        .or_else(|| text("version"))
        .ok_or_else(|| anyhow!("the answer has no version (tag_name or version)"))?;
    let version = version.trim().trim_start_matches(['v', 'V']).to_string();
    if parse_version(&version).is_none() {
        bail!("\"{version}\" isn't a version number");
    }
    Ok(Release {
        version,
        page: text("html_url").or_else(|| text("url")),
        name: text("name").filter(|n| !n.trim().is_empty()),
        notes: text("body").or_else(|| text("notes")),
    })
}

/// "1.2.3" or "1.2.3-beta.1" as numbers to compare, a pre-release coming before its release.
fn parse_version(v: &str) -> Option<(Vec<u64>, bool)> {
    let (main, pre) = match v.split_once(['-', '+']) {
        Some((m, rest)) => (m, !rest.is_empty() && v.contains('-')),
        None => (v, false),
    };
    let parts: Option<Vec<u64>> = main.split('.').map(|p| p.parse().ok()).collect();
    let mut parts = parts.filter(|p| !p.is_empty())?;
    while parts.len() < 3 {
        parts.push(0);
    }
    Some((parts, pre))
}

/// Whether `latest` is a newer version than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some((a, a_pre)), Some((b, b_pre))) => match a.cmp(&b) {
            std::cmp::Ordering::Equal => b_pre && !a_pre,
            o => o == std::cmp::Ordering::Greater,
        },
        _ => false,
    }
}

/// Reads curl's output: the answer, then the HTTP status on a line of its own.
fn read_answer(url: &str, out: &str) -> Result<Release> {
    let (body, status) = out.rsplit_once('\n').unwrap_or(("", out));
    match status.trim() {
        "200" => parse_release(body),
        // GitHub answers 404 until a release is published (drafts and pre-releases don't count).
        "404" => {
            bail!("no release has been published at {url} yet, so there's nothing newer to get")
        }
        code => bail!("couldn't check {url} for updates (the server answered HTTP {code})"),
    }
}

/// Asks the address for the latest release (with `curl`, as SoundFont downloads do).
pub fn check(url: &str) -> Result<Check> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        bail!("the update address should start with https:// (got \"{url}\")");
    }
    // Without -f, to tell "nothing published yet" (404) from a network problem: the HTTP status
    // comes on a last line of its own.
    let out = std::process::Command::new("curl")
        .args(["-sSL", "--max-time", "15", "-w", "\n%{http_code}"])
        .args(["-H", "Accept: application/vnd.github+json"])
        .args(["-A", &format!("mpp/{CURRENT}")])
        .arg(url)
        .output()
        .map_err(|e| anyhow!("couldn't run curl to check for updates: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(
            "couldn't reach {url}{}",
            if why.is_empty() {
                String::new()
            } else {
                format!(" ({why})")
            }
        );
    }
    let latest = read_answer(url, &String::from_utf8_lossy(&out.stdout))?;
    Ok(Check {
        current: CURRENT.to_string(),
        newer: is_newer(&latest.version, CURRENT),
        latest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers_with_pre_releases_first() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"), "numbers, not text");
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(
            is_newer("1.0.0", "1.0.0-beta.2"),
            "the release follows its pre-release"
        );
        assert!(!is_newer("1.0.0-beta.2", "1.0.0"));
        assert!(!is_newer("nonsense", "0.1.0"));
        // A latest build works toward the next release: newer than the last, older than the next.
        assert!(!is_newer("0.1.1", "0.1.2-dev.15"));
        assert!(is_newer("0.1.2", "0.1.2-dev.15"));
    }

    #[test]
    fn nothing_published_yet_is_said_plainly() {
        let url = "https://api.github.com/repos/o/r/releases/latest";
        let e = read_answer(url, "{\"message\":\"Not Found\"}\n404").unwrap_err();
        assert!(
            e.to_string().contains("no release has been published"),
            "{e}"
        );
        let e = read_answer(url, "busy\n503").unwrap_err();
        assert!(e.to_string().contains("HTTP 503"), "{e}");
        let ok = read_answer(url, "{\"tag_name\":\"v0.1.1\"}\n200").unwrap();
        assert_eq!(ok.version, "0.1.1");
    }

    #[test]
    fn reads_github_s_answer_and_a_plain_one() {
        let gh = r#"{"tag_name": "v0.3.1", "html_url": "https://github.com/o/r/releases/tag/v0.3.1",
                     "name": "MIDI Player Piano v0.3.1", "body": "Fixes.", "draft": false}"#;
        let r = parse_release(gh).unwrap();
        assert_eq!(r.version, "0.3.1");
        assert_eq!(
            r.page.as_deref(),
            Some("https://github.com/o/r/releases/tag/v0.3.1")
        );
        assert_eq!(r.notes.as_deref(), Some("Fixes."));
        let plain =
            parse_release(r#"{"version": "2.0.0", "url": "https://example.org/dl"}"#).unwrap();
        assert_eq!(
            (plain.version.as_str(), plain.page.as_deref()),
            ("2.0.0", Some("https://example.org/dl"))
        );
        assert!(parse_release("<html>").is_err());
        assert!(parse_release(r#"{"message": "Not Found"}"#).is_err());
        assert!(parse_release(r#"{"tag_name": "latest"}"#).is_err());
    }

    #[test]
    fn the_address_comes_from_the_config_and_startup_checks_need_one() {
        let mut c = Config::default();
        assert_eq!(url(&c), DEFAULT_URL.map(str::to_string));
        assert_eq!(check_on_startup(&c), DEFAULT_URL.is_some());
        c.update_url = Some("https://example.org/latest".into());
        assert!(check_on_startup(&c));
        c.check_updates_on_startup = Some(false);
        assert!(!check_on_startup(&c));
        assert!(check("ftp://example.org").is_err());
    }
}
