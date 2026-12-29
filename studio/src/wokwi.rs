//! Turns an opened Wokwi diagram into the board text and settings of a project.

use board::parts::{self, Spec};
use diagram::{Diagram, Imported};
use serde_json::{json, Value};

type Files = Vec<(String, Vec<u8>)>;

/// Replaces `diagram.json` by our own two files. Answers what the page shows about it, or null
/// for a project that is not from Wokwi.
pub fn translate(files: &mut Files) -> Result<Value, String> {
    let is_diagram = |name: &str| name.rsplit('/').next() == Some("diagram.json");
    let Some(at) = files.iter().position(|file| is_diagram(&file.0)) else {
        return Ok(Value::Null);
    };
    let (name, bytes) = files.remove(at);
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("{name} is not text"))?;
    let diagram = diagram::wokwi(text).map_err(|error| format!("{name}: {error}"))?;
    let mut imported = diagram::to_board(&diagram)
        .map_err(|problems| format!("This diagram cannot run: {}.", problems.join("; ")))?;
    let missing = leave_out(&mut imported, &diagram);

    let program = program(files)?;
    imported.settings["firmware"] = json!({ imported.controller.as_str(): program });
    // A settings file of the diagram's own folder would be a second one.
    files.retain(|file| !file.0.ends_with(".json"));
    files.push(("board.txt".into(), imported.board.clone().into_bytes()));
    files.push((
        "project.json".into(),
        imported.settings.to_string().into_bytes(),
    ));
    Ok(json!({
        "controller": imported.controller,
        "names": imported.names,
        "missing": missing,
        "notes": imported.notes,
        "board": imported.board,
    }))
}

/// Parts that have a translation, but no model in this engine, are marked as not fitted.
fn leave_out(imported: &mut Imported, diagram: &Diagram) -> Vec<String> {
    let mut missing = imported.missing.clone();
    let settings = imported.settings["parts"].as_object_mut();
    for (name, settings) in settings.into_iter().flatten() {
        let kind = settings["kind"].as_str().unwrap_or_default().to_string();
        let spec = Spec {
            kind: kind.clone(),
            ..Spec::default()
        };
        // Other complaints are about values that are not given here.
        let unknown = parts::make(&spec, &board::Part::default())
            .err()
            .is_some_and(|error| error.starts_with("no model called"));
        if unknown {
            settings["dnp"] = json!("1");
            let part = diagram
                .parts
                .iter()
                .find(|part| imported.names[&part.id] == *name);
            missing.push(part.map_or_else(
                || format!("{name} ({kind})"),
                |part| format!("{} ({})", part.id, part.kind),
            ));
        }
    }
    missing
}

/// The page sends one program; more than one would be a guess.
fn program(files: &Files) -> Result<String, String> {
    let ends = |name: &str| {
        [".bin", ".elf", ".uf2"]
            .iter()
            .any(|end| name.to_lowercase().ends_with(end))
    };
    let programs: Vec<_> = files
        .iter()
        .map(|file| &file.0)
        .filter(|name| ends(name))
        .collect();
    match programs[..] {
        [only] => Ok(only.clone()),
        [] => Err("there is no program: add the compiled .bin, .elf or .uf2 file".into()),
        _ => Err(format!("more than one program: {programs:?}")),
    }
}
