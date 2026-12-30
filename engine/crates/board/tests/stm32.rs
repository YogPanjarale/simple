//! An STM32 on a board of its own, with the pin names of its datasheet.

use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::elf;

fn session(boot: &str) -> Session {
    let text = format!(
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
         U1 STM32F103C8T6: VBAT=3V3 VDD=3V3 VDDA=3V3 VSS=GND VSSA=GND NRST=NRST BOOT0={boot} PA0=KNOB PA8=LED PA9=TX PB12=BUTTON\n\
         C1 100nF: NRST GND\n\
         SW1 PTS645: 1=NRST 2=GND\n\
         R1 10k: 3V3 KNOB\n\
         R3 330: LED A\n\
         D1 LED: A=A K=GND"
    );
    let mut session = Session::new(
        Design::from_text(&text).unwrap(),
        &Sidecar::default(),
        &board::chips::registry,
    )
    .unwrap();
    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../studio/projects/bluepill/bluepill.elf"
    );
    session
        .board
        .load("U1", &elf::elf(&std::fs::read(program).unwrap()).unwrap())
        .unwrap();
    session
}

fn found(session: &Session, code: &str) -> usize {
    session
        .board
        .findings
        .iter()
        .filter(|finding| finding.code == code)
        .count()
}

/// The knob is at its end, so the LED gets all of the current.
fn led(session: &mut Session) -> f64 {
    session.states()["D1"]["amps"].as_f64().unwrap()
}

#[test]
fn the_reset_button_stops_the_chip() {
    let mut session = session("GND");
    session.run(0.2).unwrap();
    let working = led(&mut session);
    assert!(working > 3e-3, "{working}");
    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.05).unwrap();
    assert!(led(&mut session) < 1e-6);
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    session.run(0.1).unwrap();
    assert!(led(&mut session) > working / 2.0);
    assert_eq!(found(&session, "boot-mode"), 0);
}

#[test]
fn boot0_high_is_reported() {
    let mut session = session("3V3");
    session.run(0.05).unwrap();
    assert_eq!(found(&session, "boot-mode"), 1, "{:#?}", session.board.findings);
}
