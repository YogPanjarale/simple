//! Sensor modules of a kit, the TM1637 display, the DPDT relay and the logic parts.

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

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n";

#[test]
fn a_sensor_module_compares_its_analog_output() {
    let text = format!(
        "{POWER}U1 MQ-2 Symbol=Sensor:Module: VCC=5V GND=GND DOUT=D AOUT=A\n\
         U2 sensor Symbol=Sensor:Module: VCC=5V GND=GND DOUT=E AOUT=B"
    );
    let mut session = board(&text, &[("U1", "kind", "gas"), ("U2", "kind", "level")]);
    session.run(0.001).unwrap();
    // 10 k x 0.4^-0.46 = 15.2 k over 10 k.
    assert!((volts(&session, "A") - 1.98).abs() < 0.02, "{}", volts(&session, "A"));
    assert!(volts(&session, "D") > 4.9 && volts(&session, "E") > 4.9);
    assert!(volts(&session, "B") < 0.01);
    act(&mut session, "U1", "ppm", json!(100_000));
    act(&mut session, "U2", "level", json!(60));
    session.run(0.001).unwrap();
    assert!(volts(&session, "A") > 4.4);
    assert!((volts(&session, "B") - 3.0).abs() < 0.01);
    assert!(volts(&session, "D") < 0.1 && volts(&session, "E") < 0.1);
    assert_eq!(session.states()["U1"]["detected"], true);
    assert_eq!(session.states()["U2"]["level"], 60.0);
    assert!(
        session
            .command(&json!({"part": "U2", "do": "ppm", "value": 1}))
            .is_err()
    );
}

#[test]
fn a_heartbeat_module_pulses() {
    let text = format!("{POWER}U1 heartbeat Symbol=Sensor:Module: VCC=5V GND=GND OUT=P");
    let mut session = board(&text, &[("U1", "kind", "heartbeat"), ("U1", "bpm", "120")]);
    let mut rises = Vec::new();
    let mut high = false;
    for step in 0..2000 {
        session.run(0.001).unwrap();
        let now = volts(&session, "P") > 2.5;
        if now && !high {
            rises.push(step);
        }
        high = now;
    }
    assert_eq!(rises.len(), 5, "{rises:?}");
    assert!(
        rises.windows(2).all(|two| (two[1] - two[0] - 500i32).abs() <= 1),
        "{rises:?}"
    );
}

/// A script that sends these frames to a TM1637, clock on IO1 and data on IO2.
fn frames(frames: &[&[u8]]) -> String {
    let mut script = String::from("out 1 1\nout 2 1\nwait 1ms\n");
    let wait = "wait 5us\n";
    for frame in frames {
        script += &format!("out 2 0\n{wait}out 1 0\n{wait}");
        for byte in *frame {
            for bit in 0..8 {
                script += &format!("out 2 {}\n{wait}out 1 1\n{wait}out 1 0\n{wait}", byte >> bit & 1);
            }
            // The answer: let go of the line and read it while the clock is high.
            script += &format!("in 2\n{wait}out 1 1\n{wait}read 2\nout 1 0\n{wait}out 2 0\n{wait}");
        }
        script += &format!("out 1 1\n{wait}out 2 1\n{wait}");
    }
    script
}

#[test]
fn a_tm1637_takes_its_digits() {
    let text = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                U1 script: 3V3=3V3 GND=GND IO1=CLK IO2=DIO\n\
                U2 TM1637 Symbol=Display:TM1637: VCC=3V3 GND=GND CLK=CLK DIO=DIO";
    let script = frames(&[&[0x40], &[0xc0, 0x3f, 0x86, 0x5b, 0x4f], &[0x8a]]);
    let mut session = board(text, &[("U2", "kind", "tm1637"), ("U1", "script", &script)]);
    session.run(0.01).unwrap();
    let state = &session.states()["U2"];
    assert_eq!(state["segments"], json!([0x3f, 0x86, 0x5b, 0x4f, 0, 0]));
    assert_eq!(state["on"], true);
    assert_eq!(state["brightness"], 2);
    // Every byte was answered with a low line.
    let answers: Vec<_> = session
        .board
        .console
        .iter()
        .map(|line| line.text.trim_end().to_string())
        // The chip also takes the pulses on its second pin for serial text.
        .filter(|line| line.starts_with("2="))
        .collect();
    assert_eq!(answers, vec!["2=0"; 7]);
}

#[test]
fn a_dpdt_relay_throws_both_contacts() {
    let text = format!(
        "{POWER}SW1 SW_Push Symbol=Switch:SW_Push: 1=5V 2=COIL\n\
         K1 KS2E-M-DC5 Symbol=Relay:DPDT: COIL1=COIL COIL2=GND P1=5V NC1=A NO1=B P2=5V NC2=C NO2=E\n\
         R1 1k: A GND\nR2 1k: B GND\nR3 1k: C GND\nR4 1k: E GND"
    );
    let mut session = board(&text, &[("K1", "kind", "dpdt")]);
    let seen = |session: &Session| ["A", "B", "C", "E"].map(|net| volts(session, net) > 4.0);
    session.run(0.02).unwrap();
    assert_eq!(seen(&session), [true, false, true, false]);
    act(&mut session, "SW1", "press", json!(null));
    session.run(0.005).unwrap();
    assert_eq!(seen(&session), [true, false, true, false]);
    session.run(0.02).unwrap();
    assert_eq!(seen(&session), [false, true, false, true]);
    act(&mut session, "SW1", "release", json!(null));
    session.run(0.02).unwrap();
    assert_eq!(seen(&session), [true, false, true, false]);
}

const LOGIC: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nR1 10k: A GND\nR2 10k: B GND\n\
                     SW1 SW_Push Symbol=Switch:SW_Push: 1=3V3 2=A\nSW2 SW_Push Symbol=Switch:SW_Push: 1=3V3 2=B\n";

fn press(session: &mut Session, switch: &str, down: bool) {
    act(session, switch, if down { "press" } else { "release" }, json!(null));
}

#[test]
fn gates_follow_their_tables() {
    let ops = ["and", "or", "nand", "nor", "xor", "xnor", "mux"];
    let mut text = LOGIC.to_string();
    text += "NOT not Symbol=Logic:Gate: VCC=3V3 GND=GND IN=A OUT=O-not\n";
    let mut settings = vec![("NOT", "kind", "gate"), ("NOT", "op", "not")];
    for op in ops {
        let select = if op == "mux" { " SEL=B" } else { "" };
        let second = if op == "mux" { "3V3" } else { "B" };
        text += &format!("G{op} {op} Symbol=Logic:Gate: VCC=3V3 GND=GND A=A B={second}{select} OUT=O-{op}\n");
    }
    let names: Vec<_> = ops.iter().map(|op| format!("G{op}")).collect();
    for (name, op) in names.iter().zip(ops) {
        settings.push((name, "kind", "gate"));
        settings.push((name, "op", op));
    }
    let mut session = board(&text, &settings);
    for (a, b) in [(false, false), (true, false), (false, true), (true, true)] {
        press(&mut session, "SW1", a);
        press(&mut session, "SW2", b);
        session.run(0.02).unwrap();
        let out = |op: &str| volts(&session, &format!("O-{op}")) > 1.65;
        assert_eq!(out("not"), !a);
        let expected = [
            a && b,
            a || b,
            !(a && b),
            !(a || b),
            a != b,
            a == b,
            if b { true } else { a },
        ];
        assert_eq!(ops.map(out), expected, "A {a} B {b}");
    }
}

/// D is A and the clock is B; reset and set have switches of their own.
#[test]
fn a_flip_flop_takes_d_at_the_rising_edge() {
    let text = format!(
        "{LOGIC}SW3 SW_Push Symbol=Switch:SW_Push: 1=3V3 2=R\nSW4 SW_Push Symbol=Switch:SW_Push: 1=3V3 2=S\n\
         R3 10k: R GND\nR4 10k: S GND\n\
         F1 DFF Symbol=Logic:FlipFlop: VCC=3V3 GND=GND D=A CLK=B R=R S=S Q=Q NOTQ=N"
    );
    // A bouncing switch would clock it several times.
    let mut settings = vec![("F1", "kind", "flipflop")];
    for switch in ["SW1", "SW2", "SW3", "SW4"] {
        settings.push((switch, "bounce", "0"));
    }
    let mut session = board(&text, &settings);
    let mut after = |switch: &str, down: bool| {
        press(&mut session, switch, down);
        session.run(0.02).unwrap();
        let q = volts(&session, "Q") > 1.65;
        assert_eq!(volts(&session, "N") > 1.65, !q);
        q
    };
    assert!(!after("SW1", true));
    assert!(after("SW2", true));
    // D falls while the clock stays high, and the clock falls: nothing moves.
    assert!(after("SW1", false));
    assert!(after("SW2", false));
    assert!(!after("SW2", true));
    assert!(after("SW4", true));
    assert!(!after("SW3", true));
    assert!(!after("SW4", false));
}

#[test]
fn a_clock_runs_at_its_frequency() {
    let text = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                U1 1k Symbol=Logic:Clock: VCC=3V3 GND=GND CLK=C\nR1 10k: C GND";
    let mut session = board(text, &[("U1", "kind", "clock"), ("U1", "hertz", "1000")]);
    let mut seen = Vec::new();
    for _ in 0..20 {
        session.run(0.000_25).unwrap();
        seen.push(volts(&session, "C") > 1.65);
    }
    assert_eq!(seen.windows(2).filter(|two| !two[0] && two[1]).count(), 5, "{seen:?}");
}
