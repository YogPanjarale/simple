//! KiCad boards as the page hands them over.

mod common;

use common::root;
use serde_json::{json, Value};
use studio::{Engine, Project};

fn open(board: &str, settings: Option<Value>) -> Result<Engine, String> {
    let fixtures = root().join("../engine/crates/board/fixtures");
    let mut files = vec![
        (
            "my/board.kicad_pcb".to_string(),
            std::fs::read(fixtures.join(board)).unwrap(),
        ),
        (
            "my/hello-c3.bin".to_string(),
            std::fs::read(root().join("projects/esp-serial/hello-c3.bin")).unwrap(),
        ),
    ];
    if let Some(settings) = settings {
        files.push(("my/project.json".into(), settings.to_string().into_bytes()));
    }
    Engine::open(Project {
        id: "own".into(),
        files,
        rom: None,
    })
}

#[test]
fn a_board_with_a_battery_needs_nothing_but_its_program() {
    let start = std::time::Instant::now();
    let mut engine = open("console/console-fixed.kicad_pcb", None).unwrap();
    eprintln!("opened in {:?}", start.elapsed());
    let pcb = engine.describe()["pcb"].clone();
    eprintln!(
        "{} bytes, box {}, nets {}",
        pcb.to_string().len(),
        pcb["box"],
        pcb["nets"]
    );
    assert_eq!(
        pcb["settings"]["firmware"],
        json!({"U1.MCU": "my/hello-c3.bin"})
    );
    assert!(pcb["settings"]["power"].is_null());
    assert_eq!(pcb["settings"]["parts"]["BT1"]["kind"], "battery");
    engine
        .command(&json!({"part": "SW9", "do": "press"}))
        .unwrap();
    engine.run(0.01).unwrap();
    assert!(
        engine.snapshot()["parts"]["U1.MCU"]["volts"]
            .as_f64()
            .unwrap()
            > 3.0
    );
}

#[test]
fn the_page_can_say_where_power_comes_in() {
    let power = json!({"power": [{"net": "+3V3", "volts": 3.3}]});
    let mut engine = open("console/console-fixed.kicad_pcb", Some(power.clone())).unwrap();
    let settings = engine.describe()["pcb"]["settings"].clone();
    assert_eq!(settings["power"], power["power"]);
    engine.run(1.0).unwrap();
    let snapshot = engine.snapshot();
    let text = snapshot["serial"].as_array().unwrap().iter();
    let text: String = text.filter_map(|line| line["text"].as_str()).collect();
    assert!(text.contains("Hello world!"), "{text}");
}

#[test]
fn two_boards_are_a_question_and_a_broken_one_names_its_line() {
    let project = |files: &[(&str, &str)]| Project {
        id: "own".into(),
        files: files
            .iter()
            .map(|(name, text)| (name.to_string(), text.as_bytes().to_vec()))
            .collect(),
        rom: None,
    };
    let two = Engine::open(project(&[("a.kicad_pcb", ""), ("b.kicad_pcb", "")]));
    assert!(two.err().unwrap().contains("more than one .kicad_pcb"));
    let broken = Engine::open(project(&[(
        "a.kicad_pcb",
        "(kicad_pcb\n(version 20240108)\n(via)",
    )]));
    assert!(broken.err().unwrap().starts_with("a.kicad_pcb: "));
}

/// The page plays a script in small pieces, and a mistake in it does not stop the board.
#[test]
fn a_run_through_is_played() {
    let open = |script: Value| {
        let fixtures = root().join("../engine/crates/board/fixtures/console");
        let board = std::fs::read(fixtures.join("console-fixed.kicad_pcb")).unwrap();
        Engine::open(Project {
            id: "own".into(),
            files: vec![
                ("my/board.kicad_pcb".into(), board),
                ("my/test.json".into(), script.to_string().into_bytes()),
            ],
            rom: None,
        })
    };
    let steps = json!([
        {"press": "SW9"},
        {"expect": {"within": "50ms", "volts": {"+3V3": [3.2, 3.4]}}},
        {"release": "SW9"},
    ]);
    let mut engine = open(json!({ "steps": steps })).unwrap();
    assert_eq!(engine.describe()["script"]["steps"], steps);
    engine.run(0.002).unwrap();
    assert!(engine.snapshot()["play"].is_null());
    engine.command(&json!({"do": "play"})).unwrap();
    for _ in 0..40 {
        engine.run(0.002).unwrap();
    }
    let snapshot = engine.snapshot();
    assert_eq!(snapshot["play"]["passed"], true, "{}", snapshot["play"]);
    assert_eq!(snapshot["play"]["steps"].as_array().unwrap().len(), 3);
    assert!((snapshot["t"].as_f64().unwrap() - 0.082).abs() < 1e-9);

    let mut engine = open(json!({"steps": [{"press": "SW99"}]})).unwrap();
    engine.command(&json!({"do": "play"})).unwrap();
    engine.run(0.002).unwrap();
    engine.run(0.002).unwrap();
    let snapshot = engine.snapshot();
    assert!(snapshot["play"]["error"].as_str().unwrap().contains("SW99"));
    assert!((snapshot["t"].as_f64().unwrap() - 0.004).abs() < 1e-9);
    assert!(open(json!({"steps": 5})).is_err());
}
