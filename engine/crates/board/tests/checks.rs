//! Every electrical check has a broken board and a corrected twin.

use board::{Design, Registry, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn registry() -> Registry<'static> {
    &no_chips
}

fn run(text: &str, scripts: &[(&str, &str)], seconds: f64) -> Session {
    let mut side = Sidecar::default();
    for (part, script) in scripts {
        side.parts
            .insert((*part).into(), BTreeMap::from([("script".into(), (*script).into())]));
    }
    let mut session = Session::new(Design::from_text(text).unwrap(), &side, registry()).unwrap();
    session.run(seconds).unwrap();
    session
}

fn codes(session: &Session) -> Vec<&'static str> {
    let mut codes: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code != "console")
        .map(|finding| finding.code)
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

fn twins(wanted: &[&str], bad: &str, good: &str, scripts: &[(&str, &str)], seconds: f64) {
    let broken = run(bad, scripts, seconds);
    assert_eq!(codes(&broken), wanted, "{:#?}", broken.board.findings);
    for finding in &broken.board.findings {
        assert!(finding.message.contains(';'), "missing rating source: {finding:?}");
    }
    let corrected = run(good, scripts, seconds);
    assert!(codes(&corrected).is_empty(), "{:#?}", corrected.board.findings);
}

#[test]
fn led_over_current_and_corrected_resistor() {
    let bad = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nR1 10: 5V A\nD1 LED Color=red: A=A K=GND";
    let good = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nR1 220: 5V A\nD1 LED Color=red: A=A K=GND";
    twins(&["over-current"], bad, good, &[], 0.1);

    // The page repairs it from these facts.
    let finding = &run(bad, &[], 0.1).board.findings[0];
    let measured = finding.measured.as_ref().unwrap();
    assert_eq!((finding.part.as_deref(), measured.unit), (Some("D1"), "A"));
    let rest = 5.0 - measured.across.unwrap();
    assert!((measured.value - rest / 10.0).abs() < 1e-3, "{measured:?}");
    assert!(measured.value > measured.limit && measured.limit > 0.0);
}

#[test]
fn a_value_in_the_project_file_replaces_that_of_the_board() {
    let board = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nR1 10: 5V A\nD1 LED Color=red: A=A K=GND";
    let mut side = Sidecar::default();
    side.parts
        .insert("R1".into(), BTreeMap::from([("value".into(), "220".into())]));
    let mut session = Session::new(Design::from_text(board).unwrap(), &side, registry()).unwrap();
    session.run(0.1).unwrap();
    assert!(codes(&session).is_empty());
    let parts = session.describe();
    let part = parts["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["id"] == "R1");
    assert_eq!(part.unwrap()["value"], "220");
}

#[test]
fn capacitor_over_voltage_and_corrected_rating() {
    let circuit = |rating| {
        format!(
            "V1 12V Symbol=Simulation_SPICE:VDC: 1=12V 2=GND\nR1 100: 12V X\nC1 100uF/{rating} Capacitor_THT:CP_Radial_D8.0mm: 1=X 2=GND"
        )
    };
    twins(&["over-voltage"], &circuit("6.3V"), &circuit("25V"), &[], 0.1);
}

#[test]
fn supply_above_the_eeprom_range() {
    let circuit = |volts| {
        format!(
            "V1 {volts} Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\nU2 24LC256: VCC=VCC GND=GND SCL=VCC SDA=VCC A0=GND A1=GND A2=GND WP=GND"
        )
    };
    twins(&["supply-high"], &circuit("9V"), &circuit("5V"), &[], 0.1);
}

#[test]
fn supply_below_the_eeprom_range() {
    let circuit = |volts| {
        format!(
            "V1 {volts} Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\nU2 24LC256: VCC=VCC GND=GND SCL=VCC SDA=VCC A0=GND A1=GND A2=GND WP=GND"
        )
    };
    twins(&["supply-low"], &circuit("1.1V"), &circuit("5V"), &[], 0.1);
}

#[test]
fn undefined_logic_level_and_corrected_supply() {
    let circuit = |memory_supply| {
        format!(
            "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nV2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU1 script: VDD=3V3 GND=GND IO1=SDA\nU2 24LC256: VCC={memory_supply} GND=GND SCL={memory_supply} SDA=SDA A0=GND A1=GND A2=GND WP=GND\nR1 10k: {memory_supply} SDA"
        )
    };
    twins(
        &["weak-level"],
        &circuit("5V"),
        &circuit("3V3"),
        &[("U1", "out 1 1")],
        0.1,
    );
}

fn copper_session(width: f64) -> Session {
    let text = format!(
        r#"(kicad_pcb
          (version 20241229)
          (layers (0 "F.Cu" signal))
          (net 0 "") (net 1 "VCC") (net 2 "GND")
          (footprint "Simulation_SPICE:VDC" (layer "F.Cu") (at 0 0)
            (property "Reference" "V1") (property "Value" "5V") (property "Symbol" "Simulation_SPICE:VDC")
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu") (net 1 "VCC"))
            (pad "2" smd rect (at 0 20) (size 2 2) (layers "F.Cu") (net 2 "GND")))
          (footprint "Device:R" (layer "F.Cu") (at 0 0)
            (property "Reference" "R1") (property "Value" "2.5") (property "Symbol" "Device:R")
            (pad "1" smd rect (at 20 0) (size 2 2) (layers "F.Cu") (net 1 "VCC"))
            (pad "2" smd rect (at 20 20) (size 2 2) (layers "F.Cu") (net 2 "GND")))
          (segment (start 0 0) (end 20 0) (width {width}) (layer "F.Cu") (net 1))
          (segment (start 0 20) (end 20 20) (width 1.4) (layer "F.Cu") (net 2))
        )"#
    );
    let board = copper::Board::read(&text).unwrap();
    let mut session = Session::new(Design::from_copper(&board), &Sidecar::default(), registry()).unwrap();
    session.run(0.11).unwrap();
    session
}

#[test]
fn too_thin_copper_and_corrected_width() {
    let broken = copper_session(0.2);
    assert_eq!(codes(&broken), ["track-current"], "{:#?}", broken.board.findings);
    let expected = copper::COPPER_RESISTIVITY * 0.020 / (0.0002 * 0.000035);
    let resistance = broken.board.design.copper.as_ref().unwrap().tracks[0].resistance;
    assert!((resistance - expected).abs() < 1e-12, "{resistance} versus {expected}");
    assert!(
        broken.board.findings[0].message.contains("20 K"),
        "{:#?}",
        broken.board.findings
    );
    let corrected = copper_session(1.4);
    assert!(codes(&corrected).is_empty(), "{:#?}", corrected.board.findings);
}
