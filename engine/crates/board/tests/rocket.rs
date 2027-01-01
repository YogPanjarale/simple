//! The rocket's flight computer of `studio/projects/fc2`.

use board::script::Play;
use board::{Session, chips};
use serde_json::{Value, json};
use silicon::elf;
use silicon::time::Ps;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/fc2");

fn open(copper: &str, change: impl FnOnce(&mut Value)) -> Session {
    let read = |name: &str| std::fs::read(format!("{DIR}/{name}")).unwrap();
    let mut project: Value = serde_json::from_slice(&read("project.json")).unwrap();
    change(&mut project);
    let files = [
        ("project.json".to_string(), serde_json::to_vec(&project).unwrap()),
        ("fc2.kicad_pcb".to_string(), read(copper)),
    ];
    let mut session = Session::open(&files, &chips::registry).unwrap();
    session.board.load("U1", &elf::elf(&read("fc2.elf")).unwrap()).unwrap();
    session
}

fn play(session: &mut Session, script: &Value) {
    let mut play = Play::new(script).unwrap();
    play.run(session, Ps::MAX).unwrap();
    let result = play.result(session);
    let findings: Vec<_> = session
        .board
        .findings
        .iter()
        .map(|finding| format!("{} ms {}: {}", finding.t / 1_000_000_000, finding.code, finding.message))
        .collect();
    println!("{findings:#?}\n{}", session.states());
    assert_eq!(result["passed"], json!(true), "{result:#}");
}

fn told(text: &str) -> Value {
    json!({ "name": "on the pad", "steps": [
        { "expect": { "within": "2s", "state": { "U3": { "text": text } } } } ] })
}

#[test]
fn a_flight_fires_both_parachutes_at_their_heights() {
    let script = serde_json::from_slice(&std::fs::read(format!("{DIR}/test.json")).unwrap()).unwrap();
    play(&mut open("fc2.kicad_pcb", |_| ()), &script);
}

#[test]
fn an_open_igniter_is_told_on_the_pad() {
    let mut session = open("fc2.kicad_pcb", |project| project["parts"]["J5"]["ohm"] = json!(1e6));
    play(&mut session, &told("PAD h 0 top 0 ign OPEN"));
}

/// The copper of the first version leaves both VDDIO pins and one ground pin without a feed.
#[test]
fn the_board_as_first_drawn_needs_three_wires() {
    let mut session = open("fc2-drawn.kicad_pcb", |_| ());
    session.run(1.0).unwrap();
    let open_pins: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code == "supply-pin-open")
        .map(|finding| finding.message.clone())
        .collect();
    assert_eq!(open_pins.len(), 2, "{open_pins:?}");
    assert_eq!(session.states()["U3"]["sent"], json!(0));

    let mut session = open("fc2-drawn.kicad_pcb", |project| {
        project["wires"] = json!([
            { "from": "U2.2", "to": "U1.17", "ohm": 0.01 },
            { "from": "U2.2", "to": "U1.36", "ohm": 0.01 },
            { "from": "U1.35", "to": "U1.18", "ohm": 0.01 }
        ]);
    });
    play(&mut session, &told("PAD h 0 top 0 ign ok"));
}

/// The test points of the igniters go straight to PA16 and PA17. A fired igniter is open, so the
/// battery stands on them; and nothing but the pin limits the current into the relay's LED.
#[test]
fn firing_puts_the_battery_on_the_processor() {
    let script = serde_json::from_slice(&std::fs::read(format!("{DIR}/test.json")).unwrap()).unwrap();
    let mut session = open("fc2.kicad_pcb", |_| ());
    let mut play = Play::new(&script).unwrap();
    let mut led: f64 = 0.0;
    for step in 1..700 {
        play.run(&mut session, step * 10_000_000_000).unwrap();
        led = led.max(session.states()["U4"]["led"].as_f64().unwrap());
    }
    println!("LED {:.1} mA", led * 1e3);
    let over = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code == "pin-voltage")
        .count();
    assert_eq!(over, 2);
}
