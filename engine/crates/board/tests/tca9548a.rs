//! Byte sequences and expected answers from TI SCPS207H, independently of the
//! model. The targets are ordinary 24LC256 EEPROMs behind the switch.

use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "
V1 3V3 Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
C1 10uF: 3V3 GND
U1 script: 3V3=3V3 GND=GND IO8=SDA IO9=SCL IO3=RST
R1 4.7k: 3V3 SDA
R2 4.7k: 3V3 SCL
R7 4.7k: 3V3 RST
";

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

/// An I2C write, one edge at a time, that a repeated start may follow.
fn bang_i2c(address: u8, write: &[u8], read: usize, stop: bool) -> String {
    let mut text = String::from("od 8 1\nod 9 1\nwait 5us\nod 8 0\nwait 5us\nod 9 0\n");
    let mut bit = |high: bool| {
        text += &format!(
            "od 8 {}\nwait 2us\nod 9 1\nwait 3us\nread 8\nod 9 0\nwait 1us\n",
            high as u8
        );
    };
    for byte in [address << 1 | (read > 0) as u8].iter().chain(write) {
        (0..8).rev().for_each(|k| bit(byte >> k & 1 != 0));
        bit(true);
    }
    for k in 0..read {
        (0..8).for_each(|_| bit(true));
        bit(k + 1 == read);
    }
    if stop {
        text += "od 8 0\nwait 2us\nod 9 1\nwait 5us\nod 8 1\nwait 5us\n";
    }
    text
}

fn mux(a0: &str, a1: &str, a2: &str) -> String {
    format!(
        "U2 TCA9548APW: VCC=3V3 GND=GND A0={a0} A1={a1} A2={a2} RESET=RST SDA=SDA SCL=SCL SD0=D0 SC0=C0 SD1=D1 SC1=C1 SD2=- SC2=- SD3=- SC3=- SD4=- SC4=- SD5=- SC5=- SD6=- SC6=- SD7=- SC7=-\nR3 4.7k: 3V3 D0\nR4 4.7k: 3V3 C0\nR5 4.7k: 3V3 D1\nR6 4.7k: 3V3 C1\n"
    )
}

fn memory(id: &str, c: &str, d: &str) -> String {
    format!("{id} 24LC256: VCC=3V3 GND=GND SCL={c} SDA={d} A0=GND A1=GND A2=GND\n")
}

fn run(extra: &str, script: &str) -> Session {
    let mut s = board(&format!("{POWER}{}{extra}", mux("GND", "GND", "GND")), script);
    s.run(0.05).unwrap();
    s
}

#[test]
fn control_register_selects_targets_and_keeps_the_last_byte() {
    let devices = [memory("U3", "C0", "D0"), memory("U4", "C1", "D1")].concat();
    let s = run(
        &devices,
        concat!(
            "i2c 9 8 400k 0x50 w 00 00 a5\n",
            "i2c 9 8 400k 0x70 r 1\n",
            "i2c 9 8 400k 0x70 w 01 02\n",
            "i2c 9 8 400k 0x50 w 00 00 5a\n",
            "i2c 9 8 400k 0x70 w 01\n",
            "i2c 9 8 400k 0x50 w 00 00 a5\n",
            "wait 6ms\n",
            "i2c 9 8 400k 0x50 w 00 00 r 1\n",
            "i2c 9 8 400k 0x70 r 1\n",
            "i2c 9 8 400k 0x70 w 02\n",
            "i2c 9 8 400k 0x50 w 00 00 r 1\n",
            "i2c 9 8 400k 0x70 w 00\n",
            "i2c 9 8 400k 0x50 w 00 00 r 1\n",
        ),
    );
    // SCPS207H page 17: 01 02 leaves channel 1 selected; page 15: 0x70 is
    // the address with all three straps low. Unselected EEPROMs cannot answer.
    // The 24LC256 datasheet allows 5 ms for a write cycle, so wait before reading.
    assert_eq!(
        log(&s),
        [
            "i2c failed",
            "i2c ok 00",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "i2c ok a5",
            "i2c ok 01",
            "i2c ok",
            "i2c ok 5a",
            "i2c ok",
            "i2c failed",
        ]
    );
    assert_eq!(s.states()["U2"]["channels"], json!(0));
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn all_eight_hardware_addresses_match_table_7_1() {
    for n in 0..8u8 {
        let level = |bit: u8| if n & bit != 0 { "3V3" } else { "GND" };
        let other = 0x70 + (n + 1) % 8;
        let script = format!("i2c 9 8 400k 0x{:x} r 1\ni2c 9 8 400k 0x{other:x} r 1\n", 0x70 + n);
        let mut s = board(&format!("{POWER}{}", mux(level(1), level(2), level(4))), &script);
        s.run(0.01).unwrap();
        // Page 15, table 7-1: A2 A1 A0 are the low three address bits.
        assert_eq!(log(&s), ["i2c ok 00", "i2c failed"], "straps A2A1A0={n:03b}");
        assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
    }
}

#[test]
fn reset_deselects_channels_and_clears_the_register() {
    let s = run(
        &memory("U3", "C0", "D0"),
        concat!(
            "out 3 1\n",
            "i2c 9 8 400k 0x70 w 05\n",
            "out 3 0\nwait 20ns\nout 3 1\n",
            "i2c 9 8 400k 0x70 r 1\n",
            "i2c 9 8 400k 0x50 w 00 00 r 1\n",
        ),
    );
    // Pages 8 and 14: a low pulse of at least 6 ns clears the register.
    assert_eq!(log(&s), ["i2c ok", "i2c ok 00", "i2c failed"]);
    assert_eq!(s.states()["U2"]["channels"], json!(0));
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn repeated_start_does_not_connect_the_new_channel() {
    let script = format!("{}{}", bang_i2c(0x70, &[1], 0, false), bang_i2c(0x50, &[], 1, true));
    let s = run(&memory("U3", "C0", "D0"), &script);
    let bits: Vec<u8> = log(&s).iter().map(|l| l.chars().last().unwrap() as u8 - b'0').collect();
    let frames: Vec<(u8, bool)> = bits
        .as_chunks::<9>()
        .0
        .iter()
        .map(|f| (f[..8].iter().fold(0, |a, b| a << 1 | b), f[8] == 0))
        .collect();
    // Page 17 requires STOP before the channel changes. Address 0xe0 and byte
    // 01 get ACK; repeated-start address 0xa1 gets NAK, then the wire reads ff.
    assert_eq!(frames, [(0xe0, true), (0x01, true), (0xa1, false), (0xff, false)]);
    assert_eq!(s.states()["U2"]["register"], json!(1));
    assert_eq!(s.states()["U2"]["channels"], json!(0));
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

#[test]
fn two_equal_addresses_conflict_only_when_both_channels_are_selected() {
    let devices = [memory("U3", "C0", "D0"), memory("U4", "C1", "D1")].concat();
    let bad = run(&devices, "i2c 9 8 400k 0x70 w 03\ni2c 9 8 400k 0x50 w 00 00 r 1\n");
    assert_eq!(log(&bad), ["i2c ok", "i2c ok ff"]);
    assert_eq!(codes(&bad), ["i2c-address-conflict"]);
    let finding = &bad.board.findings[0];
    assert!(finding.message.contains("U3 and U4"), "{}", finding.message);
    assert!(finding.message.contains("0x50"), "{}", finding.message);

    let good = run(
        &devices,
        "i2c 9 8 400k 0x70 w 01\ni2c 9 8 400k 0x50 w 00 00 r 1\ni2c 9 8 400k 0x70 w 02\ni2c 9 8 400k 0x50 w 00 00 r 1\n",
    );
    assert_eq!(log(&good), ["i2c ok", "i2c ok ff", "i2c ok", "i2c ok ff"]);
    assert!(codes(&good).is_empty(), "{:?}", good.board.findings);
}

/// SCPS207H section 8.2.1 (page 21): the pass gates limit what gets from one
/// bus to the other, 2.7 V at most with VCC up to 4 V. So a channel pulled to
/// 5 V does not lift the 3.3 V bus, and its target still talks.
#[test]
fn pass_gate_keeps_a_five_volt_channel_off_the_main_bus() {
    let extra = "V5 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nU3 24LC256: VCC=5V GND=GND SCL=C0 SDA=D0 A0=GND A1=GND A2=GND\n";
    let d = format!("{POWER}{}{extra}", mux("GND", "GND", "GND"))
        .replace("3V3 D0", "5V D0")
        .replace("3V3 C0", "5V C0");
    let mut s = board(
        &d,
        "i2c 9 8 400k 0x70 w 01\ni2c 9 8 400k 0x50 w 00 00 a5\nwait 6ms\ni2c 9 8 400k 0x50 w 00 00 r 1\n",
    );
    s.run(0.03).unwrap();
    assert_eq!(log(&s), ["i2c ok", "i2c ok", "i2c ok a5"]);
    for (net, want) in [("SDA", 3.3), ("SCL", 3.3), ("D0", 5.0), ("C0", 5.0)] {
        let v = s.board.net_volts(net).unwrap();
        assert!((v - want).abs() < 0.02, "{net}: {v} V instead of {want} V");
    }
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}

/// Without a pull-up of its own a channel gets no higher than Vpass. Figure
/// 8-2 (page 22) is a straight line; through 2.7 V at 4 V (section 8.2.1) and
/// 4.0 V at 5.5 V it gives 2.09 V at 3.3 V. Section 5.5 (page 7): RON is
/// typically 12 ohm at 3.3 V and 0.4 V.
#[test]
fn pass_gate_voltage_and_resistance_at_3v3() {
    let d = format!("{POWER}{}R8 1M: D1 GND\n", mux("GND", "GND", "GND"))
        .replace("R5 4.7k: 3V3 D1", "R5 100k: C1 D1")
        .replace("R6 4.7k: 3V3 C1\n", "")
        .replace("R3 4.7k: 3V3 D0", "R3 330: 3V3 D0");
    let mut s = board(&d, "i2c 9 8 100k 0x70 w 02\nwait 2ms\ni2c 9 8 100k 0x70 w 01\nod 8 0\n");
    s.run(0.0015).unwrap();
    let v = s.board.net_volts("D1").unwrap();
    assert!((v - 2.09).abs() < 0.1, "{v} V behind the pass gate");
    s.run(0.01).unwrap();
    let (a, b) = (s.board.net_volts("SDA").unwrap(), s.board.net_volts("D0").unwrap());
    let ohm = (b - a) / ((3.3 - b) / 330.0);
    assert!((10.8..12.8).contains(&ohm), "{ohm} ohm from {a} V to {b} V");
}

/// Below Vpass both pull-ups charge both buses: 2.35 kohm and not 4.7 kohm
/// count for the rise time (UM10204 table 11: 300 ns at 400 kHz).
#[test]
fn rise_time_counts_the_pull_ups_of_both_sides() {
    let extra = "C2 40pF: SDA GND\nC3 40pF: SCL GND\nC4 40pF: D0 GND\nC5 40pF: C0 GND\n";
    let s = run(
        &format!("{}{extra}", memory("U3", "C0", "D0")),
        "i2c 9 8 100k 0x70 w 01\ni2c 9 8 400k 0x50 w 00 00 r 1\n",
    );
    assert_eq!(log(&s), ["i2c ok", "i2c ok ff"]);
    assert!(codes(&s).is_empty(), "{:?}", s.board.findings);
}
