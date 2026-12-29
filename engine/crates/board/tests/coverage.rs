//! What a script says about the parts it leaves unchecked.

use board::script::{Play, run};
use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn open(parts: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U2".into(), BTreeMap::from([("script".into(), "say up".into())]));
    Session::new(Design::from_text(parts).unwrap(), &side, &no_chips).unwrap()
}

fn coverage(parts: &str, steps: Value) -> Value {
    run(&mut open(parts), &json!({ "steps": steps })).unwrap()["coverage"].clone()
}

const PARTS: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND
C1 10uF: 5V GND
U1 AP2112K-3.3: VIN=5V GND=GND EN=5V NC=- VOUT=3V3
C2 100n: 3V3 GND
U2 script: 3V3=3V3 GND=GND IO3=BTN IO5=LED
J1 Symbol=Connector:Conn_01x02: 1=3V3 2=GND
TP1 Symbol=Connector:TestPoint: 1=BTN
H1 MountingHole MountingHole:MountingHole_3.2mm: -
R1 330: LED A
D1 RED Symbol=Device:LED: K=GND A=A
R2 10k: 3V3 BTN
SW1 SW_Push Symbol=Switch:SW_Push: 1=BTN 2=GND
C3 100n: BTN GND";

#[test]
fn each_part_is_in_the_first_list_that_fits() {
    let coverage = coverage(
        PARTS,
        json!([
            {"tap": "SW1"},
            {"expect": {"within": "20ms", "serial": {"U2": "up"}, "volts": {"3V3": [3.2, 3.4], "GND": [0, 0.1]},
                        "findings": "none"}}
        ]),
    );
    assert_eq!(
        coverage,
        json!({
            "checked": ["U2"],
            "volts": {"U1": ["3V3"], "R2": ["3V3"]},
            "used": ["SW1"],
            "never": ["V1", "R1", "D1", "C3"],
            "no_behaviour": ["C1", "C2", "J1", "TP1", "H1"],
        })
    );
}

#[test]
fn findings_alone_look_at_no_part() {
    let coverage = coverage(PARTS, json!([{"expect": {"findings": "none"}}]));
    assert_eq!(coverage["checked"], json!([]));
    assert_eq!(coverage["volts"], json!({}));
    assert_eq!(coverage["used"], json!([]));
    assert_eq!(
        coverage["never"],
        json!(["V1", "U1", "U2", "R1", "D1", "R2", "SW1", "C3"])
    );
}

/// Only a finished script says it, and a failed one is finished too: the list is about the
/// script, so it counts the steps that were never reached.
#[test]
fn the_list_comes_with_the_end() {
    let script = json!({"steps": [
        {"wait": "10ms"},
        {"expect": {"volts": {"3V3": [0, 1]}}},
        {"expect": {"state": {"D1": {"on": true}}}}
    ]});
    let mut session = open(PARTS);
    let mut play = Play::new(&script).unwrap();
    play.run(&mut session, 1).unwrap();
    assert!(play.result(&session)["coverage"].is_null());
    play.run(&mut session, u64::MAX).unwrap();
    let result = play.result(&session);
    assert_eq!(result["passed"], json!(false));
    assert_eq!(result["coverage"]["checked"], json!(["D1"]));
}

#[test]
fn a_module_is_one_part() {
    let parts = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nM1 ESP32-C3-SuperMini: 1=5V 2=GND 3=3V3 4=IO4";
    let steps = json!([{"expect": {"volts": {"3V3": [0, 5]}}}]);
    assert_eq!(coverage(parts, steps)["volts"], json!({"M1": ["3V3"]}));
    let steps = json!([{"press": "M1.BOOT"}]);
    assert_eq!(coverage(parts, steps)["used"], json!(["M1"]));
}
