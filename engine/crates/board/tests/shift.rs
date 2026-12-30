//! 74HC165, clocked by a scripted controller over the real wires.

use board::{Design, Session, Sidecar};
use silicon::chip::Chip;
use std::collections::BTreeMap;

const POWER: &str = "V2 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                     U1 script: VDD=3V3 GND=GND IO2=PL IO3=CP IO4=CE IO5=Q IO6=NQ\n";

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    side.parts
        .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    Session::new(Design::from_text(&format!("{POWER}{parts}")).unwrap(), &side, &no_chips).unwrap()
}

fn log(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "U1");
    lines
        .map(|line| line.text.trim_end().split_once('=').unwrap().1)
        .collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let codes = session.board.findings.iter().map(|finding| finding.code);
    codes.filter(|code| *code != "console").collect()
}

/// Two in a chain: U2 holds 0b10100101, U3 before it 0b00001111.
fn chain() -> String {
    let inputs = |bits: u8| -> String {
        (0..8)
            .map(|bit| format!(" D{bit}={}", if bits >> bit & 1 != 0 { "3V3" } else { "GND" }))
            .collect()
    };
    format!(
        "U2 74HC165: VCC=3V3 GND=GND ~{{PL}}=PL CP=CP ~{{CE}}=CE DS=LINK Q7=Q ~{{Q7}}=NQ{}\n\
         U3 74HC165: VCC=3V3 GND=GND ~{{PL}}=PL CP=CP ~{{CE}}=CE DS=GND Q7=LINK{}",
        inputs(0b1010_0101),
        inputs(0b0000_1111)
    )
}

const CLOCK: &str = "out 3 1\nwait 1us\nout 3 0\nwait 1us\n";

#[test]
fn two_in_a_chain_give_sixteen_bits_highest_first() {
    let start = "out 3 0\nout 4 0\nout 2 0\nwait 1us\nout 2 1\nwait 1us\n";
    let script = format!("{start}{}", format!("read 5\n{CLOCK}").repeat(18));
    let mut session = session(&chain(), &script);
    session.run(0.01).unwrap();
    // After the sixteen bits comes what DS of the first one holds: zero.
    assert_eq!(log(&session), "101001010000111100");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn clock_enable_stops_the_clock_and_load_wins() {
    let start = "out 3 0\nout 4 0\nout 2 0\nwait 1us\nout 2 1\nwait 1us\nread 5\nread 6\n";
    // CE high: no edges get through, but raising it with CP low is an edge itself.
    let script = format!(
        "{start}{CLOCK}read 5\nout 4 1\nwait 1us\nread 5\n{CLOCK}{CLOCK}read 5\n\
         out 2 0\nwait 1us\nread 5\n{CLOCK}read 5\nread 6\n"
    );
    let mut session = session(&chain(), &script);
    session.run(0.01).unwrap();
    assert_eq!(log(&session), "10011110");
}

#[test]
fn an_open_clock_enable_is_found() {
    let parts = "U2 74HC165: VCC=3V3 GND=GND PL=PL CP=CP CE=- DS=GND Q7=Q";
    let session = session(parts, "out 2 1\nout 3 0\nwait 1ms");
    assert_eq!(codes(&session), ["input-open"]);
}

/// Pins that have only their numbers get their names from the rule.
#[test]
fn a_shift_register_with_numbered_pins_is_recognised() {
    let parts = "U2 74HC165: PL CP 3V3 GND GND GND - GND Q - GND GND GND GND CE 3V3";
    let script = "out 3 0\nout 4 0\nout 2 0\nwait 1us\nout 2 1\nwait 1us\nread 5\nout 3 1\nwait 1us\nread 5\n";
    let mut session = session(parts, script);
    session.run(0.01).unwrap();
    // D4 is high, D7 and D6 are not.
    assert_eq!(log(&session), "00");
    assert_eq!(session.states()["U2"]["register"], 0b0010_0000);
}

#[test]
fn the_hct_type_takes_3v3_signals_at_5_v() {
    let start = "out 3 0\nout 4 0\nout 2 0\nwait 1us\nout 2 1\nwait 1us\n";
    let script = format!("{start}{}", format!("read 5\n{CLOCK}").repeat(18));
    let five = |name: &str| {
        // The supply alone goes to 5 V; the output comes back over a divider.
        let chips = chain().replace("74HC165", name).replace("VCC=3V3", "VCC=5V");
        let chips = chips.replace(" Q7=Q ", " Q7=Q5 ");
        let more = "V3 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\nR1 1k: 1=Q5 2=Q\nR2 2k: 1=Q 2=GND";
        chips.replace(" ~{Q7}=NQ", "") + "\n" + more
    };
    let mut hct = session(&five("74HCT165"), &script);
    hct.run(0.3).unwrap();
    assert_eq!(log(&hct), "101001010000111100");
    assert!(codes(&hct).is_empty(), "{:?}", hct.board.findings);
    // The HC type wants 3.5 V for a high.
    let mut hc = session(&five("74HC165"), &script);
    hc.run(0.3).unwrap();
    assert!(codes(&hc).contains(&"weak-level"));
}
