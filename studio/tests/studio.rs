mod common;

use common::{project, root};
use serde_json::Value;
use studio::{Engine, Project};

fn serial(snapshot: &Value) -> String {
    snapshot["serial"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|line| line["text"].as_str())
        .collect()
}

fn button_snapshot() -> Value {
    let mut engine = Engine::open(project("led-button")).unwrap();
    engine.run(1.2).unwrap();
    engine.snapshot();
    engine
        .command(&serde_json::json!({"part": "SW1", "do": "press"}))
        .unwrap();
    let pressed = engine.snapshot();
    assert_eq!(pressed["parts"]["SW1"]["closed"], true);
    assert!(pressed["parts"]["D1"]["amps"].as_f64().unwrap() > 0.001);
    engine.run(0.08).unwrap();
    engine
        .command(&serde_json::json!({"part": "SW1", "do": "release"}))
        .unwrap();
    engine.run(0.08).unwrap();
    engine.snapshot()
}

#[test]
fn button_reaches_firmware() {
    let snapshot = button_snapshot();
    assert_eq!(
        serial(&snapshot),
        "GPIO 2 EDGE_FALL\r\nGPIO 2 EDGE_RISE\r\n"
    );
    // The wasm test in `test/` compares its own snapshot with this one.
    let target = concat!(env!("CARGO_MANIFEST_DIR"), "/target");
    std::fs::create_dir_all(target).unwrap();
    std::fs::write(
        format!("{target}/native-snapshot.json"),
        snapshot.to_string(),
    )
    .unwrap();
}

#[test]
fn serial_text_of_every_esp32_project_comes_from_firmware() {
    for id in ["esp-serial", "esp32-serial", "s3-serial"] {
        let mut engine = Engine::open(project(id)).unwrap();
        engine.run(1.0).unwrap();
        let snapshot = engine.snapshot();
        assert!(serial(&snapshot).contains("Hello world!\r\n"), "{id}");
    }
}

#[test]
fn an_esp32_c6_opens_and_speaks() {
    let board = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND\n\
                 U1 ESP32-C6: 3V3=3V3 GND=GND EN=3V3 GPIO16=TX GPIO9=3V3\n\
                 U2 script: VDD=3V3 GND=GND IO1=TX";
    let settings = r#"{"board": "board.txt", "firmware": {"U1": "hello-c6.bin"},
        "parts": {"U2": {"script": "uarton 1 115200\nin 1\nwait 3s"}}}"#;
    let program = root().join("../engine/crates/esp/fixtures/hello-c6.bin");
    let mut engine = Engine::open(Project {
        id: "c6".into(),
        files: vec![
            ("board.txt".into(), board.into()),
            ("project.json".into(), settings.into()),
            ("hello-c6.bin".into(), std::fs::read(program).unwrap()),
        ],
        rom: None,
    })
    .unwrap();
    engine.run(1.0).unwrap();
    assert!(serial(&engine.snapshot()).contains("Hello world!\r\n"));
}

#[test]
fn display_picture_comes_over_i2c() {
    let mut engine = Engine::open(project("display")).unwrap();
    for _ in 0..10 {
        engine.run(0.005).unwrap();
    }
    engine.snapshot();
    let screen = engine.screen("M1").unwrap().unwrap();
    assert_eq!((screen.width, screen.height), (128, 64));
    let lit = screen
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|pixel| pixel[0] > 100)
        .count();
    assert_eq!(lit, 192);
}

#[test]
fn broken_input_is_an_error_and_a_new_project_opens() {
    let broken = Project {
        id: "esp-serial".into(),
        files: vec![("board.txt".into(), b"this is not a circuit".to_vec())],
        rom: None,
    };
    assert!(Engine::open(broken).is_err());
    let mut engine = Engine::open(project("esp-serial")).unwrap();
    engine.run(0.001).unwrap();
    assert_eq!(engine.snapshot()["t"], 0.001);
}

#[test]
fn pico_project_without_a_rom_says_why() {
    let mut project = project("led-button");
    project.rom = None;
    let error = Engine::open(project).err().unwrap();
    assert!(error.contains("needs the RP2040 boot ROM file"));
    assert!(!root().join("projects/led-button/rp2040-b2.elf").exists());
}

/// Opens an example the way the page does: the diagram and the one program.
fn imported(id: &str, program: &str) -> Engine {
    let directory = root().join("projects").join(id);
    let files = ["diagram.json", program].map(|name| {
        (
            format!("projects/{id}/{name}"),
            std::fs::read(directory.join(name)).unwrap(),
        )
    });
    let rom = std::fs::read(root().join("../engine/crates/rp2/rom/rp2040-b2.elf")).ok();
    Engine::open(Project {
        id: id.into(),
        files: files.into(),
        rom,
    })
    .unwrap()
}

#[test]
fn a_wokwi_breadboard_fades_its_leds() {
    let mut engine = imported("wokwi-fade", "fade-c3.bin");
    let about = engine.describe()["imported"].clone();
    assert_eq!(about["missing"], serde_json::json!([]));
    assert_eq!(about["names"]["led1"], "led1");
    // The program goes up for three seconds, on GPIO8 and inverted on GPIO4. The current is
    // averaged over one period of 250 us in ten steps that are no fraction of it.
    let light = |engine: &mut Engine, led: &str| {
        let mut sum = 0.0;
        for _ in 0..40 {
            engine.run(0.000_056).unwrap();
            sum += engine.snapshot()["parts"][led]["amps"]
                .as_f64()
                .unwrap()
                .max(0.0);
        }
        sum / 40.0
    };
    engine.run(1.0).unwrap();
    let early = (light(&mut engine, "led1"), light(&mut engine, "led2"));
    engine.run(1.5).unwrap();
    let late = (light(&mut engine, "led1"), light(&mut engine, "led2"));
    assert!(
        late.0 > 1.5 * early.0 && early.0 > 1e-5,
        "{early:?} {late:?}"
    );
    assert!(
        late.1 < 0.9 * early.1 && late.1 > 1e-6,
        "{early:?} {late:?}"
    );
}

#[test]
fn a_wokwi_knob_changes_what_the_program_measures() {
    let mut engine = imported("wokwi-knob", "adc-c3.bin");
    let last = |engine: &mut Engine| {
        engine.run(2.1).unwrap();
        let text = serial(&engine.snapshot());
        let line = text
            .lines()
            .rfind(|line| line.contains("Channel[2] Cali Voltage"))
            .unwrap_or_else(|| panic!("{text}"));
        let value = line
            .split("Voltage: ")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap();
        value.parse::<f64>().unwrap()
    };
    // The diagram puts it at 700 of 1023.
    let first = last(&mut engine);
    assert!((first - 3300.0 * 700.0 / 1023.0).abs() < 40.0, "{first} mV");
    engine
        .command(&serde_json::json!({"part": "pot1", "do": "turn", "value": 0.25}))
        .unwrap();
    let second = last(&mut engine);
    assert!((second - 825.0).abs() < 40.0, "{second} mV");
}

#[test]
fn a_wokwi_button_reaches_a_pico() {
    let mut engine = imported("wokwi-button", "hello_gpio_irq.elf");
    engine.run(1.2).unwrap();
    assert!(engine.snapshot()["parts"]["led1"]["amps"].as_f64().unwrap() < 1e-6);
    engine
        .command(&serde_json::json!({"part": "btn1", "do": "press"}))
        .unwrap();
    engine.run(0.05).unwrap();
    let pressed = engine.snapshot();
    assert!(pressed["parts"]["led1"]["amps"].as_f64().unwrap() > 1e-3);
    assert!(serial(&pressed).contains("GPIO 2 EDGE_FALL"), "{pressed}");
}

/// The run-throughs beside the diagrams, as the page plays them.
#[test]
fn the_run_throughs_of_the_examples_pass_without_a_finding() {
    for id in ["tilt", "remote", "scale"] {
        let program = format!("{id}.bin");
        let files = ["diagram.json", "test.json", &program].map(|name| {
            (
                format!("projects/{id}/{name}"),
                std::fs::read(root().join("projects").join(id).join(name)).unwrap(),
            )
        });
        let mut engine = Engine::open(Project {
            id: id.into(),
            files: files.into(),
            rom: None,
        })
        .unwrap();
        engine.command(&serde_json::json!({"do": "play"})).unwrap();
        engine.run(6.0).unwrap();
        let snapshot = engine.snapshot();
        assert_eq!(
            snapshot["play"]["finished"], true,
            "{id} {}",
            snapshot["play"]
        );
        assert_eq!(
            snapshot["play"]["passed"], true,
            "{id} {}",
            snapshot["play"]
        );
        let findings = snapshot["findings"].as_array().into_iter().flatten();
        let wrong: Vec<_> = findings
            .filter(|finding| finding["severity"] != "note")
            .collect();
        assert!(wrong.is_empty(), "{id} {wrong:?}");
    }
}

#[test]
fn an_import_says_what_it_cannot_do() {
    let open = |diagram: &str, files: &[&str]| {
        let mut all = vec![("diagram.json".to_string(), diagram.as_bytes().to_vec())];
        all.extend(
            files
                .iter()
                .map(|name| (name.to_string(), b"\xe9 no program".to_vec())),
        );
        Engine::open(Project {
            id: "own".into(),
            files: all,
            rom: None,
        })
    };
    let esp = r#"{"id":"esp","type":"board-esp32-c3-devkitm-1"}"#;
    let uno = r#"{"parts":[{"id":"uno","type":"wokwi-arduino-mega"}],"connections":[]}"#;
    let error = open(uno, &["a.bin"]).err().unwrap();
    assert!(error.contains("uno (wokwi-arduino-mega)"), "{error}");
    let alone = format!(r#"{{"parts":[{esp}],"connections":[]}}"#);
    assert!(open(&alone, &[]).err().unwrap().contains("no program"));
    assert!(open(&alone, &["a.bin", "b.elf"])
        .err()
        .unwrap()
        .contains("more than one program"));
    assert!(open("{", &["a.bin"])
        .err()
        .unwrap()
        .contains("diagram.json"));

    let more = format!(
        r#"{{"parts":[{esp},{{"id":"arm","type":"wokwi-not-a-part"}},{{"id":"bz1","type":"wokwi-buzzer"}}],
            "connections":[["arm:A-","esp:4","",[]],["bz1:1","esp:5","",[]],["bz1:2","esp:GND.1","",[]]]}}"#
    );
    let mut engine = open(&more, &["a.bin"]).unwrap();
    let missing = engine.describe()["imported"]["missing"].to_string();
    assert!(missing.contains("arm (wokwi-not-a-part)"), "{missing}");
    // A buzzer is either simulated or named, whatever this copy of the engine has.
    let sounds = engine.snapshot()["parts"].get("bz1").is_some();
    assert_ne!(sounds, missing.contains("bz1 (wokwi-buzzer)"), "{missing}");
}

#[test]
fn a_speaker_hands_over_each_sample_once() {
    let board = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=A 2=GND\nLS1 8R Symbol=Device:Speaker Sim.Params=w=2: 1=A 2=GND";
    let mut engine = Engine::open(Project {
        id: "speaker".into(),
        files: vec![
            ("board.txt".into(), board.into()),
            ("project.json".into(), "{}".into()),
        ],
        rom: None,
    })
    .unwrap();
    engine.run(0.01).unwrap();
    let (rate, first) = engine.sound("LS1").unwrap();
    assert_eq!((rate, first.len()), (48_000, 480));
    engine.run(0.005).unwrap();
    assert_eq!(engine.sound("LS1").unwrap().1.len(), 240);
    assert!(engine.sound("LS1").unwrap().1.is_empty());
    assert!(engine.sound("V1").is_none());
}

#[test]
fn a_wokwi_card_holds_the_files_of_the_project() {
    let program = std::fs::read(root().join("projects/wokwi-knob/adc-c3.bin")).unwrap();
    let diagram = br#"{"parts":[{"id":"esp","type":"board-esp32-c3-devkitm-1"},{"id":"sd","type":"wokwi-microsd-card"}],"connections":[]}"#;
    let used = |more: &[(&str, &[u8])]| {
        let mut files = vec![
            ("p/diagram.json".to_string(), diagram.to_vec()),
            ("p/adc-c3.bin".to_string(), program.clone()),
        ];
        files.extend(
            more.iter()
                .map(|(name, bytes)| (name.to_string(), bytes.to_vec())),
        );
        let project = Project {
            id: "own".into(),
            files,
            rom: None,
        };
        let mut engine = Engine::open(project).unwrap();
        engine.snapshot()["parts"]["sd"]["used"].as_u64().unwrap()
    };
    // Partition table, boot sector, two tables, the directory and the diagram itself.
    assert_eq!(used(&[]), 6);
    assert_eq!(
        used(&[
            ("p/sketch.ino", b"void setup() {}"),
            ("p/wokwi.toml", b"[wokwi]")
        ]),
        7
    );
    // The folder `sdcard` alone fills the card when there is one; a .bin in it is data.
    assert_eq!(
        used(&[("p/sketch.ino", b"x"), ("p/sdcard/data.bin", b"\xff\x00")]),
        6
    );
}

#[test]
fn a_test_script_of_a_wokwi_project_uses_the_names_of_the_diagram() {
    let script = serde_json::json!({"name": "the button", "go_on": true, "steps": [
        {"wait": "10ms"},
        {"press": "btn1"},
        {"expect": {"within": "3s", "serial": {"$serialMonitor": "Cali Voltage"},
            "state": {"led1": {"amps": [0.001, 1]}}}},
        {"do": {"part": "btn1", "do": "release"}},
        {"expect": {"state": {"rgb:R": {"amps": [0.5, 1]}}}}
    ]});
    // A button that lights an LED by itself, and a part that is three parts on the board.
    let diagram = serde_json::json!({
        "parts": [{"id": "esp", "type": "board-esp32-c3-devkitm-1"}, {"id": "btn1", "type": "wokwi-pushbutton"},
            {"id": "r1", "type": "wokwi-resistor", "attrs": {"value": "330"}}, {"id": "led1", "type": "wokwi-led"},
            {"id": "rgb", "type": "wokwi-rgb-led"}],
        "connections": [["btn1:1.l", "esp:3V3.1", "", []], ["btn1:2.l", "r1:1", "", []], ["r1:2", "led1:A", "", []],
            ["led1:C", "esp:GND.1", "", []]]
    });
    let program = std::fs::read(root().join("projects/wokwi-knob/adc-c3.bin")).unwrap();
    let mut engine = Engine::open(Project {
        id: "own".into(),
        files: vec![
            ("p/diagram.json".into(), diagram.to_string().into_bytes()),
            ("p/test.json".into(), script.to_string().into_bytes()),
            ("p/adc-c3.bin".into(), program),
        ],
        rom: None,
    })
    .unwrap();
    // The page shows the script as it was written.
    assert_eq!(engine.describe()["script"], script);
    engine.command(&serde_json::json!({"do": "play"})).unwrap();
    engine.run(3.5).unwrap();
    let play = engine.snapshot()["play"].clone();
    assert_eq!(play["finished"], true, "{play}");
    let marks: Vec<_> = play["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["ok"].clone())
        .collect();
    assert_eq!(
        marks,
        [true, true, true, true, false].map(Value::Bool),
        "{play}"
    );
    assert_eq!(play["steps"][4]["step"], script["steps"][4]);
    let why = play["steps"][4]["why"][0].as_str().unwrap();
    assert!(why.starts_with("rgb:R is "), "{why}");
    let coverage = &play["coverage"];
    let list = |key: &str| {
        let parts = coverage[key].as_array().unwrap().iter();
        let mut parts: Vec<_> = parts.filter_map(Value::as_str).collect();
        parts.sort_unstable();
        parts
    };
    assert_eq!(
        list("checked"),
        ["$serialMonitor", "led1", "rgb:R"],
        "{coverage}"
    );
    assert_eq!(coverage["used"], serde_json::json!(["btn1"]), "{coverage}");
    // What the board carries besides the diagram (supplies, pull-ups) is not listed.
    assert_eq!(list("never"), ["esp", "r1", "rgb:B", "rgb:G"], "{coverage}");
}

#[test]
fn a_test_script_reads_the_usb_port_when_it_is_the_monitor() {
    let diagram = serde_json::json!({"connections": [], "parts": [
        {"id": "esp", "type": "board-xiao-esp32-c3", "attrs": {"serialInterface": "USB_SERIAL_JTAG"}}]});
    let script = serde_json::json!({"name": "hello", "steps": [
        {"expect": {"within": "1s", "serial": {"$serialMonitor": "Hello world!"}}}]});
    let program =
        std::fs::read(root().join("../engine/crates/esp/fixtures/usbhello-c3.bin")).unwrap();
    let mut engine = Engine::open(Project {
        id: "own".into(),
        files: vec![
            ("p/diagram.json".into(), diagram.to_string().into_bytes()),
            ("p/test.json".into(), script.to_string().into_bytes()),
            ("p/usbhello-c3.bin".into(), program),
        ],
        rom: None,
    })
    .unwrap();
    engine.command(&serde_json::json!({"do": "play"})).unwrap();
    engine.run(1.5).unwrap();
    let play = engine.snapshot()["play"].clone();
    assert_eq!(play["passed"], true, "{play}");
    assert_eq!(
        play["coverage"]["checked"],
        serde_json::json!(["esp"]),
        "{play}"
    );
}
