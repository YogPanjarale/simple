//! Several boards in one project and the cables between them.

use board::{Session, chips};
use serde_json::{Value, json};

const SOURCE: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=OUT 2=GND\nJ1 Conn: OUT GND";
const LOAD: &str = "R1 10: IN GND\nJ1 Conn: IN GND";

fn files(project: &Value, boards: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![("project.json".to_string(), project.to_string().into_bytes())];
    files.extend(
        boards
            .iter()
            .map(|(name, text)| (format!("{name}.txt"), text.as_bytes().to_vec())),
    );
    files
}

fn project(cables: Value) -> Value {
    json!({ "boards": { "a": "a.txt", "b": "b.txt" }, "cables": cables })
}

fn open(project: &Value) -> Result<Session, String> {
    Session::open(&files(project, &[("a", SOURCE), ("b", LOAD)]), &chips::registry)
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap()
}

/// Ohm of one wire with its two contacts: the diameter of AWG 24 is 0.127 mm * 92^(12/39)
/// = 0.5106 mm (ASTM B258), of annealed copper with 0.017241 ohm mm2/m (IEC 60028), and
/// 0.01 ohm for each contact.
fn ohms(metres: f64) -> f64 {
    let d = 0.127 * 92f64.powf(12.0 / 39.0);
    metres * 0.017241 / (std::f64::consts::PI * d * d / 4.0) + 0.02
}

#[test]
fn the_far_end_and_the_far_ground_follow_from_length_gauge_and_current() {
    let cable = json!([{ "id": "W1", "from": "a.J1", "to": "b.J1", "length": 10, "awg": 24 }]);
    let mut session = open(&project(cable)).unwrap();
    session.run(1e-3).unwrap();
    let wire = ohms(10.0);
    let amps = 3.3 / (10.0 + 2.0 * wire);
    // The load sees what is left after both wires.
    let across = volts(&session, "b.IN") - volts(&session, "b.GND");
    assert!((across - 10.0 * amps).abs() < 1e-3, "{across} {}", 10.0 * amps);
    // Its ground stands above the other by what the return wire takes.
    let shift = volts(&session, "b.GND") - volts(&session, "a.GND");
    assert!((shift - wire * amps).abs() < 1e-4, "{shift} {}", wire * amps);
    let shown = session.states()["W1"].clone();
    assert!((shown["ohm"].as_f64().unwrap() - wire).abs() < 1e-6, "{shown}");
    assert!((shown["amps"].as_f64().unwrap() - amps).abs() < 1e-4, "{shown}");
}

#[test]
fn boards_without_a_cable_stay_apart() {
    let mut session = open(&project(Value::Null)).unwrap();
    session.run(1e-3).unwrap();
    assert!((volts(&session, "a.OUT") - 3.3).abs() < 1e-3);
    assert!(volts(&session, "b.IN").abs() < 1e-6);
    assert!(volts(&session, "b.GND").abs() < 1e-6);
}

#[test]
fn a_wrong_name_is_named() {
    let cable = |from: &str, to: &str| json!([{ "id": "W1", "from": from, "to": to, "ohm": 0.1 }]);
    let error = |project: Value| open(&project).err().expect("an error");
    assert_eq!(
        error(project(cable("a.J1", "b.J9"))),
        "cable W1: there is no connector b.J9"
    );
    assert_eq!(
        error(project(cable("a.J1", "c.J1"))),
        "cable W1: there is no board c (in c.J1)"
    );
    let mut pins = project(cable("a.J1", "b.J1"));
    pins["cables"][0]["pins"] = json!({ "1": "7" });
    assert_eq!(error(pins), "cable W1: b.J1 has no pin 7");
    let mut part = project(Value::Null);
    part["parts"] = json!({ "b.J9": { "kind": "source" } });
    assert_eq!(error(part), "project file: there is no part b.J9");
    let mut firmware = project(Value::Null);
    firmware["firmware"] = json!({ "b.U1": "x.elf" });
    assert_eq!(error(firmware), "project file: there is no part b.U1");
    let mut file = project(Value::Null);
    file["boards"]["b"] = "c.txt".into();
    assert_eq!(error(file), "board b: there is no file c.txt");
}

/// One node of a CAN bus: a scripted chip, its transceiver, the far end's resistor.
const NODE: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 script: 3V3=3V3 GND=GND IO4=T IO5=R
U2 SN65HVD230: D=T R=R VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
R1 120: H L
J1 Conn: H L GND";

#[test]
fn frames_cross_from_one_board_to_the_other() {
    let mut project = project(json!([{ "from": "a.J1", "to": "b.J1", "length": 2, "awg": 24 }]));
    project["parts"] = json!({
        "a.U1": { "script": "canon 4 5 500k\nwait 1ms\ncan 123 11 22\nwait 5ms" },
        "b.U1": { "script": "canon 4 5 500k\nwait 5ms" },
    });
    let mut session = Session::open(&files(&project, &[("a", NODE), ("b", NODE)]), &chips::registry).unwrap();
    session.run(4e-3).unwrap();
    let log = |part: &str| -> Vec<String> {
        let lines = session.board.console.iter().filter(|line| line.part == part);
        lines.map(|line| line.text.trim_end().to_string()).collect()
    };
    assert_eq!(log("a.U1"), ["can sent"]);
    assert_eq!(log("b.U1"), ["can rx 123 [11, 22]"]);
}

/// A header without a supply pin is where somebody plugged a serial adapter.
#[test]
fn a_header_listens_as_a_terminal() {
    let sender =
        "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nU1 script: 3V3=3V3 GND=GND IO4=TXD\nJ1 Conn: TXD GND";
    let project = json!({ "boards": { "a": "a.txt" }, "parts": {
        "a.U1": { "script": "uarton 4 115200\nwait 1ms\nuart 4 115200 hello\nwait 5ms" },
        "a.J1": { "kind": "terminal", "pins": { "1": "RXD", "2": "GND" } },
    } });
    let mut session = Session::open(&files(&project, &[("a", sender)]), &chips::registry).unwrap();
    session.run(5e-3).unwrap();
    let lines = session.board.console.iter().filter(|line| line.part == "a.J1");
    assert_eq!(lines.map(|line| line.text.as_str()).collect::<String>(), "hello");
    // The page offers no line to type into then.
    assert_eq!(session.states()["a.J1"]["listens"], json!(true));
    let typed = session.command(&json!({ "do": "send", "part": "a.J1", "text": "x" }));
    assert!(typed.unwrap_err().contains("only listens"));
}
