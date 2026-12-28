use diagram::{Diagram, Net, Part, Pin, wokwi};
use std::collections::BTreeMap;

#[test]
fn led_and_resistor_on_esp32_match_the_project() {
    let result = wokwi(include_str!("fixtures/led-esp32.json")).unwrap();

    assert_eq!(
        result,
        Diagram {
            parts: vec![
                part("esp", "board-esp32-devkit-c-v4", &[]),
                part("led", "wokwi-led", &[("color", "red")]),
                part("res", "wokwi-resistor", &[("value", "220")]),
            ],
            nets: vec![
                net(&[("esp", "2"), ("res", "1")]),
                net(&[("esp", "GND.1"), ("led", "C")]),
                net(&[("led", "A"), ("res", "2")]),
            ],
        }
    );
}

#[test]
fn button_on_pico_matches_the_project() {
    let result = wokwi(include_str!("fixtures/button-pico.json")).unwrap();

    assert_eq!(
        result,
        Diagram {
            parts: vec![
                part("pico", "wokwi-pi-pico", &[]),
                part("button", "wokwi-pushbutton", &[("color", "green")]),
            ],
            nets: vec![
                net(&[("button", "1.l"), ("pico", "GP15")]),
                net(&[("button", "2.l"), ("pico", "GND.8")]),
            ],
        }
    );
}

#[test]
fn led_and_button_on_half_breadboard_match_the_project() {
    let result = wokwi(include_str!("fixtures/combined-half.json")).unwrap();

    assert_eq!(
        result,
        Diagram {
            parts: vec![
                part("esp", "board-esp32-devkit-c-v4", &[]),
                part("led", "wokwi-led", &[("color", "red")]),
                part("res", "wokwi-resistor", &[("value", "220")]),
                part("button", "wokwi-pushbutton", &[("color", "green")]),
            ],
            nets: vec![
                net(&[("button", "1.l"), ("esp", "4")]),
                net(&[("button", "2.l"), ("esp", "GND.2")]),
                net(&[("esp", "2"), ("led", "A")]),
                net(&[("esp", "GND.1"), ("res", "2")]),
                net(&[("led", "C"), ("res", "1")]),
            ],
        }
    );
}

fn part(id: &str, kind: &str, attributes: &[(&str, &str)]) -> Part {
    Part {
        id: id.to_owned(),
        kind: kind.to_owned(),
        attributes: attributes
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn net(pins: &[(&str, &str)]) -> Net {
    let mut pins: Vec<_> = pins
        .iter()
        .map(|(part, name)| Pin {
            part: (*part).to_owned(),
            pin: (*name).to_owned(),
        })
        .collect();
    pins.sort();
    Net { pins }
}
