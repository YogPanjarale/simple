//! Board sessions for the local Studio page and its web worker.

use board::Session;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashSet;

mod abi;
mod kicad;
mod load;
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
}

impl Engine {
    pub fn open(mut project: Project) -> Result<Self, String> {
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
            let session = Session::open(files, &registry);
            // The board only knows that a chip is missing; the reason matters more.
            trouble.take().map_or(session, Err)
        };
        let mut session = open(&project.files)?;
        let mut pcb = Value::Null;
        if let Some(copper) = copper {
            if kicad::complete(&session, &mut project.files)? {
                session = open(&project.files)?;
            }
            pcb = kicad::look(&copper, &session, &project.files);
        }
        load::prepare(&mut session, &project.files)?;
        Ok(Self {
            session,
            next_finding: 0,
            imported,
            pcb,
        })
    }

    pub fn describe(&self) -> Value {
        let mut describe = self.session.describe();
        if !self.imported.is_null() {
            describe["imported"] = self.imported.clone();
        }
        if !self.pcb.is_null() {
            describe["pcb"] = self.pcb.clone();
        }
        describe
    }

    pub fn run(&mut self, seconds: f64) -> Result<(), String> {
        self.session.run(seconds)
    }

    pub fn command(&mut self, command: &Value) -> Result<Value, String> {
        self.session.command(command)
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
        for line in snapshot["serial"].as_array_mut().into_iter().flatten() {
            let text = line["text"].as_str().unwrap_or_default();
            if let Some((port, byte)) = uart_byte(text) {
                line["port"] = json!(port);
                line["text"] = json!(String::from_utf8_lossy(&[byte]));
            } else {
                line["port"] = json!("console");
            }
        }
        for finding in snapshot["findings"].as_array_mut().into_iter().flatten() {
            finding["detail"] = finding["message"].clone();
        }
        if let Some(findings) = snapshot["findings"].as_array_mut() {
            findings.retain(|finding| finding["code"] != "console");
            // A chip with several supply pins reports each of them in the same words.
            let mut seen = HashSet::new();
            findings.retain(|finding| seen.insert(finding["message"].to_string()));
            for finding in findings {
                finding["id"] = json!(self.next_finding);
                self.next_finding += 1;
            }
        }
        snapshot
    }

    pub fn screen(&self, part: &str) -> Result<Option<Screen>, String> {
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

fn uart_byte(text: &str) -> Option<(u8, u8)> {
    let rest = text.strip_prefix("rx")?;
    let (port, rest) = rest.split_once(" [")?;
    let byte = rest.strip_suffix("]\n")?;
    if byte.len() != 2 {
        return None;
    }
    Some((port.parse().ok()?, u8::from_str_radix(byte, 16).ok()?))
}
