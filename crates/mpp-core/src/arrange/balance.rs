// SPDX-License-Identifier: GPL-3.0-or-later
//! Who is heard, for relax and lo-fi: the tune in front, fewer parts at once, and repeating
//! accompaniment figures in the background.
//!
//! - **The lead** is judged every two bars: the part most like a tune (loud, high, one note at
//!   a time, moving, not repeating itself, or named as the melody).
//! - **Fewer parts:** at most so many instruments sound together. The lead comes first, then
//!   the bass, then the parts that add most: a line of its own over a loop, a loop over held
//!   notes. A part that only shadows another gives way, and one already playing is preferred to
//!   one coming in, so sections flow. Parts are left out by whole phrases; one cut
//!   off while it plays on fades over two bars.
//!   By default the limit suits the song: it rises where much of the top line would be lost.
//!   A written-out echo stays with what it echoes, and silences are filled where they can be.
//! - **Repeating figures:** a figure of up to eight beats that comes round at least three times,
//!   for more than five seconds, moves to 75% of its loudness while another part has the tune.
//!   It may follow the chords: the same rhythm and shape counts, not only the same notes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{Ev, Model, N, is_bass, median};
use crate::gm;
use midly::{MetaMessage, MidiMessage, TrackEventKind};

/// How loud a repeating figure stays (its notes' velocity) under the tune.
pub(super) const SOFTENED: f64 = 0.75;
/// A figure has to go on for longer than this before it's softened, in seconds.
const REPEATS_FOR: f64 = 5.0;
/// The longest figure, in beats; anything longer is a theme that comes back.
const LONGEST_FIGURE: usize = 8;

/// How much a part already playing is preferred to one coming in, against what parts add
/// behind the tune (see `thin`), which spans about ten.
const CARRY_ON: f64 = 6.0;

/// A limit on the instruments suits a song if this much of its top line stays...
const ENOUGH_ON_TOP: f64 = 0.7;
/// ...and if it doesn't, the limit rises until this much does.
const WHOLE_ON_TOP: f64 = 0.85;

/// Notes struck together by one voice.
struct Strike {
    start: u64,
    end: u64,
    keys: Vec<u8>,
}

impl Strike {
    fn top(&self) -> i16 {
        self.keys.iter().copied().max().unwrap_or(0) as i16
    }
}

/// One line of music: a channel in a track, or one hand of it.
struct Line {
    ch: u8,
    notes: Vec<usize>,
    strikes: Vec<Strike>,
    bass: bool,
    /// Timpani, woodblock, effects, or an echo: neither the tune nor the bass.
    aside: bool,
    named: bool,
    /// For each beat: part of a figure that has already been heard once.
    repeating: Vec<bool>,
}

/// What the music is made of, beat by beat.
pub(super) struct Balance {
    beat: u64,
    beats: usize,
    /// Beats in each window the lead is judged over (two bars).
    window: usize,
    lines: Vec<Line>,
    /// The line with the tune in each window.
    lead: Vec<Option<usize>>,
    /// The line with the bass in each window: a bass instrument if there is one, else a low part.
    bass: Vec<Option<usize>>,
    echoes: [Echo; 16],
    /// Channels playing sound effects.
    effects: [bool; 16],
    /// Volume and expression (see `levels`).
    levels: Box<dyn Fn(u8, u64) -> f64>,
}

/// The two middles of a part that plays in two registers, and the key between them.
fn two_hands(m: &Model, notes: &[usize], bar: u64) -> Option<u8> {
    let keys: Vec<f64> = notes.iter().map(|&i| m.notes[i].key as f64).collect();
    let (mut low, mut high) = (
        keys.iter().copied().fold(f64::MAX, f64::min),
        keys.iter().copied().fold(f64::MIN, f64::max),
    );
    for _ in 0..12 {
        let mid = (low + high) / 2.0;
        let mean = |above: bool| {
            let side: Vec<f64> = keys
                .iter()
                .copied()
                .filter(|&k| (k > mid) == above)
                .collect();
            (!side.is_empty()).then(|| side.iter().sum::<f64>() / side.len() as f64)
        };
        (low, high) = (mean(false)?, mean(true)?);
    }
    if high - low < 14.0 {
        return None;
    }
    let split = ((low + high) / 2.0) as u8;
    // Both hands play in many of its bars.
    let mut bars: BTreeMap<u64, (bool, bool)> = BTreeMap::new();
    for &i in notes {
        let b = bars.entry(m.notes[i].start / bar).or_default();
        if m.notes[i].key > split {
            b.1 = true;
        } else {
            b.0 = true;
        }
    }
    let both = bars.values().filter(|b| b.0 && b.1).count();
    (both * 5 >= bars.len() * 2).then_some(split)
}

fn strikes(m: &Model, notes: &[usize], tol: u64) -> Vec<Strike> {
    let mut out: Vec<Strike> = Vec::new();
    for &i in notes {
        let n = &m.notes[i];
        match out.last_mut() {
            Some(s) if n.start <= s.start + tol => {
                s.keys.push(n.key);
                s.end = s.end.max(n.end);
            }
            _ => out.push(Strike {
                start: n.start,
                end: n.end,
                keys: vec![n.key],
            }),
        }
    }
    out
}

/// The beats where a line plays a figure it has just played (its first time through isn't
/// marked). `secs` gives the playing time of a tick.
fn repeating(
    s: &[Strike],
    beat: u64,
    beats: usize,
    tol: u64,
    secs: &impl Fn(u64) -> f64,
) -> Vec<bool> {
    let mut out = vec![false; beats];
    // Half a tolerance early still belongs to the beat.
    let beat_of = |t: u64| (((t + tol) / beat) as usize).min(beats - 1);
    let mut count = vec![0usize; beats];
    for x in s {
        count[beat_of(x.start)] += 1;
    }
    for lag in 1..=LONGEST_FIGURE {
        let shift = lag as u64 * beat;
        let mut same = vec![0usize; beats];
        for (i, x) in s.iter().enumerate() {
            let Some(want) = x.start.checked_sub(shift) else {
                continue;
            };
            let k = s.partition_point(|y| y.start + tol < want);
            let Some(y) = s.get(k).filter(|y| y.start <= want + tol) else {
                continue;
            };
            let shared = x.keys.iter().filter(|k| y.keys.contains(k)).count();
            let notes = shared * 2 >= x.keys.len().max(y.keys.len());
            // The same step from the note before, give or take a tone: the figure on another
            // chord.
            let shape = i > 0 && k > 0 && {
                let (a, b) = (x.top() - s[i - 1].top(), y.top() - s[k - 1].top());
                a.signum() == b.signum() && (a - b).abs() <= 2
            };
            if notes || shape {
                same[beat_of(x.start)] += 1;
            }
        }
        // Four fifths of the notes over a whole figure (at least four beats), with at least a
        // note a beat: held chords aren't a figure.
        let w = lag.max(4);
        let mut hit = vec![false; beats];
        for b in lag..beats.saturating_sub(w - 1) {
            let here: usize = count[b..b + w].iter().sum();
            let before: usize = count[b - lag..b - lag + w].iter().sum();
            let alike: usize = same[b..b + w].iter().sum();
            if here >= w && alike * 5 >= here.max(before) * 4 {
                hit[b..b + w].fill(true);
            }
        }
        // A bar that differs (a fill, a chord change) doesn't end the run.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for b in (0..beats).filter(|&b| hit[b]) {
            match runs.last_mut() {
                Some(r) if b - r.1 <= 4 => r.1 = b + 1,
                _ => runs.push((b, b + 1)),
            }
        }
        for (a, b) in runs {
            let from = a - lag;
            let long = secs(b as u64 * beat) - secs(from as u64 * beat) > REPEATS_FOR;
            if long && b - from >= 3 * lag {
                out[a..b].fill(true);
            }
        }
    }
    out
}

/// Each channel's volume × expression when a note starts, 0–1.
fn levels(m: &Model) -> impl Fn(u8, u64) -> f64 + use<> {
    let mut set: BTreeMap<(u8, u8), Vec<(u64, u8)>> = BTreeMap::new();
    for e in m.tracks.iter().flatten() {
        if let TrackEventKind::Midi {
            channel,
            message: MidiMessage::Controller { controller, value },
        } = e.kind
            && matches!(controller.as_int(), 7 | 11)
        {
            set.entry((channel.as_int(), controller.as_int()))
                .or_default()
                .push((e.tick, value.as_int()));
        }
    }
    for v in set.values_mut() {
        v.sort_by_key(|x| x.0);
    }
    move |ch, t| {
        let at = |cc: u8, default: u8| {
            let v = set.get(&(ch, cc)).map_or(default, |v| {
                let k = v.partition_point(|x| x.0 <= t);
                if k == 0 { default } else { v[k - 1].1 }
            });
            v as f64 / 127.0
        };
        at(7, 100) * at(11, 127)
    }
}

/// Tracks named as the melody.
fn melody_tracks(m: &Model) -> Vec<bool> {
    const NAMES: [&str; 7] = ["melod", "lead", "vocal", "voice", "solo", "sing", "theme"];
    let named = |e: &Ev| {
        matches!(e.kind, TrackEventKind::Meta(MetaMessage::TrackName(n)) if {
            let n = String::from_utf8_lossy(n).to_lowercase();
            NAMES.iter().any(|x| n.contains(x)) && !n.contains("back")
        })
    };
    m.tracks.iter().map(|t| t.iter().any(named)).collect()
}

/// A channel that repeats another's notes a little later, as a written-out echo: what it
/// echoes, and how much later in sixteenth notes.
type Echo = Option<(u8, u64)>;

/// A note's place on a grid of sixteenths.
fn sixteenth(m: &Model, n: &N) -> u64 {
    let len = (m.ppq / 4).max(1);
    (n.start + len / 2) / len
}

/// The channels that are echoes: nearly all their notes are another channel's, on the same
/// instrument, up to eight beats before. The echo starts after what it echoes; two parts sharing
/// a loop would otherwise pass for echoes of each other.
fn echoes(m: &Model, own: &[Option<u8>; 16]) -> [Echo; 16] {
    let mut notes: BTreeMap<u8, BTreeSet<(u64, u8)>> = BTreeMap::new();
    for n in m.notes.iter().filter(|n| n.ch != gm::DRUM_CHANNEL) {
        let at = (sixteenth(m, n), n.key);
        notes.entry(n.ch).or_default().insert(at);
    }
    std::array::from_fn(|c| {
        let mine = notes.get(&(c as u8)).filter(|v| v.len() >= 8)?;
        let mut best: Option<(usize, u8, u64)> = None;
        for (&ch, theirs) in &notes {
            if ch == c as u8 || own[ch as usize] != own[c] || theirs.first() >= mine.first() {
                continue;
            }
            let shared = |lag: u64| {
                (mine.iter())
                    .filter(|(t, key)| {
                        t.checked_sub(lag)
                            .is_some_and(|t| theirs.contains(&(t, *key)))
                    })
                    .count()
            };
            if shared(0) * 2 >= mine.len() {
                continue; // a double
            }
            for lag in 1..=4 * LONGEST_FIGURE as u64 {
                let n = shared(lag);
                if n * 20 >= mine.len() * 19 && best.is_none_or(|b| n > b.0) {
                    best = Some((n, ch, lag));
                }
            }
        }
        best.map(|(_, ch, lag)| (ch, lag))
    })
}

impl Balance {
    /// Listens to the song. `speed` is how fast the arrangement plays it (below 1 is slower);
    /// `own` gives the channels' instruments before the arrangement changed them.
    pub(super) fn of(m: &Model, speed: f64, own: [Option<u8>; 16]) -> Balance {
        let (beat, bar, tol) = (m.beat(), m.bar(), (m.ppq / 8).max(1));
        let beats = (m.end() / beat) as usize + 1;
        // Playing time at each tempo change.
        let mut marks = Vec::with_capacity(m.tempo.len());
        let (mut s, mut last, mut us) = (0.0, 0, 500_000.0);
        for &(t, u) in &m.tempo {
            s += (t - last) as f64 * us / 1e6 / m.ppq as f64;
            marks.push((t, s, u as f64));
            (last, us) = (t, u as f64);
        }
        let secs = |t: u64| {
            let (t0, s0, us) = marks[marks.partition_point(|x| x.0 <= t).saturating_sub(1)];
            (s0 + (t - t0) as f64 * us / 1e6 / m.ppq as f64) / speed.max(0.1)
        };

        let mut parts: BTreeMap<(u8, usize), Vec<usize>> = BTreeMap::new();
        for (i, n) in m.notes.iter().enumerate() {
            if n.ch != gm::DRUM_CHANNEL {
                parts.entry((n.ch, n.track)).or_default().push(i);
            }
        }
        let echoes = echoes(m, &own);
        let names = melody_tracks(m);
        // A name says something only if it sets a few tracks apart.
        let telling = names.iter().filter(|&&x| x).count() * 2 <= parts.len();
        let mut lines = Vec::new();
        for ((ch, track), notes) in parts {
            let keys = notes.iter().map(|&i| m.notes[i].key).collect();
            let by_name = m.program[ch as usize].is_some_and(is_bass);
            let aside = echoes[ch as usize].is_some()
                || own[ch as usize].is_some_and(|p| matches!(p, 47 | 113 | 115..=127));
            let bass = by_name || median(keys).is_some_and(|k| k < 45);
            let hands = match two_hands(m, &notes, bar).filter(|_| !by_name) {
                Some(split) => {
                    let (high, low): (Vec<_>, Vec<_>) =
                        notes.into_iter().partition(|&i| m.notes[i].key > split);
                    vec![high, low]
                }
                None => vec![notes],
            };
            for notes in hands {
                let strikes = strikes(m, &notes, tol);
                let repeating = repeating(&strikes, beat, beats, tol, &secs);
                lines.push(Line {
                    ch,
                    notes,
                    strikes,
                    bass,
                    aside,
                    named: telling && names.get(track).copied().unwrap_or(false),
                    repeating,
                });
            }
        }

        let window = ((2 * bar / beat) as usize).max(1);
        let level = levels(m);
        let windows = beats.div_ceil(window);
        let scores: Vec<Vec<Option<f64>>> = lines
            .iter()
            .map(|l| {
                (0..windows)
                    .map(|w| l.score(m, &level, beat, window, w))
                    .collect()
            })
            .collect();
        // The lead: what stands out here, leaning toward what stands out in the whole song.
        let usual: Vec<f64> = scores.iter().map(|s| mean(s.iter().flatten())).collect();
        let lead = (0..windows)
            .map(|w| {
                (0..lines.len())
                    .filter(|&l| !lines[l].bass && !lines[l].aside)
                    .filter_map(|l| Some((l, scores[l][w]? + 0.5 * usual[l])))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|x| x.0)
            })
            .collect();
        let bass = (0..windows)
            .map(|w| {
                let instrument = |l: usize| m.program[lines[l].ch as usize].is_some_and(is_bass);
                (0..lines.len())
                    .filter(|&l| lines[l].bass && !lines[l].aside)
                    .filter_map(|l| Some((l, instrument(l), scores[l][w]? + 0.5 * usual[l])))
                    .max_by(|a, b| a.1.cmp(&b.1).then(a.2.total_cmp(&b.2)))
                    .map(|x| x.0)
            })
            .collect();
        Balance {
            beat,
            beats,
            window,
            lines,
            lead,
            bass,
            echoes,
            effects: own.map(|p| p.is_some_and(|p| p >= 120)),
            levels: Box::new(level),
        }
    }

    fn level(&self, ch: u8, t: u64) -> f64 {
        (self.levels)(ch, t)
    }

    /// The top line: the highest note at each moment where several are struck, from middle C up.
    /// Sound effects and echoes aren't part of it.
    fn top_line(&self, m: &Model) -> Vec<(u64, u8)> {
        let mut struck: BTreeMap<u64, BTreeSet<u8>> = BTreeMap::new();
        for n in &m.notes {
            let aside = self.effects[n.ch as usize] || self.echoes[n.ch as usize].is_some();
            if n.ch != gm::DRUM_CHANNEL && !aside {
                struck.entry(sixteenth(m, n)).or_default().insert(n.key);
            }
        }
        (struck.into_iter())
            .filter(|(_, keys)| keys.len() > 1)
            .filter_map(|(t, keys)| Some((t, *keys.last()?)))
            .filter(|&(_, key)| key >= 60)
            .collect()
    }

    /// Like `thin`, with at most `usual` instruments or as many more as the song needs. An
    /// orchestra passes its top line from part to part, and with few parts much of it is lost.
    pub(super) fn thin_to_suit(&self, m: &mut Model, usual: usize) -> Option<String> {
        let top = self.top_line(m);
        let all = m.notes.clone();
        let mut lost = 0.0;
        for most in usual..=16 {
            let Some(says) = self.thin(m, most) else {
                // They all fit: as written, or after a limit that lost too much.
                return (most > usual).then(|| {
                    format!(
                        "Every instrument stays: at most {usual} at once would lose {:.0}% of this song's highest notes",
                        100.0 * lost
                    )
                });
            };
            let heard: BTreeSet<(u64, u8)> = (m.notes.iter())
                .filter(|n| n.ch != gm::DRUM_CHANNEL)
                .map(|n| (sixteenth(m, n), n.key))
                .collect();
            let kept =
                top.iter().filter(|x| heard.contains(x)).count() as f64 / top.len().max(1) as f64;
            if top.is_empty() || most == usual && kept >= ENOUGH_ON_TOP {
                return Some(says);
            }
            if kept >= WHOLE_ON_TOP {
                return Some(format!(
                    "{says} ({most} chosen for this song: {usual} would lose {:.0}% of its highest notes)",
                    100.0 * lost
                ));
            }
            if most == usual {
                lost = 1.0 - kept;
            }
            m.notes.clone_from(&all);
        }
        None
    }

    /// Leaves out notes so that at most `most` instruments (channels, drums aside) play at
    /// once. Returns what it did, if anything.
    pub(super) fn thin(&self, m: &mut Model, most: usize) -> Option<String> {
        struct Phrase {
            ch: u8,
            notes: Vec<usize>,
            /// The beats it sounds in.
            beats: BTreeSet<usize>,
            /// Which four bars it starts in.
            block: usize,
            /// How much of it is the tune, and the bass.
            lead: f64,
            bass: f64,
            /// How much it adds behind them.
            support: f64,
        }
        let slot = |n: &N| sixteenth(m, n);
        // An echo of a beat or more sounds between its part's notes: it goes with them, as one
        // instrument. A shorter one thickens them, so it's a shadow.
        let follows = |ch: u8| self.echoes[ch as usize].filter(|e| e.1 >= 4);
        let block = 2 * self.window;
        let mut phrases: Vec<Phrase> = Vec::new();
        let channels: BTreeSet<u8> = (self.lines.iter())
            .map(|l| l.ch)
            .filter(|&ch| follows(ch).is_none())
            .collect();
        for &ch in &channels {
            let first = phrases.len();
            let mut reach = 0;
            for i in (0..m.notes.len()).filter(|&i| m.notes[i].ch == ch) {
                let n = &m.notes[i];
                // A phrase ends at a rest of a beat, and at the next four bars.
                let b = (n.start / self.beat) as usize / block;
                let on = phrases[first..].last().is_some_and(|p| p.block == b);
                if !on || n.start >= reach + self.beat {
                    phrases.push(Phrase {
                        ch,
                        notes: Vec::new(),
                        beats: BTreeSet::new(),
                        block: b,
                        lead: 0.0,
                        bass: 0.0,
                        support: 0.0,
                    });
                }
                reach = reach.max(n.end);
                let p = phrases.last_mut().unwrap();
                p.notes.push(i);
                // A note ringing a little into a beat doesn't take it up, nor does one held
                // over from the four bars before keep others out.
                let last = n.end.saturating_sub(self.beat / 2).max(n.start);
                let last = ((last / self.beat) as usize).min((b + 1) * block - 1);
                p.beats.extend((n.start / self.beat) as usize..=last);
            }
            // A part that runs through the song is its fabric; one that passes by isn't.
            let sounding: BTreeSet<usize> = phrases[first..]
                .iter()
                .flat_map(|p| p.beats.iter().map(|b| b / self.window))
                .collect();
            let mut busy: BTreeMap<usize, BTreeSet<u64>> = BTreeMap::new();
            for p in &phrases[first..] {
                let strikes = p.notes.iter().map(|&i| slot(&m.notes[i]));
                busy.entry(p.block).or_default().extend(strikes);
            }
            let named = self.lines.iter().any(|l| l.ch == ch && l.named);
            let presence = sounding.len() as f64 / self.lead.len() as f64;
            for p in &mut phrases[first..] {
                let share = |role: &[Option<usize>]| {
                    let has =
                        |b: &&usize| role[*b / self.window].is_some_and(|l| self.lines[l].ch == ch);
                    p.beats.iter().filter(has).count() as f64 / p.beats.len() as f64
                };
                (p.lead, p.bass) = (share(&self.lead), share(&self.bass));
                // A moving line adds more than held notes or single hits, and a sound effect
                // least.
                let moves = busy[&p.block].len() as f64 / block as f64;
                // A line with something new to say adds more than a loop.
                let of: Vec<&Line> = self.lines.iter().filter(|l| l.ch == ch).collect();
                // (Its first time through, just before it's marked, is the loop too.)
                let looping = |b: &&usize| {
                    of.iter().all(|l| {
                        let ahead = (**b + LONGEST_FIGURE + 1).min(self.beats);
                        l.strikes.is_empty() || l.repeating[**b..ahead].contains(&true)
                    })
                };
                let loops = p.beats.iter().filter(looping).count() as f64 / p.beats.len() as f64;
                let db = |&i: &usize| {
                    let n = &m.notes[i];
                    let level = n.vel as f64 / 127.0 * self.level(ch, n.start);
                    40.0 * level.max(0.01).log10()
                };
                let loud: Vec<f64> = p.notes.iter().map(db).collect();
                p.support = mean(loud.iter()) / 8.0
                    + 3.0 * moves.min(1.0)
                    - 2.5 * loops
                    + 3.0 * presence
                    // Some of the tune is in it: a pickup, or an answer.
                    + 10.0 * p.lead
                    + if named { 6.0 } else { 0.0 }
                    - if self.effects[ch as usize] { 20.0 } else { 0.0 };
            }
        }
        let before = busiest(phrases.iter().map(|p| (p.ch, &p.beats)), self.beats);
        if before <= most {
            return None;
        }
        // The notes kept so far: each channel's strikes, with their keys.
        let mut heard: BTreeMap<u8, BTreeMap<u64, Vec<u8>>> = BTreeMap::new();
        let mut playing: Vec<BTreeSet<u8>> = vec![BTreeSet::new(); self.beats];
        let mut kept = vec![false; phrases.len()];
        let fits = |p: &Phrase, playing: &[BTreeSet<u8>]| {
            (p.beats.iter()).all(|&b| playing[b].len() < most || playing[b].contains(&p.ch))
        };
        let place = |k: usize,
                     heard: &mut BTreeMap<u8, BTreeMap<u64, Vec<u8>>>,
                     playing: &mut Vec<BTreeSet<u8>>| {
            let p = &phrases[k];
            let fits = fits(p, playing);
            if fits {
                for &b in &p.beats {
                    playing[b].insert(p.ch);
                }
                let mine = heard.entry(p.ch).or_default();
                for &i in &p.notes {
                    mine.entry(slot(&m.notes[i]))
                        .or_default()
                        .push(m.notes[i].key);
                }
            }
            fits
        };
        // Whether a kept part already plays this one: the same notes, or (for a part behind the
        // tune and bass) the same notes at another octave, or the same rhythm in harmony. A part
        // already playing may join another in harmony without leaving.
        let shadows = |p: &Phrase, heard: &BTreeMap<u8, BTreeMap<u64, Vec<u8>>>, carries: bool| {
            let front = p.lead.max(p.bass) > 0.5;
            let same = |key: u8, k: u8| key == k || (!front && key % 12 == k % 12);
            let doubled = (p.notes.iter())
                .filter(|&&i| {
                    let (t, key) = (slot(&m.notes[i]), m.notes[i].key);
                    (heard.values()).any(|h| {
                        h.get(&t)
                            .is_some_and(|keys| keys.iter().any(|&k| same(key, k)))
                    })
                })
                .count();
            let strikes: BTreeSet<u64> = p.notes.iter().map(|&i| slot(&m.notes[i])).collect();
            let (a, b) = (*strikes.first().unwrap(), *strikes.last().unwrap());
            let top = |keys: &Vec<u8>| keys.iter().copied().max().unwrap_or(0) as i16;
            let mut tops: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
            for &i in &p.notes {
                tops.entry(slot(&m.notes[i]))
                    .or_default()
                    .push(m.notes[i].key);
            }
            // Chords changing with the bass aren't its shadow.
            let bass = p.beats.first().and_then(|b| self.bass[b / self.window]);
            let bass = bass.map(|l| self.lines[l].ch);
            let harmony = !front
                && !carries
                && strikes.len() >= 3
                && heard.iter().any(|(&ch, h)| {
                    let theirs = h.range(a..=b).count();
                    let both: Vec<(i16, i16)> = (strikes.iter())
                        .filter_map(|t| Some((top(tops.get(t)?), top(h.get(t)?))))
                        .collect();
                    // Moving the other way, it's a line of its own.
                    let turns = |way: i16| {
                        (both.windows(2))
                            .filter(|w| {
                                let (x, y) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
                                x.signum() * y.signum() == way
                            })
                            .count()
                    };
                    ch != p.ch
                        && Some(ch) != bass
                        && both.len() * 10 >= theirs.max(strikes.len()) * 7
                        && turns(-1) <= turns(1)
                });
            doubled * 10 >= p.notes.len() * 7 || harmony || self.echoes[p.ch as usize].is_some()
        };
        // The tune, then the bass.
        let mut front: Vec<usize> = (0..phrases.len())
            .filter(|&k| phrases[k].lead.max(phrases[k].bass) > 0.5)
            .collect();
        let weight = |k: usize| 2.0 * phrases[k].lead + phrases[k].bass;
        front.sort_by(|&a, &b| weight(b).total_cmp(&weight(a)).then(a.cmp(&b)));
        let mut waiting: Vec<usize> = (0..phrases.len()).collect();
        for &k in &front {
            if !shadows(&phrases[k], &heard, false) {
                kept[k] = place(k, &mut heard, &mut playing);
                waiting.retain(|&w| w != k);
            }
        }
        // Then the rest, four bars at a time: those already playing carry on, so a section
        // flows into the next; shadows of another part only fill the room left over.
        let mut carrying: BTreeSet<u8> = BTreeSet::new();
        for b in 0..=self.beats / block {
            let mut here: Vec<usize> = (waiting.iter().copied())
                .filter(|&k| phrases[k].block == b)
                .collect();
            // Judged part by part, so one doesn't come and go between its own phrases.
            let mut worth: BTreeMap<u8, (f64, f64)> = BTreeMap::new();
            for &k in &here {
                let p = &phrases[k];
                let w = worth.entry(p.ch).or_default();
                w.0 += p.support * p.beats.len() as f64;
                w.1 += p.beats.len() as f64;
            }
            let worth = |k: usize| {
                let ch = phrases[k].ch;
                let carries = if carrying.contains(&ch) {
                    CARRY_ON
                } else {
                    0.0
                };
                worth[&ch].0 / worth[&ch].1 + carries
            };
            here.sort_by(|&x, &y| worth(y).total_cmp(&worth(x)).then(x.cmp(&y)));
            // Part by part, those shadowing another last.
            let mut queue: VecDeque<(Vec<usize>, bool)> = VecDeque::new();
            for k in here {
                match (queue.iter_mut()).find(|(ks, _)| phrases[ks[0]].ch == phrases[k].ch) {
                    Some((ks, _)) => ks.push(k),
                    None => queue.push_back((vec![k], false)),
                }
            }
            let beats = |ks: &[usize]| ks.iter().map(|&k| phrases[k].beats.len()).sum::<usize>();
            while let Some((ks, waited)) = queue.pop_front() {
                let pick = |test: &dyn Fn(&Phrase) -> bool| -> Vec<usize> {
                    ks.iter().copied().filter(|&k| test(&phrases[k])).collect()
                };
                let carries = carrying.contains(&phrases[ks[0]].ch);
                if !waited && 2 * beats(&pick(&|p| shadows(p, &heard, carries))) > beats(&ks) {
                    queue.push_back((ks, true));
                    continue;
                }
                // It comes in when most of what it plays here fits, not for a bar now and then.
                let fit = pick(&|p| fits(p, &playing));
                if 3 * beats(&fit) >= 2 * beats(&ks) {
                    for k in fit {
                        kept[k] = place(k, &mut heard, &mut playing);
                    }
                }
            }
            // Who was playing in the second half of these bars.
            let end = ((b + 1) * block).min(self.beats);
            let half = (b * block + block / 2).min(end);
            carrying = playing[half..end].iter().flatten().copied().collect();
        }
        // Where everyone kept falls silent, a phrase that was left out fills the gap.
        let mut gaps: Vec<usize> = (0..phrases.len()).filter(|&k| !kept[k]).collect();
        gaps.sort_by(|&a, &b| {
            let by = phrases[b].support.total_cmp(&phrases[a].support);
            by.then(a.cmp(&b))
        });
        let strikes = |k: usize| -> BTreeSet<usize> {
            let at = |&i: &usize| (m.notes[i].start / self.beat) as usize;
            phrases[k].notes.iter().map(at).collect()
        };
        let mut struck: BTreeSet<usize> = (0..phrases.len())
            .filter(|&k| kept[k])
            .flat_map(strikes)
            .collect();
        for k in gaps {
            let mine = strikes(k);
            let alone = mine.difference(&struck).count();
            if 2 * alone >= mine.len() && !self.effects[phrases[k].ch as usize] {
                kept[k] = place(k, &mut heard, &mut playing);
                if kept[k] {
                    struck.extend(mine);
                }
            }
        }
        let mut drop = vec![false; m.notes.len()];
        for (p, _) in phrases.iter().zip(&kept).filter(|(_, k)| !**k) {
            for &i in &p.notes {
                drop[i] = true;
            }
        }
        // A part cut off while it plays on recedes over two bars rather than stopping dead.
        let fade = self.window as u64 * self.beat;
        let mut levels = vec![1.0f64; m.notes.len()];
        let mut ends: Vec<u64> = m.notes.iter().map(|n| n.end).collect();
        for &ch in channels.iter().filter(|&&ch| !self.effects[ch as usize]) {
            // Where its last kept note ends, and where it was cut off after that.
            let (mut reach, mut cut) = (None::<u64>, None::<u64>);
            for i in (0..m.notes.len()).filter(|&i| m.notes[i].ch == ch) {
                let (start, end) = (m.notes[i].start, m.notes[i].end);
                if !drop[i] {
                    (reach, cut) = (Some(reach.unwrap_or(0).max(end)), None);
                    continue;
                }
                if cut.is_none() && reach.is_some_and(|r| start < r + self.beat) {
                    cut = Some(start);
                }
                reach = None;
                let Some(at) = cut.filter(|c| start < c + fade) else {
                    continue;
                };
                let left = 1.0 - (start - at) as f64 / fade as f64;
                levels[i] = 0.25 + 0.6 * left;
                ends[i] = end.min(at + fade);
                drop[i] = false;
            }
        }
        // Echoes stay where what they echo does (which may be an echo too).
        let mut sounding: BTreeMap<(u8, u64, u8), f64> = (m.notes.iter().zip(&drop).zip(&levels))
            .filter(|((n, d), _)| !**d && follows(n.ch).is_none())
            .map(|((n, _), &level)| ((n.ch, slot(n), n.key), level))
            .collect();
        for (i, n) in m.notes.iter().enumerate() {
            if let Some((source, lag)) = follows(n.ch) {
                // (Notes are in time order, so what it echoes has been decided.)
                let from = slot(n).checked_sub(lag).map(|t| (source, t, n.key));
                let from = from.and_then(|f| sounding.get(&f).copied());
                drop[i] = from.is_none();
                if let Some(level) = from {
                    levels[i] = level;
                    sounding.insert((n.ch, slot(n), n.key), level);
                }
            }
        }
        for (n, (level, end)) in m.notes.iter_mut().zip(levels.into_iter().zip(ends)) {
            (n.level, n.end) = (level, end);
        }
        let total = drop.iter().filter(|&&d| d).count();
        let mut it = drop.iter();
        m.notes.retain(|_| !it.next().unwrap());
        (total > 0).then(|| {
            format!(
                "Fewer instruments: at most {most} at once, besides drums (up to {before} as written); {total} notes left out, the tune and the bass first to stay"
            )
        })
    }

    /// Marks the notes of repeating figures to play softer while another part has the tune
    /// (see [`N::level`]). Returns what it did, if anything.
    pub(super) fn soften(&self, m: &mut Model) -> Option<String> {
        let mut softer = 0;
        let mut chans = BTreeSet::new();
        let (span, tol) = (self.window as u64 * self.beat, (m.ppq / 8).max(1));
        for (l, line) in self.lines.iter().enumerate() {
            // A bass instrument's line is the ground under the rest.
            if m.program[line.ch as usize].is_some_and(is_bass) {
                continue;
            }
            // Four beats to move between the two levels, so it recedes rather than drops.
            let step = (1.0 - SOFTENED) / 4.0;
            let mut level = 1.0f64;
            let levels: Vec<f64> = (0..self.beats)
                .map(|b| {
                    let behind = self.lead[b / self.window].is_some_and(|x| {
                        x != l
                            && (self.lines[x].ch != line.ch || !self.lines[x].repeating[b])
                            && !line.doubles(&self.lines[x], b / self.window, span, tol)
                    });
                    level = if line.repeating[b] && behind {
                        (level - step).max(SOFTENED)
                    } else {
                        (level + step).min(1.0)
                    };
                    level
                })
                .collect();
            for &i in &line.notes {
                let n = &mut m.notes[i];
                let level = levels[((n.start / self.beat) as usize).min(self.beats - 1)];
                // (It may be fading out already: see `thin`.)
                n.level *= level;
                if level < 1.0 {
                    softer += 1;
                    chans.insert(line.ch + 1);
                }
            }
        }
        (softer > 0).then(|| {
            let list: Vec<String> = chans.iter().map(u8::to_string).collect();
            format!(
                "Repeating figures: {softer} notes softened to {:.0}% under the tune, on channel{} {}",
                SOFTENED * 100.0,
                if list.len() == 1 { "" } else { "s" },
                list.join(", ")
            )
        })
    }
}

impl Line {
    /// Whether the line plays the same tune as `other` in window `w`, at any octave.
    fn doubles(&self, other: &Line, w: usize, span: u64, tol: u64) -> bool {
        let (a, b) = (w as u64 * span, (w as u64 + 1) * span);
        let here: Vec<&Strike> = (self.strikes.iter())
            .filter(|s| (a..b).contains(&s.start))
            .collect();
        let same = here
            .iter()
            .filter(|s| {
                let k = other.strikes.partition_point(|o| o.start + tol < s.start);
                (other.strikes.get(k))
                    .is_some_and(|o| o.start <= s.start + tol && (o.top() - s.top()) % 12 == 0)
            })
            .count();
        same * 10 >= here.len() * 7
    }

    /// How much the line sounds like the tune in window `w`.
    fn score(
        &self,
        m: &Model,
        level: &impl Fn(u8, u64) -> f64,
        beat: u64,
        window: usize,
        w: usize,
    ) -> Option<f64> {
        let (a, b) = ((w * window) as u64 * beat, ((w + 1) * window) as u64 * beat);
        let from = self.strikes.partition_point(|s| s.start < a);
        let here = &self.strikes[from..self.strikes.partition_point(|s| s.start < b)];
        if here.is_empty() {
            return None;
        }
        let count = here.len() as f64;
        let notes = &self.notes[self.notes.partition_point(|&i| m.notes[i].start < a)
            ..self.notes.partition_point(|&i| m.notes[i].start < b)];
        // Loudness in dB, on General MIDI's curve.
        let loud = mean(
            notes
                .iter()
                .map(|&i| &m.notes[i])
                .map(|n| {
                    40.0 * (n.vel as f64 / 127.0 * level(n.ch, n.start))
                        .max(0.01)
                        .log10()
                })
                .collect::<Vec<_>>()
                .iter(),
        );
        let height = here.iter().map(|s| s.top() as f64).sum::<f64>() / count;
        let single = here.iter().filter(|s| s.keys.len() <= 2).count() as f64 / count;
        let pitches: BTreeSet<i16> = here.iter().map(Strike::top).collect();
        let repeats = (w * window..(w + 1) * window)
            .filter(|&b| self.repeating.get(b) == Some(&true))
            .count() as f64
            / window as f64;
        let sounding: u64 = here.iter().map(|s| s.end.min(b) - s.start).sum();
        Some(
            loud / 4.0
                + ((height - 60.0) / 12.0).clamp(-2.0, 1.5)
                + 1.5 * single
                // A tune moves: held chords and single hits don't.
                + (pitches.len() as f64 / 4.0).min(1.0) * 1.5
                + (sounding as f64 / (b - a) as f64).min(1.0)
                - 2.5 * repeats
                + if self.named { 3.0 } else { 0.0 },
        )
    }
}

fn mean<'a>(v: impl Iterator<Item = &'a f64>) -> f64 {
    let (sum, n) = v.fold((0.0, 0), |(s, n), x| (s + x, n + 1));
    if n == 0 { 0.0 } else { sum / n as f64 }
}

/// The most channels sounding in any one beat.
fn busiest<'a>(parts: impl Iterator<Item = (u8, &'a BTreeSet<usize>)>, beats: usize) -> usize {
    let mut on = vec![0u16; beats];
    for (ch, at) in parts {
        for &b in at {
            on[b] |= 1 << ch;
        }
    }
    on.iter()
        .map(|x| x.count_ones() as usize)
        .max()
        .unwrap_or(0)
}
