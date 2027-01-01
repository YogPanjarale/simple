//! The safety controller of `studio/projects/safety`: two STM32F103 check each other and drive
//! one of two relays in series each. Whatever single thing fails, the load goes off and stays off.

use board::script::Play;
use board::{Session, chips};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::elf;
use silicon::time::Ps;
use std::time::Instant;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/safety");

/// From an event to the pin of a chip that did not fail: added up at the top of `source/main.c`.
const REACT: f64 = 10e-3;
/// TE, Power PCB Relay RT2, 05-2011, Rev. 0511, page 1: release time at most, DC coil, without
/// a diode across the coil.
const RELEASE: f64 = 6e-3;
const LIMIT: f64 = REACT + RELEASE;
const STEP: f64 = 250e-6;

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}/{name}")).unwrap()
}

/// The project with these changes, as a variant of the page makes them.
fn open(change: impl FnOnce(&mut Value)) -> Session {
    let mut project: Value = serde_json::from_slice(&read("project.json")).unwrap();
    change(&mut project);
    let files = [
        ("project.json".to_string(), serde_json::to_vec(&project).unwrap()),
        ("safety.kicad_pcb".to_string(), read("safety.kicad_pcb")),
    ];
    let mut session = Session::open(&files, &chips::registry).unwrap();
    for (part, name) in project["firmware"].as_object().unwrap() {
        let image = elf::elf(&read(name.as_str().unwrap())).unwrap();
        session.board.load(part, &image).unwrap();
    }
    for command in project["start"].as_array().into_iter().flatten() {
        session.command(command).unwrap();
    }
    session
}

fn act(session: &mut Session, part: &str, name: &str) {
    session.command(&json!({"part": part, "do": name})).unwrap();
}

fn on(session: &Session) -> bool {
    session.states()["J4"]["amps"].as_f64().unwrap().abs() > 0.1
}

fn run(session: &mut Session, seconds: f64) {
    session.run(seconds).unwrap();
}

fn start(session: &mut Session) {
    act(session, "SW3", "press");
    run(session, 0.05);
    act(session, "SW3", "release");
    run(session, 0.05);
}

/// Powered, off, then started and on.
fn started(change: impl FnOnce(&mut Value)) -> Session {
    let mut session = open(change);
    run(&mut session, 0.1);
    assert!(!on(&session), "on before the start");
    start(&mut session);
    assert!(on(&session), "{:?} {:?}", text(&session, "J5"), codes(&session));
    session
}

fn text(session: &Session, part: &str) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == part);
    lines.map(|line| line.text.as_str()).collect()
}

fn codes(session: &Session) -> Vec<String> {
    let findings = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note);
    let mut codes: Vec<_> = findings
        .map(|finding| finding.code.to_string())
        .filter(|code| code != "console")
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

/// How long the load stays on from now, up to `most` seconds.
fn drops(session: &mut Session, most: f64) -> f64 {
    for k in 0..(most / STEP) as u32 {
        if !on(session) {
            return k as f64 * STEP;
        }
        run(session, STEP);
    }
    f64::INFINITY
}

/// Neither time nor the start button brings the load back, and a chip says why.
fn stays_off(session: &mut Session, reason: &str) {
    for _ in 0..100 {
        run(session, 0.001);
        assert!(!on(session), "on again");
    }
    act(session, "J2", "close");
    run(session, 0.1);
    start(session);
    assert!(!on(session), "started with a fault");
    let all = text(session, "J5") + &text(session, "J6");
    assert!(all.contains(reason), "{all:?}");
}

#[test]
fn a_healthy_controller_starts_stops_and_starts_again() {
    let mut session = started(|_| ());
    for _ in 0..500 {
        run(&mut session, 0.001);
        assert!(on(&session), "{:?}", text(&session, "J5"));
    }
    for _ in 0..2 {
        act(&mut session, "J2", "open");
        let time = drops(&mut session, 0.3);
        println!("stop: off after {:.2} ms, limit {:.0}", time * 1e3, LIMIT * 1e3);
        assert!(time <= LIMIT, "{time} s");
        run(&mut session, 0.1);
        act(&mut session, "J2", "close");
        run(&mut session, 0.1);
        assert!(!on(&session), "on without the start button");
        start(&mut session);
        assert!(on(&session), "{:?}", text(&session, "J5"));
    }
    assert_eq!(codes(&session), Vec::<String>::new());
    for (part, chip) in [("J5", "A"), ("J6", "B")] {
        let expected = format!("chip {chip} up\r\nrun\r\nstop\r\nrun\r\nstop\r\nrun\r\n");
        assert_eq!(text(&session, part), expected);
    }
}

#[test]
fn a_welded_relay_is_found_before_the_next_start() {
    for (relay, name) in [("K1", "A"), ("K2", "B")] {
        let mut session = started(|_| ());
        act(&mut session, relay, "weld");
        run(&mut session, 0.1);
        act(&mut session, "J2", "open");
        let time = drops(&mut session, 0.3);
        println!("relay {name} welded: off after {:.2} ms", time * 1e3);
        assert!(time <= LIMIT, "{time} s");
        stays_off(&mut session, &format!("fault: relay {name} does not follow"));
        assert_eq!(codes(&session), ["relay-welded"]);
    }
}

#[test]
fn a_chip_that_hangs_is_told_by_the_other_one() {
    let mut session = started(|project| project["firmware"]["U2"] = json!("safety-hang.elf"));
    // It stops 300 ms after the start and holds its output high.
    let time = drops(&mut session, 0.5);
    assert!(time < 0.5, "{time}");
    assert!(session.board.net_volts("OUT_B").unwrap() > 3.0);
    assert_eq!(session.states()["K2"]["on"], json!(true), "its relay holds");
    assert_eq!(session.states()["K1"]["on"], json!(false));
    stays_off(&mut session, "fault: the other chip is silent");
}

#[test]
fn a_stuck_stop_contact_is_found() {
    for pins in [["J2.1", "J2.2"], ["J2.3", "J2.4"]] {
        let mut session = started(|project| project["faults"] = json!([{"kind": "short", "pins": pins}]));
        run(&mut session, 0.2);
        // Nobody can see it before the button is pushed.
        assert!(on(&session));
        act(&mut session, "J2", "open");
        let time = drops(&mut session, 0.3);
        println!("{pins:?} stuck: off after {:.2} ms", time * 1e3);
        assert!(time <= LIMIT, "{time} s");
        stays_off(&mut session, "fault: the contacts differ");
    }
}

#[test]
fn a_clock_that_drifts_away_switches_the_load_off() {
    for (chip, sure) in [("U1", "U2"), ("U2", "U1")] {
        let mut session = started(|_| ());
        run(&mut session, 0.2);
        session
            .command(&json!({"do": "fault", "part": chip, "kind": "drift", "factor": 0.92}))
            .unwrap();
        let time = drops(&mut session, 0.3);
        println!("{chip} 8 % slow, {sure} not: off after {:.2} ms", time * 1e3);
        assert!(time <= LIMIT, "{time} s");
        stays_off(&mut session, "fault: the other chip is silent");
    }
}

fn play(session: &mut Session, script: &str) -> Value {
    let script = serde_json::from_slice(&read(script)).unwrap();
    let mut play = Play::new(&script).unwrap();
    play.run(session, Ps::MAX).unwrap();
    play.result(session)
}

fn passes(script: &str, finds: &[&str], change: impl FnOnce(&mut Value)) {
    let mut session = open(change);
    let started = Instant::now();
    let result = play(&mut session, script);
    let (simulated, real) = (session.board.t as f64 * 1e-12, started.elapsed().as_secs_f64());
    println!(
        "{script}: {simulated:.3} s in {real:.2} s, {:.2} of real time",
        simulated / real
    );
    assert_eq!(
        result["passed"],
        json!(true),
        "{script}: {result:#}\n{:?}",
        text(&session, "J5")
    );
    assert_eq!(codes(&session), finds, "{script}");
}

#[test]
fn the_test_scripts_of_the_page_pass() {
    passes("test.json", &[], |_| ());
    passes("test-weld.json", &["relay-welded"], |project| {
        project["start"] = json!([{"part": "K1", "do": "weld"}])
    });
    passes("test-hang.json", &["uart-overrun"], |project| {
        project["firmware"]["U2"] = json!("safety-hang.elf")
    });
    passes("test-stuck.json", &[], |project| {
        project["faults"] = json!([{"kind": "short", "pins": ["J2.1", "J2.2"]}])
    });
    passes("test-clock.json", &["uart-baud"], |project| {
        project["faults"] = json!([{"kind": "drift", "part": "U2", "factor": 0.92, "at": "1s"}]);
    });
}
