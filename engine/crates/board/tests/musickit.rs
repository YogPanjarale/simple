//! The touch music kit from its board file. Its own program needs a chip that
//! is not there yet; a scripted one in its place plays a note.

use board::{Session, chips};
use serde_json::{Value, json};

const BOARD: &str = include_str!("../fixtures/musickit/music-kit.kicad_pcb");

/// What plugs into the connectors is not in the board file: 5 V at J1, the
/// amplifier module, a speaker of 8 ohm, the strip of LEDs, and the cap on J3.
fn kit(supply: f64, more: &[(&str, Value)]) -> Session {
    kit_on(BOARD, supply, more)
}

fn kit_on(copper: &str, supply: f64, more: &[(&str, Value)]) -> Session {
    let mut settings = json!({"board": "music-kit.kicad_pcb", "parts": {
        "J1": {"kind": "source", "v": supply, "r": 0.1, "pins": {"1": "-", "2": "+"}},
        "PAM1": {"kind": "PAM8403-Module"},
        "J12": {"kind": "speaker", "ohm": 8, "w": 0.5},
        "J3": {"kind": "jumper", "closed": 1},
        "J5": {"kind": "touchpads"},
        "LED1": {"kind": "WS2812-Strip-7"},
        "U2.MCU": {"kind": "mcu", "chip": "script", "script": "amps 0.05\nin 4\nin 14"},
    }});
    for (part, value) in more {
        settings["parts"][part] = value.clone();
    }
    let files = [
        ("music-kit.kicad_pcb".to_string(), copper.as_bytes().to_vec()),
        ("project.json".to_string(), settings.to_string().into_bytes()),
    ];
    Session::open(&files, &chips::registry).unwrap()
}

fn switch(session: &mut Session, value: u32) {
    session
        .command(&json!({"part": "SW1", "do": "set", "value": value}))
        .unwrap();
}

fn supply(session: &Session) -> f64 {
    session.board.net_volts("VCC").unwrap()
}

fn has(session: &Session, code: &str) -> bool {
    session.board.findings.iter().any(|finding| finding.code == code)
}

#[test]
fn every_part_has_a_model() {
    let session = kit(5.0, &[]);
    let missing: Vec<_> = session.describe()["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part["status"] == "not simulated")
        .map(|part| part["id"].as_str().unwrap().to_string())
        .collect();
    // The converter to USB talks only to a computer.
    assert_eq!(missing, ["U2.UART"]);
}

/// JP4, closed as the board comes, feeds the module past the switch, and the
/// module's own regulator feeds the rest.
#[test]
fn the_switch_does_not_switch_the_kit_off() {
    let off = |copper: &str, more: &[(&str, Value)]| {
        let mut session = kit_on(copper, 5.0, more);
        switch(&mut session, 12);
        session.run(0.6).unwrap();
        let on = supply(&session);
        switch(&mut session, 23);
        session.run(1.0).unwrap();
        (on, supply(&session), session.states()["J1"]["amps"].as_f64().unwrap())
    };
    let (on, dark, amps) = off(BOARD, &[]);
    assert!(on > 3.2 && dark > 3.2 && amps > 0.03, "{on} {dark} {amps}");
    // The bridge of JP4 is copper: a knife takes it off the copper layer.
    let bridge = "(layer \"B.Cu\")\n\t\t\t(uuid \"6ca2be80-b303-42e4-a2f8-aaf8dbbe2d9e\")";
    let copper = BOARD.replace("\r\n", "\n");
    assert!(copper.contains(bridge));
    let cut = copper.replace(bridge, &bridge.replace("B.Cu", "B.Fab"));
    let (on, dark, amps) = off(&cut, &[("JP4", json!({"kind": "open"}))]);
    assert!(on > 3.2 && dark < 1.0 && amps < 0.001, "{on} {dark} {amps}");
}

/// A lithium cell leaves the regulators no room, 5 V do.
#[test]
fn one_lithium_cell_is_not_enough() {
    for (volts, enough) in [(3.7, false), (5.0, true)] {
        let mut session = kit(volts, &[]);
        switch(&mut session, 12);
        session.run(0.6).unwrap();
        assert_eq!(supply(&session) > 3.0, enough, "{} V", supply(&session));
        assert_eq!(has(&session, "no-headroom"), !enough, "{:?}", session.board.findings);
    }
}

/// 440 Hz from the pin of the converter through jumper, amplifier and speaker,
/// and a finger on the pad of the first string.
#[test]
fn a_note_reaches_the_speaker() {
    let script = "loopstart\nout 25 1\nwait 1136us\nout 25 0\nwait 1135727ns\nloop";
    let chip = json!({"kind": "mcu", "chip": "script", "script": script});
    let mut session = kit(5.0, &[("U2.MCU", chip)]);
    switch(&mut session, 12);
    session.run(0.5).unwrap();
    let speaker = &session.states()["J12"];
    assert!((speaker["hz"].as_f64().unwrap() - 440.0).abs() < 1.0, "{speaker}");
    assert_eq!(session.sound("J12", 0).unwrap().2.len(), 24_000);
    session
        .command(&json!({"part": "J5", "do": "touch", "value": "S1"}))
        .unwrap();
    assert_eq!(session.states()["J5"]["touched"], json!(["S1"]));
}
