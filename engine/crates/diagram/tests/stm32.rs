//! The STM32 examples of the Studio, from their drawing to what the parts show.

use board::Session;
use diagram::{Imported, to_board, wokwi};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::elf;

fn example(name: &str) -> (Imported, Session) {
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
    session.board.load("pill", &elf::elf(&program).unwrap()).unwrap();
    (imported, session)
}

fn shown(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "monitor");
    lines
        .map(|line| line.text.as_str())
        .collect::<String>()
        .replace('\r', "")
}

fn command(session: &mut Session, command: Value) {
    session.command(&command).unwrap();
}

fn assert_sound(session: &Session) {
    let wrong: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Mean current of the LED: it flashes much faster than the eye can follow.
fn brightness(session: &mut Session) -> f64 {
    let looks = 500;
    let sum: f64 = (0..looks)
        .map(|_| {
            session.run(37e-6).unwrap();
            session.states()["led"]["amps"].as_f64().unwrap()
        })
        .sum();
    sum / looks as f64
}

#[test]
fn a_blue_pill_dims_its_led_with_a_knob() {
    let (_, mut session) = example("bluepill");
    session.run(0.3).unwrap();
    let text = shown(&session);
    assert!(text.starts_with("Blue Pill is running\nknob 20"), "{text}");
    let half = brightness(&mut session);
    command(&mut session, json!({"part": "knob", "do": "set", "value": 1.0}));
    session.run(0.4).unwrap();
    let full = brightness(&mut session);
    assert!(
        shown(&session).ends_with("knob 4095, LED 100 %\n"),
        "{}",
        shown(&session)
    );
    assert!((0.45..0.55).contains(&(half / full)) && full > 0.003, "{half} {full}");
    command(&mut session, json!({"part": "button", "do": "press"}));
    session.run(0.1).unwrap();
    command(&mut session, json!({"part": "button", "do": "release"}));
    session.run(0.4).unwrap();
    assert!(shown(&session).ends_with("LED off\n"), "{}", shown(&session));
    assert!(session.states()["led"]["amps"].as_f64().unwrap() < 1e-6);
    assert_sound(&session);
}

#[test]
fn a_black_pill_reads_the_tilt_over_i2c() {
    let (_, mut session) = example("blackpill");
    session.run(0.7).unwrap();
    assert_eq!(
        shown(&session),
        "Black Pill is running\ntilt 0 degrees\ntilt 0 degrees\n"
    );
    // 0.6 g along X and 1 g along Z: the arc tangent of 0.6 is 31 degrees.
    command(&mut session, json!({"part": "imu", "do": "accelX", "value": 0.6}));
    session.run(0.6).unwrap();
    assert!(shown(&session).ends_with("tilt 31 degrees\n"), "{}", shown(&session));
    assert_sound(&session);
}
