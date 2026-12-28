//! Board sessions for the local Studio page and its web worker.

use board::Session;
use serde_json::{json, Value};
use silicon::chip::Chip;
use std::cell::RefCell;

mod abi;

pub const PROJECTS: [&str; 3] = ["esp-serial", "led-button", "display"];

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
}

impl Engine {
    pub fn open(mut project: Project) -> Result<Self, String> {
        if !PROJECTS.contains(&project.id.as_str()) {
            return Err(format!("unknown project {:?}", project.id));
        }
        let needs_rom = project.id != "esp-serial";
        if needs_rom && project.rom.as_deref().unwrap_or_default().is_empty() {
            return Err("this project needs the RP2040 boot ROM file from your computer; it is not included".into());
        }
        let rp2040 = if needs_rom {
            let rom = project.rom.as_deref().unwrap_or_default();
            Some(
                rp2::Rp2040::new(rom, rp2::Parts::PICO)
                    .map_err(|error| format!("RP2040 boot ROM: {error}"))?,
            )
        } else {
            None
        };
        let rp2040 = RefCell::new(rp2040);
        let registry = |name: &str| -> Option<Box<dyn Chip>> {
            match name {
                "rp2040" | "pico" => rp2040
                    .borrow_mut()
                    .take()
                    .map(|chip| Box::new(chip) as Box<dyn Chip>),
                "esp32c3" => Some(Box::new(
                    esp::Esp::new(esp::Model::C3, esp::Parts::default()).ok()?,
                )),
                _ => None,
            }
        };
        let mut session = Session::open(&project.files, &registry)?;
        let (firmware, part) = match project.id.as_str() {
            "esp-serial" => ("hello-c3.bin", "U1"),
            "led-button" => ("hello_gpio_irq.elf", "U1"),
            "display" => ("handheld.elf", "U1"),
            _ => return Err(format!("unknown project {:?}", project.id)),
        };
        let at = project
            .files
            .iter()
            .position(|file| file.0 == firmware || file.0.ends_with(&format!("/{firmware}")))
            .ok_or_else(|| format!("project firmware {firmware} is missing"))?;
        let bytes = project.files.remove(at).1;
        let image = if firmware.ends_with(".elf") {
            silicon::elf::elf(&bytes).map_err(|error| format!("{firmware}: {error:?}"))?
        } else {
            silicon::elf::raw(&bytes, 0)
        };
        session.board.load(part, &image)?;
        Ok(Self {
            session,
            next_finding: 0,
        })
    }

    pub fn describe(&self) -> Value {
        self.session.describe()
    }

    pub fn run(&mut self, seconds: f64) -> Result<(), String> {
        self.session.run(seconds)
    }

    pub fn command(&mut self, command: &Value) -> Result<Value, String> {
        self.session.command(command)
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
