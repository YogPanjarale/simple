//! A board from text lines with scripted chips, for the tests of single parts.
#![allow(dead_code)]

use board::{Design, Session, Sidecar, Status};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Every part whose value is `script` runs the next script. Every part has to be simulated.
pub fn board(design: &str, scripts: &[&str]) -> Session {
    let design = Design::from_text(design).unwrap();
    let mut side = Sidecar::default();
    let chips = design.parts.iter().filter(|part| part.value == "script");
    for (part, script) in chips.zip(scripts) {
        side.parts
            .insert(part.id.clone(), BTreeMap::from([("script".into(), script.to_string())]));
    }
    let session = Session::new(design, &side, &|_| None).unwrap();
    for (part, placed) in session.board.design.parts.iter().zip(&session.board.placed) {
        assert!(
            !matches!(placed.status, Status::Missing(_) | Status::Open),
            "{} is not simulated: {:?}",
            part.id,
            placed.status
        );
    }
    session
}

pub fn run(session: &mut Session, seconds: f64) {
    session.run(seconds).unwrap();
}

/// Lines a scripted chip logged.
pub fn log(session: &Session, part: &str) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == part);
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

pub fn act(session: &mut Session, part: &str, what: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": what, "value": value}))
        .unwrap();
}

/// The codes of the findings, without what the scripted chips printed.
pub fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter().map(|finding| finding.code);
    findings.filter(|code| *code != "console").collect()
}

pub fn state(session: &mut Session, part: &str) -> Value {
    session.snapshot()["parts"][part].clone()
}

pub fn show(session: &Session) {
    session
        .board
        .findings
        .iter()
        .for_each(|f| println!("{} {:?} {}: {}", f.t, f.severity, f.code, f.message));
}

pub fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}
