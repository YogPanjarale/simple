//! BMP280 and BME280, read by a scripted controller over the real wires. The raw values are
//! put through the compensation formulas of the data sheets, as a driver does it.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO8=SDA IO9=SCL IO10=CS IO18=SCK IO19=MOSI IO20=MISO\n\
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

/// Temperature in 0.01 degrees, pressure in Pa / 256 and humidity in % / 1024.
fn compensate(low: &[u8], high: &[u8], data: &[u8]) -> (i64, i64, i64) {
    let word = |at: usize| u16::from_le_bytes([low[at], low[at + 1]]) as i64;
    let signed = |at: usize| word(at) as u16 as i16 as i64;
    let raw = |at: usize| (data[at] as i64) << 12 | (data[at + 1] as i64) << 4 | data[at + 2] as i64 >> 4;
    let (adc_p, adc_t) = (raw(0), raw(3));
    let var1 = (((adc_t >> 3) - (word(0) << 1)) * signed(2)) >> 11;
    let var2 = (((((adc_t >> 4) - word(0)) * ((adc_t >> 4) - word(0))) >> 12) * signed(4)) >> 14;
    let t_fine = var1 + var2;
    let t = (t_fine * 5 + 128) >> 8;
    let p = |n: usize| signed(6 + 2 * (n - 1));
    let mut var1 = t_fine - 128_000;
    let mut var2 = var1 * var1 * p(6);
    var2 += (var1 * p(5)) << 17;
    var2 += p(4) << 35;
    var1 = ((var1 * var1 * p(3)) >> 8) + ((var1 * p(2)) << 12);
    var1 = (((1_i64 << 47) + var1) * word(6)) >> 33;
    let mut press = 1_048_576 - adc_p;
    press = (((press << 31) - var2) * 3125) / var1;
    var1 = (p(9) * (press >> 13) * (press >> 13)) >> 25;
    var2 = (p(8) * press) >> 19;
    press = ((press + var1 + var2) >> 8) + (p(7) << 4);
    if high.is_empty() {
        return (t, press, 0);
    }
    // 0xA1 is the last byte of the first block, the rest begins at 0xE1.
    let h1 = low[25] as i64;
    let h2 = i16::from_le_bytes([high[0], high[1]]) as i64;
    let h3 = high[2] as i64;
    let h4 = (high[3] as i8 as i64) << 4 | (high[4] & 15) as i64;
    let h5 = (high[5] as i8 as i64) << 4 | (high[4] >> 4) as i64;
    let h6 = high[6] as i8 as i64;
    let adc_h = (data[6] as i64) << 8 | data[7] as i64;
    let mut v = t_fine - 76_800;
    v = ((((adc_h << 14) - (h4 << 20) - (h5 * v)) + 16_384) >> 15)
        * (((((((v * h6) >> 10) * (((v * h3) >> 11) + 32_768)) >> 10) + 2_097_152) * h2 + 8192) >> 14);
    v -= ((((v >> 15) * (v >> 15)) >> 7) * h1) >> 4;
    (t, press, v.clamp(0, 419_430_400) >> 12)
}

const BME: &str = "U2 BME280: VDD=3V3 VDDIO=3V3 GND=GND SCK=SCL SDI=SDA SDO=GND CSB=3V3";

#[test]
fn bme280_gives_what_is_set() {
    // 16 x everything, forced mode.
    let measure = [
        i2c(0x76, "w f2 05"),
        i2c(0x76, "w f4 b5"),
        i2c(0x76, "w f3 r 1"),
        "wait 200ms\n".into(),
        i2c(0x76, "w f3 r 2"),
        i2c(0x76, "w f7 r 8"),
    ]
    .concat();
    let script = [
        i2c(0x76, "w d0 r 1"),
        i2c(0x76, "w 88 r 26"),
        i2c(0x76, "w e1 r 7"),
        i2c(0x76, "w f7 r 8"),
        measure.clone(),
        "wait 100ms\n".into(),
        measure,
    ]
    .concat();
    let mut session = session(BME, &script);
    session.run(0.25).unwrap();
    for (name, value) in [("temperature", -12.34), ("pressure", 87_654.0), ("humidity", 81.5)] {
        act(&mut session, name, json!(value));
    }
    session.run(0.6).unwrap();
    let lines = log(&session);
    assert_eq!(lines[0], "i2c ok 60");
    assert_eq!(lines[3], "i2c ok 80 00 00 80 00 00 80 00");
    // Measuring, then done and back asleep.
    assert_eq!(lines[6], "i2c ok 08");
    assert_eq!(lines[7], "i2c ok 00 b4");
    let (low, high) = (bytes(&lines[1]), bytes(&lines[2]));
    for (line, set) in [(8, (25.0, 101_325.0, 50.0)), (13, (-12.34, 87_654.0, 81.5))] {
        let (t, p, h) = compensate(&low, &high, &bytes(&lines[line]));
        assert_eq!(t, (set.0 * 100.0_f64).round() as i64);
        assert!((p as f64 / 256.0 - set.1).abs() <= 0.1, "{}", p as f64 / 256.0);
        assert!((h as f64 / 1024.0 - set.2).abs() <= 0.02, "{}", h as f64 / 1024.0);
    }
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn bmp280_runs_in_normal_mode_with_coarse_steps_and_a_filter() {
    let parts = "U2 BMP280: VDD=3V3 VDDIO=3V3 GND=GND SCK=SCL SDI=SDA SDO=3V3 CSB=3V3";
    let script = [
        i2c(0x76, "w d0 r 1"),
        i2c(0x77, "w d0 r 1"),
        i2c(0x77, "w 88 r 24"),
        // Standby 62.5 ms, no filter; one sample each, normal mode.
        i2c(0x77, "w f5 20 f4 27"),
        "wait 20ms\n".into(),
        i2c(0x77, "w f7 r 6"),
        "wait 200ms\n".into(),
        i2c(0x77, "w f7 r 6"),
        // Filter 16: the next value comes slowly.
        i2c(0x77, "w f5 30"),
        "wait 200ms\n".into(),
        i2c(0x77, "w f7 r 6"),
        "wait 6s\n".into(),
        i2c(0x77, "w f7 r 6"),
    ]
    .concat();
    let mut session = session(parts, &script);
    session.run(0.1).unwrap();
    act(&mut session, "temperature", json!(30));
    session.run(7.0).unwrap();
    let lines = log(&session);
    assert_eq!(lines[..2], ["i2c failed", "i2c ok 58"]);
    let low = bytes(&lines[2]);
    let at = |line: usize| compensate(&low, &[], &bytes(&lines[line]));
    // 16 bits: the last four of a raw value are zero.
    assert_eq!(bytes(&lines[4])[5], 0);
    assert_eq!(at(4).0, 2500);
    assert!((at(4).1 as f64 / 256.0 - 101_325.0).abs() <= 1.4);
    assert_eq!(at(5).0, 3000);
    assert_eq!(at(7).0, 3000);
    assert_eq!(at(8).0, 3000);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn bme280_answers_on_spi() {
    let parts = "U2 BME280: VDD=3V3 VDDIO=3V3 GND=GND SCK=SCK SDI=MOSI SDO=MISO CSB=CS";
    let spi = |bytes: &str| format!("out 10 0\nspi 18 19 20 0 1M {bytes}\nout 10 1\nwait 1us\n");
    let script = [
        "out 10 1\nout 18 0\nwait 1ms\n".to_string(),
        spi("d0 00"),
        // Writes have bit 7 clear: ctrl_hum and ctrl_meas.
        spi("72 01 74 25"),
        "wait 20ms\n".into(),
        spi("f4 00 00 00 00 00 00 00 00 00 00 00"),
    ]
    .concat();
    let mut session = session(parts, &script);
    session.run(0.05).unwrap();
    let lines = log(&session);
    assert_eq!(lines[0], "spi ok 00 60");
    // Forced mode is over; status, config and the empty 0xf6 are zero.
    // Then the data: pressure, temperature (25 degrees is 0x7edd0) and humidity.
    assert!(lines[2].starts_with("spi ok 00 24 00 00 "), "{}", lines[2]);
    assert!(lines[2].contains(" 7e dd 00 "), "{}", lines[2]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn a_bmp280_with_csb_and_sdo_open_is_found() {
    let parts = "U2 BMP280: VDD=3V3 VDDIO=3V3 GND=GND SCK=SCL SDI=SDA SDO=- CSB=-";
    let session = session(parts, "wait 1ms");
    assert_eq!(codes(&session), ["csb-open", "sdo-open"]);
}

/// The pads of a KiCad board have numbers, and beside them the names of the pins.
#[test]
fn a_sensor_on_a_kicad_board_is_wired_by_its_pin_names() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../studio/test/fixtures/weather.kicad_pcb"
    );
    let text = std::fs::read_to_string(file).unwrap();
    // The controller of the board is the scripted one here.
    let text = text.replace("ESP32-C3", "script").replace("\"GPIO", "\"IO");
    let open = |text: &str| {
        let board = copper::Board::read(text).unwrap();
        let script = i2c(0x76, "w d0 r 1");
        let mut side = Sidecar::default();
        side.parts
            .insert("U1".into(), BTreeMap::from([("script".into(), script)]));
        let mut session = Session::new(Design::from_copper(&board), &side, &no_chips).unwrap();
        session.run(0.01).unwrap();
        session
    };
    let session = open(&text);
    assert_eq!(bytes(log(&session).last().unwrap()), [0x60]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    // Without the names nobody can know which pad is which.
    let bare = open(&text.replace("SDI_3", "~").replace("SCK_4", "~"));
    assert!(log(&bare).last().is_none_or(|line| !line.contains("ok 60")));
}
