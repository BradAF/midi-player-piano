// SPDX-License-Identifier: GPL-3.0-or-later
//! MIDI messages the player sends to reset and silence a device.

/// What to send before each song so instruments and effects left over from the previous song
/// don't carry over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reset {
    /// Don't reset (only silence notes).
    None,
    /// General MIDI System On.
    Gm,
    /// GM System On, then Yamaha XG System On. Devices ignore the one they don't understand.
    #[default]
    GmXg,
    /// Yamaha XG System On.
    Xg,
    /// Roland GS Reset.
    Gs,
}

impl std::str::FromStr for Reset {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" => Ok(Reset::None),
            "gm" => Ok(Reset::Gm),
            "xg" => Ok(Reset::Xg),
            "gs" => Ok(Reset::Gs),
            "gm-xg" | "gmxg" | "standard" | "default" => Ok(Reset::GmXg),
            _ => Err(format!(
                "unknown reset \"{s}\"; use gm-xg, gm, xg, gs or none"
            )),
        }
    }
}

pub const GM_SYSTEM_ON: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7];
pub const XG_SYSTEM_ON: [u8; 9] = [0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
pub const GS_RESET: [u8; 11] = [
    0xF0, 0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7,
];

/// Messages that stop every sound and reset controllers on all 16 channels.
pub fn silence_all() -> Vec<Vec<u8>> {
    let mut out = Vec::with_capacity(64);
    for ch in 0..16u8 {
        out.push(vec![0xB0 | ch, 64, 0]); // sustain pedal up
        out.push(vec![0xB0 | ch, 120, 0]); // all sound off
        out.push(vec![0xB0 | ch, 123, 0]); // all notes off
        out.push(vec![0xB0 | ch, 121, 0]); // reset all controllers
    }
    out
}

/// Messages sent before a song: silence, then the chosen reset.
pub fn reset_messages(reset: Reset) -> Vec<Vec<u8>> {
    let mut out = silence_all();
    match reset {
        Reset::None => {}
        Reset::Gm => out.push(GM_SYSTEM_ON.to_vec()),
        Reset::Xg => out.push(XG_SYSTEM_ON.to_vec()),
        Reset::GmXg => {
            out.push(GM_SYSTEM_ON.to_vec());
            out.push(XG_SYSTEM_ON.to_vec());
        }
        Reset::Gs => out.push(GS_RESET.to_vec()),
    }
    out
}

/// Keeps track of sounding notes so they can be released individually; some devices ignore
/// "all notes off".
#[derive(Clone)]
pub struct HeldNotes {
    held: [[bool; 128]; 16],
}

impl Default for HeldNotes {
    fn default() -> Self {
        HeldNotes {
            held: [[false; 128]; 16],
        }
    }
}

impl HeldNotes {
    /// Updates from an outgoing message.
    pub fn observe(&mut self, msg: &[u8]) {
        if msg.len() < 3 {
            return;
        }
        let ch = (msg[0] & 0x0F) as usize;
        let note = (msg[1] & 0x7F) as usize;
        match msg[0] & 0xF0 {
            0x90 if msg[2] > 0 => self.held[ch][note] = true,
            0x80 | 0x90 => self.held[ch][note] = false,
            _ => {}
        }
    }

    /// Note-offs for every held note, then sustain up and all notes off on every channel.
    pub fn release_all(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for (ch, notes) in self.held.iter().enumerate() {
            for (note, &on) in notes.iter().enumerate() {
                if on {
                    out.push(vec![0x80 | ch as u8, note as u8, 0]);
                }
            }
            out.push(vec![0xB0 | ch as u8, 64, 0]);
            out.push(vec![0xB0 | ch as u8, 123, 0]);
        }
        self.held = [[false; 128]; 16];
        out
    }
}

/// Number of data bytes after a channel or system-common status byte, or `None` for SysEx
/// and undefined statuses.
pub fn data_len(status: u8) -> Option<usize> {
    match status & 0xF0 {
        0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => Some(2),
        0xC0 | 0xD0 => Some(1),
        _ => match status {
            0xF1 | 0xF3 => Some(1),
            0xF2 => Some(2),
            0xF6 | 0xF8..=0xFF => Some(0),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_notes_released() {
        let mut h = HeldNotes::default();
        h.observe(&[0x93, 60, 100]);
        h.observe(&[0x93, 64, 100]);
        h.observe(&[0x93, 64, 0]); // note-on with velocity 0 is a note-off
        let out = h.release_all();
        assert!(out.contains(&vec![0x83, 60, 0]));
        assert!(!out.contains(&vec![0x83, 64, 0]));
        assert!(h.release_all().iter().all(|m| m[0] & 0xF0 == 0xB0));
    }

    #[test]
    fn reset_parses() {
        assert_eq!("XG".parse::<Reset>(), Ok(Reset::Xg));
        assert!("bogus".parse::<Reset>().is_err());
        assert!(reset_messages(Reset::GmXg).contains(&XG_SYSTEM_ON.to_vec()));
    }
}
