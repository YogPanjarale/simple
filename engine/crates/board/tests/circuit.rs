//! Part-one behavior, with independent hand calculations for electrical results.

use board::{Board, Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn registry() -> Registry<'static> {
    &no_chips
}

fn session(text: &str, scripts: &[(&str, &str)]) -> Session {
    let mut side = Sidecar::default();
    for (part, script) in scripts {
        side.parts
            .insert((*part).into(), BTreeMap::from([("script".into(), (*script).into())]));
    }
    Session::new(Design::from_text(text).unwrap(), &side, registry()).unwrap()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual {actual}, expected {expected}, tolerance {tolerance}"
    );
}

fn amps(snapshot: &Value, part: &str) -> f64 {
    snapshot["parts"][part]["amps"].as_f64().unwrap()
}

#[test]
fn desk_board_without_display() {
    let mut session = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         R1 5.1k: CC1 GND\n\
         R2 5.1k: CC2 GND\n\
         C1 10uF/10V Capacitor_SMD:C_0603_1608Metric: 5V GND\n\
         U1 AP2112K-3.3: VIN=5V GND=GND EN=5V VOUT=3V3\n\
         C2 10uF/10V Capacitor_SMD:C_0603_1608Metric: 3V3 GND\n\
         U2 script: 3V3=3V3 GND=GND IO5=LED IO3=BTN EN=EN\n\
         R3 10k: 3V3 EN\n\
         R4 4.7k: 3V3 CC1\n\
         R6 330: LED A\n\
         D1 GREEN Rating=2.1V_20mA Symbol=Device:LED: A=A K=GND\n\
         SW1 PTS645: 1=BTN 2=GND",
        &[(
            "U2",
            "in 3 up\nout 5 1\nsay ready\nuntil 3 0\nout 5 0\nsay pressed\nwait 1s",
        )],
    );
    session.run(0.02).unwrap();
    close(session.board.net_volts("5V").unwrap(), 5.0, 0.01);
    close(session.board.net_volts("3V3").unwrap(), 3.3, 0.05);
    let snapshot = session.snapshot();
    let led = amps(&snapshot, "D1");
    assert!((2e-3..=4.5e-3).contains(&led), "LED current {led}");
    assert_eq!(snapshot["console"][0]["text"], "ready\n");

    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.02).unwrap();
    let snapshot = session.snapshot();
    assert_eq!(snapshot["console"][0]["text"], "pressed\n");
    close(amps(&snapshot, "D1"), 0.0, 1e-9);
}

#[test]
fn divider_current_matches_hand_calculation() {
    let mut side = Sidecar::default();
    side.parts
        .insert("V1".into(), BTreeMap::from([("r".into(), "20m".into())]));
    let mut session = Session::new(
        Design::from_text("V1 10V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\nR1 1k: VCC MID\nR2 2k: MID GND").unwrap(),
        &side,
        registry(),
    )
    .unwrap();
    session.run(0.001).unwrap();
    let expected_amps = 10.0 / 3_000.02;
    close(session.board.net_volts("MID").unwrap(), expected_amps * 2_000.0, 2e-6);
    close(amps(&session.snapshot(), "R1"), expected_amps, 2e-9);
}

#[test]
fn led_current_matches_hand_solved_diode_equation() {
    let mut side = Sidecar::default();
    side.parts
        .insert("V1".into(), BTreeMap::from([("r".into(), "20m".into())]));
    side.parts
        .insert("D1".into(), BTreeMap::from([("f".into(), "2@20m".into())]));
    let mut session = Session::new(
        Design::from_text(
            "V1 5V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\n\
             R1 300: VCC A\n\
             D1 LED Rating=2V_20mA Symbol=Device:LED: A=A K=GND",
        )
        .unwrap(),
        &side,
        registry(),
    )
    .unwrap();
    session.run(0.001).unwrap();

    let thermal = 1.380649e-23 / 1.602176634e-19 * 300.15;
    let emission = 1.8_f64;
    let saturation = 0.02 / (2.0 / (emission * thermal)).exp();
    let residual = |amps: f64| emission * thermal * (amps / saturation + 1.0).ln() + amps * 300.02 - 5.0;
    let (mut low, mut high) = (0.0, 0.02);
    for _ in 0..80 {
        let middle = (low + high) / 2.0;
        if residual(middle) > 0.0 {
            high = middle;
        } else {
            low = middle;
        }
    }
    let expected = (low + high) / 2.0;
    close(amps(&session.snapshot(), "D1"), expected, 2e-7);
}

#[test]
fn regulator_has_output_and_headroom() {
    let mut session = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\n\
         U1 AP2112K-3.3: VIN=IN GND=GND EN=IN VOUT=OUT\n\
         R1 330: OUT GND",
        &[],
    );
    session.run(0.005).unwrap();
    let output = session.board.net_volts("OUT").unwrap();
    // In regulation only the output resistance is in series, not that of the dropout.
    close(output, 3.3 * 330.0 / (330.0 + 0.02), 2e-6);
    assert_eq!(session.snapshot()["parts"]["U1"]["on"], true);

    session
        .command(&json!({"part": "V1", "do": "volts", "value": 3.0}))
        .unwrap();
    session.run(0.002).unwrap();
    let dropout = session.board.net_volts("OUT").unwrap();
    // The input falls by the output current through the supply's 1 mohm.
    close(dropout, 3.0 * 330.0 / (330.0 + 0.02 + 0.25 / 0.6 + 0.001), 2e-6);
}

/// Two regulators side by side and an empty capacitor switched onto their output. What one takes
/// leaves the other less input voltage.
#[test]
fn two_regulators_share_a_load() {
    for (ohms, farads) in [0.05, 0.1, 0.2, 0.3, 0.5]
        .into_iter()
        .flat_map(|ohms| ["1uF", "10uF", "47uF"].map(|farads| (ohms, farads)))
    {
        let text = format!(
            "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nR1 {ohms}: 5V IN\n\
             U1 LM1117T-3.3: GND=GND VO=OUT VI=IN\nU2 AMS1117-3.3: GND=GND VO=OUT VI=IN\n\
             C1 1uF: OUT GND\nSW1 button Symbol=Switch:SW_Push: OUT X\nC2 {farads}: X GND\nR2 3: X GND"
        );
        let mut session = session(&text, &[]);
        session.run(0.005).unwrap();
        session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
        session
            .run(0.020)
            .unwrap_or_else(|error| panic!("{ohms} ohm, {farads}: {error}"));
        let volts = session.board.net_volts("OUT").unwrap();
        // 3 ohm and the 50 mohm of the button, behind two output resistances of 20 mohm.
        let expected = 3.3 * 3.05 / 3.06;
        close(volts, expected, 1e-5);
        let states = session.states();
        for part in ["U1", "U2"] {
            close(states[part]["amps"].as_f64().unwrap(), expected / 6.1, 1e-3);
        }
        // What they give comes from the input, and 5 mA for each of them.
        let input = session.board.net_volts("IN").unwrap();
        close(input, 5.0 - (ohms + 1e-3) * (expected / 3.05 + 2.0 * 5e-3), 2e-3);
    }
}

/// Without a capacitor at the input nothing slows down the start: the output must not follow the
/// input while the capacitor behind it is charged.
#[test]
fn a_regulator_starts_without_an_input_capacitor() {
    let mut session = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\n\
         U1 AP2112K-3.3: VIN=IN GND=GND EN=IN VOUT=OUT\n\
         C1 10uF: OUT GND\n\
         R1 330: OUT GND",
        &[],
    );
    for _ in 0..20 {
        session.run(0.0007).unwrap();
        assert!(session.board.net_volts("OUT").unwrap() < 3.3);
    }
    close(
        session.board.net_volts("OUT").unwrap(),
        3.3 * 330.0 / (330.0 + 0.02),
        2e-6,
    );
}

#[test]
fn stiff_and_weak_supplies_include_series_resistance() {
    for resistance in [0.02, 10.0] {
        let mut side = Sidecar::default();
        side.power.push(("VCC".into(), 5.0, resistance, 0.0));
        side.parts.insert(
            "U1".into(),
            BTreeMap::from([("script".into(), "amps 0.005\nwait 10ms\namps 0.05\nwait 10ms".into())]),
        );
        let mut session = Session::new(
            Design::from_text("U1 script: VDD=VCC GND=GND").unwrap(),
            &side,
            registry(),
        )
        .unwrap();
        session.run(0.002).unwrap();
        close(session.board.net_volts("VCC").unwrap(), 5.0 - resistance * 0.005, 2e-6);
        session.run(0.010).unwrap();
        close(session.board.net_volts("VCC").unwrap(), 5.0 - resistance * 0.05, 2e-6);
    }
}

#[test]
fn switched_off_load_leaves_no_source_current() {
    let mut side = Sidecar::default();
    side.parts
        .insert("V1".into(), BTreeMap::from([("r".into(), "10".into())]));
    side.parts
        .insert("SW1".into(), BTreeMap::from([("closed".into(), "1".into())]));
    side.parts.insert(
        "U1".into(),
        BTreeMap::from([("script".into(), "amps 0.05\nwait 1s".into())]),
    );
    let mut session = Session::new(
        Design::from_text(
            "V1 5V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\n\
             SW1 SW_SPST Symbol=Switch:SW_SPST: 1=VCC 2=LOAD\n\
             U1 script: VDD=LOAD GND=GND",
        )
        .unwrap(),
        &side,
        registry(),
    )
    .unwrap();
    session.run(0.002).unwrap();
    close(session.board.net_volts("VCC").unwrap(), 4.5, 2e-6);

    session.command(&json!({"part": "SW1", "do": "open"})).unwrap();
    session.run(0.005).unwrap();
    close(session.board.net_volts("VCC").unwrap(), 5.0, 2e-9);
    close(amps(&session.snapshot(), "V1"), 0.0, 1e-12);
}

#[test]
fn capacitor_and_coil_follow_hand_transients() {
    let mut capacitor = session(
        "V1 0V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\nR1 1k: VCC OUT\nC1 1uF: OUT GND",
        &[],
    );
    capacitor
        .command(&json!({"part": "V1", "do": "volts", "value": 5.0}))
        .unwrap();
    capacitor.run(0.001).unwrap();
    let tau: f64 = 1_000.001 * 1e-6;
    close(
        capacitor.board.net_volts("OUT").unwrap(),
        5.0 * (1.0 - (-0.001 / tau).exp()),
        2e-3,
    );

    let mut coil = session(
        "V1 0V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\nR1 100: VCC OUT\nL1 1mH: OUT GND",
        &[],
    );
    coil.command(&json!({"part": "V1", "do": "volts", "value": 5.0}))
        .unwrap();
    coil.run(0.000010).unwrap();
    close(
        coil.snapshot()["parts"]["L1"]["amps"].as_f64().unwrap(),
        0.05 * (1.0 - (-10e-6_f64 / (1e-3 / 100.001)).exp()),
        2e-5,
    );
}

#[test]
fn transistors_switch_real_loads() {
    let mut bipolar = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\n\
         R1 1k: VCC C\nR2 1k: VCC B\nQ1 2N3904: C=C B=B E=GND",
        &[],
    );
    bipolar.run(0.001).unwrap();
    assert!(bipolar.board.net_volts("C").unwrap() < 0.3);

    let mut mosfet = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\n\
         R1 1k: VCC D\nR2 1k: VCC G\nQ1 2N7002: D=D G=G S=GND",
        &[],
    );
    mosfet.run(0.001).unwrap();
    assert!(mosfet.board.net_volts("D").unwrap() < 0.02);
}

#[test]
fn battery_and_potentiometer_are_adjustable_network_parts() {
    let mut session = session(
        "BT1 3.7V Symbol=Device:Battery: 1=VCC 2=GND\n\
         RV1 10k Symbol=Device:R_Potentiometer: 1=VCC 2=WIPER 3=GND",
        &[],
    );
    session.run(0.001).unwrap();
    close(
        session.board.net_volts("WIPER").unwrap(),
        3.7 * 5_000.0 / 10_000.15,
        2e-6,
    );
    session
        .command(&json!({"part": "RV1", "do": "turn", "value": 0.25}))
        .unwrap();
    session.run(0.001).unwrap();
    close(
        session.board.net_volts("WIPER").unwrap(),
        3.7 * 7_500.0 / 10_000.15,
        2e-6,
    );
    assert_eq!(session.snapshot()["parts"]["BT1"]["kind"], "battery");
}

#[test]
fn separate_circuits_form_independent_islands() {
    let board = Board::new(
        Design::from_text(
            "V1 5V Symbol=Simulation_SPICE:VDC: 1=A 2=GND\nR1 1k: A GND\n\
             V2 3V Symbol=Simulation_SPICE:VDC: 1=B 2=GND\nR2 2k: B GND",
        )
        .unwrap(),
        &Sidecar::default(),
        registry(),
    )
    .unwrap();
    assert_eq!(board.island_count(), 2);
    close(board.net_volts("A").unwrap(), 5.0, 0.01);
    close(board.net_volts("B").unwrap(), 3.0, 0.01);
}

#[test]
fn repeated_runs_are_identical() {
    let run = || {
        let mut session = session(
            "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\n\
             U1 script: VDD=VCC GND=GND GPIO1=OUT\nR1 1k: OUT GND",
            &[("U1", "amps 0.005\nout 1 1\nwait 1ms\nout 1 0\nsay done\nwait 1ms")],
        );
        session.run(0.003).unwrap();
        session.snapshot()
    };
    assert_eq!(run(), run());
}

#[test]
fn session_opens_json_project_and_returns_console() {
    let files = vec![
        (
            "circuit.txt".into(),
            b"R1 1k: VCC GND\nU1 script: VDD=VCC GND=GND".to_vec(),
        ),
        (
            "project.json".into(),
            br#"{
                "power": [{"net": "VCC", "volts": 3.3, "ohms": 0.02}],
                "parts": {"U1": {"script": "amps 0\nsay opened\nwait 1ms"}}
            }"#
            .to_vec(),
        ),
    ];
    let mut session = Session::open(&files, registry()).unwrap();
    session.run(0.002).unwrap();
    close(session.board.net_volts("VCC").unwrap(), 3.3 * 1_000.0 / 1_000.02, 2e-9);
    let snapshot = session.snapshot();
    assert_eq!(snapshot["console"][0]["text"], "opened\n");
    assert_eq!(session.describe()["parts"][1]["status"], "chip");
}

#[test]
fn design_from_touching_copper_runs_the_circuit() {
    let text = r#"(kicad_pcb
      (version 20241229)
      (layers (0 "F.Cu" signal))
      (net 0 "") (net 1 "5V") (net 2 "GND")
      (footprint "Simulation_SPICE:VDC" (layer "F.Cu") (at 0 0)
        (property "Reference" "V1" (at 0 0) (layer "F.SilkS"))
        (property "Value" "5V" (at 0 0) (layer "F.Fab"))
        (property "Symbol" "Simulation_SPICE:VDC" (at 0 0) (layer "F.Fab"))
        (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu") (net 1 "5V"))
        (pad "2" smd rect (at 10 10) (size 2 2) (layers "F.Cu") (net 2 "GND")))
      (footprint "Device:R" (layer "F.Cu") (at 0 0)
        (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
        (property "Value" "1k" (at 0 0) (layer "F.Fab"))
        (property "Symbol" "Device:R" (at 0 0) (layer "F.Fab"))
        (pad "1" smd rect (at 20 0) (size 2 2) (layers "F.Cu") (net 1 "5V"))
        (pad "2" smd rect (at 30 10) (size 2 2) (layers "F.Cu") (net 2 "GND")))
      (segment (start 0 0) (end 20 0) (width 0.5) (layer "F.Cu") (net 1))
      (segment (start 10 10) (end 30 10) (width 0.5) (layer "F.Cu") (net 2))
    )"#;
    let files = vec![("circuit.kicad_pcb".into(), text.as_bytes().to_vec())];
    let mut session = Session::open(&files, registry()).unwrap();
    session.run(0.000001).unwrap();
    close(session.board.net_volts("5V").unwrap(), 5.0 * 1000.0 / 1000.001, 2e-6);
    close(amps(&session.snapshot(), "R1"), 5.0 / 1000.001, 2e-9);
}

#[test]
fn ordinary_diode_uses_its_fitted_curve() {
    let mut side = Sidecar::default();
    side.parts.insert(
        "D1".into(),
        BTreeMap::from([("kind".into(), "diode".into()), ("f".into(), "0.6@10m".into())]),
    );
    let mut session = Session::new(
        Design::from_text("V1 2V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\nR1 100: VCC A\nD1 generic: A=A K=GND")
            .unwrap(),
        &side,
        registry(),
    )
    .unwrap();
    session.run(0.001).unwrap();
    let thermal = 1.380649e-23 / 1.602176634e-19 * 300.15;
    let emission = 1.8_f64;
    let saturation = 0.01 / (0.6 / (emission * thermal)).exp();
    let residual = |amps: f64| emission * thermal * (amps / saturation + 1.0).ln() + amps * 100.002 - 2.0;
    let (mut low, mut high) = (0.0, 0.02);
    for _ in 0..80 {
        let middle = (low + high) / 2.0;
        if residual(middle) > 0.0 {
            high = middle;
        } else {
            low = middle;
        }
    }
    close(amps(&session.snapshot(), "D1"), (low + high) / 2.0, 2e-7);
}

#[test]
fn scripted_pad_operations_and_loops() {
    let mut session = session(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=VCC 2=GND\n\
         U1 script: VDD=VCC GND=GND GPIO1=OUT GPIO2=SENSE\n\
         R1 1k: OUT GND\nR2 2k: VCC SENSE\nR3 2k: SENSE GND",
        &[(
            "U1",
            "od 1 0\nadc 2\nread 1\nloopstart\nout 1 1\nwait 1ms\nread 1\nod 1 1\nwait 1ms\nloop",
        )],
    );
    session.run(0.0042).unwrap();
    let snapshot = session.snapshot();
    let console = snapshot["console"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(console, ["adc2=1.650\n", "1=0\n", "1=1\n", "1=1\n"]);
    close(session.board.net_volts("OUT").unwrap(), 0.0, 1e-9);
}
