//! MCP3008 and MCP3208, read by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

/// CH0 = 2.5 V, CH1 = 0.05 V, CH2 = 1 V from dividers, CH3 at 3V3, VREF from a divider of 2 V.
const PARTS: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
                     V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO10=CS IO18=SCK IO19=MOSI IO20=MISO\n\
                     R3 1k: 5V A\nR4 1k: A GND\nR5 9.9k: 5V B\nR6 100: B GND\n\
                     R7 4k: 5V C\nR8 1k: C GND\nR9 1.3k: 3V3 REF\nR10 2k: REF GND\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(chip: &str, reference: &str, script: &str) -> Session {
    let parts = format!(
        "{PARTS}U2 {chip}: CH0=A CH1=B CH2=C CH3=3V3 CH4=GND CH5=GND CH6=GND CH7=GND DGND=GND \
         CS=CS DIN=MOSI DOUT=MISO CLK=SCK AGND=GND VREF={reference} VDD=3V3"
    );
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&parts).unwrap(), &side, &no_chips).unwrap()
}

fn log(session: &Session) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn spi(mode: u8, bytes: &str) -> String {
    format!("out 10 0\nspi 18 19 20 {mode} 500k {bytes}\nout 10 1\nwait 2us\n")
}

/// The bytes that came back.
fn back(line: &str) -> Vec<u32> {
    let data = line.strip_prefix("spi ok ").expect(line);
    data.split(' ')
        .map(|byte| u32::from_str_radix(byte, 16).unwrap())
        .collect()
}

fn start(mode: u8) -> String {
    format!("out 10 1\nout 18 {}\nwait 1ms\n", u8::from(mode == 3))
}

#[test]
fn mcp3008_single_and_differential() {
    for mode in [0, 3] {
        let script = [
            start(mode),
            // Start bit, then single or differential and the channel; ten bits come back.
            spi(mode, "01 80 00"),
            spi(mode, "01 a0 00"),
            spi(mode, "01 b0 00"),
            spi(mode, "01 c0 00"),
            // CH0 - CH1, and the other way round, which is below zero.
            spi(mode, "01 00 00"),
            spi(mode, "01 10 00"),
        ]
        .concat();
        let mut session = session("MCP3008", "3V3", &script);
        session.run(0.01).unwrap();
        let codes10: Vec<u32> = log(&session)
            .iter()
            .map(|line| {
                let data = back(line);
                // The null bit before the result.
                assert_eq!(data[1] & 4, 0, "{line}");
                (data[1] & 3) << 8 | data[2]
            })
            .collect();
        // 2.5, 1, 3.3 and 0 V of 3.3 V; 2.45 V.
        assert_eq!(codes10, [775, 310, 1023, 0, 760, 0], "mode {mode}");
        // Below zero the other way round: CH0, at 2.5 V, is then far off AGND.
        assert_eq!(codes(&session), ["differential-range"]);
    }
}

#[test]
fn mcp3208_has_twelve_bits_and_takes_the_reference() {
    let script = [
        start(0),
        // 0000 01, single, D2; then D1 D0.
        spi(0, "06 80 00"),
        spi(0, "06 00 00"),
        // Clocked on, the result comes back from its lowest bit.
        spi(0, "06 80 00 00 00"),
    ]
    .concat();
    let mut session = session("MCP3208", "REF", &script);
    session.run(0.01).unwrap();
    let lines = log(&session);
    let code = |line: usize| {
        let data = back(&lines[line]);
        (data[1] & 15) << 8 | data[2]
    };
    // VREF is 2 V: CH2 = 1 V is half, CH0 = 2.5 V is over it.
    assert_eq!((code(0), code(1)), (2048, 4095));
    // 0x800 again, then B1 to B11 from the bottom and zeros: only B11 is set.
    let data = back(&lines[2]);
    assert_eq!(data[3..], [0x00, 0x20], "{data:02x?}");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn a_channel_over_the_supply_and_a_negative_input_off_ground_are_found() {
    let script = [start(0), spi(0, "01 30 00")].concat();
    let parts = "U2 MCP3008: CH0=A CH1=B CH2=C CH3=5V CH4=GND CH5=GND CH6=GND CH7=GND DGND=GND \
                 CS=CS DIN=MOSI DOUT=MISO CLK=SCK AGND=GND VREF=3V3 VDD=3V3";
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script)]));
    let design = Design::from_text(&format!("{PARTS}{parts}")).unwrap();
    let mut session = Session::new(design, &side, &no_chips).unwrap();
    session.run(0.01).unwrap();
    // CH3 - CH2: CH2 is the negative input and at 1 V.
    assert_eq!(codes(&session), ["pin-voltage", "differential-range"]);
}
