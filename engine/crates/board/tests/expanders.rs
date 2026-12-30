//! PCF8574 and MCP23017, read and written by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO2=IN IO3=OUT IO4=RST IO5=INT IO8=SDA IO9=SCL\n\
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

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

fn i2c(address: u8, rest: &str) -> String {
    format!("i2c 9 8 400k 0x{address:02x} {rest}\n")
}

/// P0 drives a LED from the supply, P1 reads a line of the controller, INT has a pull-up.
const PCF: &str = "U2 PCF8574: VDD=3V3 GND=GND SCL=SCL SDA=SDA A0=3V3 A1=GND A2=GND INT=INT \
                   P0=LED P1=IN P2=FREE P3=OUT\nR3 1k: 3V3 K\nD1 RED Symbol=Device:LED: K=LED A=K\nR4 10k: 3V3 INT";

#[test]
fn pcf8574_drives_low_hard_and_high_weakly_and_tells_of_changes() {
    let script = [
        "out 2 1\nwait 1ms\n".to_string(),
        // At power-on every pin is high, but only weakly.
        i2c(0x21, "r 1"),
        "read 5\n".into(),
        i2c(0x20, "r 1"),
        i2c(0x21, "w fe"),
        "wait 1ms\nread 5\n".into(),
        // A change from outside pulls INT low; going back releases it.
        "out 2 0\nwait 10us\nread 5\nout 2 1\nwait 10us\nread 5\nout 2 0\nwait 10us\nread 5\n".into(),
        // Reading ends it.
        i2c(0x21, "r 1"),
        "read 5\n".into(),
    ]
    .concat();
    let mut session = session(PCF, &script);
    session.run(0.0005).unwrap();
    assert!(volts(&session, "FREE") > 3.29);
    session.run(0.02).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok ff",
            "5=1",
            "i2c failed",
            "i2c ok",
            "5=1",
            "5=0",
            "5=1",
            "5=0",
            "i2c ok fc",
            "5=1"
        ]
    );
    assert!(volts(&session, "LED") < 0.3, "{}", volts(&session, "LED"));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn pcf8574a_has_other_addresses_and_two_with_the_same_one_conflict() {
    let chip = |id: &str, value: &str| format!("{id} {value}: VDD=3V3 GND=GND SCL=SCL SDA=SDA A0=3V3 A1=3V3 A2=GND\n");
    let script = [i2c(0x3b, "w 00 ff"), i2c(0x23, "r 1")].concat();
    let mut two = session(&(chip("U2", "PCF8574A") + &chip("U3", "PCF8574")), &script);
    two.run(0.01).unwrap();
    assert_eq!(log(&two), ["i2c ok", "i2c ok ff"]);
    assert!(codes(&two).is_empty(), "{:?}", two.board.findings);
    let same = session(&(chip("U2", "PCF8574") + &chip("U3", "PCF8574")), "wait 1ms");
    assert_eq!(codes(&same), ["i2c-address-conflict"]);
}

#[test]
fn a_pcf8574_pin_that_sinks_too_much_is_found() {
    let parts = "U2 PCF8574: VDD=5V GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND P0=LOAD\nR3 47: 5V LOAD";
    let mut session = session(parts, &i2c(0x20, "w fe"));
    session.run(0.05).unwrap();
    assert!(codes(&session).contains(&"over-current"), "{:?}", codes(&session));
}

const MCP: &str = "U2 MCP23017: VDD=3V3 VSS=GND SCK=SCL SDA=SDA A0=GND A1=3V3 A2=GND RESET=RST \
                   GPA0=OUT GPA1=IN GPA2=FREE GPB0=B0 INTA=INT INTB=INTB";

#[test]
fn mcp23017_drives_reads_pulls_up_and_interrupts() {
    let script = [
        "out 4 1\nout 2 1\nin 3\nwait 1ms\n".to_string(),
        i2c(0x22, "w 00 r 2"),
        // GPA0 output, high; GPA2 pulled up.
        i2c(0x22, "w 00 fe"),
        i2c(0x22, "w 14 01"),
        i2c(0x22, "w 0c 04"),
        "wait 10us\nread 3\n".into(),
        i2c(0x22, "w 12 r 2"),
        // Interrupt on change of GPA1; INTA is active low.
        i2c(0x22, "w 04 02"),
        "wait 10us\nread 5\nout 2 0\nwait 10us\nread 5\nout 2 1\nwait 10us\nread 5\n".into(),
        // INTF and INTCAP, which keeps the value of the first change.
        i2c(0x22, "w 0e r 1"),
        i2c(0x22, "w 10 r 1"),
        "wait 10us\nread 5\n".into(),
        // Compare with DEFVAL: it stays while the pin differs, and MIRROR with INTPOL.
        i2c(0x22, "w 06 02"),
        i2c(0x22, "w 08 02"),
        i2c(0x22, "w 0a 42"),
        "out 2 0\nwait 10us\nread 5\n".into(),
        i2c(0x22, "w 10 r 1"),
        "wait 10us\nread 5\nout 2 1\nwait 10us\nread 5\n".into(),
        i2c(0x22, "w 10 r 1"),
        "wait 10us\nread 5\n".into(),
    ]
    .concat();
    let mut session = session(MCP, &script);
    session.run(0.05).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok ff ff",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "3=1",
            // GPA0 driven, GPA1 from outside, GPA2 pulled up.
            "i2c ok 07 00",
            "i2c ok",
            "5=1",
            "5=0",
            "5=0",
            "i2c ok 02",
            "i2c ok 05",
            "5=1",
            "i2c ok",
            "i2c ok",
            "i2c ok",
            "5=1",
            "i2c ok 05",
            "5=1",
            "5=1",
            "i2c ok 05",
            "5=0",
        ]
    );
    assert!(volts(&session, "INTB") < 0.1);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn mcp23017_bank_modes_byte_mode_and_reset() {
    let script = [
        "out 4 1\nwait 1ms\n".to_string(),
        // Byte mode with BANK = 0: the pointer goes to and fro between OLATA and OLATB.
        i2c(0x22, "w 0a 20"),
        i2c(0x22, "w 14 11 22 33 44"),
        i2c(0x22, "w 14 r 3"),
        // BANK = 1: IOCON is at 05 and 15, OLATB at 1a, and the pointer stays.
        i2c(0x22, "w 0a a0"),
        i2c(0x22, "w 1a 5a a5"),
        i2c(0x22, "w 1a r 2"),
        i2c(0x22, "w 15 r 1"),
        // Sequential again: port B from IODIR on.
        i2c(0x22, "w 05 80"),
        i2c(0x22, "w 10 0f 01"),
        i2c(0x22, "w 10 r 2"),
        "out 4 0\nwait 10us\n".into(),
        i2c(0x22, "w 00 r 1"),
        "out 4 1\nwait 10us\n".into(),
        // All as at power-on: BANK = 0 and all inputs.
        i2c(0x22, "w 00 r 2"),
        i2c(0x22, "w 14 r 2"),
    ]
    .concat();
    let mut session = session(MCP, &script);
    session.run(0.05).unwrap();
    assert_eq!(
        log(&session),
        [
            "i2c ok",
            "i2c ok",
            "i2c ok 33 44 33",
            "i2c ok",
            "i2c ok",
            "i2c ok a5 a5",
            "i2c ok a0",
            "i2c ok",
            "i2c ok",
            "i2c ok 0f 01",
            "i2c failed",
            "i2c ok ff ff",
            "i2c ok 00 00",
        ]
    );
}

#[test]
fn an_open_reset_of_an_mcp23017_is_found_and_holds_it() {
    let parts = "U2 MCP23017: VDD=3V3 VSS=GND SCK=SCL SDA=SDA A0=GND A1=GND A2=GND RESET=-";
    let mut session = session(parts, &i2c(0x20, "w 00 r 1"));
    session.run(0.01).unwrap();
    assert_eq!(log(&session), ["i2c failed"]);
    assert_eq!(codes(&session), ["reset-open"]);
}
