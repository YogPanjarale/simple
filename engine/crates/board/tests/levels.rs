//! Parts that join 3.3 V and 5 V sides, worked by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     V3 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO2=P2 IO3=P3 IO4=P4 IO5=P5 IO6=P6\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn log(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines
        .map(|line| line.text.trim_end().split_once('=').unwrap().1)
        .collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

fn press(session: &mut Session, down: bool) {
    let command = serde_json::json!({ "do": if down { "close" } else { "open" }, "part": "SW1" });
    session.command(&command).unwrap();
}

fn volts(session: &Session, net: &str) -> f64 {
    let node = session.board.design.find(net).unwrap();
    session.board.volts(node)
}

/// One channel carries a low from the 3.3 V side up, another a low from the 5 V side down.
#[test]
fn the_bss138_module_passes_levels_both_ways() {
    let module = "U2 Level-Shifter-BSS138: HV=5V LV=3V3 GND=GND LV1=P2 HV1=H1 LV2=P5 HV2=H2\n\
                  SW1 Symbol=Switch:SW_Push: 1=H2 2=GND";
    let mut session = session(module, "out 2 0\nwait 100ms\nout 2 1\nwait 1s\n");
    session.run(0.02).unwrap();
    assert!(volts(&session, "H1") < 0.2, "{}", volts(&session, "H1"));
    press(&mut session, true);
    session.run(0.02).unwrap();
    assert!(volts(&session, "P5") < 0.2, "{}", volts(&session, "P5"));
    press(&mut session, false);
    session.run(0.3).unwrap();
    assert!(volts(&session, "H1") > 4.9 && volts(&session, "P2") > 3.2);
    assert!(volts(&session, "H2") > 4.9 && volts(&session, "P5") > 3.2);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// The HC type on 5 V wants 3.5 V for a high; the HCT type is content with 2 V.
#[test]
fn a_74hc125_reports_the_weak_3v3_level_and_a_74hct125_does_not() {
    let chip = |name: &str| format!("U2 {name}: VCC=5V GND=GND ~{{1OE}}=GND 1A=P2 1Y=OUT");
    let script = "out 2 1\nwait 300ms\n";
    let mut hct = session(&chip("74HCT125"), script);
    hct.run(0.2).unwrap();
    assert!(volts(&hct, "OUT") > 4.9);
    assert!(!codes(&hct).contains(&"weak-level"), "{:?}", hct.board.findings);
    let mut hc = session(&chip("74HC125"), script);
    hc.run(0.2).unwrap();
    assert!(codes(&hc).contains(&"weak-level"), "{:?}", hc.board.findings);
}

#[test]
fn an_enable_lets_go_and_an_open_one_is_found() {
    let parts = "U2 74AHCT125: VCC=5V GND=GND ~{1OE}=P3 1A=P2 1Y=OUT ~{2OE}=- 2A=P2 2Y=OTHER\n\
                 R1 10k: OUT GND";
    let mut session = session(parts, "out 2 1\nout 3 0\nwait 30ms\nout 3 1\nwait 1s\n");
    session.run(0.02).unwrap();
    assert!(volts(&session, "OUT") > 4.9, "{}", volts(&session, "OUT"));
    session.run(0.03).unwrap();
    assert!(volts(&session, "OUT") < 0.1);
    assert!(codes(&session).contains(&"input-open"));
}

#[test]
fn two_outputs_on_one_wire_are_found() {
    let parts = "U2 74HC125: VCC=3V3 GND=GND ~{1OE}=GND 1A=3V3 1Y=OUT ~{2OE}=GND 2A=GND 2Y=OUT";
    let mut session = session(parts, "wait 1s\n");
    session.run(0.1).unwrap();
    assert!(
        codes(&session).contains(&"over-current"),
        "{:?}",
        session.board.findings
    );
}

/// Numbered pins of the 20 pin package: DIR 1, A1 2, B1 18, OE 19.
#[test]
fn the_245_turns_round_and_lets_go() {
    let parts = "U2 74HCT245: P3 P2 - - - - - - - GND - - - - - - - OUT P4 5V\n\
                 R1 10k: OUT GND";
    // A to B first, then OE high.
    let mut forward = session(parts, "out 4 0\nout 3 1\nout 2 1\nwait 30ms\nout 4 1\nwait 1s\n");
    forward.run(0.02).unwrap();
    assert!(volts(&forward, "OUT") > 4.9, "{}", volts(&forward, "OUT"));
    assert!(codes(&forward).is_empty(), "{:?}", forward.board.findings);
    forward.run(0.03).unwrap();
    assert!(volts(&forward, "OUT") < 0.1);
    // B to A on a 3.3 V supply, the other way round: a switch holds B low or a resistor high.
    let back = "U2 74LVC245: DIR=GND OE=GND A1=P5 B1=IN VCC=3V3 GND=GND\n\
                R2 1k: IN 5V";
    let mut back = session(back, "wait 1ms\nread 5\nwait 1s\n");
    back.run(0.2).unwrap();
    assert_eq!(log(&back), "1");
    assert!(!codes(&back).contains(&"over-voltage"), "{:?}", back.board.findings);
}

#[test]
fn five_volts_into_an_hc_part_on_3v3_is_found() {
    let parts = "U2 74HC245: DIR=3V3 OE=GND A1=5V B1=OUT VCC=3V3 GND=GND";
    let mut session = session(parts, "wait 1s\n");
    session.run(0.05).unwrap();
    assert!(
        codes(&session).contains(&"over-voltage"),
        "{:?}",
        session.board.findings
    );
}

/// A PCF8574 on 5 V behind the module, written and read by the 3.3 V controller.
#[test]
fn i2c_through_the_bss138_module() {
    let parts = "U3 script: VDD=3V3 GND=GND\n\
                 U2 Level-Shifter-BSS138: HV=5V LV=3V3 GND=GND LV1=SDA HV1=SDA5 LV2=SCL HV2=SCL5\n\
                 U4 PCF8574: VDD=5V GND=GND SCL=SCL5 SDA=SDA5 A0=GND A1=GND A2=GND P0=OUT P1=GND";
    let parts = parts.replace("U3 script: VDD=3V3 GND=GND\n", "");
    let power = POWER.replace("IO6=P6", "IO8=SDA IO9=SCL");
    for speed in ["100k", "400k"] {
        let script = format!("i2c 9 8 {speed} 0x20 w ff\ni2c 9 8 {speed} 0x20 r 1\nwait 1s\n");
        let mut side = Sidecar::default();
        side.parts
            .insert("U1".into(), BTreeMap::from([("script".into(), script.clone())]));
        let design = Design::from_text(&format!("{power}{parts}")).unwrap();
        let mut session = Session::new(design, &side, &no_chips).unwrap();
        session.run(0.01).unwrap();
        let lines: Vec<&str> = session.board.console.iter().map(|line| line.text.trim_end()).collect();
        assert_eq!(lines, ["i2c ok", "i2c ok fd"], "{speed}: {:?}", session.board.findings);
        assert!(codes(&session).is_empty(), "{speed}: {:?}", session.board.findings);
    }
}

#[test]
fn the_translators_pass_both_ways_and_let_go_with_oe_low() {
    for name in ["TXS0108E", "TXB0104"] {
        let parts = format!(
            "U2 {name}: VCCA=3V3 VCCB=5V GND=GND OE=P4 A1=P2 B1=H1 A2=P5 B2=H2\n\
             SW1 Symbol=Switch:SW_Push: 1=H2 2=SERIES\nR1 100: SERIES GND\nR2 100k: H1 GND"
        );
        // Channel 1 goes up, channel 2 comes down, then OE is taken away.
        let script = "out 4 1\nout 2 1\nwait 30ms\nout 2 0\nwait 30ms\nout 2 1\nwait 60ms\nout 4 0\nwait 1s\n";
        let mut session = session(&parts, script);
        session.run(0.02).unwrap();
        assert!(volts(&session, "H1") > 4.0, "{name} {}", volts(&session, "H1"));
        session.run(0.03).unwrap();
        assert!(volts(&session, "H1") < 0.4, "{name} {}", volts(&session, "H1"));
        press(&mut session, true);
        session.run(0.005).unwrap();
        assert!(volts(&session, "P5") < 0.4, "{name} {}", volts(&session, "P5"));
        press(&mut session, false);
        session.run(0.1).unwrap();
        assert!(volts(&session, "H1") < 0.1, "{name} {}", volts(&session, "H1"));
        assert!(codes(&session).is_empty(), "{name}: {:?}", session.board.findings);
    }
}

#[test]
fn an_open_oe_of_a_translator_is_found_and_keeps_it_off() {
    let parts = "U2 TXB0104: VCCA=3V3 VCCB=5V GND=GND OE=- A1=3V3 B1=OUT\nR1 100k: OUT GND";
    let mut session = session(parts, "wait 1s\n");
    session.run(0.02).unwrap();
    assert!(volts(&session, "OUT") < 0.1);
    assert_eq!(codes(&session), ["input-open"]);
}
