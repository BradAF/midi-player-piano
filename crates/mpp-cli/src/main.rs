// SPDX-License-Identifier: GPL-3.0-or-later
//! `mpp`: MIDI Player Piano on the command line.

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mpp_core::channels::{Voice, parse_voice};
use mpp_core::config::Config;
use mpp_core::messages::Reset;
use mpp_core::musicxml::ConvertOptions;
use mpp_core::omr::{self, Engine};
use mpp_core::playlist::{self, Item};
use mpp_core::ports::MidiSink;
use mpp_core::recorder::{Recorder, RecorderOptions, Status};
use mpp_core::session::{Command as SessionCommand, Event, Session, SessionOptions};
use mpp_core::settings::Settings;
use mpp_core::song::{LoadOptions, Song, format_time};
use mpp_core::transcribe::TranscribeOptions;
use mpp_core::{gm, ports, soundfonts, synth};

#[derive(Parser)]
#[command(
    name = "mpp",
    version = mpp_core::updates::CURRENT,
    about = "MIDI Player Piano: play MIDI files and sheet music on your keyboard, record what it plays, and turn sheet music into MIDI."
)]
struct Cli {
    /// Ignore the config file (`mpp config` shows where it is): standard voices only.
    #[arg(long, global = true)]
    no_config: bool,
    #[command(subcommand)]
    command: Cmd,
}

static CONFIG: std::sync::OnceLock<Config> = std::sync::OnceLock::new();

/// The config file's settings (empty if there's no file, or with --no-config).
fn config() -> &'static Config {
    CONFIG.get_or_init(Config::default)
}

/// The port asked for and where: --port, else the MPP_PORT environment variable, else the
/// config file's.
fn port_setting(flag: Option<&str>) -> Option<(String, &'static str)> {
    flag.map(|f| (f.to_string(), "--port"))
        .or_else(|| {
            std::env::var("MPP_PORT")
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| (v, "MPP_PORT"))
        })
        .or_else(|| config().port.clone().map(|p| (p, "the config file")))
}

/// The keyboard port for input, or for `panic`: as [`port`], except that a saved `synth` (which
/// has no input) means choosing automatically.
fn keyboard_port(flag: Option<&str>) -> Option<String> {
    match port_setting(flag) {
        Some((p, from)) if from != "--port" && is_synth_name(&p) => None,
        other => other.map(|(p, _)| p),
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// List MIDI ports and which is used, or choose the default (`mpp ports set`).
    Ports {
        #[command(subcommand)]
        command: Option<PortsCmd>,
    },
    /// Play MIDI files, MusicXML, folders and playlists (M3U, CSV) on the keyboard.
    Play(PlayArgs),
    /// Record what the keyboard plays into a MIDI file (for example a User song).
    Record(RecordArgs),
    /// Convert between MIDI and sheet music: MusicXML to MIDI, MIDI to MusicXML, or either to a
    /// PDF score (with MuseScore). Choose with -o song.mid / song.musicxml / song.pdf, or --to.
    Convert(ConvertArgs),
    /// Recognise sheet music (PDF, JPEG, PNG, HEIC...) and convert it to MIDI.
    Scan(ScanArgs),
    /// Show which sheet-music recognition engines are installed.
    Engines,
    /// Describe a MIDI or MusicXML file.
    Info { files: Vec<PathBuf> },
    /// List the General MIDI instruments for --instrument.
    Instruments,
    /// Save files, folders and playlists as one M3U playlist.
    Playlist {
        /// Files, folders or playlists.
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// The playlist to write (.m3u).
        #[arg(short, long)]
        output: PathBuf,
        #[arg(short, long)]
        recursive: bool,
    },
    /// Play a note or chord on any voice, to hear it. A range of voices plays each in turn.
    Note(NoteArgs),
    /// Show what the keyboard sends: notes, controls, and the voice chosen on its panel
    /// (with the -i value that selects it).
    Monitor {
        /// MIDI input port (part of its name). Default: the keyboard, if it's obvious.
        #[arg(short, long)]
        port: Option<String>,
        /// Also show clock and active-sensing messages (many per second).
        #[arg(long)]
        all: bool,
    },
    /// List the performance rules used by --pianist and --live, for --rules.
    Rules,
    /// Show the config file's location and settings, or create one with --init.
    Config {
        /// Write a starter config file (with examples, all commented out).
        #[arg(long)]
        init: bool,
    },
    /// Manage SoundFonts for the built-in synth, which plays through the computer's speakers
    /// when no MIDI device is connected (or with --port synth) and makes .wav files.
    Soundfont {
        #[command(subcommand)]
        command: Option<SoundfontCmd>,
    },
    /// Look for a newer release of MIDI Player Piano (at the config file's [updates] url).
    Updates,
    /// Silence every note on the keyboard (if something is stuck).
    Panic {
        #[arg(short, long)]
        port: Option<String>,
    },
}

#[derive(Subcommand)]
enum PortsCmd {
    /// List the ports, and which is used and why (the default).
    List,
    /// Choose the port to play to, saved in the config file: part of a port's name, or `synth`
    /// for the built-in synth. --auto goes back to choosing automatically.
    Set {
        #[arg(required_unless_present = "auto")]
        port: Option<String>,
        /// Forget the saved port: use the keyboard if it's obvious, else the built-in synth.
        #[arg(long, conflicts_with = "port")]
        auto: bool,
    },
}

#[derive(Subcommand)]
enum SoundfontCmd {
    /// List the SoundFonts on this computer and those available to download (the default).
    List,
    /// Download a SoundFont (default: musescore-general), or install one from a web address
    /// (https://...sf2) or a file. The first one installed becomes the default.
    Install { soundfont: Option<String> },
    /// Choose the SoundFont the built-in synth uses (saved in the config file).
    Set { soundfont: String },
    /// Delete a SoundFont installed with `mpp soundfont install`.
    Remove { soundfont: String },
}

#[derive(Args, Clone)]
struct OutputArgs {
    /// MIDI output port (part of its name), or `synth` for the built-in synth (the computer's
    /// speakers). Default: the keyboard, if it's obvious, else the built-in synth if a SoundFont is
    /// installed. Also MPP_PORT.
    #[arg(short, long)]
    port: Option<String>,
    /// Play with the built-in synth using this SoundFont: a name from `mpp soundfont list`, or a
    /// .sf2 file. Also the SoundFont for .wav files.
    #[arg(long)]
    soundfont: Option<String>,
    /// Reset to send before each song: gm-xg, gm, xg, gs or none.
    #[arg(long, default_value = "gm-xg")]
    reset: Reset,
}

/// Which channels to hear and which instruments they play.
#[derive(Args, Clone, Default)]
struct ChannelArgs {
    /// Channels to keep, e.g. 1,3,5 or 1-4. `mpp info <file>` lists a file's channels. Channel 10
    /// is always drums (a General MIDI standard): leave it out to drop the drums, e.g. -c 1-9,11-16.
    #[arg(short, long)]
    channels: Option<String>,
    /// Instrument(s): a name ("piano", "violin"), a GM number 1–128 (`mpp instruments` lists
    /// them), or a device's own voice as bank MSB/LSB/program, e.g. 64/0/27 (`mpp monitor` shows
    /// the numbers when you choose a voice on the keyboard).
    /// One per channel given with -c, in order; the last repeats for the rest. `keep` leaves a
    /// channel's own instrument. Without -c, one instrument applies to every channel except 10:
    /// channel 10 is always drums (a General MIDI standard) and can't play another instrument.
    #[arg(short, long)]
    instrument: Option<String>,
    /// Shift every note (except drums) by this many semitones, e.g. -12 for an octave down.
    #[arg(long, default_value_t = 0, allow_negative_numbers = true)]
    transpose: i8,
    /// Tempo in BPM, replacing the file's.
    #[arg(short, long)]
    tempo: Option<f64>,
}

impl ChannelArgs {
    /// The single instrument chosen, for naming files ("Song - Violin.mid").
    fn single_instrument(&self) -> Option<String> {
        let i = self.instrument.as_deref()?;
        if i.contains(',') {
            return None;
        }
        if let Some((name, _)) = config()
            .voices
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(i.trim()))
        {
            // A name from the config file: use it as typed, e.g. "Song - piano.mid".
            return Some(name.clone());
        }
        gm::lookup(i).ok().map(|p| gm::name(p).to_string())
    }
}

/// Performance modes.
#[derive(Args, Clone)]
struct PerformArgs {
    /// Play it like a pianist: every part on the piano (choose which piano with -i), drums left
    /// out, with a pianist's touch: melody brought out, accents, phrasing, rolled chords,
    /// pedalling, legato and a slower ending. Optionally --pianist=gentle (0.6), =strong (1.5) or
    /// 0–3: scales how strongly the rules apply (see "Strength" in docs/GUIDE.md).
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "normal", value_name = "STRENGTH")]
    pianist: Option<String>,
    /// Play it like live musicians: a piece for piano alone is played by one pianist (as with
    /// --pianist); otherwise each part keeps its instrument and plays it the way that
    /// instrument is played (strings bow and swell with vibrato, winds and brass breathe,
    /// guitars strum, piano pedals, drums stay tight), together under one conductor, seated in
    /// a hall. Optionally --live=gentle (0.6), =strong (1.5) or 0–3: scales how strongly the
    /// rules apply (see "Strength" in docs/GUIDE.md).
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "normal", value_name = "STRENGTH")]
    live: Option<String>,
    /// Another take of --pianist or --live, different in its small details (1, 2, 3...).
    #[arg(long, default_value_t = 0)]
    take: u64,
    /// With --pianist or --live: switch performance rules on or off, e.g.
    /// --rules +phrase-arch,-pedal,roll=1.5, or `research` for all the research rules. Prefix
    /// with pianist: or live: to limit a change to piano solos or ensembles, e.g.
    /// --rules pianist:research,live:+weight. `mpp rules` lists them.
    #[arg(long, value_name = "RULES", allow_hyphen_values = true)]
    rules: Option<String>,
    /// Relaxed background listening ("study mode"): softer, about 15% slower with a gently
    /// wandering tempo, longer notes, warmer instruments, a darker tone, more reverb, no crash
    /// cymbals, and high music moved down an octave or two.
    #[arg(long, conflicts_with = "lofi", group = "arrangement")]
    relax: bool,
    /// A lo-fi beats version: 70–90 BPM, swung, electric piano with seventh chords, a soft
    /// boom-bap drum pattern, a bass line if there is none, a slight tape wobble, and a lower
    /// register.
    #[arg(long, group = "arrangement")]
    lofi: bool,
    /// With --relax or --lofi: keep the song's own octave.
    #[arg(long)]
    keep_octave: bool,
    /// With --relax or --lofi: keep repeating accompaniment figures at full loudness. Otherwise
    /// a short figure that repeats for more than 5 seconds plays at 75% while another part has
    /// the tune.
    #[arg(long, requires = "arrangement")]
    keep_repeats: bool,
    /// With --relax or --lofi: the most instruments playing at once, besides drums (1–15),
    /// `auto` or `all`. The tune and the bass stay; parts that add least are left out, phrase
    /// by phrase. Default auto: 4, or more for a song that would lose its highest notes.
    #[arg(long, value_name = "1-15|auto|all", requires = "arrangement")]
    max_parts: Option<String>,
    /// With --relax: the tone's brightness, 0–127 (64 is neutral, lower is warmer but more
    /// muffled), or `off` to leave the keyboard's own tone. Default 58.
    #[arg(long, value_name = "0-127|off", requires = "relax")]
    relax_brightness: Option<String>,
    /// With --relax: how much reverb, 0–127. Lower sounds like a smaller room, closer to you.
    /// Default 85.
    #[arg(long, value_name = "0-127", value_parser = clap::value_parser!(u8).range(0..=127), requires = "relax")]
    relax_reverb: Option<u8>,
    /// With --relax: how much the tempo wanders, 0–3. 1 (the default) is a gentle drift; 0 is
    /// steady; above 1, each section of the song also takes its own pace, a little faster or
    /// slower, with related sections (like a verse and its repeat) moving together.
    #[arg(long, value_name = "0-3", requires = "relax")]
    relax_wander: Option<f64>,
    /// Set effects on every channel, e.g. --effects chorus=0,reverb=40. Names: reverb, chorus,
    /// detune, tremolo, phaser, brightness (0–127). `mpp info` shows a file's own effects.
    #[arg(long, value_name = "NAME=VALUE,...")]
    effects: Option<String>,
    /// Bring every song to the same loudness, so a playlist doesn't jump between quiet and loud
    /// songs. --normalize=compress also evens out loud and soft passages within each song.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "on", value_name = "compress")]
    normalize: Option<String>,
    /// Start each song at its first real note, leaving out silence, a count-in or a metronome
    /// before it. Drum intros stay.
    #[arg(long)]
    skip_intro: bool,
}

impl PerformArgs {
    /// The engine's settings for these flags (see `mpp_core::settings`).
    fn settings(&self, c: &ChannelArgs, score: &ScoreArgs) -> Settings {
        Settings {
            pianist: self.pianist.clone(),
            live: self.live.clone(),
            take: self.take,
            rules: self.rules.clone(),
            relax: self.relax,
            lofi: self.lofi,
            keep_octave: self.keep_octave,
            keep_repeats: self.keep_repeats,
            max_parts: self.max_parts.clone(),
            relax_brightness: self.relax_brightness.clone(),
            relax_reverb: self.relax_reverb,
            relax_wander: self.relax_wander,
            effects: self.effects.clone(),
            normalize: self.normalize.clone(),
            skip_intro: self.skip_intro,
            channels: c.channels.clone(),
            instrument: c.instrument.clone(),
            transpose: c.transpose,
            tempo: c.tempo,
            voices: [None; 16],
            no_repeats: score.no_repeats,
            title: score.title.clone(),
            ..Default::default()
        }
    }

    /// A short label for file names, e.g. "lofi, live".
    fn label(&self) -> Option<String> {
        self.settings(&ChannelArgs::default(), &ScoreArgs::default())
            .label()
    }

    /// Whether anything changes how the music is played (rather than which notes and voices).
    fn shapes_playing(&self) -> bool {
        self.settings(&ChannelArgs::default(), &ScoreArgs::default())
            .shapes_playing()
    }
}

/// Everything that changes a song before it plays or is saved. Prints the rules in use and
/// what --pianist does to the channels.
fn load_options(
    score: &ScoreArgs,
    c: &ChannelArgs,
    p: &PerformArgs,
    keyboard: Config,
) -> Result<LoadOptions> {
    let (options, lines) = p.settings(c, score).load_options(config(), keyboard)?;
    for l in lines {
        println!("{l}");
    }
    Ok(options)
}

/// Name suffix for output files: the instrument and/or performance style.
fn output_label(c: &ChannelArgs, p: &PerformArgs) -> Option<String> {
    let parts: Vec<String> = [c.single_instrument(), p.label()]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Options for MusicXML input.
#[derive(Args, Clone, Default)]
struct ScoreArgs {
    /// Play each bar once, ignoring repeat signs (MusicXML input).
    #[arg(long)]
    no_repeats: bool,
    /// Title stored in the file.
    #[arg(long)]
    title: Option<String>,
}

impl ScoreArgs {
    fn options(&self) -> ConvertOptions {
        ConvertOptions {
            no_repeats: self.no_repeats,
            title: self.title.clone(),
            ..Default::default()
        }
    }
}

/// Options for writing sheet music (MusicXML or PDF) from MIDI.
#[derive(Args, Clone)]
struct NotationArgs {
    /// Shortest written note when making sheet music from MIDI: 4, 8, 16 or 32.
    #[arg(long, default_value_t = 16)]
    grid: u32,
    /// Time signature for sheet music when the MIDI file has none, e.g. 3/4.
    #[arg(long = "sheet-time-sig")]
    sheet_time_sig: Option<String>,
}

#[derive(Args)]
struct NoteArgs {
    /// Notes: C4 is middle C (MIDI note 60); also F#3, Bb5, or MIDI numbers 0–127. Several notes
    /// play as a chord. Some keyboards, including Yamaha's, label middle C as C3 instead.
    #[arg(default_value = "C4")]
    notes: Vec<String>,
    /// Voice: a name, a General MIDI number (1–128), or a bank voice MSB/LSB/program such as
    /// 64/0/27. The last number can be a range to try voices in turn: 1-8 or 64/0/1-128.
    #[arg(short, long, default_value = "1")]
    instrument: String,
    /// Channel 1–16. Channel 10 plays drum sounds.
    #[arg(short, long, default_value_t = 1)]
    channel: u8,
    /// Seconds each voice sounds.
    #[arg(short, long, default_value_t = 1.5)]
    length: f64,
    /// How hard the note is played, 1–127.
    #[arg(long, default_value_t = 100)]
    velocity: u8,
    /// MIDI output port (part of its name), or `synth`. Default: the keyboard, if it's obvious.
    #[arg(short, long)]
    port: Option<String>,
    /// Play with the built-in synth using this SoundFont (`mpp soundfont list`).
    #[arg(long)]
    soundfont: Option<String>,
}

#[derive(Args)]
struct PlayArgs {
    /// Files (.mid, .musicxml, .mxl), folders, or playlists (.m3u, .csv). Drag them into the terminal.
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    #[command(flatten)]
    output: OutputArgs,
    /// Include subfolders.
    #[arg(short, long)]
    recursive: bool,
    /// Play in random order.
    #[arg(short, long)]
    shuffle: bool,
    /// Start again after the last song.
    #[arg(long)]
    repeat: bool,
    /// Seconds of silence between songs.
    #[arg(long, default_value_t = 2.0)]
    gap: f64,
    /// Playback speed (1.0 normal, 0.5 half speed).
    #[arg(long, default_value_t = 1.0)]
    speed: f64,
    #[command(flatten)]
    channels: ChannelArgs,
    #[command(flatten)]
    perform: PerformArgs,
    #[command(flatten)]
    score: ScoreArgs,
}

#[derive(Args)]
struct RecordArgs {
    /// The file to write. Default: "Recording <date time>.mid" in the current folder. With
    /// .musicxml, .mxl or .pdf, the recording is also written out as sheet music, and the
    /// .mid is saved alongside.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// MIDI input port (part of its name). Default: the keyboard, if it's obvious. Also MPP_PORT.
    #[arg(short, long)]
    port: Option<String>,
    /// Start at the first note played instead of waiting for the keyboard's Start.
    #[arg(long)]
    now: bool,
    /// Keep recording after Stop until Ctrl-C (use with --now for live playing).
    #[arg(long)]
    ignore_stop: bool,
    /// Stop after this many seconds without notes.
    #[arg(long)]
    silence: Option<f64>,
    /// Record song after song into numbered files until Ctrl-C.
    #[arg(short, long)]
    multiple: bool,
    /// Time signature, e.g. 3/4 (MIDI doesn't send it).
    #[arg(long, default_value = "4/4")]
    time_sig: String,
    /// Tempo for the file when the keyboard doesn't send MIDI clock.
    #[arg(long, default_value_t = 120.0)]
    bpm: f64,
    /// Title stored in the file. Default: the file name.
    #[arg(long)]
    title: Option<String>,
    /// Shortest written note when saving sheet music (-o song.musicxml or .pdf): 4, 8, 16 or 32.
    #[arg(long, default_value_t = 16)]
    grid: u32,
    /// Also save every byte received, with timestamps, to this text file.
    #[arg(long)]
    raw_log: Option<PathBuf>,
    /// Instead of listening, rebuild the recording from a file saved with --raw-log.
    #[arg(long, conflicts_with = "raw_log")]
    from_log: Option<PathBuf>,
}

#[derive(Args)]
struct ConvertArgs {
    /// A MIDI file, or MusicXML files (several are joined in order, e.g. one per page).
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// The file to write: .mid, .musicxml, .mxl or .pdf. Default: next to the first input.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Type to write when -o isn't given: mid, musicxml, mxl or pdf.
    #[arg(long, default_value = "mid")]
    to: String,
    #[command(flatten)]
    channels: ChannelArgs,
    #[command(flatten)]
    perform: PerformArgs,
    #[command(flatten)]
    score: ScoreArgs,
    #[command(flatten)]
    notation: NotationArgs,
    /// Play the result on the keyboard after saving.
    #[arg(long)]
    play: bool,
    #[command(flatten)]
    out: OutputArgs,
}

#[derive(Args)]
struct ScanArgs {
    /// Pages of sheet music in order: PDF, PNG, JPEG, TIFF, HEIC, WebP...
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// The file to write: .mid, .musicxml, .mxl or .pdf. Default: a .mid next to the first page.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Type to write when -o isn't given: mid, musicxml, mxl or pdf.
    #[arg(long, default_value = "mid")]
    to: String,
    /// Recognition engine: audiveris, homr or oemer. Default: the best one installed.
    #[arg(short, long)]
    engine: Option<Engine>,
    #[command(flatten)]
    channels: ChannelArgs,
    #[command(flatten)]
    perform: PerformArgs,
    #[command(flatten)]
    score: ScoreArgs,
    #[command(flatten)]
    notation: NotationArgs,
    /// Don't save the recognised MusicXML next to the output.
    #[arg(long)]
    no_musicxml: bool,
    /// Show the engine's output.
    #[arg(short, long)]
    verbose: bool,
    /// Play the result on the keyboard after saving.
    #[arg(long)]
    play: bool,
    #[command(flatten)]
    out: OutputArgs,
}

fn main() {
    let cli = Cli::parse();
    let loaded = if cli.no_config {
        Ok(Config::default())
    } else {
        mpp_core::config::load()
    };
    match loaded {
        Ok(c) => {
            let _ = CONFIG.set(c);
        }
        Err(e) => {
            eprintln!("Error: {e:#}");
            std::process::exit(1);
        }
    }
    if let Err(e) = run(cli) {
        let _ = crossterm::terminal::disable_raw_mode();
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Cmd::Ports { command } => cmd_ports(command.unwrap_or(PortsCmd::List)),
        Cmd::Play(a) => cmd_play(a),
        Cmd::Record(a) => cmd_record(a),
        Cmd::Convert(a) => cmd_convert(a),
        Cmd::Scan(a) => cmd_scan(a),
        Cmd::Engines => cmd_engines(),
        Cmd::Updates => cmd_updates(),
        Cmd::Info { files } => cmd_info(&files),
        Cmd::Instruments => {
            println!(
                "General MIDI instruments: the standard numbers every MIDI device understands. A keyboard's own \
                 display may number its voices differently (its menu order); over MIDI it still plays these.\n"
            );
            for (i, n) in gm::INSTRUMENTS.iter().enumerate() {
                println!("{:>3}  {n}", i + 1);
            }
            println!(
                "\nChannel 10 is always drums (a General MIDI standard), whatever instrument is chosen. \
                 -i changes every other channel; to drop the drums too, leave channel 10 out, e.g. -c 1-9,11-16."
            );
            Ok(())
        }
        Cmd::Playlist {
            inputs,
            output,
            recursive,
        } => {
            let items = playlist::expand(&inputs, recursive)?;
            playlist::write_m3u(&output, &items)?;
            println!("Saved {} song(s) to {}", items.len(), output.display());
            Ok(())
        }
        Cmd::Note(a) => cmd_note(a),
        Cmd::Rules => {
            cmd_rules();
            Ok(())
        }
        Cmd::Config { init } => cmd_config(init),
        Cmd::Monitor { port, all } => cmd_monitor(port.as_deref(), all),
        Cmd::Soundfont { command } => cmd_soundfont(command.unwrap_or(SoundfontCmd::List)),
        Cmd::Panic { port } => {
            let (name, mut conn) = ports::open_output(keyboard_port(port.as_deref()).as_deref())?;
            for m in mpp_core::messages::silence_all() {
                conn.send(&m)?;
            }
            println!("Silenced all notes on {name}");
            Ok(())
        }
    }
}

fn cmd_rules() {
    use mpp_core::perform::RULES;
    println!("Performance rules for --pianist and --live. Change them with --rules, e.g.");
    println!("  --rules +phrase-arch,-pedal,roll=1.5     (on, off, or scaled 0–3)");
    println!("  --rules research                         (all the research rules)");
    println!(
        "  --rules pianist:research,live:+weight    (only for piano solos / only for ensembles)\n"
    );
    for (title, on) in [
        ("On unless switched off:", true),
        (
            "Research rules, off unless switched on (except where marked):",
            false,
        ),
    ] {
        println!("{title}");
        for r in RULES.iter().filter(|r| r.default_on == on) {
            let style = match r.style {
                "live" => " (--live)",
                "pianist" => " (--pianist)",
                _ => "",
            };
            let replaces = r
                .replaces
                .map(|x| format!(" Replaces {x}."))
                .unwrap_or_default();
            let pianist = if r.pianist_default && !r.default_on {
                " On by default with --pianist."
            } else {
                ""
            };
            println!("  {:<24} {}{style}.{replaces}{pianist}", r.name, r.about);
        }
        println!();
    }
    println!(
        "Strength (--pianist=gentle, =strong or 0–3) scales every rule at once; a rule's own amount\n\
         (roll=1.5) multiplies with it. 0 flattens the shaping but keeps pedal, reverb, seating and\n\
         the held final chord; use -rule to switch one off.\n"
    );
    println!(
        "Try a combination with `mpp play`, then save it with `mpp convert` and the same options."
    );
    if let Some(r) = &config().rules {
        println!(
            "\nYour config file ([defaults] rules) adds these with --pianist or --live: {r}\n\
             (--rules adds to them; --no-config leaves them out)."
        );
    }
}

fn cmd_config(init: bool) -> Result<()> {
    let path = mpp_core::config::path();
    if init {
        if path.exists() {
            bail!(
                "{} already exists; edit it, or delete it first",
                path.display()
            );
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, mpp_core::config::TEMPLATE)?;
        println!(
            "Created {}. Edit it to add your voices; everything in it starts commented out.",
            path.display()
        );
        return Ok(());
    }
    if !path.exists() {
        println!("No config file (it would be {}).", path.display());
        println!(
            "Without one, everything uses standard General MIDI voices. `mpp config --init` creates a starter file."
        );
        return Ok(());
    }
    let c = mpp_core::config::load()?;
    println!("Config file: {}", path.display());
    let lines = c.describe();
    if lines.is_empty() {
        println!("  (no settings yet)");
    }
    for l in lines {
        println!("  {l}");
    }
    println!("`--no-config` ignores it for one command.");
    Ok(())
}

/// Expands a voice that may end in a range: "1-8", "64/0/1-128", or a single voice. Names from
/// the config file's [voices] work too.
fn voice_range(spec: &str) -> Result<Vec<Voice>> {
    if let Some(v) = config().voice(spec) {
        return Ok(vec![v]);
    }
    let (prefix, last) = match spec.rsplit_once('/') {
        Some((p, l)) => (Some(p), l),
        None => (None, spec),
    };
    if let Some((a, b)) = last.split_once('-')
        && let (Ok(a), Ok(b)) = (a.trim().parse::<u16>(), b.trim().parse::<u16>())
    {
        if a > b {
            bail!("the range {a}-{b} runs backwards");
        }
        return (a..=b)
            .map(|n| match prefix {
                Some(p) => parse_voice(&format!("{p}/{n}")),
                None => parse_voice(&n.to_string()),
            })
            .collect();
    }
    Ok(vec![parse_voice(spec)?])
}

fn cmd_note(a: NoteArgs) -> Result<()> {
    if !(1..=16).contains(&a.channel) {
        bail!("channels are 1–16");
    }
    let ch = a.channel - 1;
    let keys: Vec<u8> = a
        .notes
        .iter()
        .map(|n| gm::parse_note(n))
        .collect::<Result<_, _>>()
        .map_err(anyhow::Error::msg)?;
    let out = open_output(a.port.as_deref(), a.soundfont.as_deref())?;
    // When playing, the config file's [substitute] voices replace General MIDI ones.
    let keyboard = out.keyboard_config();
    let voices: Vec<Voice> = voice_range(&a.instrument)?
        .into_iter()
        .map(|v| match v.bank {
            None => keyboard.substitute_for(v.program).unwrap_or(v),
            Some(_) => v,
        })
        .collect();
    let Output {
        name,
        sink: mut conn,
        ..
    } = out;
    let interrupted = Arc::new(AtomicBool::new(false));
    {
        let flag = interrupted.clone();
        let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));
    }
    let names: Vec<String> = keys.iter().map(|&k| gm::note_name(k)).collect();
    println!(
        "Playing {} on {name}, channel {}{}",
        names.join(" + "),
        a.channel,
        if voices.len() > 1 {
            " (Ctrl-C to stop)"
        } else {
            ""
        }
    );
    let velocity = a.velocity.clamp(1, 127);
    for v in &voices {
        if interrupted.load(Ordering::SeqCst) {
            break;
        }
        for m in v.messages(ch) {
            conn.send(&m)?;
        }
        let label = match v.bank {
            Some((msb, lsb)) => format!(
                "-i {msb}/{lsb}/{}   (on a General MIDI device: {})",
                v.program + 1,
                gm::name(v.program)
            ),
            None => format!("-i {}   {}", v.program + 1, gm::name(v.program)),
        };
        println!("  {label}");
        std::thread::sleep(Duration::from_millis(30)); // let the voice change settle
        for &k in &keys {
            conn.send(&[0x90 | ch, k, velocity])?;
        }
        let until = Instant::now() + Duration::from_secs_f64(a.length.clamp(0.05, 60.0));
        while Instant::now() < until && !interrupted.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        for &k in &keys {
            conn.send(&[0x80 | ch, k, 0])?;
        }
        if voices.len() > 1 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    conn.send(&[0xB0 | ch, 123, 0])?;
    Ok(())
}

/// Describes one incoming message for `mpp monitor`, tracking banks to report voices.
fn describe_message(m: &[u8], banks: &mut [(u8, u8); 16]) -> String {
    let hex = m
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    let ch = (m[0] & 0x0F) as usize;
    let text = match (m[0] & 0xF0, m.get(1).copied(), m.get(2).copied()) {
        (0x90, Some(k), Some(v)) if v > 0 => format!(
            "ch {:>2}  note on   {:<4} velocity {v}",
            ch + 1,
            gm::note_name(k)
        ),
        (0x80 | 0x90, Some(k), _) => format!("ch {:>2}  note off  {}", ch + 1, gm::note_name(k)),
        (0xB0, Some(c), Some(v)) => {
            if c == 0 {
                banks[ch].0 = v;
            }
            if c == 32 {
                banks[ch].1 = v;
            }
            let name = match c {
                0 => "bank select MSB",
                1 => "modulation",
                7 => "volume",
                10 => "pan",
                11 => "expression",
                32 => "bank select LSB",
                64 => "sustain pedal",
                71 => "resonance",
                72 => "release time",
                73 => "attack time",
                74 => "brightness",
                91 => "reverb send",
                93 => "chorus send",
                120 => "all sound off",
                121 => "reset all controllers",
                123 => "all notes off",
                _ => "controller",
            };
            format!("ch {:>2}  {name} ({c}) = {v}", ch + 1)
        }
        (0xC0, Some(p), _) => {
            let (msb, lsb) = banks[ch];
            let how = if (msb, lsb) == (0, 0) {
                format!("General MIDI {}: use -i {}", gm::name(p), p as u16 + 1)
            } else {
                format!(
                    "the keyboard's own voice: use -i {msb}/{lsb}/{}",
                    p as u16 + 1
                )
            };
            format!(
                "ch {:>2}  VOICE bank {msb}/{lsb} program {}  →  {how}",
                ch + 1,
                p as u16 + 1
            )
        }
        (0xE0, Some(l), Some(h)) => format!(
            "ch {:>2}  pitch bend {}",
            ch + 1,
            ((h as i32) << 7 | l as i32) - 8192
        ),
        (0xD0, Some(v), _) => format!("ch {:>2}  aftertouch {v}", ch + 1),
        _ => match m[0] {
            0xF0 => "SysEx".to_string(),
            0xF8 => "clock".to_string(),
            0xFA => "Start".to_string(),
            0xFB => "Continue".to_string(),
            0xFC => "Stop".to_string(),
            0xFE => "active sensing".to_string(),
            _ => String::new(),
        },
    };
    format!("{text:<60} {hex}")
}

fn cmd_monitor(port: Option<&str>, all: bool) -> Result<()> {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let (name, _conn) = ports::open_input(keyboard_port(port).as_deref(), move |_, m| {
        let _ = tx.send(m.to_vec());
    })?;
    let interrupted = Arc::new(AtomicBool::new(false));
    {
        let flag = interrupted.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .context("setting up Ctrl-C")?;
    }
    println!(
        "Listening to {name}. Ctrl-C to stop.\n\
         To find a voice's -i value, choose the voice on the keyboard's panel: a VOICE line shows it.\n\
         The right-hand column is each message's raw bytes, for reference."
    );
    let mut parser = mpp_core::recorder::MessageParser::default();
    let mut banks = [(0u8, 0u8); 16];
    // A panel voice change can set several channels at once (e.g. the voice layered with it in
    // Dual mode); the first one in a burst is the voice chosen.
    let mut burst: Option<(Instant, u8)> = None;
    while !interrupted.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(bytes) => parser.feed(&bytes, |m| {
                if !all && (m == [0xF8] || m == [0xFE]) {
                    return;
                }
                println!("{}", describe_message(&m, &mut banks));
                if m[0] & 0xF0 == 0xC0 {
                    let ch = m[0] & 0x0F;
                    match burst {
                        Some((t, first))
                            if t.elapsed() < Duration::from_millis(300) && first != ch =>
                        {
                            println!(
                                "        ↑ set together with channel {0}: a companion voice (for example the one \
                                 layered in Dual mode), not the voice you chose. Use channel {0}'s value.",
                                first + 1
                            )
                        }
                        _ => burst = Some((Instant::now(), ch)),
                    }
                }
            }),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("the keyboard disconnected"),
        }
    }
    Ok(())
}

fn cmd_ports(c: PortsCmd) -> Result<()> {
    match c {
        PortsCmd::List => list_ports(),
        PortsCmd::Set { auto: true, .. } => {
            match mpp_core::config::unset_value("defaults", "port")? {
                Some(file) => println!(
                    "The port is chosen automatically again (removed from {}).",
                    file.display()
                ),
                None => println!("The port is already chosen automatically."),
            }
            warn_env_port();
            Ok(())
        }
        PortsCmd::Set { port: Some(q), .. } => {
            let value = if is_synth_name(&q) {
                if let Err(e) = soundfonts::resolve(config(), None) {
                    bail!("the built-in synth needs a SoundFont first. {e:#}");
                }
                "synth".to_string()
            } else {
                let names = ports::output_names()?;
                let i = ports::choose(&names, Some(&q)).map_err(|e| {
                    anyhow::anyhow!(
                        "{e:#}\nConnect it first (or write `port = \"{q}\"` under [defaults] in the config file yourself)."
                    )
                })?;
                println!("\"{q}\" matches {}.", names[i]);
                q.trim().to_string()
            };
            let file = mpp_core::config::set_value("defaults", "port", &value)?;
            println!(
                "Saved in {}. `mpp ports set --auto` goes back to choosing automatically.",
                file.display()
            );
            if value == "synth" {
                println!(
                    "`mpp play` now plays through the computer's speakers, even with the keyboard connected; `record` and `monitor` still use the keyboard."
                );
            }
            warn_env_port();
            Ok(())
        }
        PortsCmd::Set { port: None, .. } => unreachable!("clap requires a port or --auto"),
    }
}

fn warn_env_port() {
    if let Ok(v) = std::env::var("MPP_PORT")
        && !v.is_empty()
    {
        println!("Note: the MPP_PORT environment variable (\"{v}\") wins over the config file.");
    }
}

fn list_ports() -> Result<()> {
    let outputs = ports::output_names()?;
    let font = soundfonts::resolve(config(), None).ok();
    let width = outputs
        .iter()
        .map(|n| n.chars().count())
        .chain([synth::PORT_NAME.len()])
        .max()
        .unwrap_or(0);
    let row =
        |name: &str, note: String| println!("{}", format!("  {name:<width$}  {note}").trim_end());
    println!("Plays to (outputs):");
    let chosen = choose_output(&outputs, None, None);
    for n in &outputs {
        let note = match &chosen {
            Ok(Choice::Port { name, why }) if name == n => format!("← used ({why})"),
            _ => String::new(),
        };
        row(n, note);
    }
    let synth_note = match (&font, &chosen) {
        (None, _) => {
            "the computer's speakers; needs a SoundFont first: `mpp soundfont install`".to_string()
        }
        (Some((p, _)), c) => {
            let font = p.file_stem().unwrap_or_default().to_string_lossy();
            match c {
                Ok(Choice::Synth { why, .. }) => {
                    format!("← used ({why}): the computer's speakers, with {font}")
                }
                _ => format!("the computer's speakers, with {font} (`--port synth`)"),
            }
        }
    };
    row(synth::PORT_NAME, synth_note);
    if let Err(e) = &chosen {
        println!("  No output is chosen: {e:#}");
    }

    let inputs = ports::input_names()?;
    println!("Records from (inputs):");
    if inputs.is_empty() {
        println!("  (none)");
    }
    let query = keyboard_port(None);
    let used = ports::choose(&inputs, query.as_deref()).ok();
    for (i, n) in inputs.iter().enumerate() {
        row(
            n,
            if Some(i) == used {
                "← used by `record` and `monitor`".into()
            } else {
                String::new()
            },
        );
    }
    if outputs.iter().any(|o| inputs.contains(o)) {
        println!(
            "A keyboard appears in both lists: `mpp` plays to it, and records what you play on it."
        );
    }
    match port_setting(None) {
        Some((p, from)) => println!(
            "\nChoice: \"{p}\", from {from}. `mpp ports set <name>` changes it; `mpp ports set --auto` chooses automatically."
        ),
        None => println!(
            "\nChoice: automatic (a keyboard if it's obvious, else the built-in synth). `mpp ports set <name>` saves one; `--port` chooses for one command."
        ),
    }
    if std::env::var("MPP_PORT").is_ok_and(|v| !v.is_empty()) && config().port.is_some() {
        println!("(MPP_PORT wins over the config file's port.)");
    }
    Ok(())
}

fn cmd_info(files: &[PathBuf]) -> Result<()> {
    for f in files {
        let song = Song::load(f, &LoadOptions::default())?;
        println!("{}: {}", f.display(), song.title);
        for line in song.info.describe(song.duration_us) {
            println!("  {line}");
        }
        let bytes = mpp_core::song::load_smf(f, &LoadOptions::default())?;
        if let Some(l) = mpp_core::arrange::loudness(&bytes)? {
            let d = l - mpp_core::arrange::reference_level();
            println!(
                "  Loudness (estimated): {:+.1} dB from the common level{}",
                d,
                if d.abs() >= 3.0 {
                    "; --normalize evens this out"
                } else {
                    ""
                }
            );
        }
        // Which parts would get a [solo] voice when played to the keyboard.
        for s in mpp_core::solo::find(&bytes, config())? {
            println!(
                "  Solo voice when playing (config [solo]): {} → {} on channel {} ({}); joined notes slurred",
                s.asked.describe(),
                s.voice.describe(),
                s.channel + 1,
                mpp_core::solo::REASON
            );
        }
    }
    Ok(())
}

fn cmd_updates() -> Result<()> {
    use mpp_core::updates;
    println!("This is version {}.", updates::CURRENT);
    let Some(url) = updates::url(config()) else {
        println!(
            "There's no address to check yet: the project's releases aren't published. To check \
             one, set it in the config file:\n    [updates]\n    url = \"https://…/releases/latest\"\n\
             ({})",
            mpp_core::config::path().display()
        );
        return Ok(());
    };
    let c = updates::check(&url)?;
    if c.newer {
        println!("Version {} is available.", c.latest.version);
        if let Some(p) = &c.latest.page {
            println!("Download it from {p}");
        }
        if let Some(n) = c.latest.notes.as_deref().filter(|n| !n.trim().is_empty()) {
            println!("\nWhat's new:\n{}", n.trim());
        }
    } else {
        println!(
            "That's the latest (the newest release is {}).",
            c.latest.version
        );
    }
    Ok(())
}

fn cmd_engines() -> Result<()> {
    println!("Sheet-music recognition engines (used by `mpp scan`):\n");
    for e in omr::ALL {
        match e.command() {
            Some(c) => println!(
                "  ✓ {:<10} {}\n               {}",
                e.name(),
                e.description(),
                c.join(" ")
            ),
            None => println!(
                "  ✗ {:<10} {}\n               Not installed. {}",
                e.name(),
                e.description(),
                e.install_hint()
            ),
        }
        println!();
    }
    println!(
        "MusicXML files (from these engines, MuseScore, or downloads) can be converted directly with `mpp convert`."
    );
    Ok(())
}

/// Puts the terminal in raw mode while alive, so single key presses control playback.
struct RawMode;

impl RawMode {
    fn enable() -> Option<RawMode> {
        if std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && crossterm::terminal::enable_raw_mode().is_ok()
        {
            Some(RawMode)
        } else {
            None
        }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// Prints a line, clearing any status line; works in raw mode.
fn say(line: &str) {
    let mut out = std::io::stdout();
    let _ = write!(out, "\r\x1b[2K{}\r\n", line.replace('\n', "\r\n"));
    let _ = out.flush();
}

fn status(line: &str) {
    let mut out = std::io::stdout();
    let _ = write!(out, "\r\x1b[2K{line}");
    let _ = out.flush();
}

fn cmd_play(a: PlayArgs) -> Result<()> {
    let mut items = playlist::expand(&a.inputs, a.recursive)?;
    if items.is_empty() {
        bail!("nothing to play: no MIDI or MusicXML files found");
    }
    if a.shuffle {
        playlist::shuffle(&mut items);
    }
    let out = open_output(a.output.port.as_deref(), a.output.soundfont.as_deref())?;
    let settings = a.perform.settings(&a.channels, &a.score);
    // Checked (and the rules described) before playing.
    let load = load_options(&a.score, &a.channels, &a.perform, out.keyboard_config())?;
    if let Some(d) = load.channels.describe() {
        println!("Changes: {d}");
    }
    let options = SessionOptions {
        reset: a.output.reset,
        gap: Duration::from_secs_f64(a.gap.max(0.0)),
        repeat: a.repeat,
        speed: a.speed,
        ..Default::default()
    };
    play_items(items, settings, options, out)
}

/// Where notes go: a MIDI port, or the built-in synth.
struct Output {
    name: String,
    sink: Box<dyn MidiSink>,
    synth: bool,
}

impl Output {
    /// The config file's keyboard settings ([substitute], [solo], [effects]) apply to a MIDI
    /// device; the built-in synth plays standard General MIDI.
    fn keyboard_config(&self) -> Config {
        if self.synth {
            config().without_keyboard()
        } else {
            config().for_keyboard()
        }
    }
}

fn is_synth_name(name: &str) -> bool {
    let n = name.trim().to_lowercase();
    n == "synth" || n == synth::PORT_NAME.to_lowercase()
}

/// Which output to play to, and why.
enum Choice {
    /// A MIDI port (its full name).
    Port { name: String, why: String },
    /// The built-in synth; `asked` when it was asked for rather than a fallback.
    Synth { why: String, asked: bool },
}

/// Chooses the output: the port asked for (--port, MPP_PORT or the config's), else the
/// keyboard. With --soundfont or `synth` asked for, or when there's no MIDI device to play to
/// and a SoundFont is installed, the built-in synth. An explicit --port never falls back to it.
fn choose_output(
    names: &[String],
    port_flag: Option<&str>,
    soundfont: Option<&str>,
) -> Result<Choice> {
    let setting = port_setting(port_flag);
    if soundfont.is_some() {
        return Ok(Choice::Synth {
            why: "--soundfont".into(),
            asked: true,
        });
    }
    if let Some((q, from)) = &setting
        && is_synth_name(q)
    {
        return Ok(Choice::Synth {
            why: format!("{from} asks for it"),
            asked: true,
        });
    }
    let have_font = soundfonts::resolve(config(), None).is_ok();
    let port = |i: usize, why: String| {
        Ok(Choice::Port {
            name: names[i].clone(),
            why,
        })
    };
    let fallback = |why: String, err: anyhow::Error| -> Result<Choice> {
        if have_font {
            Ok(Choice::Synth { why, asked: false })
        } else {
            Err(anyhow::anyhow!(
                "{err:#}\nTo play through the computer's speakers instead, install a SoundFont for the built-in synth: `mpp soundfont install`"
            ))
        }
    };
    match setting {
        Some((q, from)) => match ports::choose(names, Some(&q)) {
            Ok(i) => port(i, format!("{from} asks for \"{q}\"")),
            Err(e) if from != "--port" => {
                fallback(format!("{from} asks for \"{q}\", which isn't connected"), e)
            }
            Err(e) => Err(e),
        },
        None => {
            let hardware = names.iter().filter(|n| !ports::is_software(n)).count();
            match ports::choose(names, None) {
                Ok(i) if !ports::is_software(&names[i]) => port(
                    i,
                    if ports::looks_like_keyboard(&names[i]) {
                        "automatic: it looks like a keyboard".into()
                    } else {
                        "automatic: the only device".into()
                    },
                ),
                Err(e) if hardware > 0 => Err(e),
                Ok(i) if !have_font => port(i, "automatic: the only port".into()),
                Ok(_) => Ok(Choice::Synth {
                    why: "no MIDI device connected".into(),
                    asked: false,
                }),
                Err(e) => fallback("no MIDI device connected".into(), e),
            }
        }
    }
}

/// Opens the output [`choose_output`] picks.
fn open_output(port_flag: Option<&str>, soundfont: Option<&str>) -> Result<Output> {
    let names = ports::output_names().unwrap_or_default();
    match choose_output(&names, port_flag, soundfont)? {
        Choice::Port { name, .. } => {
            let (name, conn) = ports::open_output(Some(&name))?;
            Ok(Output {
                name,
                sink: Box::new(conn),
                synth: false,
            })
        }
        Choice::Synth { why, asked } => open_synth(soundfont, (!asked).then_some(why)),
    }
}

/// Starts the built-in synth. `why` says why it was chosen, when it wasn't asked for.
fn open_synth(soundfont: Option<&str>, why: Option<String>) -> Result<Output> {
    let (path, _) = soundfonts::resolve(config(), soundfont)?;
    let font = synth::load_font(&path)?;
    let (sink, device) = synth::SynthSink::open(&font)?;
    let font_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(Output {
        name: format!(
            "the built-in synth ({font_name}, through {device}){}",
            why.map(|w| format!(": {w}")).unwrap_or_default()
        ),
        sink: Box::new(sink),
        synth: true,
    })
}

/// The mode a key switches to, from the settings playing now.
fn mode_key(settings: &Settings, key: char) -> Option<Settings> {
    let mut s = settings.clone();
    match key {
        '0' => {
            s.pianist = None;
            s.live = None;
            s.relax = false;
            s.lofi = false;
        }
        '1' => {
            s.live = None;
            s.pianist = Some(settings.pianist.clone().unwrap_or_else(|| "normal".into()));
        }
        '2' => {
            s.pianist = None;
            s.live = Some(settings.live.clone().unwrap_or_else(|| "normal".into()));
        }
        'l' => {
            s.lofi = !s.lofi;
            s.relax = false;
        }
        'r' => {
            s.relax = !s.relax;
            s.lofi = false;
        }
        _ => return None,
    }
    // Rules go with a performance style; without one they'd be refused.
    if s.style().is_none() {
        s.rules = None;
    }
    Some(s)
}

fn play_items(
    items: Vec<Item>,
    settings: Settings,
    options: SessionOptions,
    out: Output,
) -> Result<()> {
    let keyboard = out.keyboard_config();
    let Output { name, sink, .. } = out;
    let interrupted = Arc::new(AtomicBool::new(false));
    {
        let flag = interrupted.clone();
        let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));
    }
    println!("Playing {} song(s) on {name}", items.len());
    let raw = RawMode::enable();
    if raw.is_some() {
        say(
            "Keys: space pause · n next · p previous · [ ] back/forward 10 s · ! silence stuck notes · q quit",
        );
        say("Mode: 0 as written · 1 pianist · 2 live · l lo-fi · r relax (switches mid-song)");
    }
    let (tx, rx) = mpsc::channel();
    let output = mpp_core::session::Output {
        name: name.clone(),
        sink,
        keyboard,
    };
    let session = Session::spawn(
        output,
        items,
        settings.clone(),
        SessionOptions {
            config: config().clone(),
            ..options
        },
        tx,
    );
    let mut settings = settings;
    let mut paused = false;
    let mut position = 0u64;
    loop {
        if raw.is_some() {
            use crossterm::event::{self, Event as TermEvent, KeyCode, KeyEventKind, KeyModifiers};
            while event::poll(Duration::ZERO).unwrap_or(false) {
                if let Ok(TermEvent::Key(k)) = event::read() {
                    if k.kind == KeyEventKind::Release {
                        continue;
                    }
                    let cmd = match k.code {
                        KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                            Some(SessionCommand::Quit)
                        }
                        KeyCode::Char(' ') | KeyCode::Char('k') => {
                            Some(SessionCommand::TogglePause)
                        }
                        KeyCode::Char('n') | KeyCode::Right => Some(SessionCommand::Next),
                        KeyCode::Char('p') | KeyCode::Left => Some(SessionCommand::Previous),
                        KeyCode::Char('[') => {
                            Some(SessionCommand::Seek(position.saturating_sub(10_000_000)))
                        }
                        KeyCode::Char(']') => Some(SessionCommand::Seek(position + 10_000_000)),
                        KeyCode::Char('!') => Some(SessionCommand::Panic),
                        KeyCode::Char('q') | KeyCode::Esc => Some(SessionCommand::Quit),
                        KeyCode::Char(c) => mode_key(&settings, c).map(|s| {
                            settings = s.clone();
                            say(&format!(
                                "\n↻ Switching to: {}",
                                s.label().unwrap_or_else(|| "as written".into())
                            ));
                            SessionCommand::SetSettings(Box::new(s))
                        }),
                        _ => None,
                    };
                    if let Some(c) = cmd {
                        session.send(c);
                    }
                }
            }
        }
        if interrupted.load(Ordering::SeqCst) {
            session.send(SessionCommand::Quit);
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Event::SongStarted {
                index,
                total,
                title,
                info,
                ..
            }) => {
                say(&format!("\n▶ {}/{total} {title}", index + 1));
                for l in info {
                    say(&format!("    {l}"));
                }
            }
            Ok(Event::SongChanged { info, .. }) => {
                for l in info.iter().filter(|l| !l.starts_with("File:")) {
                    say(&format!("    {l}"));
                }
            }
            Ok(Event::Position {
                position_us,
                duration_us,
            }) => {
                position = position_us;
                status(&format!(
                    "  {} {} / {}",
                    if paused { "⏸" } else { "▶" },
                    format_time(position_us),
                    format_time(duration_us)
                ));
            }
            Ok(Event::Paused(p)) => {
                paused = p;
                status(if p {
                    "  ⏸ Paused (space to resume)"
                } else {
                    "  ▶ Resumed"
                });
            }
            Ok(Event::SongFailed { title, error, .. }) => {
                say(&format!("\n✗ Skipping {title}: {error}"))
            }
            Ok(Event::SettingsFailed(e)) => say(&format!("\n✗ Can't switch: {e}")),
            Ok(Event::OutputFailed(e)) => {
                say(&format!("\n✗ Can't send to {name}: {e}"));
                session.send(SessionCommand::Quit);
            }
            Ok(Event::OutputChanged(_)) => {}
            Ok(Event::Stopped) => session.send(SessionCommand::Quit),
            Ok(Event::Finished) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(session);
    drop(raw);
    println!("\r\nDone.");
    Ok(())
}

fn parse_time_sig(s: &str) -> Result<(u8, u8)> {
    let (n, d) = s
        .split_once('/')
        .context("time signature must look like 3/4")?;
    let n: u8 = n
        .trim()
        .parse()
        .context("time signature must look like 3/4")?;
    let d: u8 = d
        .trim()
        .parse()
        .context("time signature must look like 3/4")?;
    if n == 0 || !d.is_power_of_two() || d > 64 {
        bail!("time signature {s} isn't valid");
    }
    Ok((n, d))
}

/// A path that doesn't exist yet: `name.mid`, else `name 2.mid`, `name 3.mid`...
fn unused_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Recording");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("mid");
    (2..)
        .map(|i| p.with_file_name(format!("{stem} {i}.{ext}")))
        .find(|c| !c.exists())
        .unwrap()
}

fn timestamp() -> String {
    // Local time without extra dependencies: ask the OS's `date` where available.
    std::process::Command::new("date")
        .arg("+%Y-%m-%d %H.%M.%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            secs.to_string()
        })
}

fn cmd_record(a: RecordArgs) -> Result<()> {
    let time_signature = parse_time_sig(&a.time_sig)?;
    let base = a
        .output
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("Recording {}.mid", timestamp())));
    let base = if base.extension().is_none() {
        base.with_extension("mid")
    } else {
        base
    };
    let sheet_kind = out_kind(&base)?;
    let sheet_ext = base
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mid")
        .to_string();
    let base = base.with_extension("mid");

    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    let mut _conn = None;
    let name = if let Some(log) = &a.from_log {
        let entries = read_raw_log(log)?;
        let span = entries.last().map(|e| e.0).unwrap_or(0.0) + 1.0;
        let now = Instant::now();
        let base = now
            .checked_sub(Duration::from_secs_f64(span))
            .unwrap_or(now);
        for (secs, bytes) in entries {
            let _ = tx.send((base + Duration::from_secs_f64(secs), bytes));
        }
        drop(tx);
        log.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("raw log")
            .to_string()
    } else {
        let (n, c) =
            ports::open_input(keyboard_port(a.port.as_deref()).as_deref(), move |t, m| {
                let _ = tx.send((t, m.to_vec()));
            })?;
        _conn = Some(c);
        n
    };
    let interrupted = Arc::new(AtomicBool::new(false));
    {
        let flag = interrupted.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
            .context("setting up Ctrl-C")?;
    }
    let mut raw_log = match &a.raw_log {
        Some(p) => Some(std::io::BufWriter::new(
            std::fs::File::create(p).with_context(|| format!("creating {}", p.display()))?,
        )),
        None => None,
    };
    let opened = Instant::now();

    println!(
        "{} {name}",
        if a.from_log.is_some() {
            "Replaying"
        } else {
            "Listening to"
        }
    );
    let wait_msg = if a.from_log.is_some() {
        ""
    } else if a.now {
        "Play when ready; recording starts with the first note. Press Ctrl-C to finish."
    } else {
        "Now select the song on the keyboard (selecting it after this point captures its instrument), \
         then press START/STOP. Recording runs until the song ends or you press START/STOP again. \
         Ctrl-C cancels (or saves, once recording)."
    };
    if !wait_msg.is_empty() {
        println!("{wait_msg}");
    }

    let mut take = 1;
    loop {
        let path = if a.multiple {
            let stem = base
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Recording");
            unused_path(&base.with_file_name(format!("{stem} {take:02}.mid")))
        } else {
            unused_path(&base)
        };
        let title = a.title.clone().unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Recording")
                .to_string()
        });
        let mut rec = Recorder::new(RecorderOptions {
            wait_for_start: !a.now,
            stop_on_stop: !a.ignore_stop,
            silence_timeout: a.silence.map(Duration::from_secs_f64),
            time_signature,
            fallback_bpm: a.bpm,
            title,
            source: name.clone(),
        });
        let mut last_status = Status::Waiting;
        let mut started = None;
        let mut last_draw = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((t, bytes)) => {
                    if let Some(log) = raw_log.as_mut()
                        && bytes != [0xFE]
                    {
                        let _ = writeln!(
                            log,
                            "{:10.4}  {}",
                            t.duration_since(opened).as_secs_f64(),
                            bytes
                                .iter()
                                .map(|b| format!("{b:02X}"))
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                    rec.feed(t, &bytes);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) if a.from_log.is_some() => {
                    interrupted.store(true, Ordering::SeqCst); // end of the log
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("the keyboard disconnected"),
            }
            let s = rec.tick(Instant::now());
            if s != last_status {
                if s == Status::Recording {
                    started = Some(Instant::now());
                    println!("● Recording...");
                }
                last_status = s;
            }
            if s == Status::Recording && last_draw.elapsed() > Duration::from_millis(500) {
                last_draw = Instant::now();
                status(&format!(
                    "  {}  {} notes",
                    format_time(started.map(|s| s.elapsed().as_micros() as u64).unwrap_or(0)),
                    rec.notes()
                ));
            }
            if s == Status::Done || interrupted.load(Ordering::SeqCst) {
                break;
            }
        }
        println!();
        let cancelled_while_waiting = rec.status() == Status::Waiting;
        if cancelled_while_waiting {
            println!("Nothing recorded.");
            break;
        }
        match rec.finish(Instant::now()) {
            Ok(r) => {
                std::fs::write(&path, &r.smf)
                    .with_context(|| format!("writing {}", path.display()))?;
                println!("■ Saved {}", path.display());
                for l in &r.summary {
                    println!("    {l}");
                }
                if sheet_kind != OutKind::Midi {
                    let sheet = unused_path(&path.with_extension(&sheet_ext));
                    let notation = TranscribeOptions {
                        grid: a.grid,
                        time_signature: Some(time_signature),
                        title: a.title.clone(),
                        ..Default::default()
                    };
                    if let Err(e) = write_output(&r.smf, None, &sheet, &notation, None) {
                        println!("Sheet music not saved: {e:#}");
                    }
                }
            }
            Err(e) => println!("Not saved: {e:#}"),
        }
        if !a.multiple || interrupted.load(Ordering::SeqCst) {
            break;
        }
        take += 1;
        println!("\nReady for the next song (Ctrl-C to finish).");
    }
    if let Some(mut log) = raw_log {
        log.flush()?;
        println!("Raw log saved to {}", a.raw_log.as_ref().unwrap().display());
    }
    Ok(())
}

/// Reads a file written by `--raw-log`: lines of "<seconds>  <hex bytes>".
fn read_raw_log(path: &Path) -> Result<Vec<(f64, Vec<u8>)>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut parts = line.split_whitespace();
        let Some(t) = parts.next() else { continue };
        let t: f64 = t
            .parse()
            .with_context(|| format!("{}:{}: bad time", path.display(), n + 1))?;
        let bytes = parts
            .map(|h| u8::from_str_radix(h, 16))
            .collect::<Result<Vec<u8>, _>>()
            .with_context(|| format!("{}:{}: bad byte", path.display(), n + 1))?;
        if !bytes.is_empty() {
            out.push((t, bytes));
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutKind {
    Midi,
    MusicXml,
    Pdf,
    /// Audio from the built-in synth.
    Wav,
}

fn out_kind(p: &Path) -> Result<OutKind> {
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Ok(match ext.as_str() {
        "mid" | "midi" => OutKind::Midi,
        "musicxml" | "xml" | "mxl" => OutKind::MusicXml,
        "pdf" => OutKind::Pdf,
        "wav" => OutKind::Wav,
        "" => bail!(
            "{} needs an extension: .mid, .musicxml, .mxl, .pdf or .wav",
            p.display()
        ),
        other => bail!("can't write .{other} files; use .mid, .musicxml, .mxl, .pdf or .wav"),
    })
}

/// Default output: next to the first input, "<name> - <instrument>.<ext>", never overwriting.
fn default_output(first: &Path, instrument: Option<&str>, to: &str) -> Result<PathBuf> {
    let ext = match to.to_ascii_lowercase().trim_start_matches('.') {
        "mid" | "midi" => "mid",
        "musicxml" | "xml" => "musicxml",
        "mxl" => "mxl",
        "pdf" => "pdf",
        "wav" => "wav",
        other => bail!("--to must be mid, musicxml, mxl, pdf or wav (got {other})"),
    };
    let stem = first
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Score");
    let name = match instrument {
        Some(i) => format!("{stem} - {i}.{ext}"),
        None => format!("{stem}.{ext}"),
    };
    Ok(unused_path(
        &first.with_file_name(name.replace(['/', '\\', ':'], "-")),
    ))
}

fn notation_options(
    n: &NotationArgs,
    time_sig: Option<&str>,
    title: Option<String>,
) -> Result<TranscribeOptions> {
    Ok(TranscribeOptions {
        grid: n.grid,
        time_signature: time_sig.map(parse_time_sig).transpose()?,
        title,
        ..Default::default()
    })
}

fn print_lines(lines: &[String]) {
    for l in lines {
        println!("    {l}");
    }
}

/// Writes a song as MIDI, MusicXML or PDF, by the output's extension. `source_xml` is the
/// original MusicXML; when given, sheet music is made from it rather than transcribed from MIDI.
/// Renders MIDI to a WAV file with the built-in synth.
fn write_wav(smf: &[u8], out: &Path, soundfont: Option<&str>) -> Result<()> {
    let (path, _) = soundfonts::resolve(config(), soundfont)?;
    let font = synth::load_font(&path)?;
    let song = Song::from_smf_bytes(smf, "")?;
    println!(
        "  Rendering with the built-in synth ({})...",
        path.file_stem().unwrap_or_default().to_string_lossy()
    );
    let (l, r) = synth::render(
        &font,
        song.messages.iter().map(|m| (m.at_us, m.msg.as_slice())),
        synth::WAV_SAMPLE_RATE,
        4.0,
    )?;
    let gain = synth::write_wav(out, &l, &r, synth::WAV_SAMPLE_RATE)?;
    println!(
        "  {} of 44.1 kHz stereo audio, its loudest moment at -1 dB ({} {:.1} dB)",
        format_time((l.len() as f64 / synth::WAV_SAMPLE_RATE as f64 * 1e6) as u64),
        if gain >= 1.0 {
            "turned up"
        } else {
            "turned down"
        },
        (20.0 * gain.log10()).abs()
    );
    Ok(())
}

fn cmd_soundfont(c: SoundfontCmd) -> Result<()> {
    let cfg = config();
    match c {
        SoundfontCmd::List => {
            let found = soundfonts::find(cfg);
            let current = soundfonts::resolve(cfg, None);
            println!("SoundFonts for the built-in synth:");
            if found.is_empty() {
                println!("  (none yet)");
            }
            for f in &found {
                let mark = match &current {
                    Ok((p, _)) if *p == f.path => "   ← used",
                    _ => "",
                };
                let size = std::fs::metadata(&f.path)
                    .map(|m| format!("{} MB", m.len() / 1_000_000))
                    .unwrap_or_default();
                println!(
                    "  {:<28} {size:>7}  {}{}{mark}",
                    f.name,
                    f.path.display(),
                    if f.usable {
                        ""
                    } else {
                        "  (not a SoundFont format the synth reads)"
                    }
                );
            }
            match &current {
                Ok((_, from)) => println!("Used: chosen by {from}."),
                Err(e) if !found.is_empty() => println!("Used: none yet ({e})."),
                Err(_) => {}
            }
            println!("Install folder: {}", soundfonts::folder(cfg).display());
            println!("\nTo download (`mpp soundfont install <name>`):");
            for d in soundfonts::DOWNLOADS {
                let have = found
                    .iter()
                    .any(|f| f.name.eq_ignore_ascii_case(d.file.trim_end_matches(".sf2")));
                println!(
                    "  {:<20} {} MB, {} license{}\n      {}",
                    d.name,
                    d.bytes / 1_000_000,
                    d.license,
                    if have { "  (installed)" } else { "" },
                    d.about
                );
            }
            println!("Any other .sf2 works too: `mpp soundfont install <file or https://...sf2>`.");
            Ok(())
        }
        SoundfontCmd::Install { soundfont } => {
            let what = soundfont.as_deref().unwrap_or(soundfonts::DEFAULT_DOWNLOAD);
            let known = soundfonts::DOWNLOADS
                .iter()
                .find(|d| d.name.eq_ignore_ascii_case(what));
            let announce = |url: &str| match known {
                Some(d) => println!(
                    "Downloading {} ({} MB, {} license) from {url}",
                    d.file,
                    d.bytes / 1_000_000,
                    d.license
                ),
                None => println!("Downloading {url}"),
            };
            let path = match soundfonts::install(cfg, what, announce)? {
                soundfonts::Installed::New(p) => {
                    println!("Installed {}", p.display());
                    p
                }
                soundfonts::Installed::Already(p) => {
                    println!("Already installed: {}", p.display());
                    p
                }
            };
            if cfg.soundfont.is_none() {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let file = mpp_core::config::set_value("soundfont", "default", &name)?;
                println!(
                    "The built-in synth now uses it (saved in {}).",
                    file.display()
                );
            }
            Ok(())
        }
        SoundfontCmd::Set { soundfont } => {
            let path = soundfonts::lookup(&soundfonts::find(cfg), &soundfont)?;
            synth::load_font(&path)?;
            // A SoundFont in a folder that's searched is saved by name; any other by its path.
            let found = soundfonts::find(cfg);
            let value = match found.iter().find(|f| f.path == path) {
                Some(f) => f.name.clone(),
                None => path.display().to_string(),
            };
            let file = mpp_core::config::set_value("soundfont", "default", &value)?;
            println!(
                "The built-in synth now uses {} (saved in {}).",
                path.display(),
                file.display()
            );
            Ok(())
        }
        SoundfontCmd::Remove { soundfont } => {
            let path = soundfonts::remove(cfg, &soundfont)?;
            println!("Removed {}", path.display());
            if let Some(d) = &cfg.soundfont
                && soundfonts::lookup(&soundfonts::find(cfg), d).is_err()
            {
                println!(
                    "It was the default; choose another with `mpp soundfont set`, or install one with `mpp soundfont install`."
                );
            }
            Ok(())
        }
    }
}

fn write_output(
    smf: &[u8],
    source_xml: Option<&Path>,
    out: &Path,
    notation: &TranscribeOptions,
    soundfont: Option<&str>,
) -> Result<()> {
    let transcribed = || -> Result<String> {
        let t = mpp_core::transcribe::transcribe(smf, notation)?;
        println!("  Sheet music transcribed from MIDI:");
        print_lines(&t.summary);
        Ok(t.xml)
    };
    match out_kind(out)? {
        OutKind::Midi => {
            std::fs::write(out, smf).with_context(|| format!("writing {}", out.display()))?
        }
        OutKind::MusicXml => {
            let xml = match source_xml {
                Some(p) => mpp_core::musicxml::read_file(p)?,
                None => transcribed()?,
            };
            mpp_core::transcribe::save(&xml, out)?;
        }
        OutKind::Pdf => {
            let temp =
                std::env::temp_dir().join(format!("mpp-engrave-{}.musicxml", std::process::id()));
            let src = match source_xml {
                Some(p) => p.to_path_buf(),
                None => {
                    mpp_core::transcribe::save(&transcribed()?, &temp)?;
                    temp.clone()
                }
            };
            println!("  Engraving with MuseScore...");
            let result = mpp_core::engrave::export(&src, out);
            let _ = std::fs::remove_file(&temp);
            result?;
        }
        OutKind::Wav => write_wav(smf, out, soundfont)?,
    }
    println!("Saved {}", out.display());
    Ok(())
}

/// Describes a MIDI file (after changes) in a few lines. After a performance mode, the
/// "As written" assessment (which suggests one) is left out.
fn describe_result(smf: &[u8], performed: bool) -> Vec<String> {
    let mut lines = describe_smf(smf);
    if performed {
        lines.retain(|l| !l.starts_with("As written"));
    }
    lines
}

/// Describes a MIDI file in a few lines.
fn describe_smf(smf: &[u8]) -> Vec<String> {
    match Song::from_smf_bytes(smf, "") {
        Ok(s) => s.info.describe(s.duration_us),
        Err(_) => Vec::new(),
    }
}

/// Plays MIDI bytes once, as if from a file called `name` (written to a temporary folder).
fn play_bytes(smf: &[u8], name: &Path, args: &OutputArgs) -> Result<()> {
    let dir = std::env::temp_dir().join(format!("mpp-play-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let temp = dir.join(name.file_name().unwrap_or(std::ffi::OsStr::new("song.mid")));
    let temp = if temp.extension().is_some_and(|e| e == "mid") {
        temp
    } else {
        temp.with_extension("mid")
    };
    std::fs::write(&temp, smf)?;
    let result = open_output(args.port.as_deref(), args.soundfont.as_deref()).and_then(|out| {
        let options = SessionOptions {
            reset: args.reset,
            gap: Duration::ZERO,
            ..Default::default()
        };
        play_items(
            vec![Item {
                path: temp.clone(),
                title: None,
            }],
            Settings::default(),
            options,
            out,
        )
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn cmd_convert(a: ConvertArgs) -> Result<()> {
    let xml_inputs = a
        .inputs
        .iter()
        .filter(|p| mpp_core::musicxml::is_musicxml_path(p))
        .count();
    if xml_inputs != 0 && xml_inputs != a.inputs.len() {
        bail!("convert either one MIDI file or MusicXML files, not a mix");
    }
    if xml_inputs == 0 && a.inputs.len() > 1 {
        bail!(
            "convert one MIDI file at a time (several MusicXML files can be joined, one per page)"
        );
    }
    // Saved files stay standard: no keyboard substitutions.
    let lo = load_options(&a.score, &a.channels, &a.perform, Config::default())?;
    let map = lo.channels.clone();
    let shaped = a.perform.shapes_playing();
    let (smf, performance) = if xml_inputs > 1 {
        let joined = mpp_core::musicxml::convert_files(&a.inputs, &a.score.options())?;
        mpp_core::song::transform(&joined.smf, &lo)?
    } else {
        mpp_core::song::load_smf_described(&a.inputs[0], &lo)?
    };
    let out = match &a.output {
        Some(o) => o.clone(),
        None => default_output(
            &a.inputs[0],
            output_label(&a.channels, &a.perform).as_deref(),
            &a.to,
        )?,
    };
    if a.inputs.iter().any(|i| i == &out) {
        bail!(
            "the output would replace the input {}; choose another name with -o",
            out.display()
        );
    }
    if shaped && !matches!(out_kind(&out)?, OutKind::Midi | OutKind::Wav) {
        bail!(
            "--pianist, --live, --relax, --lofi, --normalize and --skip-intro shape how music is played, so they only apply to MIDI (.mid) and audio (.wav) output, not sheet music"
        );
    }
    let source_xml =
        (xml_inputs == 1 && map.is_identity() && a.score.title.is_none() && !a.score.no_repeats)
            .then(|| a.inputs[0].as_path());
    if let Some(d) = map.describe() {
        println!("Changes: {d}");
    }
    if !performance.is_empty() {
        println!("Changes made:");
        print_lines(&performance);
    }
    println!("Result:");
    print_lines(&describe_result(&smf, shaped));
    let mut notation = notation_options(
        &a.notation,
        a.notation.sheet_time_sig.as_deref(),
        a.score.title.clone(),
    )?;
    // A file without a title is named after itself, underscores read as spaces.
    notation.fallback_title = a.inputs[0]
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace('_', " "));
    write_output(
        &smf,
        source_xml,
        &out,
        &notation,
        a.out.soundfont.as_deref(),
    )?;
    if a.play {
        play_bytes(&smf, &out, &a.out)?;
    }
    Ok(())
}

fn cmd_scan(a: ScanArgs) -> Result<()> {
    let lo = load_options(&a.score, &a.channels, &a.perform, Config::default())?;
    let map = lo.channels.clone();
    let out = match &a.output {
        Some(o) => o.clone(),
        None => default_output(
            &a.inputs[0],
            output_label(&a.channels, &a.perform).as_deref(),
            &a.to,
        )?,
    };
    let kind = out_kind(&out)?;
    let work_dir = std::env::temp_dir().join(format!("mpp-scan-{}", std::process::id()));
    let engine = match a.engine {
        Some(e) => e,
        None => omr::choose_engine(&a.inputs)?,
    };
    println!(
        "Recognising {} page(s) with {}. This can take a minute or more per page...",
        a.inputs.len(),
        engine.name()
    );
    let result = omr::recognize(
        &a.inputs,
        &omr::RecognizeOptions {
            engine: Some(engine),
            work_dir: work_dir.clone(),
            verbose: a.verbose,
        },
    );
    let recognition = match result {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&work_dir);
            return Err(e);
        }
    };

    // Keep the MusicXML: recognition is never perfect, and it can be corrected in MuseScore
    // (free) and converted again with `mpp convert`.
    let single_source =
        recognition.musicxml.len() == 1 && map.is_identity() && a.score.title.is_none();
    let mut kept = Vec::new();
    if !a.no_musicxml && !(kind == OutKind::MusicXml && single_source) {
        let stem = out
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Score")
            .to_string();
        let many = recognition.musicxml.len() > 1;
        for (i, x) in recognition.musicxml.iter().enumerate() {
            let ext = x.extension().and_then(|e| e.to_str()).unwrap_or("musicxml");
            let name = if many {
                format!("{stem} page {}.{ext}", i + 1)
            } else {
                format!("{stem} (recognised).{ext}")
            };
            let dest = unused_path(&out.with_file_name(name));
            std::fs::copy(x, &dest).with_context(|| format!("saving {}", dest.display()))?;
            kept.push(dest);
        }
    }
    let result = (|| -> Result<Vec<u8>> {
        let joined = mpp_core::musicxml::convert_files(&recognition.musicxml, &a.score.options())?;
        let smf = if matches!(kind, OutKind::Midi | OutKind::Wav) {
            let (smf, notes) = mpp_core::song::transform(&joined.smf, &lo)?;
            if !notes.is_empty() {
                println!("Changes made:");
                print_lines(&notes);
            }
            smf
        } else {
            map.apply(&joined.smf)?
        };
        if let Some(d) = map.describe() {
            println!("Changes: {d}");
        }
        println!("Result:");
        print_lines(&describe_result(&smf, a.perform.shapes_playing()));
        let notation = notation_options(
            &a.notation,
            a.notation.sheet_time_sig.as_deref(),
            a.score.title.clone(),
        )?;
        let source = if single_source {
            Some(recognition.musicxml[0].as_path())
        } else {
            None
        };
        write_output(&smf, source, &out, &notation, a.out.soundfont.as_deref())?;
        Ok(smf)
    })();
    let _ = std::fs::remove_dir_all(&work_dir);
    let smf = result?;
    if !kept.is_empty() {
        println!("Recognised music saved as MusicXML:");
        for k in &kept {
            println!("    {}", k.display());
        }
        let mut again = String::new();
        if let Some(c) = &a.channels.channels {
            again.push_str(&format!(" -c {c}"));
        }
        if let Some(i) = &a.channels.instrument {
            again.push_str(&format!(" -i \"{i}\""));
        }
        println!(
            "Check it against the sheet: recognition makes mistakes, especially with photos. To fix them, open the \
             MusicXML in MuseScore (free), correct it, save, and run:\n    mpp convert {}{again} -o \"{}\"",
            kept.iter()
                .map(|k| format!("\"{}\"", k.display()))
                .collect::<Vec<_>>()
                .join(" "),
            out.display()
        );
    }
    if a.play {
        play_bytes(&smf, &out, &a.out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_ranges() {
        let v = voice_range("64/0/1-3").unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(
            v[2],
            Voice {
                bank: Some((64, 0)),
                program: 2
            }
        );
        assert_eq!(voice_range("1-8").unwrap().len(), 8);
        assert_eq!(voice_range("violin").unwrap(), vec![Voice::gm(40)]);
        assert_eq!(voice_range("64/0/27").unwrap().len(), 1);
        assert!(voice_range("64/0/5-2").is_err());
        assert!(voice_range("64/0/1-129").is_err());
    }

    #[test]
    fn monitor_reports_voice_selection() {
        let mut banks = [(0u8, 0u8); 16];
        describe_message(&[0xB0, 0, 64], &mut banks);
        describe_message(&[0xB0, 32, 0], &mut banks);
        let line = describe_message(&[0xC0, 26], &mut banks);
        assert!(line.contains("use -i 64/0/27"), "{line}");
        let gm_line = describe_message(&[0xC1, 40], &mut banks);
        assert!(
            gm_line.contains("General MIDI Violin: use -i 41"),
            "{gm_line}"
        );
        assert!(describe_message(&[0x90, 60, 90], &mut banks).contains("note on   C4"));
    }
}
