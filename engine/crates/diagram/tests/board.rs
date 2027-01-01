//! Every translated kind: the text that is written, and the board that opens from it.

use board::{Session, Status};
use diagram::{Imported, to_board, wokwi};
use serde_json::json;
use silicon::chip::Severity;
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
        r#"{"id":"r1","type":"wokwi-not-a-part"},{"id":"led1","type":"wokwi-led","attrs":{"color":"teal"}}"#,
        r#"["r1:A-","esp:4","",[]],["led1:A","esp:4","",[]]"#,
    );
    assert_eq!(imported.missing, ["r1 (wokwi-not-a-part)"]);
    assert!(imported.board.contains("// not simulated: r1 (wokwi-not-a-part)"));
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
        errors(r#"{"id":"uno","type":"wokwi-arduino-mega"}"#, ""),
        [
            "the diagram has no controller board that can be simulated",
            "not known: uno (wokwi-arduino-mega)"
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

const ESP2: &str = r#"{"id":"esp2","type":"board-esp32-c3-devkitm-1"}"#;

#[test]
fn every_controller_has_its_own_supplies_pads_and_monitor() {
    let parts = format!(r#"{ESP},{ESP2},{{"id":"led1","type":"wokwi-led"}},{{"id":"r1","type":"wokwi-resistor"}}"#);
    let imported = import(
        &parts,
        r#"["esp:4","r1:1","",[]],["r1:2","led1:A","",[]],["led1:C","esp2:GND.1","",[]],
           ["esp2:4","esp:5","",[]],["esp:TX","$serialMonitor:RX","",[]]"#,
    )
    .unwrap();
    // The first board keeps the names that a single one has; the other's begin with its id.
    assert_eq!(
        (imported.controller.as_str(), imported.chip.as_str()),
        ("esp", "esp32c3")
    );
    let boards: Vec<_> = imported
        .controllers
        .iter()
        .map(|b| (b.name.as_str(), b.monitor.as_str()))
        .collect();
    assert_eq!(boards, [("esp", "monitor"), ("esp2", "monitor-esp2")]);
    let esp = line(&imported, "esp");
    assert!(esp.contains(" 3V3=3V3 GND=GND EN=EN "), "{esp}");
    let esp2 = line(&imported, "esp2");
    assert!(esp2.contains(" 3V3=esp2.3V3 GND=GND EN=esp2.EN "), "{esp2}");
    assert!(esp2.contains("GPIO9=esp2.GPIO9"), "{esp2}");
    assert_eq!(imported.nets["esp2:4"], imported.nets["esp:5"]);
    assert_eq!(
        line(&imported, "supply-3V3"),
        "supply-3V3 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND FEED=5V"
    );
    assert_eq!(
        line(&imported, "supply-esp2.3V3"),
        "supply-esp2.3V3 3.3V Symbol=Simulation_SPICE:VDC: 1=esp2.3V3 2=GND FEED=esp2.5V"
    );
    assert_eq!(
        line(&imported, "esp2-BOOT"),
        "esp2-BOOT 10k Symbol=Device:R: 1=esp2.3V3 2=esp2.GPIO9"
    );
    let mut session = open(&imported);
    session.run(0.001).unwrap();
    for net in ["3V3", "esp2.3V3", "esp2.EN"] {
        close(volts(&session, net), 3.3, 0.05);
    }
}

#[test]
fn supplies_of_two_boards_are_joined_only_by_a_wire() {
    let parts = format!("{ESP},{ESP2}");
    let apart = import(&parts, "").unwrap();
    assert!(apart.board.contains("supply-esp2.3V3 "));
    let joined = import(
        &parts,
        r#"["esp:3V3.1","esp2:3V3.1","",[]],["esp:5V.1","esp2:5V.1","",[]]"#,
    )
    .unwrap();
    assert!(line(&joined, "esp2").contains(" 3V3=3V3 "));
    assert_eq!(
        joined.board.matches("Simulation_SPICE:VDC").count(),
        2,
        "{}",
        joined.board
    );
    open(&joined).run(0.001).unwrap();
    assert_eq!(
        import(&parts, r#"["esp:3V3.1","esp2:5V.1","",[]]"#).unwrap_err(),
        ["a short circuit: 3V3 and esp2.5V are wired together"]
    );
}

#[test]
fn a_wired_monitor_stays_with_its_board() {
    let parts = format!("{ESP},{ESP2}");
    let imported = import(
        &parts,
        r#"["esp2:TX","$serialMonitor:RX","",[]],["esp2:RX","$serialMonitor:TX","",[]]"#,
    )
    .unwrap();
    assert!(line(&imported, "monitor-esp2").contains("RXD=esp2.GPIO21 TXD=esp2.GPIO20"));
    assert!(line(&imported, "monitor").contains("RXD=GPIO21 TXD=GPIO20"));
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

/// The parts that are several on the board, each under a name of its own.
#[test]
fn modules_are_built_from_their_parts() {
    let imported = with_c3(
        r#"{"id":"joy","type":"wokwi-analog-joystick"},{"id":"knob","type":"wokwi-ky-040"},
           {"id":"rgb","type":"wokwi-rgb-led","attrs":{"common":"cathode"}},{"id":"r1","type":"wokwi-resistor","attrs":{"value":"220"}},
           {"id":"num","type":"wokwi-7segment","attrs":{"digits":"2","color":"green"}},
           {"id":"bar","type":"wokwi-led-bar-graph","attrs":{"color":"GYR"}},{"id":"dip","type":"wokwi-dip-switch-8"},
           {"id":"ring","type":"wokwi-led-ring","attrs":{"pixels":"3"}}"#,
        r#"["joy:VCC","esp:3V3.1","",[]],["joy:GND","esp:GND.1","",[]],["joy:HORZ","esp:0","",[]],["joy:VERT","esp:1","",[]],["joy:SEL","esp:2","",[]],
           ["knob:VCC","esp:3V3.1","",[]],["knob:GND","esp:GND.1","",[]],["knob:CLK","esp:3","",[]],["knob:DT","esp:4","",[]],
           ["rgb:R","r1:2","",[]],["r1:1","esp:3V3.1","",[]],["rgb:COM","esp:GND.1","",[]],
           ["num:A","esp:5","",[]],["num:DIG2","esp:6","",[]],["bar:A1","esp:7","",[]],["bar:C1","esp:GND.1","",[]],
           ["dip:1a","esp:10","",[]],["dip:1b","esp:GND.1","",[]],
           ["ring:VCC","esp:5V.1","",[]],["ring:GND","esp:GND.1","",[]],["ring:DIN","esp:18","",[]]"#,
    );
    assert_eq!(imported.missing, ["r1"; 0]);
    assert_eq!(
        line(&imported, "joy-x"),
        "joy-x 10k Symbol=Device:R_Potentiometer: 1=GND 2=GPIO0 3=3V3"
    );
    assert_eq!(
        line(&imported, "num-2A"),
        "num-2A green Symbol=Device:LED: A=GPIO6 K=GPIO5"
    );
    assert_eq!(line(&imported, "bar-1"), "bar-1 green Symbol=Device:LED: A=GPIO7 K=GND");
    let mut session = open(&imported);
    session.run(0.01).unwrap();
    close(volts(&session, "GPIO0"), 1.65, 0.01);
    for (part, action, value) in [
        ("joy:x", "turn", json!(1.0)),
        ("knob", "press", json!(null)),
        ("dip:1", "set", json!(true)),
    ] {
        let command = json!({"part": imported.names[part], "do": action, "value": value});
        session.command(&command).unwrap();
    }
    session.run(0.01).unwrap();
    close(volts(&session, "GPIO0"), 3.3, 0.01);
    let states = session.states();
    let state = |part: &str| &states[&imported.names[part]];
    assert!(state("rgb:R")["amps"].as_f64().unwrap() > 1e-3);
    assert_eq!(state("knob")["pressed"], true);
    assert_eq!(state("dip:1")["closed"], true);
    assert_eq!(state("joy:button")["kind"], "button");
    assert_eq!(state("ring:3")["kind"], "rgb");
}

#[test]
fn modules_with_a_model_of_their_own() {
    let imported = with_c3(
        r#"{"id":"hot","type":"wokwi-ntc-temperature-sensor","attrs":{"temperature":"25"}},
           {"id":"eye","type":"wokwi-photoresistor-sensor","attrs":{"lux":"10"}},
           {"id":"pir","type":"wokwi-pir-motion-sensor","attrs":{"delayTime":"2"}},
           {"id":"rel","type":"wokwi-relay-module"},{"id":"sr","type":"wokwi-74hc595"}"#,
        r#"["hot:VCC","esp:3V3.1","",[]],["hot:GND","esp:GND.1","",[]],["hot:OUT","esp:0","",[]],
           ["eye:VCC","esp:5V.1","",[]],["eye:GND","esp:GND.1","",[]],["pir:VCC","esp:5V.1","",[]],["pir:GND","esp:GND.1","",[]],["pir:OUT","esp:3","",[]],
           ["rel:VCC","esp:5V.1","",[]],["rel:GND","esp:GND.1","",[]],["rel:IN","esp:3V3.1","",[]],["rel:COM","esp:3V3.1","",[]],
           ["sr:VCC","esp:3V3.1","",[]],["sr:GND","esp:GND.1","",[]],["sr:DS","esp:4","",[]]"#,
    );
    assert_eq!(
        line(&imported, "sr"),
        "sr 74HC595 Symbol=74xx:74HC595: DS=GPIO4 SHCP=- STCP=- Q0=- Q1=- Q2=- Q3=- Q4=- Q5=- Q6=- Q7=- Q7S=- GND=GND VCC=3V3"
    );
    let mut session = open(&imported);
    for start in imported.settings["start"].as_array().unwrap() {
        session.command(start).unwrap();
    }
    session.command(&json!({"part": "pir", "do": "move"})).unwrap();
    session.run(0.02).unwrap();
    // 10 k at 25 degrees below 10 k.
    close(volts(&session, "GPIO0"), 1.65, 0.01);
    close(volts(&session, "GPIO3"), 3.3, 0.05);
    let states = session.states();
    assert_eq!(states["eye"]["dark"], true);
    assert_eq!(states["rel"]["on"], true);
    assert_eq!(states["sr"]["held"], 0);
}

/// An example of the Studio as a whole: every turn of the knob counts, and both digits show it.
#[test]
fn a_dial_shows_its_number_on_two_digits() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/dial");
    let diagram = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let imported = to_board(&wokwi(&diagram).unwrap()).unwrap();
    assert!(imported.missing.is_empty());
    let mut session = open(&imported);
    let program = std::fs::read(format!("{folder}/dial.bin")).unwrap();
    session.board.load("esp", &elf::raw(&program, 0)).unwrap();
    session.run(0.5).unwrap();
    assert_eq!(shown(&session).lines().last(), Some("42"));
    for turn in [1, 1, 1, 1, 1, -1] {
        let command = json!({"part": imported.names["knob"], "do": "turn", "value": turn});
        session.command(&command).unwrap();
        session.run(0.05).unwrap();
    }
    let text = shown(&session);
    let numbers: Vec<_> = text.lines().skip_while(|line| *line != "42").collect();
    assert_eq!(numbers, ["42", "43", "44", "45", "46", "47", "46"]);
    // 46: over four rounds of the two digits, these segments are lit and the others stay dark.
    let mut most = std::collections::BTreeMap::new();
    for _ in 0..48 {
        session.run(0.0005).unwrap();
        let states = session.states();
        for digit in 1..=2 {
            for segment in ["A", "B", "C", "D", "E", "F", "G", "DP"] {
                let name = format!("{digit}{segment}");
                let amps = states[&imported.names[&format!("digits:{name}")]]["amps"]
                    .as_f64()
                    .unwrap();
                let top = most.entry(name).or_insert(0.0_f64);
                *top = top.max(amps);
            }
        }
    }
    let lit: Vec<_> = most
        .iter()
        .filter(|(_, amps)| **amps > 1e-4)
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        lit,
        ["1B", "1C", "1F", "1G", "2A", "2C", "2D", "2E", "2F", "2G"],
        "{most:?}"
    );
}

/// One of the Studio's own examples, its program running on it.
fn example(name: &str) -> (Imported, Session) {
    let folder = format!("{}/../../../studio/projects/{name}", env!("CARGO_MANIFEST_DIR"));
    let diagram = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let imported = to_board(&wokwi(&diagram).unwrap()).unwrap();
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let mut session = open(&imported);
    let program = std::fs::read(format!("{folder}/{name}.bin")).unwrap();
    session.board.load("esp", &elf::raw(&program, 0)).unwrap();
    for start in imported.settings["start"].as_array().into_iter().flatten() {
        session.command(start).unwrap();
    }
    // Booted, and past what the programs do first; the scale takes half a second for its zero.
    session.run(1.2).unwrap();
    (imported, session)
}

/// Nothing is found wrong with an example in normal use.
fn assert_sound(session: &Session) {
    let found = session.board.findings.iter();
    let wrong: Vec<_> = found
        .filter(|finding| finding.severity != Severity::Note)
        .map(|finding| &finding.message)
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn the_level_tells_how_the_sensor_is_tilted() {
    let (_, mut session) = example("tilt");
    assert_eq!(shown(&session).lines().last(), Some("pitch 0 roll 0 degrees"));
    // Half a g along X: the end of X is down by atan(0.5).
    session
        .command(&json!({"part": "imu", "do": "accelX", "value": -0.5}))
        .unwrap();
    session.run(0.3).unwrap();
    assert_eq!(shown(&session).lines().last(), Some("pitch 27 roll 0 degrees"));
    assert_sound(&session);
}

#[test]
fn the_remote_turns_the_motor_by_quarters() {
    let (_, mut session) = example("remote");
    for (key, steps) in [("Next", 50.0), ("Next", 100.0), ("Previous", 50.0), ("0", 0.0)] {
        session
            .command(&json!({"part": "remote", "do": "press", "value": key}))
            .unwrap();
        session.run(0.1).unwrap();
        session.command(&json!({"part": "remote", "do": "release"})).unwrap();
        session.run(0.6).unwrap();
        let motor = session.states()["motor"].clone();
        close(motor["steps"].as_f64().unwrap(), steps, 0.5);
        assert_eq!(motor["lost"].as_f64(), Some(0.0), "{motor}");
    }
    // The driver has counted no step that the program did not mean: it stands where it began.
    assert_eq!(session.states()["driver"]["position"], 8);
    assert_sound(&session);
}

#[test]
fn the_scale_shows_grams_and_can_be_tared() {
    let (_, mut session) = example("scale");
    let line = |session: &Session| session.states()["lcd"]["lines"][1].as_str().unwrap().trim().to_owned();
    session
        .command(&json!({"part": "cell", "do": "load", "value": 0.3}))
        .unwrap();
    session.run(0.3).unwrap();
    assert_eq!(line(&session), "300 g");
    session.command(&json!({"part": "tare", "do": "press"})).unwrap();
    session.run(0.3).unwrap();
    session.command(&json!({"part": "tare", "do": "release"})).unwrap();
    assert_eq!(line(&session), "0 g");
    session
        .command(&json!({"part": "cell", "do": "load", "value": 0.8}))
        .unwrap();
    session.run(0.3).unwrap();
    assert_eq!(line(&session), "500 g");
    assert_sound(&session);
}

#[test]
fn memory_card_and_tilt_switch() {
    let imported = with_c3(
        r#"{"id":"sd","type":"wokwi-microsd-card"},{"id":"tilt","type":"wokwi-tilt-switch"}"#,
        r#"["sd:VCC","esp:3V3.1","",[]],["sd:GND","esp:GND.1","",[]],["sd:SCK","esp:4","",[]],["sd:DI","esp:6","",[]],["sd:DO","esp:5","",[]],["sd:CS","esp:7","",[]],
           ["tilt:VCC","esp:3V3.1","",[]],["tilt:GND","esp:GND.1","",[]],["tilt:OUT","esp:0","",[]]"#,
    );
    assert_eq!(
        line(&imported, "sd"),
        "sd microSD Symbol=Connector:Micro_SD_Card: VCC=3V3 GND=GND SCK=GPIO4 DI=GPIO6 DO=GPIO5 CS=GPIO7"
    );
    let mut session = open(&imported);
    for start in imported.settings["start"].as_array().unwrap() {
        session.command(start).unwrap();
    }
    session.run(0.01).unwrap();
    // A formatted card without files: partition table, boot sector and two tables.
    assert_eq!(session.states()["sd"]["used"], 4);
    close(volts(&session, "GPIO0"), 0.0, 0.01);
    for (action, level) in [("off", 3.3), ("on", 0.0)] {
        session.command(&json!({"part": "tilt", "do": action})).unwrap();
        session.run(0.01).unwrap();
        close(volts(&session, "GPIO0"), level, 0.01);
    }
    // Files may be text or bytes.
    let files = json!({"part": "sd", "do": "files", "value": {"a long name.txt": "x", "d/x.bin": {"hex": "00ff"}}});
    session.command(&files).unwrap();
    assert!(session.states()["sd"]["used"].as_u64().unwrap() > 4);
}

#[test]
fn bar_graph_colours_from_the_top() {
    for (wanted, colours) in [
        (
            "GYR",
            [
                "green", "green", "green", "green", "green", "yellow", "yellow", "yellow", "red", "red",
            ],
        ),
        (
            "BCYR",
            [
                "blue", "cyan", "cyan", "cyan", "cyan", "yellow", "yellow", "yellow", "red", "red",
            ],
        ),
    ] {
        let part = format!(r#"{{"id":"bar","type":"wokwi-led-bar-graph","attrs":{{"color":"{wanted}"}}}}"#);
        let imported = with_c3(&part, "");
        for (k, colour) in colours.into_iter().enumerate() {
            let name = &imported.names[&format!("bar:{}", k + 1)];
            assert_eq!(imported.settings["parts"][name]["color"], colour, "{wanted} {}", k + 1);
        }
        open(&imported);
    }
}

/// A program of ESP-IDF on the card as the diagram gives it: tests/fixtures/sd-c3/main.c.
#[test]
fn a_program_mounts_the_memory_card() {
    let wires = r#"["sd:VCC","esp:3V3.1","",[]],["sd:GND","esp:GND.1","",[]],["sd:SCK","esp:4","",[]],["sd:DO","esp:5","",[]],["sd:DI","esp:6","",[]],["sd:CS","esp:7","",[]]"#;
    let imported = with_c3(r#"{"id":"sd","type":"wokwi-microsd-card"}"#, wires);
    let mut session = open(&imported);
    // The empty card of the diagram, then the files of a project on it.
    for start in imported.settings["start"].as_array().unwrap() {
        session.command(start).unwrap();
    }
    let files = json!({"a file with a long name.txt": "hello from the project\n"});
    session
        .command(&json!({"part": "sd", "do": "files", "value": files}))
        .unwrap();
    let program = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sd-c3/sd-c3.bin")).unwrap();
    session.board.load("esp", &elf::raw(&program, 0)).unwrap();
    for _ in 0..30 {
        session.run(0.1).unwrap();
        if shown(&session).contains("\nend") {
            break;
        }
    }
    let text = shown(&session);
    let ours = ["bus:", "mount:", "file:", "read ", "open ", "write:", "unmount:", "end"];
    let lines: Vec<_> = text
        .lines()
        .filter(|line| ours.iter().any(|start| line.starts_with(start)))
        .collect();
    assert_eq!(
        lines,
        [
            "bus: ESP_OK",
            "mount: ESP_OK",
            "file: a file with a long name.txt",
            "read a file with a long name.txt: hello from the project",
            "write: done",
            "unmount: ESP_OK",
            "mount: ESP_OK",
            "read written by the program.txt: kept over a second mount",
            "end",
        ],
        "{text}"
    );
}

#[test]
fn motion_sensor_and_clock_bring_their_resistors_and_start_values() {
    let imported = with_c3(
        r#"{"id":"imu","type":"wokwi-mpu6050","attrs":{"accelX":"0.5","temperature":"30"}},
           {"id":"rtc","type":"wokwi-ds1307","attrs":{"initTime":"2019-11-19T11:41:56Z"}},
           {"id":"old","type":"wokwi-ds1307","attrs":{"initTime":"0"}},{"id":"new","type":"wokwi-ds1307"}"#,
        r#"["imu:VCC","esp:3V3.1","",[]],["imu:GND","esp:GND.1","",[]],["imu:SDA","esp:4","",[]],["imu:SCL","esp:5","",[]],
           ["imu:AD0","esp:3V3.1","",[]],["imu:INT","esp:6","",[]],
           ["rtc:5V","esp:5V.1","",[]],["rtc:GND","esp:GND.1","",[]],["rtc:SDA","esp:7","",[]],["rtc:SCL","esp:8","",[]]"#,
    );
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    assert_eq!(
        line(&imported, "imu"),
        "imu MPU-6050 Symbol=Sensor_Motion:MPU-6050: VCC=3V3 GND=GND SCL=GPIO5 SDA=GPIO4 AD0=3V3 INT=GPIO6"
    );
    assert_eq!(
        line(&imported, "rtc"),
        "rtc DS1307 Symbol=Timer_RTC:DS1307: VCC=5V GND=GND SCL=GPIO8 SDA=GPIO7 SQW=-"
    );
    let starts = imported.settings["start"].as_array().unwrap();
    assert_eq!(starts.len(), 4, "{starts:?}");
    let mut session = open(&imported);
    for start in starts {
        session.command(start).unwrap();
    }
    session.run(0.01).unwrap();
    let states = session.states();
    assert_eq!(states["imu"]["accelX"], 0.5);
    assert_eq!(states["imu"]["accelZ"], 1.0);
    assert_eq!(states["imu"]["temp"], 30.0);
    assert_eq!(states["rtc"]["time"], "2019-11-19 11:41:56");
    assert_eq!(states["old"]["time"], "2000-01-01 00:00:00");
    assert_eq!(states["new"]["time"], "2000-01-01 00:00:00");
    // The bus of the sensor rests at 3.3 V, that of the clock at 5 V.
    close(volts(&session, "GPIO4"), 3.3, 0.05);
    close(volts(&session, "GPIO7"), 5.0, 0.1);
}

#[test]
fn the_display_modules_are_written_for_their_models() {
    let imported = with_c3(
        r#"{"id":"tft","type":"wokwi-ili9341","attrs":{"flipHorizontal":"1"}},
           {"id":"m","type":"wokwi-max7219-matrix","attrs":{"chain":"4","layout":"fc16","color":"green"}},
           {"id":"panel","type":"wokwi-led-matrix","attrs":{"rows":"2","cols":"3","layout":"serpentine"}}"#,
        r#"["esp:3V3.1","tft:VCC","red",[]],["tft:GND","esp:GND.3","black",[]],["tft:CS","esp:7","green",[]],
           ["tft:D/C","esp:2","green",[]],["tft:MOSI","esp:6","green",[]],["tft:SCK","esp:4","green",[]],
           ["m:VCC","esp:5V.1","red",[]],["m:GND","esp:GND.4","black",[]],["m:DIN","esp:10","green",[]],
           ["m:CS","esp:5","green",[]],["m:CLK","esp:8","green",[]],
           ["panel:VDD","esp:5V.2","red",[]],["panel:VSS","esp:GND.5","black",[]],["panel:DIN","esp:3","green",[]]"#,
    );
    let tft = line(&imported, "tft");
    assert!(
        tft.starts_with("tft ILI9341 Symbol=Display:ILI9341: VCC=3V3 GND=GND CS="),
        "{tft}"
    );
    // Neither reset nor read line has a wire.
    assert!(!tft.contains("RST") && !tft.contains("MISO"), "{tft}");
    assert_eq!(
        imported.settings["parts"]["tft"],
        json!({"kind": "ili9341", "flipx": "1"})
    );
    assert_eq!(
        imported.settings["parts"]["m"],
        json!({"kind": "max7219", "chain": "4", "layout": "fc16"})
    );
    assert!(!line(&imported, "m").contains("DOUT"));
    let panel = "panel WS2812B Symbol=LED:WS2812B: VDD=5V DOUT=- VSS=GND DIN=";
    assert!(line(&imported, "panel").starts_with(panel), "{}", imported.board);
    assert_eq!(
        imported.settings["parts"]["panel"],
        json!({"kind": "ws2812", "pixels": "6"})
    );
    let mut session = open(&imported);
    session.run(0.001).unwrap();
    assert_eq!(session.states()["m"]["width"], 32);
    assert_eq!(session.states()["panel"]["leds"].as_array().unwrap().len(), 6);
    assert_eq!(session.picture("tft").unwrap().rgb.len(), 240 * 320 * 3);

    for (part, problem) in [
        (
            r#""wokwi-led-matrix","attrs":{"rows":"32","cols":"33"}"#,
            "1 to 1024 pixels",
        ),
        (r#""wokwi-max7219-matrix","attrs":{"chain":"0"}"#, "1 to 32 units"),
        (r#""wokwi-max7219-matrix","attrs":{"layout":"other"}"#, "parola"),
    ] {
        let problems = import(&format!(r#"{ESP},{{"id":"x","type":{part}}}"#), "").unwrap_err();
        assert!(problems[0].contains(problem), "{problems:?}");
    }
}

#[test]
fn a_stepper_motor_turns_behind_its_driver() {
    // STEP by a button, DIR high, RESET tied to SLEEP as the public docs of the driver show.
    let imported = with_c3(
        r#"{"id":"drv","type":"wokwi-a4988"},{"id":"motor","type":"wokwi-stepper-motor","attrs":{"gearRatio":"2:1"}},
           {"id":"btn","type":"wokwi-pushbutton","attrs":{"bounce":"0"}}"#,
        r#"["drv:VDD","esp:3V3.1","",[]],["drv:GND","esp:GND.1","",[]],["drv:RESET","drv:SLEEP","",[]],
           ["drv:DIR","esp:3V3.2","",[]],["btn:1.l","esp:3V3.2","",[]],["btn:2.l","drv:STEP","",[]],
           ["drv:2A","motor:A+","",[]],["drv:2B","motor:A-","",[]],["drv:1A","motor:B+","",[]],
           ["drv:1B","motor:B-","",[]]"#,
    );
    assert!(line(&imported, "drv").contains("VMOT=- "), "{}", imported.board);
    let mut session = open(&imported);
    session.run(0.05).unwrap();
    for _ in 0..10 {
        for action in ["press", "release"] {
            session.command(&json!({"part": "btn", "do": action})).unwrap();
            session.run(0.01).unwrap();
        }
    }
    let states = session.states();
    close(states["motor"]["steps"].as_f64().unwrap(), 10.0, 0.3);
    // A gear of 2:1 halves the angle of a step: 400 steps go once around.
    close(states["motor"]["mm"].as_f64().unwrap(), 10.0 * 40.0 / 400.0, 0.05);
}

#[test]
fn a_remote_without_wires_reaches_the_receiver_and_a_scale_has_its_range() {
    let imported = with_c3(
        r#"{"id":"tv","type":"wokwi-ir-remote"},{"id":"eye","type":"wokwi-ir-receiver"},
           {"id":"scale","type":"wokwi-hx711","attrs":{"type":"5kg"}}"#,
        r#"["eye:VCC","esp:3V3.1","",[]],["eye:GND","esp:GND.1","",[]],["eye:DAT","esp:4","",[]],
           ["scale:VCC","esp:3V3.2","",[]],["scale:GND","esp:GND.3","",[]],["scale:DT","esp:5","",[]],
           ["scale:SCK","esp:6","",[]]"#,
    );
    assert_eq!(imported.settings["parts"]["tv"]["to"], "eye");
    let mut session = open(&imported);
    session.run(0.02).unwrap();
    session
        .command(&json!({"part": "tv", "do": "press", "value": "Play"}))
        .unwrap();
    session
        .command(&json!({"part": "scale", "do": "load", "value": 7}))
        .unwrap();
    session.run(0.1).unwrap();
    let states = session.states();
    assert_eq!(states["eye"]["command"], 168);
    assert_eq!(states["scale"]["load"], 5.0);
}

/// The Studio's example "Colour display": an ESP-IDF program that sends its pixels with DMA at
/// 40 MHz, studio/projects/colour/main.c.
#[test]
fn a_program_draws_on_the_colour_display() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/colour");
    let diagram = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let imported = to_board(&wokwi(&diagram).unwrap()).unwrap();
    assert!(imported.missing.is_empty());
    let mut session = open(&imported);
    let program = std::fs::read(format!("{folder}/colour.bin")).unwrap();
    session.board.load("esp", &elf::raw(&program, 0)).unwrap();
    for _ in 0..30 {
        session.run(0.05).unwrap();
        if shown(&session).contains("drawn") {
            break;
        }
    }
    assert!(shown(&session).contains("drawn"), "{}", shown(&session));
    // A point of the picture as the program counts it, landscape: on the upright glass of the
    // model it is the module turned a quarter, with its pins at the left.
    let at = |session: &Session, x: usize, y: usize| -> [u8; 3] {
        let picture = session.picture(&imported.names["tft"]).unwrap();
        let start = ((319 - x) * 240 + y) * 3;
        picture.rgb[start..start + 3].try_into().unwrap()
    };
    assert_eq!(at(&session, 5, 5), [0, 0, 121], "the background");
    assert_eq!(at(&session, 60, 45), [255, 0, 0]);
    assert_eq!(at(&session, 160, 45), [0, 255, 0]);
    assert_eq!(at(&session, 260, 45), [0, 0, 255]);
    assert_eq!(at(&session, 20, 100), [0, 0, 255], "the gradient starts blue");
    assert_eq!(at(&session, 299, 119), [255, 0, 0], "and ends red");
    let middle = at(&session, 160, 100);
    assert!(middle[0] > 100 && middle[1] == 0 && middle[2] > 100, "{middle:?}");
    assert_eq!(at(&session, 20, 140), [255, 255, 255]);
    // The ball is somewhere in its field, and a little later somewhere else.
    let ball = |session: &Session| {
        let mut field = (22..298).flat_map(|x| (142..218).map(move |y| (x, y)));
        field.find(|&(x, y)| at(session, x, y) == [255, 255, 0])
    };
    session.run(0.02).unwrap();
    let first = ball(&session).expect("a ball");
    session.run(0.11).unwrap();
    let later = ball(&session).expect("a ball");
    assert_ne!(first, later);
}

#[test]
fn sensor_modules_of_a_kit() {
    let imported = with_c3(
        r#"{"id":"gas","type":"wokwi-gas-sensor","attrs":{"ppm":"100000"}},
           {"id":"fire","type":"wokwi-flame-sensor"},{"id":"ear","type":"wokwi-small-sound-sensor","attrs":{"level":"80"}},
           {"id":"big","type":"wokwi-big-sound-sensor"},{"id":"pulse","type":"wokwi-heart-beat-sensor"}"#,
        r#"["gas:VCC","esp:5V.1","",[]],["gas:GND","esp:GND.1","",[]],["gas:DOUT","esp:0","",[]],
           ["ear:VCC","esp:3V3.1","",[]],["ear:GND","esp:GND.1","",[]],["ear:DOUT","esp:3","",[]],["ear:AOUT","esp:1","",[]],
           ["fire:VCC","esp:3V3.1","",[]],["fire:GND","esp:GND.1","",[]],["big:VCC","esp:3V3.1","",[]],["big:GND","esp:GND.1","",[]],
           ["pulse:VCC","esp:3V3.1","",[]],["pulse:GND","esp:GND.1","",[]],["pulse:OUT","esp:4","",[]]"#,
    );
    assert_eq!(
        line(&imported, "pulse"),
        "pulse heartbeat Symbol=Sensor:Module: VCC=3V3 GND=GND OUT=GPIO4"
    );
    assert!(imported.missing.is_empty());
    let mut session = open(&imported);
    session.run(0.01).unwrap();
    close(volts(&session, "GPIO0"), 0.0, 0.1);
    close(volts(&session, "GPIO3"), 0.0, 0.1);
    close(volts(&session, "GPIO1"), 2.64, 0.02);
    close(volts(&session, "GPIO4"), 3.3, 0.05);
    let states = session.states();
    assert_eq!(states["fire"]["detected"], false);
    assert_eq!(states["gas"]["detected"], true);
}

#[test]
fn a_tm1637_and_a_two_pole_relay() {
    let imported = with_c3(
        r#"{"id":"show","type":"wokwi-tm1637-7segment"},{"id":"rel","type":"wokwi-ks2e-m-dc5"}"#,
        r#"["show:VCC","esp:3V3.1","",[]],["show:GND","esp:GND.1","",[]],["show:CLK","esp:4","",[]],["show:DIO","esp:5","",[]],
           ["rel:COIL1","esp:5V.1","",[]],["rel:COIL2","esp:GND.1","",[]],["rel:P1","esp:3V3.1","",[]],["rel:NO1","esp:0","",[]],["rel:NC2","esp:1","",[]],["rel:P2","esp:3V3.1","",[]]"#,
    );
    assert_eq!(
        line(&imported, "show"),
        "show TM1637 Symbol=Display:TM1637: VCC=3V3 GND=GND CLK=GPIO4 DIO=GPIO5"
    );
    let mut session = open(&imported);
    session.run(0.02).unwrap();
    close(volts(&session, "GPIO0"), 3.3, 0.01);
    // The line of the display is pulled up.
    close(volts(&session, "GPIO4"), 3.3, 0.05);
    assert_eq!(session.states()["rel"]["on"], true);
}

#[test]
fn logic_parts_work_from_the_supply_of_the_controller() {
    let imported = with_c3(
        r#"{"id":"not","type":"wokwi-gate-not"},{"id":"and","type":"wokwi-gate-and-2"},{"id":"mux","type":"wokwi-mux-2"},
           {"id":"ff","type":"wokwi-flip-flop-dsr"},{"id":"tick","type":"wokwi-clock-generator","attrs":{"frequency":"1.5k"}},
           {"id":"up","type":"wokwi-vcc"},{"id":"down","type":"wokwi-gnd"}"#,
        r#"["not:OUT","and:A","",[]],["up:VCC","and:B","",[]],["and:OUT","esp:0","",[]],
           ["mux:A","down:GND","",[]],["mux:B","up:VCC","",[]],["mux:SEL","and:OUT","",[]],["mux:OUT","esp:1","",[]],
           ["ff:S","mux:OUT","",[]],["ff:Q","esp:3","",[]],["ff:NOTQ","esp:4","",[]],["tick:CLK","esp:5","",[]]"#,
    );
    assert_eq!(
        line(&imported, "not"),
        "not not Symbol=Logic:Gate: VCC=3V3 GND=GND OUT=and-A"
    );
    assert!(imported.missing.is_empty());
    let mut session = open(&imported);
    session.run(0.01).unwrap();
    for net in ["GPIO0", "GPIO1", "GPIO3"] {
        close(volts(&session, net), 3.3, 0.05);
    }
    close(volts(&session, "GPIO4"), 0.0, 0.05);
    assert_eq!(session.states()["tick"]["hz"], 1500.0);
}

/// The small boards, by the pin names printed on them.
#[test]
fn xiao_and_rust_boards_say_hello_on_their_first_serial_port() {
    for (kind, chip, program, pins) in [
        ("board-xiao-esp32-c3", "esp32c3", "c3", ("D6", "D7")),
        ("board-xiao-esp32-s3", "esp32s3", "s3", ("D6", "D7")),
        ("board-xiao-esp32-c6", "esp32c6", "c6", ("TX", "RX")),
        ("board-esp32-c3-rust-1", "esp32c3", "c3", ("21", "20")),
    ] {
        let part = format!(r#"{{"id":"esp","type":"{kind}"}}"#);
        let wires = format!(
            r#"["esp:{}","$serialMonitor:RX","",[]],["esp:{}","$serialMonitor:TX","",[]]"#,
            pins.0, pins.1
        );
        let imported = import(&part, &wires).unwrap();
        assert_eq!(imported.chip, chip, "{kind}");
        assert!(imported.missing.is_empty());
        let mut session = open(&imported);
        let path = format!("{}/../esp/fixtures/hello-{program}.bin", env!("CARGO_MANIFEST_DIR"));
        let image = elf::raw(&std::fs::read(path).unwrap(), 0);
        session.board.load("esp", &image).unwrap();
        session.run(1.0).unwrap();
        assert!(shown(&session).contains("Hello world!"), "{kind}: {}", shown(&session));
    }
}

/// A XIAO has only the chip's own USB port on its socket. `monitor` are the board's attributes.
fn xiao(monitor: &str, program: &str) -> (Imported, Session) {
    let part = format!(r#"{{"id":"esp","type":"board-xiao-esp32-c3","attrs":{{{monitor}}}}}"#);
    let imported = import(&part, "").unwrap();
    assert!(imported.notes.is_empty(), "{:?}", imported.notes);
    let mut session = open(&imported);
    let path = format!("{}/../esp/fixtures/{program}-c3.bin", env!("CARGO_MANIFEST_DIR"));
    let image = elf::raw(&std::fs::read(path).unwrap(), 0);
    session.board.load("esp", &image).unwrap();
    session.run(1.0).unwrap();
    (imported, session)
}

fn said(session: &Session, part: &str) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == part);
    lines.map(|line| line.text.as_str()).collect()
}

const OVER_USB: &str = r#""serialInterface":"USB_SERIAL_JTAG""#;

/// The program's console is the USB port: its text comes from the chip, not from the pins.
#[test]
fn text_over_usb_is_heard_from_the_chip() {
    let (imported, session) = xiao("", "usbhello");
    assert_eq!(said(&session, "esp").matches("Hello world!").count(), 1);
    assert_eq!(imported.names["$serialMonitor"], "monitor");
    assert!(!shown(&session).contains("Hello world!"), "{}", shown(&session));
}

#[test]
fn the_monitor_can_be_the_usb_port() {
    // ESP-IDF's default: the console on the first serial port, and a copy on USB.
    let (imported, session) = xiao(OVER_USB, "hello");
    assert_eq!(imported.names["$serialMonitor"], "esp");
    assert!(!imported.board.contains("monitor"), "{}", imported.board);
    assert_eq!(said(&session, "esp").matches("Hello world!").count(), 1);
    assert_eq!(said(&session, "monitor"), "");
}

/// ESP-IDF's usb_serial_jtag_echo sends back what it gets.
#[test]
fn text_typed_into_the_usb_monitor_reaches_the_program() {
    let (_, mut session) = xiao(OVER_USB, "usbecho");
    let before = said(&session, "esp").len();
    session
        .command(&json!({"part": "esp", "do": "send", "text": "HAL\n"}))
        .unwrap();
    session.run(0.2).unwrap();
    let after = said(&session, "esp");
    assert!(after[before..].contains("HAL\n"), "{after}");
}

#[test]
fn small_boards_have_their_leds_as_wired() {
    let lamp = |kind: &str| {
        let part = format!(r#"{{"id":"b","type":"{kind}"}}"#);
        let imported = import(&part, "").unwrap();
        let line = imported.board.lines().find(|line| line.contains("Device:LED"));
        line.map(str::to_owned)
    };
    // Low lights the XIAO's LED: it hangs from the supply.
    assert!(lamp("board-xiao-esp32-s3").unwrap().ends_with("A=b-LAMP K=GPIO21"));
    assert!(lamp("board-xiao-esp32-c6").unwrap().ends_with("A=b-LAMP K=GPIO15"));
    assert!(lamp("board-esp32-c3-rust-1").unwrap().ends_with("A=b-LAMP K=GND"));
    assert_eq!(lamp("board-xiao-esp32-c3"), None);
    assert_eq!(lamp("board-pi-pico-w"), None);
    // The regulator's EN of the Rust board does not reset the chip.
    let wired = import(
        r#"{"id":"b","type":"board-esp32-c3-rust-1"},{"id":"led","type":"wokwi-led"}"#,
        r#"["led:A","b:EN","",[]],["led:C","b:GND","",[]]"#,
    )
    .unwrap();
    assert!(
        wired
            .notes
            .iter()
            .any(|note| note.contains("EN is wired but does nothing")),
        "{:?}",
        wired.notes
    );
}

#[test]
fn boards_of_our_own_list_are_written_for_their_models() {
    let imported = with_c3(
        r#"{"id":"mux","type":"simple-tca9548a"},{"id":"tof","type":"simple-vl53l0x","attrs":{"distance":"350"}},
           {"id":"dac","type":"simple-pcm5102"},{"id":"mic","type":"simple-inmp441","attrs":{"spl":"80"}},
           {"id":"mp3","type":"simple-dfplayer"},{"id":"amp","type":"simple-max98357a"},{"id":"spk","type":"simple-speaker"}"#,
        r#"["esp:3V3.1","mux:VIN","",[]],["esp:GND.1","mux:GND","",[]],
           ["mux:SD2","tof:SDA","",[]],["mux:SC2","tof:SCL","",[]],["esp:3V3.1","tof:VIN","",[]],["esp:GND.1","tof:GND","",[]],
           ["esp:5V.1","dac:VIN","",[]],["esp:GND.1","dac:GND.2","",[]],["dac:GND","dac:SCK","",[]],["dac:GND","dac:BCK","",[]],["dac:GND","dac:DIN","",[]],["dac:GND","dac:LCK","",[]],
           ["esp:3V3.1","mic:VDD","",[]],["esp:GND.1","mic:GND","",[]],["esp:GND.1","mic:L/R","",[]],
           ["esp:5V.1","mp3:VCC","",[]],["esp:GND.1","mp3:GND.2","",[]],
           ["esp:5V.1","amp:VIN","",[]],["esp:GND.1","amp:GND","",[]],["amp:OUT+","spk:1","",[]],["amp:OUT-","spk:2","",[]]"#,
    );
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let mut session = open(&imported);
    for start in imported.settings["start"].as_array().into_iter().flatten() {
        session.command(start).unwrap();
    }
    session.run(0.01).unwrap();
    let states = session.states();
    for (part, kind) in [
        ("mux", "i2c-switch"),
        ("tof", "distance"),
        ("dac", "pcm5102"),
        ("mic", "inmp441"),
        ("mp3", "dfplayer"),
        ("amp", "max98357a"),
        ("spk", "speaker"),
    ] {
        assert_eq!(states[part]["kind"], kind, "{part}");
    }
    close(states["tof"]["distance"].as_f64().unwrap(), 350.0, 0.1);
    close(states["mic"]["spl"].as_f64().unwrap(), 80.0, 0.1);
    // The channel idles high from the resistors of the distance sensor's board.
    let net = line(&imported, "tof")
        .split("SDA=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_owned();
    assert!(volts(&session, &net) > 2.5, "{net}");
    session.run(0.5).unwrap();
    assert_sound(&session);
}

#[test]
fn a_supply_is_enough_for_a_circuit_without_a_controller() {
    let parts = r#"{"id":"v","type":"wokwi-vcc"},{"id":"g","type":"wokwi-gnd"},
        {"id":"r1","type":"wokwi-resistor","attrs":{"value":"1k"}},
        {"id":"c1","type":"simple-capacitor","attrs":{"value":"33uF"}}"#;
    let wires = r#"["v:VCC","r1:1","",[]],["r1:2","c1:1","",[]],["c1:2","g:GND","",[]]"#;
    let imported = import(parts, wires).unwrap();
    assert_eq!((imported.controller.as_str(), imported.chip.as_str()), ("", ""));
    assert_eq!(line(&imported, "c1"), "c1 33uF Symbol=Device:C: 1=c1-1 2=GND");
    let mut session = open(&imported);
    session.run(0.5).unwrap();
    // Far longer than 1 k times 33 u: charged to the supply.
    close(volts(&session, "c1-1"), 5.0, 0.01);
    let without = import(r#"{"id":"r1","type":"wokwi-resistor"}"#, "").unwrap_err();
    assert_eq!(without[1], "for a circuit without one, add a 5 V supply");
}

#[test]
fn a_part_named_by_its_model_keeps_that_name_and_a_loose_part_is_left_off() {
    let parts = r#"{"id":"v","type":"wokwi-vcc"},{"id":"g","type":"wokwi-gnd"},
        {"id":"q1","type":"simple-npn","attrs":{"model":"2N3904"}},
        {"id":"q2","type":"simple-pnp"},{"id":"u1","type":"simple-ne555"}"#;
    let wires = r#"["v:VCC","q1:C","red"],["g:GND","q1:E","black"],["v:VCC","q1:B","red"]"#;
    let imported = import(parts, wires).unwrap();
    assert_eq!(
        line(&imported, "model-q1"),
        "model-q1 2N3904 Symbol=Model:npn: C=5V B=5V E=GND"
    );
    assert!(!imported.board.contains("model-q2") && !imported.board.contains("NE555"));
    open(&imported);
}

#[test]
fn the_can_module_has_its_controller_and_transceiver() {
    let imported = with_c3(
        r#"{"id":"can","type":"simple-mcp2515"},{"id":"open","type":"simple-mcp2515","attrs":{"termination":"off"}}"#,
        r#"["esp:5V.1","can:VCC","",[]],["esp:GND.1","can:GND","",[]],["esp:5","can:SCK","",[]],
           ["esp:5V.1","open:VCC","",[]],["esp:GND.1","open:GND","",[]],["can:H","open:H","",[]],["can:L","open:L","",[]]"#,
    );
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let controller = line(&imported, "can");
    assert!(
        controller.contains(" MCP2515 ") && controller.contains("TXCAN=can-TXCAN"),
        "{controller}"
    );
    assert!(line(&imported, "can-bus").contains("TXD=can-TXCAN"));
    assert_eq!(
        imported.board.matches(" 120 Symbol=Device:R").count(),
        1,
        "{}",
        imported.board
    );
    let mut session = open(&imported);
    session.run(0.005).unwrap();
    assert_eq!(session.states()["can"]["mode"], "configuration");
}
