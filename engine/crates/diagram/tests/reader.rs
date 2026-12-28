use diagram::{Diagram, Error, Net, Part, Pin, wokwi};
use std::collections::BTreeMap;

#[test]
fn reads_parts_attributes_and_wire_endpoints() {
    let result = wokwi(
        r#"{
            "version": 1,
            "parts": [
                {"id": "a", "type": "wokwi-led", "attrs": {"color": "red"}, "left": 3},
                {"id": "b", "type": "wokwi-resistor"}
            ],
            "connections": [["b:1", "a:A", "green", ["h5"], {"ignored": true}]],
            "other": true
        }"#,
    )
    .unwrap();

    assert_eq!(
        result,
        Diagram {
            parts: vec![
                Part {
                    id: "a".to_owned(),
                    kind: "wokwi-led".to_owned(),
                    attributes: BTreeMap::from([("color".to_owned(), "red".to_owned())]),
                },
                Part {
                    id: "b".to_owned(),
                    kind: "wokwi-resistor".to_owned(),
                    attributes: BTreeMap::new(),
                },
            ],
            nets: vec![Net {
                pins: vec![
                    Pin {
                        part: "a".to_owned(),
                        pin: "A".to_owned(),
                    },
                    Pin {
                        part: "b".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            }],
        }
    );
}

#[test]
fn reports_the_name_of_an_unknown_connection_part() {
    let result = wokwi(
        r#"{"parts":[{"id":"known","type":"part"}],
            "connections":[["missing:1","known:2","",[]]]}"#,
    );

    assert_eq!(result, Err(Error::UnknownPart("missing".to_owned())));
}

#[test]
fn reports_duplicate_part_ids() {
    let result = wokwi(
        r#"{"parts":[{"id":"same","type":"one"},{"id":"same","type":"two"}],
            "connections":[]}"#,
    );

    assert_eq!(result, Err(Error::TwiceTheSameId("same".to_owned())));
}

#[test]
fn reports_malformed_pin_endpoints() {
    let result = wokwi(
        r#"{"parts":[{"id":"known","type":"part"}],
            "connections":[["known","known:2","",[]]]}"#,
    );

    assert_eq!(result, Err(Error::BadPin("known".to_owned())));
}

#[test]
fn converts_number_and_boolean_attributes_to_text() {
    let result = wokwi(
        r#"{"parts":[{"id":"part","type":"kind","attrs":{"value":1000,"enabled":true}}],
            "connections":[]}"#,
    )
    .unwrap();

    assert_eq!(result.parts[0].attributes["value"], "1000");
    assert_eq!(result.parts[0].attributes["enabled"], "true");
}

#[test]
fn accepts_connections_with_only_the_two_endpoints() {
    let result = wokwi(
        r#"{"parts":[{"id":"a","type":"kind"},{"id":"b","type":"kind"}],
            "connections":[["a:1","b:2"]]}"#,
    )
    .unwrap();

    assert_eq!(
        result.nets,
        vec![Net {
            pins: vec![pin("a", "1"), pin("b", "2")]
        }]
    );
}

#[test]
fn rejects_an_empty_part_name() {
    let result = wokwi(
        r#"{"parts":[{"id":"known","type":"part"}],
            "connections":[[":1","known:2"]]}"#,
    );

    assert_eq!(result, Err(Error::BadPin(":1".to_owned())));
}

#[test]
fn rejects_an_empty_pin_name() {
    let result = wokwi(
        r#"{"parts":[{"id":"known","type":"part"}],
            "connections":[["known:","known:2"]]}"#,
    );

    assert_eq!(result, Err(Error::BadPin("known:".to_owned())));
}

#[test]
fn joins_a_chain() {
    let result = wiring(&[("a:1", "b:1"), ("b:1", "c:1"), ("c:1", "d:1")]);

    assert_eq!(
        result.nets,
        vec![net(&[("a", "1"), ("b", "1"), ("c", "1"), ("d", "1")])]
    );
}

#[test]
fn joins_a_star() {
    let result = wiring(&[("hub:1", "a:1"), ("hub:1", "b:1"), ("hub:1", "c:1")]);

    assert_eq!(
        result.nets,
        vec![net(&[("a", "1"), ("b", "1"), ("c", "1"), ("hub", "1")])]
    );
}

#[test]
fn joins_a_ring() {
    let result = wiring(&[("a:1", "b:1"), ("b:1", "c:1"), ("c:1", "a:1")]);

    assert_eq!(result.nets, vec![net(&[("a", "1"), ("b", "1"), ("c", "1")])]);
}

#[test]
fn keeps_separate_nets_in_pin_order() {
    let result = wiring(&[("c:1", "d:1"), ("a:1", "b:1")]);

    assert_eq!(
        result.nets,
        vec![net(&[("a", "1"), ("b", "1")]), net(&[("c", "1"), ("d", "1")])]
    );
}

#[test]
fn counts_the_same_wire_once() {
    let result = wiring(&[("b:1", "a:1"), ("a:1", "b:1")]);

    assert_eq!(result.nets, vec![net(&[("a", "1"), ("b", "1")])]);
}

fn pin(part: &str, pin: &str) -> Pin {
    Pin {
        part: part.to_owned(),
        pin: pin.to_owned(),
    }
}

fn net(pins: &[(&str, &str)]) -> Net {
    let mut pins = pins
        .iter()
        .map(|(part, pin_name)| pin(part, pin_name))
        .collect::<Vec<_>>();
    pins.sort();
    Net { pins }
}

fn wiring(wires: &[(&str, &str)]) -> Diagram {
    let connections = wires
        .iter()
        .map(|(left, right)| vec![serde_json::json!(left), serde_json::json!(right)])
        .collect::<Vec<_>>();
    let parts = ["a", "b", "c", "d", "hub"]
        .into_iter()
        .map(|id| serde_json::json!({"id": id, "type": "kind"}))
        .collect::<Vec<_>>();
    let text = serde_json::json!({"parts": parts, "connections": connections}).to_string();
    wokwi(&text).unwrap()
}
