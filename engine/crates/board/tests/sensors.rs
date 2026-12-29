//! MPU-6050 and DS1307, read and written by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO5=P5 IO8=SDA IO9=SCL\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

fn log(session: &Session) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

/// The module brings its pull-ups: there are no resistors on this board.
const MPU: &str = "U2 GY-521: VCC=5V GND=GND SCL=SCL SDA=SDA AD0=- INT=P5";

#[test]
fn mpu6050_sleeps_until_told_and_then_measures() {
    let script = [
        i2c(0x68, "w 75 r 1"),
        i2c(0x68, "w 6b r 1"),
        i2c(0x68, "w 3b r 14"),
        i2c(0x68, "w 6b 00"),
        i2c(0x68, "w 3b r 14"),
        "wait 10ms\n".into(),
        // Full scale 16 g and 1000 deg/s, then a burst from the first word on.
        i2c(0x68, "w 1b 10 18"),
        i2c(0x68, "w 3b r 14"),
        i2c(0x69, "w 75 r 1"),
    ]
    .concat();
    let mut session = session(MPU, &script);
    session.run(0.008).unwrap();
    for (name, value) in [
        ("accelX", 1.0),
        ("accelY", -3.0),
        ("rotationZ", -100.0),
        ("temp", 36.53),
    ] {
        act(&mut session, "U2", name, json!(value));
    }
    session.run(0.012).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok 68",
            "i2c ok 40",
            "i2c ok 00 00 00 00 00 00 00 00 00 00 00 00 00 00",
            "i2c ok",
            // 1 g on Z at 2 g full scale, 24 degrees.
            "i2c ok 00 00 00 00 40 00 ef 5c 00 00 00 00 00 00",
            "i2c ok",
            // 1 g, -3 g and 1 g at 2048 per g; -100 deg/s at 32.8.
            "i2c ok 08 00 e8 00 08 00 00 00 00 00 00 00 f3 30",
            "i2c failed",
        ]
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    let state = &session.states()["U2"];
    assert_eq!(
        (state["asleep"].as_bool(), state["accelY"].as_f64()),
        (Some(false), Some(-3.0))
    );
}

#[test]
fn mpu6050_saturates_and_resets() {
    let script = [
        i2c(0x68, "w 6b 00"),
        "wait 1ms\n".into(),
        i2c(0x68, "w 3b r 4"),
        i2c(0x68, "w 6b 80"),
        i2c(0x68, "w 6b r 1"),
    ]
    .concat();
    let mut session = session(MPU, &script);
    session.run(0.0005).unwrap();
    act(&mut session, "U2", "accelX", json!(5));
    act(&mut session, "U2", "accelY", json!(-5));
    session.run(0.01).unwrap();
    assert_eq!(log(&session), ["i2c ok", "i2c ok 7f ff 80 00", "i2c ok", "i2c ok 40"]);
}

#[test]
fn mpu6050_raises_int_when_a_sample_is_ready() {
    // Low pass filter on, one sample in 10 ms, the pin held until the status is read.
    let script = [
        i2c(0x68, "w 6b 00"),
        i2c(0x68, "w 19 09 01"),
        i2c(0x68, "w 37 20 01"),
        "in 5\nread 5\nuntil 5 1\nread 5\nwait 1ms\nread 5\n".into(),
        i2c(0x68, "w 3a r 1"),
        "read 5\n".into(),
        i2c(0x68, "w 3a r 1"),
        "until 5 1\nread 5\n".into(),
    ]
    .concat();
    let mut session = session(MPU, &script);
    session.run(0.05).unwrap();
    let lines = log(&session);
    assert_eq!(
        lines[3..],
        ["5=0", "5=1", "5=1", "i2c ok 01", "5=0", "i2c ok 00", "5=1"],
        "{lines:?}"
    );
    let at: Vec<_> = session
        .board
        .console
        .iter()
        .filter(|line| line.text.starts_with("5=1"))
        .collect();
    let apart = (at.last().unwrap().t - at[0].t) as f64 * 1e-12;
    assert!((apart - 0.01).abs() < 1e-4, "{apart}");
}

#[test]
fn two_at_0x68_conflict_unless_ad0_is_high() {
    let clock = "U3 DS1307: VCC=5V GND=GND SCL=SCL SDA=SDA SQW=-\nR1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL";
    let low = session(&format!("{MPU}\n{clock}"), "wait 1ms");
    assert_eq!(codes(&low), ["i2c-address-conflict"]);

    let high = "U2 GY-521: VCC=5V GND=GND SCL=SCL SDA=SDA AD0=3V3 INT=P5";
    let script = [i2c(0x69, "w 75 r 1"), i2c(0x68, "w 00 r 1")].concat();
    let mut session = session(&format!("{high}\n{clock}"), &script);
    session.run(0.01).unwrap();
    assert_eq!(log(&session), ["i2c ok 68", "i2c ok 00"]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// The bare chip, with the resistors of the bus to 3.3 V.
const CLOCK: &str =
    "U2 DS1307: VCC=5V GND=GND SCL=SCL SDA=SDA SQW=P5\nR1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\nR3 10k: 3V3 P5";

fn clock(script: &[String]) -> Session {
    session(CLOCK, &script.concat())
}

#[test]
fn ds1307_counts_time_through_a_leap_day() {
    let mut session = clock(&[
        i2c(0x68, "w 00 r 8"),
        "wait 2500ms\n".into(),
        i2c(0x68, "w 00 r 1"),
        // 28 February 2024, 23:59:58, a Wednesday.
        i2c(0x68, "w 00 58 59 23 04 28 02 24"),
        "wait 2500ms\n".into(),
        i2c(0x68, "w 00 r 7"),
    ]);
    session.run(5.1).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok 00 00 00 07 01 01 00 03",
            "i2c ok 02",
            "i2c ok",
            "i2c ok 00 00 00 05 29 02 24",
        ]
    );
    assert_eq!(session.states()["U2"]["time"], "2024-02-29 00:00:00");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn ds1307_hours_of_twelve_halt_and_memory() {
    let mut session = clock(&[
        // 11:59:59 PM on 31 December 2025, in the mode of 12 hours.
        i2c(0x68, "w 00 59 59 71 04 31 12 25"),
        "wait 1100ms\n".into(),
        i2c(0x68, "w 00 r 7"),
        // Halt: the seconds stand.
        i2c(0x68, "w 00 b0"),
        "wait 2s\n".into(),
        i2c(0x68, "w 00 r 1"),
        // The last two bytes of the memory, and then the pointer is at the seconds again.
        i2c(0x68, "w 3e aa 55"),
        i2c(0x68, "w 08 11 22"),
        i2c(0x68, "w 3e r 3"),
        i2c(0x68, "w 08 r 2"),
    ]);
    session.run(3.2).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok",
            "i2c ok 00 00 52 05 01 01 26",
            "i2c ok",
            "i2c ok b0",
            "i2c ok",
            "i2c ok",
            "i2c ok aa 55 b0",
            "i2c ok 11 22",
        ]
    );
    assert_eq!(session.states()["U2"]["running"], false);
}

#[test]
fn ds1307_takes_a_time_from_outside_and_gives_a_square_wave() {
    let mut session = clock(&[
        "wait 10ms\n".into(),
        i2c(0x68, "w 00 r 7"),
        i2c(0x68, "w 07 10"),
        "in 5\nuntil 5 0\nuntil 5 1\nread 5\nuntil 5 0\nread 5\nuntil 5 1\nread 5\n".into(),
        // 4096 Hz.
        i2c(0x68, "w 07 11"),
        "until 5 0\nuntil 5 1\nread 5\nuntil 5 0\nuntil 5 1\nread 5\n".into(),
        i2c(0x68, "w 07 80"),
        "read 5\n".into(),
        i2c(0x68, "w 07 00"),
        "read 5\n".into(),
    ]);
    session.run(0.005).unwrap();
    act(&mut session, "U2", "time", json!("2031-07-04T09:05:07Z"));
    for bad in [json!("now"), json!("2031-02-29T00:00:00"), json!(5)] {
        let command = json!({"part": "U2", "do": "time", "value": bad});
        assert!(session.command(&command).is_err(), "{command}");
    }
    session.run(3.0).unwrap();
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    let seen: Vec<_> = lines
        .map(|line| (line.text.trim_end(), line.t as f64 * 1e-12))
        .collect();
    assert_eq!(seen[0].0, "i2c ok 07 05 09 06 04 07 31");
    let texts: Vec<_> = seen.iter().map(|line| line.0).collect();
    assert_eq!(
        texts[2..],
        [
            "5=1", "5=0", "5=1", "i2c ok", "5=1", "5=1", "i2c ok", "5=1", "i2c ok", "5=0"
        ],
        "{seen:?}"
    );
    // A second between the rising edges, and 1/4096 s.
    assert!((seen[4].1 - seen[2].1 - 1.0).abs() < 1e-4, "{seen:?}");
    assert!((seen[7].1 - seen[6].1 - 1.0 / 4096.0).abs() < 1e-6, "{seen:?}");
}

/// The resistors of the module lead to its 5 V, which a controller for 3.3 V does not take.
#[test]
fn a_clock_module_pulls_its_bus_to_5_volts() {
    let module = "U2 Tiny_RTC: VCC=5V GND=GND SCL=SCL SDA=SDA SQW=-";
    let mut session = session(module, &i2c(0x68, "w 00 r 1"));
    session.run(0.01).unwrap();
    assert_eq!(log(&session), ["i2c ok 00"]);
    assert_eq!(codes(&session), ["pin-voltage", "pin-voltage"]);
}

#[test]
fn without_5_volts_the_clock_does_not_answer_but_goes_on() {
    let dead = CLOCK.replace("VCC=5V", "VCC=3V3");
    let mut session = session(&dead, &["wait 1500ms\n".to_string(), i2c(0x68, "w 00 r 1")].concat());
    session.run(1.6).unwrap();
    assert_eq!(log(&session), ["i2c failed"]);
    assert_eq!(session.states()["U2"]["time"], "2000-01-01 00:00:01");
    assert!(codes(&session).contains(&"supply-low"), "{:?}", codes(&session));
}

/// An element with ground at its middle pin still joins its other two: the supply of the module's
/// regulator here, and drain and source of a transistor with its gate at ground.
#[test]
fn a_transistor_with_its_gate_at_ground_stays_in_one_circuit() {
    // The usual guard against a battery the wrong way round: 5 V in at the drain, out at the source.
    let text = "Q1 AO3401: G=GND S=OUT D=5V Symbol=Transistor_FET:AO3401A:\nR1 1k: OUT GND";
    let mut side = Sidecar::default();
    side.parts.insert(
        "Q1".into(),
        BTreeMap::from([("kind".into(), "mos".into()), ("type".into(), "p".into())]),
    );
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), "wait 1ms".into())]));
    let design = Design::from_text(&format!("{POWER}{text}")).unwrap();
    let mut session = Session::new(design, &side, &no_chips).unwrap();
    session.run(0.001).unwrap();
    let out = session.board.net_volts("OUT").unwrap();
    assert!((4.9..=5.0).contains(&out), "{out}");
}
