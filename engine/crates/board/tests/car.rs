//! The car of `studio/projects/car`: three boards on two cables, each with its own program.
//! The brake unit has an RP2040, so these tests need its boot ROM and are skipped without it.

use board::script::Play;
use board::{Session, chips};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::elf;
use silicon::time::Ps;
use std::time::Instant;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/car");

fn read(name: &str) -> Vec<u8> {
    std::fs::read(format!("{DIR}/{name}")).unwrap()
}

fn car() -> Option<Session> {
    let rom = concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf");
    if !std::path::Path::new(rom).is_file() {
        eprintln!("skipped: the RP2040 boot ROM is not installed");
        return None;
    }
    let names = ["project.json", "engine.kicad_pcb", "brake.kicad_pcb", "dash.kicad_pcb"];
    let files: Vec<_> = names.iter().map(|name| (name.to_string(), read(name))).collect();
    let mut session = Session::open(&files, &chips::registry).unwrap();
    for (part, image) in [
        ("engine.U1", elf::elf(&read("engine.elf")).unwrap()),
        ("brake.U1", elf::elf(&read("brake.elf")).unwrap()),
        ("dash.U1", elf::raw(&read("dash.bin"), 0)),
    ] {
        session.board.load(part, &image).unwrap();
    }
    Some(session)
}

fn script() -> Value {
    serde_json::from_slice(&read("test.json")).unwrap()
}

/// Findings above a note, once each.
fn codes(session: &Session) -> Vec<String> {
    let findings = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note);
    let mut codes: Vec<_> = findings
        .map(|finding| format!("{}: {}", finding.code, finding.message))
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

/// Plays `test.json` step by step, and says where each one ended.
fn play(session: &mut Session) -> Value {
    let mut play = Play::new(&script()).unwrap();
    play.run(session, Ps::MAX).unwrap();
    play.result(session)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "some minutes even optimised: run with --release")]
fn the_test_script_passes() {
    let Some(mut session) = car() else { return };
    let started = Instant::now();
    let result = play(&mut session);
    let (simulated, real) = (session.board.t as f64 * 1e-12, started.elapsed().as_secs_f64());
    println!(
        "{simulated:.3} s of the car in {real:.1} s: {:.4} of real time",
        simulated / real
    );
    for step in result["steps"].as_array().unwrap() {
        println!("{:.3} s {} {}", step["t"].as_f64().unwrap(), step["step"], step["why"]);
    }
    let states = session.states();
    println!("wheel {}\nengine {}", states["brake.J3"], states["engine.J3"]);
    for line in &session.board.console {
        println!("{}: {:?}", line.part, line.text);
    }
    for code in codes(&session) {
        println!("{code}");
    }
    assert_eq!(result["passed"], json!(true), "{result:#}");
}
