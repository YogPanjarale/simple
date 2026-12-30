//! SHT31 and AHT20, read by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO8=SDA IO9=SCL\n\
                     R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n";
const SHT: &str = "U2 SHT31-DIS: VDD=3V3 VSS=GND SDA=SDA SCL=SCL ADDR=GND ALERT=- RESET=-";
const AHT: &str = "U2 AHT20: VDD=3V3 GND=GND SDA=SDA SCL=SCL";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn act(session: &mut Session, name: &str, value: Value) {
    session
        .command(&json!({"part": "U2", "do": name, "value": value}))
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

fn bytes(line: &str) -> Vec<u8> {
    let data = line.split_once("ok ").expect(line).1;
    data.split(' ')
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect()
}

fn crc(bytes: &[u8]) -> u8 {
    let mut crc = 0xff_u8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { crc << 1 ^ 0x31 } else { crc << 1 };
        }
    }
    crc
}

/// The formulas of section 4.13 of the SHT3x data sheet, after checking both checksums.
fn sht(data: &[u8]) -> (f64, f64) {
    assert_eq!((crc(&data[..2]), crc(&data[3..5])), (data[2], data[5]), "{data:02x?}");
    let word = |at: usize| f64::from(u16::from_be_bytes([data[at], data[at + 1]]));
    (-45.0 + 175.0 * word(0) / 65535.0, 100.0 * word(3) / 65535.0)
}

fn near((t, h): (f64, f64), (celsius, percent): (f64, f64)) {
    assert!((t - celsius).abs() < 0.01 && (h - percent).abs() < 0.01, "{t} {h}");
}

#[test]
fn sht31_single_shot_with_and_without_clock_stretching() {
    // The worked example of the data sheet, section 4.12: 0xBEEF has the checksum 0x92.
    assert_eq!(crc(&[0xbe, 0xef]), 0x92);
    let script = [
        "wait 2ms\n".to_string(),
        // High repeatability, no stretching: the read is refused until 12.5 ms are over.
        i2c(0x44, "w 24 00"),
        "wait 12ms\n".into(),
        i2c(0x44, "r 6"),
        "wait 1ms\n".into(),
        i2c(0x44, "r 6"),
        // Read once: there is nothing left.
        i2c(0x44, "r 6"),
        "wait 100ms\n".into(),
        // With stretching the clock is held.
        "say before\n".into(),
        i2c(0x44, "w 2c 06"),
        i2c(0x44, "r 6"),
        "say after\n".into(),
        // Low repeatability.
        i2c(0x44, "w 24 16"),
        "wait 3ms\n".into(),
        i2c(0x44, "r 6"),
        i2c(0x45, "r 1"),
    ]
    .concat();
    let mut session = session(SHT, &script);
    session.run(0.05).unwrap();
    act(&mut session, "temperature", json!(-20.5));
    act(&mut session, "humidity", json!(87.3));
    session.run(0.2).unwrap();
    let lines = log(&session);
    assert_eq!(lines[..2], ["i2c ok", "i2c failed"]);
    near(sht(&bytes(&lines[2])), (25.0, 50.0));
    assert_eq!(lines[3..6], ["i2c failed", "before", "i2c ok"]);
    near(sht(&bytes(&lines[6])), (-20.5, 87.3));
    near(sht(&bytes(&lines[9])), (-20.5, 87.3));
    assert_eq!(lines[10], "i2c failed");
    let at = |word: &str| {
        let line = session.board.console.iter().find(|line| line.text.trim_end() == word);
        line.unwrap().t as f64 * 1e-12
    };
    let waited = at("after") - at("before");
    assert!((0.0125..0.0135).contains(&waited), "{waited}");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn sht31_periodic_mode_heater_status_and_resets() {
    let script = [
        "wait 2ms\n".to_string(),
        // Status after power-on, then cleared.
        i2c(0x44, "w f3 2d r 3"),
        i2c(0x44, "w 30 41"),
        i2c(0x44, "w f3 2d r 3"),
        // Heater on.
        i2c(0x44, "w 30 6d"),
        i2c(0x44, "w f3 2d r 3"),
        i2c(0x44, "w 30 66"),
        // Ten a second, high repeatability.
        i2c(0x44, "w 27 37"),
        i2c(0x44, "w e0 00 r 6"),
        "wait 20ms\n".into(),
        i2c(0x44, "w e0 00 r 6"),
        i2c(0x44, "w e0 00 r 6"),
        "wait 100ms\n".into(),
        i2c(0x44, "w e0 00 r 6"),
        // A single shot is not taken now; the status says so.
        i2c(0x44, "w 24 00"),
        i2c(0x44, "w f3 2d r 3"),
        i2c(0x44, "w 30 93"),
        "wait 2ms\n".into(),
        i2c(0x44, "w e0 00 r 6"),
        // Soft reset.
        i2c(0x44, "w 30 a2"),
        i2c(0x44, "w f3 2d r 3"),
        "wait 2ms\n".into(),
        i2c(0x44, "w f3 2d r 3"),
        // General call reset.
        i2c(0x44, "w 30 41"),
        i2c(0x00, "w 06"),
        "wait 2ms\n".into(),
        i2c(0x44, "w f3 2d r 3"),
    ]
    .concat();
    let mut session = session(SHT, &script);
    session.run(0.3).unwrap();
    let lines = log(&session);
    let status = |line: usize| {
        let data = bytes(&lines[line]);
        assert_eq!(crc(&data[..2]), data[2]);
        u16::from_be_bytes([data[0], data[1]])
    };
    assert_eq!(status(0), 0x8010);
    assert_eq!(status(2), 0x0000);
    assert_eq!(status(4), 0x2000);
    // Nothing yet, then one result, fetched once, and the next.
    assert_eq!(lines[7], "i2c failed");
    near(sht(&bytes(&lines[8])), (25.0, 50.0));
    assert_eq!(lines[9], "i2c failed");
    near(sht(&bytes(&lines[10])), (25.0, 50.0));
    assert_eq!(status(12), 0x0002);
    // Break, then nothing to fetch; a soft reset makes the chip deaf for a moment.
    assert_eq!(lines[14], "i2c failed");
    assert_eq!(lines[16], "i2c failed");
    assert_eq!(status(17), 0x8010);
    assert_eq!(status(20), 0x8010);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn sht31_address_reset_pin_and_supply() {
    let parts = "U2 SHT31-DIS: VDD=3V3 VSS=GND SDA=SDA SCL=SCL ADDR=3V3 ALERT=- RESET=- \n\
                 U3 SHT30-DIS: VDD=3V3 VSS=GND SDA=SDA SCL=SCL ADDR=GND ALERT=- RESET=GND";
    let script = ["wait 2ms\n".to_string(), i2c(0x45, "w 24 00"), i2c(0x44, "w 24 00")].concat();
    let mut session = session(parts, &script);
    session.run(0.05).unwrap();
    // The second is held in reset.
    assert_eq!(log(&session), ["i2c ok", "i2c failed"]);
}

#[test]
fn aht20_measures_with_busy_bit_and_checksum() {
    let script = [
        "wait 40ms\n".to_string(),
        i2c(0x38, "r 1"),
        i2c(0x38, "w ac 33 00"),
        "wait 75ms\n".into(),
        i2c(0x38, "r 1"),
        "wait 10ms\n".into(),
        i2c(0x38, "r 7"),
        "wait 100ms\n".into(),
        i2c(0x38, "w ac 33 00"),
        "wait 85ms\n".into(),
        i2c(0x38, "r 7"),
        i2c(0x38, "w ba"),
        i2c(0x38, "r 1"),
        "wait 25ms\n".into(),
        i2c(0x38, "r 1"),
    ]
    .concat();
    let mut session = session(AHT, &script);
    session.run(0.15).unwrap();
    act(&mut session, "temperature", json!(61.5));
    act(&mut session, "humidity", json!(12.5));
    session.run(0.4).unwrap();
    let lines = log(&session);
    assert_eq!(lines[..3], ["i2c ok 18", "i2c ok", "i2c ok 98"]);
    for (line, set) in [(3, (25.0, 50.0)), (5, (61.5, 12.5))] {
        let data = bytes(&lines[line]);
        assert_eq!((data[0], crc(&data[..6])), (0x18, data[6]));
        let humidity = u32::from(data[1]) << 12 | u32::from(data[2]) << 4 | u32::from(data[3]) >> 4;
        let temperature = u32::from(data[3] & 15) << 16 | u32::from(data[4]) << 8 | u32::from(data[5]);
        let part = |raw: u32| f64::from(raw) / f64::from(1 << 20);
        near((part(temperature) * 200.0 - 50.0, part(humidity) * 100.0), set);
    }
    assert_eq!(lines[6..], ["i2c ok", "i2c failed", "i2c ok 18"]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}
