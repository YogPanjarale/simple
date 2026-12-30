//! BH1750, read by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO8=SDA IO9=SCL IO10=DVI\n\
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

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

#[test]
fn bh1750_one_time_continuous_and_measurement_time() {
    let script = [
        "out 10 0\nwait 1ms\nout 10 1\nwait 1ms\n".to_string(),
        i2c(0x23, "r 2"),
        // One time, high resolution: 500 lux are 600 counts after 120 ms.
        i2c(0x23, "w 20"),
        "wait 110ms\n".into(),
        i2c(0x23, "r 2"),
        "wait 20ms\n".into(),
        i2c(0x23, "r 2"),
        "wait 100ms\n".into(),
        // Continuous, second high resolution: twice the counts, and it follows the light.
        i2c(0x23, "w 11"),
        "wait 130ms\n".into(),
        i2c(0x23, "r 2"),
        "wait 300ms\n".into(),
        i2c(0x23, "r 2"),
        // Measurement time 138: twice as long, twice the counts. Then low resolution.
        i2c(0x23, "w 44"),
        i2c(0x23, "w 6a"),
        i2c(0x23, "w 23"),
        "wait 25ms\n".into(),
        i2c(0x23, "r 2"),
        "wait 10ms\n".into(),
        i2c(0x23, "r 2"),
        // Reset clears the result, powered up.
        i2c(0x23, "w 01"),
        i2c(0x23, "w 07"),
        i2c(0x23, "r 2"),
        i2c(0x5c, "r 2"),
    ]
    .concat();
    let parts = "U2 BH1750FVI: VCC=3V3 GND=GND SCL=SCL SDA=SDA ADDR=GND DVI=DVI";
    let mut session = session(parts, &script);
    session.run(0.5).unwrap();
    session
        .command(&json!({"part": "U2", "do": "lux", "value": 1001}))
        .unwrap();
    session.run(0.6).unwrap();
    let lines: Vec<_> = log(&session).into_iter().filter(|line| line != "i2c ok").collect();
    assert_eq!(
        lines,
        [
            "i2c ok 00 00",
            "i2c ok 00 00",
            "i2c ok 02 58",
            "i2c ok 04 b0",
            // 1001 lux x 1.2 x 2 = 2402.
            "i2c ok 09 62",
            // Still the old one, then 1000 lux x 1.2 x 2 = 2400 in the low resolution.
            "i2c ok 09 62",
            "i2c ok 09 60",
            "i2c ok 00 00",
            "i2c failed",
        ]
    );
    let codes: Vec<_> = session.board.findings.iter().map(|finding| finding.code).collect();
    assert!(
        codes.iter().all(|code| *code == "console"),
        "{:?}",
        session.board.findings
    );
}

#[test]
fn bh1750_addr_high_and_dvi_low() {
    let parts = "U2 BH1750FVI: VCC=3V3 GND=GND SCL=SCL SDA=SDA ADDR=3V3 DVI=DVI";
    let script = [
        "out 10 0\nwait 1ms\n".to_string(),
        i2c(0x5c, "r 2"),
        "out 10 1\nwait 1ms\n".into(),
        i2c(0x5c, "r 2"),
    ]
    .concat();
    let mut session = session(parts, &script);
    session.run(0.02).unwrap();
    assert_eq!(log(&session), ["i2c failed", "i2c ok 00 00"]);
}

/// Zero in the register would be a measurement without end; the chip's least value is 31.
#[test]
fn bh1750_measurement_time_stays_in_its_range() {
    let parts = "U2 BH1750FVI: VCC=3V3 GND=GND SCL=SCL SDA=SDA ADDR=GND DVI=3V3";
    let script = [
        "wait 1ms\n".to_string(),
        i2c(0x23, "w 10"),
        i2c(0x23, "w 40"),
        i2c(0x23, "w 60"),
        "wait 200ms\n".into(),
        i2c(0x23, "r 2"),
    ]
    .concat();
    let mut session = session(parts, &script);
    session.run(0.3).unwrap();
    // 500 lux x 1.2 x 31 / 69 = 270.
    assert_eq!(log(&session).last().unwrap(), "i2c ok 01 0e");
}
