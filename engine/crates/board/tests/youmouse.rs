//! The micromouse of `studio/projects/youmouse`. Its processor is an RP2040, so these tests need
//! the boot ROM and are skipped without it.

use board::script::Play;
use board::{Session, chips};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::elf;
use silicon::time::Ps;
use std::time::Instant;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/youmouse");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}/{name}")).unwrap()
}

fn open(change: impl FnOnce(&mut Value)) -> Option<Session> {
    let rom = concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf");
    if !std::path::Path::new(rom).is_file() {
        eprintln!("skipped: the RP2040 boot ROM is not installed");
        return None;
    }
    let mut project: Value = serde_json::from_slice(&read("project.json")).unwrap();
    change(&mut project);
    let files = [
        ("project.json".to_string(), serde_json::to_vec(&project).unwrap()),
        ("youmouse.kicad_pcb".to_string(), read("youmouse.kicad_pcb")),
    ];
    let mut session = Session::open(&files, &chips::registry).unwrap();
    session
        .board
        .load("A1", &elf::elf(&read("youmouse.elf")).unwrap())
        .unwrap();
    Some(session)
}

fn report(session: &Session) {
    for finding in &session.board.findings {
        println!(
            "{} ms {:?} {}: {}",
            finding.t / 1_000_000_000,
            finding.severity,
            finding.code,
            finding.message
        );
    }
    for line in &session.board.console {
        println!("{}: {}", line.part, line.text.trim_end());
    }
}

fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note);
    let mut codes: Vec<_> = findings
        .map(|finding| finding.code)
        .filter(|code| *code != "console")
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

fn rpm(session: &Session, motor: &str) -> f64 {
    session.states()[motor]["rpm"].as_f64().unwrap()
}

#[test]
fn it_drives_turns_at_a_wall_and_drives_on() {
    let Some(mut session) = open(|_| ()) else { return };
    let script = serde_json::from_slice(&read("test.json")).unwrap();
    let started = Instant::now();
    let mut play = Play::new(&script).unwrap();
    play.run(&mut session, Ps::MAX).unwrap();
    let result = play.result(&session);
    let (simulated, real) = (session.board.t as f64 * 1e-12, started.elapsed().as_secs_f64());
    report(&session);
    println!(
        "{simulated:.3} s in {real:.1} s: {:.4} of real time\n{}",
        simulated / real,
        session.states()
    );
    assert_eq!(result["passed"], json!(true), "{result:#}");
}

/// Without the module's pull-up nSLEEP is open and the driver sleeps.
#[test]
fn an_open_sleep_pin_leaves_the_motors_standing() {
    let Some(mut session) = open(|project| project["parts"]["U3"]["sleeppull"] = json!("none")) else {
        return;
    };
    session.run(1.5).unwrap();
    report(&session);
    assert_eq!((rpm(&session, "J14"), rpm(&session, "J15")), (0.0, 0.0));
    assert!(codes(&session).contains(&"input-open"), "{:?}", codes(&session));
}

/// D4 is in reverse for a battery on J16: nothing gets a supply.
#[test]
fn a_battery_on_j16_starts_nothing() {
    let Some(mut session) = open(|project| {
        project["parts"]["PS1"] = json!({ "plugged": 0 });
        project["parts"]["J16"] = json!({ "kind": "battery", "v": 7.4, "pins": { "1": "+", "2": "-" } });
    }) else {
        return;
    };
    session.run(1.5).unwrap();
    report(&session);
    println!("{}", session.states());
    assert_eq!((rpm(&session, "J14"), rpm(&session, "J15")), (0.0, 0.0));
    assert_eq!(session.states()["U2"]["on"], json!(false));
}
