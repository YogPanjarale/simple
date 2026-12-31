//! The touch music kit from its board file. Its own program needs a chip that
//! is not there yet; a scripted one in its place plays a note.

use board::{Session, chips};
use serde_json::{Value, json};

const BOARD: &str = include_str!("../../../../studio/projects/musickit/music-kit.kicad_pcb");
const SETTINGS: &str = include_str!("../../../../studio/projects/musickit/project.json");

/// What plugs into the connectors is not in the board file: 5 V at J1, the
/// amplifier module, a speaker of 8 ohm, the strip of LEDs, and the cap on J3.
fn kit(supply: f64, more: &[(&str, Value)]) -> Session {
    kit_on(BOARD, supply, more)
}

fn kit_on(copper: &str, supply: f64, more: &[(&str, Value)]) -> Session {
    let mut settings: Value = serde_json::from_str(SETTINGS).unwrap();
    settings["parts"]["J1"]["v"] = json!(supply);
    // Without the kit's own program a script keeps its chip busy.
    let script = "amps 0.05\nin 4\nin 14";
    settings["parts"]["U2.MCU"] = json!({"kind": "mcu", "chip": "script", "script": script});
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
    assert!(missing.is_empty(), "{missing:?}");
    assert!(!has(&session, "i2c-no-pullup"), "{:?}", session.board.findings);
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
    assert!(
        on > 3.2 && (-0.01..1.0).contains(&dark) && amps < 0.001,
        "{on} {dark} {amps}"
    );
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

// The kit's own program is an Arduino build with code under the LGPL. The tests take it from the
// folder that the variable `MUSICKIT` names and are skipped without it.

/// The kit with its program, still switched off.
fn loaded(program: &str) -> Option<Session> {
    let Some(folder) = std::env::var("MUSICKIT").ok().filter(|folder| !folder.is_empty()) else {
        eprintln!("skipped: needs the folder with the kit's program in the variable MUSICKIT");
        return None;
    };
    let program = std::fs::read(format!("{folder}/{program}.bin")).unwrap();
    let mut session = kit(5.0, &[("U2.MCU", json!({}))]);
    session.board.load("U2.MCU", &silicon::elf::raw(&program, 0)).unwrap();
    Some(session)
}

/// Switched on and past its start tune.
fn playing(program: &str) -> Option<Session> {
    let mut session = loaded(program)?;
    switch(&mut session, 12);
    session.run(6.8).unwrap();
    let text = said(&mut session);
    assert!(
        text.contains("Ready - Capacitive mode.") && !text.contains("touch pad"),
        "{text}"
    );
    Some(session)
}

fn said(session: &mut Session) -> String {
    let snapshot = session.snapshot();
    let lines = snapshot["serial"].as_array().unwrap().iter();
    lines.filter_map(|line| line["text"].as_str()).collect()
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

/// The menu of the kit: one step of the knob, a press, another step.
fn chosen(session: &mut Session) -> String {
    act(session, "ENC1", "turn", json!(1));
    session.run(0.15).unwrap();
    act(session, "ENC1", "press", Value::Null);
    session.run(0.1).unwrap();
    act(session, "ENC1", "release", Value::Null);
    session.run(0.2).unwrap();
    act(session, "ENC1", "turn", json!(1));
    session.run(0.15).unwrap();
    said(session).trim().to_string()
}

/// A finger on the first pad: the text, the note at the speaker and the LED beside it. Then the
/// knob: the board has its contacts the other way round than the program thinks, so the menu goes
/// from its first line to the last.
#[test]
fn a_finger_plays_and_the_knob_runs_backwards() {
    let Some(mut session) = playing("musickit") else { return };
    act(&mut session, "J5", "touch", json!("S1"));
    session.run(0.1).unwrap();
    let led = session.states()["LED1.D1"]["rgb"].clone();
    let from = session.sound("J12", 0).unwrap();
    session.run(0.1).unwrap();
    act(&mut session, "J5", "release", json!("S1"));
    session.run(0.3).unwrap();
    let text = said(&mut session);
    assert!(text.contains("touch pad1  261.6 Hz"), "{text}");
    // Turquoise, whitened by the touch.
    assert!(led[0].as_u64() < led[1].as_u64() && led[2].as_u64() > Some(60), "{led}");
    let (rate, _, samples) = session.sound("J12", from.1 + from.2.len() as u64).unwrap();
    let loudness = |cents: i32| {
        let hertz = 261.63 * 2f64.powf(cents as f64 / 1200.0);
        board::parts::sound::tone(&samples, rate as f64, hertz)
    };
    let best = (-60..=60).max_by(|a, b| loudness(*a).total_cmp(&loudness(*b))).unwrap();
    // Its strings are half a sample too short: 20000 / (76 - 1/2) Hz is 21 cents high.
    assert!((12..=45).contains(&best), "{best} cents");
    session.run(0.5).unwrap();
    assert_eq!(chosen(&mut session), "screen -> flipped 180");
}

fn play(program: &str, steps: usize, passes: bool) {
    let script: Value =
        serde_json::from_str(include_str!("../../../../studio/projects/musickit/test-designed.json")).unwrap();
    let Some(mut session) = loaded(program) else { return };
    let result = board::script::run(&mut session, &script).unwrap();
    assert_eq!(result["passed"], passes, "{result:#}");
    assert_eq!(result["steps"].as_array().unwrap().len(), steps);
}

#[test]
fn the_script_plays_the_kit() {
    play("musickit", 16, true);
}

/// The script describes the kit with its mistake: it stops at the knob.
#[test]
fn the_script_notices_the_corrected_program() {
    play("musickit-fixed", 13, false);
}

/// The corrected program turns the menu the right way.
#[test]
fn the_corrected_program_turns_the_right_way() {
    let Some(mut session) = playing("musickit-fixed") else {
        return;
    };
    assert_eq!(chosen(&mut session), "voice -> Piano");
}

/// The run-through of the example on the page: the corrected program, and the bridge of JP4
/// opened, so the switch switches the kit off.
#[test]
fn the_example_script_passes() {
    let Ok(folder) = std::env::var("MUSICKIT") else {
        eprintln!("skipped: needs the folder with the kit's program in the variable MUSICKIT");
        return;
    };
    let program = std::fs::read(format!("{folder}/musickit-fixed.bin")).unwrap();
    let mut settings: Value = serde_json::from_str(SETTINGS).unwrap();
    settings["parts"]["JP4"] = json!({"kind": "open"});
    // As the page does it: the bridge of JP4 is taken off the copper.
    let bridge = "(layer \"B.Cu\")\n\t\t\t(uuid \"6ca2be80-b303-42e4-a2f8-aaf8dbbe2d9e\")";
    let copper = BOARD.replace("\r\n", "\n");
    assert!(copper.contains(bridge));
    let cut = copper.replace(bridge, &bridge.replace("B.Cu", "B.Fab"));
    let files = [
        ("music-kit.kicad_pcb".to_string(), cut.into_bytes()),
        ("project.json".to_string(), settings.to_string().into_bytes()),
    ];
    let mut session = Session::open(&files, &chips::registry).unwrap();
    session.board.load("U2.MCU", &silicon::elf::raw(&program, 0)).unwrap();
    let script = serde_json::from_str(include_str!("../../../../studio/projects/musickit/test.json")).unwrap();
    let result = board::script::run(&mut session, &script).unwrap();
    assert_eq!(result["passed"], true, "{result:#}");
}
