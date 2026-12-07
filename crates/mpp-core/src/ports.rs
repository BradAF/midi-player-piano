// SPDX-License-Identifier: GPL-3.0-or-later
//! Finding and opening MIDI ports (CoreMIDI on macOS, WinMM on Windows, ALSA on Linux).

use anyhow::{Result, anyhow, bail};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::time::{Duration, Instant};

const CLIENT: &str = "MIDI Player Piano";

/// Names that suggest a real keyboard, used to pick a port when none is given.
const KEYBOARD_HINTS: &[&str] = &[
    "dgx",
    "psr",
    "yamaha",
    "digital keyboard",
    "clavinova",
    "casio",
    "roland",
    "korg",
    "kawai",
];
/// Ports that are never the keyboard.
const SOFTWARE_PORTS: &[&str] = &["iac", "through", "midi player piano", "network", "session"];

/// Where to send MIDI messages. Implemented for real ports and for tests.
pub trait MidiSink: Send {
    fn send(&mut self, msg: &[u8]) -> Result<()>;

    /// Raises or lowers the overall level by `db` from the usual, from now on: only the
    /// built-in synth can (a keyboard keeps its own volume knob).
    fn set_gain_db(&mut self, _db: f64) -> Result<()> {
        Ok(())
    }
}

impl MidiSink for MidiOutputConnection {
    fn send(&mut self, msg: &[u8]) -> Result<()> {
        MidiOutputConnection::send(self, msg).map_err(|e| anyhow!("sending MIDI: {e}"))
    }
}

/// Sends nowhere: for when no output is available yet.
pub struct NullSink;

impl MidiSink for NullSink {
    fn send(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// Collects messages in memory; for tests and previews.
#[derive(Default, Clone)]
pub struct MemorySink(pub std::sync::Arc<std::sync::Mutex<Vec<Sent>>>);

/// A message and when it was sent.
pub type Sent = (Instant, Vec<u8>);

impl MidiSink for MemorySink {
    fn send(&mut self, msg: &[u8]) -> Result<()> {
        self.0.lock().unwrap().push((Instant::now(), msg.to_vec()));
        Ok(())
    }
}

/// Creates a MIDI client, retrying briefly. The system's MIDI service occasionally refuses a
/// new client for a moment, for example just after another program (or a previous `mpp`)
/// closed its own.
fn retry<T>(mut create: impl FnMut() -> Result<T, midir::InitError>) -> Result<T> {
    let mut wait = Duration::from_millis(50);
    for _ in 0..5 {
        if let Ok(v) = create() {
            return Ok(v);
        }
        std::thread::sleep(wait);
        wait *= 2;
    }
    create().map_err(|e| {
        anyhow!("{e}: the system's MIDI service didn't respond. Wait a moment and try again")
    })
}

/// A port whose name suggests a keyboard (DGX, PSR, Yamaha, Casio, Roland...).
pub fn looks_like_keyboard(name: &str) -> bool {
    let n = name.to_lowercase();
    KEYBOARD_HINTS.iter().any(|h| n.contains(h))
}

/// A port that is never a keyboard: a software bus such as macOS's IAC Driver.
pub fn is_software(name: &str) -> bool {
    let n = name.to_lowercase();
    !KEYBOARD_HINTS.iter().any(|h| n.contains(h)) && SOFTWARE_PORTS.iter().any(|s| n.contains(s))
}

pub fn output_names() -> Result<Vec<String>> {
    let out = retry(|| MidiOutput::new(CLIENT))?;
    Ok(out
        .ports()
        .iter()
        .filter_map(|p| out.port_name(p).ok())
        .collect())
}

pub fn input_names() -> Result<Vec<String>> {
    let input = retry(|| MidiInput::new(CLIENT))?;
    Ok(input
        .ports()
        .iter()
        .filter_map(|p| input.port_name(p).ok())
        .collect())
}

/// Chooses a port: the one matching `query` (case-insensitive substring), else the
/// `MPP_PORT` environment variable, else a port that looks like a keyboard, else the only port.
pub fn choose(names: &[String], query: Option<&str>) -> Result<usize> {
    let env = std::env::var("MPP_PORT").ok();
    let query = query.or(env.as_deref());
    if names.is_empty() {
        bail!("no MIDI ports found. Is the keyboard connected and switched on?");
    }
    let list = || {
        names
            .iter()
            .map(|n| format!("  {n}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    if let Some(q) = query {
        let q = q.to_lowercase();
        if let Some(i) = names.iter().position(|n| n.to_lowercase() == q) {
            return Ok(i);
        }
        let hits: Vec<usize> = (0..names.len())
            .filter(|&i| names[i].to_lowercase().contains(&q))
            .collect();
        return match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(anyhow!("no MIDI port matches \"{q}\". Ports:\n{}", list())),
            _ => Err(anyhow!(
                "\"{q}\" matches several ports; be more specific. Ports:\n{}",
                list()
            )),
        };
    }
    let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    if let Some(i) = lower
        .iter()
        .position(|n| KEYBOARD_HINTS.iter().any(|h| n.contains(h)))
    {
        return Ok(i);
    }
    let hardware: Vec<usize> = (0..names.len())
        .filter(|&i| !SOFTWARE_PORTS.iter().any(|s| lower[i].contains(s)))
        .collect();
    match hardware.as_slice() {
        [one] => Ok(*one),
        _ if names.len() == 1 => Ok(0),
        _ => Err(anyhow!(
            "several MIDI ports found; choose one with --port. Ports:\n{}",
            list()
        )),
    }
}

/// Opens an output port.
pub fn open_output(query: Option<&str>) -> Result<(String, MidiOutputConnection)> {
    let out = retry(|| MidiOutput::new(CLIENT))?;
    let ports = out.ports();
    let names: Vec<String> = ports
        .iter()
        .map(|p| out.port_name(p).unwrap_or_default())
        .collect();
    let i = choose(&names, query)?;
    let conn = out
        .connect(&ports[i], "out")
        .map_err(|e| anyhow!("opening {}: {e}", names[i]))?;
    Ok((names[i].clone(), conn))
}

/// The ports available, for [`PortWatcher`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortList {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
}

/// Watches for ports appearing and disappearing (a keyboard switched on or off), checking
/// every `every`. The MIDI services don't announce changes in a way every system supports, so
/// it asks; listing ports takes well under a millisecond. It also notices the computer waking
/// from sleep, after which a USB keyboard's open connection may no longer reach it.
pub struct PortWatcher {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PortWatcher {
    /// Calls `changed` with the ports straight away, then whenever they change or the computer
    /// wakes from sleep (the second argument says it just woke).
    pub fn spawn(
        every: Duration,
        mut changed: impl FnMut(&PortList, bool) + Send + 'static,
    ) -> Result<PortWatcher> {
        let out = retry(|| MidiOutput::new(CLIENT))?;
        let input = retry(|| MidiInput::new(CLIENT))?;
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("mpp-ports".into())
            .spawn(move || {
                let mut last: Option<PortList> = None;
                // The wall clock, which (unlike `Instant` on some systems) runs on in sleep.
                let mut checked = std::time::SystemTime::now();
                loop {
                    let wall = std::time::SystemTime::now();
                    let woke = wall
                        .duration_since(checked)
                        .is_ok_and(|d| d > every + Duration::from_secs(5));
                    checked = wall;
                    let now = PortList {
                        outputs: out
                            .ports()
                            .iter()
                            .filter_map(|p| out.port_name(p).ok())
                            .collect(),
                        inputs: input
                            .ports()
                            .iter()
                            .filter_map(|p| input.port_name(p).ok())
                            .collect(),
                    };
                    if woke || last.as_ref() != Some(&now) {
                        changed(&now, woke);
                        last = Some(now);
                    }
                    match stopped.recv_timeout(every) {
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        _ => return,
                    }
                }
            })
            .map_err(|e| anyhow!("starting the port watcher: {e}"))?;
        Ok(PortWatcher {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for PortWatcher {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Opens an input port, receiving everything including SysEx, clock and active sensing.
/// The callback gets the arrival time and the message bytes.
pub fn open_input<F>(
    query: Option<&str>,
    mut callback: F,
) -> Result<(String, MidiInputConnection<()>)>
where
    F: FnMut(Instant, &[u8]) + Send + 'static,
{
    let mut input = retry(|| MidiInput::new(CLIENT))?;
    input.ignore(Ignore::None);
    let ports = input.ports();
    let names: Vec<String> = ports
        .iter()
        .map(|p| input.port_name(p).unwrap_or_default())
        .collect();
    let i = choose(&names, query)?;
    let conn = input
        .connect(
            &ports[i],
            "in",
            move |_, msg, _| callback(Instant::now(), msg),
            (),
        )
        .map_err(|e| anyhow!("opening {}: {e}", names[i]))?;
    Ok((names[i].clone(), conn))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn chooses_keyboard_or_query() {
        let n = names(&[
            "IAC Driver Bus 1",
            "Digital Keyboard DGX-205",
            "Other Synth",
        ]);
        assert_eq!(choose(&n, None).unwrap(), 1);
        assert_eq!(choose(&n, Some("other")).unwrap(), 2);
        assert!(choose(&n, Some("nothing")).is_err());
        let n = names(&["IAC Driver Bus 1", "Some Synth"]);
        assert_eq!(choose(&n, None).unwrap(), 1);
        let n = names(&["Synth A", "Synth B"]);
        assert!(choose(&n, None).is_err());
        assert!(choose(&[], None).is_err());
    }
}
