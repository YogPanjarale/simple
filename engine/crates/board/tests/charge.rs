//! Lithium cell, charger and protection as on the common TP4056 module.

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

/// 1 A charger, 100 ohm and 100 nF at the protection chip, 1 kohm to its
/// current sense, both transistors in the negative lead.
fn module(cell: &str, extra: &str) -> String {
    format!(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND
C1 10uF: 5V GND
U1 TP4056: TEMP=GND PROG=PROG GND=GND VCC=5V BAT=B+ STDBY=FULL CHRG=BUSY CE=5V
R1 1.2k: PROG GND
R2 1k: 5V BUSY
R3 1k: 5V FULL
C2 10uF: B+ GND
BT1 LiPo Symbol=Device:Battery_Cell Sim.Params={cell}: +=B+ -=B-
U2 DW01A: OD=OD CS=CS OC=OC TD=NC VCC=VC GND=B-
R4 100: B+ VC
C3 100nF: VC B-
R5 1k: CS GND
U3 FS8205A: S1=B- G1=OD S2=GND G2=OC D=MID
{extra}"
    )
}

fn state(session: &Session, part: &str) -> Value {
    session.states()[part].clone()
}

fn number(session: &Session, part: &str, name: &str) -> f64 {
    state(session, part)[name].as_f64().unwrap()
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

fn act(session: &mut Session, part: &str, name: &str, value: Value) {
    session
        .command(&json!({"part": part, "do": name, "value": value}))
        .unwrap();
}

fn codes(session: &Session) -> Vec<&'static str> {
    session.board.findings.iter().map(|finding| finding.code).collect()
}

/// 1200 V / 1.2 kohm asks for 1 A. Later the chip gets so hot that it gives a
/// little less, which is what these modules are known for.
#[test]
fn charges_with_what_the_resistor_says() {
    let mut session = board(&module("mah=2000,soc=0.5", ""));
    session.run(0.4).unwrap();
    let amps = number(&session, "BT1", "amps");
    assert!((amps + 1.0).abs() < 0.01, "{amps} A");
    assert_eq!(state(&session, "U1")["phase"], "charging");
    // PROG shows the current: 1 V for all of it.
    assert!((volts(&session, "PROG") - 1.0).abs() < 0.01);
    assert!(volts(&session, "BUSY") < 0.4 && volts(&session, "FULL") > 4.5);
    // The supply gives what the cell gets, and little more for the chip and an LED resistor.
    let supply = number(&session, "V1", "amps");
    assert!((supply - 1.0).abs() < 0.015, "{supply} A");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    session.run(8.1).unwrap();
    assert!(number(&session, "BT1", "amps") > -1.0 && number(&session, "U1", "temp") < 145.0);
}

/// Constant voltage, end at a tenth of the current, and no start before the
/// cell has dropped to 4.05 V. A small cell makes it quick.
#[test]
fn stops_when_full() {
    let mut session = board(&module("mah=10,soc=0.9,esr=0.1", ""));
    session.run(1.0).unwrap();
    let across = volts(&session, "B+") - volts(&session, "B-");
    assert!((across - 4.2).abs() < 0.08, "constant voltage: {across}");
    session.run(12.0).unwrap();
    assert_eq!(state(&session, "U1")["phase"], "full");
    assert!((number(&session, "BT1", "soc") - 1.0).abs() < 0.03);
    assert!(volts(&session, "FULL") < 0.4 && volts(&session, "BUSY") > 4.5);
    assert!(number(&session, "BT1", "amps").abs() < 1e-3);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    act(&mut session, "BT1", "soc", json!(0.6));
    session.run(0.1).unwrap();
    assert_eq!(state(&session, "U1")["phase"], "charging");
}

#[test]
fn empty_cell_gets_a_tenth() {
    let mut session = board(&module("mah=2000,soc=0.01", ""));
    session.run(0.4).unwrap();
    assert_eq!(state(&session, "U1")["phase"], "trickle");
    let amps = number(&session, "BT1", "amps");
    assert!((amps + 0.1).abs() < 0.01, "{amps}");
}

/// A load on a nearly empty cell: cut off at 2.4 V and back when the charger
/// lifts it. The cell itself is not damaged.
#[test]
fn protection_cuts_an_empty_cell_off() {
    let load = "SW1 PTS645 Symbol=Switch:SW_Push: 1=B+ 2=L\nR9 15: L GND";
    let mut session = board(&module("mah=10,soc=0.03,esr=0.3", load));
    act(&mut session, "V1", "unplug", json!(null));
    session.run(0.2).unwrap();
    act(&mut session, "SW1", "press", json!(null));
    session.run(8.0).unwrap();
    let guard = state(&session, "U2");
    assert_eq!(
        (&guard["discharge"], &guard["why"]),
        (&json!(false), &json!("empty")),
        "{guard}"
    );
    assert!(volts(&session, "B+").abs() < 0.3, "the board is off");
    assert!(codes(&session).contains(&"protection-empty"));
    assert!(!codes(&session).contains(&"cell-deep-discharge"));
    act(&mut session, "SW1", "release", json!(null));
    act(&mut session, "V1", "plug", json!(null));
    session.run(4.0).unwrap();
    assert_eq!(state(&session, "U2")["discharge"], json!(true));
}

/// Two amperes are nothing special, a short circuit is off within a
/// millisecond and the board comes back once it is gone.
#[test]
fn protection_against_short_circuits() {
    let load = "SW1 PTS645 Symbol=Switch:SW_Push: 1=B+ 2=L\nR9 0.05: L GND\n\
                SW2 PTS645 Symbol=Switch:SW_Push: 1=B+ 2=K\nR8 2: K GND";
    let mut session = board(&module("mah=2000,soc=0.8", load));
    act(&mut session, "V1", "unplug", json!(null));
    session.run(0.1).unwrap();
    act(&mut session, "SW2", "press", json!(null));
    session.run(0.2).unwrap();
    assert_eq!(state(&session, "U2")["discharge"], json!(true));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    act(&mut session, "SW1", "press", json!(null));
    session.run(0.03).unwrap();
    assert_eq!(state(&session, "U2")["discharge"], json!(false));
    assert!(codes(&session).contains(&"protection-current"));
    session.run(0.2).unwrap();
    assert_eq!(
        state(&session, "U2")["discharge"],
        json!(false),
        "the short is still there"
    );
    act(&mut session, "SW1", "release", json!(null));
    act(&mut session, "SW2", "release", json!(null));
    // CS falls only as fast as 20 kohm charge the board's 10 uF.
    session.run(0.2).unwrap();
    assert_eq!(state(&session, "U2")["discharge"], json!(false));
    session.run(1.0).unwrap();
    assert!(volts(&session, "B+") > 3.8, "{} V", volts(&session, "B+"));
}

/// Without the transistors the same load empties the cell for good.
#[test]
fn bare_cell_is_ruined() {
    let run = |soc: &str| {
        let mut session = board(&format!(
            "BT1 LiPo Symbol=Device:Battery_Cell Sim.Params=mah=5,soc={soc},esr=0.3: +=B -=GND\nR9 15: B GND"
        ));
        session.run(3.0).unwrap();
        codes(&session)
    };
    assert_eq!(run("0.02"), ["cell-deep-discharge"]);
    assert!(run("0.5").is_empty());
}

/// A supply of 4.6 V straight at the cell; the charger stops at 4.2 V.
#[test]
fn only_a_charger_knows_when_to_stop() {
    let mut session = board(
        "V1 4.6V Symbol=Simulation_SPICE:VDC: 1=IN 2=GND\nR1 1: IN B\n\
         BT1 LiPo Symbol=Device:Battery_Cell Sim.Params=mah=5,soc=0.97: +=B -=GND",
    );
    session.run(6.0).unwrap();
    assert_eq!(codes(&session), ["cell-overcharge"]);
}

/// The end of the charge cannot come when the charger is wrong: 4.5 V instead
/// of 4.2 V. The protection cuts off at 4.3 V, and the right charger never
/// gets there (`stops_when_full`).
#[test]
fn protection_ends_a_wrong_charge() {
    let mut session = board(&module("mah=10,soc=0.95", "").replace("U1 TP4056:", "U1 TP4056 Sim.Params=v=4.5:"));
    session.run(10.0).unwrap();
    assert!(
        codes(&session).contains(&"protection-overcharge"),
        "{:?}",
        codes(&session)
    );
    assert_eq!(state(&session, "U2")["charge"], json!(false));
    assert!(number(&session, "BT1", "amps").abs() < 1e-3);
}

/// PROG follows the measured current with the second look at the latest,
/// although CE starts the charger again and again.
#[test]
fn current_is_measured_at_every_look() {
    let text = module("mah=2000,soc=0.5", "V2 5V Symbol=Simulation_SPICE:VDC: 1=CEN 2=GND").replace("CE=5V", "CE=CEN");
    let mut session = board(&text);
    session.run(0.1).unwrap();
    for _ in 0..10 {
        act(&mut session, "V2", "volts", json!(0.0));
        session.run(0.032).unwrap();
        assert_eq!(state(&session, "U1")["phase"], "off");
        act(&mut session, "V2", "volts", json!(5.0));
        session.run(0.0175).unwrap();
        assert!(volts(&session, "PROG") > 0.7, "{} V", volts(&session, "PROG"));
        session.run(0.0295).unwrap();
    }
}

/// One look at an open PROG pin proves nothing: it may fall on the moment the
/// supply comes or a contact bounces.
#[test]
fn open_program_pin_needs_two_looks() {
    let text = module(
        "mah=2000,soc=0.5",
        "SW1 PTS645 Symbol=Switch:SW_Push Sim.Params=bounce=0: 1=PROG 2=PR",
    )
    .replace("PROG GND\n", "PR GND\n");
    let mut session = board(&text);
    act(&mut session, "SW1", "press", json!(null));
    session.run(0.053).unwrap();
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    act(&mut session, "SW1", "release", json!(null));
    session.run(0.004).unwrap();
    act(&mut session, "SW1", "press", json!(null));
    session.run(0.1).unwrap();
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    act(&mut session, "SW1", "release", json!(null));
    session.run(0.03).unwrap();
    assert_eq!(codes(&session), ["charge-program-open"]);
}

/// The same circuit as one part, with pads that have only numbers as on a
/// board. Its pins B+ and B- once both lost their sign and shorted the cell.
#[test]
fn the_module_as_one_part() {
    let mut session = board(
        "U1 TP4056_USBC_Module: 3=OUT 4=B+ 5=B- 6=GND\n\
         BT1 LiPo Symbol=Device:Battery_Cell Sim.Params=mah=2000,soc=0.5: +=B+ -=B-\n\
         R9 100: OUT GND",
    );
    session.run(0.2).unwrap();
    let out = volts(&session, "OUT");
    assert!((3.6..3.8).contains(&out), "{out}");
    assert!((number(&session, "BT1", "amps") - out / 100.0).abs() < 1e-3);
    assert_eq!(session.describe()["parts"][0]["status"], "module");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
    act(&mut session, "U1.USB", "plug", json!(null));
    session.run(0.4).unwrap();
    assert_eq!(state(&session, "U1.CHG")["phase"], "charging");
    assert!(number(&session, "BT1", "amps") < -0.9);
    assert!(number(&session, "U1.RED", "light") > 0.05 && number(&session, "U1.BLUE", "light") < 1e-3);
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}
