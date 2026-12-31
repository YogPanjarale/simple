//! Deliberate defects, scripts and campaigns on a board with a scripted chip.

use board::faults::propose;
use board::script::{Play, campaign, run};
use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const PARTS: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND
C1 10uF: 5V GND
U1 AP2112K-3.3: VIN=5V GND=GND EN=5V NC=- VOUT=3V3
C2 10uF: 3V3 GND
U2 script: 3V3=3V3 GND=GND IO3=BTN IO5=LED IO8=SCL IO9=SDA
R1 4.7k: 3V3 SCL
R2 4.7k: 3V3 SDA
U3 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND
R3 330: LED A
D1 RED Symbol=Device:LED: K=GND A=A
R4 10k: 3V3 BTN
SW1 SW_Push Symbol=Switch:SW_Push: 1=BTN 2=GND";

/// Follows the button with the LED, and writes and reads the memory when it is pressed.
/// The memory needs 5 ms to write (24LC256 datasheet, T_WC).
const SCRIPT: &str = "say up\nwait 10us\nout 5 0\nloopstart\nuntil 3 0\nout 5 1\n\
i2c 8 9 400k 0x50 w 00 10 66 93\nwait 6ms\ni2c 8 9 400k 0x50 w 00 10 r 2\nsay down\n\
until 3 1\nout 5 0\nsay free\nwait 5ms";

fn test() -> Value {
    json!({
        "name": "button, LED and memory",
        "steps": [
            {"expect": {"within": "20ms", "serial": {"U2": "up"}, "volts": {"3V3": [3.2, 3.4]}, "state": {"D1": {"amps": [-1e-5, 1e-5]}}}},
            {"press": "SW1"},
            {"expect": {"within": "100ms", "serial": {"U2": "i2c ok 66 93\ndown"}}},
            {"expect": {"within": "20ms", "state": {"D1": {"amps": [0.003, 0.006]}}}},
            {"release": "SW1"},
            {"expect": {"within": "100ms", "serial": {"U2": "free"}, "state": {"D1": {"amps": [-1e-5, 1e-5]}}, "findings": "none"}}
        ]
    })
}

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn open(faults: &[Value]) -> Result<Session, String> {
    let mut side = Sidecar::default();
    side.parts
        .insert("U2".into(), BTreeMap::from([("script".into(), SCRIPT.into())]));
    side.faults = faults.to_vec();
    Session::new(Design::from_text(PARTS).unwrap(), &side, &no_chips)
}

fn with(faults: &[Value]) -> (Value, Session) {
    let mut session = open(faults).unwrap();
    let result = run(&mut session, &test()).unwrap();
    (result, session)
}

fn last(result: &Value) -> String {
    result["steps"].as_array().unwrap().last().unwrap()["why"].to_string()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter();
    findings
        .map(|finding| finding.code)
        .filter(|code| *code != "console")
        .collect()
}

/// A page plays the script in small pieces and sees the same.
#[test]
fn a_script_in_pieces_ends_the_same() {
    let whole = with(&[]).0;
    let mut session = open(&[]).unwrap();
    let mut play = Play::new(&test()).unwrap();
    let mut pieces = 0;
    while !play.finished() {
        let until = session.board.t + 300_000_000;
        play.run(&mut session, until).unwrap();
        assert!(session.board.t <= until);
        pieces += 1;
    }
    let result = play.result(&session);
    assert!(pieces > 20, "{pieces}");
    assert_eq!(result["passed"], true, "{result}");
    assert_eq!(
        result["steps"].as_array().unwrap().len(),
        whole["steps"].as_array().unwrap().len()
    );
}

#[test]
fn the_good_board_passes() {
    let (result, session) = with(&[]);
    assert_eq!(result["passed"], true, "{}", last(&result));
    assert!(codes(&session).is_empty(), "{:?}", codes(&session));
}

/// Each kind of defect shows where theory says it should.
#[test]
fn defects_have_their_effects() {
    let bad = |fault: Value, word: &str| {
        let (result, session) = with(std::slice::from_ref(&fault));
        println!("{fault}: {} {:?}", last(&result), codes(&session));
        assert_eq!(result["passed"], false, "{fault}");
        assert!(last(&result).contains(word), "{fault}: {}", last(&result));
        session
    };
    // No current through a broken joint; the edge of a button that is not there never comes.
    bad(json!({"kind": "open", "part": "D1", "pin": "A"}), "D1 is");
    bad(json!({"kind": "remove", "part": "SW1"}), "did not send");
    // SDA without its pull-up stays low: no edge ever comes back.
    bad(json!({"kind": "remove", "part": "R2"}), "i2c failed");
    bad(json!({"kind": "short", "nets": ["SDA", "SCL"]}), "did not send");
    // A memory without ground is off, whichever pins still hold it up.
    bad(json!({"kind": "open", "part": "U3", "pin": "GND"}), "i2c failed");
    bad(
        json!({"kind": "open", "part": "U2", "pin": "3V3"}),
        "U2 has sent nothing",
    );
    bad(json!({"kind": "silent", "part": "U3"}), "i2c failed");
    bad(json!({"kind": "silent", "part": "U2"}), "U2 has sent nothing");
    // Every fifth bit wrong: 72 bits are all right once in ten million tries.
    bad(json!({"kind": "errors", "part": "U3", "rate": 0.2}), "did not send");
    // (3.3 V - 1.9 V) / (330 + 30 ohm) is 4 mA; ten times the resistor, 0.4 mA.
    bad(json!({"kind": "drift", "part": "R3", "factor": 10}), "D1 is");
    // 3.0 V in: the regulator is in dropout and the output below 3.2 V.
    bad(json!({"kind": "supply", "part": "V1", "volts": 3.0}), "3V3 is at 2.9");
    // The regulator itself gives less than it promises: 3.0 V. The few mA through its 20 mohm
    // take less than a millivolt.
    bad(json!({"kind": "supply", "part": "U1", "volts": 3.0}), "3V3 is at 3");
    // 5 V across 0.05 ohm.
    bad(json!({"kind": "short", "nets": ["3V3", "GND"]}), "3V3 is at 0.");
}

/// A joint that breaks for 100 ms while the board runs, and one on command.
#[test]
fn defects_come_and_go() {
    let faults = [
        json!({"kind": "open", "part": "D1", "pin": "A", "at": "100ms", "for": "100ms"}),
        json!({"kind": "resistance", "id": "bad joint", "part": "R3", "pin": "1", "ohm": 330}),
    ];
    let mut session = open(&faults).unwrap();
    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    let amps = |session: &mut Session, seconds: f64| {
        session.run(seconds).unwrap();
        session.states()["D1"]["amps"].as_f64().unwrap()
    };
    let good = amps(&mut session, 0.05);
    let open_joint = amps(&mut session, 0.1);
    let again = amps(&mut session, 0.1);
    session.command(&json!({"do": "fault", "id": "bad joint"})).unwrap();
    let half = amps(&mut session, 0.01);
    session
        .command(&json!({"do": "fault", "id": "bad joint", "on": false}))
        .unwrap();
    let back = amps(&mut session, 0.01);
    println!("{good} {open_joint} {again} {half} {back}");
    assert!(good > 3e-3 && open_joint < 1e-8);
    assert!((again - good).abs() < 1e-6 && (back - good).abs() < 1e-6);
    assert!((0.45..0.62).contains(&(half / good)), "{half}");
    // What changes the wiring cannot come out of the blue.
    let late = json!({"do": "fault", "kind": "open", "part": "R1", "pin": "1"});
    assert!(session.command(&late).is_err());
    assert!(open(&[json!({"kind": "open", "part": "R9", "pin": "1"})]).is_err());
}

/// Drift on command: a capacitor of half the size holds the voltage half as long.
/// `t = R C ln 2` for the fall to one half.
#[test]
fn a_capacitor_loses_its_capacity() {
    let text = "V1 4V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\nC1 10uF: OUT GND\nR1 1k: OUT GND\n\
SW1 SW_SPST Symbol=Switch:SW_SPST: 1=IN 2=OUT";
    let mut volts = Vec::new();
    for factor in [1.0, 0.5] {
        let mut session = Session::new(Design::from_text(text).unwrap(), &Sidecar::default(), &no_chips).unwrap();
        session.command(&json!({"part": "SW1", "do": "close"})).unwrap();
        session
            .command(&json!({"do": "fault", "kind": "drift", "part": "C1", "factor": factor}))
            .unwrap();
        session.run(0.02).unwrap();
        session
            .command(&json!({"do": "fault", "kind": "drift", "part": "R1", "factor": 2}))
            .unwrap();
        session.command(&json!({"part": "SW1", "do": "open"})).unwrap();
        // The contacts bounce for up to 1.5 ms.
        session.run(0.002).unwrap();
        let start = session.board.net_volts("OUT").unwrap();
        session.run(2e3 * 10e-6 * factor * 2f64.ln()).unwrap();
        volts.push(session.board.net_volts("OUT").unwrap() / start);
    }
    assert!(volts.iter().all(|ratio| (ratio - 0.5).abs() < 0.005), "{volts:?}");
}

/// A supply of the project file has a fault name, too.
#[test]
fn a_supply_of_the_project_file_dips() {
    let side = Sidecar {
        power: vec![("5V".into(), 5.0, 0.01, 0.0)],
        faults: vec![json!({"kind": "supply", "part": "PWR_5V", "volts": 2, "at": "10ms", "for": "5ms"})],
        ..Sidecar::default()
    };
    let design = Design::from_text("R1 1k: 5V GND").unwrap();
    let mut session = Session::new(design, &side, &no_chips).unwrap();
    for (seconds, wanted) in [(0.009, 5.0), (0.003, 2.0), (0.004, 5.0)] {
        session.run(seconds).unwrap();
        let volts = session.board.net_volts("5V").unwrap();
        assert!((volts - wanted).abs() < 1e-3, "{volts} is not {wanted}");
    }
}

/// A track that breaks at 10 ms takes the current with it; in a ring of two tracks the other
/// one carries on, and the fault is refused.
#[test]
fn a_track_breaks() {
    let board = |second: &str| {
        format!(
            r#"(kicad_pcb (version 20241229) (layers (0 "F.Cu" signal))
          (net 0 "") (net 1 "VCC") (net 2 "GND")
          (footprint "Simulation_SPICE:VDC" (layer "F.Cu") (at 0 0)
            (property "Reference" "V1") (property "Value" "5V") (property "Symbol" "Simulation_SPICE:VDC")
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu") (net 1 "VCC"))
            (pad "2" smd rect (at 0 20) (size 2 2) (layers "F.Cu") (net 2 "GND")))
          (footprint "Device:R" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1") (property "Value" "1k") (property "Symbol" "Device:R")
            (pad "1" smd rect (at 20 0) (size 2 2) (layers "F.Cu") (net 1 "VCC"))
            (pad "2" smd rect (at 20 20) (size 2 2) (layers "F.Cu") (net 2 "GND")))
          (segment (start 0 0) (end 20 0) (width 1) (layer "F.Cu") (net 1)) {second}
          (segment (start 0 20) (end 20 20) (width 1) (layer "F.Cu") (net 2)))"#
        )
    };
    let open = |text: String| {
        let fault = json!({"kind": "open", "track": [10, 0.2], "at": "10ms"});
        Session::open_with(&[("a.kicad_pcb".into(), text.into_bytes())], &no_chips, &[fault])
    };
    let mut session = open(board("")).unwrap();
    for (seconds, wanted) in [(0.009, 5e-3), (0.002, 0.0)] {
        session.run(seconds).unwrap();
        let amps = session.states()["R1"]["amps"].as_f64().unwrap();
        assert!((amps - wanted).abs() < 1e-7, "{amps} is not {wanted}");
    }
    let ring = "(segment (start 0 0) (end 0 -5) (width 1) (layer \"F.Cu\") (net 1))
          (segment (start 0 -5) (end 20 -5) (width 1) (layer \"F.Cu\") (net 1))
          (segment (start 20 -5) (end 20 0) (width 1) (layer \"F.Cu\") (net 1))";
    assert!(open(board(ring)).err().unwrap().contains("bridged by other copper"));
}

/// Same verdicts in the same order with one worker and with four.
#[test]
fn campaigns_do_not_depend_on_workers() {
    let session = open(&[]).unwrap();
    let mut faults = propose(&session.board, "opens");
    faults.extend(propose(&session.board, "shorts"));
    let one = campaign(&open, &test(), &faults, 1).unwrap();
    let four = campaign(&open, &test(), &faults, 4).unwrap();
    assert_eq!(one, four);
    println!("{}", one["count"]);
    let list = one["faults"].as_array().unwrap();
    for entry in list {
        println!(
            "{:7} {} {} {}",
            entry["verdict"].as_str().unwrap(),
            entry["fault"],
            entry["findings"],
            entry["why"]
        );
    }
    assert_eq!(list.len(), faults.len());
    let verdict = |name: &str| list.iter().find(|entry| entry["fault"] == name).expect(name)["verdict"].clone();
    assert_eq!(verdict("open joint at U2.IO9"), "caught");
    // Without a button's pull-up the pin reads low, and the LED is on for good.
    assert_eq!(verdict("open joint at R4.1"), "caught");
    assert_eq!(verdict("open joint at V1.1"), "caught");
    // The script does not look at the first capacitor's effect.
    assert_eq!(verdict("open joint at C1.1"), "missed");
    // Every fault gets an answer.
    assert!(one["count"]["error"].is_null(), "{}", one["count"]);
}

/// A light and the display with their ground joint broken: each stays off, and the circuit of
/// the whole console comes to rest.
#[test]
fn a_part_without_its_ground_stays_off() {
    let copper = include_bytes!("../../../../studio/projects/console/console.kicad_pcb").to_vec();
    for (part, pin) in [("D9", "3"), ("M1", "1")] {
        let settings = json!({
            "board": "console.kicad_pcb",
            "parts": {
                "BT1": {"kind": "battery", "mah": 2000, "soc": 0.8},
                "U1.MCU": {"kind": "mcu", "chip": "script", "script": "amps 0.03"},
            },
            "faults": [{"kind": "open", "part": part, "pin": pin}],
        });
        let files = [
            ("console.kicad_pcb".to_string(), copper.clone()),
            ("project.json".to_string(), settings.to_string().into_bytes()),
        ];
        let mut session = Session::open(&files, &board::chips::registry).unwrap();
        session.command(&json!({"part": "SW9", "do": "press"})).unwrap();
        session.run(0.002).unwrap_or_else(|error| panic!("{part}: {error}"));
        let supply = session.board.net_volts("+3V3");
        assert!(supply.is_some_and(|volts| volts > 3.0), "{part}: {supply:?}");
    }
}
