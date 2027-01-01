//! The Arduino Uno and Nano: their pin names, the 5 V they work from, and the examples of the Studio.

use board::Session;
use diagram::{to_board, wokwi};
use serde_json::json;
use silicon::chip::Severity;
use silicon::elf;

/// The net that a pin of a board comes to, with a resistor on it.
fn net_of(kind: &str, pin: &str, net: &str) {
    let text = format!(
        r#"{{"version":1,"parts":[{{"id":"a","type":"{kind}"}},{{"id":"r","type":"wokwi-resistor"}}],
            "connections":[["a:{pin}","r:1","",[]]]}}"#
    );
    let imported = to_board(&wokwi(&text).unwrap()).unwrap();
    assert!(imported.missing.is_empty(), "{pin}: {:?}", imported.missing);
    let line = imported.board.lines().find(|line| line.starts_with("r "));
    let line = line.unwrap_or_else(|| panic!("{}", imported.board));
    assert!(
        line.split_whitespace().any(|word| word == format!("1={net}")),
        "{kind} {pin}: {line}"
    );
}

const PINS: [(&str, &str); 29] = [
    ("0", "PD0"),
    ("1", "PD1"),
    ("2", "PD2"),
    ("3", "PD3"),
    ("4", "PD4"),
    ("5", "PD5"),
    ("6", "PD6"),
    ("7", "PD7"),
    ("8", "PB0"),
    ("9", "PB1"),
    ("10", "PB2"),
    ("11", "PB3"),
    ("12", "PB4"),
    ("13", "PB5"),
    ("A0", "PC0"),
    ("A1", "PC1"),
    ("A2", "PC2"),
    ("A3", "PC3"),
    ("A4", "PC4"),
    ("A5", "PC5"),
    ("AREF", "AREF"),
    ("3.3V", "3V3"),
    ("5V", "5V"),
    ("VIN", "5V"),
    ("GND.1", "GND"),
    ("GND.2", "GND"),
    ("RESET", "RESET"),
    // The supply of the pins.
    ("IOREF", "5V"),
    ("A4.2", "PC4"),
];

#[test]
fn the_pins_of_an_uno_and_a_nano_are_those_of_the_arduino_core() {
    for (pin, net) in PINS {
        net_of("wokwi-arduino-uno", pin, net);
        if !matches!(pin, "IOREF" | "A4.2") {
            net_of("wokwi-arduino-nano", pin, net);
        }
    }
    net_of("wokwi-arduino-uno", "A5.2", "PC5");
    for (pin, net) in [("A6", "ADC6"), ("A7", "ADC7"), ("RESET.2", "RESET")] {
        net_of("wokwi-arduino-nano", pin, net);
    }
}

#[test]
fn the_chip_and_the_logic_parts_work_from_5_volts() {
    let text = r#"{"version":1,"parts":[{"id":"a","type":"wokwi-arduino-uno"},{"id":"g","type":"wokwi-gate-not"}],
        "connections":[["a:2","g:IN","",[]]]}"#;
    let board = to_board(&wokwi(text).unwrap()).unwrap().board;
    for start in ["a ", "g "] {
        let line = board.lines().find(|line| line.starts_with(start)).expect("written");
        assert!(line.split_whitespace().any(|word| word == "VCC=5V"), "{line}");
    }
}

/// The example of the Studio in this folder, its program loaded.
fn example(name: &str) -> Session {
    let folder = format!("{}/../../../studio/projects/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let imported = to_board(&wokwi(&text).unwrap()).unwrap();
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let files = vec![
        ("board.txt".to_string(), imported.board.clone().into_bytes()),
        ("board.json".to_string(), imported.settings.to_string().into_bytes()),
    ];
    let mut session = Session::open(&files, &board::chips::registry).unwrap();
    let program = std::fs::read(format!("{folder}/{name}.elf")).unwrap();
    session.board.load(name, &elf::elf(&program).unwrap()).unwrap();
    session
}

fn monitor(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "monitor");
    lines.map(|line| line.text.as_str()).collect()
}

fn faultless(session: &Session) {
    let wrong: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_traffic_light_of_the_uno_goes_through_its_phases_when_the_button_is_pressed() {
    let mut session = example("uno");
    let lit = |session: &Session| {
        let states = session.states();
        ["red", "yellow", "green"].map(|led| {
            states[led]["amps"]
                .as_f64()
                .unwrap_or_else(|| panic!("{led}: {states:#?}"))
                > 5e-3
        })
    };
    session.run(4.0).unwrap();
    assert_eq!(lit(&session), [false, false, true]);
    for (what, seconds) in [("press", 0.1), ("release", 0.4)] {
        session.command(&json!({"part": "btn", "do": what})).unwrap();
        session.run(seconds).unwrap();
    }
    assert_eq!(lit(&session), [false, true, false]);
    session.run(1.0).unwrap();
    assert_eq!(lit(&session), [true, false, false]);
    session.run(3.0).unwrap();
    assert_eq!(lit(&session), [true, true, false]);
    session.run(1.0).unwrap();
    assert_eq!(lit(&session), [false, false, true]);
    assert_eq!(monitor(&session), "green\r\nyellow\r\nred\r\nred yellow\r\ngreen\r\n");
    faultless(&session);
}

#[test]
fn the_servo_of_the_nano_follows_its_potentiometer() {
    let mut session = example("nano");
    for (at, angle) in [(None, 90.0), (Some(0.0), 0.0), (Some(1.0), 180.0), (Some(0.25), 45.0)] {
        if let Some(at) = at {
            session
                .command(&json!({"part": "pot", "do": "turn", "value": at}))
                .unwrap();
        }
        session.run(1.0).unwrap();
        let states = session.states();
        let seen = states["servo"]["angle"]
            .as_f64()
            .unwrap_or_else(|| panic!("{states:#?}"));
        assert!((seen - angle).abs() < 2.0, "{seen} for {angle}");
    }
    let text = monitor(&session);
    assert!(
        text.starts_with("Nano is running\r\nangle 90\r\nangle 0\r\nangle 180\r\nangle 45\r\n"),
        "{text:?}"
    );
    faultless(&session);
}
