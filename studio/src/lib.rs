//! Board sessions for the local Studio page and its web worker.

use board::script::Play;
use board::session::is_spice;
use board::Session;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

mod abi;
mod kicad;
mod load;
mod python;
mod wokwi;

pub struct Project {
    pub id: String,
    pub files: Vec<(String, Vec<u8>)>,
    pub rom: Option<Vec<u8>>,
}

pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub version: u64,
    pub rgb: Vec<u8>,
}

pub struct Engine {
    session: Session,
    next_finding: u64,
    /// For the page: what became of an imported diagram.
    imported: Value,
    /// For the page: how a KiCad board looks.
    pcb: Value,
    /// For the page: the name and look of each of several boards.
    boards: Value,
    /// The names of models in the SPICE files among the project's files.
    spice: Value,
    /// The project's test script, and how far it is played.
    script: Value,
    /// For a diagram: its names for the parts, and the script in the board's names.
    names: Option<wokwi::Names>,
    played: Value,
    play: Option<Play>,
    stopped: Option<String>,
    /// Python files on their way to a chip with MicroPython.
    python: Option<python::Python>,
    /// The Python files themselves, for a chip that gets MicroPython again.
    modules: Vec<(String, Vec<u8>)>,
    /// For each speaker the number of the first sample the page does not have.
    heard: HashMap<String, u64>,
}

/// Defects to build in, from `faults.json`: the command line opens a project once with each.
fn faults(files: &mut Vec<(String, Vec<u8>)>) -> Result<Vec<Value>, String> {
    let Some(index) = files.iter().position(|(name, _)| name == "faults.json") else {
        return Ok(Vec::new());
    };
    serde_json::from_slice(&files.remove(index).1).map_err(|error| format!("faults.json: {error}"))
}

impl Engine {
    pub fn open(mut project: Project) -> Result<Self, String> {
        // Before a diagram is translated: that leaves only the files of the board.
        let faults = faults(&mut project.files)?;
        let python = load::python(&mut project.files);
        let imported = wokwi::translate(&mut project.files)?;
        let copper = kicad::read(&project.files)?;
        let rom = project.rom.as_deref().unwrap_or_default();
        let trouble = RefCell::new(None);
        let registry = |name: &str| {
            load::chip(name, rom)
                .map_err(|error| *trouble.borrow_mut() = Some(error))
                .ok()
                .flatten()
        };
        let open = |files: &[(String, Vec<u8>)]| {
            let session = Session::open_with(files, &registry, &faults);
            // The board only knows that a chip is missing; the reason matters more.
            trouble.take().map_or(session, Err)
        };
        let (_, names, _) = wokwi::models(&project.files);
        let spice = if project.files.iter().any(|file| is_spice(&file.0)) {
            json!({ "names": names })
        } else {
            Value::Null
        };
        let mut session = open(&project.files)?;
        let (mut pcb, mut boards) = (Value::Null, Value::Null);
        match &copper[..] {
            [] => {}
            [(name, copper)] if name.is_empty() => {
                if kicad::complete(&session, &mut project.files)? {
                    session = open(&project.files)?;
                }
                pcb = kicad::look(name, copper, &session, &project.files);
            }
            // Several boards say all of it in their project file.
            several => {
                let looks = several.iter().map(|(name, copper)| {
                    json!({ "name": name, "pcb": kicad::look(name, copper, &session, &project.files) })
                });
                boards = looks.collect();
            }
        }
        let chip = load::prepare(&mut session, &project.files)?;
        let modules = python.clone();
        let python =
            match (python.is_empty(), chip) {
                (true, _) => None,
                (_, Some(part)) => Some(python::Python::new(part, &python)),
                _ => return Err(
                    "Python files need MicroPython on the chip: add its .uf2 file for this board"
                        .into(),
                ),
            };
        let script = script(&project.files)?;
        let names = wokwi::Names::new(&imported);
        let played = match &names {
            Some(names) if !script.is_null() => names
                .script(&script)
                .map_err(|error| format!("test.json: {error}"))?,
            _ => script.clone(),
        };
        Ok(Self {
            session,
            next_finding: 0,
            imported,
            spice,
            pcb,
            boards,
            script,
            names,
            played,
            play: None,
            stopped: None,
            python,
            modules,
            heard: HashMap::new(),
        })
    }

    pub fn describe(&self) -> Value {
        let mut describe = self.session.describe();
        if !self.imported.is_null() {
            describe["imported"] = self.imported.clone();
        }
        if !self.spice.is_null() {
            describe["spice"] = self.spice.clone();
        }
        if !self.pcb.is_null() {
            describe["pcb"] = self.pcb.clone();
        }
        let controllers = self.session.board.controllers();
        describe["controllers"] = controllers
            .into_iter()
            .map(|(id, chip)| json!({"id": id, "chip": chip}))
            .collect();
        if !self.boards.is_null() {
            describe["boards"] = self.boards.clone();
        }
        if !self.script.is_null() {
            describe["script"] = self.script.clone();
        }
        describe
    }

    pub fn run(&mut self, seconds: f64) -> Result<(), String> {
        if !(0.0..=1e6).contains(&seconds) {
            return Err("run time must be a number of seconds from 0 to a million".into());
        }
        let until = self.session.board.t + (seconds * 1e12) as u64;
        // A run-through waits until the Python files are there.
        if let Some(python) = self.python.as_mut().filter(|python| python.busy()) {
            python.run(&mut self.session, until)?;
            if self.session.board.t >= until {
                return Ok(());
            }
        }
        let Some(play) = self.play.as_mut().filter(|_| self.stopped.is_none()) else {
            return self.session.board.run(until);
        };
        // A mistake in the script ends the script, not the board.
        self.stopped = play.run(&mut self.session, until).err();
        self.session.board.run(until.max(self.session.board.t))
    }

    pub fn command(&mut self, command: &Value) -> Result<Value, String> {
        if command["do"] == "play" {
            self.play = Some(Play::new(&self.played)?);
            self.stopped = None;
            return Ok(Value::Null);
        }
        if command["do"] == "faults" {
            let kind = command["kind"].as_str().unwrap_or_default();
            if !["missing", "opens", "shorts"].contains(&kind) {
                return Err("faults are of the kind missing, opens or shorts".into());
            }
            let list = board::faults::propose(&self.session.board, kind);
            let told = list
                .iter()
                .map(|fault| json!({"text": board::faults::describe(fault), "spec": fault}));
            return Ok(told.collect());
        }
        self.session.command(command)
    }

    /// Replaces the program of a controller: `Session::update_firmware`. A chip that gets
    /// MicroPython gets the project's Python files again.
    pub fn update_firmware(&mut self, part: Option<&str>, files: &[(String, Vec<u8>)]) -> Value {
        let answer = self.session.update_firmware(part, files);
        if answer["ok"] != json!(true) {
            return answer;
        }
        let part = answer["controller"].as_str().unwrap_or_default();
        let snake = files.iter().any(|file| python::is_micropython(&file.1));
        if snake && !self.modules.is_empty() {
            self.python = Some(python::Python::new(part.to_string(), &self.modules));
        } else if !snake
            && self
                .python
                .as_ref()
                .is_some_and(|python| python.is_on(part))
        {
            self.python = None;
        }
        answer
    }

    /// How much work the board has done so far.
    pub fn work(&self) -> board::board::Work {
        self.session.board.work()
    }

    pub fn snapshot(&mut self) -> Value {
        let mut snapshot = self.session.snapshot();
        if let Some(snapshot) = snapshot.as_object_mut() {
            snapshot.remove("console");
        }
        if let Some(play) = &self.play {
            snapshot["play"] = play.result(&self.session);
            if let Some(error) = &self.stopped {
                snapshot["play"]["error"] = json!(error);
            }
            if let Some(names) = &self.names {
                names.result(&mut snapshot["play"], &self.script["steps"]);
            }
        }
        for state in snapshot["parts"]
            .as_object_mut()
            .into_iter()
            .flatten()
            .map(|(_, state)| state)
        {
            if state["kind"] == "display" {
                if let Some(state) = state.as_object_mut() {
                    state.remove("picture");
                }
            }
        }
        if let (Some(python), Some(lines)) = (&self.python, snapshot["serial"].as_array_mut()) {
            lines.retain(|line| {
                let (part, t) = (line["part"].as_str(), line["t"].as_f64());
                !python.hides(part.unwrap_or_default(), t.unwrap_or_default())
            });
        }
        for line in snapshot["serial"].as_array_mut().into_iter().flatten() {
            let text = line["text"].as_str().unwrap_or_default();
            if let Some((port, byte)) = uart_byte(text) {
                line["port"] = json!(port);
                line["text"] = json!(String::from_utf8_lossy(&[byte]));
            } else {
                line["port"] = json!("console");
            }
        }
        let ended = self
            .python
            .as_mut()
            .and_then(|python| python.ended(&self.session));
        if let (Some(ended), Some(findings)) = (ended, snapshot["findings"].as_array_mut()) {
            findings.push(ended);
        }
        for finding in snapshot["findings"].as_array_mut().into_iter().flatten() {
            finding["detail"] = finding["message"].clone();
        }
        if let Some(findings) = snapshot["findings"].as_array_mut() {
            findings.retain(|finding| finding["code"] != "console");
            // A chip with several supply pins reports each of them in the same words.
            let mut seen = HashSet::new();
            findings.retain(|finding| {
                seen.insert(format!("{} {}", finding["part"], finding["message"]))
            });
            for finding in findings {
                finding["id"] = json!(self.next_finding);
                self.next_finding += 1;
            }
        }
        snapshot
    }

    /// What a speaker has played since the last call: samples per second and
    /// pressure at 1 m. The speaker keeps a few seconds only, whoever asks.
    pub fn sound(&mut self, part: &str) -> Option<(u32, Vec<f32>)> {
        let from = self.heard.get(part).copied().unwrap_or(0);
        let (rate, first, samples) = self.session.sound(part, from)?;
        self.heard
            .insert(part.to_string(), first + samples.len() as u64);
        Some((rate, samples))
    }

    pub fn screen(&self, part: &str) -> Result<Option<Screen>, String> {
        // A colour screen comes as it is; the others as lit and dark dots.
        if let Some(picture) = self.session.picture(part) {
            let version = self.session.states()[part]["version"].as_u64().unwrap_or(0);
            return Ok(Some(Screen {
                width: picture.width,
                height: picture.height,
                version,
                rgb: picture.rgb,
            }));
        }
        let states = self.session.states();
        let state = &states[part];
        if state["kind"] != "display" {
            return Ok(None);
        }
        let width = state["width"].as_u64().unwrap_or(0) as u32;
        let height = state["height"].as_u64().unwrap_or(0) as u32;
        let version = state["version"].as_u64().unwrap_or(0);
        let rows = state["picture"]
            .as_array()
            .ok_or("display picture is missing")?;
        if rows.len() != height as usize
            || rows.iter().any(|row| {
                row.as_str()
                    .is_none_or(|row| row.chars().count() != width as usize)
            })
        {
            return Err("display picture dimensions do not agree".into());
        }
        let on = state["on"].as_bool().unwrap_or(false);
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for row in rows {
            for pixel in row.as_str().unwrap_or_default().chars() {
                let colour = if on && pixel == '#' {
                    [190, 235, 255]
                } else {
                    [5, 6, 10]
                };
                rgb.extend_from_slice(&colour);
            }
        }
        Ok(Some(Screen {
            width,
            height,
            version,
            rgb,
        }))
    }
}

/// The script in `test.json`, if the project has one.
fn script(files: &[(String, Vec<u8>)]) -> Result<Value, String> {
    let named = |name: &str| name.rsplit(['/', '\\']).next() == Some("test.json");
    let Some((name, bytes)) = files.iter().find(|(name, _)| named(name)) else {
        return Ok(Value::Null);
    };
    let script = serde_json::from_slice(bytes).map_err(|error| format!("{name}: {error}"))?;
    Play::new(&script).map_err(|error| format!("{name}: {error}"))?;
    Ok(script)
}

fn uart_byte(text: &str) -> Option<(u8, u8)> {
    let rest = text.strip_prefix("rx")?;
    let (port, rest) = rest.split_once(" [")?;
    let byte = rest.strip_suffix("]\n")?;
    if byte.len() != 2 {
        return None;
    }
    Some((port.parse().ok()?, u8::from_str_radix(byte, 16).ok()?))
}
