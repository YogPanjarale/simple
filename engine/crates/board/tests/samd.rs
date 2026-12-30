//! A SAMD21 on a board of its own, with the pin names of its KiCad symbol.

use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::elf;

const BOARD: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 ATSAMD21G18A-AU: VDDANA=3V3 VDDIO=3V3 VDDIN=3V3 VDDCORE=CORE GND=GND GNDANA=GND ~{RESET}=RESET PA02=LIGHT PA17=LED PA08=SDA PA09=SCL
C1 1uF: CORE GND
SW1 PTS645: 1=RESET 2=GND
R1 1k: LIGHT 3V3
R2 330: 3V3 A
D1 LED: A=A K=LED
R3 4.7k: SDA 3V3
R4 4.7k: SCL 3V3";

#[test]
fn the_reset_button_stops_the_chip() {
    let mut session = Session::new(
        Design::from_text(BOARD).unwrap(),
        &Sidecar::default(),
        &board::chips::registry,
    )
    .unwrap();
    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../studio/projects/xiaolight/xiaolight.elf"
    );
    session
        .board
        .load("U1", &elf::elf(&std::fs::read(program).unwrap()).unwrap())
        .unwrap();
    let led = |session: &mut Session| session.states()["D1"]["amps"].as_f64().unwrap();
    session.run(0.1).unwrap();
    // A high reading is darkness, and the LED lights.
    assert!(
        led(&mut session) > 1e-3,
        "{:#?} {}",
        session.board.findings,
        session.states()
    );
    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.05).unwrap();
    assert!(led(&mut session) < 1e-6);
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    session.run(0.1).unwrap();
    assert!(led(&mut session) > 1e-3);
}
