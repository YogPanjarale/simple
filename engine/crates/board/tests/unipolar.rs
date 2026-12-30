//! The 28BYJ-48, a geared unipolar stepper, on a ULN2003A and on its usual driver board.

use board::{Design, Registry, Session, Sidecar};
use serde_json::Value;
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn board(text: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
}

/// IO2 to IO5 of U1 to the four inputs, and the motor's plug to the outputs.
const ULN: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
    V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
    U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2 IO4=I3 IO5=I4\n\
    U2 ULN2003A: I1=I1 I2=I2 I3=I3 I4=I4 I5=- I6=- I7=- GND=GND COM=5V O1=BLUE O2=PINK O3=YELLOW O4=ORANGE O5=- O6=- O7=-\n\
    M1 28BYJ-48 Symbol=Motor:Stepper_Motor_unipolar_5pin: 1=BLUE 2=PINK 3=YELLOW 4=ORANGE 5=5V";

/// Which inputs are high, IN1 in the lowest bit.
const HALF: [u8; 8] = [0b0001, 0b0011, 0b0010, 0b0110, 0b0100, 0b1100, 0b1000, 0b1001];
const FULL: [u8; 4] = [0b0011, 0b0110, 0b1100, 0b1001];
/// IN2 and IN3 changed places, the usual mistake with a library that expects another order.
const WRONG: [u8; 4] = [0b0101, 0b0110, 0b1010, 0b1001];

/// Holds the first pattern for 50 ms, then makes `steps` steps through the list, forward or
/// back, each after `microseconds`, and holds the last.
fn script(patterns: &[u8], steps: usize, back: bool, microseconds: impl Fn(usize) -> u32) -> String {
    let mut text = String::new();
    let mut last = 0;
    for step in 0..=steps {
        let at = step % patterns.len();
        let pattern = patterns[if back {
            (patterns.len() - at) % patterns.len()
        } else {
            at
        }];
        for pin in 0..4 {
            if (pattern ^ last) >> pin & 1 != 0 {
                text += &format!("out {} {}\n", pin + 2, pattern >> pin & 1);
            }
        }
        last = pattern;
        let wait = if step == 0 { 50_000 } else { microseconds(step) };
        text += &format!("wait {wait}us\n");
    }
    text
}

fn motor(session: &Session, key: &str) -> f64 {
    session.states()["M1"][key].as_f64().unwrap()
}

/// Degrees of the output shaft for so many full steps of the rotor.
fn degrees(steps: f64) -> f64 {
    steps * 360.0 / 32.0 / 63.68395
}

fn quiet(session: &Session) {
    let findings: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code != "console")
        .collect();
    assert!(findings.is_empty(), "{findings:#?}");
}

#[test]
fn half_and_full_steps_turn_the_shaft_both_ways() {
    for (patterns, full_steps) in [(&HALF[..], 0.5), (&FULL[..], 1.0)] {
        for back in [false, true] {
            // 500 half steps or 250 full steps a second.
            let each = (4000.0 * full_steps) as u32;
            let mut session = board(ULN, &script(patterns, 256, back, |_| each));
            session.run(0.05 + 256.0 * each as f64 * 1e-6 + 0.1).unwrap();
            let steps = if back { -256.0 } else { 256.0 } * full_steps;
            let angle = motor(&session, "angle");
            assert!(
                (angle - degrees(steps)).abs() < degrees(1.0),
                "{full_steps} {back}: {angle} of {}",
                degrees(steps)
            );
            assert!((motor(&session, "steps") - steps).abs() < 1.0);
            assert_eq!(motor(&session, "lost"), 0.0);
            quiet(&session);
        }
    }
}

#[test]
fn a_wrong_order_of_the_wires_trembles_without_turning() {
    // The rotor stands on IN1 and IN2 before the wrong order begins.
    let text = format!(
        "out 2 1\nout 3 1\nwait 50ms\nout 2 0\nout 3 0\n{}",
        script(&WRONG, 200, false, |_| 4000)
    );
    let mut session = board(ULN, &text);
    session.run(0.05).unwrap();
    let (mut low, mut high) = (0.0f64, 0.0f64);
    for _ in 0..900 {
        session.run(0.001).unwrap();
        let steps = motor(&session, "steps");
        (low, high) = (low.min(steps), high.max(steps));
    }
    // It moves, but stays within a turn of the field of where it was.
    assert!(high - low > 0.3, "{low} {high}");
    assert!(low > -4.0 && high < 4.0, "{low} {high}");
}

#[test]
fn a_start_that_is_too_fast_loses_steps_and_a_ramp_does_not() {
    let run = |wait: &dyn Fn(usize) -> u32| {
        let mut session = board(ULN, &script(&HALF, 1024, false, wait));
        let seconds: f64 = (1..=1024).map(|step| wait(step) as f64 * 1e-6).sum();
        session.run(0.05 + seconds + 0.1).unwrap();
        (motor(&session, "steps"), motor(&session, "lost"))
    };
    // The data sheet's pull-in: more than 600 a second.
    let (steps, lost) = run(&|_| 1667);
    assert!((steps - 512.0).abs() < 1.0 && lost == 0.0, "600: {steps} {lost}");
    let (steps, lost) = run(&|_| 500);
    assert!(steps < 400.0 && lost >= 20.0, "2000: {steps} {lost}");
    // The same top speed as the data sheet's pull-out of 1000 a second, reached gradually.
    let (steps, lost) = run(&|step| (2500 - 6 * step.min(250) as u32).max(1000));
    assert!((steps - 512.0).abs() < 1.0 && lost == 0.0, "ramp: {steps} {lost}");
}

#[test]
fn the_coils_carry_what_the_driver_lets_through() {
    let mut session = board(ULN, "out 2 1\nout 3 1");
    session.run(0.05).unwrap();
    let states = session.states();
    let coils: Vec<f64> = states["M1"]["coils"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_f64)
        .collect();
    // 5 V less some 0.9 V of the Darlington, into 50 ohm.
    for on in &coils[..2] {
        assert!((on - 0.082).abs() < 0.004, "{coils:?}");
    }
    for off in &coils[2..] {
        assert!(off.abs() < 0.001, "{coils:?}");
    }
    quiet(&session);
}

#[test]
fn the_motor_by_its_value_on_the_driver_board() {
    let text = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
        V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
        U1 script: VDD=3V3 GND=GND IO2=I1 IO3=I2 IO4=I3 IO5=I4\n\
        A1 ULN2003-Driver-Module: IN1=I1 IN2=I2 IN3=I3 IN4=I4 5V=5V GND=GND OUT1=BLUE OUT2=PINK OUT3=YELLOW OUT4=ORANGE\n\
        M1 28BYJ-48: 1=BLUE 2=PINK 3=YELLOW 4=ORANGE 5=5V";
    let mut session = board(text, &script(&HALF, 200, false, |_| 2000));
    session.run(0.6).unwrap();
    assert!((motor(&session, "steps") - 100.0).abs() < 1.0);
    // The 200th half step is the first pattern again: IN1 alone, so blue is low.
    assert!(session.board.net_volts("BLUE").unwrap() < 1.2);
    assert!(session.board.net_volts("PINK").unwrap() > 4.5);
    let states = session.states();
    assert_eq!(states["A1.U"]["outputs"][0], true, "{states:#}");
    quiet(&session);
}

/// KiCad's symbol has the common wire at pin 1, the plug of the motor at pin 5.
#[test]
fn a_common_wire_at_the_wrong_pin_is_found() {
    let text = ULN.replace(
        "1=BLUE 2=PINK 3=YELLOW 4=ORANGE 5=5V",
        "1=5V 2=BLUE 3=PINK 4=YELLOW 5=ORANGE",
    );
    let mut session = board(&text, &script(&HALF, 200, false, |_| 2000));
    session.run(0.6).unwrap();
    let found = |code| {
        session
            .board
            .findings
            .iter()
            .filter(|finding| finding.code == code)
            .count()
    };
    assert_eq!(found("common-wire"), 1, "{:#?}", session.board.findings);
}
