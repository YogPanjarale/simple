//! The XIAO SAMD21 example of the Studio, from its drawing to what the parts show.

use board::Session;
use diagram::{to_board, wokwi};
use serde_json::json;
use silicon::chip::Severity;
use silicon::elf;

fn shown(session: &Session) -> String {
    let lines = session.board.console.iter().filter(|line| line.part == "monitor");
    lines.map(|line| line.text.as_str()).collect()
}

#[test]
fn a_xiao_shows_the_light_on_its_display() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../studio/projects/xiaolight");
    let text = std::fs::read_to_string(format!("{folder}/diagram.json")).unwrap();
    let imported = to_board(&wokwi(&text).unwrap()).unwrap();
    assert!(imported.missing.is_empty(), "{:?}", imported.missing);
    let files = vec![
        ("board.txt".to_string(), imported.board.clone().into_bytes()),
        ("board.json".to_string(), imported.settings.to_string().into_bytes()),
    ];
    let mut session = Session::open(&files, &board::chips::registry).unwrap();
    let program = std::fs::read(format!("{folder}/xiaolight.elf")).unwrap();
    session.board.load("xiao", &elf::elf(&program).unwrap()).unwrap();
    session.run(0.3).unwrap();
    assert!(
        shown(&session).starts_with("XIAO is running\r\nlight "),
        "{:?} {:#?} {:#?}",
        shown(&session),
        session.board.findings,
        session.states()
    );
    let before = session.states()["oled"].clone();
    session
        .command(&json!({"part": "light", "do": "lux", "value": 1.0}))
        .unwrap();
    session.run(0.7).unwrap();
    assert!(session.states()["oled"] != before, "{before}");
    let wrong: Vec<_> = session
        .board
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Note)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(shown(&session).contains("light 3 %"), "{}", shown(&session));
}
