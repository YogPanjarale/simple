//! Every likely defect on a demo board, one at a time, played through its whole script. Takes
//! long and needs the board's own program, so it runs only when asked:
//! `CAMPAIGN=musickit PROGRAM=.../musickit.bin REPORT=out.json cargo test --test campaign -- --ignored`

use board::Session;
use board::faults::{describe, propose};
use board::script::campaign;
use serde_json::{Value, json};

#[test]
#[ignore = "takes long; needs CAMPAIGN, PROGRAM and REPORT"]
fn every_likely_defect() {
    let name = std::env::var("CAMPAIGN").expect("CAMPAIGN names a folder in studio/projects");
    let program = std::fs::read(std::env::var("PROGRAM").expect("PROGRAM is the board's program")).unwrap();
    let report = std::env::var("REPORT").expect("REPORT is the file to write");
    // Only the faults with this in their description.
    let only = std::env::var("ONLY").unwrap_or_default();
    let workers = std::env::var("WORKERS").map_or(4, |text| text.parse().unwrap());
    let image = silicon::elf::raw(&program, 0);

    let folder = format!("{}/../../../studio/projects/{name}", env!("CARGO_MANIFEST_DIR"));
    let read = |file: &str| std::fs::read(format!("{folder}/{file}"));
    let script: Value = serde_json::from_slice(&read("test-designed.json").unwrap()).unwrap();
    let (board, chip) = match name.as_str() {
        "console" => ("console.kicad_pcb", "U1.MCU"),
        _ => ("music-kit.kicad_pcb", "U2.MCU"),
    };
    let copper = read(board).unwrap();
    let battery = json!({"board": board, "parts": {"BT1": {"kind": "battery", "mah": 2000, "soc": 0.8}}});
    let settings = read("project.json").map_or(battery, |bytes| serde_json::from_slice(&bytes).unwrap());

    let open = |faults: &[Value]| {
        let mut settings = settings.clone();
        settings["faults"] = json!(faults);
        let files = [
            (board.to_string(), copper.clone()),
            ("project.json".to_string(), settings.to_string().into_bytes()),
        ];
        let mut session = Session::open(&files, &board::chips::registry)?;
        session.board.load(chip, &image)?;
        Ok(session)
    };
    // A run that was stopped goes on where it was; what had no answer is tried again.
    let mut all: Vec<Value> = std::fs::read(&report).map_or(vec![], |bytes| serde_json::from_slice(&bytes).unwrap());
    all.retain(|fault| fault["verdict"] != "error");
    let good = open(&[]).unwrap();
    for kind in ["missing", "opens", "shorts"] {
        // In pieces, so that a stopped run leaves what it has found.
        let mut left = propose(&good.board, kind);
        left.retain(|fault| all.iter().all(|done| done["spec"] != *fault));
        left.retain(|fault| describe(fault).contains(&only));
        for faults in left.chunks(16 * workers) {
            let result = campaign(&open, &script, faults, workers).unwrap();
            all.extend(result["faults"].as_array().unwrap().clone());
            std::fs::write(&report, serde_json::to_string_pretty(&all).unwrap()).unwrap();
            let count = |verdict: &str| all.iter().filter(|fault| fault["verdict"] == verdict).count();
            let counts = ["caught", "seen", "missed", "error"].map(|verdict| format!("{verdict} {}", count(verdict)));
            println!("{kind}: {} faults so far: {}", all.len(), counts.join(", "));
        }
    }
}
