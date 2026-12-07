// SPDX-License-Identifier: GPL-3.0-or-later
//! The built-in synthesizer: plays MIDI through the computer's speakers with a SoundFont
//! (`.sf2`), for when no MIDI device is connected, and renders songs to WAV files.
//!
//! Sound comes from [`oxisynth`], a Rust port of FluidSynth, and goes to the speakers through
//! [`cpal`] (CoreAudio, WASAPI or ALSA). It applies a SoundFont's modulators, which shape how
//! loud and bright each velocity layer sounds, and handles the pedals as a piano does. Two
//! things a keyboard does that it doesn't are added here: resets from SysEx (GM, XG and GS
//! System On) and brightness (CC 74), which lo-fi and relax use for their warmer tone.
//!
//! Live playback: each message is stamped with the time the player sent it, and the audio
//! thread plays it [`LATENCY`] later at that exact sample, so timing doesn't depend on when
//! the sound card asks for the next buffer.

use anyhow::{Context, Result, anyhow, bail};
use oxisynth::{MidiEvent, SoundFont, Synth, SynthDescriptor};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::messages::{GM_SYSTEM_ON, GS_RESET, XG_SYSTEM_ON};
use crate::ports::MidiSink;

/// How long after the player sends a message it is heard. Long enough to cover the sound
/// card's buffer, so every message lands at its own sample.
pub const LATENCY: Duration = Duration::from_millis(60);

/// The sample rate for WAV files.
pub const WAV_SAMPLE_RATE: u32 = 44_100;

/// The name the synthesizer goes by, as a port: `--port synth`.
pub const PORT_NAME: &str = "Built-in synth";

/// The synthesizer's volume: matches what the earlier synthesizer gave at its volume 1.0 for
/// music played as written (measured), so the speakers aren't suddenly louder or quieter.
/// `soft_limit` catches the loudest moments of busy songs.
const GAIN: f32 = 0.7;

/// A SoundFont (`.sf2`, or compressed `.sf3`), read and checked. Each synthesizer needs its
/// own copy of the instruments: the first takes the one read here; later ones read the file
/// again (a fraction of a second).
pub struct Font {
    path: PathBuf,
    first: Mutex<Option<SoundFont>>,
}

impl Font {
    fn take(&self) -> Result<SoundFont> {
        if let Some(f) = self.first.lock().ok().and_then(|mut f| f.take()) {
            return Ok(f);
        }
        read_font(&self.path)
    }
}

fn read_font(path: &Path) -> Result<SoundFont> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut reader = std::io::BufReader::new(file);
    SoundFont::load(&mut reader)
        .map_err(|e| anyhow!("{} isn't a usable SoundFont: {e:?}", path.display()))
}

/// Loads a SoundFont.
pub fn load_font(path: &Path) -> Result<Arc<Font>> {
    let font = read_font(path)?;
    Ok(Arc::new(Font {
        path: path.to_path_buf(),
        first: Mutex::new(Some(font)),
    }))
}

/// Turns MIDI messages into sound.
pub struct Renderer {
    synth: Synth,
    sample_rate: f32,
    /// Brightness (CC 74) on each channel; 64 is neutral.
    brightness: [u8; 16],
    /// Channels that have played a note since the last reset.
    playing: [bool; 16],
    tone: Option<Tone>,
}

impl Renderer {
    pub fn new(font: &Font, sample_rate: u32) -> Result<Renderer> {
        let mut synth = Synth::new(SynthDescriptor {
            sample_rate: sample_rate as f32,
            gain: GAIN,
            ..Default::default()
        })
        .map_err(|e| anyhow!("starting the synthesizer: {e:?}"))?;
        synth.add_font(font.take()?, true);
        Ok(Renderer {
            synth,
            sample_rate: sample_rate as f32,
            brightness: [64; 16],
            playing: [false; 16],
            tone: None,
        })
    }

    /// Plays one MIDI message.
    pub fn message(&mut self, msg: &[u8]) {
        let Some(&status) = msg.first() else { return };
        if status == 0xF0 {
            if let Some(db) = gain_of(msg) {
                self.synth.set_gain(GAIN * 10f32.powf(db as f32 / 20.0));
                return;
            }
            if is_reset(msg) {
                let _ = self.synth.send_event(MidiEvent::SystemReset);
                self.brightness = [64; 16];
                self.playing = [false; 16];
                self.update_tone();
            }
            return;
        }
        if !(0x80..0xF0).contains(&status) {
            return;
        }
        let (kind, channel) = (status & 0xF0, status & 0x0F);
        let ch = channel as usize;
        let d1 = msg.get(1).copied().unwrap_or(0) & 0x7F;
        let d2 = msg.get(2).copied().unwrap_or(0) & 0x7F;
        match (kind, d1) {
            (0xB0, 74) => {
                self.brightness[ch] = d2;
                self.update_tone();
            }
            (0xB0, 121) => {
                self.brightness[ch] = 64;
                self.update_tone();
            }
            // Channel 10 is drums: its tone doesn't decide the mix's.
            (0x90, _) if d2 > 0 && ch != 9 && !self.playing[ch] => {
                self.playing[ch] = true;
                self.update_tone();
            }
            _ => {}
        }
        let event = match kind {
            0x90 if d2 > 0 => MidiEvent::NoteOn {
                channel,
                key: d1,
                vel: d2,
            },
            0x80 | 0x90 => MidiEvent::NoteOff { channel, key: d1 },
            0xA0 => MidiEvent::PolyphonicKeyPressure {
                channel,
                key: d1,
                value: d2,
            },
            0xB0 => MidiEvent::ControlChange {
                channel,
                ctrl: d1,
                value: d2,
            },
            0xC0 => MidiEvent::ProgramChange {
                channel,
                program_id: d1,
            },
            0xD0 => MidiEvent::ChannelPressure { channel, value: d1 },
            0xE0 => MidiEvent::PitchBend {
                channel,
                value: (d2 as u16) << 7 | d1 as u16,
            },
            _ => return,
        };
        let _ = self.synth.send_event(event);
    }

    /// The overall volume (0.7 by default).
    pub fn set_volume(&mut self, volume: f32) {
        self.synth.set_gain(volume);
    }

    /// Renders the next `left.len()` samples.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.synth.write((&mut left[..], &mut right[..]));
        if let Some(t) = &mut self.tone {
            t.process(left, right);
        }
    }

    /// The synthesizer mixes every channel together, so the darker tone that brightness below
    /// 64 asks for is applied to the whole mix, following the brightest channel that is
    /// playing: nothing ends up darker than asked.
    fn update_tone(&mut self) {
        let level = (0..16)
            .filter(|&c| self.playing[c])
            .map(|c| self.brightness[c])
            .max()
            .unwrap_or(64);
        match tone_cutoff(level) {
            None => self.tone = None,
            Some(hz) => {
                if self.tone.as_ref().is_none_or(|t| t.cutoff != hz) {
                    let mut t = Tone::new(hz, self.sample_rate);
                    if let Some(old) = &self.tone {
                        t.state = old.state;
                    }
                    self.tone = Some(t);
                }
            }
        }
    }
}

/// The low-pass cutoff for a brightness below neutral: from 18 kHz just under 64 down to
/// 300 Hz at 0, evenly in pitch. Lo-fi's 45 is about 5 kHz; relax's 58 about 12 kHz.
fn tone_cutoff(brightness: u8) -> Option<f32> {
    if brightness >= 64 {
        return None;
    }
    Some(300.0 * 60f32.powf(brightness as f32 / 64.0))
}

/// GM, GM2, XG and GS resets, which the synthesizer itself ignores.
fn is_reset(msg: &[u8]) -> bool {
    msg == GM_SYSTEM_ON
        || matches!(msg, [0xF0, 0x7E, _, 0x09, 0x01 | 0x03, 0xF7])
        || msg == XG_SYSTEM_ON
        || matches!(msg, [0xF0, 0x43, d, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7] if d & 0xF0 == 0x10)
        || msg == GS_RESET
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

/// A two-pole low-pass filter (Butterworth), one per stereo side.
struct Tone {
    cutoff: f32,
    b: [f32; 3],
    a: [f32; 2],
    /// x1, x2, y1, y2 for left, then right.
    state: [[f32; 4]; 2],
}

impl Tone {
    fn new(cutoff: f32, sample_rate: f32) -> Tone {
        let w = 2.0 * std::f32::consts::PI * cutoff.min(sample_rate * 0.45) / sample_rate;
        let alpha = w.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let cos = w.cos();
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - cos) / a0;
        Tone {
            cutoff,
            b: [b1 / 2.0, b1, b1 / 2.0],
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            state: [[0.0; 4]; 2],
        }
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (side, buf) in [left, right].into_iter().enumerate() {
            let [mut x1, mut x2, mut y1, mut y2] = self.state[side];
            for s in buf.iter_mut() {
                let x = *s;
                let y = self.b[0] * x + self.b[1] * x1 + self.b[2] * x2
                    - self.a[0] * y1
                    - self.a[1] * y2;
                (x2, x1, y2, y1) = (x1, x, y1, y);
                *s = y;
            }
            self.state[side] = [x1, x2, y1, y2];
        }
    }
}

/// Renders timed messages (microseconds from the start) to stereo samples, with up to
/// `tail` seconds after the last message for notes to ring out.
pub fn render<'a>(
    font: &Font,
    messages: impl IntoIterator<Item = (u64, &'a [u8])>,
    sample_rate: u32,
    tail: f64,
) -> Result<(Vec<f32>, Vec<f32>)> {
    let mut r = Renderer::new(font, sample_rate)?;
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let frame_at = |us: u64| (us as f64 * sample_rate as f64 / 1e6).round() as usize;
    for (at, msg) in messages {
        let to = frame_at(at);
        if to > left.len() {
            let from = left.len();
            left.resize(to, 0.0);
            right.resize(to, 0.0);
            r.render(&mut left[from..], &mut right[from..]);
        }
        r.message(msg);
    }
    // Ring out in steps, stopping once it's silent.
    let step = sample_rate as usize / 10;
    let end = left.len() + (tail * sample_rate as f64) as usize;
    while left.len() < end {
        let from = left.len();
        left.resize(from + step, 0.0);
        right.resize(from + step, 0.0);
        r.render(&mut left[from..], &mut right[from..]);
        let loudest = left[from..]
            .iter()
            .chain(&right[from..])
            .fold(0f32, |m, s| m.max(s.abs()));
        if loudest < 1e-4 {
            break;
        }
    }
    Ok((left, right))
}

/// The loudest a WAV file's samples get: -1 dB.
pub const WAV_PEAK: f32 = 0.891;

/// Writes stereo samples as a 16-bit WAV file, made as loud as it can be without clipping
/// (its loudest moment at [`WAV_PEAK`]). Returns the gain applied.
pub fn write_wav(path: &Path, left: &[f32], right: &[f32], sample_rate: u32) -> Result<f32> {
    let peak = left.iter().chain(right).fold(0f32, |m, s| m.max(s.abs()));
    let gain = if peak > 1e-6 { WAV_PEAK / peak } else { 1.0 };
    let frames = left.len().min(right.len());
    let data_len = (frames * 4) as u32;
    let mut out = Vec::with_capacity(44 + frames * 4);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        for s in [left[i], right[i]] {
            let v = (s * gain * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
    Ok(gain)
}

/// Plays to the speakers. Messages carry the time they were sent; see the module notes.
pub struct SynthSink {
    messages: Sender<(Instant, Vec<u8>)>,
    tap: Tap,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl SynthSink {
    /// Starts the synthesizer on the default audio output. Returns it and the output's name.
    pub fn open(font: &Arc<Font>) -> Result<(SynthSink, String)> {
        let (messages, rx) = mpsc::channel();
        let (stop, stop_rx) = mpsc::channel::<()>();
        let (ready, ready_rx) = mpsc::channel::<Result<String>>();
        let font = font.clone();
        let tap = Tap::default();
        let tap_audio = tap.clone();
        // The audio stream can't move between threads on every system, so it lives on its own.
        let thread = std::thread::Builder::new()
            .name("mpp-synth".into())
            .spawn(move || match start_stream(&font, rx, tap_audio) {
                Ok((stream, name)) => {
                    let _ = ready.send(Ok(name));
                    let _ = stop_rx.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready.send(Err(e));
                }
            })
            .context("starting the synthesizer thread")?;
        let name = ready_rx
            .recv()
            .map_err(|_| anyhow!("the synthesizer stopped while starting"))??;
        Ok((
            SynthSink {
                messages,
                tap,
                stop: Some(stop),
                thread: Some(thread),
            },
            name,
        ))
    }
}

impl SynthSink {
    /// What it's playing, for a level meter.
    pub fn tap(&self) -> Tap {
        self.tap.clone()
    }
}

/// The last moments of what the synth played (mono), for a level meter. The audio thread only
/// writes when the meter isn't reading, so it never waits.
#[derive(Clone, Default)]
pub struct Tap(Arc<std::sync::Mutex<TapInner>>);

#[derive(Default)]
struct TapInner {
    ring: Vec<f32>,
    write: usize,
    sample_rate: f64,
}

/// Samples looked at for each reading: about 46 ms at 44.1 kHz.
const TAP_WINDOW: usize = 2048;

impl Tap {
    fn push(&self, sample_rate: f64, left: &[f32], right: &[f32]) {
        let Ok(mut t) = self.0.try_lock() else {
            return;
        };
        if t.ring.len() != TAP_WINDOW {
            t.ring = vec![0.0; TAP_WINDOW];
        }
        t.sample_rate = sample_rate;
        for (l, r) in left.iter().zip(right) {
            let w = t.write;
            t.ring[w] = (l + r) * 0.5;
            t.write = (w + 1) % TAP_WINDOW;
        }
    }

    /// How loud each of `bands` frequency bands is, 0–1 (−60 dB to full scale), spaced evenly
    /// in pitch from `low` to `high` Hz. `None` before anything has played.
    pub fn bands(&self, bands: usize, low: f64, high: f64) -> Option<Vec<f32>> {
        let (samples, rate) = {
            let t = self.0.lock().ok()?;
            if t.ring.len() != TAP_WINDOW || t.sample_rate <= 0.0 {
                return None;
            }
            let mut v = Vec::with_capacity(TAP_WINDOW);
            v.extend_from_slice(&t.ring[t.write..]);
            v.extend_from_slice(&t.ring[..t.write]);
            (v, t.sample_rate)
        };
        Some(spectrum_bands(&samples, rate, bands, low, high))
    }
}

/// Band levels of a block of samples (its length a power of two): a Hann-windowed FFT, each
/// band's power summed and scaled so a full-scale sine reads 1.
fn spectrum_bands(samples: &[f32], rate: f64, bands: usize, low: f64, high: f64) -> Vec<f32> {
    let n = samples.len();
    let mut re: Vec<f64> = samples
        .iter()
        .enumerate()
        .map(|(i, &x)| {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
            x as f64 * w
        })
        .collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    // A full-scale sine through a Hann window peaks at n/4 in its bin, spread over about
    // three bins (1.5 times its peak power in all).
    let full = (n as f64 / 4.0).powi(2) * 1.5;
    let hz = |bin: usize| bin as f64 * rate / n as f64;
    let ratio = (high / low).powf(1.0 / bands as f64);
    (0..bands)
        .map(|b| {
            let (from, to) = (low * ratio.powi(b as i32), low * ratio.powi(b as i32 + 1));
            let power: f64 = (1..n / 2)
                .filter(|&k| hz(k) >= from && hz(k) < to)
                .map(|k| re[k] * re[k] + im[k] * im[k])
                .sum();
            // A band narrower than a bin takes the bin it falls in.
            let power = if power == 0.0 {
                let k = ((from + to) / 2.0 * n as f64 / rate).round() as usize;
                if k > 0 && k < n / 2 {
                    re[k] * re[k] + im[k] * im[k]
                } else {
                    0.0
                }
            } else {
                power
            };
            let db = 10.0 * (power / full).max(1e-12).log10();
            ((db + 60.0) / 60.0).clamp(0.0, 1.0) as f32
        })
        .collect()
}

/// In-place radix-2 FFT (the length must be a power of two).
fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * std::f64::consts::PI / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (angle * k as f64).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

impl MidiSink for SynthSink {
    fn send(&mut self, msg: &[u8]) -> Result<()> {
        self.messages
            .send((Instant::now(), msg.to_vec()))
            .map_err(|_| anyhow!("the synthesizer stopped"))
    }

    fn set_gain_db(&mut self, db: f64) -> Result<()> {
        self.send(&gain_message(db))
    }
}

/// The synth's own message for a change of overall level, in dB from the usual: a system
/// exclusive message with the ID for non-commercial use (0x7D), so it stays in time with the
/// notes. It's only ever sent to the built-in synth.
pub fn gain_message(db: f64) -> Vec<u8> {
    let v = ((db * 10.0).round() as i32 + 8192).clamp(0, 16383) as u16;
    vec![
        0xF0,
        0x7D,
        b'm',
        b'p',
        b'g',
        (v >> 7) as u8,
        (v & 0x7F) as u8,
        0xF7,
    ]
}

fn gain_of(msg: &[u8]) -> Option<f64> {
    match msg {
        [0xF0, 0x7D, b'm', b'p', b'g', hi, lo, 0xF7] => {
            Some((((*hi as i32) << 7 | *lo as i32) - 8192) as f64 / 10.0)
        }
        _ => None,
    }
}

impl Drop for SynthSink {
    fn drop(&mut self) {
        // Let the last messages play and the notes ring out briefly before stopping.
        std::thread::sleep(LATENCY + Duration::from_millis(400));
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What [`Live`] drives: the synthesizer, or a stand-in in tests.
trait Engine {
    fn message(&mut self, msg: &[u8]);
    fn render(&mut self, left: &mut [f32], right: &mut [f32]);
}

impl Engine for Renderer {
    fn message(&mut self, msg: &[u8]) {
        Renderer::message(self, msg)
    }
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        Renderer::render(self, left, right)
    }
}

/// The audio thread's side: places each message at its sample.
struct Live<E: Engine> {
    renderer: E,
    rx: Receiver<(Instant, Vec<u8>)>,
    pending: VecDeque<(Instant, Vec<u8>)>,
    sample_rate: f64,
    /// Times are seconds since this instant.
    base: Instant,
    /// When the first sample was due (seconds since `base`), corrected slowly for drift
    /// between the sound card's clock and the computer's.
    origin: Option<f64>,
    frames: u64,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl<E: Engine> Live<E> {
    fn fill(&mut self, n: usize) {
        let now = self.base.elapsed().as_secs_f64();
        self.fill_at(n, now);
    }

    /// Fills the next `n` samples, the sound card asking for them `now` seconds after `base`.
    fn fill_at(&mut self, n: usize, now: f64) {
        let elapsed = self.frames as f64 / self.sample_rate;
        let origin = match self.origin {
            // A large jump (the first buffer, or the sound card stalled): start over.
            Some(o) if (now - (o + elapsed)).abs() < 0.1 => o + (now - (o + elapsed)) * 0.01,
            _ => now - elapsed,
        };
        self.origin = Some(origin);
        let start = origin + elapsed;
        while let Ok(m) = self.rx.try_recv() {
            self.pending.push_back(m);
        }
        self.left.resize(n, 0.0);
        self.right.resize(n, 0.0);
        let mut pos = 0;
        while let Some((sent, _)) = self.pending.front() {
            let due =
                sent.saturating_duration_since(self.base).as_secs_f64() + LATENCY.as_secs_f64();
            let at = ((due - start) * self.sample_rate).max(0.0) as usize;
            if at >= n {
                break;
            }
            if at > pos {
                self.renderer
                    .render(&mut self.left[pos..at], &mut self.right[pos..at]);
                pos = at;
            }
            let (_, msg) = self.pending.pop_front().unwrap();
            self.renderer.message(&msg);
        }
        if pos < n {
            self.renderer
                .render(&mut self.left[pos..n], &mut self.right[pos..n]);
        }
        self.frames += n as u64;
    }
}

fn start_stream(
    font: &Font,
    rx: Receiver<(Instant, Vec<u8>)>,
    tap: Tap,
) -> Result<(cpal::Stream, String)> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("no audio output found for the built-in synth"))?;
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "the default audio output".into());
    let supported = device
        .default_output_config()
        .map_err(|e| anyhow!("audio output {name}: {e}"))?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let renderer = Renderer::new(font, config.sample_rate)?;
    let live = Live {
        renderer,
        rx,
        pending: VecDeque::new(),
        sample_rate: config.sample_rate as f64,
        base: Instant::now(),
        origin: None,
        frames: 0,
        left: Vec::new(),
        right: Vec::new(),
    };
    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, &config, live, tap),
        cpal::SampleFormat::I16 => build::<i16>(&device, &config, live, tap),
        cpal::SampleFormat::I32 => build::<i32>(&device, &config, live, tap),
        cpal::SampleFormat::U16 => build::<u16>(&device, &config, live, tap),
        cpal::SampleFormat::F64 => build::<f64>(&device, &config, live, tap),
        other => bail!("audio output {name} uses {other:?} samples, which aren't supported"),
    }
    .map_err(|e| anyhow!("opening audio output {name}: {e}"))?;
    stream
        .play()
        .map_err(|e| anyhow!("starting audio output {name}: {e}"))?;
    Ok((stream, name))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut live: Live<Renderer>,
    tap: Tap,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let channels = config.channels as usize;
    device.build_output_stream(
        *config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let n = data.len() / channels.max(1);
            live.fill(n);
            tap.push(live.sample_rate, &live.left[..n], &live.right[..n]);
            for (i, frame) in data.chunks_mut(channels).enumerate() {
                let (l, r) = (soft_limit(live.left[i]), soft_limit(live.right[i]));
                for (c, s) in frame.iter_mut().enumerate() {
                    let v = match (channels, c) {
                        (1, _) => (l + r) * 0.5,
                        (_, 0) => l,
                        (_, 1) => r,
                        _ => 0.0,
                    };
                    *s = T::from_sample(v);
                }
            }
        },
        |e| eprintln!("Audio output: {e}"),
        None,
    )
}

/// Leaves samples below 0.8 alone and bends louder ones smoothly towards 1, instead of
/// clipping them.
fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.8 {
        x
    } else {
        x.signum() * (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_level_message_carries_its_decibels() {
        for db in [0.0, 3.2, -4.5, 6.0] {
            assert_eq!(gain_of(&gain_message(db)), Some(db));
        }
        assert_eq!(gain_of(&[0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7]), None);
    }

    use super::*;

    #[test]
    fn the_level_meter_finds_a_tone_in_its_band() {
        let rate = 44_100.0;
        let tap = Tap::default();
        assert!(tap.bands(28, 40.0, 14_000.0).is_none());
        let sine: Vec<f32> = (0..4096)
            .map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / rate).sin() as f32)
            .collect();
        tap.push(rate, &sine, &sine);
        let bands = tap.bands(28, 40.0, 14_000.0).unwrap();
        let ratio: f64 = (14_000.0f64 / 40.0).powf(1.0 / 28.0);
        let want = ((440.0f64 / 40.0).ln() / ratio.ln()).floor() as usize;
        let loudest = (0..28)
            .max_by(|&a, &b| bands[a].total_cmp(&bands[b]))
            .unwrap();
        assert_eq!(loudest, want, "{bands:?}");
        assert!(
            bands[want] > 0.9,
            "a full-scale tone reads near 1: {}",
            bands[want]
        );
        assert!(bands[want + 4] < 0.3 && bands[0] < 0.3, "{bands:?}");
        // Silence reads 0.
        let quiet = vec![0.0f32; 4096];
        tap.push(rate, &quiet, &quiet);
        assert!(
            tap.bands(28, 40.0, 14_000.0)
                .unwrap()
                .iter()
                .all(|&b| b == 0.0)
        );
    }

    #[test]
    fn resets_are_recognised() {
        assert!(is_reset(&GM_SYSTEM_ON));
        assert!(is_reset(&XG_SYSTEM_ON));
        assert!(is_reset(&GS_RESET));
        assert!(!is_reset(&[
            0xF0, 0x43, 0x10, 0x4C, 0x02, 0x01, 0x00, 0x01, 0xF7
        ]));
    }

    #[test]
    fn darker_brightness_lowers_the_cutoff() {
        assert_eq!(tone_cutoff(64), None);
        assert_eq!(tone_cutoff(100), None);
        let lofi = tone_cutoff(45).unwrap();
        let relax = tone_cutoff(58).unwrap();
        assert!((4000.0..7000.0).contains(&lofi), "{lofi}");
        assert!((10000.0..15000.0).contains(&relax), "{relax}");
        // The filter passes low notes and cuts high ones.
        let level = |hz: f32| {
            let mut t = Tone::new(lofi, 44100.0);
            let mut l: Vec<f32> = (0..44100)
                .map(|i| (i as f32 * hz * 2.0 * std::f32::consts::PI / 44100.0).sin())
                .collect();
            let mut r = l.clone();
            t.process(&mut l, &mut r);
            l[22050..].iter().fold(0f32, |m, s| m.max(s.abs()))
        };
        assert!(level(200.0) > 0.95);
        assert!(level(15000.0) < 0.15);
    }

    /// Notes down where each message lands, in samples.
    #[derive(Default)]
    struct Recorder {
        at: usize,
        got: Vec<(usize, u8)>,
    }

    impl Engine for Recorder {
        fn message(&mut self, msg: &[u8]) {
            self.got.push((self.at, msg[1]));
        }
        fn render(&mut self, left: &mut [f32], _: &mut [f32]) {
            self.at += left.len();
        }
    }

    #[test]
    fn messages_play_at_their_own_sample_whenever_the_sound_card_asks() {
        let (tx, rx) = mpsc::channel();
        let base = Instant::now();
        let mut live = Live {
            renderer: Recorder::default(),
            rx,
            pending: VecDeque::new(),
            sample_rate: 48_000.0,
            base,
            origin: None,
            frames: 0,
            left: Vec::new(),
            right: Vec::new(),
        };
        // Notes sent 10 ms apart, the sound card asking for 512 samples (10.7 ms) at a time,
        // each request up to 3 ms late.
        for k in 0..20u8 {
            tx.send((
                base + Duration::from_millis(10 * k as u64),
                vec![0x90, k, 100],
            ))
            .unwrap();
        }
        let jitter = [0.0, 0.003, 0.001, 0.0025, 0.0005];
        for i in 0..60 {
            let on_time = i as f64 * 512.0 / 48_000.0;
            live.fill_at(512, on_time + jitter[i % jitter.len()]);
        }
        let got = &live.renderer.got;
        assert_eq!(got.len(), 20);
        // Each lands LATENCY after it was sent, give or take the slow clock correction (well
        // under a millisecond), though requests were up to 3 ms late.
        for &(at, k) in got {
            let want = (10.0 * k as f64 / 1000.0 + LATENCY.as_secs_f64()) * 48_000.0;
            assert!(
                (at as f64 - want).abs() <= 24.0,
                "note {k} at {at}, wanted {want}"
            );
        }
        // Evenly spaced, as sent.
        for w in got.windows(2) {
            assert!((w[1].0 as i64 - w[0].0 as i64 - 480).abs() <= 2, "{w:?}");
        }
    }

    #[test]
    fn loud_moments_are_limited_smoothly() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.8), -0.8);
        assert!(soft_limit(3.0) <= 1.0 && soft_limit(3.0) > 0.99);
        assert!(soft_limit(0.85) < 0.85 && soft_limit(0.85) > 0.84);
        assert!(soft_limit(-0.9) > -0.9 && soft_limit(-0.9) < -0.8);
    }

    #[test]
    fn wav_files_have_a_standard_header() {
        let dir = std::env::temp_dir().join(format!("mpp-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        let gain = write_wav(&p, &[0.0, 2.0], &[0.0, -2.0], 44100).unwrap();
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(&b[8..16], b"WAVEfmt ");
        assert_eq!(b.len(), 44 + 8);
        assert!(
            (gain - WAV_PEAK / 2.0).abs() < 1e-6,
            "turned down to avoid clipping"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
