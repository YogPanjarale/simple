//! Probes: what they show, what they read from a bus, and that they change nothing.

use board::{Design, Registry, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;
use std::collections::BTreeMap;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(text: &str, script: &str) -> Session {
    let mut side = Sidecar::default();
    if !script.is_empty() {
        side.parts
            .insert("U1".into(), BTreeMap::from([("script".into(), script.into())]));
    }
    let registry: Registry<'static> = &no_chips;
    Session::new(Design::from_text(text).unwrap(), &side, registry).unwrap()
}

fn ask(session: &mut Session, command: Value) -> Value {
    session.command(&command).unwrap()
}

fn near(value: &Value, wanted: f64, share: f64) {
    let value = value.as_f64().unwrap();
    assert!(
        (value - wanted).abs() <= share * wanted.abs(),
        "{value} instead of {wanted}"
    );
}

const CHIP: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
U1 script: VDD=3V3 GND=GND IO1=A IO2=B IO3=C IO4=D\n";

/// The scripted chip begins after a millisecond, needs 10 ns for a pin and 1 us for a loop.
const PERIOD: f64 = 1.00102e-3;

#[test]
fn a_square_wave_is_measured() {
    let mut board = session(CHIP, "loopstart\nout 1 1\nwait 250us\nout 1 0\nwait 750us\nloop");
    ask(&mut board, json!({"do": "probe", "nets": ["A"]}));
    board.run(0.02).unwrap();
    let look = ask(&mut board, json!({"do": "look", "seconds": 0.01, "columns": 100}));
    let track = &look["tracks"][0];
    near(&track["measure"]["hertz"], 1.0 / PERIOD, 1e-6);
    near(&track["measure"]["duty"], 250.01e-6 / PERIOD, 1e-6);
    near(&track["measure"]["max"], 3.3, 0.02);
    near(&track["measure"]["mean"], 3.3 / 4.0, 0.02);
    assert_eq!(track["spans"].as_array().unwrap().len(), 100);

    let trigger = json!({"net": "A", "level": 1.6, "rising": false});
    let look = ask(
        &mut board,
        json!({"do": "look", "seconds": 0.004, "columns": 40, "trigger": trigger}),
    );
    let hit = look["trigger"].as_f64().unwrap();
    let periods = (hit - 1.25001e-3) / PERIOD;
    assert!((periods - periods.round()).abs() < 1e-6, "{hit}");
    // At a quarter of the picture.
    near(&json!(hit - look["from"].as_f64().unwrap()), 0.001, 1e-6);
    let spans = look["tracks"][0]["spans"].as_array().unwrap();
    assert!(
        spans[8][0].as_f64().unwrap() > 3.0 && spans[11][1].as_f64().unwrap() < 0.1,
        "{spans:?}"
    );
}

#[test]
fn a_capacitor_charges_on_its_curve() {
    let text = format!("{CHIP}R1 10k: A X\nC1 1u: X GND");
    let mut board = session(&text, "out 1 0\nwait 5ms\nout 1 1");
    ask(&mut board, json!({"do": "probe", "nets": ["X"]}));
    board.run(0.036).unwrap();
    let look = ask(&mut board, json!({"do": "look", "seconds": 0.03, "columns": 30}));
    let spans = look["tracks"][0]["spans"].as_array().unwrap();
    // R C is 10 ms: 1 - e^-1 of the way after one, 1 - e^-2 after two.
    for (column, part) in [(10, 1.0f64), (20, 2.0)] {
        near(&spans[column][0], 3.3 * (1.0 - (-part).exp()), 0.01);
    }
}

#[test]
fn listening_changes_nothing() {
    let text = format!("{CHIP}R1 10k: A X\nC1 100n: X GND\nD1 LED Color=red: A=B K=GND");
    let script = "loopstart\nout 1 1\nwait 300us\nadc 3\nout 1 0\nout 2 1\nwait 200us\nout 2 0\nloop";
    let run = |listens: bool| {
        let mut board = session(&text, script);
        if listens {
            ask(&mut board, json!({"do": "probe", "nets": ["A", "B", "X"]}));
        }
        let mut seen = Vec::new();
        for _ in 0..20 {
            board.run(0.0007).unwrap();
            seen.push(board.snapshot());
        }
        (seen, board.board.work())
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn i2c_is_read() {
    let text = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
        U1 script: VDD=3V3 GND=GND IO8=SDA IO9=SCL\nR1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n\
        U2 24LC256: VCC=3V3 GND=GND SCL=SCL SDA=SDA A0=GND A1=GND A2=GND WP=GND";
    let script = "od 8 1\nod 9 1\nwait 1ms\ni2c 9 8 400k 50 w 00 10 a5\nwait 10ms\ni2c 9 8 400k 50 w 00 10 r 1\n\
        wait 1ms\ni2c 9 8 400k 33 w 01\nwait 1ms";
    let mut board = session(text, script);
    ask(&mut board, json!({"do": "probe", "nets": ["SDA", "SCL"]}));
    board.run(0.02).unwrap();
    let bus = json!({"kind": "i2c", "sda": "SDA", "scl": "SCL"});
    let answer = ask(&mut board, json!({"do": "listen", "bus": bus}));
    let short: Vec<_> = answer["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            json!([
                m["address"],
                m["read"],
                m["bytes"],
                m["answered"],
                m["trouble"],
                m["open"]
            ])
        })
        .collect();
    let wanted = [
        json!([0x50, false, [0, 0x10, 0xa5], [true, true, true, true], null, false]),
        json!([0x50, false, [0, 0x10], [true, true, true], null, false]),
        // The last byte that is read is not answered: that is how reading ends.
        json!([0x50, true, [0xa5], [true, false], null, false]),
        json!([0x33, false, [], [false], null, false]),
    ];
    assert_eq!(short, wanted);
}

#[test]
fn spi_is_read_in_every_mode() {
    for mode in 0..4 {
        let script = format!(
            "out 4 1\nout 1 {}\nwait 1ms\nout 4 0\nspi 1 2 3 {mode} 1M 9f 01 80\nout 4 1\nwait 1ms",
            mode / 2
        );
        // What goes out comes back.
        let mut board = session(&format!("{CHIP}R1 10: B C"), &script);
        ask(&mut board, json!({"do": "probe", "nets": ["A", "B", "C", "D"]}));
        board.run(0.003).unwrap();
        for select in [json!("D"), Value::Null] {
            let bus = json!({"kind": "spi", "clock": "A", "out": "B", "back": "C", "select": select, "mode": mode});
            let answer = ask(&mut board, json!({"do": "listen", "bus": bus}));
            let messages = answer["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 1, "mode {mode}: {answer}");
            assert_eq!(messages[0]["bytes"], json!([0x9f, 1, 0x80]), "mode {mode}");
            assert_eq!(messages[0]["back"], json!([0x9f, 1, 0x80]), "mode {mode}");
            assert_eq!(messages[0]["trouble"], Value::Null);
        }
    }
}

#[test]
fn serial_finds_its_speed() {
    let mut board = session(
        CHIP,
        "out 1 1\nwait 1ms\nuart 1 115200 Hello\\n\nwait 1ms\nuart 1 115200 U",
    );
    ask(&mut board, json!({"do": "probe", "nets": ["A"]}));
    board.run(0.01).unwrap();
    let answer = ask(
        &mut board,
        json!({"do": "listen", "bus": {"kind": "serial", "line": "A"}}),
    );
    assert_eq!(answer["about"]["baud"], 115_200);
    let bytes: Vec<_> = answer["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["bytes"].clone())
        .collect();
    assert_eq!(bytes, [json!(b"Hello\n"), json!(b"U")]);
    let wrong = json!({"kind": "serial", "line": "A", "baud": 57600});
    let answer = ask(&mut board, json!({"do": "listen", "bus": wrong}));
    let troubles = answer["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| !m["trouble"].is_null())
        .count();
    assert!(troubles > 0, "{answer}");
}

#[test]
fn it_can_be_saved_and_probes_can_move() {
    let mut board = session(CHIP, "out 1 0\nout 2 0\nwait 1ms\nout 1 1\nwait 1ms\nout 1 0\nout 2 1");
    ask(&mut board, json!({"do": "probe", "nets": ["A"]}));
    board.run(0.0015).unwrap();
    ask(&mut board, json!({"do": "probe", "nets": ["B", "A"]}));
    board.run(0.0015).unwrap();
    let text = ask(&mut board, json!({"do": "vcd"}));
    let text = text.as_str().unwrap();
    assert!(text.contains("$var wire 1 ! B $end\n$var wire 1 \" A $end"), "{text}");
    assert!(
        text.contains("\n0\"\n") && text.contains("\n#2000020000\n1\"\n") && text.ends_with("#3000000000\n"),
        "{text}"
    );
    for (command, says) in [
        (json!({"do": "probe", "nets": ["nowhere"]}), "no net called nowhere"),
        (json!({"do": "look", "seconds": 0}), "above zero"),
        (
            json!({"do": "listen", "bus": {"kind": "serial", "line": "C"}}),
            "no probe on C",
        ),
    ] {
        assert!(board.command(&command).unwrap_err().contains(says));
    }
}

#[test]
fn a_part_says_which_of_its_limits_are_watched() {
    let session = session(
        "V1 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND\n\
         D1 1N4148: K=GND A=A\n\
         R1 1k: 1=5V 2=A\n\
         J1 Conn_01x02: 1=A 2=GND\n",
        "",
    );
    let describe = session.describe();
    let checks = |id: &str| {
        let part = describe["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["id"] == id);
        part.unwrap()["checks"].clone()
    };
    let diode = checks("D1");
    let diode = diode.as_array().unwrap();
    assert!(diode.iter().any(|check| check["unit"] == "A"), "{diode:?}");
    assert!(
        diode
            .iter()
            .any(|check| check["unit"] == "V" && check["reverse"] == true),
        "{diode:?}"
    );
    for check in diode {
        assert!(check["most"].as_f64().unwrap() > 0.0, "{check}");
        assert!(!check["source"].as_str().unwrap().is_empty(), "{check}");
    }
    // A socket has no limits here, and that is said by saying nothing.
    assert_eq!(checks("J1"), Value::Null);
}
