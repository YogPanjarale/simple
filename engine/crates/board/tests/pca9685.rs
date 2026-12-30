//! PCA9685, set by a scripted controller over the real wires, its outputs watched by it too.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO1=P0 IO2=P1 IO3=P15 IO4=OE IO8=SDA IO9=SCL\n\
                     R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n";
/// P0 has a pull-up, so that high impedance reads high and a driven low reads low.
const PARTS: &str = "U2 PCA9685PW: VDD=3V3 VSS=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND A3=GND A4=GND A5=GND \
                     OE=OE LED0=P0 LED1=P1 LED15=P15\nR3 1k: 3V3 P0";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn log(session: &Session) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

fn answers(session: &Session) -> Vec<String> {
    log(session).into_iter().filter(|line| line != "i2c ok").collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

/// Sleep, 50 Hz (prescale 121), wake with auto-increment.
fn setup() -> String {
    [
        "out 4 0\nwait 1ms\n".to_string(),
        i2c(0x40, "w 00 10"),
        i2c(0x40, "w fe 79"),
        i2c(0x40, "w 00 21"),
        "wait 1ms\n".into(),
    ]
    .concat()
}

/// When a line of the log was said, in seconds.
fn at(session: &Session, word: &str) -> f64 {
    let line = session.board.console.iter().find(|line| line.text.trim_end() == word);
    line.expect(word).t as f64 * 1e-12
}

#[test]
fn registers_after_power_on_and_the_prescaler_only_asleep() {
    let script = [
        i2c(0x40, "w 00 r 2"),
        i2c(0x40, "w fe r 1"),
        // All call, without auto-increment: the same register again.
        i2c(0x70, "w 05 r 2"),
        i2c(0x40, "w 00 21"),
        i2c(0x40, "w fe 79"),
        i2c(0x40, "w fe r 1"),
        i2c(0x40, "w 06 r 4"),
        i2c(0x40, "w 00 31"),
        i2c(0x40, "w fe 01"),
        i2c(0x40, "w fe r 1"),
        // After ALL_LED every channel has the value; ALL_LED reads as zero.
        i2c(0x40, "w fa 11 02 33 04"),
        i2c(0x40, "w 42 r 4"),
        i2c(0x40, "w fa r 1"),
        // Software reset.
        i2c(0x00, "w 06"),
        i2c(0x40, "w 00 r 1"),
        i2c(0x41, "r 1"),
    ]
    .concat();
    let mut session = session(PARTS, &script);
    session.run(0.01).unwrap();
    assert_eq!(
        answers(&session),
        [
            "i2c ok 11 11",
            "i2c ok 1e",
            "i2c ok e0 e0",
            "i2c ok 1e",
            "i2c ok 00 00 00 10",
            "i2c ok 03",
            "i2c ok 11 02 33 04",
            "i2c ok 00",
            "i2c ok 11",
            "i2c failed",
        ]
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn pulses_have_the_width_and_period_of_the_prescaler() {
    let script = [
        setup(),
        // LED0 on at 0, off at 307 (a servo's 1.5 ms); LED1 on at 3072, off at 1024.
        i2c(0x40, "w 06 00 00 33 01 00 0c 00 04"),
        "until 1 0\nuntil 1 1\nsay rise\nuntil 1 0\nsay fall\nuntil 1 1\nsay again\n".into(),
        "until 2 0\nuntil 2 1\nsay up\nuntil 2 0\nsay down\n".into(),
        // Full on and full off.
        i2c(0x40, "w 06 00 10 00 00 00 00 00 10"),
        "wait 30ms\nread 1\nread 2\n".into(),
    ]
    .concat();
    let mut session = session(PARTS, &script);
    session.run(0.2).unwrap();
    let step = 122.0 * 40e-9;
    let near = |a: f64, b: f64| assert!((a - b).abs() < 2e-6, "{a} {b}");
    near(at(&session, "fall") - at(&session, "rise"), 307.0 * step);
    near(at(&session, "again") - at(&session, "rise"), 4096.0 * step);
    near(at(&session, "down") - at(&session, "up"), 2048.0 * step);
    let lines = answers(&session);
    assert_eq!(lines[lines.len() - 2..], ["1=1", "2=0"]);
    let state = session.states()["U2"].clone();
    assert!((state["frequency"].as_f64().unwrap() - 50.03).abs() < 0.01, "{state}");
    assert_eq!(state["duty"][0], 1.0);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn output_enable_open_drain_invert_sleep_and_restart() {
    let script = [
        setup(),
        // LED0, LED1 and LED15 full on.
        i2c(0x40, "w 06 00 10 00 00 00 10 00 00"),
        i2c(0x40, "w 42 00 10 00 00"),
        "read 1\nread 2\nread 3\n".into(),
        // OE high: low by default, then high impedance (OUTNE 10): the pull-up wins.
        "out 4 1\nwait 1us\nread 1\nread 2\n".into(),
        i2c(0x40, "w 01 06"),
        "read 1\n".into(),
        // High (OUTNE 01).
        i2c(0x40, "w 01 05"),
        "read 2\nout 4 0\nwait 1us\n".into(),
        // Open drain: "on" lets go, so the output without a pull-up is not driven high.
        i2c(0x40, "w 01 00"),
        "read 1\nread 2\n".into(),
        // Inverted, "on" pulls low.
        i2c(0x40, "w 01 14"),
        "read 1\nread 2\n".into(),
        i2c(0x40, "w 01 04"),
        // Sleep stops the outputs; RESTART brings them back.
        i2c(0x40, "w 00 31"),
        "read 2\n".into(),
        i2c(0x40, "w 00 r 1"),
        i2c(0x40, "w 00 21"),
        "wait 1ms\nread 2\n".into(),
        i2c(0x40, "w 00 a1"),
        "read 2\n".into(),
        i2c(0x40, "w 00 r 1"),
    ]
    .concat();
    let mut session = session(PARTS, &script);
    session.run(0.05).unwrap();
    assert_eq!(
        answers(&session),
        [
            "1=1",
            "2=1",
            "3=1", // on
            "1=0",
            "2=0",
            "1=1",
            "2=1", // OE
            "1=1",
            "2=0", // open drain
            "1=0",
            "2=0", // inverted
            "2=0",
            "i2c ok b1",
            "2=0",
            "2=1",
            "i2c ok 21",
        ]
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn address_pins_and_an_open_oe_pin() {
    let parts = "U2 PCA9685: VDD=3V3 VSS=GND SCL=SCL SDA=SDA A0=3V3 A1=GND A2=3V3 A3=GND A4=GND A5=3V3 OE=-";
    let script = [i2c(0x40, "r 1"), i2c(0x65, "r 1")].concat();
    let mut session = session(parts, &script);
    session.run(0.01).unwrap();
    assert_eq!(log(&session)[0], "i2c failed");
    assert!(log(&session)[1].starts_with("i2c ok"));
    assert_eq!(codes(&session), ["oe-open"]);
}
