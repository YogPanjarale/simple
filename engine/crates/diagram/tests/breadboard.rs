use diagram::{Diagram, Error, Net, Part, Pin, wokwi};
use std::collections::BTreeMap;

#[test]
fn joins_five_holes_in_one_half_column_and_removes_the_board() {
    let result = wokwi(
        r#"{"parts":[{"id":"bb","type":"wokwi-breadboard-half"},
            {"id":"a","type":"kind"},{"id":"b","type":"kind"}],
            "connections":[["a:1","bb:12t.a"],["b:1","bb:12t.e"]]}"#,
    )
    .unwrap();

    assert_eq!(
        result,
        Diagram {
            parts: vec![part("a"), part("b")],
            nets: vec![Net {
                pins: vec![pin("a", "1"), pin("b", "1")],
            }],
        }
    );
}

#[test]
fn keeps_column_halves_and_rails_separate() {
    let result = wokwi(
        r#"{"parts":[{"id":"bb","type":"wokwi-breadboard"},
            {"id":"a","type":"kind"},{"id":"a2","type":"kind"},
            {"id":"b","type":"kind"},{"id":"b2","type":"kind"},
            {"id":"c","type":"kind"},{"id":"c2","type":"kind"},
            {"id":"d","type":"kind"},{"id":"d2","type":"kind"}],
            "connections":[["a:1","bb:3t.e"],["a2:1","bb:3t.a"],
                ["b:1","bb:3b.f"],["b2:1","bb:3b.j"],
                ["c:1","bb:tp.1"],["c2:1","bb:tp.50"],
                ["d:1","bb:tn.1"],["d2:1","bb:tn.50"]]}"#,
    )
    .unwrap();

    assert_eq!(
        result.nets,
        vec![
            net(&[("a", "1"), ("a2", "1")]),
            net(&[("b", "1"), ("b2", "1")]),
            net(&[("c", "1"), ("c2", "1")]),
            net(&[("d", "1"), ("d2", "1")]),
        ]
    );
}

#[test]
fn joins_each_rail_along_its_length() {
    let result = wokwi(
        r#"{"parts":[{"id":"bb","type":"wokwi-breadboard-half"},
            {"id":"a","type":"kind"},{"id":"b","type":"kind"}],
            "connections":[["a:1","bb:tp.1"],["b:1","bb:tp.25"]]}"#,
    )
    .unwrap();

    assert_eq!(result.nets, vec![net(&[("a", "1"), ("b", "1")])]);
}

#[test]
fn rejects_holes_that_do_not_exist() {
    let result = wokwi(
        r#"{"parts":[{"id":"bb","type":"wokwi-breadboard-mini"},
            {"id":"a","type":"kind"}],
            "connections":[["a:1","bb:18t.a"]]}"#,
    );

    assert_eq!(result, Err(Error::BadPin("18t.a".to_owned())));
}

#[test]
fn mini_boards_have_no_rails() {
    let result = wokwi(
        r#"{"parts":[{"id":"bb","type":"wokwi-breadboard-mini"},
            {"id":"a","type":"kind"}],
            "connections":[["a:1","bb:tp.1"]]}"#,
    );

    assert_eq!(result, Err(Error::BadPin("tp.1".to_owned())));
}

fn pin(part: &str, name: &str) -> Pin {
    Pin {
        part: part.to_owned(),
        pin: name.to_owned(),
    }
}

fn part(id: &str) -> Part {
    Part {
        id: id.to_owned(),
        kind: "kind".to_owned(),
        attributes: BTreeMap::new(),
    }
}

fn net(pins: &[(&str, &str)]) -> Net {
    Net {
        pins: pins.iter().map(|(part, name)| pin(part, name)).collect(),
    }
}
