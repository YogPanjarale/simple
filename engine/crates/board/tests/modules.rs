//! Small modules that people wire to a board: servo, distance sensor, keypad.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO2=P2 IO3=P3 IO4=P4 IO5=P5\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) -> Result<Value, String> {
    session.command(&json!({"part": part, "do": name, "value": value}))
}

fn servo(pulse: &str, supply: &str, seconds: f64) -> f64 {
    let script = format!("loopstart\nout 5 1\nwait {pulse}\nout 5 0\nwait 18ms\nloop");
    let mut session = session(&format!("M1 SG90: PWM=P5 VCC={supply} GND=GND"), &script);
    session.run(seconds).unwrap();
    session.states()["M1"]["angle"].as_f64().unwrap()
}

#[test]
fn a_servo_turns_to_the_angle_of_its_pulse() {
    for (pulse, angle) in [("500us", 0.0), ("1450us", 90.0), ("2400us", 180.0), ("2600us", 180.0)] {
        let at = servo(pulse, "5V", 0.5);
        assert!((at - angle).abs() < 1.0, "{pulse}: {at}");
    }
    // 60 degrees take 0.1 s: under way after 0.05 s, not there yet.
    let at = servo("2400us", "5V", 0.05);
    assert!((100.0..125.0).contains(&at), "{at}");
    assert_eq!(servo("2400us", "-", 0.5), 90.0, "no supply, no movement");
}

/// How long the echo pin is high, in microseconds, if it rises at all.
fn echo(distance: f64, trigger: &str) -> Option<u64> {
    let script =
        format!("in 5\nout 4 0\nwait 1ms\nout 4 1\nwait {trigger}\nout 4 0\nuntil 5 1\nread 5\nuntil 5 0\nread 5");
    let mut session = session(
        "M1 HC-SR04: VCC=5V TRIG=P4 ECHO=E GND=GND\nR1 1k: E P5\nR2 2k: P5 GND",
        &script,
    );
    act(&mut session, "M1", "distance", json!(distance)).unwrap();
    session.run(0.045).unwrap();
    match session.board.console.as_slice() {
        [] => None,
        [rises, falls] => Some((falls.t - rises.t) / 1_000_000),
        other => panic!("{} edges", other.len()),
    }
}

#[test]
fn the_echo_is_as_long_as_the_way_of_the_sound() {
    for (distance, micros) in [(10.0, 583), (100.0, 5831)] {
        let high = echo(distance, "10us").unwrap();
        assert!(high.abs_diff(micros) <= 5, "{distance} cm: {high} us");
    }
    assert_eq!(echo(10.0, "5us"), None, "the trigger has to last 10 us");
    let high = echo(500.0, "10us").unwrap();
    assert!(high.abs_diff(38_000) <= 5, "nothing comes back: {high} us");
}

/// Pulls one row low after the other and reads the four columns.
#[test]
fn a_keypad_joins_a_row_and_a_column() {
    let script = "od 2 0\nin 4 up\nin 5 up\nwait 1ms\nread 4\nread 5\nod 2 1\nod 3 0\nwait 1ms\nread 4\nread 5";
    let run = |held: &[&str]| {
        let mut session = session("K1 Keypad 4x4: R1=P2 R2=P3 R3=- R4=- C1=P4 C2=P5 C3=- C4=-", script);
        for key in held {
            act(&mut session, "K1", "press", json!(key)).unwrap();
        }
        session.run(0.005).unwrap();
        let lines = session.board.console.iter().map(|line| line.text.trim().to_string());
        lines.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(run(&[]), "4=1 5=1 4=1 5=1");
    assert_eq!(run(&["1"]), "4=0 5=1 4=1 5=1");
    assert_eq!(run(&["5"]), "4=1 5=1 4=1 5=0");
    // Without diodes three corners show the fourth: 2 is not held.
    assert_eq!(run(&["1", "4", "5"]), "4=0 5=0 4=0 5=0");

    let mut session = session("K1 Keypad 4x3: R1=P2 R2=- R3=- R4=- C1=P4 C2=- C3=-", "wait 1ms");
    act(&mut session, "K1", "press", json!("#")).unwrap();
    assert_eq!(session.states()["K1"]["held"], "#");
    act(&mut session, "K1", "release", json!("#")).unwrap();
    assert_eq!(session.states()["K1"]["held"], "");
    assert!(
        act(&mut session, "K1", "press", json!("A")).is_err(),
        "three columns have no A"
    );
}
