// SPDX-License-Identifier: GPL-3.0-or-later
//! MIDI Player Piano's app: a window onto the same engine (`mpp-core`) as the `mpp` command.
//! Everything that decides how music plays lives in the engine; this file only turns clicks
//! into [`Command`]s and the engine's [`Event`]s into messages for the window (`ui/`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mpp_core::channels::{Voice, parse_voice_text};
use mpp_core::config::Config;
use mpp_core::convert::{self, SheetChoice};
use mpp_core::perform::{RULES, Rules, Style};
use mpp_core::playlist::{self, Item};
use mpp_core::ports::{self, NullSink, PortList, PortWatcher};
use mpp_core::session::{Command, Event, Output, Session, SessionOptions, SongView};
use mpp_core::settings::Settings;
use mpp_core::song::{LoadOptions, Song};
use mpp_core::synth::Tap;
use mpp_core::{engrave, gm, omr, soundfonts, synth, updates};
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

mod media;

/// The name the built-in synth goes by in the output list.
const SYNTH: &str = "synth";

/// What the window shows, kept here so a reloaded window can ask for it again.
#[derive(Default)]
struct Shared {
    items: Vec<Item>,
    settings: Settings,
    /// The song playing (its place in `items`).
    current: Option<usize>,
    /// The file of the song playing, for saving it.
    current_path: Option<PathBuf>,
    output: String,
    ports: PortList,
    repeat: bool,
    random: bool,
    view: Option<Arc<SongView>>,
    info: Vec<String>,
    /// Strength of Pianist and Live: "gentle", "normal", "strong" or 0–3.
    strength: String,
    /// Rules switched on or off in the app ("+name,-name"), after the config file's.
    rules: String,
    /// What the built-in synth is playing, when it's the output: for the level meter.
    tap: Option<Tap>,
    /// Look for a newer release when the app starts (`[updates] check_on_startup`).
    check_updates_on_startup: bool,
    /// The settings file, if the app created it this time (to say so once).
    config_created: Option<PathBuf>,
    /// The mode whose performance is kept to play as written, after the mix was changed in it
    /// (e.g. "Live, take 2").
    kept_from: Option<String>,
}

struct App {
    session: Session,
    shared: Arc<Mutex<Shared>>,
    config: Config,
    /// The window shows the level meter, so send it the synth's levels.
    levels: Arc<AtomicBool>,
    _watcher: Option<PortWatcher>,
}

type Res<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
struct ItemOut {
    path: String,
    title: String,
}

#[derive(Serialize)]
struct StateOut {
    items: Vec<ItemOut>,
    current: Option<usize>,
    style: &'static str,
    arrangement: &'static str,
    output: String,
    outputs: Vec<String>,
    inputs: Vec<String>,
    synth: Option<String>,
    repeat: bool,
    random: bool,
    view: Option<serde_json::Value>,
    info: Vec<String>,
    instruments: Vec<String>,
    /// The config file's `[voices]`: (name, voice as typed).
    aliases: Vec<(String, String)>,
    strength: String,
    take: u64,
    rules: String,
    keep_octave: bool,
    keep_repeats: bool,
    /// Instruments at once in Relax and Lo-fi: a number, "all", or "" for automatic.
    max_parts: String,
    version: &'static str,
    /// There's an address to look for updates at.
    update_url_set: bool,
    check_updates_on_startup: bool,
    config_path: String,
    /// Set when the app created the settings file this time.
    config_created: Option<String>,
    /// The performance kept to play as written, if any (see `set_mix`).
    kept_from: Option<String>,
    /// Every song brought to the same loudness.
    normalize: bool,
    /// Songs start at their first real note.
    skip_intro: bool,
}

fn items_out(items: &[Item]) -> Vec<ItemOut> {
    items
        .iter()
        .map(|i| ItemOut {
            path: i.path.display().to_string(),
            title: i.display_title(),
        })
        .collect()
}

/// A song's notes and channels, compact: notes as [channel, key, velocity, start ms, end ms].
fn view_json(v: &SongView) -> serde_json::Value {
    let notes: Vec<[u64; 5]> = v
        .notes
        .iter()
        .map(|n| {
            [
                n.channel as u64,
                n.key as u64,
                n.velocity as u64,
                n.start_us / 1000,
                n.end_us / 1000,
            ]
        })
        .collect();
    let channels: Vec<serde_json::Value> = v
        .channels
        .iter()
        .map(|c| {
            json!({
                "channel": c.channel,
                "voice": c.voice.map(|v| voice_text(&v)),
                "name": c.name,
                "alias": c.alias,
                "section": c.section.label(),
                "notes": c.notes,
                "chosen": c.chosen,
                "level": c.level,
                "pan": c.pan,
                "reverb": c.reverb,
                "chorus": c.chorus,
                "muted": c.muted,
                "levelMoves": c.level_moves,
                "panMoves": c.pan_moves,
                "mixed": {
                    "level": c.mixed.level.is_some(),
                    "pan": c.mixed.pan.is_some(),
                    "reverb": c.mixed.reverb.is_some(),
                    "chorus": c.mixed.chorus.is_some(),
                },
            })
        })
        .collect();
    // Bar lines: every bar's start, in ms.
    let (num, den) = v.time_signature.unwrap_or((4, 4));
    let beats_per_bar = num as f64 * 4.0 / den.max(1) as f64;
    let last_beat = v.beats.beat_at(v.duration_us);
    let mut bars = Vec::new();
    let mut b = 0.0;
    while b <= last_beat && bars.len() < 5000 {
        bars.push(v.beats.us_at(b) / 1000);
        b += beats_per_bar;
    }
    json!({
        "title": v.title,
        "duration": v.duration_us / 1000,
        "notes": notes,
        "channels": channels,
        "bars": bars,
        // Live plays a piece for piano alone as Pianist; the window says so.
        "playedAs": v.played_as.map(|s| match s {
            Style::Pianist => "pianist",
            Style::Live => "live",
        }),
    })
}

/// As the engine does when another song starts (see `Settings::for_next_song`).
fn forget_mix(s: &mut Shared) {
    s.settings.for_next_song();
    s.kept_from = None;
}

/// A voice as typed: "41" for General MIDI, "0/112/1" for a bank voice (1-based program).
fn voice_text(v: &Voice) -> String {
    match v.bank {
        None => format!("{}", v.program + 1),
        Some((m, l)) => format!("{m}/{l}/{}", v.program + 1),
    }
}

fn state_out(app: &App) -> StateOut {
    let s = app.shared.lock().unwrap();
    let synth = soundfonts::resolve(&app.config, None).ok().map(|(p, _)| {
        p.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    StateOut {
        items: items_out(&s.items),
        current: s.current,
        style: match (&s.settings.pianist, &s.settings.live) {
            (_, Some(_)) => "live",
            (Some(_), None) => "pianist",
            _ => "written",
        },
        arrangement: if s.settings.lofi {
            "lofi"
        } else if s.settings.relax {
            "relax"
        } else {
            "none"
        },
        output: s.output.clone(),
        outputs: s.ports.outputs.clone(),
        inputs: s.ports.inputs.clone(),
        synth,
        repeat: s.repeat,
        random: s.random,
        view: s.view.as_deref().map(view_json),
        info: s.info.clone(),
        instruments: gm::INSTRUMENTS.iter().map(|n| n.to_string()).collect(),
        aliases: app
            .config
            .voices
            .iter()
            .map(|(n, v)| (n.clone(), voice_text(v)))
            .collect(),
        strength: s.strength.clone(),
        take: s.settings.take,
        rules: s.rules.clone(),
        keep_octave: s.settings.keep_octave,
        keep_repeats: s.settings.keep_repeats,
        max_parts: s.settings.max_parts.clone().unwrap_or_default(),
        version: updates::CURRENT,
        update_url_set: updates::url(&app.config).is_some(),
        check_updates_on_startup: s.check_updates_on_startup,
        config_path: mpp_core::config::path().display().to_string(),
        config_created: s.config_created.as_ref().map(|p| p.display().to_string()),
        kept_from: s.kept_from.clone(),
        normalize: s.settings.normalize.is_some(),
        skip_intro: s.settings.skip_intro,
    }
}

#[tauri::command]
fn get_state(app: State<App>) -> StateOut {
    state_out(&app)
}

/// Adds files, folders and playlists (folders with their subfolders).
#[tauri::command]
fn add_paths(app: State<App>, paths: Vec<String>) -> Res<StateOut> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let new = playlist::expand(&paths, true).map_err(err)?;
    let items = {
        let mut s = app.shared.lock().unwrap();
        s.items.extend(new);
        s.items.clone()
    };
    app.session.send(Command::SetPlaylist(items));
    Ok(state_out(&app))
}

/// Replaces the playlist with an M3U or CSV playlist (or anything `add_paths` takes).
#[tauri::command]
fn open_playlist(app: State<App>, path: String) -> Res<StateOut> {
    let items = playlist::expand(&[PathBuf::from(path)], true).map_err(err)?;
    app.shared.lock().unwrap().items = items.clone();
    app.session.send(Command::SetPlaylist(items));
    Ok(state_out(&app))
}

#[tauri::command]
fn save_playlist(app: State<App>, path: String) -> Res<()> {
    let items = app.shared.lock().unwrap().items.clone();
    playlist::write_m3u(&PathBuf::from(path), &items).map_err(err)
}

/// Reorders, removes or clears: the new list as indexes into the old one.
#[tauri::command]
fn set_order(app: State<App>, order: Vec<usize>) -> StateOut {
    let items = {
        let mut s = app.shared.lock().unwrap();
        let new: Vec<Item> = order
            .iter()
            .filter_map(|&i| s.items.get(i).cloned())
            .collect();
        s.current = s.current.and_then(|c| order.iter().position(|&i| i == c));
        s.items = new;
        s.items.clone()
    };
    app.session.send(Command::SetPlaylist(items));
    state_out(&app)
}

/// Shuffles the list itself (once), unlike random play.
#[tauri::command]
fn shuffle_list(app: State<App>) -> StateOut {
    let items = {
        let mut s = app.shared.lock().unwrap();
        let current = s
            .current
            .and_then(|c| s.items.get(c).map(|i| i.path.clone()));
        playlist::shuffle(&mut s.items);
        s.current = current.and_then(|p| s.items.iter().position(|i| i.path == p));
        s.items.clone()
    };
    app.session.send(Command::SetPlaylist(items));
    state_out(&app)
}

/// Writes a new title into the playing song's file (see [`mpp_core::song::set_title`]); the
/// title shown changes with it.
#[tauri::command]
fn set_title(app: State<App>, title: String) -> Res<String> {
    let path = app
        .shared
        .lock()
        .unwrap()
        .current_path
        .clone()
        .ok_or("play a song first")?;
    mpp_core::song::set_title(&path, &title).map_err(err)?;
    let title = title.trim().to_string();
    let mut s = app.shared.lock().unwrap();
    if let Some(v) = &s.view {
        let mut v = (**v).clone();
        v.title = title.clone();
        s.view = Some(Arc::new(v));
    }
    Ok(title)
}

// ---- File operations from the playlist (its right-click menu) ----

/// The song at this place in the list.
fn item_at(app: &App, index: usize) -> Res<Item> {
    app.shared
        .lock()
        .unwrap()
        .items
        .get(index)
        .cloned()
        .ok_or_else(|| "That song is no longer in the list.".to_string())
}

/// Puts `item` in the list just after `index`, keeping the song playing where it is.
fn insert_after(app: &App, index: usize, item: Item) -> StateOut {
    let items = {
        let mut s = app.shared.lock().unwrap();
        let at = (index + 1).min(s.items.len());
        s.items.insert(at, item);
        s.current = s.current.map(|c| if c >= at { c + 1 } else { c });
        s.items.clone()
    };
    app.session.send(Command::SetPlaylist(items));
    state_out(app)
}

/// The file's new path for a new name typed in the list: the same folder and kind of file.
fn renamed_path(path: &std::path::Path, name: &str) -> Res<PathBuf> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("Type a name for the file.".into());
    }
    if name.contains(['/', '\\', ':']) {
        return Err("A file name can't contain / \\ or :".into());
    }
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned());
    // "Song" and "Song.mid" both mean Song.mid.
    let file = match &ext {
        Some(e)
            if !name
                .to_lowercase()
                .ends_with(&format!(".{}", e.to_lowercase())) =>
        {
            format!("{name}.{e}")
        }
        _ => name.to_string(),
    };
    Ok(path.with_file_name(file))
}

/// A name for a copy of the file beside it that isn't taken: "Song copy.mid", "Song copy
/// 2.mid" (Windows: "Song - Copy.mid", "Song - Copy (2).mid"), as the system's file manager
/// names them.
fn copy_path(path: &std::path::Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| {
            let name = match (cfg!(windows), n) {
                (true, 1) => format!("{stem} - Copy{ext}"),
                (true, n) => format!("{stem} - Copy ({n}){ext}"),
                (false, 1) => format!("{stem} copy{ext}"),
                (false, n) => format!("{stem} copy {n}{ext}"),
            };
            path.with_file_name(name)
        })
        .find(|p| !p.exists())
        .unwrap()
}

/// Renames the song's file on disk; every entry for it in the list follows.
#[tauri::command]
fn rename_item(app: State<App>, index: usize, name: String) -> Res<StateOut> {
    let item = item_at(&app, index)?;
    let to = renamed_path(&item.path, &name)?;
    if to == item.path {
        return Ok(state_out(&app));
    }
    // A name that differs only in capitals is the same file on macOS and Windows.
    let same_file =
        to.to_string_lossy().to_lowercase() == item.path.to_string_lossy().to_lowercase();
    if to.exists() && !same_file {
        return Err(format!(
            "There's already a file named \"{}\" there.",
            to.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    std::fs::rename(&item.path, &to).map_err(|e| format!("Couldn't rename the file: {e}"))?;
    let items = {
        let mut s = app.shared.lock().unwrap();
        for i in s.items.iter_mut().filter(|i| i.path == item.path) {
            i.path = to.clone();
            // The list shows the new name, not a title a playlist gave it.
            i.title = None;
        }
        if s.current_path.as_ref() == Some(&item.path) {
            s.current_path = Some(to.clone());
        }
        s.items.clone()
    };
    app.session.send(Command::Renamed {
        from: item.path,
        to,
    });
    app.session.send(Command::SetPlaylist(items));
    Ok(state_out(&app))
}

/// Moves the song's file to the Trash (Recycle Bin) and takes it out of the list. A song
/// playing carries on to its end, as when it's removed from the list.
#[tauri::command]
fn trash_item(app: State<App>, index: usize) -> Res<StateOut> {
    let item = item_at(&app, index)?;
    trash::delete(&item.path).map_err(|e| format!("Couldn't move the file to the Trash: {e}"))?;
    let items = {
        let mut s = app.shared.lock().unwrap();
        let order: Vec<usize> = (0..s.items.len())
            .filter(|&i| s.items[i].path != item.path)
            .collect();
        s.current = s.current.and_then(|c| order.iter().position(|&i| i == c));
        s.items = order.iter().map(|&i| s.items[i].clone()).collect();
        s.items.clone()
    };
    app.session.send(Command::SetPlaylist(items));
    Ok(state_out(&app))
}

/// Lists the song again, just after itself.
#[tauri::command]
fn duplicate_item(app: State<App>, index: usize) -> Res<StateOut> {
    let item = item_at(&app, index)?;
    Ok(insert_after(&app, index, item))
}

/// Copies the song's file beside it ("Song copy.mid") and lists the copy just after it.
#[tauri::command]
fn copy_item(app: State<App>, index: usize) -> Res<StateOut> {
    let item = item_at(&app, index)?;
    let to = copy_path(&item.path);
    std::fs::copy(&item.path, &to).map_err(|e| format!("Couldn't copy the file: {e}"))?;
    Ok(insert_after(
        &app,
        index,
        Item {
            path: to,
            title: None,
        },
    ))
}

#[tauri::command]
fn play(app: State<App>, index: usize) {
    app.session.send(Command::Play(index));
}

#[tauri::command]
fn transport(app: State<App>, action: String) {
    let cmd = match action.as_str() {
        "pause" => Command::TogglePause,
        "next" => Command::Next,
        "previous" => Command::Previous,
        "panic" => Command::Panic,
        _ => return,
    };
    app.session.send(cmd);
}

#[tauri::command]
fn seek(app: State<App>, ms: u64) {
    app.session.send(Command::Seek(ms * 1000));
}

#[tauri::command]
fn set_toggles(app: State<App>, repeat: bool, random: bool) {
    {
        let mut s = app.shared.lock().unwrap();
        s.repeat = repeat;
        s.random = random;
    }
    app.session.send(Command::SetRepeat(repeat));
    app.session.send(Command::SetRandom(random));
}

/// The performance style ("written", "pianist", "live") and arrangement ("none", "relax",
/// "lofi"), switched mid-song.
#[tauri::command]
fn set_mode(app: State<App>, style: String, arrangement: String) -> Res<()> {
    let settings = {
        let mut s = app.shared.lock().unwrap();
        let mut n = s.settings.clone();
        n.pianist = (style == "pianist").then(|| s.strength.clone());
        n.live = (style == "live").then(|| s.strength.clone());
        n.relax = arrangement == "relax";
        n.lofi = arrangement == "lofi";
        n.keep_octave &= n.relax || n.lofi;
        n.rules = rules_for(&n, &s.rules);
        // Choosing a mode plays the file in it again, instead of a kept performance.
        n.source = None;
        n.source_gain_db = 0.0;
        n.resume = None;
        n.load_options(&app.config, Config::default())
            .map_err(err)?;
        s.settings = n.clone();
        s.kept_from = None;
        n
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
    Ok(())
}

/// The app's rule changes apply only with a performance style (`--rules` needs one).
fn rules_for(settings: &Settings, rules: &str) -> Option<String> {
    (settings.style().is_some() && !rules.trim().is_empty()).then(|| rules.to_string())
}

/// Strength, take, rule changes and the arrangement's choices, applied mid-song like a mode.
#[tauri::command]
fn set_performance(
    app: State<App>,
    strength: String,
    take: u64,
    rules: String,
    keep_octave: bool,
    keep_repeats: bool,
    max_parts: String,
) -> Res<()> {
    mpp_core::perform::parse_strength(&strength).map_err(err)?;
    Rules::parse(&rules).map_err(err)?;
    if !max_parts.is_empty() {
        mpp_core::settings::parse_max_parts(&max_parts)?;
    }
    let settings = {
        let mut s = app.shared.lock().unwrap();
        let mut n = s.settings.clone();
        if n.pianist.is_some() {
            n.pianist = Some(strength.clone());
        }
        if n.live.is_some() {
            n.live = Some(strength.clone());
        }
        n.take = take;
        n.keep_octave = keep_octave && (n.relax || n.lofi);
        n.keep_repeats = keep_repeats;
        n.max_parts = (!max_parts.is_empty()).then_some(max_parts);
        n.rules = rules_for(&n, &rules);
        n.load_options(&app.config, Config::default())
            .map_err(err)?;
        s.strength = strength;
        s.rules = rules;
        s.settings = n.clone();
        n
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
    Ok(())
}

/// The performance rules, each on or off for `style` ("pianist" or "live") by default (with
/// the config file's changes) and with the app's changes.
#[tauri::command]
fn get_rules(app: State<App>, style: String) -> Res<serde_json::Value> {
    let style = if style == "live" {
        Style::Live
    } else {
        Style::Pianist
    };
    let config_rules = app.config.rules.clone().unwrap_or_default();
    let app_rules = app.shared.lock().unwrap().rules.clone();
    let base = Rules::parse(&config_rules).map_err(err)?.resolve(style);
    let now = Rules::parse(&format!("{config_rules},{app_rules}"))
        .map_err(err)?
        .resolve(style);
    let rules: Vec<_> = RULES
        .iter()
        .filter(|r| match r.style {
            "live" => style == Style::Live,
            "pianist" => style == Style::Pianist,
            _ => true,
        })
        .map(|r| {
            // A rule switched on that replaces this one keeps it off.
            let replaced_by = RULES
                .iter()
                .find(|x| x.replaces == Some(r.name) && now.on(x.name))
                .map(|x| x.name);
            json!({
                "name": r.name,
                "about": r.about,
                "research": !r.default_on,
                "default": base.on(r.name),
                "on": now.on(r.name),
                "replaces": r.replaces,
                "replacedBy": replaced_by,
            })
        })
        .collect();
    Ok(json!({"rules": rules, "config": app.config.rules}))
}

/// One channel's voice, as typed: a `[voices]` name, an instrument name or number, a bank
/// voice like 0/112/1, or nothing for the song's own. Returns the voice chosen, described.
#[tauri::command]
fn set_voice(app: State<App>, channel: u8, text: String) -> Res<String> {
    if channel > 15 {
        return Err("channels are 1–16".into());
    }
    let voice = resolve_voice(&app.config, &text)?;
    if channel == gm::DRUM_CHANNEL && voice.is_some_and(|v| v.bank.is_none()) {
        return Err(
            "channel 10 is the drum channel; it can only take a drum kit (a bank voice)".into(),
        );
    }
    app.shared.lock().unwrap().settings.voices[channel as usize] = voice;
    app.session.send(Command::SetVoice(channel, voice));
    Ok(voice.map_or("the song's own".into(), |v| v.describe()))
}

/// A voice as typed in the app: nothing or "keep" for the song's own, a `[voices]` name
/// (alone or as shown, "piano (0/112/1)"), an instrument name or number in any form, or a
/// bank voice in any notation.
fn resolve_voice(config: &Config, text: &str) -> Res<Option<Voice>> {
    let t = text.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("keep") || t.starts_with("the song's own") {
        return Ok(None);
    }
    if let Some(v) = config.voice(t) {
        return Ok(Some(v));
    }
    if let Some(open) = t.rfind('(')
        && let Some(v) = config.voice(&t[..open])
    {
        return Ok(Some(v));
    }
    parse_voice_text(t).map(Some).map_err(err)
}

/// One change to the mix: a channel's "level", "pan", "reverb" or "chorus" (0–127), or `None`
/// for the file's own.
#[derive(serde::Deserialize)]
struct MixChange {
    channel: u8,
    name: String,
    value: Option<u8>,
}

/// Changes the mix of the song playing. In a performance or arrangement (Pianist, Live, Relax,
/// Lo-fi), the song is first kept exactly as it's playing and carries on as written, so the
/// take doesn't change under the new mix and the result can be saved as heard. Returns the
/// mode kept, if one was.
#[tauri::command]
fn set_mix(app: State<App>, changes: Vec<MixChange>) -> Res<Option<String>> {
    let (settings, kept) = {
        let mut s = app.shared.lock().unwrap();
        let mut n = s.settings.clone();
        for c in &changes {
            n.mix.set(c.channel, &c.name, c.value).map_err(err)?;
        }
        if n.style().is_some() || n.relax || n.lofi {
            let path = s.current_path.clone().ok_or("play a song first")?;
            let keyboard = if s.output == SYNTH {
                app.config.without_keyboard()
            } else {
                app.config.clone()
            };
            s.kept_from = Some(mode_label(&n));
            n = n
                .keep_as_written(&path, &app.config, keyboard)
                .map_err(err)?;
        }
        s.settings = n.clone();
        (n, s.kept_from.clone())
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
    Ok(kept)
}

/// Leaves a channel out of the song playing (`muted`), or plays it again. Unlike the rest of
/// the mix, this doesn't keep a performance: the mode carries on without the channel.
#[tauri::command]
fn set_mute(app: State<App>, channel: u8, muted: bool) -> Res<()> {
    let settings = {
        let mut s = app.shared.lock().unwrap();
        s.settings.mix.set_muted(channel, muted).map_err(err)?;
        s.settings.clone()
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
    Ok(())
}

/// The song's own mix again (a kept performance stays).
#[tauri::command]
fn clear_mix(app: State<App>, channel: Option<u8>) {
    let settings = {
        let mut s = app.shared.lock().unwrap();
        match channel {
            Some(c) if c < 16 => s.settings.mix.channels[c as usize] = Default::default(),
            _ => s.settings.mix = Default::default(),
        }
        s.settings.clone()
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
}

/// "Live, take 2", "Pianist, Lo-fi": the mode as the window names it.
fn mode_label(s: &Settings) -> String {
    let mut parts = Vec::new();
    match s.style() {
        Some(Style::Live) => parts.push("Live".to_string()),
        Some(Style::Pianist) => parts.push("Pianist".to_string()),
        None => {}
    }
    if s.relax {
        parts.push("Relax".into());
    }
    if s.lofi {
        parts.push("Lo-fi".into());
    }
    if s.style().is_some() && s.take > 0 {
        parts.push(format!("take {}", s.take));
    }
    parts.join(", ")
}

/// Brings every song to the same loudness (on) or plays each at its own (off).
#[tauri::command]
fn set_normalize(app: State<App>, on: bool) {
    let settings = {
        let mut s = app.shared.lock().unwrap();
        s.settings.normalize = on.then(|| "on".to_string());
        s.settings.clone()
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
}

/// Starts each song at its first real note (on), or with its silence and count-in (off).
#[tauri::command]
fn set_skip_intro(app: State<App>, on: bool) {
    let settings = {
        let mut s = app.shared.lock().unwrap();
        s.settings.skip_intro = on;
        s.settings.clone()
    };
    app.session.send(Command::SetSettings(Box::new(settings)));
}

/// Saves the song playing, with the mode and voices chosen, as a new MIDI file.
#[tauri::command]
fn save_midi(app: State<App>, path: String) -> Res<Vec<String>> {
    let (source, settings) = {
        let s = app.shared.lock().unwrap();
        (s.current_path.clone(), s.settings.clone())
    };
    let source = source.ok_or("play a song first")?;
    settings
        .save(&source, &app.config, &PathBuf::from(path))
        .map_err(err)
}

/// Plays to another output from the same place: a port's name, or "synth".
#[tauri::command]
fn set_output(app: State<App>, name: String) -> Res<String> {
    let (output, tap) = open(&app.config, &name).map_err(err)?;
    let shown = output.name.clone();
    {
        let mut s = app.shared.lock().unwrap();
        s.output = name;
        s.tap = tap;
    }
    app.session.send(Command::SetOutput(Box::new(output)));
    Ok(shown)
}

fn open(config: &Config, name: &str) -> anyhow::Result<(Output, Option<Tap>)> {
    if name == SYNTH {
        let (path, _) = soundfonts::resolve(config, None)?;
        let font = synth::load_font(&path)?;
        let (sink, device) = synth::SynthSink::open(&font)?;
        let tap = sink.tap();
        return Ok((
            Output {
                name: format!(
                    "Built-in synth ({}, through {device})",
                    path.file_stem().unwrap_or_default().to_string_lossy()
                ),
                sink: Box::new(sink),
                keyboard: config.without_keyboard(),
            },
            Some(tap),
        ));
    }
    let (name, conn) = ports::open_output(Some(name))?;
    Ok((
        Output {
            name,
            sink: Box::new(conn),
            keyboard: config.for_keyboard(),
        },
        None,
    ))
}

/// Whether to open the output port again: it's back after being unplugged or switched off, or
/// the computer has woken from sleep (a USB keyboard's old connection may no longer reach
/// it). Not for the built-in synth or no output.
fn should_reopen(output: &str, was_gone: bool, woke: bool, outputs: &[String]) -> bool {
    output != SYNTH
        && !output.is_empty()
        && (was_gone || woke)
        && outputs.iter().any(|o| o == output)
}

/// An output that plays nothing.
fn silent() -> Output {
    Output {
        name: "no output".into(),
        sink: Box::new(NullSink),
        keyboard: Config::default(),
    }
}

/// The output to start with: the config's port, else a keyboard, else the synth, else none.
fn first_output(config: &Config, ports: &PortList) -> (String, Output, Option<Tap>) {
    let none = || (String::new(), silent(), None);
    let synth = || open(config, SYNTH).map_or_else(|_| none(), |(o, t)| (SYNTH.into(), o, t));
    let wanted = config.port.clone();
    if wanted.as_deref() == Some(SYNTH) {
        return synth();
    }
    if let Ok(i) = ports::choose(&ports.outputs, wanted.as_deref()) {
        let name = &ports.outputs[i];
        if (!ports::is_software(name) || soundfonts::resolve(config, None).is_err())
            && let Ok((o, t)) = open(config, name)
        {
            return (name.clone(), o, t);
        }
    }
    synth()
}

/// Passes the engine's events to the window, keeping what a reloaded window needs.
fn forward<R: Runtime>(
    app: AppHandle<R>,
    shared: Arc<Mutex<Shared>>,
    rx: mpsc::Receiver<Event>,
    media: Option<media::Media<R>>,
) {
    for e in rx {
        if let Some(m) = &media {
            m.observe(&e);
        }
        let msg = match e {
            Event::SongStarted {
                index,
                title,
                info,
                view,
                ..
            } => {
                let mut s = shared.lock().unwrap();
                // The mix and a kept performance belong to their song (the engine drops them
                // too when another song starts).
                if s.current != Some(index) {
                    forget_mix(&mut s);
                }
                s.current = Some(index);
                s.current_path = s.items.get(index).map(|i| i.path.clone());
                s.view = Some(view.clone());
                s.info = info.clone();
                json!({"type": "started", "index": index, "title": title, "info": info, "view": view_json(&view)})
            }
            Event::SongChanged { info, view } => {
                let mut s = shared.lock().unwrap();
                s.view = Some(view.clone());
                s.info = info.clone();
                json!({"type": "changed", "info": info, "view": view_json(&view)})
            }
            Event::Position {
                position_us,
                duration_us,
            } => {
                json!({"type": "position", "position": position_us / 1000, "duration": duration_us / 1000})
            }
            Event::Paused(p) => json!({"type": "paused", "paused": p}),
            Event::SongFailed { title, error, .. } => {
                json!({"type": "error", "message": format!("Skipped {title}: {error}")})
            }
            Event::SettingsFailed(m) => json!({"type": "error", "message": m}),
            Event::OutputChanged(name) => json!({"type": "output", "name": name}),
            Event::OutputFailed(m) => json!({"type": "error", "message": format!(
                "The output stopped working ({m}). Choose another output to carry on."
            )}),
            Event::Stopped => {
                let mut s = shared.lock().unwrap();
                s.current = None;
                forget_mix(&mut s);
                json!({"type": "stopped"})
            }
            Event::Finished => break,
        };
        let _ = app.emit("session", msg);
    }
}

/// Looks for a newer release at the config's `[updates] url` (or the built-in address).
#[tauri::command(async)]
fn check_updates(app: State<'_, App>) -> Res<serde_json::Value> {
    let url = updates::url(&app.config).ok_or(
        "there's no address to check yet: the project's releases aren't published. Set one in \
         the settings file, under [updates] url",
    )?;
    let c = updates::check(&url).map_err(err)?;
    Ok(json!({
        "current": c.current,
        "latest": c.latest.version,
        "newer": c.newer,
        "page": c.latest.page,
        "name": c.latest.name,
        "notes": c.latest.notes,
    }))
}

/// `[updates] check_on_startup`, saved in the settings file.
#[tauri::command]
fn set_check_updates_on_startup(app: State<App>, on: bool) -> Res<()> {
    mpp_core::config::set_value(
        "updates",
        "check_on_startup",
        if on { "true" } else { "false" },
    )
    .map_err(err)?;
    app.shared.lock().unwrap().check_updates_on_startup = on;
    Ok(())
}

/// The window shows the level meter (with the built-in synth, it measures the sound).
#[tauri::command]
fn want_levels(app: State<App>, on: bool) {
    app.levels.store(on, Ordering::Relaxed);
}

/// Sends the synth's levels about 30 times a second while the meter is showing.
fn meter<R: Runtime>(app: AppHandle<R>, shared: Arc<Mutex<Shared>>, on: Arc<AtomicBool>) {
    loop {
        std::thread::sleep(Duration::from_millis(33));
        if !on.load(Ordering::Relaxed) {
            continue;
        }
        let tap = shared.lock().unwrap().tap.clone();
        if let Some(bands) = tap.and_then(|t| t.bands(28, 40.0, 14_000.0))
            && app.emit("levels", bands).is_err()
        {
            return;
        }
    }
}

// ---- Sheet music ----

/// The song to work on: the playlist's `index`, else the song playing.
fn song_path(app: &App, index: Option<usize>) -> Res<PathBuf> {
    let s = app.shared.lock().unwrap();
    match index {
        Some(i) => s.items.get(i).map(|i| i.path.clone()),
        None => s.current_path.clone(),
    }
    .ok_or_else(|| "choose a song first".to_string())
}

/// A song's channels as written (before any mode), for choosing what goes on the sheet.
#[tauri::command]
fn song_channels(app: State<App>, index: Option<usize>) -> Res<serde_json::Value> {
    let path = song_path(&app, index)?;
    let song = Song::load(&path, &LoadOptions::default()).map_err(err)?;
    let view = SongView::of(&song, &Config::default(), &[None; 16], &Default::default());
    let channels: Vec<_> = view
        .channels
        .iter()
        .map(|c| {
            json!({
                "channel": c.channel,
                "name": c.name,
                "voice": c.voice.map(|v| voice_text(&v)),
                "section": c.section.label(),
                "notes": c.notes,
            })
        })
        .collect();
    Ok(json!({
        "path": path.display().to_string(),
        "title": view.title,
        "channels": channels,
        "musescore": engrave::musescore().is_some(),
    }))
}

/// Writes sheet music: the channels chosen, each with its own instrument or a new one (as
/// typed: `keep`, a name, a number, a bank voice), as MusicXML or PDF by the file's extension.
#[tauri::command(async)]
fn export_sheet(
    app: State<'_, App>,
    index: Option<usize>,
    parts: Vec<(u8, String)>,
    transpose: i8,
    grid: u32,
    time_signature: Option<String>,
    path: String,
) -> Res<Vec<String>> {
    let source = song_path(&app, index)?;
    let parts = parts
        .into_iter()
        .map(|(ch, text)| {
            let v = resolve_voice(&app.config, &text)?;
            if ch == gm::DRUM_CHANNEL && v.is_some() {
                return Err("channel 10 is drums; it keeps its own sound".to_string());
            }
            Ok((ch, v))
        })
        .collect::<Res<Vec<_>>>()?;
    let time_signature = match time_signature.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(t) => {
            let (a, b) = t
                .split_once('/')
                .ok_or("a time signature is written like 3/4")?;
            Some((
                a.trim().parse().map_err(err)?,
                b.trim().parse().map_err(err)?,
            ))
        }
    };
    let choice = SheetChoice {
        parts,
        transpose,
        grid,
        time_signature,
    };
    convert::to_sheet(&source, &choice, &PathBuf::from(path)).map_err(err)
}

/// What's installed for sheet music: recognition engines and MuseScore (for PDFs).
#[tauri::command]
fn sheet_tools() -> serde_json::Value {
    let engines: Vec<_> = omr::ALL
        .iter()
        .map(|e| {
            json!({
                "name": e.name(),
                "about": e.description(),
                "installed": e.command().is_some(),
                "install": e.install_hint(),
            })
        })
        .collect();
    json!({"engines": engines, "musescore": engrave::musescore().is_some()})
}

/// Sheet music to MIDI, saved next to the first page and added to the playlist: MusicXML
/// directly, a PDF or photos through a recognition engine (progress goes to the window as
/// "task" events). `instrument` as typed, or empty for the score's own.
#[tauri::command(async)]
fn convert_sheet<R: Runtime>(
    handle: AppHandle<R>,
    app: State<'_, App>,
    paths: Vec<String>,
    instrument: String,
) -> Res<serde_json::Value> {
    let pages: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let voice = resolve_voice(&app.config, &instrument)?;
    let r = convert::sheet_to_midi(&pages, voice, None, &|m| {
        let _ = handle.emit("task", m);
    })
    .map_err(err)?;
    let items = {
        let mut s = app.shared.lock().unwrap();
        s.items.push(Item {
            path: r.midi.clone(),
            title: None,
        });
        s.items.clone()
    };
    app.session.send(Command::SetPlaylist(items));
    Ok(json!({
        "midi": r.midi.display().to_string(),
        "summary": r.summary,
        "recognised": r.recognised.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "index": app.shared.lock().unwrap().items.len() - 1,
    }))
}

/// How the app starts: its config, output and ports. Tests start it silent.
struct Start {
    config: Config,
    /// The settings file, if it was created this time.
    config_created: Option<PathBuf>,
    output_name: String,
    output: Output,
    tap: Option<Tap>,
    ports: PortList,
    /// Watch for keyboards switched on and off.
    watch: bool,
    /// Answer the system's media keys and show the song as Now Playing.
    media: bool,
}

/// The app's commands and engine, on any Tauri runtime (the real one, or the tests' mock).
fn build<R: Runtime>(builder: tauri::Builder<R>, start: Start) -> tauri::Builder<R> {
    builder
        .setup(move |tauri_app| {
            let Start {
                config,
                config_created,
                output_name,
                output,
                tap,
                ports: ports_now,
                watch,
                media,
            } = start;
            let handle = tauri_app.handle().clone();
            let shared = Arc::new(Mutex::new(Shared {
                output: output_name,
                ports: ports_now,
                strength: "normal".into(),
                tap,
                check_updates_on_startup: config.check_updates_on_startup != Some(false),
                config_created,
                ..Default::default()
            }));
            let (tx, rx) = mpsc::channel();
            let session = Session::spawn(
                output,
                Vec::new(),
                Settings::default(),
                SessionOptions {
                    config: config.clone(),
                    gap: Duration::from_secs(1),
                    ..Default::default()
                },
                tx,
            );
            {
                let media =
                    media.then(|| media::Media::start(&handle, shared.clone(), session.commands()));
                let (h, s) = (handle.clone(), shared.clone());
                std::thread::spawn(move || forward(h, s, rx, media));
            }
            let levels = Arc::new(AtomicBool::new(false));
            {
                let (h, s, l) = (handle.clone(), shared.clone(), levels.clone());
                std::thread::spawn(move || meter(h, s, l));
            }
            // A keyboard switched on or off shows up in the list within a second.
            let watcher = if watch {
                let (h, s, c) = (handle.clone(), shared.clone(), config.clone());
                let commands = session.commands();
                PortWatcher::spawn(Duration::from_secs(1), move |p, woke| {
                    let reopen = {
                        let mut s = s.lock().unwrap();
                        let gone = !s.ports.outputs.contains(&s.output);
                        s.ports = p.clone();
                        should_reopen(&s.output, gone, woke, &p.outputs).then(|| s.output.clone())
                    };
                    let _ = h.emit("ports", json!({"outputs": p.outputs, "inputs": p.inputs}));
                    if let Some(name) = reopen
                        && let Ok((output, _)) = open(&c, &name)
                    {
                        let _ = commands.send(Command::SetOutput(Box::new(output)));
                    }
                })
                .ok()
            } else {
                None
            };
            tauri_app.manage(App {
                session,
                shared,
                config,
                levels,
                _watcher: watcher,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            add_paths,
            open_playlist,
            save_playlist,
            set_order,
            shuffle_list,
            rename_item,
            set_title,
            trash_item,
            duplicate_item,
            copy_item,
            play,
            transport,
            seek,
            set_toggles,
            set_mode,
            set_performance,
            set_mix,
            set_mute,
            clear_mix,
            set_normalize,
            set_skip_intro,
            get_rules,
            set_voice,
            save_midi,
            set_output,
            want_levels,
            song_channels,
            export_sheet,
            sheet_tools,
            convert_sheet,
            check_updates,
            set_check_updates_on_startup,
        ])
}

/// The app's configuration (`tauri.conf.json`), its window, permissions and icons.
fn context<R: Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

fn main() {
    // The first run makes the settings file (the same starter file as `mpp config --init`),
    // so there's one to find and edit.
    let config_created = mpp_core::config::create_if_missing().unwrap_or_else(|e| {
        eprintln!("Couldn't create the settings file: {e:#}");
        None
    });
    let config = mpp_core::config::load().unwrap_or_default();
    let ports = PortList {
        outputs: ports::output_names().unwrap_or_default(),
        inputs: ports::input_names().unwrap_or_default(),
    };
    let (output_name, output, tap) = first_output(&config, &ports);
    let start = Start {
        config,
        config_created,
        output_name,
        output,
        tap,
        ports,
        watch: true,
        media: true,
    };
    build(
        tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_opener::init()),
        start,
    )
    .build(context())
    .expect("starting MIDI Player Piano")
    .run(|app, event| {
        // Closing: stop the engine first, so no note is left sounding on the keyboard.
        if let tauri::RunEvent::Exit = event
            && let Some(state) = app.try_state::<App>()
        {
            state.session.shutdown();
        }
    });
}

/// The app's commands, called as the window calls them (through Tauri's mock runtime), with
/// the engine playing silently.
#[cfg(test)]
mod tests {
    use super::*;
    use mpp_core::smf_writer::{EventKind, Track, write};
    use std::sync::mpsc::Receiver;
    use tauri::Listener;
    use tauri::test::{MockRuntime, mock_builder};

    #[test]
    fn the_keyboard_is_reopened_when_it_returns_or_the_computer_wakes() {
        let ports = vec!["DGX-205".to_string(), "IAC Driver Bus 1".to_string()];
        assert!(should_reopen("DGX-205", false, true, &ports), "woke");
        assert!(
            should_reopen("DGX-205", true, false, &ports),
            "plugged back in"
        );
        assert!(
            !should_reopen("DGX-205", false, false, &ports),
            "nothing happened"
        );
        assert!(!should_reopen("DGX-205", true, true, &[]), "not back yet");
        assert!(!should_reopen(SYNTH, true, true, &ports), "the synth");
        assert!(!should_reopen("", true, true, &ports), "no output");
    }

    #[test]
    fn a_new_name_keeps_the_folder_and_kind_of_file() {
        let p = std::path::Path::new("/music/Old.mid");
        assert_eq!(
            renamed_path(p, "New").unwrap(),
            PathBuf::from("/music/New.mid")
        );
        assert_eq!(
            renamed_path(p, " New.MID ").unwrap(),
            PathBuf::from("/music/New.MID")
        );
        assert_eq!(
            renamed_path(p, "New.midi").unwrap(),
            PathBuf::from("/music/New.midi.mid")
        );
        assert!(renamed_path(p, "  ").is_err());
        assert!(renamed_path(p, "../New").is_err());
        assert!(renamed_path(p, "a/b").is_err());
    }

    #[test]
    fn a_copy_gets_a_name_not_taken() {
        let d = std::env::temp_dir().join(format!("mpp-copy-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let song = d.join("Song.mid");
        let (first, second) = if cfg!(windows) {
            ("Song - Copy.mid", "Song - Copy (2).mid")
        } else {
            ("Song copy.mid", "Song copy 2.mid")
        };
        assert_eq!(copy_path(&song), d.join(first));
        std::fs::write(d.join(first), b"").unwrap();
        assert_eq!(copy_path(&song), d.join(second));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Where the window's page comes from, as each system names it.
    fn tauri_url() -> &'static str {
        if cfg!(windows) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        }
    }

    struct Harness {
        _app: tauri::App<MockRuntime>,
        window: tauri::WebviewWindow<MockRuntime>,
        events: Receiver<serde_json::Value>,
        dir: PathBuf,
    }

    impl Harness {
        fn new(name: &str) -> Harness {
            let dir = std::env::temp_dir().join(format!("mpp-app-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("more")).unwrap();
            let start = Start {
                config: Config::default(),
                config_created: None,
                output_name: String::new(),
                output: silent(),
                tap: None,
                ports: PortList::default(),
                watch: false,
                media: false,
            };
            let mut app = build(mock_builder(), start).build(context()).unwrap();
            let (tx, events) = mpsc::channel();
            app.listen_any("session", move |e| {
                let _ = tx.send(serde_json::from_str(e.payload()).unwrap());
            });
            // One turn of the event loop runs the setup, which starts the engine and opens
            // the window as the app does.
            #[allow(deprecated)]
            app.run_iteration(|_, _| {});
            let window = app.get_webview_window("main").unwrap();
            Harness {
                _app: app,
                window,
                events,
                dir,
            }
        }

        fn call(&self, cmd: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
            tauri::test::get_ipc_response(
                &self.window,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: tauri_url().parse().unwrap(),
                    body: tauri::ipc::InvokeBody::Json(body),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
            .map(|b| b.deserialize::<serde_json::Value>().unwrap())
            .map_err(|e| e.to_string())
        }

        /// The next event of this type from the engine.
        fn wait(&self, kind: &str) -> serde_json::Value {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while std::time::Instant::now() < until {
                if let Ok(e) = self.events.recv_timeout(Duration::from_millis(100))
                    && e["type"] == kind
                {
                    return e;
                }
            }
            panic!("no \"{kind}\" event");
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Channel 1 piano chords, channel 2 a flute melody, channel 10 drums; `bars` long.
    fn song(bars: u64) -> Vec<u8> {
        let mut t = Track::default();
        t.push(0, EventKind::Channel(vec![0xC0, 0]));
        t.push(0, EventKind::Channel(vec![0xC1, 73]));
        for bar in 0..bars {
            let at = bar * 1920;
            for k in [48, 52, 55] {
                t.push(at, EventKind::Channel(vec![0x90, k, 70]));
                t.push(at + 1900, EventKind::Channel(vec![0x80, k, 0]));
            }
            for (i, k) in [72u8, 74, 76, 77].iter().enumerate() {
                let s = at + i as u64 * 480;
                t.push(s, EventKind::Channel(vec![0x91, *k, 90]));
                t.push(s + 460, EventKind::Channel(vec![0x81, *k, 0]));
                t.push(s, EventKind::Channel(vec![0x99, 42, 80]));
                t.push(s + 100, EventKind::Channel(vec![0x89, 42, 0]));
            }
        }
        write(&[t], mpp_core::PPQ)
    }

    #[test]
    fn songs_are_renamed_and_duplicated_from_the_list() {
        let h = Harness::new("files");
        std::fs::write(h.dir.join("a.mid"), song(40)).unwrap();
        std::fs::write(h.dir.join("b.mid"), song(2)).unwrap();
        let paths = [h.dir.join("a.mid"), h.dir.join("b.mid")].map(|p| p.display().to_string());
        h.call("add_paths", json!({ "paths": paths })).unwrap();
        h.call("play", json!({"index": 1})).unwrap();
        h.wait("started");
        let titles = |st: &serde_json::Value| -> Vec<String> {
            st["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["title"].as_str().unwrap().to_string())
                .collect()
        };

        // Listed again just after itself: the song playing stays the one playing.
        let st = h.call("duplicate_item", json!({"index": 0})).unwrap();
        assert_eq!(titles(&st), ["a", "a", "b"]);
        assert_eq!(st["current"], 2);

        // A copy on disk, listed after the original.
        let st = h.call("copy_item", json!({"index": 2})).unwrap();
        let copy = if cfg!(windows) { "b - Copy" } else { "b copy" };
        assert_eq!(titles(&st), ["a", "a", "b", copy]);
        assert!(h.dir.join(format!("{copy}.mid")).exists());
        assert_eq!(st["current"], 2);

        // Renaming the song playing: every entry for the file follows, it keeps playing.
        let st = h
            .call("rename_item", json!({"index": 0, "name": "c"}))
            .unwrap();
        assert_eq!(titles(&st), ["c", "c", "b", copy]);
        assert!(h.dir.join("c.mid").exists() && !h.dir.join("a.mid").exists());
        let st = h
            .call("rename_item", json!({"index": 2, "name": "d"}))
            .unwrap();
        assert_eq!(titles(&st), ["c", "c", "d", copy]);
        assert_eq!(st["current"], 2);
        // Prepared again from its new name: a mode change still works.
        h.call(
            "set_mode",
            json!({"style": "pianist", "arrangement": "none"}),
        )
        .unwrap();
        assert_eq!(h.wait("changed")["info"][0], "File: d.mid");

        // A new title, written into the song playing's file.
        assert_eq!(
            h.call("set_title", json!({"title": " Jenova "})).unwrap(),
            "Jenova"
        );
        let saved =
            Song::from_smf_bytes(&std::fs::read(h.dir.join("d.mid")).unwrap(), "d").unwrap();
        assert_eq!(saved.title, "Jenova");

        // A name that's taken is refused, and nothing changes.
        let e = h
            .call("rename_item", json!({"index": 0, "name": "d"}))
            .unwrap_err();
        assert!(e.contains("already a file"), "{e}");
        assert!(h.dir.join("c.mid").exists());
    }

    #[test]
    fn the_window_s_commands_drive_the_engine() {
        let h = Harness::new("commands");
        std::fs::write(h.dir.join("one.mid"), song(40)).unwrap();
        std::fs::write(h.dir.join("more/two.mid"), song(2)).unwrap();

        // A folder brings its subfolders' songs too.
        let st = h
            .call("add_paths", json!({"paths": [h.dir.display().to_string()]}))
            .unwrap();
        assert_eq!(st["items"].as_array().unwrap().len(), 2);
        let first = st["items"]
            .as_array()
            .unwrap()
            .iter()
            .position(|i| i["title"].as_str().unwrap().contains("one"))
            .unwrap();
        h.call("play", json!({"index": first})).unwrap();
        let started = h.wait("started");
        let channels: Vec<u64> = started["view"]["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["channel"].as_u64().unwrap())
            .collect();
        assert_eq!(channels, vec![0, 1, 9]);

        // Instruments in the forms people type or paste, taking effect at once.
        for (text, shown) in [
            ("Violin (41)", "Violin"),
            ("41 Violin", "Violin"),
            ("clarinet", "Clarinet"),
            ("0-112-1", "bank 0/112 program 1"),
            ("bank 0/112 program 1", "bank 0/112 program 1"),
            ("", "the song's own"),
        ] {
            let r = h.call("set_voice", json!({"channel": 1, "text": text}));
            assert_eq!(r.unwrap(), json!(shown), "{text}");
        }
        h.call("set_voice", json!({"channel": 1, "text": "oboe"}))
            .unwrap();
        // Each change is reported; the last is the oboe.
        let changed = loop {
            let c = h.wait("changed");
            if c["view"]["channels"][1]["voice"] == "69" {
                break c;
            }
        };
        let ch1 = &changed["view"]["channels"][1];
        assert_eq!(
            (ch1["name"].as_str(), ch1["chosen"].as_bool()),
            (Some("Oboe"), Some(true))
        );
        assert!(
            h.call("set_voice", json!({"channel": 9, "text": "violin"}))
                .is_err(),
            "drums only take a kit"
        );
        assert!(
            h.call("set_voice", json!({"channel": 1, "text": "no such thing"}))
                .is_err()
        );

        // Modes, strength, take and rules, mid-song.
        h.call(
            "set_mode",
            json!({"style": "pianist", "arrangement": "none"}),
        )
        .unwrap();
        h.call(
            "set_performance",
            json!({"strength": "strong", "take": 2, "rules": "-pedal", "keepOctave": false, "keepRepeats": false, "maxParts": ""}),
        )
        .unwrap();
        let st = h.call("get_state", json!({})).unwrap();
        assert_eq!(st["style"], "pianist");
        assert_eq!(st["strength"], "strong");
        assert_eq!(st["take"], 2);
        let rules = h.call("get_rules", json!({"style": "pianist"})).unwrap();
        let pedal = rules["rules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "pedal")
            .unwrap();
        assert_eq!(
            (pedal["default"].clone(), pedal["on"].clone()),
            (json!(true), json!(false))
        );
        // Relax and Lo-fi's choices are kept while another mode plays.
        let choose = |parts: &str| {
            json!({"strength": "strong", "take": 2, "rules": "-pedal", "keepOctave": false,
                   "keepRepeats": true, "maxParts": parts})
        };
        h.call("set_performance", choose("5")).unwrap();
        let st = h.call("get_state", json!({})).unwrap();
        assert_eq!(
            (&st["keep_repeats"], &st["max_parts"]),
            (&json!(true), &json!("5"))
        );
        assert!(h.call("set_performance", choose("lots")).is_err());
        // A rule kept off by one that replaces it says which, so the window can grey it out.
        h.call(
            "set_performance",
            json!({"strength": "strong", "take": 2, "rules": "-pedal,+phrase-arch", "keepOctave": false, "keepRepeats": false, "maxParts": ""}),
        )
        .unwrap();
        let rules = h.call("get_rules", json!({"style": "pianist"})).unwrap();
        let find = |n: &str| {
            rules["rules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["name"] == n)
                .unwrap()
                .clone()
        };
        assert_eq!(find("phrase-breath")["replacedBy"], "phrase-arch");
        assert_eq!(find("phrase-breath")["on"], false);
        assert_eq!(find("phrase-arch")["replaces"], "phrase-breath");
        assert!(find("pedal")["replacedBy"].is_null());
        h.call(
            "set_performance",
            json!({"strength": "strong", "take": 2, "rules": "-pedal", "keepOctave": false, "keepRepeats": false, "maxParts": ""}),
        )
        .unwrap();
        assert!(
            h.call(
                "set_performance",
                json!({"strength": "loud", "take": 0, "rules": "", "keepOctave": false, "keepRepeats": false, "maxParts": ""})
            )
            .is_err()
        );
        assert!(
            h.call(
                "set_performance",
                json!({"strength": "normal", "take": 0, "rules": "+nonsense", "keepOctave": false, "keepRepeats": false, "maxParts": ""})
            )
            .is_err()
        );

        // The mix in a performance: the take is kept to play as written, with the new mix.
        let kept = h
            .call(
                "set_mix",
                json!({"changes": [{"channel": 0, "name": "pan", "value": 20},
                                   {"channel": 0, "name": "reverb", "value": 70}]}),
            )
            .unwrap();
        assert_eq!(kept, json!("Pianist, take 2"));
        let st = h.call("get_state", json!({})).unwrap();
        assert_eq!(
            (st["style"].clone(), st["kept_from"].clone()),
            (json!("written"), kept)
        );
        let changed = loop {
            let c = h.wait("changed");
            if c["view"]["channels"][0]["pan"] == 20 {
                break c;
            }
        };
        let ch0 = &changed["view"]["channels"][0];
        assert_eq!(
            (ch0["reverb"].clone(), ch0["mixed"]["pan"].clone()),
            (json!(70), json!(true))
        );
        assert!(
            h.call(
                "set_mix",
                json!({"changes": [{"channel": 0, "name": "pan", "value": 200}]})
            )
            .is_err()
        );
        let saved = h.dir.join("kept.mid");
        h.call("save_midi", json!({"path": saved.display().to_string()}))
            .unwrap();
        let song =
            mpp_core::song::Song::from_smf_bytes(&std::fs::read(&saved).unwrap(), "").unwrap();
        assert!(song.messages.iter().any(|m| m.msg == vec![0xB0, 10, 20]));
        // Muting leaves the channel listed, without notes anywhere else.
        h.call("set_mute", json!({"channel": 1, "muted": true}))
            .unwrap();
        let changed = loop {
            let c = h.wait("changed");
            if c["view"]["channels"][1]["muted"] == true {
                break c;
            }
        };
        assert_eq!(changed["view"]["channels"][1]["notes"], 0);
        assert!(
            changed["view"]["notes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n[0] != 1)
        );
        h.call("clear_mix", json!({"channel": null})).unwrap();
        h.call("set_normalize", json!({"on": true})).unwrap();
        assert_eq!(h.call("get_state", json!({})).unwrap()["normalize"], true);
        h.call("set_normalize", json!({"on": false})).unwrap();
        h.call("set_skip_intro", json!({"on": true})).unwrap();
        assert_eq!(h.call("get_state", json!({})).unwrap()["skip_intro"], true);
        h.call("set_skip_intro", json!({"on": false})).unwrap();
        // Choosing a mode performs the file again.
        h.call(
            "set_mode",
            json!({"style": "pianist", "arrangement": "none"}),
        )
        .unwrap();
        let st = h.call("get_state", json!({})).unwrap();
        assert_eq!(
            (st["style"].clone(), st["kept_from"].clone()),
            (json!("pianist"), json!(null))
        );

        // Sheet music from the song as written: the flute channel as a clarinet part.
        let chans = h.call("song_channels", json!({"index": null})).unwrap();
        assert_eq!(chans["channels"].as_array().unwrap().len(), 3);
        let out = h.dir.join("melody.musicxml");
        let summary = h
            .call(
                "export_sheet",
                json!({"index": null, "parts": [[1, "Clarinet (72)"]], "transpose": 0, "grid": 16,
                       "timeSignature": null, "path": out.display().to_string()}),
            )
            .unwrap();
        assert!(!summary.as_array().unwrap().is_empty());
        let xml = std::fs::read_to_string(&out).unwrap();
        assert!(xml.contains("Clarinet in B"));
        assert!(
            h.call(
                "export_sheet",
                json!({"index": null, "parts": [[9, "violin"]], "transpose": 0, "grid": 16,
                       "timeSignature": null, "path": out.display().to_string()}),
            )
            .is_err()
        );

        // MusicXML to MIDI, added to the playlist.
        let score = h.dir.join("ode.musicxml");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../examples/ode-to-joy.musicxml"
            ),
            &score,
        )
        .unwrap();
        let r = h
            .call(
                "convert_sheet",
                json!({"paths": [score.display().to_string()], "instrument": "flute"}),
            )
            .unwrap();
        assert!(PathBuf::from(r["midi"].as_str().unwrap()).exists());
        assert_eq!(r["index"], 2);
        let st = h.call("get_state", json!({})).unwrap();
        assert_eq!(st["items"].as_array().unwrap().len(), 3);

        // Playlist order and removal keep the song playing in its place.
        let st = h.call("set_order", json!({"order": [2, first]})).unwrap();
        assert_eq!(st["current"], 1);
        h.call("transport", json!({"action": "pause"})).unwrap();
        assert_eq!(h.wait("paused")["paused"], true);
        let tools = h.call("sheet_tools", json!({})).unwrap();
        assert_eq!(tools["engines"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn the_settings_file_is_made_on_first_run_and_keeps_the_update_choice() {
        let h = Harness::new("settings");
        let file = h.dir.join("config.toml");
        // The only test that reads the settings file, so changing where it lives is safe.
        unsafe { std::env::set_var("MPP_CONFIG", &file) };
        assert_eq!(
            mpp_core::config::create_if_missing().unwrap(),
            Some(file.clone())
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            mpp_core::config::TEMPLATE
        );
        assert_eq!(
            mpp_core::config::create_if_missing().unwrap(),
            None,
            "only once"
        );

        let st = h.call("get_state", json!({})).unwrap();
        assert_eq!(st["version"], updates::CURRENT);
        assert_eq!(st["check_updates_on_startup"], true);
        assert_eq!(st["config_path"], file.display().to_string());
        // No address yet (the releases aren't published): the button says so.
        if updates::DEFAULT_URL.is_none() {
            assert_eq!(st["update_url_set"], false);
            let e = h.call("check_updates", json!({})).unwrap_err();
            assert!(e.contains("no address"), "{e}");
        }
        // The startup choice is saved in the file, and the file stays valid.
        h.call("set_check_updates_on_startup", json!({"on": false}))
            .unwrap();
        let saved = mpp_core::config::load().unwrap();
        assert_eq!(saved.check_updates_on_startup, Some(false));
        assert!(!updates::check_on_startup(&saved));
        assert_eq!(
            h.call("get_state", json!({})).unwrap()["check_updates_on_startup"],
            false
        );
    }
}
