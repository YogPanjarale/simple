//! CAN on two wires: scripted nodes and an ESP32-C3, each behind its transceiver.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use silicon::elf;
use std::collections::BTreeMap;

const BUS: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 script: 3V3=3V3 GND=GND IO4=T1 IO5=R1
U2 script: 3V3=3V3 GND=GND IO4=T2 IO5=R2
U3 SN65HVD230: D=T1 R=R1 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
U4 SN65HVD230: D=T2 R=R2 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
R1 120: H L
R2 120: H L";

const SEND: &str = "canon 4 5 500k\nwait 1ms\ncan 123 11 22\nwait 5ms";
const LISTEN: &str = "canon 4 5 500k\nwait 5ms";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn with(text: &str, scripts: [&str; 2], faults: &[Value], seconds: f64) -> Session {
    let mut side = Sidecar {
        faults: faults.to_vec(),
        ..Sidecar::default()
    };
    for (part, script) in ["U1", "U2"].into_iter().zip(scripts) {
        side.parts
            .insert(part.into(), BTreeMap::from([("script".into(), script.into())]));
    }
    let mut session = Session::new(Design::from_text(text).unwrap(), &side, &no_chips).unwrap();
    session.run(seconds).unwrap();
    session
}

fn run(text: &str, scripts: [&str; 2], seconds: f64) -> Session {
    with(text, scripts, &[], seconds)
}

fn log(session: &Session, part: &str) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == part);
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter();
    findings
        .map(|finding| finding.code)
        .filter(|code| *code != "console")
        .collect()
}

#[test]
fn frames_cross_the_bus() {
    let other = "canon 4 5 500k\nwait 1ms\ncan 100 33\nwait 5ms";
    let session = run(BUS, [SEND, other], 0.01);
    // Both start together: the lower identifier wins, the other follows.
    assert_eq!(log(&session, "U1"), ["can lost", "can rx 100 [33]", "can sent"]);
    assert_eq!(log(&session, "U2"), ["can sent", "can rx 123 [11, 22]"]);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn another_rate_is_an_error() {
    let session = run(BUS, [SEND, "canon 4 5 250k\nwait 5ms"], 0.004);
    let sender = log(&session, "U1");
    assert!(
        !sender.is_empty() && sender.iter().all(|line| line.starts_with("can error")),
        "{sender:?}"
    );
}

#[test]
fn nobody_acknowledges_while_the_other_transceiver_sleeps() {
    let asleep = BUS.replace("CANL=L Rs=GND\nR1", "CANL=L Rs=3V3\nR1");
    assert_eq!(log(&run(&asleep, [SEND, LISTEN], 0.004), "U1")[0], "can error Ack tx");
    assert_eq!(log(&run(BUS, [SEND, LISTEN], 0.004), "U1"), ["can sent"]);
}

/// 2 V into the 60 ohm of a proper bus, and nothing without a sender.
#[test]
fn the_lines_have_their_levels() {
    let mut session = run(BUS, ["wait 1ms\nout 4 0\nwait 100us\nout 4 1", "wait 9ms"], 0.0005);
    let between = |session: &Session| {
        let volts = ["H", "L"].map(|net| session.board.net_volts(net).unwrap());
        (volts[0] - volts[1], (volts[0] + volts[1]) / 2.0)
    };
    let (rest, middle) = between(&session);
    assert!(rest.abs() < 1e-3 && (middle - 2.3).abs() < 1e-3, "{rest} {middle}");
    // A scripted chip starts 1 ms after its supply is there.
    session.run(0.00155).unwrap();
    let (dominant, _) = between(&session);
    assert!((dominant - 2.0).abs() < 0.02, "{dominant}");
    session.run(0.0002).unwrap();
    assert!(between(&session).0.abs() < 1e-3);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

/// Terminators: both, one missing, none, one too many. The nodes talk for 20 ms.
#[test]
fn terminators_are_judged() {
    let talk = "canon 4 5 500k\nwait 1ms\nloopstart\ncan 123 11 22\nwait 1ms";
    let one = BUS.replace("\nR2 120: H L", "");
    let none = one.replace("\nR1 120: H L", "");
    let four = format!("{BUS}\nR3 120: H L\nR4 120: H L");
    for (text, wanted) in [(BUS, false), (&one, true), (&none, true), (&four, true)] {
        let session = run(text, [talk, LISTEN], 0.02);
        assert_eq!(
            codes(&session).contains(&"can-termination"),
            wanted,
            "{text}\n{:?}",
            session.board.findings
        );
        println!(
            "{:?}",
            session.board.findings.iter().find(|finding| finding.code != "console")
        );
    }
    // The other terminator may be behind the connector.
    let leaves = format!("{one}\nJ1 Bus Symbol=Connector:Conn_01x02: 1=H 2=L");
    assert!(codes(&run(&leaves, [talk, LISTEN], 0.02)).is_empty());
}

#[test]
fn a_wire_off_its_contact() {
    let fault = json!({ "kind": "open", "part": "U4", "pin": "CANH" });
    let session = with(BUS, [SEND, LISTEN], &[fault], 0.004);
    assert_eq!(log(&session, "U1")[0], "can error Ack tx");
    assert!(log(&session, "U2").iter().all(|line| !line.starts_with("can rx")));
    let bridge = json!({ "kind": "short", "nets": ["H", "L"] });
    let session = with(BUS, [SEND, LISTEN], &[bridge], 0.004);
    assert_eq!(log(&session, "U1")[0], "can error BitDominant tx");
}

/// The far board's ground is lifted by a current over a bad contact. The receiver of an
/// SN65HVD230 hears lines from -2 V to 7 V over its own ground.
#[test]
fn a_ground_offset_can_be_too_much() {
    for (lift, deaf) in [("1V", false), ("5V", true)] {
        let text = format!(
            "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
V2 {lift} Symbol=Simulation_SPICE:VDC: 1=FAR 2=GND
V3 3.3V Symbol=Simulation_SPICE:VDC: 1=FAR3V3 2=FAR
U1 script: 3V3=3V3 GND=GND IO4=T1 IO5=R1
U3 SN65HVD230: D=T1 R=R1 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
U4 SN65HVD230: D=FAR3V3 R=HEARD VCC=FAR3V3 GND=FAR CANH=H CANL=L Rs=FAR
R1 120: H L
R2 120: H L"
        );
        let mut session = run(
            &text,
            ["wait 1ms\nloopstart\nout 4 0\nwait 100us\nout 4 1\nwait 100us", ""],
            0.00205,
        );
        let heard = session.board.net_volts("HEARD").unwrap() - session.board.net_volts("FAR").unwrap();
        assert_eq!(heard > 2.0, deaf, "{lift}: {heard}");
        session.run(0.02).unwrap();
        assert_eq!(
            codes(&session).contains(&"can-common-mode"),
            deaf,
            "{:?}",
            session.board.findings
        );
    }
}

/// A TXD that stays low: a TJA1051 lets go after a while, an SN65HVD230 does not.
#[test]
fn txd_stays_low() {
    let five = BUS
        .replace("SN65HVD230", "TJA1051")
        .replace("VCC=3V3", "VCC=5V VIO=3V3")
        .replace("Rs", "S")
        + "\nV2 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND";
    for (text, held) in [(BUS, true), (&five, false)] {
        let session = run(text, ["wait 1ms\nout 4 0", "wait 1ms"], 0.004);
        assert_eq!(
            codes(&session),
            ["can-dominant-timeout"],
            "{:?}",
            session.board.findings
        );
        let between = session.board.net_volts("H").unwrap() - session.board.net_volts("L").unwrap();
        assert_eq!(between > 1.5, held, "{between}");
    }
}

/// `peripherals/twai/twai_self_test`: the ESP32-C3 sends identifier 0x555 with a count to
/// itself; a second node on the wires reads it.
#[test]
fn an_esp32_speaks_to_a_scripted_node() {
    let text = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 ESP32-C3: 3V3=3V3 GND=GND EN=EN GPIO0=T1 GPIO2=R1 GPIO9=BOOT GPIO8=BOOT2
U2 script: 3V3=3V3 GND=GND IO4=T2 IO5=R2
U3 SN65HVD230: D=T1 R=R1 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
U4 SN65HVD230: D=T2 R=R2 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
R1 120: H L
R2 120: H L
R3 10k: 3V3 EN
R4 10k: 3V3 BOOT
R5 10k: 3V3 BOOT2";
    let mut side = Sidecar::default();
    side.parts.insert(
        "U2".into(),
        BTreeMap::from([("script".into(), "canon 4 5 25k\nwait 5ms".into())]),
    );
    let mut session = Session::new(Design::from_text(text).unwrap(), &side, &board::chips::registry).unwrap();
    let image = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../esp/fixtures/twai-c3.bin")).unwrap();
    session.board.load("U1", &elf::raw(&image, 0)).unwrap();
    for _ in 0..200 {
        session.run(0.01).unwrap();
        if log(&session, "U2").len() >= 5 {
            break;
        }
    }
    println!("{} s", session.board.t as f64 * 1e-12);
    let wanted: Vec<_> = (0..5).map(|count| format!("can rx 555 [{count:02x}]")).collect();
    assert_eq!(log(&session, "U2")[..5], wanted);
}
