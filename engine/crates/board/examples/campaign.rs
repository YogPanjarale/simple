//! Breaks a board in every way of one kind and shows whether its test script notices:
//! `campaign opens board.kicad_pcb project.json test.json U1=app.elf`
//!
//! Kinds: `opens`, `shorts`, `missing`. The test script is the JSON file with `steps`.

use board::faults::propose;
use board::script::campaign;
use board::{Session, chips};
use serde_json::Value;
use silicon::elf;

fn main() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let kind = arguments.next().ok_or("the kind of fault comes first, then files")?;
    let (mut files, mut firmware, mut test) = (Vec::new(), Vec::new(), Value::Null);
    let read = |name: &str| std::fs::read(name).map_err(|error| format!("{name}: {error}"));
    for name in arguments {
        if let Some((part, name)) = name.split_once('=') {
            let (name, base) = name.split_once("@0x").unwrap_or((name, "0"));
            let base = u32::from_str_radix(base, 16).map_err(|error| format!("{name}: {error}"))?;
            let bytes = read(name)?;
            let image = if name.ends_with(".elf") {
                elf::elf(&bytes).map_err(|error| format!("{name}: {error:?}"))?
            } else {
                // `U1=app.bin@0x10000000` says where a plain image goes; without it at 0.
                elf::raw(&bytes, base)
            };
            firmware.push((part.to_string(), image));
            continue;
        }
        let bytes = read(&name)?;
        if let Some(script) = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(|value| value["steps"].is_array())
        {
            test = script;
            continue;
        }
        files.push((name, bytes));
    }
    // Steps after `stop` are for the good board only.
    let steps = test["steps"].as_array().ok_or("no JSON file with steps")?;
    let steps = steps
        .iter()
        .take_while(|step| step["stop"].is_null())
        .cloned()
        .collect();
    test["steps"] = Value::Array(steps);

    let open = |faults: &[Value]| {
        let mut session = Session::open_with(&files, &chips::registry, faults)?;
        for (part, image) in &firmware {
            session.board.load(part, image)?;
        }
        Ok(session)
    };
    let faults = propose(&open(&[])?.board, &kind);
    let workers = std::thread::available_parallelism().map_or(1, |workers| workers.get());
    let start = std::time::Instant::now();
    let result = campaign(&open, &test, &faults, workers)?;
    for fault in result["faults"].as_array().into_iter().flatten() {
        println!(
            "{:7} {} {}",
            fault["verdict"].as_str().unwrap_or(""),
            fault["fault"].as_str().unwrap_or(""),
            fault["findings"]
        );
    }
    println!(
        "{} faults in {:.1} s on {workers} threads: {}",
        faults.len(),
        start.elapsed().as_secs_f64(),
        result["count"]
    );
    Ok(())
}
