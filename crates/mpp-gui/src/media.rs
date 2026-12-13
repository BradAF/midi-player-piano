// SPDX-License-Identifier: GPL-3.0-or-later
//! The system's media controls: the play/pause, next and previous keys (on a Mac's keyboard,
//! on keyboards and macro pads that send media keys, on headphones), and the song shown as
//! playing (macOS's Now Playing in Control Center and the menu bar, Windows' media overlay,
//! MPRIS on Linux desktops).
//!
//! The system sends its requests here; they become the same engine commands as the window's
//! buttons. The engine's events tell the system what's playing. The system's handle lives on
//! the main thread, where it was made; updates are sent there.

use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mpp_core::session::{Command, Event};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use tauri::{AppHandle, Manager, Runtime};

use crate::Shared;

thread_local! {
    static CONTROLS: RefCell<Option<MediaControls>> = const { RefCell::new(None) };
}

/// What the system is shown, and what its requests are judged by.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Now {
    pub title: Option<String>,
    pub duration_ms: u64,
    /// A song is playing or paused.
    pub active: bool,
    pub paused: bool,
    /// The last known position, and when it was.
    pub position_ms: u64,
    pub at: Option<Instant>,
}

impl Now {
    /// Where the song is about now.
    pub fn position(&self) -> u64 {
        match (self.paused, self.at) {
            (false, Some(at)) => self.position_ms + at.elapsed().as_millis() as u64,
            _ => self.position_ms,
        }
        .min(self.duration_ms.max(self.position_ms))
    }

    /// Takes in an engine event. Returns what the system needs to be told again: the song's
    /// details, the playing state, or neither.
    pub fn observe(&mut self, e: &Event) -> (bool, bool) {
        let now = Instant::now();
        match e {
            Event::SongStarted { title, .. } => {
                *self = Now {
                    title: Some(title.clone()),
                    active: true,
                    at: Some(now),
                    ..Now::default()
                };
                (true, true)
            }
            Event::Position {
                position_us,
                duration_us,
            } => {
                let (position, duration) = (position_us / 1000, duration_us / 1000);
                let details = self.duration_ms.abs_diff(duration) > 1000;
                // The system moves the time along itself; it only needs telling after a jump
                // (a seek, or a new speed drifting it).
                let state = self.position().abs_diff(position) > 1500;
                self.duration_ms = duration;
                self.position_ms = position;
                self.at = Some(now);
                (details, state || details)
            }
            Event::Paused(p) => {
                self.position_ms = self.position();
                self.at = Some(now);
                self.paused = *p;
                (false, true)
            }
            Event::Stopped => {
                *self = Now::default();
                (true, true)
            }
            _ => (false, false),
        }
    }

    fn playback(&self) -> MediaPlayback {
        let progress = Some(MediaPosition(Duration::from_millis(self.position())));
        match (self.active, self.paused) {
            (false, _) => MediaPlayback::Stopped,
            (true, true) => MediaPlayback::Paused { progress },
            (true, false) => MediaPlayback::Playing { progress },
        }
    }
}

/// What a request from the system does, given what's playing and how many songs are listed.
pub fn command(e: &MediaControlEvent, now: &Now, songs: usize) -> Option<Command> {
    let start = || (songs > 0).then_some(Command::Play(0));
    let seek = |ms: i64| {
        Some(Command::Seek(
            (now.position() as i64 + ms).max(0) as u64 * 1000,
        ))
    };
    match e {
        MediaControlEvent::Toggle if !now.active => start(),
        MediaControlEvent::Toggle => Some(Command::TogglePause),
        MediaControlEvent::Play if !now.active => start(),
        MediaControlEvent::Play => now.paused.then_some(Command::TogglePause),
        MediaControlEvent::Pause | MediaControlEvent::Stop => {
            (now.active && !now.paused).then_some(Command::TogglePause)
        }
        MediaControlEvent::Next => now.active.then_some(Command::Next),
        MediaControlEvent::Previous => now.active.then_some(Command::Previous),
        MediaControlEvent::SetPosition(MediaPosition(d)) => {
            now.active.then(|| Command::Seek(d.as_micros() as u64))
        }
        MediaControlEvent::SeekBy(dir, d) if now.active => {
            let ms = d.as_millis() as i64;
            seek(if *dir == SeekDirection::Forward {
                ms
            } else {
                -ms
            })
        }
        MediaControlEvent::Seek(dir) if now.active => seek(if *dir == SeekDirection::Forward {
            10_000
        } else {
            -10_000
        }),
        _ => None,
    }
}

/// The engine's side: keeps `Now` and tells the system when it changes.
pub struct Media<R: Runtime> {
    app: AppHandle<R>,
    now: Arc<Mutex<Now>>,
}

impl<R: Runtime> Media<R> {
    /// Connects to the system's media controls. Call on the main thread (Tauri's setup). If
    /// the system has none (a Linux desktop without MPRIS, say), the app works as before.
    pub fn start(
        app: &AppHandle<R>,
        shared: Arc<Mutex<Shared>>,
        commands: Sender<Command>,
    ) -> Media<R> {
        let now = Arc::new(Mutex::new(Now::default()));
        #[cfg(windows)]
        let hwnd = app
            .get_webview_window("main")
            .and_then(|w| w.hwnd().ok())
            .map(|h| h.0 as *mut std::ffi::c_void);
        #[cfg(not(windows))]
        let hwnd = None;
        let config = PlatformConfig {
            display_name: "MIDI Player Piano",
            dbus_name: "midi_player_piano",
            hwnd,
        };
        match MediaControls::new(config) {
            Ok(mut controls) => {
                let (n, h) = (now.clone(), app.clone());
                let attached = controls.attach(move |e| {
                    if e == MediaControlEvent::Raise {
                        if let Some(w) = h.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                        return;
                    }
                    let songs = shared.lock().map(|s| s.items.len()).unwrap_or(0);
                    let now = n.lock().unwrap().clone();
                    if let Some(c) = command(&e, &now, songs) {
                        let _ = commands.send(c);
                    }
                });
                match attached {
                    Ok(()) => CONTROLS.with(|c| *c.borrow_mut() = Some(controls)),
                    Err(e) => eprintln!("The media keys won't work: {e:?}"),
                }
            }
            Err(e) => eprintln!("The media keys won't work: {e:?}"),
        }
        Media {
            app: app.clone(),
            now,
        }
    }

    /// Takes in an engine event, telling the system what changed.
    pub fn observe(&self, e: &Event) {
        let (details, state, now) = {
            let mut now = self.now.lock().unwrap();
            let (d, s) = now.observe(e);
            (d, s, now.clone())
        };
        if !details && !state {
            return;
        }
        let _ = self.app.run_on_main_thread(move || {
            CONTROLS.with(|c| {
                let mut c = c.borrow_mut();
                let Some(controls) = c.as_mut() else { return };
                if details {
                    let _ = controls.set_metadata(MediaMetadata {
                        title: now.title.as_deref(),
                        duration: (now.duration_ms > 0)
                            .then(|| Duration::from_millis(now.duration_ms)),
                        ..Default::default()
                    });
                }
                let _ = controls.set_playback(now.playback());
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> Now {
        Now {
            title: Some("a".into()),
            duration_ms: 60_000,
            active: true,
            position_ms: 20_000,
            at: Some(Instant::now()),
            ..Now::default()
        }
    }

    #[test]
    fn media_keys_do_what_the_buttons_do() {
        let stopped = Now::default();
        let paused = Now {
            paused: true,
            ..playing()
        };
        use MediaControlEvent::*;
        // Play/pause from nothing starts the list, like the window's play button.
        assert!(matches!(
            command(&Toggle, &stopped, 3),
            Some(Command::Play(0))
        ));
        assert!(command(&Toggle, &stopped, 0).is_none(), "nothing to play");
        assert!(matches!(
            command(&Toggle, &playing(), 3),
            Some(Command::TogglePause)
        ));
        // Play and pause only change what needs changing.
        assert!(command(&Play, &playing(), 3).is_none());
        assert!(matches!(
            command(&Play, &paused, 3),
            Some(Command::TogglePause)
        ));
        assert!(command(&Pause, &paused, 3).is_none());
        assert!(matches!(
            command(&Pause, &playing(), 3),
            Some(Command::TogglePause)
        ));
        assert!(matches!(command(&Next, &playing(), 3), Some(Command::Next)));
        assert!(command(&Next, &stopped, 3).is_none());
        // Seeking from where it is.
        let Some(Command::Seek(us)) = command(
            &SeekBy(SeekDirection::Backward, Duration::from_secs(30)),
            &paused,
            3,
        ) else {
            panic!()
        };
        assert_eq!(us, 0, "not before the start");
        let Some(Command::Seek(us)) = command(&Seek(SeekDirection::Forward), &paused, 3) else {
            panic!()
        };
        assert_eq!(us, 30_000_000);
    }

    #[test]
    fn the_system_is_told_only_what_changed() {
        let mut now = Now::default();
        let started = Event::SongStarted {
            index: 0,
            total: 1,
            title: "Song".into(),
            info: Vec::new(),
            view: Default::default(),
        };
        assert_eq!(now.observe(&started), (true, true));
        assert_eq!(now.title.as_deref(), Some("Song"));
        let at = |ms: u64| Event::Position {
            position_us: ms * 1000,
            duration_us: 60_000_000,
        };
        assert_eq!(now.observe(&at(0)), (true, true), "the length, once known");
        assert_eq!(
            now.observe(&at(100)),
            (false, false),
            "playing on: nothing new"
        );
        assert_eq!(now.observe(&at(30_000)), (false, true), "a seek");
        assert_eq!(now.observe(&Event::Paused(true)), (false, true));
        assert!(matches!(now.playback(), MediaPlayback::Paused { .. }));
        assert_eq!(now.observe(&Event::Stopped), (true, true));
        assert_eq!(now.playback(), MediaPlayback::Stopped);
    }
}
