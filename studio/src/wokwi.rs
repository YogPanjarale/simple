//! Turns an opened Wokwi diagram into the board text and settings of a project.

use board::parts::{self, Spec};
use diagram::{Diagram, Imported};
use serde_json::{json, Value};
use std::collections::BTreeMap;

type Files = Vec<(String, Vec<u8>)>;

/// The two ways a part is called in an imported diagram: the id there (also `id:piece` for a
/// part that is several) and the name on the board.
pub struct Names {
    to_board: BTreeMap<String, String>,
    to_diagram: BTreeMap<String, String>,
}

impl Names {
    /// From what `translate` answered; none for a project that is not from Wokwi.
    pub fn new(imported: &Value) -> Option<Self> {
        let names = imported["names"].as_object()?;
        let to_board: BTreeMap<String, String> = names
            .iter()
            .filter_map(|(id, name)| Some((id.clone(), name.as_str()?.to_owned())))
            .collect();
        let mut to_diagram = BTreeMap::new();
        for (id, name) in &to_board {
            // The first piece is also known by the id alone; `id:piece` says more. The serial
            // monitor may stand for the controller, which keeps its own name.
            let monitor = |other: &String| other.starts_with('$');
            if id.contains(':') || to_diagram.get(name).is_none_or(monitor) {
                to_diagram.insert(name.clone(), id.clone());
            }
        }
        Some(Self {
            to_board,
            to_diagram,
        })
    }

    /// A name the diagram does not have stays, and the board says that it does not know it.
    fn board(&self, id: &str) -> String {
        self.to_board
            .get(id)
            .map_or_else(|| id.to_owned(), String::clone)
    }

    /// The script as the board can play it. `volts` takes nets, which have no other name.
    pub fn script(&self, script: &Value) -> Result<Value, String> {
        let mut script = script.clone();
        let steps = script["steps"].as_array_mut();
        for step in steps.into_iter().flatten() {
            for (what, argument) in step.as_object_mut().into_iter().flatten() {
                match what.as_str() {
                    "press" | "release" | "tap" => {
                        let list = match argument {
                            Value::Array(list) => list.iter_mut().collect(),
                            one => vec![one],
                        };
                        for part in list {
                            if let Some(id) = part.as_str() {
                                *part = json!(self.board(id));
                            }
                        }
                    }
                    "set" | "send" => self.keys(argument)?,
                    "expect" => {
                        for key in ["serial", "state", "screen"] {
                            if let Some(parts) = argument.get_mut(key) {
                                self.keys(parts)?;
                            }
                        }
                    }
                    "do" | "fault" => {
                        let list = match argument {
                            Value::Array(list) => list.iter_mut().collect(),
                            one => vec![one],
                        };
                        for command in list {
                            self.command(command);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(script)
    }

    fn keys(&self, parts: &mut Value) -> Result<(), String> {
        let Some(object) = parts.as_object_mut() else {
            return Ok(());
        };
        for (id, value) in std::mem::take(object) {
            if object.insert(self.board(&id), value).is_some() {
                return Err(format!(
                    "{id} names the same part as another name of this step"
                ));
            }
        }
        Ok(())
    }

    fn command(&self, command: &mut Value) {
        if let Some(id) = command["part"].as_str() {
            command["part"] = json!(self.board(id));
        }
        // Pins of a bridge are written `part.pin`.
        let pins = command.get_mut("pins").and_then(Value::as_array_mut);
        for end in pins.into_iter().flatten() {
            if let Some((id, pin)) = end.as_str().and_then(|end| end.rsplit_once('.')) {
                *end = json!(format!("{}.{pin}", self.board(id)));
            }
        }
    }

    /// Replaces the board's names in the result of a script by those of the diagram. `steps`
    /// are those of the script as it was written.
    pub fn result(&self, result: &mut Value, steps: &Value) {
        let done = result["steps"].as_array_mut();
        for (step, written) in done
            .into_iter()
            .flatten()
            .zip(steps.as_array().into_iter().flatten())
        {
            step["step"] = written.clone();
            // Each reason begins with what it is about.
            for why in step["why"].as_array_mut().into_iter().flatten() {
                let text = why.as_str().unwrap_or_default();
                let end = text.find([' ', ':']).unwrap_or(text.len());
                if let Some(id) = self.to_diagram.get(&text[..end]) {
                    *why = json!(format!("{id}{}", &text[end..]));
                }
            }
        }
        if let Some(text) = result["error"].as_str() {
            let words: Vec<_> = text
                .split(' ')
                .map(|word| {
                    let bare = word.trim_end_matches([':', ',']);
                    match self.to_diagram.get(bare) {
                        Some(id) => format!("{id}{}", &word[bare.len()..]),
                        None => word.to_owned(),
                    }
                })
                .collect();
            result["error"] = json!(words.join(" "));
        }
        // What the board carries besides the parts of the diagram is not the reader's to check.
        let Some(coverage) = result.get_mut("coverage").and_then(Value::as_object_mut) else {
            return;
        };
        for list in coverage.values_mut() {
            match list {
                Value::Array(parts) => {
                    *parts = parts
                        .iter()
                        .filter_map(|part| self.to_diagram.get(part.as_str()?))
                        .map(|id| json!(id))
                        .collect();
                }
                Value::Object(parts) => {
                    *parts = std::mem::take(parts)
                        .into_iter()
                        .filter_map(|(part, nets)| {
                            Some((self.to_diagram.get(&part)?.clone(), nets))
                        })
                        .collect();
                }
                _ => {}
            }
        }
    }
}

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
    fill_cards(&mut imported, &diagram, files, (&name, text));

    let program = program(files)?;
    imported.settings["firmware"] = json!({ imported.controller.as_str(): program });
    // A settings file of the diagram's own folder would be a second one. The test script stays.
    files.retain(|file| {
        !file.0.ends_with(".json") || file.0.rsplit('/').next() == Some("test.json")
    });
    files.push(("board.txt".into(), imported.board.clone().into_bytes()));
    files.push((
        "project.json".into(),
        imported.settings.to_string().into_bytes(),
    ));
    Ok(json!({
        "controller": imported.controller,
        "names": imported.names,
        "nets": imported.nets,
        "missing": missing,
        "notes": imported.notes,
        "board": imported.board,
    }))
}

/// Puts the files of the project on the memory cards, and takes them out of what follows.
/// The public docs of the card part: all project files are copied to it; beside a `wokwi.toml`
/// it is filled from the folder `sdcard` instead. `drawing` is `diagram.json`, name and text.
fn fill_cards(
    imported: &mut Imported,
    diagram: &Diagram,
    files: &mut Files,
    drawing: (&str, &str),
) {
    let cards: Vec<_> = diagram
        .parts
        .iter()
        .filter(|part| part.kind == "wokwi-microsd-card")
        .map(|part| imported.names[&part.id].clone())
        .collect();
    if cards.is_empty() {
        return;
    }
    let root = drawing.0.strip_suffix("diagram.json").unwrap_or("");
    let folder = format!("{root}sdcard/");
    let own_folder = files.iter().any(|file| file.0.starts_with(&folder));
    let mut content = serde_json::Map::new();
    if own_folder {
        files.retain(|(name, bytes)| {
            let Some(inside) = name.strip_prefix(&folder) else {
                return true;
            };
            content.insert(inside.to_string(), card_value(bytes));
            false
        });
    } else {
        // The files beside the diagram, without what a build or the simulator's settings leave.
        for (name, bytes) in files.iter() {
            let Some(inside) = name
                .strip_prefix(root)
                .filter(|inside| !inside.contains('/'))
            else {
                continue;
            };
            let lower = inside.to_ascii_lowercase();
            let left_out = [
                ".bin",
                ".elf",
                ".uf2",
                ".hex",
                ".zip",
                ".toml",
                ".kicad_pcb",
            ];
            if !left_out.iter().any(|end| lower.ends_with(end)) {
                content.insert(inside.to_string(), card_value(bytes));
            }
        }
        // The diagram was taken out before; it is a project file too.
        content.insert("diagram.json".into(), json!(drawing.1));
    }
    let commands = imported.settings["start"].as_array_mut();
    for command in commands.into_iter().flatten() {
        if command["do"] == "files" && cards.iter().any(|card| command["part"] == card.as_str()) {
            command["value"] = Value::Object(content.clone());
        }
    }
}

fn card_value(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => json!(text),
        Err(_) => {
            json!({"hex": bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()})
        }
    }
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
