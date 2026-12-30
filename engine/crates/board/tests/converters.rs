//! ADS1115 and INA219, read and written by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO5=ALERT IO8=SDA IO9=SCL\n\
                     R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n";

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

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

/// AIN0 = 2.5 V, AIN1 = 1 V, AIN2 = 0.1 V from dividers, AIN3 at ground.
const ADS: &str = "U2 ADS1115IDGS: ADDR=GND ALERT/RDY=ALERT GND=GND AIN0=A AIN1=B AIN2=C AIN3=GND VDD=3V3 SDA=SDA SCL=SCL\n\
R3 1k: 5V A\nR4 1k: A GND\nR5 4k: 5V B\nR6 1k: B GND\nR7 4.9k: 5V C\nR8 100: C GND\nR9 10k: 3V3 ALERT";

#[test]
fn ads1115_converts_once_with_gain_and_multiplexer() {
    let script = [
        i2c(0x48, "w 01 r 2"),
        i2c(0x48, "r 2"),
        // AIN0 alone, 4.096 V, single shot at 8 samples a second.
        i2c(0x48, "w 01 c3 03"),
        i2c(0x48, "w 01 r 2"),
        "wait 130ms\n".into(),
        i2c(0x48, "w 01 r 2"),
        i2c(0x48, "w 00 r 2"),
        // AIN0 - AIN1 = 1.5 V at 2.048 V, 860 a second.
        i2c(0x48, "w 01 85 e3"),
        "wait 2ms\n".into(),
        i2c(0x48, "w 00 r 2"),
        // AIN2 - AIN3 = 0.1 V at 0.256 V; AIN1 - AIN3 = 1 V is over that: clipped.
        i2c(0x48, "w 01 bb e3"),
        "wait 2ms\n".into(),
        i2c(0x48, "w 00 r 2"),
        i2c(0x48, "w 01 ab e3"),
        "wait 2ms\n".into(),
        i2c(0x48, "w 00 r 2"),
    ]
    .concat();
    let mut session = session(ADS, &script);
    session.run(0.2).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok 85 83",
            "i2c ok 85 83",
            "i2c ok",
            // Busy: OS reads 0.
            "i2c ok 43 03",
            "i2c ok c3 03",
            // 2.5 V of 4.096 V.
            "i2c ok 4e 20",
            "i2c ok",
            "i2c ok 5d c0",
            "i2c ok",
            "i2c ok 32 00",
            "i2c ok",
            "i2c ok 7f ff",
        ]
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn ads1115_runs_on_and_compares() {
    let script = [
        // Thresholds 2 V and 1 V at 4.096 V full scale.
        i2c(0x48, "w 02 1f 40"),
        i2c(0x48, "w 03 3e 80"),
        // Continuous on AIN1 = 1 V, window comparator, latching, two in a row.
        i2c(0x48, "w 01 52 f5"),
        "wait 20ms\nread 5\n".into(),
        // AIN0 = 2.5 V is above the window.
        i2c(0x48, "w 01 42 f5"),
        "read 5\nwait 20ms\nread 5\n".into(),
        i2c(0x48, "w 01 52 f5"),
        "wait 20ms\nread 5\n".into(),
        i2c(0x48, "w 00 r 2"),
        // Ready pulses: Hi with its top bit, Lo without.
        i2c(0x48, "w 02 00 00"),
        i2c(0x48, "w 03 80 00"),
        i2c(0x48, "w 01 42 80"),
        "until 5 0\nsay low\nuntil 5 1\nsay high\nuntil 5 0\nsay again\n".into(),
    ]
    .concat();
    let mut session = session(ADS, &script);
    session.run(0.5).unwrap();
    let lines = log(&session);
    assert_eq!(
        lines[3..],
        [
            "5=1",
            "i2c ok",
            "5=1",
            "5=0",
            "i2c ok",
            "5=1",
            "i2c ok 1f 40",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "low",
            "high",
            "again"
        ],
        "{lines:?}"
    );
    let at = |word: &str| {
        let line = session.board.console.iter().find(|line| line.text.trim_end() == word);
        line.unwrap().t as f64 * 1e-12
    };
    // A pulse of 8 us, and then 1/128 s until the next.
    assert!((at("high") - at("low") - 8e-6).abs() < 1e-6);
    assert!((at("again") - at("low") - 1.0 / 128.0).abs() < 1e-5);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn ads1115_takes_its_address_from_addr() {
    let at = |addr: &str| {
        let parts = format!("U2 ADS1115: ADDR={addr} GND=GND VDD=3V3 SDA=SDA SCL=SCL");
        let script: String = (0x48..0x4c).map(|address| i2c(address, "r 2")).collect();
        let mut session = session(&parts, &script);
        session.run(0.01).unwrap();
        log(&session).iter().position(|line| line != "i2c failed")
    };
    assert_eq!(
        ["GND", "3V3", "SDA", "SCL"].map(at),
        [Some(0), Some(1), Some(2), Some(3)]
    );
}

#[test]
fn an_input_of_the_ads1115_above_its_supply_is_found() {
    let parts = "U2 ADS1115: ADDR=GND GND=GND VDD=3V3 SDA=SDA SCL=SCL AIN0=5V";
    let mut session = session(parts, &[i2c(0x48, "w 01 c3 83"), "wait 20ms\n".into()].concat());
    session.run(0.05).unwrap();
    assert_eq!(codes(&session), ["pin-voltage"]);
}

/// 5 V through a shunt of 0.1 ohm into 50 ohm: 99.8 mA.
const INA: &str =
    "U2 INA219AxD: A1=GND A0=3V3 SDA=SDA SCL=SCL VS=3V3 GND=GND IN-=OUT IN+=5V\nR3 0.1: 5V OUT\nR4 50: OUT GND";

#[test]
fn ina219_measures_the_current_through_its_shunt() {
    let script = [
        i2c(0x41, "w 00 r 2"),
        "wait 2ms\n".into(),
        i2c(0x41, "w 01 r 2"),
        i2c(0x41, "w 02 r 2"),
        // No calibration yet: current and power are zero.
        i2c(0x41, "w 04 r 2"),
        // 0.1 mA a count with 0.1 ohm: calibration 4096.
        i2c(0x41, "w 05 10 00"),
        "wait 2ms\n".into(),
        i2c(0x41, "w 04 r 2"),
        i2c(0x41, "w 02 r 2"),
        i2c(0x41, "w 03 r 2"),
        i2c(0x41, "w 02 r 2"),
        // Powered down: CNVR stays away.
        i2c(0x41, "w 00 39 98"),
        "wait 2ms\n".into(),
        i2c(0x41, "w 02 r 2"),
        // One triggered conversion of both, range 40 mV: the shunt voltage stops there.
        i2c(0x41, "w 00 21 9b"),
        "wait 2ms\n".into(),
        i2c(0x41, "w 01 r 2"),
    ]
    .concat();
    let mut session = session(INA, &script);
    session.run(0.05).unwrap();
    let lines = log(&session);
    // 9.98 mV = 998 counts; 4.99 V = 1247 counts of 4 mV; 998 x 1247 / 5000 = 248.
    assert_eq!(
        lines,
        [
            "i2c ok 39 9f",
            "i2c ok 03 e6",
            "i2c ok 26 fa",
            "i2c ok 00 00",
            "i2c ok",
            "i2c ok 03 e6",
            "i2c ok 26 fa",
            "i2c ok 00 f8",
            "i2c ok 26 f8",
            "i2c ok",
            "i2c ok 26 f8",
            "i2c ok",
            "i2c ok 03 e6",
        ]
    );
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn an_ina219_board_brings_its_shunt_and_clips_at_its_range() {
    // 5 V into 10 ohm over the shunt of the board: 0.495 A, 49.5 mV.
    let parts = "U2 Adafruit_INA219: VCC=3V3 GND=GND SCL=SCL SDA=SDA VIN+=5V VIN-=OUT\nR4 10: OUT GND";
    let script = [
        "wait 2ms\n".into(),
        i2c(0x40, "w 01 r 2"),
        // Range 40 mV.
        i2c(0x40, "w 00 01 9f"),
        "wait 2ms\n".into(),
        i2c(0x40, "w 01 r 2"),
    ]
    .concat();
    let mut session = session(parts, &script);
    session.run(0.01).unwrap();
    assert_eq!(log(&session), ["i2c ok 13 56", "i2c ok", "i2c ok 0f a0"]);
}
