//! The Arduino Zero: its pin names, and the example of the Studio with its four LEDs.

use board::Session;
use diagram::{to_board, wokwi};
use serde_json::json;
use silicon::chip::Severity;
use silicon::elf;

#[test]
fn the_pins_of_a_zero_are_those_of_its_variant_file() {
    let pins = [
        ("0", "PA11"),
        ("1", "PA10"),
        ("2", "PA14"),
        ("3", "PA09"),
        ("4", "PA08"),
        ("5", "PA15"),
        ("6", "PA20"),
        ("7", "PA21"),
        ("8", "PA06"),
        ("9", "PA07"),
        ("10", "PA18"),
        ("11", "PA16"),
        ("12", "PA19"),
        ("13", "PA17"),
        ("A0", "PA02"),
        ("A1", "PB08"),
        ("A2", "PB09"),
        ("A3", "PA04"),
        ("A4", "PA05"),
        ("A5", "PB02"),
        ("SDA", "PA22"),
        ("SCL", "PA23"),
        ("MISO", "PA12"),
        ("MOSI", "PB10"),
        ("SCK", "PB11"),
        ("3.3V", "3V3"),
        ("3.3V.2", "3V3"),
        ("IOREF", "3V3"),
        ("5V", "5V"),
        ("VIN", "5V"),
        ("GND.3", "GND"),
        ("RESET", "RESET"),
    ];
    for (pin, net) in pins {
        let text = format!(
            r#"{{"version":1,"parts":[{{"id":"z","type":"board-arduino-zero"}},{{"id":"r","type":"wokwi-resistor"}}],
                "connections":[["z:{pin}","r:1","",[]]]}}"#
        );
        let imported = to_board(&wokwi(&text).unwrap()).unwrap();
        assert!(imported.missing.is_empty(), "{pin}: {:?}", imported.missing);
        let line = imported.board.lines().find(|line| line.starts_with("r "));
        let line = line.unwrap_or_else(|| panic!("{}", imported.board));
        assert!(
            line.split_whitespace().any(|word| word == format!("1={net}")),
            "{pin}: {line}"
        );
    }
}

#[test]
fn a_zero_lights_as_many_leds_as_its_potentiometer_says() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/zero");
    let text = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let imported = to_board(&wokwi(&text).unwrap()).unwrap();
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let files = vec![
        ("board.txt".to_string(), imported.board.clone().into_bytes()),
        ("board.json".to_string(), imported.settings.to_string().into_bytes()),
    ];
    let mut session = Session::open(&files, &board::chips::registry).unwrap();
    let program = std::fs::read(format!("{folder}/zero.elf")).unwrap();
    session.board.load("zero", &elf::elf(&program).unwrap()).unwrap();
    let lit = |session: &Session| {
        let states = session.states();
        ["led1", "led2", "led3", "led4", "zero-LED"].map(|led| {
            states[led]["amps"]
                .as_f64()
                .unwrap_or_else(|| panic!("{led}: {states:#?}"))
                > 0.5e-3
        })
    };
    session.run(0.2).unwrap();
    assert_eq!(lit(&session), [true, true, false, false, false], "{}", imported.board);
    // The LED of the board is on in the second half of each second.
    session.run(0.5).unwrap();
    assert!(lit(&session)[4]);
    session.run(0.5).unwrap();
    assert!(!lit(&session)[4]);
    for (at, count) in [(0.0, 0), (0.3, 1), (0.7, 3), (1.0, 4)] {
        session
            .command(&json!({"part": "pot", "do": "turn", "value": at}))
            .unwrap();
        session.run(0.05).unwrap();
        let bar = lit(&session)[..4].to_vec();
        assert_eq!(bar, (0..4).map(|i| i < count).collect::<Vec<_>>(), "{at}");
    }
    let monitor: String = session
        .board
        .console
        .iter()
        .filter(|line| line.part == "monitor")
        .map(|line| line.text.as_str())
        .collect();
    assert!(
        monitor.starts_with("Zero is running\r\nlevel 2\r\nlevel 0\r\nlevel 1\r\n"),
        "{monitor:?}"
    );
    let wrong: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
