// SPDX-License-Identifier: GPL-3.0-or-later
//! Plays a playlist on a background thread and takes changes while it plays: the mode (as
//! written, pianist, live, relax, lo-fi), a channel's voice, the output, the position, the
//! playlist itself. The `mpp` command and the app both play through a session.
//!
//! **Changing the mode or a voice mid-song:** the song is prepared again with the new
//! [`Settings`] (a few milliseconds) and playback continues from the same beat in the new
//! version, found through each version's [`BeatMap`](crate::song::BeatMap). Lo-fi and relax
//! change the tempo, so the same beat is at a different time.
//!
//! **Jumping** (a new mode, a new output, seeking): the sounding notes are released, every
//! channel's controllers go back to their defaults, and then the song's own state up to the new
//! position is sent again: its instruments, controllers, registered parameters (such as the
//! pitch-bend range) and pitch bend. A keyboard switched on mid-song therefore plays the right
//! instruments at once.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::channels::Voice;
use crate::config::Config;
use crate::gm;
use crate::messages::{HeldNotes, Reset, reset_messages};
use crate::playlist::Item;
use crate::ports::MidiSink;
use crate::settings::Settings;
use crate::song::Song;

/// Where the music goes, with the keyboard settings that apply to it.
pub struct Output {
    /// For display, e.g. "DGX-205" or "the built-in synth (...)".
    pub name: String,
    pub sink: Box<dyn MidiSink>,
    /// The config whose `[substitute]`, `[solo]` and `[effects]` apply to this output (empty
    /// for the built-in synth).
    pub keyboard: Config,
}

/// How a session plays.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    /// Sent before each song.
    pub reset: Reset,
    /// Silence between songs.
    pub gap: Duration,
    /// Start again after the last song.
    pub repeat: bool,
    /// Play the songs in random order, each once (the list itself stays as it is).
    pub random: bool,
    /// Playback speed: 1.0 is normal, 0.5 half speed.
    pub speed: f64,
    /// The config file: performance rules and voice names.
    pub config: Config,
    /// Start playing the first song straight away.
    pub autoplay: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        SessionOptions {
            reset: Reset::default(),
            gap: Duration::from_secs(2),
            repeat: false,
            random: false,
            speed: 1.0,
            config: Config::default(),
            autoplay: true,
        }
    }
}

/// Commands to a running session.
pub enum Command {
    /// Plays the song at this place in the list, from the start.
    Play(usize),
    TogglePause,
    Next,
    /// Restarts the song, or goes to the previous one within the first 3 seconds.
    Previous,
    /// Moves to this time in the song (µs).
    Seek(u64),
    /// Replaces the playlist. The song playing carries on (it is found in the new list by
    /// its file), and the next song is the one after it in the new list.
    SetPlaylist(Vec<Item>),
    /// A song's file has a new name (renamed on disk): the list follows it, and the song
    /// playing, if it's that one, carries on and is read from there when it's prepared again.
    Renamed {
        from: std::path::PathBuf,
        to: std::path::PathBuf,
    },
    /// New settings: the song playing switches to them at the same beat.
    SetSettings(Box<Settings>),
    /// One channel's voice (0-based channel), or `None` for the song's own.
    SetVoice(u8, Option<Voice>),
    /// Plays to another output from the same place.
    SetOutput(Box<Output>),
    SetRepeat(bool),
    SetRandom(bool),
    /// Releases every note on the output and keeps playing.
    Panic,
    /// Stops and ends the session.
    Quit,
}

/// What a session reports.
#[derive(Debug, Clone)]
pub enum Event {
    /// A song started. `info` describes it; `view` has its notes and channels.
    SongStarted {
        index: usize,
        total: usize,
        title: String,
        info: Vec<String>,
        view: Arc<SongView>,
    },
    /// The song playing was prepared again (new settings or output), from the same beat.
    SongChanged {
        info: Vec<String>,
        view: Arc<SongView>,
    },
    Position {
        position_us: u64,
        duration_us: u64,
    },
    Paused(bool),
    /// A song couldn't be loaded; the session moves on.
    SongFailed {
        index: usize,
        title: String,
        error: String,
    },
    /// New settings couldn't be used (the song plays on as before).
    SettingsFailed(String),
    OutputChanged(String),
    /// Sending to the output failed; playback stops until another output or song is chosen.
    OutputFailed(String),
    /// The end of the playlist was reached (without repeat). The session waits for commands.
    Stopped,
    /// The session ended (after [`Command::Quit`]).
    Finished,
}

/// A song's notes and channels, for drawing: falling notes, the orchestra, the channel list.
#[derive(Debug, Clone, Default)]
pub struct SongView {
    pub title: String,
    pub duration_us: u64,
    pub notes: Vec<NoteSpan>,
    pub channels: Vec<ChannelView>,
    pub beats: crate::song::BeatMap,
    /// The first time signature, if the file has one.
    pub time_signature: Option<(u8, u8)>,
    /// The performance style it's played in, if any: Live plays a piece for piano alone as
    /// Pianist (one pianist rather than a player per channel).
    pub played_as: Option<crate::perform::Style>,
}

/// One note, from start to end (µs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteSpan {
    pub channel: u8,
    pub key: u8,
    pub velocity: u8,
    pub start_us: u64,
    pub end_us: u64,
}

/// A channel that plays notes.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelView {
    /// 0-based.
    pub channel: u8,
    /// Its first instrument (as sent, so a keyboard's own voice where the config substitutes
    /// one); `None` if it never chooses one.
    pub voice: Option<Voice>,
    /// The General MIDI instrument's name, or "Drums" on channel 10.
    pub name: String,
    /// The config file's `[voices]` name for the voice, if it has one.
    pub alias: Option<String>,
    pub section: Section,
    pub notes: usize,
    /// Chosen in the channel view ([`Settings::voices`]).
    pub chosen: bool,
    /// Level, pan, reverb and chorus as the channel's first note sounds (the file's, a
    /// performance's or the mix's); `None` where nothing sets them (the output's defaults).
    pub level: Option<u8>,
    pub pan: Option<u8>,
    pub reverb: Option<u8>,
    pub chorus: Option<u8>,
    /// The file changes the level or pan later on (a fade, or a part moving across).
    pub level_moves: bool,
    pub pan_moves: bool,
    /// Which of them the mix sets ([`Settings::mix`]).
    pub mixed: crate::mix::ChannelMix,
    /// Left out by the mix: listed so it can be played again, with no notes.
    pub muted: bool,
}

/// Where an instrument sits in an orchestra (or band).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Strings,
    Woodwinds,
    Brass,
    Voices,
    Percussion,
    Keyboards,
    Guitars,
    Synths,
}

impl Section {
    /// The section for a General MIDI program on a channel.
    pub fn of(channel: u8, program: u8) -> Section {
        if channel == gm::DRUM_CHANNEL {
            return Section::Percussion;
        }
        match program {
            0..=7 | 16..=23 => Section::Keyboards,
            8..=15 | 47 | 112..=119 => Section::Percussion,
            24..=39 | 104..=108 => Section::Guitars,
            40..=46 | 48..=51 | 110 => Section::Strings,
            52..=54 => Section::Voices,
            55..=63 => Section::Brass,
            64..=79 | 109 | 111 => Section::Woodwinds,
            _ => Section::Synths,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Strings => "Strings",
            Section::Woodwinds => "Woodwinds",
            Section::Brass => "Brass",
            Section::Voices => "Voices",
            Section::Percussion => "Percussion",
            Section::Keyboards => "Keyboards",
            Section::Guitars => "Guitars and bass",
            Section::Synths => "Synths and effects",
        }
    }
}

impl SongView {
    pub fn of(
        song: &Song,
        config: &Config,
        chosen: &[Option<Voice>; 16],
        mix: &crate::mix::Mix,
    ) -> SongView {
        let mut notes = Vec::with_capacity(song.info.notes);
        // Controllers 7, 10, 91 and 93 now, and as each channel's first note sounds.
        let mut cc = [[None::<u8>; 4]; 16];
        let mut at_first: [Option<[Option<u8>; 4]>; 16] = [None; 16];
        let mut moves = [[false; 2]; 16];
        let slot = |c: u8| [7u8, 10, 91, 93].iter().position(|&x| x == c);
        let mut open: BTreeMap<(u8, u8), Vec<(u64, u8)>> = BTreeMap::new();
        let mut bank = [(0u8, 0u8); 16];
        // The instruments each channel plays (see gm::Voices).
        let mut voices = gm::Voices::<Voice>::default();
        let mut count = [0usize; 16];
        for m in &song.messages {
            let (Some(&status), Some(&d1)) = (m.msg.first(), m.msg.get(1)) else {
                continue;
            };
            let ch = status & 0x0F;
            let d2 = m.msg.get(2).copied().unwrap_or(0);
            match status & 0xF0 {
                0x90 if d2 > 0 => {
                    open.entry((ch, d1)).or_default().push((m.at_us, d2));
                    count[ch as usize] += 1;
                    at_first[ch as usize].get_or_insert(cc[ch as usize]);
                }
                0x80 | 0x90 => {
                    if let Some((start, vel)) = open
                        .get_mut(&(ch, d1))
                        .and_then(|v| (!v.is_empty()).then(|| v.remove(0)))
                    {
                        notes.push(NoteSpan {
                            channel: ch,
                            key: d1,
                            velocity: vel,
                            start_us: start,
                            end_us: m.at_us.max(start),
                        });
                    }
                }
                0xB0 if slot(d1).is_some() => {
                    let k = slot(d1).unwrap();
                    let c = ch as usize;
                    if k < 2 && at_first[c].is_some() && cc[c][k] != Some(d2) {
                        moves[c][k] = true;
                    }
                    cc[c][k] = Some(d2);
                }
                0xB0 if d1 == 0 => bank[ch as usize].0 = d2,
                0xB0 if d1 == 32 => bank[ch as usize].1 = d2,
                0xC0 => {
                    let b = bank[ch as usize];
                    let v = Voice {
                        bank: (b != (0, 0)).then_some(b),
                        program: d1,
                    };
                    voices.choose(ch, m.at_us, v);
                }
                _ => {}
            }
        }
        for ((ch, key), starts) in open {
            for (start, vel) in starts {
                notes.push(NoteSpan {
                    channel: ch,
                    key,
                    velocity: vel,
                    start_us: start,
                    end_us: song.duration_us.max(start),
                });
            }
        }
        notes.sort_by_key(|n| (n.start_us, n.channel, n.key));
        for n in &notes {
            voices.note(n.channel, n.start_us, n.end_us);
        }
        let channels = (0..16u8)
            .filter(|&c| count[c as usize] > 0 || mix.channels[c as usize].muted)
            .map(|c| {
                let v = voices.main(c);
                let program = v.map_or(0, |v| v.program);
                ChannelView {
                    channel: c,
                    voice: v,
                    name: if c == gm::DRUM_CHANNEL {
                        "Drums".to_string()
                    } else {
                        gm::name(program).to_string()
                    },
                    alias: v.and_then(|v| {
                        config
                            .voices
                            .iter()
                            .find(|(_, cv)| *cv == v)
                            .map(|(n, _)| n.clone())
                    }),
                    section: Section::of(c, program),
                    notes: count[c as usize],
                    chosen: chosen[c as usize].is_some(),
                    level: at_first[c as usize].and_then(|a| a[0]),
                    pan: at_first[c as usize].and_then(|a| a[1]),
                    reverb: at_first[c as usize].and_then(|a| a[2]),
                    chorus: at_first[c as usize].and_then(|a| a[3]),
                    level_moves: moves[c as usize][0],
                    pan_moves: moves[c as usize][1],
                    mixed: mix.channels[c as usize],
                    muted: mix.channels[c as usize].muted,
                }
            })
            .collect();
        SongView {
            title: song.title.clone(),
            duration_us: song.duration_us,
            notes,
            channels,
            beats: song.beats.clone(),
            time_signature: song.info.time_signature,
            played_as: song.info.played_as,
        }
    }
}

/// The messages that put an output in the state the song has reached by `upto` messages:
/// controllers back to their defaults, then the song's own system-exclusive messages (other
/// than resets), instruments, controllers, registered parameters and pitch bend.
pub fn chase(messages: &[crate::song::TimedMessage]) -> Vec<Vec<u8>> {
    #[derive(Default, Clone)]
    struct Channel {
        bank: (Option<u8>, Option<u8>),
        program: Option<u8>,
        cc: BTreeMap<u8, u8>,
        rpn: (u8, u8),
        nrpn_selected: bool,
        rpns: BTreeMap<(u8, u8), (Option<u8>, Option<u8>)>,
        nrpns: BTreeMap<(u8, u8), (Option<u8>, Option<u8>)>,
        bend: Option<(u8, u8)>,
        pressure: Option<u8>,
    }
    let mut chans: Vec<Channel> = vec![
        Channel {
            rpn: (127, 127),
            ..Default::default()
        };
        16
    ];
    let mut sysex = Vec::new();
    for m in messages {
        let msg = &m.msg;
        let Some(&status) = msg.first() else { continue };
        if status == 0xF0 {
            if !is_reset(msg) {
                sysex.push(msg.clone());
            }
            continue;
        }
        let c = &mut chans[(status & 0x0F) as usize];
        let d1 = msg.get(1).copied().unwrap_or(0);
        let d2 = msg.get(2).copied().unwrap_or(0);
        match status & 0xF0 {
            0xB0 => match d1 {
                0 => c.bank.0 = Some(d2),
                32 => c.bank.1 = Some(d2),
                101 => {
                    c.rpn.0 = d2;
                    c.nrpn_selected = false;
                }
                100 => {
                    c.rpn.1 = d2;
                    c.nrpn_selected = false;
                }
                99 => {
                    c.rpn.0 = d2;
                    c.nrpn_selected = true;
                }
                98 => {
                    c.rpn.1 = d2;
                    c.nrpn_selected = true;
                }
                6 | 38 if c.rpn != (127, 127) => {
                    let map = if c.nrpn_selected {
                        &mut c.nrpns
                    } else {
                        &mut c.rpns
                    };
                    let e = map.entry(c.rpn).or_default();
                    if d1 == 6 {
                        e.0 = Some(d2);
                    } else {
                        e.1 = Some(d2);
                    }
                }
                121 => c.cc.clear(),
                // Modes, and messages about sounding notes, aren't state to restore.
                120..=127 | 96 | 97 | 6 | 38 => {}
                _ => {
                    c.cc.insert(d1, d2);
                }
            },
            0xC0 => c.program = Some(d1),
            0xE0 => c.bend = Some((d1, d2)),
            0xD0 => c.pressure = Some(d1),
            _ => {}
        }
    }
    let mut out = Vec::new();
    // Defaults first: "reset all controllers" leaves volume, pan, effects and tone alone on
    // many devices, so set them explicitly.
    for ch in 0..16u8 {
        let s = 0xB0 | ch;
        out.push(vec![s, 121, 0]);
        for (cc, v) in [
            (7u8, 100u8),
            (10, 64),
            (11, 127),
            (1, 0),
            (64, 0),
            (91, 40),
            (93, 0),
            (71, 64),
            (72, 64),
            (73, 64),
            (74, 64),
        ] {
            out.push(vec![s, cc, v]);
        }
        // Pitch-bend range back to 2 semitones.
        out.extend([
            vec![s, 101, 0],
            vec![s, 100, 0],
            vec![s, 6, 2],
            vec![s, 38, 0],
            vec![s, 101, 127],
            vec![s, 100, 127],
        ]);
        out.push(vec![0xE0 | ch, 0, 64]);
    }
    out.extend(sysex);
    for (ch, c) in chans.iter().enumerate() {
        let ch = ch as u8;
        let s = 0xB0 | ch;
        if c.program.is_some() || c.bank != (None, None) {
            if let Some(msb) = c.bank.0 {
                out.push(vec![s, 0, msb]);
            }
            if let Some(lsb) = c.bank.1 {
                out.push(vec![s, 32, lsb]);
            }
        }
        if let Some(p) = c.program {
            out.push(vec![0xC0 | ch, p]);
        }
        for (&cc, &v) in &c.cc {
            out.push(vec![s, cc, v]);
        }
        for (params, (select_msb, select_lsb)) in [(&c.rpns, (101u8, 100u8)), (&c.nrpns, (99, 98))]
        {
            for (&(msb, lsb), &(coarse, fine)) in params {
                out.push(vec![s, select_msb, msb]);
                out.push(vec![s, select_lsb, lsb]);
                if let Some(v) = coarse {
                    out.push(vec![s, 6, v]);
                }
                if let Some(v) = fine {
                    out.push(vec![s, 38, v]);
                }
            }
            if !params.is_empty() {
                out.push(vec![s, 101, 127]);
                out.push(vec![s, 100, 127]);
            }
        }
        if let Some((l, m)) = c.bend {
            out.push(vec![0xE0 | ch, l, m]);
        }
        if let Some(p) = c.pressure {
            out.push(vec![0xD0 | ch, p]);
        }
    }
    out
}

/// The last GM, XG or GS reset among the messages, if any.
pub fn last_reset(messages: &[crate::song::TimedMessage]) -> Option<Vec<u8>> {
    messages
        .iter()
        .rev()
        .find(|m| is_reset(&m.msg))
        .map(|m| m.msg.clone())
}

fn is_reset(msg: &[u8]) -> bool {
    matches!(msg, [0xF0, 0x7E, _, 0x09, _, 0xF7])
        || matches!(msg, [0xF0, 0x43, d, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7] if d & 0xF0 == 0x10)
        || matches!(
            msg,
            [
                0xF0,
                0x41,
                _,
                0x42,
                0x12,
                0x40,
                0x00,
                0x7F,
                0x00,
                0x41,
                0xF7
            ]
        )
}

/// A running session.
pub struct Session {
    commands: Sender<Command>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Session {
    /// Starts a session on a new thread. Events go to `events`.
    pub fn spawn(
        output: Output,
        items: Vec<Item>,
        settings: Settings,
        options: SessionOptions,
        events: Sender<Event>,
    ) -> Session {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("mpp-session".into())
            .spawn(move || {
                let autoplay = options.autoplay && !items.is_empty();
                let mut e = Engine {
                    output,
                    rx,
                    events,
                    held: HeldNotes::default(),
                    items,
                    settings,
                    options,
                    pending: VecDeque::new(),
                    now: None,
                    history: Vec::new(),
                    played: Vec::new(),
                    output_ok: true,
                    fresh: false,
                };
                if autoplay {
                    let first = e.next_index(None).unwrap_or(0);
                    e.pending.push_back(Command::Play(first));
                }
                e.run();
                e.silence();
                let _ = e.events.send(Event::Finished);
            })
            .expect("starting the session thread");
        Session {
            commands: tx,
            thread: Mutex::new(Some(thread)),
        }
    }

    /// A way to send commands from another thread.
    pub fn commands(&self) -> Sender<Command> {
        self.commands.clone()
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.commands.send(cmd);
    }

    /// Stops, releases every note and waits for the thread to end.
    pub fn stop(self) {
        self.shutdown();
    }

    /// Stops playing, silences the output (every note released, sounds cut) and ends the
    /// session, waiting for it. For when the program is closing; later calls do nothing.
    pub fn shutdown(&self) {
        let _ = self.commands.send(Command::Quit);
        let thread = self.thread.lock().map(|mut t| t.take()).unwrap_or(None);
        if let Some(t) = thread {
            let _ = t.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The song playing.
struct Now {
    /// Its place in the list, or where it was if it was taken out of the list.
    index: usize,
    /// The entry it was started from, kept here so it still holds after the list changes.
    item: Item,
    song: Arc<Song>,
    /// The next message to send.
    cursor: usize,
    /// When the song's time 0 was (or would have been, at this speed).
    start: Instant,
    /// Where it was paused (µs into the song).
    paused: Option<u64>,
    /// Between songs (the gap after the last message), until this instant.
    ending: Option<Instant>,
    last_report: Instant,
}

struct Engine {
    output: Output,
    rx: Receiver<Command>,
    events: Sender<Event>,
    held: HeldNotes,
    items: Vec<Item>,
    settings: Settings,
    options: SessionOptions,
    /// Commands that arrived while busy, handled next.
    pending: VecDeque<Command>,
    now: Option<Now>,
    /// Songs played, in order (for "previous" in random play).
    history: Vec<usize>,
    /// Songs played in this round of random play.
    played: Vec<bool>,
    /// False after a send failed, until the output or song changes.
    output_ok: bool,
    /// The output was just reset, so the next jump sends the song's own reset too.
    fresh: bool,
}

enum Flow {
    Continue,
    Quit,
}

impl Engine {
    fn speed(&self) -> f64 {
        if self.options.speed > 0.0 {
            self.options.speed
        } else {
            1.0
        }
    }

    fn send(&mut self, msg: &[u8]) {
        if !self.output_ok {
            return;
        }
        self.held.observe(msg);
        if let Err(e) = self.output.sink.send(msg) {
            self.output_ok = false;
            let _ = self.events.send(Event::OutputFailed(e.to_string()));
            if let Some(n) = &mut self.now
                && n.paused.is_none()
            {
                n.paused = Some(song_time(n.start, self.options.speed));
            }
        }
    }

    fn silence(&mut self) {
        for m in self.held.release_all() {
            let _ = self.output.sink.send(&m);
        }
    }

    /// Waits until `target`, or until a command arrives (returned).
    fn wait(&mut self, target: Option<Instant>) -> Option<Command> {
        if let Some(c) = self.pending.pop_front() {
            return Some(c);
        }
        loop {
            let Some(target) = target else {
                return Some(self.rx.recv().unwrap_or(Command::Quit));
            };
            let now = Instant::now();
            if now >= target {
                return None;
            }
            let remaining = target - now;
            // Sleep in short steps so commands are handled promptly; spin for the last moment
            // because sleeps can overshoot by a millisecond or more.
            let step = if remaining > Duration::from_millis(2) {
                (remaining - Duration::from_millis(1)).min(Duration::from_millis(20))
            } else {
                Duration::ZERO
            };
            if step.is_zero() {
                std::hint::spin_loop();
                if let Ok(c) = self.rx.try_recv() {
                    return Some(c);
                }
            } else {
                match self.rx.recv_timeout(step) {
                    Ok(c) => return Some(c),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Some(Command::Quit),
                }
            }
        }
    }

    fn run(&mut self) {
        loop {
            // What to wait for: the next message, the end of the gap, or only commands.
            let target = match &self.now {
                Some(n) if n.paused.is_some() || !self.output_ok => None,
                Some(n) => match n.ending {
                    Some(t) => Some(t),
                    None => Some(match n.song.messages.get(n.cursor) {
                        Some(m) => at(n.start, m.at_us, self.speed()),
                        None => Instant::now(),
                    }),
                },
                None => None,
            };
            let flow = match self.wait(target) {
                Some(cmd) => self.handle(cmd),
                None => self.tick(),
            };
            if let Flow::Quit = flow {
                // Nothing left sounding: notes released, then every sound cut.
                self.silence();
                for m in crate::messages::silence_all() {
                    let _ = self.output.sink.send(&m);
                }
                return;
            }
        }
    }

    /// The time came for the next thing: a message, the end of a song, or the end of the gap.
    fn tick(&mut self) -> Flow {
        let speed = self.speed();
        let Some(n) = &mut self.now else {
            return Flow::Continue;
        };
        if n.ending.is_some() {
            return self.advance();
        }
        if let Some(m) = n.song.messages.get(n.cursor) {
            let msg = m.msg.clone();
            let at_us = m.at_us;
            n.cursor += 1;
            let report = n.last_report.elapsed() >= Duration::from_millis(100);
            if report {
                n.last_report = Instant::now();
            }
            let duration = n.song.duration_us;
            self.send(&msg);
            if report {
                let _ = self.events.send(Event::Position {
                    position_us: at_us.min(duration),
                    duration_us: duration,
                });
            }
            return Flow::Continue;
        }
        // The song is over.
        let duration = n.song.duration_us;
        n.ending = Some(Instant::now() + self.options.gap.div_f64(speed.max(0.01)));
        let _ = self.events.send(Event::Position {
            position_us: duration,
            duration_us: duration,
        });
        self.silence();
        Flow::Continue
    }

    /// The song after `from` (or the first): the next in the list, or a random one not yet
    /// played in this round. `None` at the end, unless repeating.
    fn next_index(&mut self, from: Option<usize>) -> Option<usize> {
        let n = self.items.len();
        if n == 0 {
            return None;
        }
        if !self.options.random {
            let i = from.map_or(0, |f| f + 1);
            return if i < n {
                Some(i)
            } else if self.options.repeat {
                Some(0)
            } else {
                None
            };
        }
        self.played.resize(n, false);
        let mut left: Vec<usize> = (0..n).filter(|&i| !self.played[i]).collect();
        if left.is_empty() {
            if !self.options.repeat {
                return None;
            }
            self.played = vec![false; n];
            left = (0..n).filter(|&i| Some(i) != from || n == 1).collect();
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Some(left[(splitmix(seed) % left.len() as u64) as usize])
    }

    /// Goes to the next song.
    fn advance(&mut self) -> Flow {
        let from = self.now.as_ref().map(|n| n.index);
        match self.next_index(from) {
            Some(i) => self.start_song(i),
            None => {
                self.silence();
                self.now = None;
                self.played.clear();
                let _ = self.events.send(Event::Stopped);
                Flow::Continue
            }
        }
    }

    fn load(&self, item: &Item) -> anyhow::Result<Song> {
        let (options, _) = self
            .settings
            .load_options(&self.options.config, self.output.keyboard.clone())?;
        let mut song = Song::load(&item.path, &options)?;
        if let Some(t) = &item.title {
            song.title = t.clone();
        }
        Ok(song)
    }

    fn info(&self, item: &Item, song: &Song) -> Vec<String> {
        let mut lines: Vec<String> = item
            .path
            .file_name()
            .map(|n| format!("File: {}", n.to_string_lossy()))
            .into_iter()
            .collect();
        lines.extend(song.info.describe(song.duration_us));
        lines
    }

    fn view(&self, song: &Song) -> Arc<SongView> {
        Arc::new(SongView::of(
            song,
            &self.options.config,
            &self.settings.voices,
            &self.settings.mix,
        ))
    }

    /// Starts a song from the beginning, trying the next ones if it can't be loaded.
    fn start_song(&mut self, first: usize) -> Flow {
        self.silence();
        self.output_ok = true;
        // A mix and a kept performance belong to the song they were made for: restarting it
        // keeps them; another song starts without them.
        if self.now.as_ref().map(|n| n.index) != Some(first) {
            self.settings.for_next_song();
        }
        let mut index = first;
        let mut failures = 0;
        let song = loop {
            if index >= self.items.len() {
                self.now = None;
                let _ = self.events.send(Event::Stopped);
                return Flow::Continue;
            }
            self.mark_played(index);
            match self.load(&self.items[index]) {
                Ok(s) => break s,
                Err(e) => {
                    let _ = self.events.send(Event::SongFailed {
                        index,
                        title: self.items[index].display_title(),
                        error: format!("{e:#}"),
                    });
                    failures += 1;
                    let next = if failures >= self.items.len() {
                        None
                    } else {
                        self.next_index(Some(index))
                    };
                    match next {
                        Some(i) => index = i,
                        None => {
                            self.now = None;
                            let _ = self.events.send(Event::Stopped);
                            return Flow::Continue;
                        }
                    }
                }
            }
        };
        self.history.push(index);
        let _ = self.events.send(Event::SongStarted {
            index,
            total: self.items.len(),
            title: song.title.clone(),
            info: self.info(&self.items[index], &song),
            view: self.view(&song),
        });
        for m in reset_messages(self.options.reset) {
            self.send(&m);
        }
        let _ = self.output.sink.set_gain_db(song.info.makeup_db);
        // XG and GM resets take up to about 100 ms; notes sent sooner can be lost.
        let settle = if self.options.reset != Reset::None {
            Duration::from_millis(250)
        } else {
            Duration::ZERO
        };
        let until = Instant::now() + settle;
        // Commands that arrive meanwhile are handled once the song is under way. They're set
        // aside, not put straight back: `wait` hands back what's pending first, so that would
        // take the same command again, forever.
        let mut later = Vec::new();
        while let Some(c) = self.wait(Some(until)) {
            match c {
                Command::Quit => return Flow::Quit,
                other => later.push(other),
            }
        }
        self.pending.extend(later);
        let duration_us = song.duration_us;
        self.now = Some(Now {
            index,
            item: self.items[index].clone(),
            song: Arc::new(song),
            cursor: 0,
            start: Instant::now(),
            paused: None,
            ending: None,
            last_report: Instant::now(),
        });
        // The song's clock starts now, after the reset has settled: say so, so a picture
        // following along starts here rather than when the song was announced.
        let _ = self.events.send(Event::Position {
            position_us: 0,
            duration_us,
        });
        Flow::Continue
    }

    fn mark_played(&mut self, index: usize) {
        self.played.resize(self.items.len(), false);
        if let Some(p) = self.played.get_mut(index) {
            *p = true;
        }
    }

    /// Moves to `to_us` in `song` (the one playing, or a new version of it), restoring its
    /// instruments and controllers up to there.
    ///
    /// After the output was reset (`self.fresh`), the song's own last reset is sent first,
    /// since it can change how the device reads what follows: after a GS reset, a Yamaha XG
    /// keyboard keeps channel 10 on drums whatever bank the song chooses; without it, bank 0
    /// there means an ordinary instrument.
    fn jump(&mut self, song: Option<Arc<Song>>, to_us: u64) {
        self.silence();
        let speed = self.speed();
        let fresh = std::mem::take(&mut self.fresh);
        let Some(n) = &mut self.now else { return };
        if let Some(s) = song {
            n.song = s;
        }
        let to_us = to_us.min(n.song.duration_us);
        n.cursor = n.song.messages.partition_point(|m| m.at_us < to_us);
        n.ending = None;
        if n.paused.is_some() {
            n.paused = Some(to_us);
        }
        let state = chase(&n.song.messages[..n.cursor]);
        let reset = if fresh {
            last_reset(&n.song.messages[..n.cursor])
        } else {
            None
        };
        if let Some(r) = reset {
            self.send(&r);
            // Resets take up to about 100 ms; notes sent sooner can be lost.
            std::thread::sleep(Duration::from_millis(150));
        }
        if let Some(n) = &mut self.now {
            n.start = at_back(Instant::now(), to_us, speed);
        }
        for m in state {
            self.send(&m);
        }
    }

    /// Where the song is now (µs): by the clock, but not past the next message still to send,
    /// so a note that came due while a command was being handled (or the thread woke late)
    /// isn't skipped when playing continues from here.
    fn position(&self) -> Option<u64> {
        let n = self.now.as_ref()?;
        Some(match (n.paused, n.ending) {
            (Some(p), _) => p,
            (None, Some(_)) => n.song.duration_us,
            (None, None) => {
                let next = n.song.messages.get(n.cursor).map_or(u64::MAX, |m| m.at_us);
                song_time(n.start, self.speed())
                    .min(next)
                    .min(n.song.duration_us)
            }
        })
    }

    /// Prepares the song playing again (new settings or output) and continues from the same
    /// beat. Returns false, keeping the old version, if it can't be prepared.
    fn reprepare(&mut self) -> bool {
        let Some(n) = &self.now else { return true };
        let item = n.item.clone();
        let old = n.song.clone();
        let pos = self.position().unwrap_or(0);
        match self.load(&item) {
            Ok(song) => {
                let beat = old.beats.beat_at(pos);
                let to = if pos >= old.duration_us {
                    song.duration_us
                } else {
                    song.beats.us_at(beat)
                };
                let info = self.info(&item, &song);
                let view = self.view(&song);
                let _ = self.output.sink.set_gain_db(song.info.makeup_db);
                self.jump(Some(Arc::new(song)), to);
                let _ = self.events.send(Event::SongChanged { info, view });
                true
            }
            Err(e) => {
                let _ = self.events.send(Event::SettingsFailed(format!("{e:#}")));
                false
            }
        }
    }

    fn handle(&mut self, cmd: Command) -> Flow {
        match cmd {
            Command::Quit => return Flow::Quit,
            Command::Play(i) => {
                if i < self.items.len() {
                    return self.start_song(i);
                }
            }
            Command::Next => {
                if self.now.is_some() || !self.items.is_empty() {
                    return self.advance();
                }
            }
            Command::Previous => {
                let into = self.position().unwrap_or(0);
                if let Some(n) = &self.now
                    && into > 3_000_000
                    && n.ending.is_none()
                {
                    let i = n.index;
                    return self.start_song(i);
                }
                // The song before this one: in the history (random play), else in the list.
                let prev = if self.options.random {
                    self.history.pop();
                    let p = self.history.pop();
                    if let Some(i) = p {
                        // It will be added again when it starts.
                        if let Some(x) = self.played.get_mut(i) {
                            *x = false;
                        }
                    }
                    p
                } else {
                    self.now.as_ref().map(|n| n.index.saturating_sub(1))
                };
                if let Some(i) = prev.or(self.now.as_ref().map(|n| n.index)) {
                    return self.start_song(i);
                }
            }
            Command::TogglePause => {
                let speed = self.speed();
                let pos = self.position();
                if let (Some(n), Some(pos)) = (&mut self.now, pos) {
                    if n.ending.is_some() {
                        return Flow::Continue;
                    }
                    match n.paused {
                        None => {
                            n.paused = Some(pos);
                            self.silence();
                            let _ = self.events.send(Event::Paused(true));
                        }
                        Some(p) => {
                            n.paused = None;
                            n.start = at_back(Instant::now(), p, speed);
                            self.output_ok = true;
                            let _ = self.events.send(Event::Paused(false));
                        }
                    }
                }
            }
            Command::Seek(us) => {
                if self.now.is_some() {
                    self.jump(None, us);
                    if let Some(n) = &self.now {
                        let _ = self.events.send(Event::Position {
                            position_us: us.min(n.song.duration_us),
                            duration_us: n.song.duration_us,
                        });
                    }
                }
            }
            Command::SetPlaylist(items) => {
                if let Some(n) = &mut self.now {
                    // The playing song may have been taken out of the list already (it was
                    // cleared, say), so it's found by its own path, not by its old place.
                    let path = &n.item.path;
                    // A file listed twice: the copy nearest its old place.
                    let found = items
                        .iter()
                        .enumerate()
                        .filter(|(_, i)| &i.path == path)
                        .min_by_key(|(i, _)| i.abs_diff(n.index))
                        .map(|(i, _)| i);
                    match found {
                        Some(i) => n.index = i,
                        // Gone from the list: the next song is the one now at its place.
                        None => {
                            n.index = n.index.saturating_sub(1).min(items.len().saturating_sub(1))
                        }
                    }
                }
                self.items = items;
                self.history.clear();
                self.played = vec![false; self.items.len()];
                if let Some(n) = &self.now {
                    self.history.push(n.index);
                    let i = n.index;
                    self.mark_played(i);
                }
            }
            Command::Renamed { from, to } => {
                for i in self.items.iter_mut().filter(|i| i.path == from) {
                    i.path = to.clone();
                }
                if let Some(n) = &mut self.now
                    && n.item.path == from
                {
                    n.item.path = to;
                }
            }
            Command::SetSettings(s) => {
                let old = std::mem::replace(&mut self.settings, *s);
                if let Err(e) = self
                    .settings
                    .load_options(&self.options.config, self.output.keyboard.clone())
                {
                    self.settings = old;
                    let _ = self.events.send(Event::SettingsFailed(format!("{e:#}")));
                } else if !self.reprepare() {
                    self.settings = old;
                }
            }
            Command::SetVoice(ch, v) => {
                if ch < 16 {
                    let old = self.settings.voices[ch as usize];
                    self.settings.voices[ch as usize] = v;
                    if !self.reprepare() {
                        self.settings.voices[ch as usize] = old;
                    }
                }
            }
            Command::SetOutput(o) => {
                self.silence();
                self.output = *o;
                self.held = HeldNotes::default();
                self.output_ok = true;
                let _ = self
                    .events
                    .send(Event::OutputChanged(self.output.name.clone()));
                if self.now.is_some() {
                    let began = Instant::now();
                    for m in reset_messages(self.options.reset) {
                        self.send(&m);
                    }
                    if self.options.reset != Reset::None {
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    // The time spent resetting isn't time in the song.
                    if let Some(n) = &mut self.now
                        && n.paused.is_none()
                    {
                        n.start += began.elapsed();
                    }
                    self.fresh = true;
                    // The new output's keyboard settings may differ (the synth has none).
                    if !self.reprepare() {
                        let pos = self.position().unwrap_or(0);
                        self.jump(None, pos);
                    }
                }
            }
            Command::SetRepeat(r) => self.options.repeat = r,
            Command::SetRandom(r) => self.options.random = r,
            Command::Panic => {
                for m in crate::messages::silence_all() {
                    let _ = self.output.sink.send(&m);
                }
                self.held = HeldNotes::default();
            }
        }
        Flow::Continue
    }
}

/// When a song time (µs) plays, given when the song started.
fn at(start: Instant, us: u64, speed: f64) -> Instant {
    start + Duration::from_secs_f64(us as f64 / 1e6 / speed)
}

/// When the song must have started for `us` to be playing at `now`.
fn at_back(now: Instant, us: u64, speed: f64) -> Instant {
    let back = Duration::from_secs_f64(us as f64 / 1e6 / speed);
    now.checked_sub(back).unwrap_or(now)
}

/// The song time now (µs), given when it started.
fn song_time(start: Instant, speed: f64) -> u64 {
    (start.elapsed().as_secs_f64() * 1e6 * if speed > 0.0 { speed } else { 1.0 }) as u64
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{MemorySink, Sent};
    use crate::smf_writer::{EventKind, Track, sort_track, write};
    use crate::song::TimedMessage;

    /// A song at 600 BPM (100 ms a beat) with a note on every beat, keys from 40 up, on
    /// channel 1 with a program change and a pitch-bend range of 12.
    fn song(dir: &std::path::Path, name: &str, beats: u64) -> std::path::PathBuf {
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(600.0));
        t.push(0, EventKind::Channel(vec![0xC0, 5]));
        for m in [[0xB0, 101, 0], [0xB0, 100, 0], [0xB0, 6, 12]] {
            t.push(0, EventKind::Channel(m.to_vec()));
        }
        for b in 0..beats {
            t.push(b * 480, EventKind::Channel(vec![0x90, 40 + b as u8, 100]));
            t.push(
                b * 480 + 240,
                EventKind::Channel(vec![0x80, 40 + b as u8, 0]),
            );
        }
        sort_track(&mut t, true);
        let p = dir.join(name);
        std::fs::write(&p, write(&[t], 480)).unwrap();
        p
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mpp-session-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn output(sink: &MemorySink) -> Output {
        Output {
            name: "test".into(),
            sink: Box::new(sink.clone()),
            keyboard: Config::default(),
        }
    }

    fn quick() -> SessionOptions {
        SessionOptions {
            reset: Reset::None,
            gap: Duration::from_millis(10),
            ..Default::default()
        }
    }

    fn items(paths: &[&std::path::PathBuf]) -> Vec<Item> {
        paths
            .iter()
            .map(|p| Item {
                path: p.to_path_buf(),
                title: None,
            })
            .collect()
    }

    fn wait_for(rx: &Receiver<Event>, what: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        while let Ok(e) = rx.recv_timeout(Duration::from_secs(5)) {
            let done = what(&e);
            seen.push(e);
            if done {
                return seen;
            }
        }
        panic!("timed out; saw {seen:?}");
    }

    fn note_ons(sent: &[Sent]) -> Vec<(Instant, u8)> {
        sent.iter()
            .filter(|(_, m)| m[0] & 0xF0 == 0x90 && m[2] > 0)
            .map(|(t, m)| (*t, m[1]))
            .collect()
    }

    #[test]
    fn plays_a_playlist_in_time_skipping_bad_files_then_stops() {
        let d = dir("list");
        let a = song(&d, "a.mid", 2);
        let bad = d.join("bad.mid");
        std::fs::write(&bad, b"garbage").unwrap();
        let b = song(&d, "b.mid", 1);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a, &bad, &b]),
            Settings::default(),
            quick(),
            tx,
        );
        let events = wait_for(&rx, |e| matches!(e, Event::Stopped));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::SongFailed { index: 1, .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::SongStarted { info, .. } if info[0] == "File: a.mid"))
        );
        let notes = note_ons(&sink.0.lock().unwrap());
        assert_eq!(notes.iter().map(|n| n.1).collect::<Vec<_>>(), [40, 41, 40]);
        about(notes[1].0 - notes[0].0, 100, "a beat");
        // Still alive after the end: playing again works.
        s.send(Command::Play(2));
        wait_for(&rx, |e| matches!(e, Event::Stopped));
        assert_eq!(note_ons(&sink.0.lock().unwrap()).len(), 4);
        s.stop();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Checks that `took` is about `ms` milliseconds: within a few ms here, more loosely on
    /// shared CI machines (GitHub sets `CI`), where a thread can wake 70 ms late.
    fn about(took: Duration, ms: u64, what: &str) {
        let (early, late) = if std::env::var_os("CI").is_some() {
            (40, 80)
        } else {
            (5, 15)
        };
        assert!(
            took >= Duration::from_millis(ms - early) && took <= Duration::from_millis(ms + late),
            "{what} took {took:?}, expected about {ms} ms"
        );
    }

    #[test]
    fn a_song_renamed_while_playing_is_read_from_its_new_name() {
        let d = dir("renamed");
        let x = song(&d, "x.mid", 12);
        let a = song(&d, "a.mid", 12);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&x, &a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        s.send(Command::Play(1));
        wait_for(&rx, |e| matches!(e, Event::SongStarted { index: 1, .. }));
        let b = d.join("b.mid");
        std::fs::rename(&a, &b).unwrap();
        s.send(Command::Renamed {
            from: a.clone(),
            to: b.clone(),
        });
        s.send(Command::SetPlaylist(items(&[&x, &b])));
        // Prepared again from the file, now under its new name.
        s.send(Command::SetSettings(Box::new(Settings {
            tempo: Some(300.0),
            ..Default::default()
        })));
        let events = wait_for(&rx, |e| {
            matches!(e, Event::SongChanged { .. } | Event::SettingsFailed(_))
        });
        assert!(
            matches!(events.last(), Some(Event::SongChanged { info, .. }) if info[0] == "File: b.mid"),
            "{:?}",
            events
                .last()
                .map(|e| format!("{e:?}").chars().take(200).collect::<String>())
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_list_cleared_and_refilled_while_playing_keeps_the_engine_going() {
        let d = dir("refilled");
        let a = song(&d, "a.mid", 60);
        let b = song(&d, "b.mid", 12);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { index: 0, .. }));
        // Clear, then add the folder again (now with more in it), as the window does.
        s.send(Command::SetPlaylist(Vec::new()));
        s.send(Command::SetPlaylist(items(&[&b, &a])));
        s.send(Command::TogglePause);
        wait_for(&rx, |e| matches!(e, Event::Paused(true)));
        s.send(Command::TogglePause);
        wait_for(&rx, |e| matches!(e, Event::Paused(false)));
        // Settings still reach the song playing, found at its new place.
        s.send(Command::SetSettings(Box::new(Settings {
            tempo: Some(300.0),
            ..Default::default()
        })));
        let events = wait_for(&rx, |e| {
            matches!(e, Event::SongChanged { .. } | Event::SettingsFailed(_))
        });
        assert!(
            matches!(events.last(), Some(Event::SongChanged { info, .. }) if info[0] == "File: a.mid")
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn new_settings_continue_from_the_same_beat() {
        let d = dir("settings");
        let a = song(&d, "a.mid", 12);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        std::thread::sleep(Duration::from_millis(350));
        // Half the tempo: each beat now takes 200 ms.
        s.send(Command::SetSettings(Box::new(Settings {
            tempo: Some(300.0),
            ..Default::default()
        })));
        wait_for(&rx, |e| matches!(e, Event::SongChanged { .. }));
        wait_for(&rx, |e| matches!(e, Event::Stopped));
        let notes = note_ons(&sink.0.lock().unwrap());
        let keys: Vec<u8> = notes.iter().map(|n| n.1).collect();
        // Every beat once, in order: nothing repeated or skipped at the switch.
        assert_eq!(keys, (40..52).collect::<Vec<u8>>());
        // The last four beats, all after the switch, averaged (one late note moves two gaps).
        about(
            (notes[11].0 - notes[7].0) / 4,
            200,
            "after the switch, a beat",
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_new_output_gets_the_song_s_instruments_and_controllers_first() {
        let d = dir("output");
        let a = song(&d, "a.mid", 8);
        let first = MemorySink::default();
        let second = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&first),
            items(&[&a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        std::thread::sleep(Duration::from_millis(250));
        s.send(Command::SetOutput(Box::new(output(&second))));
        wait_for(&rx, |e| matches!(e, Event::Stopped));
        let got = second.0.lock().unwrap().clone();
        let first_note = got
            .iter()
            .position(|(_, m)| m[0] == 0x90 && m[2] > 0)
            .unwrap();
        let before: Vec<&Vec<u8>> = got[..first_note].iter().map(|(_, m)| m).collect();
        assert!(before.contains(&&vec![0xC0, 5]), "the program");
        let range = before.windows(3).any(|w| {
            w[0] == &vec![0xB0, 101, 0] && w[1] == &vec![0xB0, 100, 0] && w[2] == &vec![0xB0, 6, 12]
        });
        assert!(range, "the pitch-bend range");
        // The old output was left with nothing sounding.
        let old = first.0.lock().unwrap().clone();
        let mut held = HeldNotes::default();
        for (_, m) in &old {
            held.observe(m);
        }
        assert!(
            !held.release_all().iter().any(|m| m[0] & 0xF0 == 0x80),
            "no stuck notes"
        );
        // The new output carried on from where the old one was.
        let keys: Vec<u8> = note_ons(&old)
            .into_iter()
            .chain(note_ons(&got))
            .map(|n| n.1)
            .collect();
        assert_eq!(keys.first(), Some(&40));
        assert_eq!(keys.last(), Some(&47));
        assert!(
            keys.windows(2).all(|w| w[1] == w[0] + 1 || w[1] == w[0]),
            "{keys:?}"
        );
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn live_says_when_it_plays_a_piano_piece_as_pianist() {
        let d = dir("played-as");
        let piano = song(&d, "piano.mid", 4); // an electric piano alone
        // A violin and the piano: an ensemble.
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(600.0));
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0xC1, 40]));
        for b in 0..4u64 {
            for (st, k) in [(0x90u8, 48u8), (0x91, 76)] {
                t.push(b * 480, EventKind::Channel(vec![st, k, 90]));
                t.push(b * 480 + 400, EventKind::Channel(vec![st - 0x10, k, 0]));
            }
        }
        sort_track(&mut t, true);
        let band = d.join("band.mid");
        std::fs::write(&band, write(&[t], 480)).unwrap();
        let live = Settings {
            live: Some("normal".into()),
            ..Default::default()
        };
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let _s = Session::spawn(output(&sink), items(&[&piano, &band]), live, quick(), tx);
        let played: Vec<_> = wait_for(&rx, |e| matches!(e, Event::Stopped))
            .into_iter()
            .filter_map(|e| match e {
                Event::SongStarted { view, .. } => Some(view.played_as),
                _ => None,
            })
            .collect();
        use crate::perform::Style;
        assert_eq!(played, vec![Some(Style::Pianist), Some(Style::Live)]);
        // As written, nobody performs.
        let (tx, rx) = mpsc::channel();
        let _s = Session::spawn(
            output(&sink),
            items(&[&piano]),
            Settings::default(),
            quick(),
            tx,
        );
        let started = wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        let Some(Event::SongStarted { view, .. }) = started.last() else {
            unreachable!()
        };
        assert_eq!(view.played_as, None);
    }

    #[test]
    fn the_song_s_clock_starting_is_reported_after_the_reset_settles() {
        let d = dir("clock");
        let a = song(&d, "a.mid", 2);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let _s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            SessionOptions {
                reset: Reset::GmXg,
                ..quick()
            },
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        let announced = Instant::now();
        let first = wait_for(&rx, |e| matches!(e, Event::Position { .. }));
        let waited = announced.elapsed();
        assert!(
            matches!(first.last(), Some(Event::Position { position_us: 0, .. })),
            "{first:?}"
        );
        assert!(
            waited >= Duration::from_millis(200),
            "position 0 comes once the reset has settled, not with the announcement: {waited:?}"
        );
    }

    #[test]
    fn stopping_mid_song_leaves_nothing_sounding() {
        // Closing the app while a song plays used to leave a note sounding on the keyboard.
        let d = dir("shutdown");
        let a = song(&d, "a.mid", 100);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(
            &rx,
            |e| matches!(e, Event::Position { position_us, .. } if *position_us > 300_000),
        );
        s.shutdown();
        let sent: Vec<Vec<u8>> = sink.0.lock().unwrap().iter().map(|m| m.1.clone()).collect();
        let mut held = std::collections::HashSet::new();
        for m in &sent {
            match (m[0] & 0xF0, m.get(2)) {
                (0x90, Some(&v)) if v > 0 => {
                    held.insert((m[0] & 0x0F, m[1]));
                }
                (0x80 | 0x90, _) => {
                    held.remove(&(m[0] & 0x0F, m[1]));
                }
                _ => {}
            }
        }
        assert!(held.is_empty(), "notes left on: {held:?}");
        // After the last note: every channel's sound cut.
        let last_note = sent.iter().rposition(|m| m[0] & 0xF0 == 0x90).unwrap();
        let tail = &sent[last_note..];
        assert!(
            (0..16u8).all(|c| tail.iter().any(|m| m[0] == 0xB0 | c && m[1] == 120)),
            "every sound cut at the end"
        );
        s.shutdown(); // a second time does nothing
    }

    #[test]
    fn a_change_made_as_a_song_starts_is_handled_once_it_plays() {
        // After a reset the song waits a moment for the device to settle; a change made then
        // used to be taken again and again, and the player froze.
        let d = dir("settle");
        let a = song(&d, "a.mid", 2);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            SessionOptions {
                reset: Reset::GmXg,
                ..quick()
            },
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        s.send(Command::SetVoice(0, Some(Voice::gm(40))));
        let changed = wait_for(&rx, |e| matches!(e, Event::SongChanged { .. }));
        let Some(Event::SongChanged { view, .. }) = changed.last() else {
            unreachable!()
        };
        assert_eq!(view.channels[0].voice, Some(Voice::gm(40)));
        wait_for(&rx, |e| matches!(e, Event::Stopped));
    }

    #[test]
    fn a_new_output_hears_the_song_s_own_reset_before_its_drum_kit() {
        // A GS file: GS reset, then the drum channel on bank 0, program 16 (Power kit). A
        // Yamaha keyboard keeps channel 10 on drums after the GS reset; without it, bank 0
        // there is an ordinary instrument.
        let d = dir("gs");
        let mut t = Track::default();
        t.push(0, EventKind::tempo_bpm(600.0));
        t.push(0, EventKind::SysEx(crate::messages::GS_RESET.to_vec()));
        for m in [[0xB9u8, 0, 0], [0xB9, 32, 0]] {
            t.push(10, EventKind::Channel(m.to_vec()));
        }
        t.push(10, EventKind::Channel(vec![0xC9, 16]));
        for b in 0..8u64 {
            t.push(480 + b * 480, EventKind::Channel(vec![0x99, 36, 100]));
            t.push(480 + b * 480 + 100, EventKind::Channel(vec![0x89, 36, 0]));
        }
        sort_track(&mut t, true);
        let a = d.join("gs.mid");
        std::fs::write(&a, write(&[t], 480)).unwrap();
        let first = MemorySink::default();
        let second = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&first),
            items(&[&a]),
            Settings::default(),
            SessionOptions {
                reset: Reset::GmXg,
                ..quick()
            },
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        std::thread::sleep(Duration::from_millis(450));
        // A new mode on the same output: no reset (the output is still in the song's mode).
        s.send(Command::SetSettings(Box::new(Settings {
            transpose: 0,
            ..Default::default()
        })));
        wait_for(&rx, |e| matches!(e, Event::SongChanged { .. }));
        let gs = crate::messages::GS_RESET.to_vec();
        assert_eq!(
            first
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, m)| *m == gs)
                .count(),
            1,
            "only the song's own, at its start"
        );
        // A new output: our reset, then the song's GS reset, then the kit.
        s.send(Command::SetOutput(Box::new(output(&second))));
        wait_for(&rx, |e| matches!(e, Event::Stopped));
        let got: Vec<Vec<u8>> = second
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(_, m)| m.clone())
            .collect();
        let xg = got
            .iter()
            .position(|m| *m == crate::messages::XG_SYSTEM_ON.to_vec())
            .unwrap();
        let gs_at = got
            .iter()
            .position(|m| *m == gs)
            .expect("the song's GS reset");
        let kit = got.iter().position(|m| *m == vec![0xC9, 16]).unwrap();
        assert!(xg < gs_at && gs_at < kit, "{xg} < {gs_at} < {kit}");
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn seeking_and_choosing_a_voice_mid_song() {
        let d = dir("seek");
        let a = song(&d, "a.mid", 30);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        std::thread::sleep(Duration::from_millis(120));
        s.send(Command::Seek(2_500_000)); // beat 25
        s.send(Command::SetVoice(0, Some(Voice::gm(40))));
        let changed = wait_for(&rx, |e| matches!(e, Event::SongChanged { .. }));
        let Some(Event::SongChanged { view, .. }) = changed.last() else {
            unreachable!()
        };
        assert_eq!(view.channels[0].voice, Some(Voice::gm(40)));
        assert!(view.channels[0].chosen);
        assert_eq!(view.channels[0].section, Section::Strings);
        wait_for(&rx, |e| matches!(e, Event::Stopped));
        let sent = sink.0.lock().unwrap().clone();
        let keys: Vec<u8> = note_ons(&sent).into_iter().map(|n| n.1).collect();
        assert_eq!(keys.first(), Some(&40));
        assert!(keys.ends_with(&[66, 67, 68, 69]), "{keys:?}");
        assert!(!keys.contains(&55), "skipped the middle");
        let violin = sent.iter().position(|(_, m)| m == &vec![0xC0, 40]).unwrap();
        let key66 = sent
            .iter()
            .position(|(_, m)| m == &vec![0x90, 66, 100])
            .unwrap();
        assert!(violin < key66, "the violin before the next note");
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pause_releases_notes_and_resumes_where_it_was() {
        let d = dir("pause");
        let a = song(&d, "a.mid", 6);
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&[&a]),
            Settings::default(),
            quick(),
            tx,
        );
        wait_for(&rx, |e| matches!(e, Event::SongStarted { .. }));
        std::thread::sleep(Duration::from_millis(220));
        s.send(Command::TogglePause);
        wait_for(&rx, |e| matches!(e, Event::Paused(true)));
        // Nothing plays while paused. (How many notes played before the pause depends on how
        // promptly the threads ran, so that isn't checked: on a busy CI machine it varies.)
        let paused = note_ons(&sink.0.lock().unwrap()).len();
        assert!((1..6).contains(&paused), "{paused} notes before the pause");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(note_ons(&sink.0.lock().unwrap()).len(), paused);
        s.send(Command::TogglePause);
        wait_for(&rx, |e| matches!(e, Event::Stopped));
        let keys: Vec<u8> = note_ons(&sink.0.lock().unwrap())
            .into_iter()
            .map(|n| n.1)
            .collect();
        assert_eq!(keys, [40, 41, 42, 43, 44, 45]);
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn random_play_plays_each_song_once() {
        let d = dir("random");
        let paths: Vec<_> = (0..5).map(|i| song(&d, &format!("{i}.mid"), 1)).collect();
        let sink = MemorySink::default();
        let (tx, rx) = mpsc::channel();
        let s = Session::spawn(
            output(&sink),
            items(&paths.iter().collect::<Vec<_>>()),
            Settings::default(),
            SessionOptions {
                random: true,
                gap: Duration::ZERO,
                ..quick()
            },
            tx,
        );
        let events = wait_for(&rx, |e| matches!(e, Event::Stopped));
        let mut order: Vec<usize> = events
            .iter()
            .filter_map(|e| match e {
                Event::SongStarted { index, .. } => Some(*index),
                _ => None,
            })
            .collect();
        order.sort_unstable();
        assert_eq!(order, [0, 1, 2, 3, 4]);
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn chase_restores_instruments_controllers_and_parameters_but_not_resets() {
        let m = |at_us, msg: &[u8]| TimedMessage {
            at_us,
            msg: msg.to_vec(),
        };
        let msgs = [
            m(0, &crate::messages::GM_SYSTEM_ON),
            m(0, &[0xF0, 0x43, 0x10, 0x4C, 0x02, 0x01, 0x00, 0x01, 0xF7]),
            m(0, &[0xB1, 0, 1]),
            m(0, &[0xB1, 32, 0]),
            m(0, &[0xC1, 0]),
            m(0, &[0xB1, 7, 90]),
            m(5, &[0xB1, 7, 70]),
            m(5, &[0xB1, 101, 0]),
            m(5, &[0xB1, 100, 0]),
            m(5, &[0xB1, 6, 12]),
            m(6, &[0x91, 60, 100]),
            m(7, &[0xE1, 0, 80]),
        ];
        let out = chase(&msgs);
        assert!(!out.contains(&crate::messages::GM_SYSTEM_ON.to_vec()));
        let tail = &out[out.iter().position(|m| m[0] == 0xF0).unwrap()..];
        assert_eq!(
            tail[0],
            vec![0xF0, 0x43, 0x10, 0x4C, 0x02, 0x01, 0x00, 0x01, 0xF7]
        );
        assert_eq!(
            &tail[1..10],
            &[
                vec![0xB1, 0, 1],
                vec![0xB1, 32, 0],
                vec![0xC1, 0],
                vec![0xB1, 7, 70],
                vec![0xB1, 101, 0],
                vec![0xB1, 100, 0],
                vec![0xB1, 6, 12],
                vec![0xB1, 101, 127],
                vec![0xB1, 100, 127],
            ]
        );
        assert_eq!(tail[10], vec![0xE1, 0, 80]);
        assert!(!out.iter().any(|m| m[0] == 0x91), "no notes");
        // Defaults come first, for every channel: brightness back to 64, for example.
        assert!(out[..out.len() - tail.len()].contains(&vec![0xB5, 74, 64]));
    }

    #[test]
    fn sections_follow_the_instrument() {
        assert_eq!(Section::of(0, 0), Section::Keyboards);
        assert_eq!(Section::of(0, 40), Section::Strings);
        assert_eq!(Section::of(0, 56), Section::Brass);
        assert_eq!(Section::of(0, 73), Section::Woodwinds);
        assert_eq!(Section::of(0, 52), Section::Voices);
        assert_eq!(Section::of(0, 33), Section::Guitars);
        assert_eq!(Section::of(9, 0), Section::Percussion);
        assert_eq!(Section::of(0, 47), Section::Percussion);
    }
}
