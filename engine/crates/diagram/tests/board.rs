//! Every translated kind: the text that is written, and the board that opens from it.

use board::{Session, Status};
use diagram::{Imported, to_board, wokwi};
use serde_json::json;
use silicon::elf;

const ESP: &str = r#"{"id":"esp","type":"board-esp32-c3-devkitm-1"}"#;

fn import(parts: &str, wires: &str) -> Result<Imported, Vec<String>> {
    to_board(&wokwi(&format!(r#"{{"parts":[{parts}],"connections":[{wires}]}}"#)).unwrap())
}

/// One part beside an ESP32-C3.
fn with_c3(part: &str, wires: &str) -> Imported {
    import(&format!("{ESP},{part}"), wires).unwrap()
}

fn line<'a>(imported: &'a Imported, name: &str) -> &'a str {
    let mut lines = imported.board.lines();
    let start = format!("{name} ");
    lines
        .find(|line| line.starts_with(&start))
        .unwrap_or_else(|| panic!("no {name} in\n{}", imported.board))
}

fn open(imported: &Imported) -> Session {
    let files = [
        ("board.txt".to_owned(), imported.board.clone().into_bytes()),
        ("project.json".to_owned(), imported.settings.to_string().into_bytes()),
    ];
    let session = Session::open(&files, &board::chips::registry).unwrap();
    for (part, placed) in session.board.design.parts.iter().zip(&session.board.placed) {
        assert!(
            !matches!(placed.status, Status::Missing(_)),
            "{}: {:?}",
            part.id,
            placed.status
        );
    }
    session
}

fn volts(session: &Session, net: &str) -> f64 {
    session.board.net_volts(net).unwrap_or_else(|| panic!("no net {net}"))
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance, "{actual}, expected {expected}");
}

#[test]
fn led_and_resistor_light_from_the_supply() {
    let imported = with_c3(
        r#"{"id":"led1","type":"wokwi-led","attrs":{"color":"green"}},
           {"id":"r1","type":"wokwi-resistor","attrs":{"value":"220"}}"#,
        r#"["esp:3V3.1","r1:1","red",[]],["r1:2","led1:A","red",[]],["led1:C","esp:GND.3","black",[]]"#,
    );
    assert_eq!(line(&imported, "r1"), "r1 220 Symbol=Device:R: 1=3V3 2=led1-A");
    assert_eq!(line(&imported, "led1"), "led1 green Symbol=Device:LED: A=led1-A K=GND");
    let mut session = open(&imported);
    session.run(0.001).unwrap();
    let state = &session.states()["led1"];
    assert_eq!(state["color"], "green");
    // 3.3 V less the drop of the LED, about 2.1 V at this current, over 220 ohm.
    close(state["amps"].as_f64().unwrap(), (3.3 - 2.1) / 220.0, 1e-3);
}

#[test]
fn resistor_values_as_the_diagram_writes_them() {
    for (text, ohms) in [("220", 220.0), ("4.7k", 4700.0), ("1M", 1e6), ("10k", 1e4), ("0", 1e-3)] {
        let part = format!(r#"{{"id":"r1","type":"wokwi-resistor","attrs":{{"value":"{text}"}}}}"#);
        let imported = with_c3(&part, "");
        let value = imported.settings["parts"]["r1"]["value"].as_str().unwrap();
        assert_eq!(value.parse::<f64>().unwrap(), ohms, "{text}");
        assert_eq!(line(&imported, "r1").split(": ").nth(1), Some("1=- 2=-"));
        open(&imported);
    }
    let part = r#"{"id":"r1","type":"wokwi-resistor","attrs":{"value":"many"}}"#;
    let problems = import(&format!("{ESP},{part}"), "").unwrap_err();
    assert_eq!(
        problems,
        ["r1 (wokwi-resistor): the value \"many\" is not a resistance"]
    );
}

#[test]
fn button_joins_its_pins_in_pairs() {
    let imported = with_c3(
        r#"{"id":"btn","type":"wokwi-pushbutton","attrs":{"bounce":"0"}},{"id":"r1","type":"wokwi-resistor"}"#,
        r#"["btn:1.l","esp:3V3.1","",[]],["btn:2.r","esp:6","",[]],["btn:2.l","r1:1","",[]],["r1:2","esp:GND.1","",[]]"#,
    );
    assert_eq!(
        line(&imported, "btn"),
        "btn button Symbol=Switch:SW_Push: 1=3V3 2=GPIO6"
    );
    assert_eq!(line(&imported, "r1"), "r1 1000 Symbol=Device:R: 1=GPIO6 2=GND");
    let mut session = open(&imported);
    session.run(0.001).unwrap();
    close(volts(&session, "GPIO6"), 0.0, 1e-3);
    session.command(&json!({"part": "btn", "do": "press"})).unwrap();
    session.run(0.001).unwrap();
    close(volts(&session, "GPIO6"), 3.3, 1e-2);
}

#[test]
fn potentiometer_starts_at_its_value_and_turns() {
    let imported = with_c3(
        r#"{"id":"p1","type":"wokwi-potentiometer","attrs":{"value":"256"}}"#,
        r#"["p1:GND","esp:GND.1","",[]],["p1:VCC","esp:3V3.1","",[]],["p1:SIG","esp:2","",[]]"#,
    );
    assert_eq!(
        line(&imported, "p1"),
        "p1 10k Symbol=Device:R_Potentiometer: 1=GND 2=GPIO2 3=3V3"
    );
    let mut session = open(&imported);
    session.run(0.001).unwrap();
    close(volts(&session, "GPIO2"), 3.3 * 256.0 / 1023.0, 0.01);
    session
        .command(&json!({"part": "p1", "do": "turn", "value": 0.75}))
        .unwrap();
    session.run(0.001).unwrap();
    close(volts(&session, "GPIO2"), 3.3 * 0.75, 0.01);
}

#[test]
fn displays_get_their_address_and_the_resistors_of_the_module() {
    let imported = with_c3(
        r#"{"id":"oled","type":"board-ssd1306","attrs":{"i2cAddress":"0x3d"}}"#,
        r#"["oled:GND","esp:GND.1","",[]],["oled:VCC","esp:3V3.1","",[]],["oled:SCL","esp:5","",[]],["oled:SDA","esp:4","",[]]"#,
    );
    assert_eq!(
        line(&imported, "oled"),
        "oled SSD1306 Symbol=Display:SSD1306: GND=GND VCC=3V3 SCL=GPIO5 SDA=GPIO4"
    );
    assert_eq!(
        line(&imported, "oled-SCL"),
        "oled-SCL 4.7k Symbol=Device:R: 1=3V3 2=GPIO5"
    );
    assert_eq!(imported.settings["parts"]["oled"]["addr"], "0x3d");
    let mut session = open(&imported);
    session.run(0.001).unwrap();
    assert_eq!(session.states()["oled"]["kind"], "display");
    close(volts(&session, "GPIO4"), 3.3, 0.01);
    let codes: Vec<_> = session
        .board
        .findings
        .iter()
        .map(|finding| finding.code.to_string())
        .collect();
    assert!(!codes.iter().any(|code| code == "i2c-no-pullup"), "{codes:?}");

    let imported = with_c3(
        r#"{"id":"oled","type":"wokwi-ssd1306"}"#,
        r#"["oled:GND","esp:GND.1","",[]],["oled:VIN","esp:3V3.1","",[]],["oled:CLK","esp:5","",[]],["oled:DATA","esp:4","",[]]"#,
    );
    assert_eq!(
        line(&imported, "oled"),
        "oled SSD1306 Symbol=Display:SSD1306: GND=GND VCC=3V3 SCL=GPIO5 SDA=GPIO4"
    );
    open(&imported);
}

#[test]
fn temperature_sensor_starts_at_its_temperature() {
    let imported = with_c3(
        r#"{"id":"temp1","type":"wokwi-ds18b20","attrs":{"temperature":"-7.5"}}"#,
        r#"["temp1:GND","esp:GND.1","",[]],["temp1:VCC","esp:3V3.1","",[]],["temp1:DQ","esp:4","",[]]"#,
    );
    assert_eq!(
        line(&imported, "temp1"),
        "temp1 DS18B20 Symbol=Sensor_Temperature:DS18B20: GND=GND DQ=GPIO4 VCC=3V3"
    );
    let start = imported.settings["start"].as_array().unwrap();
    assert_eq!(start, &[json!({"part": "temp1", "do": "temp", "value": -7.5})]);
    let mut session = open(&imported);
    session.command(&start[0]).unwrap();
    assert_eq!(session.states()["temp1"]["temp"], -7.5);
}

#[test]
fn servo_distance_climate_and_keypad_are_simulated() {
    let imported = with_c3(
        r#"{"id":"servo1","type":"wokwi-servo"},
           {"id":"far1","type":"wokwi-hc-sr04","attrs":{"distance":"42"}},
           {"id":"dht1","type":"wokwi-dht22","attrs":{"temperature":"-3.5","humidity":"61"}},
           {"id":"keys1","type":"wokwi-membrane-keypad","attrs":{"columns":"3"}}"#,
        r#"["servo1:GND","esp:GND.1","",[]],["servo1:V+","esp:5V.1","",[]],["servo1:PWM","esp:4","",[]],
           ["far1:VCC","esp:5V.1","",[]],["far1:GND","esp:GND.1","",[]],["far1:TRIG","esp:5","",[]],["far1:ECHO","esp:6","",[]],
           ["dht1:VCC","esp:3V3.1","",[]],["dht1:SDA","esp:7","",[]],["dht1:GND","esp:GND.1","",[]],
           ["keys1:R1","esp:0","",[]],["keys1:C3","esp:1","",[]]"#,
    );
    assert_eq!(
        line(&imported, "servo1"),
        "servo1 SG90 Symbol=Motor:Motor_Servo: PWM=GPIO4 VCC=5V GND=GND"
    );
    let mut session = open(&imported);
    for start in imported.settings["start"].as_array().unwrap() {
        session.command(start).unwrap();
    }
    session
        .command(&json!({"part": "keys1", "do": "press", "value": "3"}))
        .unwrap();
    let states = session.states();
    assert_eq!(states["servo1"]["kind"], "servo");
    assert_eq!(states["far1"]["distance"], 42.0);
    assert_eq!(
        (&states["dht1"]["temp"], &states["dht1"]["humidity"]),
        (&json!(-3.5), &json!(61.0))
    );
    assert_eq!(states["keys1"]["held"], "3");
}

#[test]
fn text_displays_with_both_kinds_of_pins() {
    let imported = with_c3(
        r#"{"id":"lcd1","type":"wokwi-lcd1602","attrs":{"pins":"i2c"}},{"id":"lcd2","type":"wokwi-lcd2004"}"#,
        r#"["lcd1:GND","esp:GND.1","",[]],["lcd1:VCC","esp:5V.1","",[]],["lcd1:SDA","esp:4","",[]],["lcd1:SCL","esp:5","",[]],
           ["lcd2:VSS","esp:GND.1","",[]],["lcd2:VDD","esp:5V.1","",[]],["lcd2:RS","esp:6","",[]],["lcd2:E","esp:7","",[]]"#,
    );
    assert_eq!(
        line(&imported, "lcd1"),
        "lcd1 LCD1602 Symbol=Display_Character:HD44780: GND=GND VCC=5V SDA=GPIO4 SCL=GPIO5"
    );
    let states = open(&imported).states();
    assert_eq!(states["lcd1"]["lines"].as_array().unwrap().len(), 2);
    assert_eq!(states["lcd2"]["lines"][3], " ".repeat(20));
}

/// Their models are not in this copy of the board crate yet, so only the text is looked at.
#[test]
fn switch_buzzer_and_neopixel_are_written_for_their_models() {
    let imported = with_c3(
        r#"{"id":"sw1","type":"wokwi-slide-switch","attrs":{"value":"1"}},
           {"id":"bz1","type":"wokwi-buzzer"},{"id":"rgb1","type":"wokwi-neopixel"}"#,
        r#"["sw1:2","esp:6","",[]],["sw1:1","esp:3V3.1","",[]],["sw1:3","esp:GND.1","",[]],
           ["bz1:1","esp:GND.2","",[]],["bz1:2","esp:7","",[]],
           ["rgb1:VDD","esp:5V.1","",[]],["rgb1:VSS","esp:GND.2","",[]],["rgb1:DIN","esp:10","",[]]"#,
    );
    assert_eq!(
        line(&imported, "sw1"),
        "sw1 slide Symbol=Switch:SW_SPDT: 1=3V3 2=GPIO6 3=GND"
    );
    assert_eq!(
        imported.settings["parts"]["sw1"],
        json!({"kind": "selector", "rest": "23"})
    );
    assert_eq!(line(&imported, "bz1"), "bz1 piezo Symbol=Device:Buzzer: 1=GND 2=GPIO7");
    assert_eq!(
        imported.settings["parts"]["bz1"],
        json!({"kind": "buzzer", "type": "piezo"})
    );
    assert_eq!(
        line(&imported, "rgb1"),
        "rgb1 WS2812B Symbol=LED:WS2812B: VDD=5V DOUT=- VSS=GND DIN=GPIO10"
    );
    assert_eq!(
        line(&imported, "supply-5V"),
        "supply-5V 5V Symbol=Simulation_SPICE:VDC: 1=5V 2=GND"
    );
}

#[test]
fn a_breadboard_only_connects() {
    let diagram = wokwi(include_str!("fixtures/combined-half.json")).unwrap();
    let imported = to_board(&diagram).unwrap();
    assert_eq!(line(&imported, "led"), "led red Symbol=Device:LED: A=GPIO2 K=led-C");
    assert_eq!(line(&imported, "res"), "res 220 Symbol=Device:R: 1=led-C 2=GND");
    assert_eq!(
        line(&imported, "button"),
        "button button Symbol=Switch:SW_Push: 1=GPIO4 2=GND"
    );
    assert!(!imported.board.contains("bb"));
    assert!(imported.missing.is_empty());
    open(&imported);
}

#[test]
fn every_esp32_board_says_hello_to_the_serial_monitor() {
    for (kind, chip, program) in [
        ("board-esp32-devkit-c-v4", "esp32", "esp32"),
        ("wokwi-esp32-devkit-v1", "esp32", "esp32"),
        ("board-esp32-s3-devkitc-1", "esp32s3", "s3"),
        ("board-esp32-c3-devkitm-1", "esp32c3", "c3"),
        ("board-esp32-c6-devkitc-1", "esp32c6", "c6"),
    ] {
        let part = format!(r#"{{"id":"esp","type":"{kind}"}}"#);
        let tx = if kind.contains("v1") { "TX0" } else { "TX" };
        let wires = format!(r#"["esp:{tx}","$serialMonitor:RX","",[]],["esp:RX","$serialMonitor:TX","",[]]"#)
            .replace("esp:RX", if kind.contains("v1") { "esp:RX0" } else { "esp:RX" });
        let imported = import(&part, &wires).unwrap();
        assert_eq!((imported.controller.as_str(), imported.chip.as_str()), ("esp", chip));
        let mut session = open(&imported);
        let path = format!("{}/../esp/fixtures/hello-{program}.bin", env!("CARGO_MANIFEST_DIR"));
        let image = elf::raw(&std::fs::read(path).unwrap(), 0);
        session.board.load("esp", &image).unwrap();
        session.run(1.0).unwrap();
        let text = shown(&session);
        assert!(text.contains("Hello world!"), "{kind}: {text}");
        let codes: Vec<_> = session.board.findings.iter().map(|finding| finding.code).collect();
        assert!(!codes.contains(&"uart-baud"), "{kind}: {codes:?}");
    }
}

fn shown(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "monitor");
    lines.map(|line| line.text.as_str()).collect()
}

/// The program of the Pico SDK sends back every character, one higher.
#[test]
fn text_typed_into_the_monitor_reaches_the_program() {
    if !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf")).is_file() {
        eprintln!("skipped: the RP2040 boot ROM is not installed");
        return;
    }
    let wires = r#"["pico:GP0","$serialMonitor:RX","",[]],["pico:GP1","$serialMonitor:TX","",[]]"#;
    let imported = import(r#"{"id":"pico","type":"wokwi-pi-pico"}"#, wires).unwrap();
    let mut session = open(&imported);
    let program = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rp2/fixtures/uart_advanced.elf"
    ))
    .unwrap();
    session.board.load("pico", &elf::elf(&program).unwrap()).unwrap();
    session.run(0.2).unwrap();
    let before = shown(&session);
    session
        .command(&json!({"part": "monitor", "do": "send", "text": "HAL"}))
        .unwrap();
    session.run(0.1).unwrap();
    let after = shown(&session);
    assert_eq!(&after[before.len()..], "IBM", "{after}");
}

#[test]
fn a_pico_blinks_the_led_on_its_board() {
    if !std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf")).is_file() {
        eprintln!("skipped: the RP2040 boot ROM is not installed");
        return;
    }
    let imported = import(r#"{"id":"pico","type":"wokwi-pi-pico"}"#, "").unwrap();
    assert_eq!(
        line(&imported, "pico"),
        "pico RP2040 Symbol=Wokwi:Controller: IOVDD=3V3 VREGIN=3V3 GND=GND RUN=RUN GPIO0=GPIO0 GPIO25=GPIO25"
    );
    let lamp = imported.names["pico:led"].clone();
    let mut session = open(&imported);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/fixtures/blink.elf");
    let image = elf::elf(&std::fs::read(path).unwrap()).unwrap();
    session.board.load("pico", &image).unwrap();
    let mut seen = [false; 2];
    for _ in 0..120 {
        session.run(0.005).unwrap();
        let amps = session.states()[&lamp]["amps"].as_f64().unwrap();
        seen[(amps > 1e-4) as usize] = true;
    }
    assert_eq!(seen, [true, true]);
}

#[test]
fn unknown_parts_are_named_and_the_rest_works() {
    // The id alone would make it a resistor by the part rules.
    let imported = with_c3(
        r#"{"id":"r1","type":"wokwi-stepper-motor"},{"id":"led1","type":"wokwi-led","attrs":{"color":"teal"}}"#,
        r#"["r1:A-","esp:4","",[]],["led1:A","esp:4","",[]]"#,
    );
    assert_eq!(imported.missing, ["r1 (wokwi-stepper-motor)"]);
    assert!(imported.board.contains("// not simulated: r1 (wokwi-stepper-motor)"));
    assert!(
        imported
            .notes
            .iter()
            .any(|note| note.starts_with("led1 (wokwi-led): the colour \"teal\""))
    );
    let session = open(&imported);
    assert!(session.states().get("r1").is_none());
}

#[test]
fn what_cannot_run_is_an_error_with_every_reason() {
    let errors = |parts: &str, wires: &str| import(parts, wires).unwrap_err();
    assert_eq!(
        errors(r#"{"id":"uno","type":"wokwi-arduino-uno"}"#, ""),
        [
            "the diagram has no controller board that can be simulated",
            "not known: uno (wokwi-arduino-uno)"
        ]
    );
    let two = format!(r#"{ESP},{{"id":"pico","type":"wokwi-pi-pico"}}"#);
    assert_eq!(
        errors(&two, ""),
        [
            "more than one controller: esp (board-esp32-c3-devkitm-1)",
            "more than one controller: pico (wokwi-pi-pico)"
        ]
    );
    let led = format!(r#"{ESP},{{"id":"led1","type":"wokwi-led"}}"#);
    assert_eq!(
        errors(&led, r#"["led1:B","esp:77","",[]],["esp:3V3.1","esp:GND.1","",[]]"#),
        [
            "esp (board-esp32-c3-devkitm-1) has no pin 77",
            "led1 (wokwi-led) has no pin B",
            "a short circuit: GND and 3V3 are wired together"
        ]
    );
}

#[test]
fn ids_that_the_text_cannot_hold_are_changed_and_told() {
    let imported = with_c3(
        r#"{"id":"my led=1","type":"wokwi-led"},{"id":"my_led_1","type":"wokwi-led"}"#,
        "",
    );
    assert_eq!(imported.names["my led=1"], "my_led_1");
    assert_eq!(imported.names["my_led_1"], "my_led_1_2");
    let session = open(&imported);
    assert_eq!(session.states()["my_led_1_2"]["kind"].as_str(), Some("led"));
}
