//! The A4988 driver with a stepper motor behind it.

use board::{Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// Parts with settings as `part key value`.
fn board(text: &str, settings: &[(&str, &str, &str)]) -> Session {
    let mut side = Sidecar::default();
    for (part, key, value) in settings {
        let part: &mut BTreeMap<_, _> = side.parts.entry(part.to_string()).or_default();
        part.insert(key.to_string(), value.to_string());
    }
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
}

fn act(session: &mut Session, part: &str, name: &str) {
    session
        .command(&json!({"part": part, "do": name, "value": Value::Null}))
        .unwrap();
}

/// `wires` says where MS1 to MS3, DIR, ENABLE, RESET and SLEEP go; a button pulses STEP.
fn drive(wires: &str) -> Session {
    let text = format!(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         V2 12V Symbol=Simulation_SPICE:VDC: 1=12V 2=GND\n\
         SW1 button Symbol=Switch:SW_Push: 1=3V3 2=STEP\n\
         U1 A4988: VDD=3V3 GND=GND VMOT=12V STEP=STEP 1A=B1 1B=B2 2A=A1 2B=A2 {wires}\n\
         M1 motor Symbol=Motor:Stepper_Motor_bipolar: A+=A1 A-=A2 B+=B1 B-=B2"
    );
    let mut session = board(&text, &[("SW1", "bounce", "0"), ("M1", "kg", "0")]);
    session.run(0.05).unwrap();
    session
}

fn pulses(session: &mut Session, count: usize) {
    for _ in 0..count {
        act(session, "SW1", "press");
        session.run(0.01).unwrap();
        act(session, "SW1", "release");
        session.run(0.01).unwrap();
    }
}

/// Full steps the rotor has turned.
fn turned(session: &Session) -> f64 {
    session.states()["M1"]["steps"].as_f64().unwrap()
}

#[test]
fn step_pulses_turn_the_motor_by_the_microsteps_chosen() {
    let cases = [
        ("", 1.0),
        ("MS1=3V3", 0.5),
        ("MS2=3V3", 0.25),
        ("MS1=3V3 MS2=3V3", 0.125),
        ("MS1=3V3 MS2=3V3 MS3=3V3", 0.0625),
    ];
    for (select, size) in cases {
        let mut session = drive(&format!("DIR=3V3 RESET=RS SLEEP=RS {select}"));
        pulses(&mut session, 16);
        let want = 16.0 * size;
        assert!((turned(&session) - want).abs() < 0.3, "{select}: {}", turned(&session));
        // VREF / (8 * RS) in both coils together, at any place of the table.
        let amps = session.states()["M1"]["amps"].as_f64().unwrap();
        assert!((amps - 1.0).abs() < 0.02, "{amps}");
    }
    let mut back = drive("RESET=RS SLEEP=RS");
    pulses(&mut back, 8);
    assert!((turned(&back) + 8.0).abs() < 0.3, "{}", turned(&back));
}

#[test]
fn enable_reset_and_sleep_stop_the_motor() {
    for wires in [
        "DIR=3V3 RESET=RS SLEEP=RS ENABLE=3V3",
        "DIR=3V3 SLEEP=RS",
        "DIR=3V3 RESET=3V3 SLEEP=GND",
    ] {
        let mut session = drive(wires);
        pulses(&mut session, 6);
        assert!(turned(&session).abs() < 0.01, "{wires}: {}", turned(&session));
        assert_eq!(session.states()["U1"]["on"], false, "{wires}");
    }
    // The translator goes on behind a disabled output, but not while asleep or in reset.
    let mut disabled = drive("DIR=3V3 RESET=RS SLEEP=RS ENABLE=3V3");
    pulses(&mut disabled, 3);
    assert_eq!(disabled.states()["U1"]["position"], 8 + 64 - 48);
    let mut asleep = drive("DIR=3V3 RESET=3V3 SLEEP=GND");
    pulses(&mut asleep, 3);
    assert_eq!(asleep.states()["U1"]["position"], 8);
}

#[test]
fn without_motor_voltage_the_outputs_are_off() {
    let mut session = board(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 A4988: VDD=3V3 GND=GND RESET=RS SLEEP=RS 1A=B1 1B=B2 2A=A1 2B=A2 VMOT=M",
        &[],
    );
    session.run(0.01).unwrap();
    assert_eq!(session.states()["U1"]["on"], false);
}
