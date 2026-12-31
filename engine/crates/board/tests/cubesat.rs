//! The on-board computer of `studio/projects/cubesat`: the example and its variants, run from
//! the project's own files. The changes of each variant are those of `studio/projects.js`.
//!
//! Time is scaled by 450: an orbit of 5400 s, 36 % of it in eclipse, lasts 12 s, 7.68 s in
//! sunlight and 4.32 s in shadow. The cell's capacity is divided by the same number.

use board::script::Play;
use board::{Session, chips};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::elf;
use silicon::time::Ps;
use std::collections::BTreeSet;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/cubesat");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}/{name}")).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// The project with these settings of parts and these faults added.
fn open(program: &str, parts: Value, faults: Value) -> Session {
    let mut project: Value = serde_json::from_slice(&read("project.json")).unwrap();
    for (part, changes) in parts.as_object().into_iter().flatten() {
        for (key, value) in changes.as_object().unwrap() {
            project["parts"][part][key] = value.clone();
        }
    }
    project["faults"] = faults;
    let board = project["board"].as_str().unwrap().to_string();
    let files = [
        ("project.json".to_string(), serde_json::to_vec(&project).unwrap()),
        (board.clone(), read(&board)),
    ];
    let mut session = Session::open(&files, &chips::registry).unwrap();
    session.board.load("U1", &elf::elf(&read(program)).unwrap()).unwrap();
    session
}

fn console(session: &Session) -> String {
    session.board.console.iter().map(|line| line.text.as_str()).collect()
}

/// Plays a script, which has to pass, and checks that the findings above a note are `finds`.
#[track_caller]
fn play(session: &mut Session, script: &Value, finds: &[&str]) {
    let started = std::time::Instant::now();
    let mut play = Play::new(script).unwrap();
    play.run(session, Ps::MAX).unwrap();
    let result = play.result(session);
    println!(
        "{}: {:.2} s simulated in {:.1} s\n{}{}",
        script["name"],
        session.board.t as f64 * 1e-12,
        started.elapsed().as_secs_f64(),
        console(session),
        session.states()
    );
    assert_eq!(result["passed"], json!(true), "{result:#}");
    let found: BTreeSet<&str> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .map(|finding| finding.code)
        .collect();
    assert_eq!(found, finds.iter().copied().collect(), "{:#?}", session.board.findings);
}

fn script(name: &str) -> Value {
    serde_json::from_slice(&read(name)).unwrap()
}

/// The aged cell at the start of an eclipse.
fn aged() -> Value {
    json!({ "J1": { "phase": 0.64 }, "J2": { "soc": 0.1, "r": 5 } })
}

fn short() -> Value {
    json!({ "kind": "short", "nets": ["SDA", "GND"], "at": "2s", "for": "1s" })
}

#[test]
fn healthy_through_two_orbits() {
    let mut session = open("obc.elf", json!({}), json!([]));
    play(&mut session, &script("test.json"), &[]);
    assert!(!console(&session).contains("start 2"), "no reset");
}

#[test]
fn flipped_bit_is_outvoted() {
    let mut session = open("obc.elf", json!({}), json!([]));
    play(&mut session, &script("test-flip.json"), &[]);
}

#[test]
fn flipped_bit_in_the_only_copy_goes_unnoticed() {
    let mut session = open("obc-first.elf", json!({}), json!([]));
    play(&mut session, &script("test-single.json"), &[]);
    assert!(!console(&session).contains("fram"));
}

#[test]
fn aged_cell_in_eclipse_restarts_in_a_loop() {
    let mut session = open("obc-first.elf", aged(), json!([]));
    play(&mut session, &script("test-restart.json"), &["no-headroom"]);
}

/// The same cell and eclipse, the program with safe mode: nothing is sent below 3.45 V, so the
/// supply holds, and beacons come back once the sun has charged the cell above 3.6 V.
#[test]
fn aged_cell_in_eclipse_with_safe_mode() {
    let mut session = open("obc.elf", aged(), json!([]));
    let script = json!({ "name": "safe mode through the eclipse", "steps": [
        { "expect": { "within": "1s", "serial": { "J4": "obc: safe mode, battery 3.2" } } },
        { "wait": "3s" },
        { "expect": { "state": { "J1": { "eclipse": true }, "U7": { "sent": 0 } }, "volts": { "+3V3": [3.15, 3.3] } } },
        { "expect": { "within": "3s", "serial": { "J4": "obc: normal mode, battery" } } },
        { "expect": { "within": "3s", "serial": { "J4": "beacon: start 1" } } }
    ] });
    play(&mut session, &script, &[]);
    assert!(!console(&session).contains("start 2"), "no reset");
}

#[test]
fn shorted_bus_hangs_the_program_until_the_watchdog_resets_it() {
    let mut session = open("obc-first.elf", json!({}), json!([short()]));
    play(&mut session, &script("test-hang.json"), &["watchdog-reset"]);
    let reset = session
        .board
        .findings
        .iter()
        .find(|f| f.code == "watchdog-reset")
        .unwrap();
    // The last edge on WDI ends the last round before the short at 2 s; 3 s later U4 pulls.
    let at = reset.t as f64 * 1e-12;
    assert!((4.85..=5.0).contains(&at), "reset at {at} s");
}

#[test]
fn shorted_bus_without_the_watchdog_stops_the_program() {
    let open_output = json!({ "kind": "open", "part": "U4", "pin": "7" });
    let mut session = open("obc-first.elf", json!({}), json!([short(), open_output]));
    play(&mut session, &script("test-dead.json"), &["watchdog-reset"]);
    assert!(!console(&session).contains("start 2"));
}

/// The program with time limits needs no watchdog for the same short.
#[test]
fn shorted_bus_is_survived_with_time_limits() {
    let mut session = open("obc.elf", json!({}), json!([short()]));
    let script = json!({ "name": "the bus is stuck for 1 s", "steps": [
        { "expect": { "within": "2500ms", "serial": { "J4": "i2c: bus stuck" } } },
        { "expect": { "within": "1500ms", "serial": { "J4": "i2c: bus free" } } },
        { "wait": "4s" },
        { "expect": { "state": { "U4": { "resets": 0 }, "U7": { "sent": [3, 5] } }, "findings": "none" } }
    ] });
    play(&mut session, &script, &[]);
}
