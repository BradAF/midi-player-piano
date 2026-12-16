// SPDX-License-Identifier: GPL-3.0-or-later
//! Performance modes: make typed-in MIDI sound as if people were playing it.
//!
//! Many MIDI files are entered note by note: every note at the same loudness, exactly on the
//! beat, no pedal, no breathing. Two styles add the habits of real players, using rules rather
//! than randomness alone:
//!
//! - **Pianist:** one pianist plays the whole piece on the piano. The melody (top note) is
//!   brought out over the accompaniment, downbeats are accented, phrases swell toward their high
//!   points and relax at their ends; the melody sounds slightly before its chord, wide held chords
//!   are rolled, notes are joined legato, the sustain pedal is changed with the harmony, each
//!   four-bar phrase breathes, and the piece slows at the end.
//! - **Live:** each part is played by a musician suited to its instrument, under one conductor.
//!   Every player has their own small timing variations. Piano parts get the pianist's habits;
//!   guitars and harps strum chords; strings bow legato, swell on long notes and add vibrato;
//!   winds and brass breathe between phrases, swell and add vibrato; drums stay tight with
//!   accents. The leading part in each bar is brought forward, the conductor shapes phrases and
//!   the ending, and parts are seated across the stereo field in a hall.
//!
//! Random variation in loudness and timing is only added where a file has none (a real
//! performance already has its own); a file's own regular pedalling and final slow-down are kept.

use anyhow::{Result, anyhow, bail};
use midly::num::{u4, u7, u15, u24, u28};
use midly::{Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::gm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// One pianist plays everything (all parts are treated as one piano).
    Pianist,
    /// Each part is played by a musician suited to its instrument.
    Live,
}

#[derive(Debug, Clone)]
pub struct PerformOptions {
    pub style: Style,
    /// How strongly to apply the rules: 0.6 gentle, 1.0 normal, 1.5 strong.
    pub strength: f64,
    /// Varies the random details; the same file and take always give the same performance.
    pub seed: u64,
    /// Which habits to apply.
    pub rules: Rules,
    /// Channels whose voice has vibrato of its own (a config `[solo]` voice): no vibrato is
    /// added to them.
    pub own_vibrato: Vec<u8>,
}

impl Default for PerformOptions {
    fn default() -> Self {
        Self {
            style: Style::Pianist,
            strength: 1.0,
            seed: 0,
            rules: Rules::default(),
            own_vibrato: Vec::new(),
        }
    }
}

/// A performance rule: a named habit that can be switched on or off, or scaled.
pub struct RuleInfo {
    pub name: &'static str,
    /// What it does.
    pub about: &'static str,
    /// On unless switched off. The research rules are off unless switched on.
    pub default_on: bool,
    /// On by default with --pianist even though it's a research rule.
    pub pianist_default: bool,
    /// Which style uses it: "both", "pianist" or "live".
    pub style: &'static str,
    /// A rule this one replaces when switched on.
    pub replaces: Option<&'static str>,
}

/// Every rule, in the order they're applied.
pub const RULES: &[RuleInfo] = &[
    RuleInfo {
        name: "voicing",
        about: "the melody (top note) louder than the accompaniment, the bass supported, inner notes softer",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "accents",
        about: "downbeats accented, the middle of the bar lightly; off-beat 16ths softer; a backbeat on the snare",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "contour",
        about: "the melody louder toward its high points and softer at phrase ends",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "lead-part",
        about: "in each bar, the part carrying the tune brought forward",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "variation",
        about: "every note's loudness varies a little (only for files with flat loudness)",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "soft-floor",
        about: "the other rules never soften a note below pianissimo (loudness 33), easing toward it from 45; notes the file itself writes softer are left as written",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "jitter",
        about: "small timing irregularities; in live mode each player has their own (only for files exactly on the grid)",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "melody-lead",
        about: "the melody sounds about 18 ms before the rest of its chord",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "roll",
        about: "wide, held piano chords rolled from the bottom up (judged per part: a chord the whole band hits together stays a block)",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "strum",
        about: "guitar and harp chords strummed: down on the beat, up off it",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "section-spread",
        about: "players in a string section and other ensembles not exactly together",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "legato",
        about: "notes that lead into the next overlap slightly (not plucked or struck instruments)",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "breaths",
        about: "winds, brass and voices breathe every two bars in long lines",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "phrase-breath",
        about: "each four-bar phrase slows slightly on its last beat",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "final-ritard",
        about: "the last two bars slow down",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "fermata",
        about: "the final chord is held longer",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "pedal",
        about: "piano parts pedalled legato, changing with the harmony",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "no-bend",
        about: "pitch bend and vibrato (the modulation wheel) removed from pianos and other keyboards (electric pianos, harpsichord, clavinet, organs), whose keys can't bend a note; with the pianist, from every part, since it all plays on the piano",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "swells",
        about: "long string and wind notes swell and fade (expression, CC 11)",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "vibrato",
        about: "long string and wind notes grow vibrato after they start (modulation, CC 1)",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "reverb",
        about: "hall reverb, where the file sets none",
        default_on: true,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "percussion-back",
        about: "in an orchestral piece (at least half the parts strings, harp, timpani, choir, brass or winds; no electric guitars, electric basses, electric pianos, organs or synths) whose file doesn't balance the percussion itself (by choosing the orchestral kit, or changing the drums' volume or expression), the percussion sits at the back of the stage: snare sounds at 75% of their loudness and more reverb on the drums (80), where the file sets none; cymbals and bass drum as written",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "seating",
        about: "parts spread across the stereo field like an orchestra (high left, low right), where the file sets none",
        default_on: true,
        pianist_default: true,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "phrase-arch",
        about: "research: phrases found in the music (rests, long notes, leaps), each pushing forward and getting louder into its middle and easing off at its end (KTH phrase arch)",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: Some("phrase-breath"),
    },
    RuleInfo {
        name: "runner-ritard",
        about: "research: the final slow-down follows the curve of a runner coming to a stop (Friberg and Sundberg)",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: Some("final-ritard"),
    },
    RuleInfo {
        name: "touch-timing",
        about: "research: louder piano notes sound slightly earlier, as a faster hammer reaches the string sooner (Goebl), so voices land apart naturally",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: Some("melody-lead"),
    },
    RuleInfo {
        name: "melody-detect",
        about: "research: find the melody from track names (melody, lead, vocal, solo) before assuming it's the top note",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "duration-contrast",
        about: "research: short notes a little shorter and softer, long notes a little louder (KTH duration contrast)",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "balance",
        about: "research: naturally loud sections (brass, drums) held back and quieter ones (woodwinds, plucked) lifted, so the parts balance",
        default_on: false,
        pianist_default: false,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "lead-mix",
        about: "research: the part brought forward by lead-part is chosen only from parts the file mixes in front (no more than 10 dB, about half as loud, below its loudest part) and that can carry a tune (not pads, sound effects, bells or orchestra hits), so a quiet sparkle above the tune doesn't lead",
        default_on: false,
        pianist_default: false,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "drive",
        about: "research: in a band piece (drums with electric guitars or electric bass), the rhythm section (drums, guitars and basses) keeps most of the file's loudness instead of easing to a gentler player's level, so it keeps its drive",
        default_on: false,
        pianist_default: false,
        style: "live",
        replaces: None,
    },
    RuleInfo {
        name: "stage",
        about: "research: every part seated on one standard stage, by section, whatever the file sets: strings in front (higher parts left); then keyboards and harp on the left, woodwinds in the middle, guitars and basses on the right; synths left and brass right behind them; percussion; voices at the back. The drum kit sits in the middle of the percussion, the harp beside the keyboards. Sets each part's pan, and reverb by its depth (42 in front to 80 at the back). Replaces seating",
        default_on: false,
        pianist_default: false,
        style: "live",
        replaces: Some("seating"),
    },
    RuleInfo {
        name: "skyline",
        about: "research: the melody is the highest note still sounding, so accompaniment played under a held melody note (often the left hand) is kept softer instead of being treated as melody",
        default_on: false,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "weight",
        about: "research: loud playing has weight: the loudest notes keep some headroom instead of all hitting the maximum, loud passages broaden slightly, and loud chords after a big jump arrive a moment later",
        default_on: false,
        pianist_default: true,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "melodic-charge",
        about: "research (KTH): melody notes far from the harmony (by the circle of fifths) are slightly louder, using the chord guessed from the notes",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "harmonic-charge",
        about: "research (KTH): passages on chords remote from the key are louder and slightly broader, using a key and chords guessed from the notes",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "faster-uphill",
        about: "research (KTH): rising runs in the melody move a little faster",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "leap-duration",
        about: "research (KTH): before an upward leap the note is a little shorter, before a downward leap a little longer",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "leap-articulation",
        about: "research (KTH): a tiny break before a melodic leap",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "repetition-articulation",
        about: "research (KTH): a tiny break between repeated notes of the same pitch",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "hand-balance",
        about: "research: everything that isn't the melody is accompaniment and stays clearly under it, as pianists balance the hands",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "ostinato",
        about: "research: a repeated accompaniment figure (a bar that repeats its neighbour) is played lightly and evenly, with a little weight on its first note",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
    RuleInfo {
        name: "bass-weight",
        about: "research: low notes carry more energy and ring longer, so they're played lighter the lower they go (below C3)",
        default_on: false,
        pianist_default: false,
        style: "both",
        replaces: None,
    },
];

/// The research rules together: `--rules research`.
pub const RESEARCH: &[&str] = &[
    "phrase-arch",
    "runner-ritard",
    "touch-timing",
    "melody-detect",
    "duration-contrast",
    "balance",
    "skyline",
    "weight",
    "melodic-charge",
    "harmonic-charge",
    "faster-uphill",
    "leap-duration",
    "leap-articulation",
    "repetition-articulation",
    "hand-balance",
    "ostinato",
    "bass-weight",
];

/// KTH melodic charge of a pitch class relative to a root (0 = root): distance around the
/// circle of fifths, with the flat side weighted half a step more (Friberg 1991).
const MELODIC_CHARGE: [f64; 12] = [0.0, 6.5, 2.0, 4.5, 4.0, 2.5, 6.0, 1.0, 5.5, 3.0, 3.5, 5.0];

/// The major key whose scale covers the most note time: its tonic's pitch class.
fn estimate_tonic(notes: &[Note], idx: &[usize]) -> u8 {
    let mut weight = [0u64; 12];
    for &i in idx {
        weight[(notes[i].key % 12) as usize] += notes[i].end - notes[i].start;
    }
    (0..12u8)
        .max_by_key(|&t| {
            let covered: u64 = [0, 2, 4, 5, 7, 9, 11]
                .iter()
                .map(|s| weight[((t + s) % 12) as usize])
                .sum();
            (covered, std::cmp::Reverse(t))
        })
        .unwrap_or(0)
}

/// The most likely triad (root pitch class, minor) in each segment of `len` ticks, from the
/// note time of each pitch class; `None` where nothing sounds.
fn estimate_chords(notes: &[Note], idx: &[usize], len: u64, end: u64) -> Vec<Option<(u8, bool)>> {
    let n = (end / len.max(1) + 1) as usize;
    let mut w = vec![[0u64; 12]; n];
    for &i in idx {
        let (a, b) = (notes[i].start, notes[i].end);
        let mut seg = (a / len) as usize;
        while seg < n && (seg as u64) * len < b {
            let s0 = seg as u64 * len;
            let overlap = b.min(s0 + len) - a.max(s0);
            w[seg][(notes[i].key % 12) as usize] += overlap;
            seg += 1;
        }
    }
    w.iter()
        .map(|pc| {
            if pc.iter().all(|&x| x == 0) {
                return None;
            }
            (0..12u8)
                .flat_map(|r| [(r, false), (r, true)])
                .max_by_key(|&(r, minor)| {
                    let third = if minor { 3 } else { 4 };
                    let score = pc[r as usize] * 2
                        + pc[((r + third) % 12) as usize]
                        + pc[((r + 7) % 12) as usize];
                    (score, std::cmp::Reverse(r), minor)
                })
        })
        .collect()
}

/// Scales the tempo between ticks `a` and `b` by `f` (above 1 is slower), keeping the tempo
/// map's own changes inside that span.
fn modulate_tempo(tempo: &mut Vec<(u64, u32)>, a: u64, b: u64, f: f64) {
    tempo.sort_by_key(|t| t.0);
    let at = |tempo: &Vec<(u64, u32)>, t: u64| -> u32 {
        let i = tempo.partition_point(|x| x.0 <= t).saturating_sub(1);
        tempo.get(i).map(|x| x.1).unwrap_or(500_000)
    };
    let (us_a, us_b) = (at(tempo, a), at(tempo, b));
    for e in tempo.iter_mut().filter(|e| e.0 > a && e.0 < b) {
        e.1 = (e.1 as f64 * f).round() as u32;
    }
    match tempo.iter_mut().find(|e| e.0 == a) {
        Some(e) => e.1 = (e.1 as f64 * f).round() as u32,
        None => tempo.push((a, (us_a as f64 * f).round() as u32)),
    }
    if !tempo.iter().any(|e| e.0 == b) {
        tempo.push((b, us_b));
    }
    tempo.sort_by_key(|t| t.0);
}

/// Changes to the rules (from `--rules`), resolved against a style's defaults with
/// [`Rules::resolve`]. Built from changes such as `+phrase-arch,-pedal,roll=1.5` or `research`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rules {
    /// (rule, amount, only for this style).
    overrides: Vec<(&'static str, f64, Option<Style>)>,
}

/// The rules in effect for one style: every rule with its amount (0 when off).
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    amounts: Vec<(&'static str, f64)>,
}

impl Resolved {
    /// How strongly a rule applies: 0 when off.
    pub fn amount(&self, name: &str) -> f64 {
        self.amounts
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| *a)
            .unwrap_or(0.0)
    }

    pub fn on(&self, name: &str) -> bool {
        self.amount(name) > 0.0
    }
}

/// Whether a rule is on by default in a style.
pub fn on_by_default(rule: &RuleInfo, style: Style) -> bool {
    match style {
        Style::Pianist => rule.pianist_default,
        Style::Live => rule.default_on,
    }
}

impl Rules {
    /// The rules in effect for `style`: its defaults with these changes applied (later changes
    /// win; changes for another style are ignored). A rule that replaces another always wins:
    /// with both on, the one it replaces is off, whichever order they were asked for in.
    pub fn resolve(&self, style: Style) -> Resolved {
        let mut resolved = Resolved {
            amounts: RULES
                .iter()
                .map(|r| {
                    let a = self
                        .overrides
                        .iter()
                        .rev()
                        .find(|(n, _, scope)| *n == r.name && scope.is_none_or(|sc| sc == style))
                        .map(|(_, a, _)| *a);
                    (
                        r.name,
                        a.unwrap_or(if on_by_default(r, style) { 1.0 } else { 0.0 }),
                    )
                })
                .collect(),
        };
        for r in RULES {
            if let Some(replaced) = r.replaces
                && resolved.on(r.name)
                && let Some(x) = resolved.amounts.iter_mut().find(|(n, _)| *n == replaced)
            {
                x.1 = 0.0;
            }
        }
        resolved
    }

    /// Rules asked for that stay off because a rule replacing them is on, as (the rule on, the
    /// rule it replaces): e.g. `+phrase-breath,+phrase-arch` gives ("phrase-arch",
    /// "phrase-breath").
    pub fn conflicts(&self, style: Style) -> Vec<(&'static str, &'static str)> {
        let resolved = self.resolve(style);
        RULES
            .iter()
            .filter_map(|r| Some((r.name, r.replaces?)))
            .filter(|(by, replaced)| {
                resolved.on(by)
                    && self.overrides.iter().any(|(n, a, scope)| {
                        n == replaced && *a > 0.0 && scope.is_none_or(|sc| sc == style)
                    })
            })
            .collect()
    }

    fn set(&mut self, name: &str, amount: f64, scope: Option<Style>) -> Result<()> {
        match RULES.iter().find(|r| r.name == name) {
            Some(r) => {
                self.overrides.push((r.name, amount, scope));
                Ok(())
            }
            None => bail!(
                "no rule called \"{name}\"; `mpp rules` lists them (or use `research` for all the research rules)"
            ),
        }
    }

    /// Applies changes: `+name` or `name` switches a rule on, `-name` off, `name=1.5` scales it.
    /// Switching on a rule that replaces another switches that one off. `research` switches on
    /// all the research rules. A `pianist:` or `live:` prefix limits a change to that style,
    /// e.g. `pianist:research,live:+weight`.
    pub fn parse(spec: &str) -> Result<Rules> {
        let mut r = Rules::default();
        for item in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (scope, item) = match item.split_once(':') {
                Some((sc, rest)) => match sc.trim().to_ascii_lowercase().as_str() {
                    "pianist" | "piano" => (Some(Style::Pianist), rest.trim()),
                    "live" | "ensemble" => (Some(Style::Live), rest.trim()),
                    other => bail!("\"{other}:\" isn't a style; use pianist: or live:"),
                },
                None => (None, item),
            };
            let (name, amount) = if let Some(n) = item.strip_prefix('-') {
                (n.trim(), 0.0)
            } else if let Some((n, a)) = item.split_once('=') {
                let a: f64 = a.trim().parse().map_err(|_| {
                    anyhow!("\"{item}\": the amount must be a number, e.g. roll=1.5")
                })?;
                if !(0.0..=3.0).contains(&a) {
                    bail!("\"{item}\": amounts go from 0 (off) to 3");
                }
                (n.trim().trim_start_matches('+'), a)
            } else {
                (item.trim_start_matches('+').trim(), 1.0)
            };
            let names: Vec<&str> = if name.eq_ignore_ascii_case("research") {
                RESEARCH.to_vec()
            } else {
                vec![name]
            };
            for n in names {
                let n = n.to_ascii_lowercase();
                r.set(&n, amount, scope)?;
                if amount > 0.0
                    && let Some(replaced) =
                        RULES.iter().find(|x| x.name == n).and_then(|x| x.replaces)
                {
                    r.set(replaced, 0.0, scope)?;
                }
            }
        }
        Ok(r)
    }

    /// Differences from a style's defaults, e.g. "+phrase-arch, -phrase-breath", in the order
    /// they were given.
    pub fn describe_changes(&self, style: Style) -> Option<String> {
        let resolved = self.resolve(style);
        let mut names: Vec<&str> = Vec::new();
        for (n, _, scope) in &self.overrides {
            if scope.is_none_or(|sc| sc == style) && !names.contains(n) {
                names.push(n);
            }
        }
        let changes: Vec<String> = names
            .into_iter()
            .filter(|n| {
                let rule = RULES.iter().find(|r| r.name == *n).unwrap();
                resolved.amount(n) != if on_by_default(rule, style) { 1.0 } else { 0.0 }
            })
            .map(|n| {
                let a = resolved.amount(n);
                if a == 0.0 {
                    format!("-{n}")
                } else if a == 1.0 {
                    format!("+{n}")
                } else {
                    format!("{n}={a}")
                }
            })
            .collect();
        (!changes.is_empty()).then(|| changes.join(", "))
    }
}

/// Parses a strength: gentle, normal, strong, or a number from 0 to 3.
pub fn parse_strength(s: &str) -> Result<f64> {
    match s.trim().to_ascii_lowercase().as_str() {
        "gentle" | "light" | "subtle" => Ok(0.6),
        "" | "normal" | "medium" | "on" => Ok(1.0),
        "strong" | "heavy" => Ok(1.5),
        other => match other.parse::<f64>() {
            Ok(v) if (0.0..=3.0).contains(&v) => Ok(v),
            _ => bail!("strength must be gentle, normal, strong or a number 0–3 (got {s})"),
        },
    }
}

/// How expressive a file already is, habit by habit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Expression {
    /// Notes, not counting drums.
    pub notes: usize,
    pub distinct_velocities: usize,
    pub velocity_range: (u8, u8),
    pub velocity_sd: f64,
    /// Fraction of notes starting exactly on a 16th-note grid.
    pub on_grid: f64,
    pub pedal_events: usize,
    /// Pedal presses (sustain going down).
    pub pedal_presses: usize,
    pub bars: f64,
    pub tempo_changes: usize,
    /// Chords (two or more notes struck together).
    pub chords: usize,
    /// How much louder the top note of a chord is than the others, on average.
    pub melody_margin: f64,
    /// How much louder notes on the downbeat are than average.
    pub downbeat_margin: f64,
    /// Fraction of chords whose notes don't all start at the same instant.
    pub chord_spread: f64,
    /// Fraction of notes that overlap the next note on their channel.
    pub legato: f64,
    /// The tempo slows down near the end.
    pub slows_at_end: bool,
}

impl Expression {
    /// Every note at (nearly) the same loudness.
    pub fn flat_dynamics(&self) -> bool {
        self.notes > 0 && (self.distinct_velocities <= 4 || self.velocity_sd < 3.0)
    }

    /// Notes placed exactly on the beat grid, as typed-in music is.
    pub fn quantized(&self) -> bool {
        self.notes > 0 && self.on_grid >= 0.85
    }

    /// The melody stands out from the chords under it.
    pub fn voiced(&self) -> bool {
        self.chords < 8 || self.melody_margin >= 3.0
    }

    pub fn accented(&self) -> bool {
        self.downbeat_margin >= 2.0
    }

    /// Chord notes aren't all struck at exactly the same instant.
    pub fn chords_spread(&self) -> bool {
        self.chords < 8 || self.chord_spread >= 0.2
    }

    pub fn legato_touch(&self) -> bool {
        self.legato >= 0.3
    }

    /// The sustain pedal is used regularly (at least once every 8 bars).
    pub fn pedalled(&self) -> bool {
        self.pedal_presses > 0 && self.pedal_presses as f64 * 8.0 >= self.bars
    }

    /// Habits a pianist would show, each with whether the file has it.
    pub fn habits(&self) -> Vec<(&'static str, bool)> {
        vec![
            ("varied loudness", !self.flat_dynamics()),
            ("loose timing", !self.quantized()),
            ("melody voicing", self.voiced()),
            ("downbeat accents", self.accented()),
            ("spread chords", self.chords_spread()),
            ("legato", self.legato_touch()),
            ("pedalling", self.pedalled()),
            ("slowing at the end", self.slows_at_end),
        ]
    }

    pub fn describe(&self) -> String {
        if self.notes == 0 {
            return "As written: only drums".into();
        }
        let (lo, hi) = self.velocity_range;
        let dynamics = match self.distinct_velocities {
            1 => format!("every note at loudness {lo}"),
            n if self.flat_dynamics() => format!("only {n} loudness levels"),
            n => format!("{n} loudness levels ({lo}–{hi})"),
        };
        let timing = format!(
            "{:.0}% of notes exactly on a 16th-note grid",
            self.on_grid * 100.0
        );
        let pedal = match self.pedal_presses {
            0 => "no sustain pedal".to_string(),
            n => format!("{n} pedal presses"),
        };
        let missing: Vec<&str> = self
            .habits()
            .into_iter()
            .filter(|h| !h.1)
            .map(|h| h.0)
            .collect();
        let verdict = if self.flat_dynamics() && self.quantized() {
            "typed in"
        } else if missing.is_empty() {
            "played by a person"
        } else {
            "partly expressive"
        };
        let mut out = format!(
            "As written (assessment only, nothing changed): {verdict} ({dynamics}; {timing}; {pedal})"
        );
        if !missing.is_empty() {
            out.push_str(&format!(
                ". A player would add: {}. Try --pianist or --live",
                missing.join(", ")
            ));
        }
        out
    }
}

/// Measures how expressive a file is.
/// A pan position (CC 10: 0 hard left, 64 centre, 127 hard right) in words, with its value.
fn pan_label(pan: u8) -> String {
    match pan {
        64 => "centre (pan 64)".to_string(),
        p if p < 64 => format!("{}% left (pan {p})", (64 - p as u32) * 100 / 64),
        p => format!("{}% right (pan {p})", (p as u32 - 64) * 100 / 63),
    }
}

pub fn analyze(smf: &Smf) -> Expression {
    let ppq = match smf.header.timing {
        Timing::Metrical(p) => p.as_int().max(1) as u64,
        Timing::Timecode(..) => return Expression::default(),
    };
    let mut e = Expression::default();
    // (start, end, channel, key, velocity) of pitched notes.
    let mut notes: Vec<(u64, u64, u8, u8, u8)> = Vec::new();
    let mut tempos: Vec<(u64, u32)> = Vec::new();
    let mut time_sig = None;
    let mut on_grid = 0usize;
    for track in &smf.tracks {
        let mut tick = 0u64;
        let mut open: HashMap<(u8, u8), Vec<(u64, u8)>> = HashMap::new();
        for ev in track {
            tick += ev.delta.as_int() as u64;
            match ev.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel > 0 && ch != gm::DRUM_CHANNEL => {
                            open.entry((ch, key.as_int()))
                                .or_default()
                                .push((tick, vel.as_int()));
                            if (tick * 4).is_multiple_of(ppq) {
                                on_grid += 1;
                            }
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            if let Some(list) = open.get_mut(&(ch, key.as_int()))
                                && !list.is_empty()
                            {
                                let (s, v) = list.remove(0);
                                notes.push((s, tick.max(s + 1), ch, key.as_int(), v));
                            }
                        }
                        MidiMessage::Controller { controller, value } if controller == 64 => {
                            e.pedal_events += 1;
                            if value >= 64 {
                                e.pedal_presses += 1;
                            }
                        }
                        _ => {}
                    }
                }
                TrackEventKind::Meta(MetaMessage::Tempo(t)) => tempos.push((tick, t.as_int())),
                TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, ..)) => {
                    time_sig.get_or_insert((n.max(1) as u64, 1u64 << d.min(6)));
                }
                _ => {}
            }
        }
        for ((ch, key), list) in open {
            for (s, v) in list {
                notes.push((s, tick.max(s + 1), ch, key, v));
            }
        }
    }
    e.tempo_changes = tempos.len().saturating_sub(1);
    e.notes = notes.len();
    if notes.is_empty() {
        return e;
    }
    notes.sort();
    let vels: Vec<f64> = notes.iter().map(|n| n.4 as f64).collect();
    let mean = vels.iter().sum::<f64>() / vels.len() as f64;
    e.distinct_velocities = notes.iter().map(|n| n.4).collect::<BTreeSet<_>>().len();
    e.velocity_range = (
        notes.iter().map(|n| n.4).min().unwrap(),
        notes.iter().map(|n| n.4).max().unwrap(),
    );
    e.velocity_sd =
        (vels.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vels.len() as f64).sqrt();
    e.on_grid = on_grid as f64 / notes.len() as f64;

    let (num, den) = time_sig.unwrap_or((4, 4));
    let bar = (ppq * 4 * num / den).max(1);
    let song_end = notes.iter().map(|n| n.1).max().unwrap_or(0);
    e.bars = song_end as f64 / bar as f64;

    // Chords, allowing for loose human timing (within 1/16 of a beat).
    let tol = (ppq / 16).max(1);
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..notes.len() {
        match groups.last_mut() {
            Some(g) if notes[i].0 - notes[g[0]].0 <= tol => g.push(i),
            _ => groups.push(vec![i]),
        }
    }
    let (mut top_sum, mut top_n, mut rest_sum, mut rest_n, mut spread) = (0.0, 0, 0.0, 0, 0);
    for g in groups.iter().filter(|g| g.len() >= 2) {
        e.chords += 1;
        let top = *g.iter().max_by_key(|&&i| notes[i].3).unwrap();
        for &i in g {
            if i == top {
                top_sum += vels[i];
                top_n += 1;
            } else {
                rest_sum += vels[i];
                rest_n += 1;
            }
        }
        if g.iter().any(|&i| notes[i].0 != notes[g[0]].0) {
            spread += 1;
        }
    }
    if top_n > 0 && rest_n > 0 {
        e.melody_margin = top_sum / top_n as f64 - rest_sum / rest_n as f64;
    }
    e.chord_spread = if e.chords > 0 {
        spread as f64 / e.chords as f64
    } else {
        0.0
    };
    let down: Vec<f64> = notes
        .iter()
        .filter(|n| n.0 % bar <= tol || bar - n.0 % bar <= tol)
        .map(|n| n.4 as f64)
        .collect();
    if !down.is_empty() {
        e.downbeat_margin = down.iter().sum::<f64>() / down.len() as f64 - mean;
    }
    // Legato: notes overlapping the next onset on their channel.
    let mut by_ch: HashMap<u8, Vec<u64>> = HashMap::new();
    for n in &notes {
        by_ch.entry(n.2).or_default().push(n.0);
    }
    let overlapping = notes
        .iter()
        .filter(|n| {
            let starts = &by_ch[&n.2];
            let k = starts.partition_point(|&t| t <= n.0 + tol);
            starts.get(k).is_some_and(|&next| n.1 > next)
        })
        .count();
    e.legato = overlapping as f64 / notes.len() as f64;
    tempos.sort();
    e.slows_at_end = tempos
        .windows(2)
        .any(|w| w[1].0 + 4 * bar >= song_end && w[1].1 > w[0].1);
    e
}

/// The result of [`apply`].
#[derive(Debug, Clone)]
pub struct Performance {
    pub smf: Vec<u8>,
    /// What was changed, for display.
    pub summary: Vec<String>,
    /// The style it was played in: Live plays a piece for piano alone as Pianist.
    pub played_as: Style,
}

#[derive(Debug, Clone)]
struct Note {
    track: usize,
    ch: u8,
    key: u8,
    vel: u8,
    start: u64,
    end: u64,
    /// The instrument it's played on: the channel's program when it starts.
    prog: u8,
}

/// A small deterministic random generator (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Triangular distribution in [-1, 1]: small values are more likely than large ones.
    fn tri(&mut self) -> f64 {
        self.unit() + self.unit() - 1.0
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    })
}

/// How an instrument is played, which decides the rules used for it in live mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Piano and other keyboards: pedal, rolled chords, melody ahead of the chord.
    Keyboard,
    /// Mallets, bells, timpani: struck, ringing, no legato.
    Struck,
    /// Guitars, basses, harp, pizzicato: chords strummed.
    Plucked,
    /// Violin, viola, cello, string sections: legato bowing, swells, vibrato.
    Bowed,
    /// Brass, woodwinds, voices: breaths between phrases, swells, vibrato.
    Wind,
    /// Organs, synths, pads: held legato.
    Sustained,
    Drums,
}

impl Family {
    fn label(self) -> &'static str {
        match self {
            Family::Keyboard => "piano",
            Family::Struck => "mallets and bells",
            Family::Plucked => "plucked strings",
            Family::Bowed => "bowed strings",
            Family::Wind => "winds, brass and voices",
            Family::Sustained => "organ and synths",
            Family::Drums => "drums",
        }
    }
}

/// The family of a General MIDI program on a channel.
pub fn family(ch: u8, program: u8) -> Family {
    if ch == gm::DRUM_CHANNEL {
        return Family::Drums;
    }
    match program {
        0..=7 => Family::Keyboard,
        8..=15 | 47 | 55 | 112..=119 => Family::Struck,
        16..=20 | 80..=103 => Family::Sustained,
        21..=23 | 52..=54 | 56..=79 | 109 | 111 => Family::Wind,
        24..=39 | 45 | 46 | 104..=108 => Family::Plucked,
        40..=44 | 48..=51 | 110 => Family::Bowed,
        _ => Family::Sustained,
    }
}

/// The channels with pitched notes, for comparing their mix.
fn pitched_used_for_lead(used: &[u8]) -> impl Iterator<Item = u8> + '_ {
    used.iter().copied().filter(|&c| c != gm::DRUM_CHANNEL)
}

/// Order of events at the same tick: tempo and meta, controllers, note-offs, note-ons.
const ORDER_META: u8 = 0;
const ORDER_CONTROL: u8 = 2;
const ORDER_OFF: u8 = 3;
const ORDER_ON: u8 = 4;

/// Finds phrases along a melody line of (start, end) notes: a phrase ends at a rest of at least
/// a beat, or after a long note (at least a beat and twice the line's typical length). Phrases
/// shorter than two bars are joined to the next; longer than eight bars are split into four-bar
/// pieces.
fn find_phrases(line: &[(u64, u64)], bar: u64, beat: u64) -> Vec<(u64, u64)> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut lens: Vec<u64> = line.iter().map(|n| n.1 - n.0).collect();
    lens.sort_unstable();
    let typical = lens[lens.len() / 2].max(1);
    let mut cuts = Vec::new();
    for w in line.windows(2) {
        let (cur, next) = (w[0], w[1]);
        let rest = next.0.saturating_sub(cur.1) >= beat;
        let long = cur.1 - cur.0 >= beat && cur.1 - cur.0 >= 2 * typical;
        if rest || long {
            cuts.push(next.0);
        }
    }
    let first = line[0].0;
    let last = line.iter().map(|n| n.1).max().unwrap();
    let mut phrases = Vec::new();
    let mut start = first;
    for c in cuts {
        if c - start >= 2 * bar {
            phrases.push((start, c));
            start = c;
        }
    }
    phrases.push((start, last));
    let mut out = Vec::new();
    for (a, b) in phrases {
        if b - a > 8 * bar {
            let mut t = a;
            while b - t > 6 * bar {
                out.push((t, t + 4 * bar));
                t += 4 * bar;
            }
            out.push((t, b));
        } else {
            out.push((a, b));
        }
    }
    out
}

/// Performs a Standard MIDI File in the chosen style.
pub fn apply(bytes: &[u8], options: &PerformOptions) -> Result<Performance> {
    let smf = Smf::parse(bytes).map_err(|e| anyhow!("not a valid MIDI file: {e}"))?;
    let ppq0 = match smf.header.timing {
        Timing::Metrical(p) => p.as_int().max(1) as u64,
        Timing::Timecode(..) => {
            bail!("performance modes need a file timed in beats, not SMPTE frames")
        }
    };
    let expr = analyze(&smf);
    if expr.notes == 0 {
        return Ok(Performance {
            smf: bytes.to_vec(),
            summary: vec!["Only drums: nothing for the players to shape".into()],
            played_as: options.style,
        });
    }
    // Work at a fine resolution so millisecond nuances fit between ticks.
    let k = if ppq0 < 960 { (960 / ppq0).max(1) } else { 1 };
    let ppq = (ppq0 * k).min(32767);
    let s = options.strength.clamp(0.0, 3.0);
    // Random variation only where the file has none; its own regular pedalling and final
    // slow-down are kept. Everything else is always added.
    let vary_loudness = expr.flat_dynamics();
    let loosen_timing = expr.quantized();
    let keep_pedal = expr.pedalled();
    let add_ending = !expr.slows_at_end;

    // Collect events: notes are taken out to be rewritten; tempo is rebuilt; the rest is kept.
    struct Ev<'a> {
        tick: u64,
        order: u8,
        kind: TrackEventKind<'a>,
    }
    let mut tracks: Vec<Vec<Ev>> = Vec::with_capacity(smf.tracks.len());
    let mut notes: Vec<Note> = Vec::new();
    let mut tempo: Vec<(u64, u32)> = Vec::new();
    let mut time_sig: Option<(u64, u64)> = None;
    let mut has_cc = [[false; 128]; 16];
    // Each channel's volume settings (controller 7), to tell a level set once from a part
    // whose loudness the file shapes over time.
    let mut volumes: [BTreeSet<u8>; 16] = Default::default();
    // The instruments each channel plays (see gm::Voices).
    let mut voices = gm::Voices::<u8>::default();
    let mut note_track: [Option<usize>; 16] = [None; 16];
    let mut track_names: Vec<(usize, String)> = Vec::new();
    for (ti, track) in smf.tracks.iter().enumerate() {
        let mut out = Vec::new();
        let mut tick = 0u64;
        let mut open: HashMap<(u8, u8), Vec<(u64, u8)>> = HashMap::new();
        for e in track {
            tick += e.delta.as_int() as u64 * k;
            match e.kind {
                TrackEventKind::Midi { channel, message } => {
                    let ch = channel.as_int();
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel > 0 => {
                            open.entry((ch, key.as_int()))
                                .or_default()
                                .push((tick, vel.as_int()));
                            note_track[ch as usize].get_or_insert(ti);
                            continue;
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            if let Some(list) = open.get_mut(&(ch, key.as_int()))
                                && !list.is_empty()
                            {
                                let (start, vel) = list.remove(0);
                                notes.push(Note {
                                    track: ti,
                                    ch,
                                    key: key.as_int(),
                                    vel,
                                    start,
                                    end: tick.max(start + 1),
                                    prog: 0,
                                });
                            }
                            continue;
                        }
                        MidiMessage::Controller { controller, value } => {
                            has_cc[ch as usize][controller.as_int() as usize] = true;
                            if controller == 7 {
                                volumes[ch as usize].insert(value.as_int());
                            }
                        }
                        MidiMessage::ProgramChange { program: p } => {
                            voices.choose(ch, tick, p.as_int());
                        }
                        _ => {}
                    }
                    out.push(Ev {
                        tick,
                        order: ORDER_CONTROL,
                        kind: e.kind,
                    });
                }
                TrackEventKind::Meta(MetaMessage::Tempo(t)) => tempo.push((tick, t.as_int())),
                TrackEventKind::Meta(MetaMessage::EndOfTrack) => {}
                TrackEventKind::Meta(MetaMessage::TimeSignature(n, d, ..)) => {
                    time_sig.get_or_insert((n.max(1) as u64, 1u64 << d.min(6)));
                    out.push(Ev {
                        tick,
                        order: ORDER_META,
                        kind: e.kind,
                    });
                }
                TrackEventKind::Meta(MetaMessage::TrackName(n)) => {
                    track_names.push((ti, String::from_utf8_lossy(n).to_lowercase()));
                    out.push(Ev {
                        tick,
                        order: ORDER_META,
                        kind: e.kind,
                    })
                }
                _ => out.push(Ev {
                    tick,
                    order: ORDER_META,
                    kind: e.kind,
                }),
            }
        }
        for ((ch, key), list) in open {
            for (start, vel) in list {
                notes.push(Note {
                    track: ti,
                    ch,
                    key,
                    vel,
                    start,
                    end: tick.max(start + 1),
                    prog: 0,
                });
            }
        }
        tracks.push(out);
    }
    // Each note is played on the instrument its channel has when it starts; the piece as a
    // whole is judged by each channel's main instrument, the one it plays longest.
    for n in notes.iter_mut() {
        voices.note(n.ch, n.start, n.end);
        n.prog = voices.at(n.ch, n.start).unwrap_or(0);
    }
    let program: [Option<u8>; 16] = std::array::from_fn(|c| voices.main(c as u8));
    tempo.sort_by_key(|t| t.0);
    if tempo.first().is_none_or(|t| t.0 > 0) {
        tempo.insert(0, (0, 500_000));
    }
    // Live mode plays a piece for piano alone as one pianist rather than one player per
    // channel: at least 80% of its bars (of those with notes) have only pianos playing, on up
    // to four channels, so a short passage for other instruments, or drums, doesn't make it an
    // ensemble piece, nor a short piano passage a piano piece.
    let solo_piano = {
        let (num, den) = time_sig.unwrap_or((4, 4));
        let bar = (ppq * 4 * num / den).max(1);
        let mut bars: BTreeMap<u64, bool> = BTreeMap::new(); // bar → only pianos
        let mut piano_channels: BTreeSet<u8> = BTreeSet::new();
        for n in &notes {
            let piano = n.ch != gm::DRUM_CHANNEL && n.prog < 8;
            *bars.entry(n.start / bar).or_insert(true) &= piano;
        }
        for n in &notes {
            if bars[&(n.start / bar)] {
                piano_channels.insert(n.ch);
            }
        }
        let only_pianos = bars.values().filter(|&&p| p).count();
        !bars.is_empty() && piano_channels.len() <= 4 && only_pianos * 5 >= bars.len() * 4
    };
    let style = if options.style == Style::Live && solo_piano {
        Style::Pianist
    } else {
        options.style
    };
    let pianist = style == Style::Pianist;
    let resolved = options.rules.resolve(style);
    let rules = &resolved;
    let amt = |name: &str| -> f64 { rules.amount(name) };
    let original_tempo = tempo.clone();
    let us_at = |t: u64| -> f64 {
        let i = original_tempo
            .partition_point(|x| x.0 <= t)
            .saturating_sub(1);
        original_tempo[i].1 as f64
    };
    let ms = |m: f64, t: u64| -> f64 { m * 1000.0 * ppq as f64 / us_at(t) };

    // A total order, so the performance never depends on how the file was read.
    notes.sort_by_key(|n| (n.start, n.key, n.ch, n.end, n.vel, n.track));
    let (num, den) = time_sig.unwrap_or((4, 4));
    let bar = (ppq * 4 * num / den).max(1);
    let compound = den == 8 && num % 3 == 0 && num > 3;
    let beat = if compound {
        ppq * 3 / 2
    } else {
        (ppq * 4 / den).max(1)
    };
    let mut rng = Rng(fnv(bytes) ^ options.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);

    let fam: [Family; 16] = std::array::from_fn(|c| {
        let c = c as u8;
        if pianist && c != gm::DRUM_CHANNEL {
            Family::Keyboard
        } else {
            family(c, program[c as usize].unwrap_or(0))
        }
    });
    // How a note is played: as its own instrument (a part that turns from tuba to pizzicato
    // strings plays those bars plucked), or on the piano with the pianist. `fam` above is each
    // channel's main family, for judgements about the whole piece.
    // Whether a channel is a keyboard at a moment: the piano pedal and no-bend follow it.
    let keys_at = |c: u8, tick: u64| -> bool {
        c != gm::DRUM_CHANNEL
            && (pianist || matches!(voices.at(c, tick), None | Some(0..=7 | 16..=20)))
    };
    let nfam = |n: &Note| -> Family {
        if pianist && n.ch != gm::DRUM_CHANNEL {
            Family::Keyboard
        } else {
            family(n.ch, n.prog)
        }
    };
    // No bend: keys can't bend, so pitch bend goes from keyboard parts (every part, with the
    // pianist).
    let mut unbent: Vec<u8> = Vec::new();
    if rules.on("no-bend") {
        for t in tracks.iter_mut() {
            t.retain(|e| {
                let TrackEventKind::Midi { channel, message } = e.kind else {
                    return true;
                };
                // Pitch bend, and the modulation wheel (vibrato).
                let bends = match message {
                    MidiMessage::PitchBend { .. } => true,
                    MidiMessage::Controller { controller, .. } => controller.as_int() == 1,
                    _ => false,
                };
                if bends && keys_at(channel.as_int(), e.tick) {
                    if !unbent.contains(&channel.as_int()) {
                        unbent.push(channel.as_int());
                    }
                    return false;
                }
                true
            });
        }
        unbent.sort_unstable();
    }
    let used: Vec<u8> = (0..16u8)
        .filter(|&c| note_track[c as usize].is_some())
        .collect();
    // An orchestral piece with percussion: at least half the parts are orchestral instruments
    // (strings, harp, timpani, choir, brass, winds), and nothing is from a band (electric
    // guitars, electric or synth bass, electric pianos, organs, synths). Acoustic guitars and
    // pianos may join, as in a film or game orchestra.
    let pitched_parts: Vec<u8> = used
        .iter()
        .copied()
        .filter(|&c| c != gm::DRUM_CHANNEL)
        .map(|c| program[c as usize].unwrap_or(0))
        .collect();
    // A file that balances its own percussion (choosing the orchestral kit, or shaping the
    // drums' volume or expression over time) is left as written.
    let d = gm::DRUM_CHANNEL as usize;
    let percussion_set = program[d] == Some(48) || volumes[d].len() >= 2 || has_cc[d][11];
    let orchestral = !pianist
        && !percussion_set
        && note_track[gm::DRUM_CHANNEL as usize].is_some()
        && pitched_parts
            .iter()
            .filter(|p| matches!(p, 40..=79))
            .count()
            * 2
            >= pitched_parts.len().max(1)
        && !pitched_parts
            .iter()
            .any(|p| matches!(p, 4 | 5 | 16..=18 | 26..=31 | 33..=39 | 80..=103));

    // Chords: notes one player strikes together. A pianist plays every part; in live mode each
    // channel is its own player.
    let tol = (ppq / 16).max(1);
    let player = |n: &Note| -> u8 { if pianist { 0 } else { n.ch } };
    let pitched: Vec<usize> = (0..notes.len())
        .filter(|&i| notes[i].ch != gm::DRUM_CHANNEL)
        .collect();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut current: HashMap<u8, usize> = HashMap::new();
    for &i in &pitched {
        let p = player(&notes[i]);
        match current.get(&p) {
            Some(&g) if notes[i].start - notes[groups[g][0]].start <= tol => groups[g].push(i),
            _ => {
                current.insert(p, groups.len());
                groups.push(vec![i]);
            }
        }
    }
    let top_of = |g: &Vec<usize>| -> usize { *g.iter().max_by_key(|&&i| notes[i].key).unwrap() };
    let mut group_of = vec![usize::MAX; notes.len()];
    for (gi, g) in groups.iter().enumerate() {
        for &i in g {
            group_of[i] = gi;
        }
    }

    // The melody: by default the top note of each chord. With melody-detect, a channel whose
    // track is named like a melody part is preferred when it's playing.
    let melody_ch: Option<u8> = if rules.on("melody-detect") {
        const NAMES: [&str; 8] = [
            "melody", "lead", "vocal", "voice", "solo", "tune", "sing", "theme",
        ];
        used.iter()
            .copied()
            .filter(|&c| c != gm::DRUM_CHANNEL)
            .find(|&c| {
                let ti = note_track[c as usize];
                track_names
                    .iter()
                    .any(|(t, n)| Some(*t) == ti && NAMES.iter().any(|m| n.contains(m)))
            })
    } else {
        None
    };
    let melody_of = |g: &Vec<usize>| -> usize {
        match melody_ch {
            Some(mc) => g
                .iter()
                .copied()
                .filter(|&i| notes[i].ch == mc)
                .max_by_key(|&i| notes[i].key)
                .unwrap_or_else(|| top_of(g)),
            None => top_of(g),
        }
    };
    // Phrases found in the music, for the phrase arch.
    let phrases: Vec<(u64, u64)> = if rules.on("phrase-arch") {
        let mut line: Vec<(u64, u64)> = groups
            .iter()
            .map(|g| {
                let m = melody_of(g);
                (notes[m].start, notes[m].end)
            })
            .collect();
        line.sort();
        line.dedup_by_key(|n| n.0);
        find_phrases(&line, bar, beat)
    } else {
        Vec::new()
    };
    let phrase_at = |t: u64| -> Option<f64> {
        let i = phrases.partition_point(|p| p.0 <= t).checked_sub(1)?;
        let (a, b) = phrases[i];
        (t < b).then(|| (t - a) as f64 / (b - a).max(1) as f64)
    };

    // Skyline: a chord's top note is the melody only if nothing higher from the same player is
    // still sounding; otherwise the chord is accompaniment under a held melody note.
    // The held melody notes that accompaniment sounds under are collected too.
    let mut sung_over: BTreeSet<usize> = BTreeSet::new();
    let accompaniment: Vec<bool> = if rules.on("skyline") {
        let mut acc = vec![false; groups.len()];
        let mut held: Vec<(u64, u8, u8, usize)> = Vec::new(); // end, key, player, note
        for (gi, g) in groups.iter().enumerate() {
            let start = notes[g[0]].start;
            let p = player(&notes[g[0]]);
            held.retain(|h| h.0 > start + tol);
            let top = melody_of(g);
            let above = held
                .iter()
                .filter(|h| h.2 == p && h.1 > notes[top].key)
                .max_by_key(|h| (h.1, h.3));
            if let Some(h) = above {
                acc[gi] = true;
                sung_over.insert(h.3);
            }
            held.extend(g.iter().map(|&i| (notes[i].end, notes[i].key, p, i)));
        }
        acc
    } else {
        vec![false; groups.len()]
    };
    // Each player's melody line: the melody note of each chord (skipping accompaniment).
    let mut melody_lines: HashMap<u8, Vec<usize>> = HashMap::new();
    for (gi, g) in groups.iter().enumerate() {
        if !accompaniment[gi] {
            melody_lines
                .entry(player(&notes[g[0]]))
                .or_default()
                .push(melody_of(g));
        }
    }

    let mut summary = Vec::new();
    let mut vel: Vec<f64> = notes.iter().map(|n| n.vel as f64).collect();
    let mut shift = vec![0f64; notes.len()];
    let mut end: Vec<f64> = notes.iter().map(|n| n.end as f64).collect();

    // --- Dynamics ---
    {
        let mean = pitched.iter().map(|&i| vel[i]).sum::<f64>() / pitched.len().max(1) as f64;
        // Typed-in files are often uniformly loud; players' average is gentler.
        let lift = if vary_loudness {
            mean.min(84.0) - mean
        } else {
            0.0
        };
        // Drive: a band's rhythm section keeps three quarters of what the lift takes away.
        let band = !pianist
            && note_track[gm::DRUM_CHANNEL as usize].is_some()
            && used
                .iter()
                .any(|&c| matches!(program[c as usize], Some(26..=31 | 33..=39)));
        let drive = if band && rules.on("drive") {
            (0.75 * amt("drive")).min(1.0)
        } else {
            0.0
        };
        let driving = |n: &Note| n.ch == gm::DRUM_CHANNEL || matches!(n.prog, 24..=39);
        let mut driven = 0usize;
        for (i, n) in notes.iter().enumerate() {
            let lift = if drive > 0.0 && lift < 0.0 && driving(n) {
                driven += 1;
                lift * (1.0 - drive)
            } else {
                lift
            };
            let pos = n.start % bar;
            let mut accent = if pos == 0 {
                8.0
            } else if pos % beat == 0 {
                if (num == 4 && den == 4 && pos == 2 * beat) || (compound && pos == bar / 2) {
                    4.0
                } else {
                    2.0
                }
            } else if pos % (beat / 2).max(1) == 0 {
                0.0
            } else {
                -3.0
            };
            match nfam(n) {
                Family::Bowed | Family::Wind | Family::Sustained => accent *= 0.5,
                // Backbeat: snare on beats 2 and 4.
                Family::Drums
                    if matches!(n.key, 38 | 40) && num == 4 && pos % (2 * beat) == beat =>
                {
                    accent += 4.0
                }
                _ => {}
            }
            let noise = if vary_loudness && rules.on("variation") {
                rng.tri() * 5.0 * s * amt("variation")
            } else {
                0.0
            };
            vel[i] += lift + accent * 0.8 * s * amt("accents") + noise;
        }
        // Voicing: melody on top, bass supported, inner notes softer.
        for g in groups
            .iter()
            .filter(|g| g.len() >= 2 && rules.on("voicing"))
        {
            let top = melody_of(g);
            let bottom = *g.iter().min_by_key(|&&i| notes[i].key).unwrap();
            for &i in g {
                vel[i] += if i == top {
                    8.0
                } else if i == bottom {
                    2.0
                } else {
                    -6.0
                } * s
                    * amt("voicing");
            }
        }
        // Melodic contour and phrase endings, along each player's line of top notes.
        let lines = melody_lines.clone();
        for line in lines.values().filter(|_| rules.on("contour")) {
            for (j, &i) in line.iter().enumerate() {
                let lo = j.saturating_sub(4);
                let hi = (j + 5).min(line.len());
                let avg = line[lo..hi]
                    .iter()
                    .map(|&m| notes[m].key as f64)
                    .sum::<f64>()
                    / (hi - lo) as f64;
                vel[i] += ((notes[i].key as f64 - avg) * 0.8).clamp(-6.0, 6.0) * s * amt("contour");
                let next_start = line.get(j + 1).map(|&m| notes[m].start);
                if next_start.is_none_or(|ns| ns >= notes[i].end + beat) {
                    vel[i] -= 6.0 * s * amt("contour");
                    if j > 0 {
                        vel[line[j - 1]] -= 3.0 * s * amt("contour");
                    }
                }
            }
        }
        // Live: in each bar, the part carrying the tune (highest) leads; the others support it.
        let mut led_bars = 0;
        if !pianist && rules.on("lead-part") {
            let mut by_bar: HashMap<u64, BTreeMap<u8, (f64, usize)>> = HashMap::new();
            for &i in &pitched {
                let e = by_bar
                    .entry(notes[i].start / bar)
                    .or_default()
                    .entry(notes[i].ch)
                    .or_insert((0.0, 0));
                e.0 += notes[i].key as f64;
                e.1 += 1;
            }
            // Lead-mix: only parts mixed in front that can carry a tune may lead.
            let mixed_level = |c: u8| -> f64 {
                let v = volumes[c as usize]
                    .iter()
                    .max()
                    .copied()
                    .unwrap_or(100)
                    .max(1);
                40.0 * (v as f64 / 127.0).log10()
            };
            let loudest = pitched_used_for_lead(&used)
                .map(mixed_level)
                .fold(f64::NEG_INFINITY, f64::max);
            let can_lead = |c: u8| -> bool {
                !rules.on("lead-mix")
                    || (mixed_level(c) >= loudest - 10.0
                        && !matches!(program[c as usize], Some(55 | 88..=103 | 112..=127)))
            };
            let mut lead_of: HashMap<u64, u8> = HashMap::new();
            for (b, chans) in &by_bar {
                if chans.len() >= 2 {
                    let candidates = chans.iter().filter(|(c, v)| v.1 >= 2 && can_lead(**c));
                    let lead = candidates.max_by(|a, b| {
                        // Highest part leads; on a tie (doubled parts), the lower channel.
                        (a.1.0 / a.1.1 as f64)
                            .total_cmp(&(b.1.0 / b.1.1 as f64))
                            .then(b.0.cmp(a.0))
                    });
                    // With melody-detect, the melody part leads whenever it plays.
                    let lead = match melody_ch {
                        Some(mc) if chans.contains_key(&mc) => Some(mc),
                        _ => lead.map(|(&c, _)| c),
                    };
                    if let Some(c) = lead {
                        lead_of.insert(*b, c);
                        led_bars += 1;
                    }
                }
            }
            for &i in &pitched {
                if let Some(&c) = lead_of.get(&(notes[i].start / bar)) {
                    vel[i] += if c == notes[i].ch { 5.0 } else { -2.0 } * s * amt("lead-part");
                }
            }
        }
        // Research rules for loudness.
        if rules.on("phrase-arch") {
            for &i in &pitched {
                if let Some(p) = phrase_at(notes[i].start) {
                    let arch =
                        6.0 * (std::f64::consts::PI * p).sin() - if p > 0.85 { 4.0 } else { 0.0 };
                    vel[i] += arch * s * amt("phrase-arch");
                }
            }
        }
        if rules.on("duration-contrast") {
            for &i in &pitched {
                let d = (notes[i].end - notes[i].start) as f64 / beat as f64;
                if d < 0.5 {
                    vel[i] -= 3.0 * s * amt("duration-contrast");
                } else if d >= 1.0 {
                    vel[i] += 2.0 * s * amt("duration-contrast");
                }
            }
        }
        if !pianist && rules.on("balance") {
            for (i, n) in notes.iter().enumerate() {
                let adjust = match (nfam(n), n.prog) {
                    (Family::Drums, _) => -3.0,
                    (_, 56..=63) => -4.0,
                    (_, 64..=79) => 3.0,
                    (Family::Plucked, _) => 2.0,
                    _ => 0.0,
                };
                vel[i] += adjust * s * amt("balance");
            }
        }
        // Skyline: accompaniment under a held melody note loses the melody's emphasis.
        let mut accompanied = 0;
        if rules.on("skyline") {
            for (gi, g) in groups.iter().enumerate() {
                if !accompaniment[gi] {
                    continue;
                }
                accompanied += 1;
                if g.len() >= 2 && rules.on("voicing") {
                    vel[melody_of(g)] -= 8.0 * s * amt("voicing");
                }
                for &i in g {
                    vel[i] -= 6.0 * s * amt("skyline");
                }
            }
            // The melody note held above accompaniment sings out over it.
            for &i in &sung_over {
                vel[i] += 6.0 * s * amt("skyline");
            }
        }
        // Melodic and harmonic charge (KTH), from a guessed key and chords.
        let tonic = estimate_tonic(&notes, &pitched);
        let song_end = notes.iter().map(|n| n.end).max().unwrap_or(0);
        let seg = if bar % 2 == 0 && num % 2 == 0 {
            bar / 2
        } else {
            bar
        };
        let chords = if rules.on("melodic-charge") || rules.on("harmonic-charge") {
            estimate_chords(&notes, &pitched, seg, song_end)
        } else {
            Vec::new()
        };
        let chord_at =
            |t: u64| -> Option<(u8, bool)> { chords.get((t / seg) as usize).copied().flatten() };
        if rules.on("melodic-charge") {
            for line in melody_lines.values() {
                for &i in line {
                    let root = chord_at(notes[i].start).map(|c| c.0).unwrap_or(tonic);
                    let charge = MELODIC_CHARGE
                        [((notes[i].key as i32 - root as i32).rem_euclid(12)) as usize];
                    vel[i] += (charge * 0.8).min(6.0) * s * amt("melodic-charge");
                }
            }
        }
        if rules.on("harmonic-charge") {
            // A chord's charge: the mean melodic charge of its notes relative to the key, above
            // that of the home chord.
            let mc = |pc: u8| MELODIC_CHARGE[((pc as i32 - tonic as i32).rem_euclid(12)) as usize];
            for &i in &pitched {
                if let Some((root, minor)) = chord_at(notes[i].start) {
                    let third = if minor { 3 } else { 4 };
                    let h = ((mc(root) + mc((root + third) % 12) + mc((root + 7) % 12)) / 3.0
                        - 5.0 / 3.0)
                        .max(0.0);
                    vel[i] += (h * 1.2).min(6.0) * s * amt("harmonic-charge");
                }
            }
        }
        // Hand balance: whatever isn't the melody stays clearly under it.
        let mut balanced = 0;
        if rules.on("hand-balance") {
            let melody: BTreeSet<usize> = melody_lines.values().flatten().copied().collect();
            for &i in &pitched {
                if !melody.contains(&i) {
                    vel[i] -= 10.0 * s * amt("hand-balance");
                    balanced += 1;
                }
            }
        }
        // Ostinato: a bar of accompaniment repeating its neighbour is played lightly and evenly,
        // with a little weight on its first note.
        let mut ostinato_bars = 0;
        if rules.on("ostinato") {
            let melody: BTreeSet<usize> = melody_lines.values().flatten().copied().collect();
            let mut bars: BTreeMap<(u8, u64), Vec<usize>> = BTreeMap::new();
            for &i in &pitched {
                if !melody.contains(&i) {
                    bars.entry((notes[i].ch, notes[i].start / bar))
                        .or_default()
                        .push(i);
                }
            }
            let pattern = |idx: &Vec<usize>| -> Vec<(u64, u8)> {
                let mut p: Vec<(u64, u8)> = idx
                    .iter()
                    .map(|&i| ((notes[i].start % bar) / tol, notes[i].key))
                    .collect();
                p.sort_unstable();
                p
            };
            let alike = |a: &[(u64, u8)], b: &[(u64, u8)]| -> bool {
                if a.len() < 3 || b.len() < 3 || a.len().abs_diff(b.len()) > 1 {
                    return false;
                }
                let shared = a.iter().filter(|x| b.contains(x)).count();
                shared * 5 >= a.len().max(b.len()) * 4
            };
            let keys: Vec<(u8, u64)> = bars.keys().copied().collect();
            for &(ch, b) in &keys {
                let me = pattern(&bars[&(ch, b)]);
                let near = [b.checked_sub(1), Some(b + 1)]
                    .into_iter()
                    .flatten()
                    .filter_map(|nb| bars.get(&(ch, nb)))
                    .any(|other| alike(&me, &pattern(other)));
                if !near {
                    continue;
                }
                ostinato_bars += 1;
                let idx = &bars[&(ch, b)];
                let mean = idx.iter().map(|&i| vel[i]).sum::<f64>() / idx.len() as f64;
                let first = *idx
                    .iter()
                    .min_by_key(|&&i| (notes[i].start, notes[i].key))
                    .unwrap();
                let a = amt("ostinato");
                for &i in idx {
                    // Evener: halfway to the bar's average; lighter overall.
                    vel[i] += ((mean - vel[i]) * 0.5 - 6.0 * s) * a;
                    if i == first {
                        vel[i] += 4.0 * s * a;
                    }
                }
            }
        }
        // Bass weight: low notes lighter the lower they go (below C3, at most 8 steps).
        let mut lightened = 0;
        if rules.on("bass-weight") {
            for &i in &pitched {
                if notes[i].key < 48 {
                    vel[i] -= ((48 - notes[i].key) as f64 * 0.4).min(8.0) * s * amt("bass-weight");
                    lightened += 1;
                }
            }
        }
        // Weight: the loudest notes keep headroom instead of all hitting the maximum.
        let mut cushioned = 0;
        if rules.on("weight") {
            let a = amt("weight").min(1.0);
            for v in vel.iter_mut() {
                if *v > 100.0 {
                    let knee = 100.0 + 27.0 * (1.0 - (-(*v - 100.0) / 27.0).exp());
                    *v += (knee - *v) * a;
                    cushioned += 1;
                }
            }
        }
        // Percussion at the back of the stage, in an orchestral piece: the snare softer.
        let mut snare_back = 0;
        if orchestral && rules.on("percussion-back") {
            for (i, n) in notes.iter().enumerate() {
                if n.ch == gm::DRUM_CHANNEL && matches!(n.key, 37 | 38 | 40) {
                    vel[i] *= 1.0 - 0.25 * amt("percussion-back").min(2.0);
                    snare_back += 1;
                }
            }
        }
        // Soft floor: however the rules add up, a note isn't softened below pianissimo. Below
        // 45, softening eases toward 33 (a softer note stays softer than its neighbour); a note
        // the file writes softer than that keeps its own loudness as its floor.
        let mut floored = 0;
        if rules.on("soft-floor") {
            const FLOOR: f64 = 33.0;
            const KNEE: f64 = 45.0;
            for (i, v) in vel.iter_mut().enumerate() {
                let written = notes[i].vel as f64;
                if *v >= KNEE || *v >= written {
                    continue;
                }
                let eased = if written <= FLOOR {
                    written
                } else {
                    let floor = FLOOR;
                    let knee = KNEE.min(written);
                    if *v >= knee {
                        continue;
                    }
                    floor + (knee - floor) * ((*v - knee) / (knee - floor)).exp()
                };
                if eased > *v {
                    *v = eased;
                    floored += 1;
                }
            }
        }
        for v in vel.iter_mut() {
            *v = v.clamp(1.0, 127.0);
        }
        let lo = vel.iter().cloned().fold(127.0, f64::min);
        let hi = vel.iter().cloned().fold(1.0, f64::max);
        let mut done = Vec::new();
        for (rule, text) in [
            ("voicing", "melody brought out"),
            ("accents", "downbeats accented"),
            ("contour", "phrases shaped"),
            ("phrase-arch", "phrase arches"),
            ("duration-contrast", "duration contrast"),
            ("balance", "sections balanced"),
        ] {
            if rules.on(rule) && (rule != "balance" || !pianist) {
                done.push(text);
            }
        }
        if melody_ch.is_some() {
            done.push("melody part found from its track name");
        }
        if accompanied > 0 {
            done.push("accompaniment under held melody notes kept softer");
        }
        if rules.on("melodic-charge") {
            done.push("melody notes far from the harmony emphasised");
        }
        if rules.on("harmonic-charge") {
            done.push("remote chords emphasised");
        }
        if cushioned > 0 {
            done.push("loud notes given headroom");
        }
        if balanced > 0 {
            done.push("accompaniment kept under the melody");
        }
        if ostinato_bars > 0 {
            done.push("repeated figures played lightly and evenly");
        }
        if lightened > 0 {
            done.push("low notes lightened");
        }
        if floored > 0 {
            done.push("no note softened below pianissimo");
        }
        if snare_back > 0 {
            done.push("snare softer (percussion at the back of the stage)");
        }
        if led_bars > 0 {
            done.push(if rules.on("lead-mix") {
                "the leading part (of those mixed in front) brought forward"
            } else {
                "the leading part brought forward"
            });
        }
        if driven > 0 {
            done.push("the rhythm section kept near the file's loudness (drive)");
        }
        if vary_loudness && rules.on("variation") {
            done.push("every note varied");
        }
        summary.push(format!(
            "Dynamics: {} (loudness now {lo:.0}–{hi:.0})",
            done.join(", ")
        ));
    }

    // --- Timing ---
    // Weight: a loud chord after a jump of more than an octave arrives a moment later, as the
    // hand travels.
    let mut weight_delay = vec![0f64; groups.len()];
    if rules.on("weight") {
        let mut last: HashMap<u8, (u8, u8)> = HashMap::new(); // player → (lowest, highest)
        for (gi, g) in groups.iter().enumerate() {
            let p = player(&notes[g[0]]);
            let lo = g.iter().map(|&i| notes[i].key).min().unwrap();
            let hi = g.iter().map(|&i| notes[i].key).max().unwrap();
            let loud = g.iter().map(|&i| vel[i]).sum::<f64>() / g.len() as f64 > 100.0;
            if let Some(&(plo, phi)) = last.get(&p) {
                let jump = (lo as i32 - plo as i32)
                    .abs()
                    .max((hi as i32 - phi as i32).abs());
                let hands = matches!(nfam(&notes[g[0]]), Family::Keyboard | Family::Plucked);
                if loud && jump > 12 && hands {
                    weight_delay[gi] = 15.0 * s * amt("weight");
                }
            }
            last.insert(p, (lo, hi));
        }
    }
    let (mut rolled, mut strummed) = (0, 0);
    for (gi, g) in groups.iter().enumerate() {
        let t0 = notes[g[0]].start;
        let f = nfam(&notes[g[0]]);
        let jitter = if loosen_timing && rules.on("jitter") {
            rng.tri() * 8.0 * s * amt("jitter")
        } else {
            0.0
        };
        let mut by_key = g.clone();
        by_key.sort_by_key(|&i| notes[i].key);
        let mut offset: HashMap<usize, f64> = HashMap::new();
        // The parts whose own chord here is wide (an octave or more, four notes or more) and
        // held: a pianist rolls a chord like that from the bottom up. Each part's chord is
        // judged on its own, because the pianist plays every part: a hit the whole band
        // strikes together is a block, however wide it is all together.
        let mut rolls: Vec<Vec<usize>> = Vec::new();
        if f == Family::Keyboard && rules.on("roll") {
            let mut parts: Vec<u8> = by_key.iter().map(|&i| notes[i].ch).collect();
            parts.sort_unstable();
            parts.dedup();
            for ch in parts {
                let part: Vec<usize> = by_key
                    .iter()
                    .copied()
                    .filter(|&i| notes[i].ch == ch)
                    .collect();
                let span = notes[*part.last().unwrap()].key - notes[part[0]].key;
                let held = part.iter().any(|&i| notes[i].end - notes[i].start >= beat);
                if part.len() >= 4 && span >= 12 && held {
                    rolls.push(part);
                }
            }
        }
        match f {
            Family::Keyboard if !rolls.is_empty() => {
                rolled += rolls.len();
                for part in &rolls {
                    for (idx, &i) in part.iter().enumerate() {
                        offset.insert(i, idx as f64 * 14.0 * s * amt("roll"));
                    }
                }
                // The rest of the chord as usual: the melody slightly ahead.
                let top = melody_of(g);
                for &i in g {
                    if let std::collections::hash_map::Entry::Vacant(e) = offset.entry(i) {
                        let lead = rules.on("melody-lead") && g.len() >= 2 && i != top;
                        e.insert(if lead {
                            18.0 * s * amt("melody-lead")
                        } else {
                            0.0
                        });
                    }
                }
            }
            Family::Keyboard if rules.on("touch-timing") && g.len() >= 2 => {
                // Louder keys move the hammer faster, so their notes sound sooner (about 1 ms
                // per step of loudness, relative to the chord's average).
                let mean = g.iter().map(|&i| vel[i]).sum::<f64>() / g.len() as f64;
                for &i in g {
                    offset.insert(
                        i,
                        ((mean - vel[i]) * 1.0 * amt("touch-timing")).clamp(-30.0, 30.0),
                    );
                }
            }
            Family::Keyboard => {
                let top = melody_of(g);
                for &i in g {
                    offset.insert(
                        i,
                        if rules.on("melody-lead") && g.len() >= 2 && i != top {
                            18.0 * s * amt("melody-lead")
                        } else {
                            0.0
                        },
                    );
                }
            }
            Family::Plucked if rules.on("strum") && g.len() >= 3 => {
                // Strum: down (low to high) on the beat, up (high to low) off it.
                strummed += 1;
                if t0 % beat >= tol && beat - t0 % beat >= tol {
                    by_key.reverse();
                }
                for (idx, &i) in by_key.iter().enumerate() {
                    offset.insert(i, idx as f64 * 8.0 * s * amt("strum"));
                }
            }
            Family::Bowed if rules.on("section-spread") => {
                for &i in g {
                    offset.insert(i, rng.tri() * 6.0 * s * amt("section-spread"));
                }
            }
            _ if rules.on("section-spread") => {
                for &i in g {
                    offset.insert(i, rng.tri() * 3.0 * s * amt("section-spread"));
                }
            }
            _ => {
                for &i in g {
                    offset.insert(i, 0.0);
                }
            }
        }
        for &i in g {
            let noise = if loosen_timing && rules.on("jitter") {
                rng.tri() * 2.5 * s * amt("jitter")
            } else {
                0.0
            };
            let base = jitter + offset[&i] + noise;
            let total = if weight_delay[gi] != 0.0 {
                base + weight_delay[gi]
            } else {
                base
            };
            shift[i] = ms(total.max(-30.0), t0);
        }
    }
    if loosen_timing && rules.on("jitter") {
        for (i, n) in notes.iter().enumerate() {
            if n.ch == gm::DRUM_CHANNEL {
                shift[i] = ms(rng.tri() * 3.0 * s * amt("jitter"), n.start);
            }
        }
    }
    // Legato: a note that runs into the next one overlaps it slightly; winds breathe instead
    // every two bars.
    let mut starts_by_player: HashMap<u8, Vec<u64>> = HashMap::new();
    for &i in &pitched {
        starts_by_player
            .entry(player(&notes[i]))
            .or_default()
            .push(notes[i].start);
    }
    for v in starts_by_player.values_mut() {
        v.dedup();
    }
    let mut breaths = 0;
    for &i in pitched
        .iter()
        .filter(|_| rules.on("legato") || rules.on("breaths"))
    {
        let n = &notes[i];
        let f = nfam(n);
        let overlap = match f {
            Family::Keyboard => 25.0,
            Family::Bowed => 40.0,
            Family::Wind | Family::Sustained => 30.0,
            _ => continue,
        };
        let starts = &starts_by_player[&player(n)];
        let k = starts.partition_point(|&t| t <= n.start + tol);
        if let Some(&next) = starts.get(k)
            && n.end + tol >= next
            && n.end <= next + tol
        {
            if rules.on("breaths") && f == Family::Wind && next % bar == 0 && (next / bar) % 2 == 0
            {
                end[i] =
                    (next as f64 - ms(70.0 * s * amt("breaths"), next)).max(n.start as f64 + 1.0);
                breaths += 1;
            } else if rules.on("legato") {
                end[i] = next as f64 + ms(overlap * s * amt("legato"), next);
            }
        }
    }
    {
        let mut done: Vec<String> = Vec::new();
        if loosen_timing {
            done.push(if pianist {
                "small irregularities".into()
            } else {
                "each player slightly free".into()
            });
        }
        if notes.iter().any(|n| nfam(n) == Family::Keyboard) {
            if rules.on("touch-timing") {
                done.push("louder notes sound slightly sooner".into());
            } else if rules.on("melody-lead") {
                done.push("melody slightly ahead of its chords".into());
            }
        }
        if rolled > 0 {
            done.push(format!("{rolled} wide chords rolled"));
        }
        if strummed > 0 {
            done.push(format!("{strummed} chords strummed"));
        }
        if breaths > 0 {
            done.push(format!("winds breathe {breaths} times"));
        }
        if rules.on("legato") {
            done.push("legato".into());
        }
        if rules.on("duration-contrast") {
            done.push("short notes shortened".into());
        }
        summary.push(format!("Timing: {}", done.join(", ")));
    }

    // Duration contrast: short notes a little shorter.
    if rules.on("duration-contrast") {
        for &i in &pitched {
            let len = end[i] - notes[i].start as f64;
            if ((notes[i].end - notes[i].start) as f64) < beat as f64 * 0.5 {
                end[i] =
                    notes[i].start as f64 + len * (1.0 - 0.15 * amt("duration-contrast")).max(0.3);
            }
        }
    }

    // Leap and repetition articulation along each melody line (KTH).
    let mut articulated = 0;
    for line in melody_lines.values() {
        for w in line.windows(2) {
            let (a, b) = (w[0], w[1]);
            let interval = notes[b].key as i32 - notes[a].key as i32;
            let len = end[a] - notes[a].start as f64;
            if rules.on("leap-duration") && interval.abs() >= 5 {
                let f = 0.12 * amt("leap-duration");
                end[a] = notes[a].start as f64 + len * if interval > 0 { 1.0 - f } else { 1.0 + f };
                articulated += 1;
            }
            let gap = if rules.on("leap-articulation") && interval.abs() >= 5 {
                ms(30.0 * s * amt("leap-articulation"), notes[b].start)
            } else if rules.on("repetition-articulation") && interval == 0 {
                ms(40.0 * s * amt("repetition-articulation"), notes[b].start)
            } else {
                0.0
            };
            if gap > 0.0 && end[a] > notes[b].start as f64 - gap {
                end[a] = (notes[b].start as f64 - gap).max(notes[a].start as f64 + 1.0);
                articulated += 1;
            }
        }
    }
    if articulated > 0 {
        summary.push(format!(
            "Articulation: {articulated} leaps and repeated notes shaped"
        ));
    }

    // New positions, keeping each note's length.
    let mut new_start: Vec<u64> = (0..notes.len())
        .map(|i| (notes[i].start as f64 + shift[i]).round().max(0.0) as u64)
        .collect();
    let mut new_end: Vec<u64> = (0..notes.len())
        .map(|i| ((end[i] + shift[i]).round() as u64).max(new_start[i] + 1))
        .collect();

    // --- Ending and phrase breathing (the conductor's tempo) ---
    let mut zone_start = u64::MAX;
    let ritard = rules.on("final-ritard") || rules.on("runner-ritard");
    if add_ending && (ritard || rules.on("fermata")) {
        let last_onset = notes.iter().map(|n| n.start).max().unwrap_or(0);
        let song_end = notes.iter().map(|n| n.end).max().unwrap_or(0);
        zone_start = (last_onset - last_onset % bar).saturating_sub(bar);
        if song_end > zone_start + beat {
            let runner = rules.on("runner-ritard");
            if ritard {
                tempo.retain(|t| t.0 <= zone_start);
                let step = (beat / 2).max(1);
                let mut t = zone_start;
                while t <= song_end {
                    let p = (t - zone_start) as f64 / (song_end - zone_start) as f64;
                    let f = if runner {
                        // Friberg & Sundberg: tempo v(x) = (1 + (w^q - 1) x)^(1/q), like a runner
                        // stopping; final tempo w, curvature q = 3.
                        let w = (1.0 - 0.30 * s.min(2.0) * amt("runner-ritard")).max(0.4);
                        (1.0 + (w.powi(3) - 1.0) * p)
                            .max(0.0)
                            .powf(1.0 / 3.0)
                            .max(w)
                    } else {
                        (1.0 - 0.30 * s.min(2.0) * p.powf(1.6) * amt("final-ritard")).max(0.4)
                    };
                    tempo.push((t, (us_at(t) / f).round() as u32));
                    t += step;
                }
            }
            // Hold the final chord a little longer.
            if rules.on("fermata") {
                for i in 0..notes.len() {
                    if notes[i].start + tol >= last_onset {
                        let len = new_end[i] - new_start[i];
                        new_end[i] += (len as f64 * 0.5 * amt("fermata")) as u64;
                    }
                }
            }
            let mut what = Vec::new();
            if ritard {
                what.push(format!(
                    "slows down over the last {} bars{}",
                    if zone_start == 0 { 1 } else { 2 },
                    if runner {
                        " like a runner stopping"
                    } else {
                        ""
                    }
                ));
            }
            if rules.on("fermata") {
                what.push("holds the final chord".to_string());
            }
            summary.push(format!("Ending: {}", what.join(" and ")));
        }
    } else if !add_ending {
        summary.push("Ending: kept the file's own slow-down".into());
    }
    if rules.on("phrase-arch") {
        // Each phrase pushes forward a little into its middle and eases off at its end.
        let step = (beat / 2).max(1);
        let mut arched = 0;
        for &(a, b) in &phrases {
            // Stop where the final slow-down takes over; leave the file's own tempo changes.
            let b = b.min(zone_start);
            if b < a + bar || original_tempo.iter().any(|x| x.0 > a && x.0 < b) {
                continue;
            }
            arched += 1;
            let mut t = a;
            while t < b {
                let p = (t - a) as f64 / (b - a) as f64;
                let m = 1.0 + 0.04 * s * amt("phrase-arch") * (std::f64::consts::PI * p).sin()
                    - 0.08 * s * amt("phrase-arch") * ((p - 0.75) / 0.25).max(0.0).powi(2);
                tempo.push((t, (us_at(t) / m.max(0.5)).round() as u32));
                t += step;
            }
            tempo.push((b, us_at(b) as u32));
        }
        if arched > 0 {
            summary.push(format!(
                "Phrasing: {arched} phrases found in the music, each shaped as an arch"
            ));
        }
    }
    if rules.on("phrase-breath") {
        // Each four-bar phrase breathes: its last beat is slightly slower.
        let song_end = notes.iter().map(|n| n.end).max().unwrap_or(0);
        let limit = zone_start.min(song_end);
        let mut phrases = 0;
        let mut b = 3u64;
        while (b + 1) * bar <= limit {
            let t1 = (b + 1) * bar - beat;
            let t2 = (b + 1) * bar;
            if !original_tempo.iter().any(|x| x.0 > t1 && x.0 <= t2) {
                tempo.push((
                    t1,
                    (us_at(t1) / (1.0 - 0.05 * s * amt("phrase-breath"))).round() as u32,
                ));
                tempo.push((t2, us_at(t2) as u32));
                phrases += 1;
            }
            b += 4;
        }
        if phrases > 0 {
            summary.push(format!(
                "Phrasing: {phrases} four-bar phrases breathe at their ends"
            ));
        }
    }
    tempo.sort_by_key(|t| t.0);
    tempo.dedup_by_key(|t| t.0);
    {
        // Research rules that bend the tempo beat by beat.
        let song_end = notes.iter().map(|n| n.end).max().unwrap_or(0);
        let beats = song_end / beat + 1;
        let mut mods: Vec<(u64, u64, f64)> = Vec::new();
        let (mut broadened, mut uphill, mut charged) = (0, 0, 0);
        if rules.on("weight") || rules.on("faster-uphill") {
            let mut loud = vec![(0.0f64, 0usize); beats as usize];
            for &i in &pitched {
                let b = (notes[i].start / beat) as usize;
                loud[b].0 += vel[i];
                loud[b].1 += 1;
            }
            let mut rising = vec![(0usize, 0usize); beats as usize]; // (steps up, steps)
            for line in melody_lines.values() {
                for w in line.windows(2) {
                    let b = (notes[w[1]].start / beat) as usize;
                    rising[b].1 += 1;
                    if notes[w[1]].key > notes[w[0]].key {
                        rising[b].0 += 1;
                    }
                }
            }
            for b in 0..beats {
                let (a, z) = (b * beat, (b + 1) * beat);
                if z > zone_start {
                    break;
                }
                let (sum, n) = loud[b as usize];
                if rules.on("weight") && n > 0 && sum / n as f64 > 100.0 {
                    let x = ((sum / n as f64 - 100.0) / 27.0).min(1.0);
                    mods.push((a, z, 1.0 + 0.05 * s * amt("weight") * x));
                    broadened += 1;
                }
                let (up, steps) = rising[b as usize];
                if rules.on("faster-uphill") && steps >= 3 && up == steps {
                    mods.push((a, z, 1.0 - 0.04 * s * amt("faster-uphill")));
                    uphill += 1;
                }
            }
        }
        if rules.on("harmonic-charge") {
            let tonic = estimate_tonic(&notes, &pitched);
            let seg = if bar % 2 == 0 && num % 2 == 0 {
                bar / 2
            } else {
                bar
            };
            let chords = estimate_chords(&notes, &pitched, seg, song_end);
            let mc = |pc: u8| MELODIC_CHARGE[((pc as i32 - tonic as i32).rem_euclid(12)) as usize];
            for (k, c) in chords.iter().enumerate() {
                let (a, z) = (k as u64 * seg, (k as u64 + 1) * seg);
                if let Some((root, minor)) = c {
                    let third = if *minor { 3 } else { 4 };
                    let h = ((mc(*root) + mc((root + third) % 12) + mc((root + 7) % 12)) / 3.0
                        - 5.0 / 3.0)
                        .max(0.0);
                    if h > 0.5 && z <= zone_start {
                        mods.push((a, z, 1.0 + 0.01 * h * s * amt("harmonic-charge")));
                        charged += 1;
                    }
                }
            }
        }
        for &(a, z, f) in &mods {
            modulate_tempo(&mut tempo, a, z, f);
        }
        if !mods.is_empty() {
            tempo.dedup_by_key(|t| t.0);
        }
        let mut done = Vec::new();
        if broadened > 0 {
            done.push(format!("{broadened} loud beats broadened"));
        }
        if uphill > 0 {
            done.push(format!("{uphill} rising runs pressed forward"));
        }
        if charged > 0 {
            done.push(format!("{charged} passages on remote chords broadened"));
        }
        if !done.is_empty() {
            summary.push(format!("Tempo: {}", done.join(", ")));
        }
    }

    // A note must end before the same key is struck again on its channel.
    let mut by_key: HashMap<(u8, u8), Vec<usize>> = HashMap::new();
    for (i, n) in notes.iter().enumerate() {
        by_key.entry((n.ch, n.key)).or_default().push(i);
    }
    for list in by_key.values_mut() {
        list.sort_by_key(|&i| new_start[i]);
        for w in 1..list.len() {
            let (a, b) = (list[w - 1], list[w]);
            if new_end[a] >= new_start[b] {
                new_end[a] = new_start[b].saturating_sub(1).max(new_start[a] + 1);
                if new_end[a] >= new_start[b] {
                    new_start[b] = new_end[a] + 1;
                    new_end[b] = new_end[b].max(new_start[b] + 1);
                }
            }
        }
    }

    // Extra controller events: (channel, tick, controller, value).
    let mut controls: Vec<(u8, u64, u8, u8)> = Vec::new();

    // --- Swells and vibrato on long notes (live: strings and winds) ---
    if !pianist {
        let mut shaped = 0;
        // Each note as its own instrument: a part's bowed or blown notes, not the bars where
        // it changes to another instrument.
        let swelling = |n: &Note| matches!(nfam(n), Family::Bowed | Family::Wind);
        for &c in &used {
            if !notes.iter().any(|n| n.ch == c && swelling(n)) {
                continue;
            }
            let (do_expr, do_vib) = (
                rules.on("swells") && !has_cc[c as usize][11],
                rules.on("vibrato") && !has_cc[c as usize][1] && !options.own_vibrato.contains(&c),
            );
            if !do_expr && !do_vib {
                continue;
            }
            let mut idx: Vec<usize> = pitched
                .iter()
                .copied()
                .filter(|&i| notes[i].ch == c && swelling(&notes[i]))
                .collect();
            idx.sort_by_key(|&i| new_start[i]);
            let mut level = 0u8;
            for &i in &idx {
                let bowed = nfam(&notes[i]) == Family::Bowed;
                let depth =
                    ((if bowed { 40.0 } else { 25.0 }) * s * amt("vibrato")).clamp(0.0, 90.0) as u8;
                let alone = groups[group_of[i]].len() == 1;
                let long = notes[i].end - notes[i].start >= beat;
                let (a, b) = (new_start[i], new_end[i]);
                if alone && long && b > a + 4 {
                    shaped += 1;
                    let dur_ms = (b - a) as f64 * us_at(a) / 1000.0 / ppq as f64;
                    let steps = ((dur_ms / 60.0) as usize).clamp(4, 40);
                    for j in 0..=steps {
                        let p = j as f64 / steps as f64;
                        let shape = if p < 0.4 {
                            p / 0.4
                        } else {
                            1.0 - (p - 0.4) / 0.6 * 0.6
                        };
                        let raw = 84.0 + 24.0 * shape;
                        let v =
                            (100.0 + (raw - 100.0) * s * amt("swells")).clamp(30.0, 127.0) as u8;
                        if do_expr {
                            controls.push((c, a + ((b - a) as f64 * p) as u64, 11, v));
                        }
                    }
                    level = 1;
                    if do_vib && depth > 0 {
                        // Vibrato grows in after the note settles.
                        let onset = a + ms(300.0f64.min(dur_ms * 0.4), a) as u64;
                        let ramp = ms(300.0, a) as u64;
                        for j in 0..=6u64 {
                            let t = onset + ramp * j / 6;
                            if t < b {
                                controls.push((c, t, 1, (depth as u64 * j / 6) as u8));
                            }
                        }
                        controls.push((c, b, 1, 0));
                    }
                } else if do_expr && level != 0 {
                    controls.push((c, a, 11, 100));
                    level = 0;
                }
            }
            if do_expr {
                controls.push((c, 0, 11, 100));
            }
        }
        if shaped > 0 {
            let own: Vec<u8> = options
                .own_vibrato
                .iter()
                .copied()
                .filter(|&c| {
                    used.contains(&c) && matches!(fam[c as usize], Family::Bowed | Family::Wind)
                })
                .collect();
            summary.push(format!(
                "Strings and winds: {shaped} long notes swell, with vibrato{}",
                if own.is_empty() {
                    String::new()
                } else {
                    format!(
                        " (none added on channel{} {}, whose solo voice has its own)",
                        if own.len() == 1 { "" } else { "s" },
                        crate::channels::channel_ranges(&own)
                    )
                }
            ));
        }
    }

    // --- Pedal (piano parts) ---
    // The channels that play the piano at some point; pedalled only while they do.
    let piano: Vec<u8> = used
        .iter()
        .copied()
        .filter(|&c| {
            notes
                .iter()
                .any(|n| n.ch == c && nfam(n) == Family::Keyboard)
        })
        .collect();
    if !piano.is_empty() && !keep_pedal && rules.on("pedal") {
        let mut pedal: Vec<(u64, u8)> = Vec::new();
        let pg: Vec<Vec<usize>> = groups
            .iter()
            .map(|g| {
                g.iter()
                    .copied()
                    .filter(|&i| nfam(&notes[i]) == Family::Keyboard)
                    .collect::<Vec<_>>()
            })
            .filter(|g| !g.is_empty())
            .collect();
        let mut seg_start = 0u64;
        let mut seg_bass: Option<u8> = None;
        let mut seg_pcs: BTreeSet<u8> = BTreeSet::new();
        let mut sounding_until = 0u64;
        let mut down = false;
        let mut sorted_pg = pg;
        sorted_pg.sort_by_key(|g| notes[g[0]].start);
        for g in &sorted_pg {
            let start = notes[g[0]].start;
            let at = g.iter().map(|&i| new_start[i]).min().unwrap();
            let pcs: BTreeSet<u8> = g.iter().map(|&i| notes[i].key % 12).collect();
            let low = g.iter().map(|&i| notes[i].key).min().unwrap();
            let bass = (low < 60).then_some(low % 12);
            if !down {
                pedal.push((at + ms(60.0, start) as u64, 127));
                down = true;
                (seg_start, seg_bass, seg_pcs) = (start, bass, pcs.clone());
            } else if start > sounding_until + beat / 2 {
                // Silence: let go during the rest, press again with the next sound.
                pedal.push((sounding_until.max(seg_start) + ms(30.0, start) as u64, 0));
                pedal.push((at + ms(60.0, start) as u64, 127));
                (seg_start, seg_bass, seg_pcs) = (start, bass, pcs.clone());
            } else {
                let bass_change = bass.is_some() && bass != seg_bass;
                let new_harmony =
                    start.is_multiple_of(bar) && pcs.difference(&seg_pcs).count() >= 2;
                let too_long = start - seg_start >= 2 * bar;
                if (bass_change || new_harmony || too_long) && start - seg_start >= beat / 2 {
                    pedal.push((at + ms(25.0, start) as u64, 0));
                    pedal.push((at + ms(90.0, start) as u64, 127));
                    (seg_start, seg_bass, seg_pcs) = (start, bass.or(seg_bass), pcs.clone());
                } else {
                    seg_pcs.extend(pcs);
                }
            }
            sounding_until = sounding_until.max(g.iter().map(|&i| notes[i].end).max().unwrap());
        }
        let last = new_end.iter().copied().max().unwrap_or(0);
        pedal.push((last + ms(150.0, last) as u64, 0));
        let presses = pedal.iter().filter(|p| p.1 == 127).count();
        let replaced = piano.iter().any(|&c| has_cc[c as usize][64]);
        // The file's own (sparse) pedal events would fight the new ones.
        for t in tracks.iter_mut() {
            t.retain(|e| {
                !matches!(e.kind, TrackEventKind::Midi { channel, message: MidiMessage::Controller { controller, .. } }
                    if controller == 64 && piano.contains(&channel.as_int()))
            });
        }
        for &c in &piano {
            // Up while the channel plays another instrument: let go as its first note starts.
            for &(t, v) in &pedal {
                controls.push((c, t, 64, if keys_at(c, t) { v } else { 0 }));
            }
            let mut was_keys = true;
            for n in notes.iter().filter(|n| n.ch == c) {
                let keys = nfam(n) == Family::Keyboard;
                if was_keys && !keys {
                    controls.push((c, n.start, 64, 0));
                }
                was_keys = keys;
            }
        }
        summary.push(format!(
            "Pedal: legato pedalling {} on channel{} {} ({presses} presses)",
            if replaced {
                "replaces the file's sparse pedalling"
            } else {
                "added"
            },
            if piano.len() == 1 { "" } else { "s" },
            crate::channels::channel_ranges(&piano)
        ));
    } else if !piano.is_empty() {
        summary.push("Pedal: kept the file's own".into());
    }

    // --- No chorus, detune, tremolo or phaser on acoustic instruments ---
    // Always, in both styles: real acoustic instruments don't have these effects. In live mode,
    // electric and electronic instruments keep theirs. An explicit --effects is applied after
    // this, so it can still put one back.
    {
        let mut cleared: BTreeSet<&str> = BTreeSet::new();
        for t in tracks.iter_mut() {
            for e in t.iter_mut() {
                if let TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::Controller { controller, value },
                } = e.kind
                {
                    let (ch, cc) = (channel.as_int(), controller.as_int());
                    let acoustic = pianist
                        || ch == gm::DRUM_CHANNEL
                        || crate::effects::is_acoustic(program[ch as usize].unwrap_or(0));
                    if (92..=95).contains(&cc) && value > 0 && acoustic {
                        cleared.insert(match cc {
                            92 => "tremolo",
                            93 => "chorus",
                            94 => "detune",
                            _ => "phaser",
                        });
                        e.kind = TrackEventKind::Midi {
                            channel,
                            message: MidiMessage::Controller {
                                controller,
                                value: u7::new(0),
                            },
                        };
                    }
                }
            }
        }
        if !cleared.is_empty() {
            summary.push(format!(
                "Effects: {} switched off (acoustic instruments don't have them)",
                cleared.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }

    // --- Room: reverb, and (live) seating across the stereo field ---
    let pitched_used: Vec<u8> = used
        .iter()
        .copied()
        .filter(|&c| c != gm::DRUM_CHANNEL)
        .collect();
    // Stage: every part in its standard seat, whatever the file sets (pan, and reverb by depth).
    let mut staged: Vec<crate::stage::Seat> = Vec::new();
    if !pianist && rules.on("stage") && used.len() >= 2 {
        let parts: Vec<(u8, u8, f64)> = used
            .iter()
            .map(|&c| {
                let keys: Vec<f64> = notes
                    .iter()
                    .filter(|n| n.ch == c)
                    .map(|n| n.key as f64)
                    .collect();
                let avg = keys.iter().sum::<f64>() / keys.len().max(1) as f64;
                (c, program[c as usize].unwrap_or(0), avg)
            })
            .collect();
        staged = crate::stage::seats(&parts);
        for s in &staged {
            controls.push((s.channel, 0, 10, s.pan));
            controls.push((s.channel, 0, 91, s.reverb));
        }
        // The file's own pan and reverb on these channels give way.
        let on_stage = |c: u8| staged.iter().any(|s| s.channel == c);
        for t in tracks.iter_mut() {
            t.retain(|e| {
                !matches!(e.kind, TrackEventKind::Midi { channel, message: MidiMessage::Controller { controller, .. } }
                    if matches!(controller.as_int(), 10 | 91) && on_stage(channel.as_int()))
            });
        }
    }
    // (channel, level) for each channel given reverb.
    let mut reverb: Vec<(u8, u8)> = Vec::new();
    for &c in &used {
        if staged.iter().any(|s| s.channel == c) {
            continue;
        }
        if rules.on("reverb") && !has_cc[c as usize][91] {
            let level = if pianist {
                45
            } else if c == gm::DRUM_CHANNEL {
                // A band's drums close and tight; an orchestra's percussion at the back.
                if orchestral && rules.on("percussion-back") {
                    80
                } else {
                    40
                }
            } else {
                64
            };
            controls.push((c, 0, 91, level));
            reverb.push((c, level));
        }
    }
    // (channel, pan) for each part seated.
    let mut seats: Vec<(u8, u8)> = Vec::new();
    if !pianist && rules.on("seating") && pitched_used.len() >= 2 {
        for &c in &pitched_used {
            if has_cc[c as usize][10] {
                continue;
            }
            let keys: Vec<f64> = pitched
                .iter()
                .filter(|&&i| notes[i].ch == c)
                .map(|&i| notes[i].key as f64)
                .collect();
            let avg = keys.iter().sum::<f64>() / keys.len().max(1) as f64;
            // Like an orchestra seen from the hall: high parts on the left, low on the right.
            let pan = (64.0 - (avg - 66.0) * 1.2 * amt("seating")).clamp(28.0, 100.0) as u8;
            controls.push((c, 0, 10, pan));
            seats.push((c, pan));
        }
    }
    let mut room = Vec::new();
    if !reverb.is_empty() {
        // "reverb 64 on channels 1–3; 40 on channel 10": one entry per level used.
        let mut levels: Vec<u8> = reverb.iter().map(|r| r.1).collect();
        levels.sort_unstable_by(|a, b| b.cmp(a));
        levels.dedup();
        let parts: Vec<String> = levels
            .iter()
            .map(|&l| {
                let chans: Vec<u8> = reverb.iter().filter(|r| r.1 == l).map(|r| r.0).collect();
                format!(
                    "{l} on channel{} {}",
                    if chans.len() == 1 { "" } else { "s" },
                    crate::channels::channel_ranges(&chans)
                )
            })
            .collect();
        room.push(format!("hall reverb (reverb {})", parts.join("; ")));
    }
    if !seats.is_empty() {
        // Left to right, as a listener would see them.
        seats.sort_by_key(|&(c, p)| (p, c));
        let parts: Vec<String> = seats
            .iter()
            .map(|&(c, p)| {
                format!(
                    "{} (channel {}) {}",
                    gm::name(program[c as usize].unwrap_or(0)),
                    c + 1,
                    pan_label(p)
                )
            })
            .collect();
        room.push(format!(
            "parts seated across the stereo field (left to right: {})",
            parts.join("; ")
        ));
    }
    if !staged.is_empty() {
        let mut order = staged.clone();
        order.sort_by(|a, b| b.degrees.total_cmp(&a.degrees));
        let parts: Vec<String> = order
            .iter()
            .map(|s| {
                let name = if s.channel == gm::DRUM_CHANNEL {
                    "Drums"
                } else {
                    gm::name(program[s.channel as usize].unwrap_or(0))
                };
                format!(
                    "{name} (channel {}) {}, reverb {}",
                    s.channel + 1,
                    pan_label(s.pan),
                    s.reverb
                )
            })
            .collect();
        room.push(format!(
            "parts on the standard stage (left to right: {})",
            parts.join("; ")
        ));
    }
    if !room.is_empty() {
        summary.push(format!("Room: {}", room.join(", ")));
    }
    if !unbent.is_empty() {
        summary.push(format!(
            "Pitch bend and vibrato removed from channel{} {} (keys can't bend a note)",
            if unbent.len() == 1 { "" } else { "s" },
            crate::channels::channel_ranges(&unbent)
        ));
    }
    if options.style == Style::Live && pianist {
        summary.insert(
            0,
            "Players: one pianist (the piece is for piano alone)".to_string(),
        );
    }
    if !pianist {
        let mut fams: Vec<&str> = notes.iter().map(|n| nfam(n).label()).collect();
        fams.sort_unstable();
        fams.dedup();
        summary.insert(0, format!("Players: {}", fams.join(", ")));
    }

    // --- Write the file ---
    for (i, n) in notes.iter().enumerate() {
        let channel = u4::new(n.ch);
        let key = u7::new(n.key);
        let v = (vel[i].round() as u8).clamp(1, 127);
        tracks[n.track].push(Ev {
            tick: new_start[i],
            order: ORDER_ON,
            kind: TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOn {
                    key,
                    vel: u7::new(v),
                },
            },
        });
        tracks[n.track].push(Ev {
            tick: new_end[i],
            order: ORDER_OFF,
            kind: TrackEventKind::Midi {
                channel,
                message: MidiMessage::NoteOff {
                    key,
                    vel: u7::new(64),
                },
            },
        });
    }
    for &(c, tick, controller, value) in &controls {
        let ti = note_track[c as usize].unwrap_or(0);
        tracks[ti].push(Ev {
            tick,
            order: ORDER_CONTROL,
            kind: TrackEventKind::Midi {
                channel: u4::new(c),
                message: MidiMessage::Controller {
                    controller: u7::new(controller),
                    value: u7::new(value.min(127)),
                },
            },
        });
    }
    for &(tick, us) in &tempo {
        tracks[0].push(Ev {
            tick,
            order: ORDER_META,
            kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(us.min(0xFF_FFFF)))),
        });
    }
    let mut out_tracks = Vec::with_capacity(tracks.len());
    for mut t in tracks {
        t.sort_by_key(|e| (e.tick, e.order));
        let mut last = 0u64;
        let mut events: Vec<TrackEvent> = Vec::with_capacity(t.len() + 1);
        for e in t {
            events.push(TrackEvent {
                delta: u28::new((e.tick - last).min(0x0FFF_FFFF) as u32),
                kind: e.kind,
            });
            last = e.tick;
        }
        events.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        out_tracks.push(events);
    }
    let out = Smf {
        header: Header {
            format: smf.header.format,
            timing: Timing::Metrical(u15::new(ppq as u16)),
        },
        tracks: out_tracks,
    };
    let mut bytes_out = Vec::new();
    out.write_std(&mut bytes_out)
        .map_err(|e| anyhow!("writing MIDI: {e}"))?;
    Ok(Performance {
        smf: bytes_out,
        summary,
        played_as: if pianist {
            Style::Pianist
        } else {
            options.style
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smf_writer::{EventKind, Track, sort_track, write};

    /// Notes as (start tick, end tick, channel, key, velocity); controller events as
    /// (tick, channel, controller, value); tempo events.
    struct Parsed {
        ppq: u64,
        notes: Vec<(u64, u64, u8, u8, u8)>,
        controls: Vec<(u64, u8, u8, u8)>,
        tempos: Vec<(u64, u32)>,
    }

    impl Parsed {
        fn cc(&self, ch: u8, cc: u8) -> Vec<(u64, u8)> {
            self.controls
                .iter()
                .filter(|c| c.1 == ch && c.2 == cc)
                .map(|c| (c.0, c.3))
                .collect()
        }
    }

    fn parse(bytes: &[u8]) -> Parsed {
        let smf = Smf::parse(bytes).unwrap();
        let Timing::Metrical(p) = smf.header.timing else {
            panic!()
        };
        let mut notes = Vec::new();
        let mut controls = Vec::new();
        let mut tempos = Vec::new();
        for t in &smf.tracks {
            let mut tick = 0;
            let mut open: HashMap<(u8, u8), (u64, u8)> = HashMap::new();
            for e in t {
                tick += e.delta.as_int() as u64;
                match e.kind {
                    TrackEventKind::Midi { channel, message } => match message {
                        MidiMessage::NoteOn { key, vel } if vel > 0 => {
                            assert!(
                                open.insert((channel.as_int(), key.as_int()), (tick, vel.as_int()))
                                    .is_none(),
                                "overlapping same key"
                            );
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            let (s, v) = open
                                .remove(&(channel.as_int(), key.as_int()))
                                .expect("note-off without note-on");
                            notes.push((s, tick, channel.as_int(), key.as_int(), v));
                        }
                        MidiMessage::Controller { controller, value } => controls.push((
                            tick,
                            channel.as_int(),
                            controller.as_int(),
                            value.as_int(),
                        )),
                        _ => {}
                    },
                    TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                        tempos.push((tick, us.as_int()))
                    }
                    _ => {}
                }
            }
            assert!(open.is_empty(), "notes left hanging");
        }
        notes.sort();
        Parsed {
            ppq: p.as_int() as u64,
            notes,
            controls,
            tempos,
        }
    }

    /// Eight bars of 4/4 at 120 BPM, typed in at velocity 100: a piano melody (channel 1) over
    /// piano chords (channel 2), a violin line of whole notes (channel 3), a guitar strumming
    /// chords on beats and off-beats (channel 4) and a hi-hat (channel 10).
    fn typed_in() -> Vec<u8> {
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(120.0));
        t0.push(0, EventKind::time_signature(4, 4));
        let mut rh = Track::default();
        let mut lh = Track::default();
        let mut vn = Track::default();
        let mut gt = Track::default();
        let mut dr = Track::default();
        rh.push(0, EventKind::Channel(vec![0xC0, 0]));
        lh.push(0, EventKind::Channel(vec![0xC1, 0]));
        vn.push(0, EventKind::Channel(vec![0xC2, 40]));
        gt.push(0, EventKind::Channel(vec![0xC3, 24]));
        let melody = [72u8, 74, 76, 77, 79, 77, 76, 74];
        let roots = [48u8, 53, 55, 48];
        for bar in 0..8u64 {
            for beat in 0..4u64 {
                let t = (bar * 4 + beat) * 96;
                let key = melody[((bar * 4 + beat) % 8) as usize];
                rh.push(t, EventKind::Channel(vec![0x90, key, 100]));
                rh.push(t + 96, EventKind::Channel(vec![0x80, key, 0]));
                dr.push(t, EventKind::Channel(vec![0x99, 42, 100]));
                dr.push(t + 24, EventKind::Channel(vec![0x89, 42, 0]));
                for (off, len) in [(0u64, 48u64), (48, 48)] {
                    for k in [52u8, 55, 59, 64] {
                        gt.push(t + off, EventKind::Channel(vec![0x93, k, 100]));
                        gt.push(t + off + len, EventKind::Channel(vec![0x83, k, 0]));
                    }
                }
            }
            let r = roots[(bar % 4) as usize];
            for k in [r, r + 7, r + 12, r + 16] {
                lh.push(bar * 384, EventKind::Channel(vec![0x91, k, 100]));
                lh.push(bar * 384 + 384, EventKind::Channel(vec![0x81, k, 0]));
            }
            vn.push(
                bar * 384,
                EventKind::Channel(vec![0x92, 67 + (bar % 2) as u8, 100]),
            );
            vn.push(
                bar * 384 + 384,
                EventKind::Channel(vec![0x82, 67 + (bar % 2) as u8, 0]),
            );
        }
        let mut tracks = vec![t0, rh, lh, vn, gt, dr];
        for t in &mut tracks {
            sort_track(t, true);
        }
        write(&tracks, 96)
    }

    fn live() -> PerformOptions {
        PerformOptions {
            style: Style::Live,
            ..Default::default()
        }
    }

    #[test]
    fn analysis_tells_typed_in_from_played() {
        let e = analyze(&Smf::parse(&typed_in()).unwrap());
        assert!(e.flat_dynamics() && e.quantized() && e.pedal_events == 0);
        assert!(!e.voiced() && !e.accented() && !e.chords_spread() && !e.slows_at_end);
        assert!(e.describe().contains("typed in"), "{}", e.describe());
        let p = apply(&typed_in(), &PerformOptions::default()).unwrap();
        let e2 = analyze(&Smf::parse(&p.smf).unwrap());
        assert!(
            !e2.flat_dynamics() && !e2.quantized() && e2.pedalled() && e2.slows_at_end,
            "{e2:?}"
        );
        assert!(e2.voiced() && e2.accented() && e2.chords_spread(), "{e2:?}");
    }

    #[test]
    fn pianist_performance() {
        let before = parse(&typed_in());
        let p = apply(&typed_in(), &PerformOptions::default()).unwrap();
        let after = parse(&p.smf);
        assert_eq!(after.notes.len(), before.notes.len(), "no notes lost");
        assert_eq!(after.ppq, 960);
        let scale = after.ppq / before.ppq;
        // Melody louder than the inner notes of the chord under it.
        let mut louder = 0;
        for bar in 0..8u64 {
            let t = bar * 384 * scale;
            let chord: Vec<_> = after
                .notes
                .iter()
                .filter(|n| n.2 == 1 && n.0 + 300 >= t && n.0 <= t + 400)
                .collect();
            let low = chord.iter().map(|n| n.3).min().unwrap();
            let m = after
                .notes
                .iter()
                .find(|n| n.2 == 0 && n.0 + 300 >= t)
                .unwrap();
            if chord.iter().filter(|n| n.3 != low).all(|n| n.4 < m.4) {
                louder += 1;
            }
        }
        assert!(louder >= 6, "melody louder in {louder}/8 bars");
        // The pianist plays every part on the piano: pedal on all pitched channels, not drums.
        let pedal_chans: BTreeSet<u8> = after
            .controls
            .iter()
            .filter(|c| c.2 == 64)
            .map(|c| c.1)
            .collect();
        assert_eq!(pedal_chans, BTreeSet::from([0, 1, 2, 3]));
        assert_eq!(
            after.cc(0, 64).last().unwrap().1,
            0,
            "pedal released at the end"
        );
        assert!(after.tempos.last().unwrap().1 > 600_000, "slows at the end");
        assert!(
            after.cc(2, 11).is_empty() && after.cc(2, 1).is_empty(),
            "no swells in pianist mode"
        );
        assert_eq!(
            apply(&typed_in(), &PerformOptions::default()).unwrap().smf,
            p.smf,
            "repeatable"
        );
        let take2 = apply(
            &typed_in(),
            &PerformOptions {
                seed: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_ne!(take2.smf, p.smf, "another take differs");
    }

    #[test]
    fn live_performance_uses_each_instruments_habits() {
        let before = parse(&typed_in());
        let p = apply(&typed_in(), &live()).unwrap();
        let after = parse(&p.smf);
        assert_eq!(after.notes.len(), before.notes.len());
        assert!(p.summary[0].starts_with("Players:"), "{:?}", p.summary);
        // Pedal only on the piano channels.
        let pedal_chans: BTreeSet<u8> = after
            .controls
            .iter()
            .filter(|c| c.2 == 64)
            .map(|c| c.1)
            .collect();
        assert_eq!(pedal_chans, BTreeSet::from([0, 1]));
        // The violin's long notes swell and gain vibrato.
        assert!(after.cc(2, 11).len() > 20, "expression swells");
        assert!(after.cc(2, 1).iter().any(|c| c.1 > 20), "vibrato");
        // Guitar chords are strummed: down on the beat (low to high), up off the beat.
        let chord_at = |t: u64| -> Vec<(u64, u8)> {
            let mut v: Vec<(u64, u8)> = after
                .notes
                .iter()
                .filter(|n| n.2 == 3 && n.0 + 200 >= t && n.0 < t + 200)
                .map(|n| (n.0, n.3))
                .collect();
            v.sort();
            v
        };
        let down = chord_at(4 * 96 * 10);
        assert_eq!(
            down.iter().map(|n| n.1).collect::<Vec<_>>(),
            [52, 55, 59, 64],
            "downstroke {down:?}"
        );
        let up = chord_at(4 * 96 * 10 + 480);
        assert_eq!(
            up.iter().map(|n| n.1).collect::<Vec<_>>(),
            [64, 59, 55, 52],
            "upstroke {up:?}"
        );
        // Seating and hall: parts panned by register, reverb added.
        let pan = |c: u8| after.cc(c, 10)[0].1;
        assert!(pan(0) < pan(1), "melody (high) left of the bass chords");
        assert!(!after.cc(9, 91).is_empty());
        assert!(after.cc(9, 10).is_empty(), "drums stay centred");
    }

    #[test]
    fn keeps_a_performers_own_pedal_timing_and_ending() {
        // Loose timing, varied loudness, a pedal press every bar and a slow-down at the end.
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(100.0));
        t.push(96 * 30, EventKind::tempo_bpm(80.0));
        for i in 0..32u64 {
            let start = i * 96 + (i * 7 % 13);
            let key = 60 + (i % 12) as u8;
            t.push(
                start,
                EventKind::Channel(vec![0x90, key, 50 + (i * 17 % 40) as u8]),
            );
            t.push(start + 80, EventKind::Channel(vec![0x80, key, 0]));
            if i % 4 == 0 {
                t.push(i * 96 + 10, EventKind::Channel(vec![0xB0, 64, 127]));
                t.push(i * 96 + 380, EventKind::Channel(vec![0xB0, 64, 0]));
            }
        }
        sort_track(&mut t, true);
        let bytes = write(&[t], 96);
        let before = parse(&bytes);
        let p = apply(&bytes, &PerformOptions::default()).unwrap();
        let after = parse(&p.smf);
        let starts_before: Vec<u64> = before.notes.iter().map(|n| n.0 * 10).collect();
        let starts_after: Vec<u64> = after.notes.iter().map(|n| n.0).collect();
        assert_eq!(
            starts_before, starts_after,
            "no random timing added to a real performance"
        );
        assert_eq!(
            after.cc(0, 64).len(),
            before.cc(0, 64).len(),
            "own pedalling kept"
        );
        assert!(
            p.summary
                .iter()
                .any(|s| s.contains("kept the file's own slow-down")),
            "{:?}",
            p.summary
        );
    }

    /// (Pianist updated deliberately when skyline and weight became its defaults, and when
    /// rolled chords became judged per part, 2026-12-07.)
    /// The default performances are frozen: changing what --pianist or --live do by default
    /// must be a deliberate decision (update these fingerprints only then).
    #[test]
    fn defaults_are_frozen() {
        let fp = |style| {
            fnv(&apply(
                &typed_in(),
                &PerformOptions {
                    style,
                    ..Default::default()
                },
            )
            .unwrap()
            .smf)
        };
        eprintln!(
            "FP pianist {:016x} live {:016x}",
            fp(Style::Pianist),
            fp(Style::Live)
        );
        assert_eq!(format!("{:016x}", fp(Style::Pianist)), "ab6cc513049c4a7e");
        assert_eq!(format!("{:016x}", fp(Style::Live)), "7b3eb46f0a36fad2");
    }

    /// Eight bars of a typed-in band: an overdriven guitar tune (channel 1), a quiet tinkle bell
    /// sparkling above it (channel 2, volume 40), an electric bass (channel 3) and drums.
    fn band() -> Vec<u8> {
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(120.0));
        for (ch, program, volume) in [(0u8, 29u8, 110u8), (1, 112, 40), (2, 33, 100)] {
            t.push(0, EventKind::Channel(vec![0xC0 | ch, program]));
            t.push(0, EventKind::Channel(vec![0xB0 | ch, 7, volume]));
            t.push(0, EventKind::Channel(vec![0xB0 | ch, 10, 64]));
        }
        let tune = [64u8, 67, 69, 71, 72, 71, 69, 67];
        for bar in 0..8u64 {
            for beat in 0..4u64 {
                let at = (bar * 4 + beat) * 96;
                let key = tune[((bar * 4 + beat) % 8) as usize];
                for (ch, key, len) in [
                    (0u8, key, 90u64),
                    (1, 96 - (beat % 2) as u8 * 3, 40),
                    (2, 40, 90),
                ] {
                    t.push(at, EventKind::Channel(vec![0x90 | ch, key, 100]));
                    t.push(at + len, EventKind::Channel(vec![0x80 | ch, key, 0]));
                }
                for key in [36u8, 42] {
                    t.push(at, EventKind::Channel(vec![0x99, key, 100]));
                    t.push(at + 20, EventKind::Channel(vec![0x89, key, 0]));
                }
            }
        }
        sort_track(&mut t, true);
        write(&[t], 96)
    }

    fn live_with(rules: &str) -> PerformOptions {
        PerformOptions {
            style: Style::Live,
            rules: Rules::parse(rules).unwrap(),
            ..Default::default()
        }
    }

    fn mean_velocity(p: &Parsed, ch: u8) -> f64 {
        let v: Vec<f64> = p
            .notes
            .iter()
            .filter(|n| n.2 == ch)
            .map(|n| n.4 as f64)
            .collect();
        v.iter().sum::<f64>() / v.len() as f64
    }

    #[test]
    fn lead_mix_brings_out_the_tune_not_the_quiet_sparkle_above_it() {
        let plain = parse(&apply(&band(), &live_with("")).unwrap().smf);
        let mixed = parse(&apply(&band(), &live_with("+lead-mix")).unwrap().smf);
        // The bell is highest, so lead-part alone brings it forward over the guitar.
        assert!(mean_velocity(&mixed, 0) > mean_velocity(&plain, 0) + 4.0);
        assert!(mean_velocity(&mixed, 1) < mean_velocity(&plain, 1) - 4.0);
    }

    #[test]
    fn drive_keeps_a_band_s_rhythm_section_near_the_file_s_loudness() {
        let plain = parse(&apply(&band(), &live_with("")).unwrap().smf);
        let driven = parse(&apply(&band(), &live_with("+drive")).unwrap().smf);
        for ch in [0u8, 2, 9] {
            assert!(
                mean_velocity(&driven, ch) > mean_velocity(&plain, ch) + 8.0,
                "channel {} {} vs {}",
                ch + 1,
                mean_velocity(&driven, ch),
                mean_velocity(&plain, ch)
            );
        }
        // The bell isn't the rhythm section.
        assert!((mean_velocity(&driven, 1) - mean_velocity(&plain, 1)).abs() < 1.0);
        // Not a band: nothing changes.
        assert_eq!(
            apply(&typed_in(), &live_with("+drive")).unwrap().smf,
            apply(&typed_in(), &live_with("")).unwrap().smf
        );
    }

    #[test]
    fn stage_seats_every_part_in_its_standard_place_over_the_file_s() {
        let p = apply(&band(), &live_with("+stage")).unwrap();
        let after = parse(&p.smf);
        // The file centred everything; on the stage the guitars and bass sit right, the bell
        // with the percussion left of the drums, the drums in the middle.
        let pan = |ch: u8| {
            let v = after.cc(ch, 10);
            assert_eq!(v.len(), 1, "only the stage's pan on channel {}", ch + 1);
            v[0].1
        };
        assert!(pan(0) > 80 && pan(2) > 80, "guitar and bass right");
        assert!(pan(1) < 64, "the bell left of the drums");
        assert_eq!(pan(9), 64, "the drums in the middle");
        let reverb = |ch: u8| after.cc(ch, 91)[0].1;
        assert!(reverb(0) < reverb(9), "the drums further back");
        assert!(
            p.summary.iter().any(|l| l.contains("standard stage")),
            "{:?}",
            p.summary
        );
        // Off by default, as research rules are; seating then leaves the file's pan.
        let plain = parse(&apply(&band(), &live()).unwrap().smf);
        assert!(plain.cc(0, 10).iter().all(|c| c.1 == 64));
    }

    #[test]
    fn keys_don_t_bend_but_guitars_do() {
        // A piano (channel 1) and a guitar (channel 2), each scooping with the pitch wheel.
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(120.0));
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0xC1, 25]));
        for bar in 0..4u64 {
            for ch in 0..2u8 {
                let at = bar * 384;
                t.push(at, EventKind::Channel(vec![0x90 | ch, 60, 100]));
                t.push(at + 20, EventKind::Channel(vec![0xE0 | ch, 0, 0x30]));
                t.push(at + 60, EventKind::Channel(vec![0xE0 | ch, 0, 0x40]));
                t.push(at + 80, EventKind::Channel(vec![0xB0 | ch, 1, 100]));
                t.push(at + 300, EventKind::Channel(vec![0x80 | ch, 60, 0]));
            }
        }
        sort_track(&mut t, true);
        let file = write(&[t], 96);
        // Pitch bends and modulation (vibrato) messages.
        let bends = |bytes: &[u8], ch: u8| {
            let smf = Smf::parse(bytes).unwrap();
            smf.tracks
                .iter()
                .flatten()
                .filter(|e| match e.kind {
                    TrackEventKind::Midi { channel, message } if channel.as_int() == ch => {
                        matches!(message, MidiMessage::PitchBend { .. })
                            || matches!(message, MidiMessage::Controller { controller, .. } if controller.as_int() == 1)
                    }
                    _ => false,
                })
                .count()
        };
        let live = apply(&file, &live_with("")).unwrap();
        assert_eq!((bends(&live.smf, 0), bends(&live.smf, 1)), (0, 12));
        assert!(
            live.summary
                .iter()
                .any(|l| l.contains("Pitch bend and vibrato removed from channel 1")),
            "{:?}",
            live.summary
        );
        let pianist = apply(&file, &PerformOptions::default()).unwrap();
        assert_eq!((bends(&pianist.smf, 0), bends(&pianist.smf, 1)), (0, 0));
        let kept = apply(&file, &live_with("-no-bend")).unwrap();
        assert_eq!((bends(&kept.smf, 0), bends(&kept.smf, 1)), (12, 12));
    }

    #[test]
    fn rules_parse_and_switch() {
        let parsed = Rules::parse("+phrase-arch,-pedal,roll=1.5").unwrap();
        let r = parsed.resolve(Style::Pianist);
        assert!(
            r.on("phrase-arch") && !r.on("phrase-breath"),
            "phrase-arch replaces phrase-breath"
        );
        assert!(!r.on("pedal"));
        assert_eq!(r.amount("roll"), 1.5);
        assert_eq!(
            parsed.describe_changes(Style::Pianist).unwrap(),
            "+phrase-arch, -phrase-breath, -pedal, roll=1.5"
        );
        // Defaults differ by style: a pianist voices the hands and plays with weight.
        let pianist = Rules::default().resolve(Style::Pianist);
        let live = Rules::default().resolve(Style::Live);
        assert!(pianist.on("skyline") && pianist.on("weight"));
        assert!(!live.on("skyline") && !live.on("weight"));
        let toggled = Rules::parse("-skyline,+weight").unwrap();
        assert_eq!(
            toggled.describe_changes(Style::Pianist).unwrap(),
            "-skyline"
        );
        assert_eq!(toggled.describe_changes(Style::Live).unwrap(), "+weight");
        let research = Rules::parse("research").unwrap().resolve(Style::Live);
        for n in RESEARCH {
            assert!(research.on(n), "{n}");
        }
        assert!(!research.on("final-ritard") && !research.on("melody-lead"));
        // Both of a pair asked for: the replacing rule wins in either order, and says so.
        for spec in ["+phrase-arch,+phrase-breath", "+phrase-breath,+phrase-arch"] {
            let both = Rules::parse(spec).unwrap();
            let r = both.resolve(Style::Pianist);
            assert!(r.on("phrase-arch") && !r.on("phrase-breath"), "{spec}");
            assert_eq!(
                both.conflicts(Style::Pianist),
                [("phrase-arch", "phrase-breath")]
            );
        }
        assert!(
            parsed.conflicts(Style::Pianist).is_empty(),
            "nothing asked for twice"
        );
        assert!(Rules::parse("kazoo").is_err());
        assert!(Rules::parse("roll=9").is_err());
        assert_eq!(Rules::default().describe_changes(Style::Pianist), None);
        assert_eq!(Rules::default().describe_changes(Style::Live), None);
        // Switching rules off removes their effect.
        let plain = Rules::parse("-pedal,-reverb").unwrap();
        let p = parse(
            &apply(
                &typed_in(),
                &PerformOptions {
                    rules: plain,
                    ..Default::default()
                },
            )
            .unwrap()
            .smf,
        );
        assert!(p.controls.iter().all(|c| c.2 != 64 && c.2 != 91));
    }

    #[test]
    fn research_rules() {
        let with = |spec: &str, style| {
            parse(
                &apply(
                    &typed_in(),
                    &PerformOptions {
                        style,
                        rules: Rules::parse(spec).unwrap(),
                        ..Default::default()
                    },
                )
                .unwrap()
                .smf,
            )
        };
        // Runner ritard: tempo only ever slows through the ending, and ends slower.
        let r = with("runner-ritard", Style::Pianist);
        let end: Vec<u32> = r
            .tempos
            .iter()
            .filter(|t| t.0 >= 6 * 3840)
            .map(|t| t.1)
            .collect();
        assert!(
            end.windows(2).all(|w| w[1] >= w[0]) && *end.last().unwrap() > 650_000,
            "{end:?}"
        );
        // Phrase arch: tempo changes inside phrases.
        let a = with("phrase-arch", Style::Pianist);
        assert!(a.tempos.len() > 20, "{} tempo events", a.tempos.len());
        // Touch timing: in a chord, the loudest note sounds first.
        let t = with("touch-timing,-roll", Style::Pianist);
        let chord: Vec<_> = t
            .notes
            .iter()
            .filter(|n| n.0 >= 3840 * 2 - 400 && n.0 <= 3840 * 2 + 400 && n.2 <= 1)
            .collect();
        let loudest = chord.iter().max_by_key(|n| n.4).unwrap();
        assert_eq!(
            loudest.0,
            chord.iter().map(|n| n.0).min().unwrap(),
            "{chord:?}"
        );
        // Balance and duration contrast change loudness.
        let plain = with("", Style::Live);
        let bal = with("balance,duration-contrast", Style::Live);
        assert_ne!(
            plain.notes.iter().map(|n| n.4).collect::<Vec<_>>(),
            bal.notes.iter().map(|n| n.4).collect::<Vec<_>>()
        );
    }

    #[test]
    fn phrases_are_found_in_the_music() {
        let bar = 1920;
        let beat = 480;
        // Two 2-bar phrases separated by a rest, then a long phrase of quarter notes.
        let mut line = Vec::new();
        for i in 0..7 {
            line.push((i * beat, (i + 1) * beat));
        }
        line.push((7 * beat, 7 * beat + 300)); // phrase ends; rest follows
        for i in 9..16 {
            line.push((i * beat, (i + 1) * beat));
        }
        for i in 16..60 {
            line.push((i * beat, (i + 1) * beat));
        }
        let p = find_phrases(&line, bar, beat);
        assert_eq!(p[0], (0, 9 * beat));
        assert!(p.iter().all(|(a, b)| b - a <= 8 * bar), "{p:?}");
        assert_eq!(p.last().unwrap().1, 60 * beat);
    }

    /// A varied, made-up song: resolution, metre, tempo changes, instruments (including drums),
    /// chords, overlapping and repeated notes, rests, pedal and long or empty stretches all
    /// depend on `seed`.
    fn varied_song(seed: u64) -> Vec<u8> {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut pick = |n: u64| r.next() % n.max(1);
        let ppq = [24u64, 96, 120, 192, 384, 480, 960][pick(7) as usize];
        let (num, den) =
            [(4u8, 4u8), (3, 4), (6, 8), (2, 4), (5, 4), (7, 8), (12, 8)][pick(7) as usize];
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(40.0 + pick(160) as f64));
        t0.push(0, EventKind::time_signature(num, den));
        if pick(2) == 0 {
            t0.push(
                ppq * 8 * (1 + pick(6)),
                EventKind::tempo_bpm(40.0 + pick(160) as f64),
            );
        }
        let mut tracks = vec![t0];
        let parts = 1 + pick(6);
        for p in 0..parts {
            let ch = if pick(5) == 0 {
                9
            } else {
                (p as u8 * 3 + pick(3) as u8) % 16
            };
            let mut t = Track::default();
            if pick(4) != 0 {
                t.push(0, EventKind::Channel(vec![0xC0 | ch, pick(128) as u8]));
            }
            let flat = pick(2) == 0;
            let quantized = pick(3) != 0;
            let bars = 1 + pick(24);
            let mut tick = 0u64;
            let end = bars * ppq * 4 * num as u64 / den as u64;
            while tick < end {
                let step = [ppq / 4, ppq / 2, ppq, ppq * 2, ppq * 3 / 2][pick(5) as usize].max(1);
                let start = if quantized {
                    tick
                } else {
                    tick + pick(ppq / 8 + 1)
                };
                if pick(6) != 0 {
                    let chord = 1 + pick(5);
                    let base = 36 + pick(60) as u8;
                    for k in 0..chord {
                        let key = (base + [0u8, 4, 7, 12, 16, 19][k as usize % 6]).min(127);
                        let vel = if flat { 100 } else { 20 + pick(100) as u8 };
                        let len =
                            (step as f64 * [0.5, 0.9, 1.0, 1.5, 3.0][pick(5) as usize]) as u64;
                        t.push(start, EventKind::Channel(vec![0x90 | ch, key, vel]));
                        t.push(
                            start + len.max(1),
                            EventKind::Channel(vec![0x80 | ch, key, 0]),
                        );
                    }
                }
                if pick(12) == 0 {
                    t.push(
                        start,
                        EventKind::Channel(vec![0xB0 | ch, 64, if pick(2) == 0 { 127 } else { 0 }]),
                    );
                }
                tick += step;
            }
            sort_track(&mut t, true);
            tracks.push(t);
        }
        write(&tracks, ppq as u16)
    }

    /// Guards against rules that only work for particular songs: every style and rule set must
    /// handle many different files, keep every note, leave none hanging, and be repeatable.
    #[test]
    fn robust_on_many_varied_files() {
        let research = Rules::parse("research").unwrap();
        let none = Rules::parse(
            &RULES
                .iter()
                .map(|r| format!("-{}", r.name))
                .collect::<Vec<_>>()
                .join(","),
        )
        .unwrap();
        for seed in 0..80u64 {
            let song = varied_song(seed);
            // Input files may overlap notes on the same key; the output must not.
            let before = crate::song::Song::from_smf_bytes(&song, "x")
                .unwrap()
                .info
                .notes;
            for style in [Style::Pianist, Style::Live] {
                for rules in [Rules::default(), research.clone(), none.clone()] {
                    for strength in [0.6, 1.0, 1.5] {
                        let o = PerformOptions {
                            style,
                            strength,
                            seed: 1,
                            rules: rules.clone(),
                            ..Default::default()
                        };
                        let a = apply(&song, &o)
                            .unwrap_or_else(|e| panic!("seed {seed} {style:?}: {e}"));
                        if a.smf == song {
                            assert!(
                                a.summary[0].starts_with("Only drums"),
                                "seed {seed}: unchanged"
                            );
                            continue;
                        }
                        let p = parse(&a.smf); // panics on hanging or overlapping notes
                        assert_eq!(p.notes.len(), before, "seed {seed} {style:?}: notes lost");
                        assert!(
                            p.notes.iter().all(|n| n.4 >= 1 && n.1 > n.0),
                            "seed {seed}: bad note"
                        );
                        assert_eq!(
                            apply(&song, &o).unwrap().smf,
                            a.smf,
                            "seed {seed} {style:?}: not repeatable"
                        );
                    }
                }
            }
        }
    }

    /// A file of single-channel or two-channel notes: (channel, start, length, key, velocity),
    /// 480 PPQ, 4/4 at 120 BPM.
    fn notes_file(notes: &[(u8, u64, u64, u8, u8)]) -> Vec<u8> {
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(120.0));
        t0.push(0, EventKind::time_signature(4, 4));
        let mut t1 = Track::default();
        for &(ch, start, len, key, vel) in notes {
            t1.push(start, EventKind::Channel(vec![0x90 | ch, key, vel]));
            t1.push(start + len, EventKind::Channel(vec![0x80 | ch, key, 0]));
        }
        sort_track(&mut t1, true);
        write(&[t0, t1], 480)
    }

    fn perform(bytes: &[u8], rules: &str) -> Parsed {
        let o = PerformOptions {
            rules: Rules::parse(rules).unwrap(),
            ..Default::default()
        };
        parse(&apply(bytes, &o).unwrap().smf)
    }

    fn mean_vel(p: &Parsed, f: impl Fn(&(u64, u64, u8, u8, u8)) -> bool) -> f64 {
        let v: Vec<f64> = p
            .notes
            .iter()
            .filter(|n| f(n))
            .map(|n| n.4 as f64)
            .collect();
        v.iter().sum::<f64>() / v.len() as f64
    }

    #[test]
    fn skyline_keeps_accompaniment_under_the_melody_softer() {
        // The right hand holds a melody note for a bar while the left hand plays a broken
        // chord underneath, eight bars long.
        let mut n = Vec::new();
        for bar in 0..8u64 {
            let t = bar * 1920;
            n.push((0, t, 1900, 72 + (bar % 3) as u8, 100));
            for (k, key) in [48u8, 55, 60, 64, 60, 55, 48, 55].iter().enumerate() {
                n.push((1, t + 240 * k as u64 + 120, 200, *key, 100));
            }
        }
        let f = notes_file(&n);
        let lh = |n: &(u64, u64, u8, u8, u8)| n.2 == 1;
        let rh = |n: &(u64, u64, u8, u8, u8)| n.2 == 0;
        let off = perform(&f, "-skyline");
        let on = perform(&f, "");
        let gap_off = mean_vel(&off, rh) - mean_vel(&off, lh);
        let gap_on = mean_vel(&on, rh) - mean_vel(&on, lh);
        assert!(
            gap_on > gap_off + 3.0,
            "melody stands out more: {gap_off:.1} → {gap_on:.1}"
        );
    }

    #[test]
    fn weight_gives_headroom_broadens_and_delays_big_jumps() {
        // Loud chords alternating between low and high registers.
        let mut n = Vec::new();
        for i in 0..32u64 {
            let base = if i % 2 == 0 { 36u8 } else { 72 };
            for k in [0u8, 4, 7] {
                n.push((
                    0,
                    i * 480,
                    460,
                    base + k,
                    104 + ((i * 7 + k as u64) % 24) as u8,
                ));
            }
        }
        let f = notes_file(&n);
        let off = perform(&f, "-weight");
        let on = perform(&f, "");
        let maxed = |p: &Parsed| p.notes.iter().filter(|n| n.4 >= 126).count();
        assert!(
            maxed(&on) < maxed(&off) / 2,
            "headroom: {} → {}",
            maxed(&off),
            maxed(&on)
        );
        assert!(on.tempos.len() > off.tempos.len(), "loud beats broadened");
        // The chord after each jump starts later than without weight.
        let start = |p: &Parsed, i: u64| {
            p.notes
                .iter()
                .filter(|n| n.0 + 600 >= i * 960 && n.0 < i * 960 + 600)
                .map(|n| n.0)
                .min()
                .unwrap()
        };
        let later = (1..30)
            .filter(|&i| start(&on, i) > start(&off, i) + 10)
            .count();
        assert!(later > 20, "{later} of 29 chords delayed");
    }

    #[test]
    fn charges_emphasise_notes_and_chords_far_from_the_key() {
        // C major: a tonic bar, then an F-sharp major bar (remote), repeated; melody on top.
        let mut n = Vec::new();
        for bar in 0..8u64 {
            let t = bar * 1920;
            let (root, mel) = if bar % 2 == 0 {
                (48u8, [72u8, 76, 79, 76])
            } else {
                (54, [78, 82, 85, 82])
            };
            for k in [0u8, 4, 7] {
                n.push((1, t, 1900, root + k, 90));
            }
            for (j, m) in mel.iter().enumerate() {
                n.push((0, t + 480 * j as u64, 470, *m, 90));
            }
        }
        // Mostly C major so the key is clear.
        for bar in 8..16u64 {
            for k in [0u8, 4, 7] {
                n.push((1, bar * 1920, 1900, 48 + k, 90));
            }
        }
        let f = notes_file(&n);
        let remote = |n: &(u64, u64, u8, u8, u8)| n.0 < 8 * 3840 && (n.0 / 3840) % 2 == 1;
        let home = |n: &(u64, u64, u8, u8, u8)| n.0 < 8 * 3840 && (n.0 / 3840).is_multiple_of(2);
        let off = perform(&f, "");
        let on = perform(&f, "harmonic-charge");
        let lift = (mean_vel(&on, remote) - mean_vel(&off, remote))
            - (mean_vel(&on, home) - mean_vel(&off, home));
        assert!(lift > 2.0, "remote chords louder by {lift:.1}");
        assert!(on.tempos.len() > off.tempos.len(), "and broadened");
        let mc = perform(&f, "melodic-charge");
        let mel_off = perform(&f, "");
        // Within the tonic bars, E (charge 4 above C) is lifted more than C (charge 0).
        let e = |p: &Parsed| mean_vel(p, |n| n.2 == 0 && n.3 == 76 && n.0 < 8 * 3840);
        let c = |p: &Parsed| mean_vel(p, |n| n.2 == 0 && n.3 == 72 && n.0 < 8 * 3840);
        assert!((e(&mc) - e(&mel_off)) > (c(&mc) - c(&mel_off)) + 2.0);
    }

    #[test]
    fn live_plays_a_piano_solo_as_one_pianist() {
        // Two piano channels (the hands), nothing else: live mode uses the pianist.
        let mut n = Vec::new();
        for bar in 0..8u64 {
            n.push((0, bar * 1920, 1900, 72 + (bar % 3) as u8, 100));
            for k in 0..4u64 {
                n.push((
                    1,
                    bar * 1920 + k * 480,
                    460,
                    [48u8, 55, 60, 55][k as usize],
                    100,
                ));
            }
        }
        let f = notes_file(&n);
        let as_live = apply(
            &f,
            &PerformOptions {
                style: Style::Live,
                ..Default::default()
            },
        )
        .unwrap();
        let as_pianist = apply(&f, &PerformOptions::default()).unwrap();
        assert_eq!(as_live.smf, as_pianist.smf);
        assert!(
            as_live.summary[0].contains("one pianist"),
            "{:?}",
            as_live.summary
        );
        // Rules for the pianist apply to it; rules for live don't.
        let rules = Rules::parse("pianist:-pedal,live:-reverb").unwrap();
        let p = parse(
            &apply(
                &f,
                &PerformOptions {
                    style: Style::Live,
                    rules,
                    ..Default::default()
                },
            )
            .unwrap()
            .smf,
        );
        assert!(p.controls.iter().all(|c| c.2 != 64), "no pedal");
        assert!(p.controls.iter().any(|c| c.2 == 91), "reverb kept");
        // With another instrument in more than a fifth of the bars, it's an ensemble; in only
        // one bar of eight, still a piano piece.
        let with_violin = |bars: u64| {
            let mut band = n.clone();
            for bar in 0..bars {
                band.push((2, bar * 1920, 1900, 67, 100));
            }
            let t = crate::channels::ChannelMap::from_args(Some("1,2,3"), Some("keep,keep,violin"))
                .unwrap()
                .apply(&notes_file(&band))
                .unwrap();
            apply(
                &t,
                &PerformOptions {
                    style: Style::Live,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let ens = with_violin(2);
        assert!(
            ens.summary[0].starts_with("Players: bowed strings, piano"),
            "{:?}",
            ens.summary
        );
        assert_eq!(with_violin(1).played_as, Style::Pianist);
    }

    #[test]
    fn scoped_rules() {
        let r = Rules::parse("pianist:research,live:+weight,roll=1.5").unwrap();
        let p = r.resolve(Style::Pianist);
        let l = r.resolve(Style::Live);
        assert!(p.on("phrase-arch") && !p.on("phrase-breath") && p.amount("roll") == 1.5);
        assert!(
            !l.on("phrase-arch")
                && l.on("phrase-breath")
                && l.on("weight")
                && l.amount("roll") == 1.5
        );
        assert_eq!(
            r.describe_changes(Style::Live).unwrap(),
            "+weight, roll=1.5"
        );
        assert!(Rules::parse("organ:+weight").is_err());
    }

    #[test]
    fn a_part_that_changes_instrument_plays_each_passage_as_its_instrument() {
        // Strings on channel 1 for six bars, then piano for two; a trumpet throughout. Mostly
        // an ensemble: live players, the piano bars pedalled, the string bars swelling.
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(120.0));
        t.push(0, EventKind::Channel(vec![0xC0, 48])); // strings
        t.push(0, EventKind::Channel(vec![0xC1, 56])); // trumpet
        t.push(6 * 1920, EventKind::Channel(vec![0xC0, 0])); // piano
        for bar in 0..8u64 {
            let b = bar * 1920;
            for (ch, key) in [(0u8, 55u8), (1, 67)] {
                t.push(b, EventKind::Channel(vec![0x90 | ch, key, 90]));
                t.push(b + 1800, EventKind::Channel(vec![0x80 | ch, key, 0]));
            }
        }
        sort_track(&mut t, true);
        let out = apply(&write(&[t], 480), &live()).unwrap();
        assert_eq!(out.played_as, Style::Live);
        let p = parse(&out.smf);
        let piano_from = 6 * 4 * p.ppq;
        let pedal = p.cc(0, 64);
        assert!(
            pedal.iter().any(|&(_, v)| v == 127),
            "the piano bars are pedalled"
        );
        assert!(
            pedal.iter().all(|&(at, v)| v == 0 || at >= piano_from),
            "no pedal under the strings: {pedal:?}"
        );
        assert!(p.cc(1, 64).is_empty(), "the trumpet is never pedalled");
        let swells = p.cc(0, 11);
        assert!(
            swells.iter().any(|&(at, v)| at < piano_from && v != 100),
            "strings swell"
        );
        assert!(
            swells.iter().all(|&(at, v)| at < piano_from || v == 100),
            "the piano doesn't swell: {swells:?}"
        );
        assert!(out.summary[0].contains("piano") && out.summary[0].contains("bowed strings"));
    }

    #[test]
    fn a_short_piano_passage_doesnt_make_an_ensemble_a_piano_piece() {
        // Every part on the piano for the last fifth of the piece; otherwise strings.
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(120.0));
        for ch in 0..2u8 {
            t.push(0, EventKind::Channel(vec![0xC0 | ch, 48]));
            t.push(8 * 1920, EventKind::Channel(vec![0xC0 | ch, 0]));
        }
        for bar in 0..10u64 {
            let b = bar * 1920;
            for (ch, key) in [(0u8, 55u8), (1, 67)] {
                t.push(b, EventKind::Channel(vec![0x90 | ch, key, 90]));
                t.push(b + 1800, EventKind::Channel(vec![0x80 | ch, key, 0]));
            }
        }
        sort_track(&mut t, true);
        let out = apply(&write(&[t], 480), &live()).unwrap();
        assert_eq!(out.played_as, Style::Live);
    }

    #[test]
    fn instruments_chosen_after_a_reset_to_the_piano_are_played_as_those_instruments() {
        // Every channel reset to the piano first, then strings and a trumpet chosen before
        // the first note, as many sequencer exports do: an ensemble, not a piano piece.
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(120.0));
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0xC1, 0]));
        t.push(200, EventKind::Channel(vec![0xC0, 48])); // strings
        t.push(200, EventKind::Channel(vec![0xC1, 56])); // trumpet
        for bar in 1..9u64 {
            let b = bar * 1920;
            for (ch, key) in [(0u8, 55u8), (0, 59), (0, 62), (1, 67)] {
                t.push(b, EventKind::Channel(vec![0x90 | ch, key, 90]));
                t.push(b + 1800, EventKind::Channel(vec![0x80 | ch, key, 0]));
            }
        }
        sort_track(&mut t, true);
        let out = apply(&write(&[t], 480), &live()).unwrap();
        assert_eq!(out.played_as, Style::Live);
        let p = parse(&out.smf);
        assert!(
            p.cc(0, 64).is_empty() && p.cc(1, 64).is_empty(),
            "no piano pedal"
        );
        assert!(!p.cc(0, 11).is_empty(), "the strings swell");
    }

    #[test]
    fn percussion_sits_at_the_back_of_an_orchestra() {
        // Strings over a drum part (snare, crash, bass drum), then the same with an electric
        // guitar added: a band, whose drums stay up front.
        let song = |band: bool, shaped: bool| -> Vec<u8> {
            let mut t = Track::default();
            t.push(0, EventKind::tempo_bpm(120.0));
            if shaped {
                // The file builds the drums' volume itself, a crescendo.
                for (i, v) in [40u8, 60, 80, 100].iter().enumerate() {
                    t.push(i as u64 * 3840, EventKind::Channel(vec![0xB9, 7, *v]));
                }
            }
            t.push(0, EventKind::Channel(vec![0xC0, 48])); // strings
            if band {
                t.push(0, EventKind::Channel(vec![0xC1, 29])); // overdriven guitar
            }
            for bar in 0..8u64 {
                let b = bar * 1920;
                t.push(b, EventKind::Channel(vec![0x90, 60, 90]));
                t.push(b + 1900, EventKind::Channel(vec![0x80, 60, 0]));
                if band {
                    t.push(b, EventKind::Channel(vec![0x91, 52, 90]));
                    t.push(b + 900, EventKind::Channel(vec![0x81, 52, 0]));
                }
                for (at, key) in [(0, 36u8), (0, 49), (480, 38), (960, 36), (1440, 38)] {
                    t.push(b + at, EventKind::Channel(vec![0x99, key, 100]));
                    t.push(b + at + 100, EventKind::Channel(vec![0x89, key, 0]));
                }
            }
            sort_track(&mut t, true);
            write(&[t], 480)
        };
        let mean = |p: &Parsed, key: u8| {
            let v: Vec<f64> = p
                .notes
                .iter()
                .filter(|n| n.2 == 9 && n.3 == key)
                .map(|n| n.4 as f64)
                .collect();
            v.iter().sum::<f64>() / v.len() as f64
        };
        let orchestra = apply(&song(false, false), &live()).unwrap();
        let band = apply(&song(true, false), &live()).unwrap();
        let balanced = apply(&song(false, true), &live()).unwrap();
        assert!(
            !balanced
                .summary
                .iter()
                .any(|l| l.contains("percussion at the back")),
            "a file that shapes its drums' volume keeps its own balance"
        );
        assert!((mean(&parse(&balanced.smf), 38) - mean(&parse(&band.smf), 38)).abs() < 3.0);
        let (o, b) = (parse(&orchestra.smf), parse(&band.smf));
        assert!(
            mean(&o, 38) < mean(&b, 38) * 0.8,
            "snare softer in the orchestra"
        );
        assert!(
            (mean(&o, 49) - mean(&b, 49)).abs() < 3.0,
            "cymbals as written"
        );
        assert!(
            (mean(&o, 36) - mean(&b, 36)).abs() < 3.0,
            "bass drum as written"
        );
        assert!(o.cc(9, 91).iter().any(|c| c.1 == 80), "drums farther back");
        assert!(
            b.cc(9, 91).iter().any(|c| c.1 == 40),
            "a band's drums close"
        );
        assert!(
            orchestra
                .summary
                .iter()
                .any(|l| l.contains("percussion at the back"))
        );
        assert!(
            !band
                .summary
                .iter()
                .any(|l| l.contains("percussion at the back"))
        );
    }

    #[test]
    fn soft_floor_keeps_notes_above_pianissimo() {
        // A melody over a soft, low accompaniment (written at 50, one bar at 20): every rule
        // that lowers accompaniment together would take it far below pianissimo.
        let mut n = Vec::new();
        for bar in 0..8u64 {
            for k in 0..4u64 {
                n.push((0, bar * 1920 + k * 480, 470, 72 + (k as u8) * 2, 80));
            }
            for k in 0..8u64 {
                let vel = if bar == 3 { 20 } else { 50 };
                n.push((
                    1,
                    bar * 1920 + k * 240,
                    230,
                    [28u8, 35, 40, 35][(k % 4) as usize],
                    vel,
                ));
            }
        }
        let f = notes_file(&n);
        let lowering = "research,hand-balance,ostinato,bass-weight";
        let low = |p: &Parsed, bar3: bool| {
            p.notes
                .iter()
                .filter(|x| x.2 == 1 && ((x.0 / 3840 == 3) == bar3))
                .map(|x| x.4)
                .min()
                .unwrap()
        };
        let without = perform(&f, &format!("{lowering},-soft-floor"));
        assert!(
            low(&without, false) < 33,
            "the rules alone go below pianissimo"
        );
        let with = perform(&f, lowering);
        assert!(low(&with, false) >= 33, "softest {}", low(&with, false));
        // Notes the file writes softer keep their own loudness as the floor.
        assert!(low(&with, true) >= 20 && low(&with, true) < 33);
    }

    #[test]
    fn hand_balance_ostinato_and_bass_weight() {
        // Right hand: a melody in quarter notes. Left hand: a low eighth-note ostinato (C2 G2 C3
        // G2), the same every bar. Both hands typed in at the same loudness.
        let mut n = Vec::new();
        let tune = [72u8, 74, 76, 79, 77, 76, 74, 72];
        for bar in 0..8u64 {
            for k in 0..4u64 {
                n.push((
                    0,
                    bar * 1920 + k * 480,
                    470,
                    tune[((bar * 4 + k) % 8) as usize],
                    100,
                ));
            }
            for k in 0..8u64 {
                n.push((
                    1,
                    bar * 1920 + k * 240,
                    230,
                    [36u8, 43, 48, 43][(k % 4) as usize],
                    100,
                ));
            }
        }
        let f = notes_file(&n);
        let hands = |p: &Parsed| (mean_vel(p, |x| x.2 == 0), mean_vel(p, |x| x.2 == 1));
        let (r0, l0) = hands(&perform(&f, ""));
        let all = perform(&f, "hand-balance,ostinato,bass-weight");
        let (r1, l1) = hands(&all);
        assert!(
            (r1 - l1) > (r0 - l0) + 12.0,
            "hands further apart: {:.1} → {:.1}",
            r0 - l0,
            r1 - l1
        );
        // Ostinato: the first note of each bar carries a little weight over the rest.
        let os = perform(&f, "ostinato");
        let first = mean_vel(&os, |x| x.2 == 1 && x.0 % 3840 < 200);
        let rest = mean_vel(&os, |x| x.2 == 1 && x.0 % 3840 >= 200);
        assert!(first > rest + 2.0, "first {first:.1} vs rest {rest:.1}");
        // Bass weight: the lowest notes are lightened most.
        let off = perform(&f, "");
        let bw = perform(&f, "bass-weight");
        let drop = |key: u8| mean_vel(&off, |x| x.3 == key) - mean_vel(&bw, |x| x.3 == key);
        assert!(
            drop(36) > drop(43) + 2.0 && drop(48) < 0.5,
            "C2 {:.1}, G2 {:.1}, C3 {:.1}",
            drop(36),
            drop(43),
            drop(48)
        );
    }

    #[test]
    fn dry_removes_chorus_from_acoustic_instruments() {
        // A piano with chorus and phaser, and an electric piano (program 5) with chorus.
        let mut t0 = Track::default();
        t0.push(0, EventKind::tempo_bpm(120.0));
        let mut t1 = Track::default();
        t1.push(0, EventKind::Channel(vec![0xC0, 0]));
        t1.push(0, EventKind::Channel(vec![0xB0, 93, 64]));
        t1.push(0, EventKind::Channel(vec![0xB0, 95, 127]));
        t1.push(0, EventKind::Channel(vec![0xC1, 4]));
        t1.push(0, EventKind::Channel(vec![0xB1, 93, 70]));
        t1.push(0, EventKind::Channel(vec![0xC2, 40]));
        for (i, ch) in [0u8, 1, 2].iter().enumerate() {
            for k in 0..8u64 {
                t1.push(
                    k * 480 + i as u64 * 10,
                    EventKind::Channel(vec![0x90 | ch, 60 + k as u8, 90]),
                );
                t1.push(
                    k * 480 + 400,
                    EventKind::Channel(vec![0x80 | ch, 60 + k as u8, 0]),
                );
            }
        }
        sort_track(&mut t1, false);
        let f = write(&[t0, t1], 480);
        let cc = |p: &Parsed, ch: u8, c: u8| p.cc(ch, c).last().map(|x| x.1);
        let live = parse(
            &apply(
                &f,
                &PerformOptions {
                    style: Style::Live,
                    ..Default::default()
                },
            )
            .unwrap()
            .smf,
        );
        assert_eq!(cc(&live, 0, 93), Some(0), "piano chorus off");
        assert_eq!(cc(&live, 0, 95), Some(0), "piano phaser off");
        assert_eq!(
            cc(&live, 1, 93),
            Some(70),
            "electric piano keeps its chorus"
        );
        let pianist = parse(&apply(&f, &PerformOptions::default()).unwrap().smf);
        assert_eq!(
            cc(&pianist, 1, 93),
            Some(0),
            "a pianist plays it all on an acoustic piano"
        );
    }

    #[test]
    fn faster_uphill_and_articulation() {
        // Rising eighth-note runs, then repeated notes and leaps, played legato.
        let mut n = Vec::new();
        for beat in 0..16u64 {
            for k in 0..4u64 {
                n.push((
                    0,
                    beat * 480 + k * 120,
                    120,
                    60 + (k * 2) as u8 + (beat % 2) as u8,
                    90,
                ));
            }
        }
        for i in 0..16u64 {
            let key = if i % 4 == 3 { 79 } else { 67 };
            n.push((0, 16 * 480 + i * 240, 240, key, 90));
        }
        let f = notes_file(&n);
        let off = perform(&f, "-final-ritard,-phrase-breath");
        let up = perform(&f, "faster-uphill,-final-ritard,-phrase-breath");
        assert!(
            up.tempos.iter().any(|t| t.1 < 500_000),
            "rising runs press forward: {:?}",
            &up.tempos[..3]
        );
        assert!(off.tempos.iter().all(|t| t.1 >= 500_000));
        let rep = perform(&f, "repetition-articulation,-legato");
        let legato = perform(&f, "-legato");
        let gaps = |p: &Parsed| {
            let line: Vec<_> = p.notes.iter().filter(|n| n.0 >= 16 * 480 * 2).collect();
            line.windows(2)
                .filter(|w| w[0].3 == w[1].3 && w[1].0 > w[0].1 + 30)
                .count()
        };
        assert!(gaps(&rep) > gaps(&legato), "breaks between repeated notes");
        let leap = perform(&f, "leap-articulation,-legato");
        let leap_gaps = |p: &Parsed| {
            let line: Vec<_> = p.notes.iter().filter(|n| n.0 >= 16 * 480 * 2).collect();
            line.windows(2)
                .filter(|w| w[0].3 != w[1].3 && w[1].0 > w[0].1 + 30)
                .count()
        };
        assert!(leap_gaps(&leap) > leap_gaps(&legato), "breaks before leaps");
    }

    /// Relax, lo-fi and normalising on the same varied songs, alone and before a performance:
    /// nothing may fail or lose pitched notes, and every result must be repeatable.
    #[test]
    fn arrangements_are_robust_on_varied_files() {
        use crate::arrange::{ArrangeOptions, NormalizeOptions, Style as A, arrange, normalize};
        for seed in 0..80u64 {
            let song = varied_song(seed);
            let pitched = |b: &[u8]| {
                let s = crate::song::Song::from_smf_bytes(b, "x").unwrap();
                s.messages
                    .iter()
                    .filter(|m| m.msg[0] & 0xF0 == 0x90 && m.msg[0] & 0x0F != 9 && m.msg[2] > 0)
                    .count()
            };
            let before = pitched(&song);
            for style in [A::Relax, A::Lofi] {
                let o = ArrangeOptions::new(style);
                let a = arrange(&song, &o).unwrap_or_else(|e| panic!("seed {seed} {style:?}: {e}"));
                assert_eq!(
                    arrange(&song, &o).unwrap().smf,
                    a.smf,
                    "seed {seed} {style:?}: not repeatable"
                );
                if before > 0 {
                    // Only fewer parts at once leaves notes out, and never all of them.
                    assert!(pitched(&a.smf) > 0, "seed {seed} {style:?}: silent");
                    let all = ArrangeOptions {
                        max_parts: crate::arrange::MaxParts::All,
                        ..o.clone()
                    };
                    assert!(
                        pitched(&arrange(&song, &all).unwrap().smf) >= before,
                        "seed {seed} {style:?}: notes lost"
                    );
                }
                let live = apply(
                    &a.smf,
                    &PerformOptions {
                        style: Style::Live,
                        ..Default::default()
                    },
                )
                .unwrap_or_else(|e| panic!("seed {seed} {style:?} + live: {e}"));
                let timed = crate::arrange::finish(&live.smf, &o, &a.softer)
                    .unwrap_or_else(|e| panic!("seed {seed} {style:?} tempo: {e}"))
                    .smf;
                let n = normalize(
                    &timed,
                    &NormalizeOptions {
                        compress: seed % 2 == 0,
                    },
                )
                .unwrap_or_else(|e| panic!("seed {seed} {style:?} + normalize: {e}"));
                crate::song::Song::from_smf_bytes(&n.smf, "x").unwrap();
            }
        }
    }

    #[test]
    fn families_and_strengths() {
        assert_eq!(family(0, 0), Family::Keyboard);
        assert_eq!(family(0, 40), Family::Bowed);
        assert_eq!(family(0, 41), Family::Bowed);
        assert_eq!(family(0, 46), Family::Plucked);
        assert_eq!(family(0, 56), Family::Wind);
        assert_eq!(family(0, 73), Family::Wind);
        assert_eq!(family(0, 24), Family::Plucked);
        assert_eq!(family(9, 0), Family::Drums);
        assert_eq!(parse_strength("gentle").unwrap(), 0.6);
        assert_eq!(parse_strength("strong").unwrap(), 1.5);
        assert!(parse_strength("loud").is_err());
        let spread = |b: &[u8]| {
            let v: Vec<f64> = parse(b).notes.iter().map(|n| n.4 as f64).collect();
            let m = v.iter().sum::<f64>() / v.len() as f64;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
        };
        let gentle = apply(
            &typed_in(),
            &PerformOptions {
                strength: 0.6,
                ..Default::default()
            },
        )
        .unwrap();
        let strong = apply(
            &typed_in(),
            &PerformOptions {
                strength: 1.5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(spread(&strong.smf) > spread(&gentle.smf));
    }
}
