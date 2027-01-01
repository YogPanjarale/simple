//! An ATmega328P on a board of its own, with the pin names of its KiCad symbol.

use board::{Design, Session, Sidecar};
use serde_json::json;

const BOARD: &str = "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND
U1 ATmega328P-AU: VCC=5V AVCC=5V GND=GND AREF=AREF ~{RESET}/PC6=RESET XTAL1/PB6=X1 XTAL2/PB7=X2 PB5=LED PD0=RX PD1=TX
C1 100nF: AREF GND
R1 10k: 5V RESET
SW1 PTS645: 1=RESET 2=GND
R2 330: LED A
D1 LED: A=A K=GND
U2 CP2102N: RXD=TX TXD=RX GND=GND VDD=5V";

fn open(program: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .entry("U2".into())
        .or_default()
        .insert("baud".into(), "9600".into());
    let mut session = Session::new(Design::from_text(BOARD).unwrap(), &side, &board::chips::registry).unwrap();
    let path = format!("{}/../avr/fixtures/{program}.elf", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(path).unwrap();
    let answer = session.update_firmware(None, &[(format!("{program}.elf"), bytes)]);
    assert_eq!(answer["ok"], true, "{answer}");
    session
}

fn lit(session: &mut Session) -> bool {
    session.states()["D1"]["amps"].as_f64().unwrap() > 1e-3
}

#[test]
fn the_led_blinks_and_the_reset_button_stops_it() {
    let mut session = open("blink");
    let seen: Vec<bool> = (0..4)
        .map(|_| {
            session.run(0.5).unwrap();
            lit(&mut session)
        })
        .collect();
    assert_eq!(seen, [false, true, false, true], "{:#?}", session.board.findings);
    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.2).unwrap();
    assert!(!lit(&mut session));
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    session.run(0.7).unwrap();
    assert!(lit(&mut session));
}

#[test]
fn what_the_program_prints_reaches_the_terminal() {
    let mut session = open("serial");
    session.run(0.2).unwrap();
    let said: String = session.board.console.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(said, "ATmega328P\n", "{:#?}", session.board.findings);
}
