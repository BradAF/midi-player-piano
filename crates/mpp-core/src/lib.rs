// SPDX-License-Identifier: GPL-3.0-or-later
//! Core library for MIDI Player Piano.
//!
//! - [`song`]: load Standard MIDI Files (and MusicXML) into a timeline of messages.
//! - [`playlist`]: build playlists from files, folders, M3U and CSV.
//! - [`recorder`]: capture a keyboard's song playback (Start → Stop) into a `.mid` file.
//! - [`musicxml`]: convert MusicXML (`.musicxml`, `.xml`, `.mxl`) to MIDI.
//! - [`omr`]: recognise sheet music (PDF, photos) with an installed open-source engine.
//! - [`ports`]: find and open MIDI ports.
//! - [`channels`]: choose channels and instruments, transpose, change tempo.
//! - [`arrange`]: relax and lo-fi arrangements, and loudness normalising.
//! - [`intro`]: instant start, without a song's silent or counted lead-in.
//! - [`mix`]: each channel's level, pan, reverb and chorus, as chosen in the app.
//! - [`stage`]: the standard stage, for the `stage` rule and the orchestra view.
//! - [`perform`]: make typed-in MIDI sound as if people were playing it (pianist or live).
//! - [`transcribe`]: turn MIDI into MusicXML sheet music.
//! - [`engrave`]: print MusicXML or MIDI as PDF with MuseScore.
//! - [`settings`]: the choices that shape how a song plays (the `mpp` command's flags, or the app's buttons).
//! - [`session`]: plays a playlist and takes changes while it plays: mode, voices, output, position.
//! - [`synth`]: the built-in synthesizer (SoundFont), for playing without a MIDI device and for WAV files.
//! - [`soundfonts`]: find, install and choose SoundFonts for the synthesizer.
//! - [`convert`]: sheet music to MIDI and songs to sheet music, for the app.
//! - [`updates`]: looking for a newer release.

pub mod arrange;
pub mod channels;
pub mod config;
pub mod convert;
pub mod effects;
pub mod engrave;
pub mod gm;
pub mod intro;
pub mod messages;
pub mod mix;
pub mod musicxml;
pub mod omr;
pub mod perform;
pub mod playlist;
pub mod ports;
pub mod recorder;
pub mod session;
pub mod settings;
pub mod smf_writer;
pub mod solo;
pub mod song;
pub mod soundfonts;
pub mod stage;
pub mod synth;
pub mod transcribe;
pub mod updates;

/// Ticks per quarter note used for every MIDI file this library writes.
pub const PPQ: u16 = 480;
