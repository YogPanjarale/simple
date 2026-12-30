//! SPICE models as part rules: `fixtures/models.lib` against ngspice 46, and what is refused.

use board::spice::{Converted, convert};
use board::{Design, Session, Sidecar};
use silicon::chip::Chip;

const MODELS: &str = include_str!("../fixtures/models.lib");

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// Volts at the net X of a board whose parts have the models of the file.
fn volts(circuit: &str) -> f64 {
    let side = Sidecar {
        rules: convert(MODELS).rules,
        ..Sidecar::default()
    };
    let mut session = Session::new(Design::from_text(circuit).unwrap(), &side, &no_chips).unwrap();
    session.run(0.01).unwrap();
    session.board.net_volts("X").unwrap()
}

fn supply(volts: u32) -> String {
    format!("V1 {volts}V Symbol=Simulation_SPICE:VDC Sim.Params=r=1e-6: 1=IN 2=GND\n")
}

/// The answers of ngspice to `.op` with the same models.
#[test]
fn circuits_like_ngspice() {
    let circuits = [
        (5, "R1 330: IN X\nD1 DTEST: A=X K=GND", 0.70779138),
        (12, "R1 1k: IN X\nD1 DTEST: A=GND K=X", 6.052937214),
        (5, "R1 47k: IN B\nR2 220: IN X\nQ1 QTEST: C=X B=B E=GND", 1.02831021),
        (5, "R1 47k: B GND\nR2 220: X GND\nQ1 QPTEST: C=X B=B E=IN", 3.656374694),
        (
            5,
            "R1 10: IN X\nR2 10k: IN G\nR3 20k: G GND\nQ1 MTEST: D=X G=G S=GND",
            0.9875483474,
        ),
        (
            12,
            "R1 4: X GND\nR2 10k: G GND\nR3 5k: G IN\nQ1 PTEST: D=X G=G S=IN",
            11.24004922,
        ),
        (12, "R1 100k: IN B\nR2 24: IN X\nU1 PAIR: 1=X 2=B 3=GND", 11.92360958),
        // The same part with the names of its pins.
        (12, "R1 100k: IN B\nR2 24: IN X\nU1 PAIR: E=GND C=X B=B", 11.92360958),
    ];
    for (supplied, circuit, expected) in circuits {
        let found = volts(&(supply(supplied) + circuit));
        assert!(
            (found - expected).abs() < 1e-4,
            "{circuit}\n{found} instead of {expected}"
        );
    }
}

fn notes(converted: &Converted) -> String {
    let notes = converted.notes.iter().map(|(line, what)| format!("{line}: {what}\n"));
    notes.collect()
}

#[test]
fn what_does_not_fit_is_named() {
    let converted = convert(
        ".model FAR NMOS(LEVEL=3 VTO=1)\n\
         .model JF NJF(VTO=-2)\n\
         .subckt AMP in out\n\
         R1 in 0 1meg\n\
         .ends\n\
         .subckt GAIN a b\n\
         R1 a b 1meg\n\
         E1 b a a b\n\
         + 1000\n\
         .ends\n\
         .subckt LOOP a b\n\
         X1 a b LOOP\n\
         .ends\n\
         .model D1 D(IS={2*x})\n\
         .model D2 D(IS=1n EG=1.11 TT=4n)\n\
         .include other.lib\n",
    );
    assert_eq!(converted.names, ["D2"]);
    assert_eq!(
        notes(&converted),
        "1: FAR: MOSFET model of level 3, only level 1 and VDMOS fit\n\
         2: JF: a model of type NJF has no counterpart here\n\
         4: AMP: left out: R1 uses the ground of the whole circuit, which is no pin of it\n\
         8: GAIN: left out: E1: an element of type E has no counterpart here\n\
         12: LOOP: left out: subcircuits more than 10 deep\n\
         14: D1: IS is not a number: {2*x}\n\
         15: D2: not used: EG TT\n\
         16: .include is not used\n"
    );
}

#[test]
fn any_text_is_read_without_a_crash() {
    for text in [
        "",
        "+",
        ".model",
        ".model X",
        ".subckt",
        ".subckt A b",
        ".ends",
        "X",
        ".subckt A b\nX\nR\nV1\nQ1 a\n.ends",
        ".model é D(IS=µ)",
        ".model a D(IS==)",
        ".model a D(IS=-1)",
        ".subckt A é\nRé é b 1µ\n.ends",
        ".subckt A b c\nM1 b c c c Z W=0\nV1 b c -\n.ends",
    ] {
        let converted = convert(text);
        // What comes out can be read again.
        let side = Sidecar {
            rules: converted.rules,
            ..Sidecar::default()
        };
        let design = Design::from_text("R1 1k: IN GND").unwrap();
        assert!(Session::new(design, &side, &no_chips).is_ok(), "{text}");
    }
}

/// A SPICE file among the files of a project is enough.
#[test]
fn a_project_with_a_model_file() {
    let board = supply(5) + "R1 330: IN X\nD1 DTEST: A=X K=GND";
    let files = [
        ("board.txt".to_string(), board.into_bytes()),
        ("parts/Models.LIB".to_string(), MODELS.into()),
    ];
    let mut session = Session::open(&files, &no_chips).unwrap();
    session.run(0.01).unwrap();
    assert!((session.board.net_volts("X").unwrap() - 0.70779138).abs() < 1e-4);
    assert_eq!(session.board.notes[0], "parts/Models.LIB, line 2: DTEST: not used: CJO");
}
