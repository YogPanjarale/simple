//! The sensors say which values a person can set on them, and take each by its name.

use board::{Design, Session, Sidecar};
use serde_json::{Value, json};
use silicon::chip::Chip;

fn no_chips(_name: &str) -> Option<Box<dyn Chip>> {
    None
}

fn session(parts: &str) -> Session {
    let power = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\nR1 4.7k: 3V3 SDA\nR2 4.7k: 3V3 SCL\n";
    let design = Design::from_text(&format!("{power}{parts}")).unwrap();
    let mut session = Session::new(design, &Sidecar::default(), &no_chips).unwrap();
    session.run(0.001).unwrap();
    session
}

/// Name, unit, least, most and present value of each control of a part.
fn controls(session: &Session, part: &str) -> Vec<(String, String, f64, f64, f64)> {
    let states = session.states();
    let list = states[part]["controls"].as_array().cloned().unwrap_or_default();
    list.iter()
        .map(|control| {
            let text = |key: &str| control[key].as_str().unwrap().to_string();
            let number = |key: &str| control[key].as_f64().unwrap();
            assert!(number("step") > 0.0 && !text("label").is_empty());
            (text("do"), text("unit"), number("min"), number("max"), number("value"))
        })
        .collect()
}

fn set(session: &mut Session, part: &str, name: &str, value: f64) {
    let command: Value = json!({"part": part, "do": name, "value": value});
    session.command(&command).unwrap();
}

/// Every control takes both of its ends and then has that value.
fn takes_its_range(session: &mut Session, part: &str) {
    for (name, _, min, max, _) in controls(session, part) {
        for value in [min, max] {
            set(session, part, &name, value);
            let now = controls(session, part).into_iter().find(|control| control.0 == name);
            assert_eq!(now.unwrap().4, value, "{part} {name}");
        }
    }
}

fn row(name: &str, unit: &str, min: f64, max: f64, value: f64) -> (String, String, f64, f64, f64) {
    (name.into(), unit.into(), min, max, value)
}

#[test]
fn a_bme280_has_three_controls_and_a_bmp280_two() {
    let pins = "VDD=3V3 VDDIO=3V3 GND=GND SCK=SCL SDI=SDA SDO=GND CSB=3V3";
    let mut bme = session(&format!("U2 BME280: {pins}"));
    assert_eq!(
        controls(&bme, "U2"),
        [
            row("temperature", "°C", -40.0, 85.0, 25.0),
            row("pressure", "Pa", 30_000.0, 110_000.0, 101_325.0),
            row("humidity", "%", 0.0, 100.0, 50.0),
        ]
    );
    takes_its_range(&mut bme, "U2");
    let bmp = session(&format!("U2 BMP280: {pins}"));
    let names: Vec<_> = controls(&bmp, "U2").into_iter().map(|control| control.0).collect();
    assert_eq!(names, ["temperature", "pressure"]);
}

#[test]
fn an_mpu6050_has_its_axes_and_temperature() {
    let mut board = session("U3 MPU-6050: VDD=3V3 VLOGIC=3V3 GND=GND SCL=SCL SDA=SDA AD0=GND");
    let all = controls(&board, "U3");
    assert_eq!(all.len(), 7);
    assert_eq!(all[2], row("accelZ", "g", -2.0, 2.0, 1.0));
    assert_eq!(all[3], row("rotationX", "°/s", -250.0, 250.0, 0.0));
    assert_eq!(all[6], row("temp", "°C", -40.0, 85.0, 24.0));
    takes_its_range(&mut board, "U3");
}

#[test]
fn a_thermistor_and_a_ds18b20_have_a_temperature() {
    let mut board = session(
        "R3 10k: 3V3 SENSE\nTH1 10k Symbol=Device:Thermistor_NTC: SENSE GND\nU4 DS18B20: VDD=3V3 GND=GND DQ=SDA",
    );
    assert_eq!(controls(&board, "TH1"), [row("temp", "°C", -40.0, 125.0, 25.0)]);
    assert_eq!(controls(&board, "U4")[0].2, -55.0);
    takes_its_range(&mut board, "U4");
    set(&mut board, "TH1", "temp", 60.0);
    assert_eq!(controls(&board, "TH1")[0].4, 60.0);
    assert!(board.board.net_volts("SENSE").unwrap() < 1.0);
    // A resistor has a state and nothing to set.
    assert!(controls(&board, "R3").is_empty());
}
