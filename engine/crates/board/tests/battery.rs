//! Console battery behavior, checked against independent coulomb counting.

use board::{Design, Registry, Session, Sidecar};
use serde_json::json;
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn registry() -> Registry<'static> {
    &no_chips
}

fn session(text: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts.insert(
        "BT1".into(),
        BTreeMap::from([
            ("mah".into(), "10".into()),
            ("soc".into(), "0.5".into()),
            ("esr".into(), "0.15".into()),
        ]),
    );
    Session::new(Design::from_text(text).unwrap(), &side, registry()).unwrap()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual {actual}, expected {expected}, tolerance {tolerance}"
    );
}

// Linear interpolation between the reference table's 50% and 55% points.
fn half_full_open_circuit(soc: f64) -> f64 {
    3.746 + (soc - 0.5) * 20.0 * (3.793 - 3.746)
}

#[test]
fn charging_adds_the_measured_coulombs_without_findings() {
    let mut session = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=CHARGER 2=GND\n\
         R1 1k: CHARGER VCC\n\
         BT1 3.7V Sim.Params=mah=10,soc=0.5,esr=0.15 Symbol=Device:Battery: 1=VCC 2=GND",
    );
    session.run(1.0).unwrap();

    let mut expected = 0.5;
    for _ in 0..100 {
        let charge_amps = (5.0 - half_full_open_circuit(expected)) / 1_000.151;
        expected += charge_amps * 0.01 / (10.0 * 3.6);
    }
    let snapshot = session.snapshot();
    let battery = &snapshot["parts"]["BT1"];
    close(battery["soc"].as_f64().unwrap(), expected, 1e-12);
    close(battery["mah"].as_f64().unwrap(), expected * 10.0, 1e-11);
    let charge_amps = (5.0 - half_full_open_circuit(expected)) / 1_000.151;
    close(
        session.board.net_volts("VCC").unwrap(),
        half_full_open_circuit(expected) + charge_amps * 0.15,
        2e-6,
    );
    assert!(snapshot["findings"].as_array().unwrap().is_empty());
}

#[test]
fn discharging_removes_the_measured_coulombs_without_findings() {
    let mut session = session(
        "R1 1k: VCC GND\n\
         BT1 3.7V Sim.Params=mah=10,soc=0.5,esr=0.15 Symbol=Device:Battery: 1=VCC 2=GND",
    );
    session.run(1.0).unwrap();

    let mut expected = 0.5;
    for _ in 0..100 {
        let discharge_amps = half_full_open_circuit(expected) / 1_000.15;
        expected -= discharge_amps * 0.01 / (10.0 * 3.6);
    }
    let snapshot = session.snapshot();
    close(snapshot["parts"]["BT1"]["soc"].as_f64().unwrap(), expected, 1e-9);
    assert!(snapshot["findings"].as_array().unwrap().is_empty());

    session
        .command(&json!({"part": "BT1", "do": "soc", "value": 50}))
        .unwrap();
    session.run(0.0).unwrap();
    close(snapshot_after_command(&mut session), 0.5, 1e-12);
}

fn snapshot_after_command(session: &mut Session) -> f64 {
    session.snapshot()["parts"]["BT1"]["soc"].as_f64().unwrap()
}
