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
