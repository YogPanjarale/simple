//! INA226, ACS712, the thermocouple converters, both compasses and the ADXL345, read over the
//! real wires by a scripted controller. The numbers are those of the data sheets.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO4=INT1 IO5=INT2 IO8=SDA IO9=SCL IO10=CS IO18=SCK IO19=MOSI IO20=MISO\n";
const PULLUPS: &str = "R1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n";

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

fn clean(session: &Session) {
    assert!(codes(session).is_empty(), "{:?}", session.board.findings);
}

fn volts(session: &Session, net: &str) -> f64 {
    let node = session.board.design.find(net).unwrap();
    session.board.volts(node)
}

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

fn spi(mode: u8, bytes: &str) -> String {
    format!("out 10 0\nspi 18 19 20 {mode} 1M {bytes}\nout 10 1\nwait 2us\n")
}

fn control_names(session: &Session, part: &str) -> Vec<String> {
    let states = session.states();
    let controls = states[part]["controls"].as_array().unwrap();
    controls
        .iter()
        .map(|control| control["do"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// 5 V through a shunt of 0.1 ohm into 50 ohm: 99.8 mA, 9.98 mV and 4.99 V.
const INA: &str = "U2 INA226: A1=GND A0=3V3 SDA=SDA SCL=SCL VS=3V3 GND=GND IN-=OUT IN+=5V VBUS=OUT ALERT=INT1\n\
                   R3 0.1: 5V OUT\nR4 50: OUT GND\nR5 10k: 3V3 INT1\n";

#[test]
fn ina226_measures_and_calibrates() {
    let script = [
        i2c(0x41, "w fe r 2"),
        i2c(0x41, "w ff r 2"),
        i2c(0x41, "w 00 r 2"),
        "wait 5ms\n".into(),
        i2c(0x41, "w 01 r 2"),
        i2c(0x41, "w 02 r 2"),
        i2c(0x41, "w 04 r 2"),
        // 0.1 mA a count with 0.1 ohm: 0.00512 / (0.0001 x 0.1) = 512.
        i2c(0x41, "w 05 02 00"),
        "wait 5ms\n".into(),
        i2c(0x41, "w 04 r 2"),
        i2c(0x41, "w 03 r 2"),
    ]
    .concat();
    let mut session = session(&format!("{PULLUPS}{INA}"), &script);
    session.run(0.05).unwrap();
    // 3992 counts of 2.5 uV and of 1.25 mV; 998 x 3992 / 20000 = 199 counts of 2.5 mW.
    assert_eq!(
        log(&session),
        [
            "i2c ok 54 49",
            "i2c ok 22 60",
            "i2c ok 41 27",
            "i2c ok 0f 98",
            "i2c ok 0f 98",
            "i2c ok 00 00",
            "i2c ok",
            "i2c ok 03 e6",
            "i2c ok 00 c7",
        ]
    );
    clean(&session);
}

#[test]
fn ina226_takes_its_time_and_averages() {
    let script = [
        "wait 1ms\n".to_string(),
        // One triggered average of four, 1.1 ms each for shunt and bus: 8.8 ms.
        i2c(0x41, "w 00 43 23"),
        "wait 5500us\nsay half\nwait 2500us\n".into(),
        i2c(0x41, "w 06 r 2"),
        "wait 2ms\n".into(),
        i2c(0x41, "w 06 r 2"),
        i2c(0x41, "w 06 r 2"),
        i2c(0x41, "w 01 r 2"),
    ]
    .concat();
    let mut session = session(&format!("{PULLUPS}{INA}"), &script);
    // Half of the conversions see 5 V, half 2.5 V.
    session.run(0.0076).unwrap();
    act(&mut session, "V1", "volts", json!(2.5));
    session.run(0.03).unwrap();
    // CVRF comes with the fourth and goes with the read; (3992 + 1996) / 2 = 2994.
    assert_eq!(
        log(&session),
        [
            "i2c ok",
            "half",
            "i2c ok 00 00",
            "i2c ok 00 08",
            "i2c ok 00 00",
            "i2c ok 0b b2"
        ]
    );
}

#[test]
fn ina226_pulls_alert_over_its_limit() {
    let script = [
        "in 4\n".to_string(),
        "wait 1ms\n".into(),
        // Shunt over 9 mV = 3600 counts, latched.
        i2c(0x41, "w 07 0e 10"),
        i2c(0x41, "w 06 80 01"),
        "read 4\nwait 5ms\nread 4\nwait 10ms\n".into(),
        // The current has gone down meanwhile; the latch holds until the register is read.
        "read 4\n".into(),
        i2c(0x41, "w 06 r 2"),
        "read 4\n".into(),
    ]
    .concat();
    let mut session = session(&format!("{PULLUPS}{INA}"), &script);
    session.run(0.01).unwrap();
    act(&mut session, "V1", "volts", json!(2.5));
    session.run(0.02).unwrap();
    let lines = log(&session);
    assert_eq!(
        lines,
        ["i2c ok", "i2c ok", "4=1", "4=0", "4=0", "i2c ok 80 19", "4=1"],
        "{lines:?}"
    );
    clean(&session);
}

#[test]
fn a_bus_voltage_over_the_rating_of_the_ina226_is_found() {
    let parts = format!(
        "{PULLUPS}V3 48V Symbol=Simulation_SPICE:VDC: 1=48V 2=GND\n\
         U2 INA226: A1=GND A0=GND SDA=SDA SCL=SCL VS=3V3 GND=GND IN-=GND IN+=GND VBUS=48V"
    );
    let mut session = session(&parts, "wait 10ms\n");
    session.run(0.01).unwrap();
    assert_eq!(codes(&session), ["pin-voltage"]);
}

/// The load takes its current through the sensor.
fn acs(value: &str, ohms: &str) -> Session {
    let parts = format!("U2 {value}: VCC=5V GND=GND VIOUT=OUT IP+=5V IP-=LOAD\nR3 {ohms}: LOAD GND\nR4 10k: OUT GND");
    let mut session = session(&parts, "wait 1ms\n");
    session.run(0.002).unwrap();
    session
}

#[test]
fn acs712_gives_half_the_supply_and_so_much_per_ampere() {
    for (value, ohms, sensitivity) in [
        ("ACS712ELCTR-05B-T", "5", 0.185),
        ("ACS712ELCTR-20A-T", "0.5", 0.100),
        ("ACS712ELCTR-30A-T", "0.25", 0.066),
    ] {
        let session = acs(value, ohms);
        let amps = session.states()["U2"]["amps"].as_f64().unwrap();
        // The load, the 1.2 milliohm path and the source.
        let load: f64 = ohms.parse().unwrap();
        assert!((amps - 5.0 / (load + 0.0022)).abs() < 0.01, "{value}: {amps} A");
        let drop = volts(&session, "5V") - volts(&session, "LOAD");
        assert!((drop - amps * 1.2e-3).abs() < 1e-5, "{value}: {drop} V");
        let supply = volts(&session, "5V");
        let want = supply / 2.0 + sensitivity * supply / 5.0 * amps;
        assert!((volts(&session, "OUT") - want).abs() < 0.002, "{value}");
    }
}

#[test]
fn acs712_follows_the_direction_and_the_supply() {
    let parts = "U2 ACS712-05B: VCC=5V GND=GND VIOUT=OUT IP+=LOAD IP-=5V\nR3 5: LOAD GND";
    let mut session = session(parts, "wait 1ms\n");
    session.run(0.002).unwrap();
    let out = volts(&session, "OUT");
    assert!((out - (2.5 - 0.185)).abs() < 0.003, "{out}");
    act(&mut session, "V1", "volts", json!(4.6));
    session.run(0.004).unwrap();
    // 0.92 A, and zero and sensitivity 0.92 of theirs at 5 V.
    let out = volts(&session, "OUT");
    assert!((out - (2.3 - 0.185 * 0.92 * 0.92)).abs() < 0.003, "{out}");
    clean(&session);
}

#[test]
fn a_current_over_the_range_of_the_acs712_is_found() {
    assert_eq!(codes(&acs("ACS712-05B", "0.5")), ["current-range"]);
    clean(&acs("ACS712-05B", "5"));
}

/// A module of a MAX6675 on SPI.
const SLOW: &str = "U2 MAX6675-Module: VCC=3V3 GND=GND SCK=SCK CS=CS SO=MISO";

#[test]
fn max6675_converts_while_cs_is_high() {
    let script = [
        "out 10 1\nout 18 0\n".to_string(),
        // Nothing is converted yet.
        "wait 100ms\n".into(),
        spi(0, "00 00"),
        // CS low stopped that conversion: the next one counts from here.
        "wait 180ms\n".into(),
        spi(0, "00 00"),
        "wait 180ms\n".into(),
        spi(0, "00 00"),
    ]
    .concat();
    let mut session = session(SLOW, &script);
    act(&mut session, "U2", "temperature", json!(100.25));
    session.run(0.4).unwrap();
    act(&mut session, "U2", "open", json!(1));
    session.run(0.5).unwrap();
    // 401 quarters of a degree from bit 3, and bit 2 for the open thermocouple.
    assert_eq!(log(&session), ["spi ok 00 00", "spi ok 0c 88", "spi ok 0c 8c"]);
    assert_eq!(control_names(&session, "U2"), ["temperature", "open"]);
    clean(&session);
}

#[test]
fn a_max6675_read_too_often_is_found() {
    let script = format!(
        "out 10 1\nout 18 0\nwait 200ms\nloopstart\n{}wait 50ms\nloop",
        spi(0, "00 00")
    );
    let mut session = session(SLOW, &script);
    session.run(0.6).unwrap();
    assert_eq!(codes(&session), ["read-too-fast"]);
}

#[test]
fn a_bare_thermocouple_converter_with_t_minus_wrong_is_found() {
    let max6675 = "U2 MAX6675ISA: 1=GND 2=TN 3=TP 4=3V3 5=SCK 6=CS 7=MISO 8=-";
    let max31855 = "U2 MAX31855KASA: 1=GND 2=GND 3=TP 4=3V3 5=SCK 6=CS 7=MISO 8=-";
    for parts in [max6675, max31855] {
        let mut session = session(parts, "out 10 1\nwait 1ms\n");
        session.run(0.002).unwrap();
        assert_eq!(codes(&session), ["thermocouple-ground"], "{parts}");
    }
}

#[test]
fn max31855_gives_both_temperatures_and_its_faults() {
    let parts = "U2 MAX31855KASA: 1=GND 2=TN 3=TP 4=3V3 5=SCK 6=CS 7=MISO 8=-";
    let script = [
        "out 10 1\nout 18 0\nwait 300ms\n".to_string(),
        spi(0, "00 00 00 00"),
        "wait 200ms\n".into(),
        spi(0, "00 00 00 00"),
    ]
    .concat();
    let mut session = session(parts, &script);
    // Tables 2 and 3 of the data sheet: -0.25 and -55 degrees.
    act(&mut session, "U2", "temperature", json!(-0.25));
    act(&mut session, "U2", "chipTemperature", json!(-55));
    session.run(0.4).unwrap();
    act(&mut session, "U2", "open", json!(1));
    session.run(0.2).unwrap();
    assert_eq!(log(&session), ["spi ok ff fc c9 00", "spi ok ff fd c9 01"]);
    assert_eq!(
        control_names(&session, "U2"),
        ["temperature", "open", "chipTemperature", "shortGround", "shortSupply"]
    );
    clean(&session);
}

const HMC: &str = "U2 HMC5883L-Module: VCC=3V3 GND=GND SCL=SCL SDA=SDA DRDY=INT1";

#[test]
fn hmc5883l_measures_once_or_all_the_time() {
    let script = [
        "wait 10ms\n".to_string(),
        i2c(0x1e, "w 0a r 3"),
        // The one measurement of power-on is read away; then a single one takes 6 ms.
        i2c(0x1e, "w 03 r 6"),
        i2c(0x1e, "w 02 01"),
        "wait 5ms\n".into(),
        i2c(0x1e, "w 09 r 1"),
        "wait 2ms\n".into(),
        i2c(0x1e, "w 09 r 1"),
        i2c(0x1e, "w 03 r 6"),
        i2c(0x1e, "w 02 r 1"),
        // Gain 390 counts per gauss, continuous at 15 Hz: the first after two periods.
        i2c(0x1e, "w 01 a0"),
        i2c(0x1e, "w 02 00"),
        "wait 120ms\n".into(),
        i2c(0x1e, "w 09 r 1"),
        "wait 20ms\n".into(),
        i2c(0x1e, "w 09 r 1"),
        i2c(0x1e, "w 03 r 6"),
    ]
    .concat();
    let mut session = session(HMC, &script);
    for (axis, microtesla) in [("fieldX", 100), ("fieldY", -50), ("fieldZ", 20)] {
        act(&mut session, "U2", axis, json!(microtesla));
    }
    session.run(0.2).unwrap();
    // X, Z, Y: 1 G, 0.2 G, -0.5 G at 1090 counts per gauss.
    assert_eq!(
        log(&session),
        [
            "i2c ok 48 34 33",
            // The fields set above were there before the first measurement.
            "i2c ok 04 42 00 da fd df",
            "i2c ok",
            "i2c ok 00",
            "i2c ok 01",
            "i2c ok 04 42 00 da fd df",
            "i2c ok 03",
            "i2c ok",
            "i2c ok",
            "i2c ok 00",
            "i2c ok 01",
            "i2c ok 01 86 00 4e ff 3d",
        ]
    );
    assert_eq!(control_names(&session, "U2"), ["fieldX", "fieldY", "fieldZ"]);
    clean(&session);
}

#[test]
fn hmc5883l_says_overflow() {
    let script = "wait 1ms\n".to_string() + &i2c(0x1e, "w 02 01") + "wait 8ms\n" + &i2c(0x1e, "w 03 r 2");
    let mut session = session(HMC, &script);
    act(&mut session, "U2", "fieldX", json!(300));
    session.run(0.05).unwrap();
    assert_eq!(log(&session)[1], "i2c ok f0 00");
}

#[test]
fn qmc5883l_tells_ready_skipped_and_overflow() {
    let script = [
        "in 4\nwait 10ms\n".to_string(),
        i2c(0x0d, "w 0d r 1"),
        i2c(0x0d, "w 0b 01"),
        // Continuous, 10 Hz, 2 G.
        i2c(0x0d, "w 09 01"),
        "wait 90ms\n".into(),
        i2c(0x0d, "w 06 r 1"),
        "wait 20ms\nread 4\n".into(),
        i2c(0x0d, "w 06 r 1"),
        i2c(0x0d, "w 00 r 6"),
        "read 4\n".into(),
        i2c(0x0d, "w 06 r 1"),
        "wait 250ms\n".into(),
        i2c(0x0d, "w 06 r 1"),
        // 8 G.
        i2c(0x0d, "w 09 11"),
        "wait 150ms\n".into(),
        i2c(0x0d, "w 00 r 2"),
    ]
    .concat();
    let parts = "U2 QMC5883L-Module: VCC=3V3 GND=GND SCL=SCL SDA=SDA DRDY=INT1";
    let mut session = session(parts, &script);
    for (axis, microtesla) in [("fieldX", 100), ("fieldY", -50), ("fieldZ", 20)] {
        act(&mut session, "U2", axis, json!(microtesla));
    }
    session.run(0.6).unwrap();
    // 12000 counts per gauss at 2 G, 3000 at 8 G, low byte first.
    assert_eq!(
        log(&session),
        [
            "i2c ok ff",
            "i2c ok",
            "i2c ok",
            "i2c ok 00",
            "4=1",
            "i2c ok 01",
            "i2c ok e0 2e 90 e8 60 09",
            "4=0",
            "i2c ok 00",
            "i2c ok 05",
            "i2c ok",
            "i2c ok b8 0b",
        ]
    );
    clean(&session);
}

#[test]
fn qmc5883l_says_overflow() {
    // 3 G at a range of 2 G.
    let script = "wait 1ms\n".to_string() + &i2c(0x0d, "w 09 01") + "wait 110ms\n" + &i2c(0x0d, "w 06 r 1");
    let mut session = session("U2 QMC5883L-Module: VCC=3V3 GND=GND SCL=SCL SDA=SDA", &script);
    act(&mut session, "U2", "fieldX", json!(300));
    session.run(0.2).unwrap();
    assert_eq!(log(&session)[1], "i2c ok 03");
}

const ADXL: &str =
    "U2 ADXL345BCCZ: VS=3V3 VDD_I/O=3V3 GND=GND CS=3V3 SDO/ALT_ADDRESS=GND SDA=SDA SCL=SCL INT1=INT1 INT2=INT2";

#[test]
fn adxl345_on_i2c_measures_in_its_ranges() {
    let script = [
        "in 4\nin 5\nwait 2ms\n".to_string(),
        i2c(0x53, "w 00 r 1"),
        // Full resolution, 16 g; then measure at 100 Hz, DATA_READY on INT1.
        i2c(0x53, "w 31 0b"),
        i2c(0x53, "w 2e 80"),
        i2c(0x53, "w 2d 08"),
        "read 4\nwait 15ms\nread 4\n".into(),
        i2c(0x53, "w 32 r 6"),
        "read 4\n".into(),
        // 10 bits, 2 g, then 4 g.
        i2c(0x53, "w 31 00"),
        "wait 15ms\n".into(),
        i2c(0x53, "w 32 r 6"),
        i2c(0x53, "w 31 01"),
        "wait 15ms\n".into(),
        i2c(0x53, "w 32 r 6"),
    ]
    .concat();
    let mut session = session(&format!("{PULLUPS}{ADXL}"), &script);
    act(&mut session, "U2", "accelX", json!(-3));
    session.run(0.1).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok e5",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "4=0",
            "4=1",
            // -3 g and 1 g at 256 counts per g.
            "i2c ok 00 fd 00 00 00 01",
            "4=0",
            "i2c ok",
            // Clipped at -2 g.
            "i2c ok 00 fe 00 00 00 01",
            "i2c ok",
            "i2c ok 80 fe 00 00 80 00",
        ]
    );
    assert_eq!(control_names(&session, "U2"), ["accelX", "accelY", "accelZ"]);
    clean(&session);
}

#[test]
fn adxl345_notices_activity() {
    let script = [
        "in 5\nwait 2ms\n".to_string(),
        // 2 g on any axis, DC coupled, on INT2.
        i2c(0x1d, "w 24 20 00 00 70"),
        i2c(0x1d, "w 2e 10 10"),
        i2c(0x1d, "w 2d 08"),
        "wait 30ms\nread 5\nwait 30ms\nread 5\n".into(),
        i2c(0x1d, "w 30 r 1"),
    ]
    .concat();
    let parts = format!("{PULLUPS}{}", ADXL.replace("ADDRESS=GND", "ADDRESS=3V3"));
    let mut session = session(&parts, &script);
    session.run(0.045).unwrap();
    act(&mut session, "U2", "accelX", json!(3));
    session.run(0.1).unwrap();
    let lines = log(&session);
    // DATA_READY, activity, watermark and overrun.
    assert_eq!(lines[3..], ["5=0", "5=1", "i2c ok 93"], "{lines:?}");
    clean(&session);
}

const ADXL_SPI: &str = "U2 ADXL345BCCZ: VS=3V3 VDD_I/O=3V3 GND=GND CS=CS SDO/ALT_ADDRESS=MISO SDA=MOSI SCL=SCK";

#[test]
fn adxl345_on_spi() {
    let script = [
        "out 10 1\nout 18 1\nwait 2ms\n".to_string(),
        spi(3, "80 00"),
        spi(3, "31 0b"),
        spi(3, "2d 08"),
        "wait 15ms\n".into(),
        spi(3, "f2 00 00 00 00 00 00"),
    ]
    .concat();
    // No pull-ups: none are needed for SPI.
    let mut session = session(ADXL_SPI, &script);
    session.run(0.1).unwrap();
    let lines = log(&session);
    assert!(lines[0].ends_with(" e5"), "{lines:?}");
    assert!(lines[3].ends_with(" 00 00 00 00 00 01"), "{lines:?}");
    clean(&session);
}

#[test]
fn adxl345_wired_or_driven_wrong_is_found() {
    let mode = format!("out 10 1\nout 18 0\nwait 2ms\n{}", spi(0, "80 00"));
    let mut wrong = session(ADXL_SPI, &mode);
    wrong.run(0.01).unwrap();
    assert_eq!(codes(&wrong), ["spi-mode"]);
    for (from, to, code) in [("CS=3V3", "CS=-", "cs-open"), ("ADDRESS=GND", "ADDRESS=-", "addr-open")] {
        let parts = format!("{PULLUPS}{}", ADXL.replace(from, to));
        let mut session = session(&parts, "wait 2ms\n");
        session.run(0.005).unwrap();
        assert_eq!(codes(&session), [code]);
    }
}

#[test]
fn the_boards_carry_their_own_regulator_and_pull_ups() {
    let parts = "U2 GY-291: VCC=5V GND=GND SCL=SCL SDA=SDA";
    let script = "wait 5ms\n".to_string() + &i2c(0x53, "w 00 r 1");
    let mut session = session(parts, &script);
    session.run(0.01).unwrap();
    assert_eq!(log(&session), ["i2c ok e5"]);
    clean(&session);
}
