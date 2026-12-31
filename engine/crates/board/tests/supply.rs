//! Supplies with a current limit: a bench supply, USB and a power adapter.

use board::{Registry, Session};
use serde_json::{Value, json};
use silicon::chip::Chip;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

/// A supply on the net `IN` with a load of this many ohms.
fn open(supply: Value, ohms: f64) -> Result<Session, String> {
    let board = format!("R1 {ohms}: IN GND");
    let mut power = supply;
    power["net"] = json!("IN");
    let settings = json!({"board": "board.txt", "power": [power]});
    let files = vec![
        ("board.txt".into(), board.into_bytes()),
        ("project.json".into(), settings.to_string().into_bytes()),
    ];
    let registry: Registry = &no_chips;
    Session::open(&files, registry)
}

/// Volts at the load and the state of the supply, 0.1 s later.
fn run(session: &mut Session) -> (f64, Value) {
    session.run(0.1).unwrap();
    (
        session.board.net_volts("IN").unwrap(),
        session.snapshot()["parts"]["PS1"].clone(),
    )
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "{actual} is not {expected}");
}

/// Whether the supply was found at its limit.
fn found(session: &Session) -> bool {
    session
        .board
        .findings
        .iter()
        .any(|finding| finding.code == "supply-limit")
}

fn set(session: &mut Session, action: &str, value: f64) -> Result<Value, String> {
    session.command(&json!({"part": "PS1", "do": action, "value": value}))
}

#[test]
fn a_bench_supply_holds_its_voltage_below_the_limit_and_its_current_at_it() {
    let mut session = open(json!({"type": "bench", "volts": 5, "amps": 0.5}), 20.0).unwrap();
    let (volts, state) = run(&mut session);
    close(volts, 5.0, 0.01);
    close(state["amps"].as_f64().unwrap(), 0.25, 0.001);
    assert_eq!(state["limiting"], false);
    assert!(!found(&session));

    // The limit goes down below what the load takes.
    set(&mut session, "limit", 0.1).unwrap();
    let (volts, state) = run(&mut session);
    close(volts, 2.0, 0.01);
    close(state["amps"].as_f64().unwrap(), 0.1, 0.001);
    assert_eq!(state["limiting"], true);
    assert!(found(&session));

    set(&mut session, "limit", 1.0).unwrap();
    set(&mut session, "volts", 12.0).unwrap();
    close(run(&mut session).0, 12.0, 0.02);
    set(&mut session, "off", 0.0).unwrap();
    let (volts, state) = run(&mut session);
    close(volts, 0.0, 0.001);
    close(state["amps"].as_f64().unwrap(), 0.0, 1e-6);
    assert!(set(&mut session, "limit", 0.0).is_err());
}

#[test]
fn a_laptop_gives_half_an_ampere_and_the_other_supplies_more() {
    // 2.5 ohms take 2 A from 5 V.
    let volts = |supply: Value| run(&mut open(supply, 2.5).unwrap()).0;
    close(volts(json!({"type": "laptop", "volts": 5})), 1.25, 0.02);
    close(volts(json!({"type": "laptop", "volts": 5, "amps": 0.9})), 2.25, 0.02);
    close(volts(json!({"type": "usb", "volts": 5})), 5.0 * 2.5 / 2.55, 0.02);
    close(volts(json!({"type": "adapter", "volts": 5})), 5.0 * 2.5 / 2.55, 0.02);
    // 0.5 ohms would take 10 A.
    let volts = |supply: Value| run(&mut open(supply, 0.5).unwrap()).0;
    close(volts(json!({"type": "adapter", "volts": 5})), 2.5, 0.02);
    close(volts(json!({"type": "usb", "volts": 5})), 5.0 * 0.5 / 0.55, 0.02);
}

#[test]
fn a_supply_that_cannot_be_is_refused() {
    let wrong = |supply: Value| open(supply, 20.0).err().unwrap_or_default();
    assert!(wrong(json!({"type": "solar", "volts": 5})).contains("bench, laptop, usb or adapter"));
    assert!(wrong(json!({"type": "bench", "volts": 5, "id": "R1"})).contains("a part with this name"));
}

/// Diodes take almost nothing at first and then very much: the loop must not swing.
#[test]
fn the_current_stays_at_the_limit_with_leds_and_a_capacitor() {
    let board = "D1 RED Rating=2V_20mA Symbol=Device:LED: A=IN K=GND\nC1 100uF: IN GND";
    let settings = json!({"board": "board.txt", "power": [{"net": "IN", "type": "bench", "volts": 5, "amps": 0.02}]});
    let files = vec![
        ("board.txt".into(), board.as_bytes().to_vec()),
        ("project.json".into(), settings.to_string().into_bytes()),
    ];
    let mut session = Session::open(&files, &no_chips).unwrap();
    session.run(0.3).unwrap();
    for _ in 0..20 {
        let (volts, state) = run(&mut session);
        close(volts, 2.0, 0.1);
        close(state["amps"].as_f64().unwrap(), 0.02, 0.0005);
    }
}
