//! VL53L0X byte sequences from ST DS11555 and the driver of Pololu.

use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "
V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
C1 10uF: 3V3 GND
U1 script: 3V3=3V3 GND=GND IO8=SDA IO9=SCL IO5=P5 IO6=INT
R1 4.7k: 3V3 SDA
R2 4.7k: 3V3 SCL
R3 10k: 3V3 INT
";
const RANGER: &str = "U2 VL53L0X: AVDD=3V3 GND=GND SCL=SCL SDA=SDA XSHUT=3V3 GPIO1=INT";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn board(design: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(design).unwrap(), &side, &no_chips).unwrap()
}

fn log(session: &Session) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn run(extra: &str, script: &str, seconds: f64) -> (Session, Vec<String>) {
    let mut s = board(&format!("{POWER}{extra}"), script);
    s.run(seconds).unwrap();
    let l = log(&s);
    (s, l)
}

fn bytes(l: &[String], n: usize) -> Vec<u8> {
    l[n].strip_prefix("i2c ok ")
        .unwrap()
        .split(' ')
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

#[test]
fn reset_registers_auto_increment_and_address() {
    let (s, l) = run(
        RANGER,
        "wait 2ms\ni2c 9 8 400k 0x29 w c0 r 3\ni2c 9 8 400k 0x29 w 51 r 2\ni2c 9 8 400k 0x29 w 44 12 34\ni2c 9 8 400k 0x29 w 44 r 2\ni2c 9 8 400k 0x29 w 8a 30\ni2c 9 8 400k 0x29 w c0 r 1\ni2c 9 8 400k 0x30 w c0 r 1",
        0.02,
    );
    // DS11555 tables 5 and 6: reset IDs and ascending, MSB-first registers.
    assert_eq!(bytes(&l, 0), [0xee, 0xaa, 0x10]);
    assert_eq!(bytes(&l, 1), [0x00, 0x99]);
    assert_eq!(bytes(&l, 3), [0x12, 0x34]);
    assert_eq!(l[5], "i2c failed");
    assert_eq!(bytes(&l, 6), [0xee]);
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn boot_and_standby_nack_and_only_traffic_reports() {
    let dev = "U2 VL53L0X: AVDD=3V3 GND=GND SCL=SCL SDA=SDA XSHUT=P5 GPIO1=INT";
    let (s, l) = run(
        dev,
        "out 5 0\nwait 2ms\nout 5 1\nwait 1100us\ni2c 9 8 100k 0x29 w c0 r 1\nwait 200us\ni2c 9 8 100k 0x29 w c0 r 1\ni2c 9 8 100k 0x29 w 8a 30\nout 5 0\nwait 1ms\ni2c 9 8 100k 0x29 w c0 r 1\nout 5 1\nwait 1300us\ni2c 9 8 100k 0x30 w c0 r 1\ni2c 9 8 100k 0x29 w c0 r 1",
        0.02,
    );
    assert_eq!(l[0], "i2c failed", "1.2 ms boot is not finished");
    assert_eq!(bytes(&l, 1), [0xee]);
    assert_eq!(l[3], "i2c failed", "hardware standby");
    assert_eq!(l[4], "i2c failed", "XSHUT reset restores the default address");
    assert_eq!(bytes(&l, 5), [0xee]);
    assert_eq!(
        codes(&s),
        ["sensor-shutdown"],
        "quiet standby and boot NACKs raise no finding: {:?}",
        s.board.findings
    );
}

#[test]
fn single_range_result_and_interrupt_clear() {
    let mut s = board(
        &format!("{POWER}{RANGER}"),
        "wait 2ms\ni2c 9 8 400k 0x29 w 0a 04\ni2c 9 8 400k 0x29 w 84 00\ni2c 9 8 400k 0x29 w 0b 01\ni2c 9 8 400k 0x29 w 00 01\ni2c 9 8 400k 0x29 w 00 r 1\nwait 31ms\ni2c 9 8 400k 0x29 w 13 r 1\nwait 3ms\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 14 r 12\nin 6\nread 6\ni2c 9 8 400k 0x29 w 0b 01\ni2c 9 8 400k 0x29 w 13 r 1\nwait 1us\nread 6",
    );
    s.board.command("U2", "distance", json!(89)).unwrap();
    s.run(0.05).unwrap();
    let l = log(&s);
    assert_eq!(bytes(&l, 4), [0], "the start bit clears when accepted");
    assert_eq!(bytes(&l, 5), [0], "33 ms default timing budget");
    assert_eq!(bytes(&l, 6), [4]);
    let result = bytes(&l, 7);
    // ST's API takes bits 6 to 3 of this register: (status & 0x78) >> 3, where
    // 11 is a valid range (vl53l0x_api_core.c, get_pal_range_status).
    assert_eq!((result[0] & 0x78) >> 3, 11);
    assert_eq!(&result[10..12], [0, 0x59]);
    assert_eq!(l[8], "6=0", "GPIO1 is open-drain and active low");
    assert_eq!(bytes(&l, 10), [0]);
    assert_eq!(l[11], "6=1");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn pololu_spad_and_reference_calibration_handshakes() {
    let (s, l) = run(
        RANGER,
        "wait 2ms\ni2c 9 8 400k 0x29 w 80 01\ni2c 9 8 400k 0x29 w ff 01\ni2c 9 8 400k 0x29 w 00 00\ni2c 9 8 400k 0x29 w ff 06\ni2c 9 8 400k 0x29 w 83 04\ni2c 9 8 400k 0x29 w ff 07\ni2c 9 8 400k 0x29 w 81 01\ni2c 9 8 400k 0x29 w 80 01\ni2c 9 8 400k 0x29 w 94 6b\ni2c 9 8 400k 0x29 w 83 00\ni2c 9 8 400k 0x29 w 83 r 1\ni2c 9 8 400k 0x29 w 83 01\ni2c 9 8 400k 0x29 w 92 r 1\ni2c 9 8 400k 0x29 w ff 00\ni2c 9 8 400k 0x29 w 01 01\ni2c 9 8 400k 0x29 w 00 41\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 0b 01\ni2c 9 8 400k 0x29 w 00 00\ni2c 9 8 400k 0x29 w 01 02\ni2c 9 8 400k 0x29 w 00 01\ni2c 9 8 400k 0x29 w 13 r 1",
        0.02,
    );
    assert_eq!(bytes(&l, 10), [1], "SPAD information is ready");
    assert_eq!(bytes(&l, 12), [0xac], "44 aperture SPADs");
    assert_eq!(bytes(&l, 16), [4], "VHV calibration is ready");
    assert_eq!(bytes(&l, 21), [4], "phase calibration is ready");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn no_target_has_raw_status_four_and_keeps_distance() {
    let mut s = board(
        &format!("{POWER}{RANGER}"),
        "wait 2ms\ni2c 9 8 400k 0x29 w 00 01\nwait 34ms\ni2c 9 8 400k 0x29 w 14 r 12",
    );
    s.board.command("U2", "distance", json!(33)).unwrap();
    s.board.command("U2", "target", json!(false)).unwrap();
    s.run(0.04).unwrap();
    let l = log(&s);
    let result = bytes(&l, 1);
    assert_eq!((result[0] & 0x78) >> 3, 4, "bits 6 to 3, as ST's API reads them");
    assert_eq!(&result[10..12], [0, 0x21]);
}

#[test]
fn back_to_back_finishes_the_last_range_when_stopped() {
    let (s, l) = run(
        RANGER,
        "wait 2ms\ni2c 9 8 400k 0x29 w 00 02\nwait 34ms\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 0b 01\nwait 34ms\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 0b 01\ni2c 9 8 400k 0x29 w 00 01\nwait 34ms\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 0b 01\nwait 40ms\ni2c 9 8 400k 0x29 w 13 r 1",
        0.16,
    );
    assert_eq!(bytes(&l, 1), [4]);
    assert_eq!(bytes(&l, 3), [4]);
    assert_eq!(bytes(&l, 6), [4], "the measurement running at stop completes");
    assert_eq!(bytes(&l, 8), [0], "no measurement follows the completed one");
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn timed_range_waits_between_measurements_and_stops_in_the_wait() {
    let (s, l) = run(
        RANGER,
        "wait 2ms\ni2c 9 8 400k 0x29 w 04 00 00 00 32\ni2c 9 8 400k 0x29 w 00 04\nwait 34ms\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 0b 01\nwait 60ms\ni2c 9 8 400k 0x29 w 13 r 1\nwait 30ms\ni2c 9 8 400k 0x29 w 13 r 1\ni2c 9 8 400k 0x29 w 00 01\ni2c 9 8 400k 0x29 w 0b 01\nwait 90ms\ni2c 9 8 400k 0x29 w 13 r 1",
        0.25,
    );
    assert_eq!(bytes(&l, 2), [4]);
    assert_eq!(bytes(&l, 4), [0], "50 ms wait plus 33 ms range is not over");
    assert_eq!(bytes(&l, 5), [4]);
    assert_eq!(
        bytes(&l, 8),
        [0],
        "stop during the inter-measurement period is immediate"
    );
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn power_up_boots_in_1_2_ms_and_the_supply_ends_at_3_5_volts() {
    // DS11555 2.9: tBOOT is 1.2 ms at most. Table 1: 2.6 to 3.5 V. The scripted
    // host starts 1 ms after power.
    let (_, l) = run(
        RANGER,
        "i2c 9 8 400k 0x29 w c0 r 1\nwait 300us\ni2c 9 8 400k 0x29 w c0 r 1",
        0.01,
    );
    assert_eq!((l[0].as_str(), l[1].as_str()), ("i2c failed", "i2c ok ee"));

    let d = format!(
        "{POWER}V2 3.55V Symbol=Simulation_SPICE:VDC: 1=VTOF 2=GND\n{}",
        RANGER.replace("AVDD=3V3", "AVDD=VTOF")
    );
    let mut s = board(&d, "wait 1ms");
    s.run(0.1).unwrap();
    assert!(codes(&s).contains(&"supply-high"), "{:?}", s.board.findings);
}

/// All of them have the address 0x29 after a reset. XSHUT on pins of the program is the way to
/// give each its own; without it they are in conflict.
#[test]
fn two_on_one_bus_are_woken_one_after_the_other() {
    let modules = "U2 GY-VL53L0X: VIN=3V3 GND=GND SCL=SCL SDA=SDA XSHUT=P5\n\
                   U3 GY-VL53L0X: VIN=3V3 GND=GND SCL=SCL SDA=SDA XSHUT=INT\n";
    let script = "out 5 0\nout 6 0\nwait 2ms\nout 5 1\nwait 1300us\ni2c 9 8 400k 0x29 w 8a 30\n\
                  out 6 1\nwait 1300us\ni2c 9 8 400k 0x29 w 8a r 1\ni2c 9 8 400k 0x30 w 8a r 1";
    let (session, lines) = run(modules, script, 0.01);
    assert_eq!(lines, ["i2c ok", "i2c ok 29", "i2c ok 30"]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);

    let both = modules.replace("XSHUT=P5", "XSHUT=A").replace("XSHUT=INT", "XSHUT=B");
    let (session, _) = run(&both, "wait 1ms", 0.002);
    assert_eq!(codes(&session), ["i2c-address-conflict"]);
}
