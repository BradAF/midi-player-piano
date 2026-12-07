// SPDX-License-Identifier: GPL-3.0-or-later
//! End to end through the operating system's MIDI service, using virtual ports in place of a
//! keyboard. Skipped where virtual ports aren't available (Windows, or Linux without ALSA).

#![cfg(unix)]

use midir::os::unix::{VirtualInput, VirtualOutput};
use midir::{Ignore, MidiInput, MidiOutput};
use mpp_core::playlist::Item;
use mpp_core::recorder::{Recorder, RecorderOptions, Status};
use mpp_core::session::{Event, Output, Session, SessionOptions};
use mpp_core::settings::Settings;
use mpp_core::smf_writer::{EventKind, Track, sort_track, write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[test]
fn plays_to_and_records_from_virtual_ports() {
    // Watch the ports: the sink created below should appear without asking again.
    let (seen_tx, seen_rx) = mpsc::channel::<mpp_core::ports::PortList>();
    let Ok(_watcher) =
        mpp_core::ports::PortWatcher::spawn(Duration::from_millis(100), move |p, _| {
            let _ = seen_tx.send(p.clone());
        })
    else {
        eprintln!("skipped: no MIDI service");
        return;
    };
    let Ok(mut sink_input) = MidiInput::new("mpp test sink") else {
        eprintln!("skipped: no MIDI service");
        return;
    };
    sink_input.ignore(Ignore::None);
    let name = format!("mpp-test-sink-{}", std::process::id());
    let received: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let r2 = received.clone();
    let Ok(_sink) = sink_input.create_virtual(
        &name,
        move |_, m, _| r2.lock().unwrap().push(m.to_vec()),
        (),
    ) else {
        eprintln!("skipped: virtual ports unavailable");
        return;
    };
    std::thread::sleep(Duration::from_millis(300)); // let the port appear
    let mut appeared = false;
    while let Ok(p) = seen_rx.recv_timeout(Duration::from_secs(2)) {
        if p.outputs.contains(&name) {
            appeared = true;
            break;
        }
    }
    assert!(appeared, "the port watcher saw the new port");

    // Play a short song to the virtual port.
    let dir = std::env::temp_dir().join(format!("mpp-virtual-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut t = Track::default();
    t.push(0, EventKind::tempo_bpm(480.0));
    t.push(0, EventKind::Channel(vec![0xC0, 40]));
    for (i, key) in [60u8, 64, 67].iter().enumerate() {
        t.push(i as u64 * 480, EventKind::Channel(vec![0x90, *key, 100]));
        t.push(
            i as u64 * 480 + 400,
            EventKind::Channel(vec![0x80, *key, 0]),
        );
    }
    sort_track(&mut t, true);
    let song = dir.join("arpeggio.mid");
    std::fs::write(&song, write(&[t], 480)).unwrap();

    let (port_name, conn) = mpp_core::ports::open_output(Some(&name)).expect("open virtual sink");
    assert_eq!(port_name, name);
    let (tx, rx) = mpsc::channel();
    let player = Session::spawn(
        Output {
            name: port_name,
            sink: Box::new(conn),
            keyboard: Default::default(),
        },
        vec![Item {
            path: song,
            title: None,
        }],
        Settings::default(),
        SessionOptions::default(),
        tx,
    );
    loop {
        match rx
            .recv_timeout(Duration::from_secs(5))
            .expect("session finished")
        {
            Event::Stopped => break,
            Event::OutputFailed(e) => panic!("{e}"),
            _ => {}
        }
    }
    drop(player);
    std::thread::sleep(Duration::from_millis(100));
    let got = received.lock().unwrap().clone();
    let notes: Vec<u8> = got
        .iter()
        .filter(|m| m.len() == 3 && m[0] == 0x90 && m[2] > 0)
        .map(|m| m[1])
        .collect();
    assert_eq!(notes, [60, 64, 67]);
    assert!(got.contains(&vec![0xC0, 40]));
    assert!(
        got.contains(&mpp_core::messages::XG_SYSTEM_ON.to_vec()),
        "reset sent"
    );

    // Record from a virtual source that behaves like a keyboard playing a User song.
    let src_name = format!("mpp-test-keyboard-{}", std::process::id());
    let mut source = MidiOutput::new("mpp test keyboard")
        .unwrap()
        .create_virtual(&src_name)
        .expect("virtual source");
    std::thread::sleep(Duration::from_millis(300));
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    let (_, _input) = mpp_core::ports::open_input(Some(&src_name), move |t, m| {
        let _ = tx.send((t, m.to_vec()));
    })
    .expect("open virtual source");
    std::thread::sleep(Duration::from_millis(200));

    source.send(&[0xB3, 0x78, 0x00]).unwrap();
    source.send(&[0xC3, 0x00]).unwrap();
    source
        .send(&[0xF0, 0x43, 0x10, 0x4C, 0x02, 0x01, 0x00, 0x01, 0x00, 0xF7])
        .unwrap();
    source.send(&[0xFA]).unwrap();
    // 4 beats at 200 BPM: 12.5 ms per clock; a note on each beat.
    let start = Instant::now();
    for c in 0..96u32 {
        let due = start + Duration::from_micros(12_500 * c as u64);
        while Instant::now() < due {
            std::thread::sleep(Duration::from_micros(200));
        }
        source.send(&[0xF8]).unwrap();
        if c % 24 == 0 {
            source.send(&[0x93, 72 + (c / 24) as u8, 90]).unwrap();
        }
        if c % 24 == 12 {
            source.send(&[0x83, 72 + (c / 24) as u8, 0]).unwrap();
        }
    }
    source.send(&[0xFC]).unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let mut rec = Recorder::new(RecorderOptions {
        title: "Virtual".into(),
        ..Default::default()
    });
    while let Ok((t, m)) = rx.try_recv() {
        rec.feed(t, &m);
    }
    assert_eq!(rec.status(), Status::Done);
    let r = rec.finish(Instant::now()).unwrap();
    assert_eq!(r.notes, 4);
    let (bpm, _) = r.tempo.expect("tempo from clock");
    assert!((bpm - 200.0).abs() <= 2.0, "bpm {bpm}");
    let song = mpp_core::song::Song::from_smf_bytes(&r.smf, "x").unwrap();
    assert_eq!(song.info.programs, vec![(3, 0)]);
    let _ = std::fs::remove_dir_all(&dir);
}
