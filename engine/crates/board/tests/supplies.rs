//! Adjustable linear regulators and switching converters, against closed formulas.

use board::{Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn board(text: &str) -> Session {
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &Sidecar::default(), registry).unwrap()
}

fn run(text: &str, seconds: f64) -> Session {
    let mut session = board(text);
    session.run(seconds).unwrap();
    session
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

fn number(session: &Session, part: &str, name: &str) -> f64 {
    session.states()[part][name].as_f64().unwrap()
}

fn codes(session: &Session) -> Vec<&'static str> {
    session.board.findings.iter().map(|finding| finding.code).collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "{actual}, expected {expected}");
}

fn clean(session: &Session) {
    assert!(codes(session).is_empty(), "{:?}", session.board.findings);
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

/// The usual circuit: divider, 100 nF at the input, 10 uF at output and ADJ, and a load.
fn linear(chip: &str, input: f64, r1: &str, r2: &str, extra: &str) -> String {
    format!(
        "V1 {input}V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND
C1 100nF: IN GND
U1 {chip}: VI=IN VO=OUT ADJ=ADJ
R1 {r1}: OUT ADJ
R2 {r2}: ADJ GND
C2 10uF: OUT GND
C3 10uF: ADJ GND
{extra}"
    )
}

#[test]
fn adjustable_regulators_follow_their_divider() {
    for (chip, iadj) in [("LM317", 50e-6), ("AMS1117-ADJ", 55e-6), ("LM1117-ADJ", 60e-6)] {
        for (r2, ohms) in [("720", 720.0), ("390", 390.0)] {
            let session = run(&linear(chip, 12.0, "240", r2, "R3 100: OUT GND"), 0.1);
            let expected = 1.25 * (1.0 + ohms / 240.0) + iadj * ohms;
            close(volts(&session, "OUT"), expected, 0.01);
            clean(&session);
        }
    }
}

/// A load step keeps the output, and it does not ring afterwards.
#[test]
fn adjustable_regulator_is_stable_under_a_load_step() {
    let text = linear(
        "LM317",
        12.0,
        "240",
        "720",
        "SW1 PTS645 Symbol=Switch:SW_Push: 1=OUT 2=L\nR3 10: L GND",
    );
    let mut session = run(&text, 0.1);
    let before = volts(&session, "OUT");
    act(&mut session, "SW1", "press", json!(null));
    for _ in 0..20 {
        session.run(0.001).unwrap();
        close(volts(&session, "OUT"), before, 0.05);
    }
    act(&mut session, "SW1", "release", json!(null));
    session.run(0.05).unwrap();
    close(volts(&session, "OUT"), before, 0.01);
    clean(&session);
}

#[test]
fn adjustable_dropout_overload_and_light_load() {
    let session = run(&linear("LM317", 6.0, "240", "720", "R3 100: OUT GND"), 0.2);
    assert!(volts(&session, "OUT") < 4.6, "{}", volts(&session, "OUT"));
    assert_eq!(codes(&session), ["no-headroom"]);

    let session = run(&linear("AMS1117-ADJ", 8.0, "240", "390", "R3 1: OUT GND"), 0.2);
    close(number(&session, "U1", "amps"), 1.1, 0.05);
    assert!(codes(&session).contains(&"regulator-overload"), "{:?}", codes(&session));

    // 1.25 V across 10 kohm are 125 uA only: the output climbs towards the input.
    let session = run(&linear("LM317", 12.0, "10k", "30k", ""), 0.5);
    assert!(volts(&session, "OUT") > 9.5 + 0.3, "{}", volts(&session, "OUT"));
    assert!(codes(&session).contains(&"regulator-min-load"), "{:?}", codes(&session));
}

fn module(name: &str, input: f64, volts: &str, extra: &str) -> String {
    format!(
        "V1 {input}V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND
C1 100uF: IN GND
M1 {name} Sim.Params=v={volts}: IN+=IN IN-=GND OUT+=OUT OUT-=GND
{extra}"
    )
}

/// Input current from the balance of power: Pout / efficiency and the chip's own.
#[test]
fn modules_hold_the_trimmer_and_balance_power() {
    for (name, input, set, ohms, eff, iq) in [
        ("LM2596-Module", 12.0, 5.0, 5.0, 0.73, 5e-3),
        ("MP1584-Module", 12.0, 3.3, 3.3, 0.85, 1e-4),
        ("MT3608-Module", 3.7, 9.0, 45.0, 0.9, 1e-4),
        ("TPS63020-Module", 3.0, 3.3, 6.6, 0.9, 25e-6),
        ("TPS63020-Module", 4.2, 3.3, 6.6, 0.9, 25e-6),
    ] {
        let load = format!("R1 {ohms}: OUT GND");
        let session = run(&module(name, input, &set.to_string(), &load), 0.05);
        close(volts(&session, "OUT"), set, 0.02);
        let leak = set / 100e3;
        let expected = set * (set / ohms + leak) / (eff * input) + iq;
        close(-number(&session, "V1", "amps").abs(), -expected, 0.01 * expected);
        clean(&session);
    }
}

#[test]
fn soft_start_trimmer_and_load_step() {
    let load = "SW1 PTS645 Symbol=Switch:SW_Push: 1=OUT 2=L\nR1 2.5: L GND";
    let mut session = run(&module("LM2596-Module", 12.0, "5", load), 0.001);
    close(volts(&session, "OUT"), 2.5, 0.35);
    session.run(0.02).unwrap();
    close(volts(&session, "OUT"), 5.0, 0.01);
    act(&mut session, "SW1", "press", json!(null));
    for _ in 0..20 {
        session.run(0.001).unwrap();
        close(volts(&session, "OUT"), 5.0, 0.15);
    }
    close(volts(&session, "OUT"), 5.0, 0.01);
    act(&mut session, "M1", "v", json!(9.0));
    session.run(0.02).unwrap();
    close(volts(&session, "OUT"), 9.0, 0.02);
    clean(&session);
}

#[test]
fn module_findings() {
    let session = run(&module("LM2596-Module", 6.0, "5", "R1 50: OUT GND"), 0.1);
    close(volts(&session, "OUT"), 4.5, 0.05);
    assert_eq!(codes(&session), ["no-headroom"]);

    let session = run(&module("MT3608-Module", 12.0, "5", "R1 100: OUT GND"), 0.1);
    assert!(volts(&session, "OUT") > 11.4, "the diode passes the input");
    assert_eq!(codes(&session), ["boost-input-high"]);

    let session = run(&module("MP1584-Module", 12.0, "5", "R1 0.5: OUT GND"), 0.1);
    close(number(&session, "M1", "amps"), 4.7, 0.1);
    assert!(codes(&session).contains(&"converter-overload"), "{:?}", codes(&session));

    // 4 A in the switch are 4 A x 0.9 x 3.7 V / 12 V at the output.
    let session = run(&module("MT3608-Module", 3.7, "12", "R1 6: OUT GND"), 0.2);
    let limit = 4.0 * 0.9 * 3.7 / volts(&session, "OUT");
    close(number(&session, "M1", "amps"), limit.min(4.0), 0.1);
    assert!(codes(&session).contains(&"converter-overload"), "{:?}", codes(&session));

    let session = run(&module("LM2596-Module", 3.3, "1.5", "R1 100: OUT GND"), 0.2);
    assert_eq!(codes(&session), ["converter-undervoltage"]);
    assert!(volts(&session, "OUT") < 0.1);
}

fn lm2596(value: &str, r2: &str, enable: &str) -> String {
    let divider = if r2.is_empty() {
        "R9 0.01: OUT FB".to_string()
    } else {
        format!("R1 1k: FB GND\nR2 {r2}: OUT FB")
    };
    format!(
        "V1 12V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND
C1 680uF: IN GND
U1 {value}: VIN=IN OUT=SW GND=GND FB=FB ON/OFF={enable}
D1 SS34: K=SW A=GND
L1 33uH: SW OUT
C2 220uF: OUT GND
R3 10: OUT GND
{divider}"
    )
}

#[test]
fn lm2596_chip_divider_fixed_version_and_enable() {
    let session = run(&lm2596("LM2596S-ADJ", "3.07k", "GND"), 0.05);
    close(volts(&session, "OUT"), 1.23 * (1.0 + 3070.0 / 1000.0), 0.02);
    clean(&session);
    let session = run(&lm2596("LM2596S-5.0", "", "GND"), 0.05);
    close(volts(&session, "OUT"), 5.0, 0.02);
    clean(&session);
    let session = run(&lm2596("LM2596S-ADJ", "3.07k", "IN"), 0.05);
    assert!(volts(&session, "OUT") < 0.01, "ON/OFF high switches it off");
    clean(&session);
}

#[test]
fn feedback_left_open() {
    let text = lm2596("LM2596S-ADJ", "3.07k", "GND").replace("FB=FB", "FB=-");
    let session = run(&text, 0.1);
    assert!(volts(&session, "OUT") > 10.0);
    assert_eq!(codes(&session), ["converter-no-feedback"]);
}

#[test]
fn mp1584_mt3608_and_tps63020_chips() {
    let session = run(
        "V1 12V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND
C1 22uF: IN GND
U1 MP1584EN: VIN=IN SW=SW GND=GND FB=FB EN=IN
D1 SS34: K=SW A=GND
L1 15uH: SW OUT
C2 22uF: OUT GND
R1 40.2k: OUT FB
R2 7.68k: FB GND
R3 10: OUT GND",
        0.05,
    );
    close(volts(&session, "OUT"), 0.8 * (1.0 + 40.2 / 7.68), 0.02);
    clean(&session);
    let session = run(
        "V1 3.7V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND
C1 22uF: IN GND
U1 MT3608: IN=IN SW=SW GND=GND FB=FB EN=IN
L1 22uH: IN SW
D1 SS34: K=OUT A=SW
C2 22uF: OUT GND
R1 73.2k: OUT FB
R2 10k: FB GND
R3 100: OUT GND",
        0.05,
    );
    close(volts(&session, "OUT"), 0.6 * (1.0 + 73.2 / 10.0), 0.05);
    clean(&session);
    let session = run(
        "V1 3.7V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND
C1 22uF: IN GND
U1 TPS63020: VIN=IN VINA=IN EN=IN GND=GND PGND=GND FB=FB VOUT=OUT L1=A L2=B
L1 1.5uH: A B
C2 44uF: OUT GND
R1 560k: OUT FB
R2 100k: FB GND
R3 10: OUT GND",
        0.05,
    );
    close(volts(&session, "OUT"), 0.5 * (1.0 + 560.0 / 100.0), 0.02);
    clean(&session);
}

/// Switched off, the output falls to zero and not below, whatever charge is left at the input.
#[test]
fn no_output_goes_below_ground() {
    let linear = |chip: &str, pins: &str, input: f64| {
        format!(
            "V1 {input}V Symbol=Simulation_SPICE:VDC: 1=SRC 2=GND\nSW1 PTS645: 1=SRC 2=IN\nC1 10uF: IN GND
U1 {chip}: {pins}\nC2 47uF: OUT GND\nR1 200: OUT GND"
        )
    };
    let switching = |chip: &str, input: f64| linear(chip, "IN+=IN IN-=GND OUT+=OUT OUT-=GND", input);
    for text in [
        linear("AMS1117-3.3", "VI=IN VO=OUT GND=GND", 5.0),
        linear("LM1117T-3.3", "VIN=IN VOUT=OUT GND=GND", 5.0),
        linear("LM7805", "VIN=IN VOUT=OUT GND=GND", 9.0),
        linear("AP2112K-3.3", "VIN=IN VOUT=OUT GND=GND EN=IN NC=NC1", 5.0),
        switching("LM2596-Module", 12.0),
        switching("MT3608-Module", 3.7),
    ] {
        let mut session = board(&text);
        act(&mut session, "SW1", "press", Value::Null);
        session.run(0.05).unwrap();
        assert!(volts(&session, "OUT") > 3.0, "{} V: {text}", volts(&session, "OUT"));
        act(&mut session, "SW1", "release", Value::Null);
        let mut least = f64::INFINITY;
        for _ in 0..400 {
            session.run(0.001).unwrap();
            least = least.min(volts(&session, "OUT"));
        }
        assert!(least > -1e-3 && volts(&session, "OUT") < 0.1, "{least} V: {text}");
    }
}
