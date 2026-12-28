use serde_json::Value;
use std::path::PathBuf;
use studio::{Engine, Project};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn project(id: &str) -> Project {
    let directory = root().join("projects").join(id);
    let firmware = match id {
        "esp-serial" => "hello-c3.bin",
        "led-button" => "hello_gpio_irq.elf",
        "display" => "handheld.elf",
        _ => panic!("unknown test project"),
    };
    let files = ["board.txt", "project.json", firmware]
        .into_iter()
        .map(|name| {
            let path = directory.join(name);
            (
                format!("projects/{id}/{name}"),
                std::fs::read(path).unwrap(),
            )
        })
        .collect();
    let rom = (id != "esp-serial")
        .then(|| std::fs::read(root().join("../engine/crates/rp2/rom/rp2040-b2.elf")).unwrap());
    Project {
        id: id.into(),
        files,
        rom,
    }
}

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
fn esp32c3_serial_comes_from_firmware() {
    let mut engine = Engine::open(project("esp-serial")).unwrap();
    engine.run(1.0).unwrap();
    let snapshot = engine.snapshot();
    assert!(serial(&snapshot).contains("Hello world!\r\n"));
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
