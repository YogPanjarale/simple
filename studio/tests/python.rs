//! Python on a Pico. MicroPython and the boot ROM are not included: `MICROPYTHON=/path/rp2.uf2`
//! names the file; without it these tests say so and are skipped.

mod common;

use common::root;
use studio::{Engine, Project};

fn start(files: &[(&str, &str)]) -> Option<Result<Engine, String>> {
    let rom = std::fs::read(root().join("../engine/crates/rp2/rom/rp2040-b2.elf"));
    let python = std::env::var("MICROPYTHON")
        .ok()
        .and_then(|path| std::fs::read(path).ok());
    let (Ok(rom), Some(python)) = (rom, python) else {
        println!("skipped: needs MICROPYTHON=... and the boot ROM");
        return None;
    };
    let diagram = br#"{"version": 1, "parts": [
        {"type": "wokwi-pi-pico", "id": "pico", "attrs": {}},
        {"type": "wokwi-resistor", "id": "r1", "attrs": {"value": "220"}},
        {"type": "wokwi-led", "id": "led", "attrs": {"color": "red"}}],
        "connections": [["pico:GP15", "r1:1", "", []], ["r1:2", "led:A", "", []], ["led:C", "pico:GND.1", "", []]]}"#;
    let mut all = vec![
        ("lamp/diagram.json".to_string(), diagram.to_vec()),
        ("lamp/python.uf2".into(), python),
    ];
    all.extend(
        files
            .iter()
            .map(|(name, text)| (format!("lamp/{name}"), text.as_bytes().to_vec())),
    );
    Some(Engine::open(Project {
        id: "own".into(),
        files: all,
        rom: Some(rom),
    }))
}

/// The serial text and the findings of so many seconds.
fn said(engine: &mut Engine, seconds: f64) -> (String, Vec<String>) {
    let (mut text, mut found) = (String::new(), Vec::new());
    for _ in 0..(seconds / 0.05) as usize {
        engine.run(0.05).unwrap();
        let snapshot = engine.snapshot();
        for line in snapshot["serial"].as_array().unwrap() {
            text += line["text"].as_str().unwrap();
        }
        let findings = snapshot["findings"].as_array().unwrap();
        found.extend(
            findings
                .iter()
                .map(|finding| finding["message"].as_str().unwrap().to_string()),
        );
    }
    (text, found)
}

#[test]
fn a_python_file_runs_and_lights_the_led() {
    let main = "from machine import Pin\nimport time\nfrom parts.names import WHO\nled = Pin(15, Pin.OUT)\n\
                print('hello', WHO, 'it\\'s \\\\ ü')\nwhile True:\n    led.on()\n    time.sleep_ms(100)\n";
    // Longer than one command, and in a folder.
    let names = format!(
        "{}WHO = 'pico'\n",
        "# a remark that makes the file longer\n".repeat(40)
    );
    let Some(engine) = start(&[("main.py", main), ("parts/names.py", &names)]) else {
        return;
    };
    let mut engine = engine.unwrap();
    let (text, found) = said(&mut engine, 4.0);
    assert!(found.is_empty(), "{found:?}");
    assert!(text.contains("hello pico it's \\ ü"), "{text:?}");
    // How the files got there is not what the program says.
    assert!(
        !text.contains("raw REPL") && !text.contains('\u{4}') && !text.contains("OK"),
        "{text:?}"
    );
    let parts = &engine.snapshot()["parts"];
    let led = parts
        .as_object()
        .unwrap()
        .values()
        .find(|part| part["kind"] == "led")
        .unwrap();
    assert!(led["amps"].as_f64().unwrap() > 0.003, "{led}");
}

#[test]
fn a_mistake_in_the_python_is_told_by_python() {
    let Some(engine) = start(&[("blink.py", "print('begin')\nled.on()\n")]) else {
        return;
    };
    let mut engine = engine.unwrap();
    let (text, found) = said(&mut engine, 4.0);
    assert!(
        text.contains("begin") && text.contains("NameError"),
        "{text:?}"
    );
    assert_eq!(
        found,
        ["the Python program stopped in line 2 of main.py: NameError: name 'led' isn't defined"]
    );
}

#[test]
fn only_an_error_that_ends_the_program_is_a_finding() {
    let caught =
        "import sys\ntry:\n 1/0\nexcept Exception as e:\n sys.print_exception(e)\nprint('done')\n";
    let Some(engine) = start(&[("main.py", caught)]) else {
        return;
    };
    let (text, found) = said(&mut engine.unwrap(), 3.0);
    assert!(
        text.contains("ZeroDivisionError") && text.contains("done"),
        "{text:?}"
    );
    assert!(found.is_empty(), "{found:?}");
}
