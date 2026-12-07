// SPDX-License-Identifier: GPL-3.0-or-later
//! The standard stage: where each section sits, seen from the audience, and what that means for
//! pan and reverb. The `stage` performance rule seats parts here, and the app's orchestra view
//! draws every part where its pan and reverb put it (its `viz.js` uses the same numbers).
//!
//! Each section has its place: a row (from the strings in front to the voices at the back), a
//! direction across the hall, and a width its parts share. Higher parts sit further left
//! within a section, as violins sit left of cellos; the drum kit sits in the middle of the
//! percussion. The harp sits with the keyboards, behind the violins.

use crate::session::Section;

/// Where a section sits: depth (0 the conductor, 1 the back wall), the direction of its middle
/// in degrees (180 hard left, 90 the middle, 0 hard right), and the width its parts share.
pub fn place(section: Section) -> (f64, f64, f64) {
    match section {
        Section::Strings => (0.36, 90.0, 150.0),
        Section::Keyboards => (0.54, 140.0, 36.0),
        Section::Woodwinds => (0.54, 90.0, 50.0),
        Section::Guitars => (0.54, 40.0, 44.0),
        Section::Synths => (0.71, 128.0, 50.0),
        Section::Brass => (0.71, 60.0, 56.0),
        Section::Percussion => (0.86, 90.0, 70.0),
        Section::Voices => (1.0, 90.0, 120.0),
    }
}

/// The arc's ends, in degrees.
pub const LEFT: f64 = 172.0;
pub const RIGHT: f64 = 8.0;

/// Pan for a direction on the stage: 0 hard left, 64 the middle, 127 hard right.
pub fn pan_at(degrees: f64) -> u8 {
    (64.0 + degrees.to_radians().cos() * 63.0)
        .round()
        .clamp(0.0, 127.0) as u8
}

/// Reverb for a depth: further back sounds further away. 42 in the front row, 80 at the back.
pub fn reverb_at(depth: f64) -> u8 {
    (20.0 + 60.0 * depth).round().clamp(0.0, 127.0) as u8
}

/// A part's seat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seat {
    pub channel: u8,
    /// Degrees across the hall and depth, as drawn.
    pub degrees: f64,
    pub depth: f64,
    pub pan: u8,
    pub reverb: u8,
}

/// The section a part sits in on the stage: its usual one, except the harp, which sits with
/// the keyboards.
pub fn section_of(channel: u8, program: u8) -> Section {
    match Section::of(channel, program) {
        Section::Strings if program == 46 => Section::Keyboards,
        s => s,
    }
}

/// Seats for these parts: (channel, program, average pitch).
pub fn seats(parts: &[(u8, u8, f64)]) -> Vec<Seat> {
    let mut by: Vec<(Section, Vec<(u8, f64)>)> = Vec::new();
    for &(c, p, avg) in parts {
        let s = section_of(c, p);
        match by.iter_mut().find(|x| x.0 == s) {
            Some(x) => x.1.push((c, avg)),
            None => by.push((s, vec![(c, avg)])),
        }
    }
    let mut out = Vec::new();
    for (section, mut list) in by {
        let (depth, middle, width) = place(section);
        // Highest on the left; on a tie, the lower channel.
        list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut seat = |channel: u8, degrees: f64| {
            let degrees = degrees.clamp(RIGHT, LEFT);
            out.push(Seat {
                channel,
                degrees,
                depth,
                pan: pan_at(degrees),
                reverb: reverb_at(depth),
            });
        };
        // The drum kit in the middle of the percussion, the rest shared out either side
        // (higher ones on the left).
        if let Some(k) = list.iter().position(|x| x.0 == crate::gm::DRUM_CHANNEL) {
            let (kit, _) = list.remove(k);
            seat(kit, middle);
            let left = list.len().div_ceil(2);
            let half = width / 2.0;
            for (i, &(channel, _)) in list.iter().enumerate() {
                let (from, n, j) = if i < left {
                    (middle + half, left, i)
                } else {
                    (middle, list.len() - left, i - left)
                };
                seat(channel, from - half / n as f64 * (j as f64 + 0.5));
            }
            continue;
        }
        let each = width / list.len() as f64;
        for (i, &(channel, _)) in list.iter().enumerate() {
            seat(channel, middle + width / 2.0 - each * (i as f64 + 0.5));
        }
    }
    out.sort_by_key(|s| s.channel);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_sit_in_their_places() {
        let s = seats(&[
            (0, 48, 76.0),  // violins
            (1, 42, 50.0),  // cellos
            (2, 56, 60.0),  // trumpet
            (9, 0, 40.0),   // drums
            (4, 112, 84.0), // a bell, beside the drums
            (3, 52, 65.0),  // choir
            (5, 46, 70.0),  // harp
        ]);
        let at = |c: u8| *s.iter().find(|x| x.channel == c).unwrap();
        assert!(
            at(0).pan < 64 && at(1).pan > 64,
            "violins left, cellos right"
        );
        assert!(
            (at(9).pan as i32 - 64).abs() < 20,
            "the drums near the middle"
        );
        assert!(at(4).pan < at(9).pan, "the bell (higher) left of the drums");
        assert!(
            at(5).pan < 40 && at(5).reverb > at(0).reverb,
            "the harp left, behind"
        );
        assert!(at(0).reverb < at(2).reverb && at(2).reverb < at(9).reverb);
        assert!(at(9).reverb < at(3).reverb, "the choir at the back");
        assert_eq!(pan_at(90.0), 64);
        assert!(pan_at(LEFT) < 5 && pan_at(RIGHT) > 122);
    }
}
