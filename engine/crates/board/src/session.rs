//! In-memory project input and JSON output for one simulated board.

use crate::board::{Board, Registry, Sidecar, Status};
use crate::design::Design;
use crate::device::Picture;
use crate::firmware;
use crate::spice;
use serde_json::{Map, Value, json};
use silicon::time::Ps;
use std::collections::BTreeMap;

pub type Files<'a> = &'a [(String, Vec<u8>)];

pub struct Session {
    pub board: Board,
    console_at: usize,
    finding_at: usize,
}

pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}

/// A file with SPICE models.
pub fn is_spice(name: &str) -> bool {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase());
    ending.is_some_and(|ending| matches!(ending.as_str(), "lib" | "mod" | "sub" | "spice"))
}

fn utf8(file: &(String, Vec<u8>)) -> Result<&str, String> {
    std::str::from_utf8(&file.1).map_err(|_| format!("{} is not text", file.0))
}

impl Sidecar {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let mut side = Sidecar {
            rules: value["rules"].as_str().unwrap_or("").into(),
            ..Sidecar::default()
        };
        for (id, part) in value["parts"].as_object().into_iter().flatten() {
            let mut settings = BTreeMap::new();
            match part {
                Value::String(kind) => {
                    settings.insert("kind".into(), kind.clone());
                }
                Value::Object(entries) => {
                    for (key, value) in entries {
                        if key == "pins" {
                            let pins = value.as_object().ok_or("project file: pins must be a table")?;
                            for (number, name) in pins {
                                settings.insert(format!("pins.{number}"), text(name));
                            }
                        } else {
                            settings.insert(key.clone(), text(value));
                        }
                    }
                }
                _ => return Err(format!("project file: part {id} needs a kind or settings")),
            }
            side.parts.insert(id.clone(), settings);
        }
        for power in value["power"].as_array().into_iter().flatten() {
            let net = power["net"].as_str().ok_or("project file: a supply needs a net")?;
            let volts = power["volts"].as_f64().ok_or("project file: a supply needs volts")?;
            if let Some(model) = power["type"].as_str() {
                let id = match power["id"].as_str() {
                    Some(id) => id.to_string(),
                    None => format!("PS{}", side.clipped.len() + 1),
                };
                let settings = side.parts.entry(id.clone()).or_default();
                settings.insert("kind".into(), "source".into());
                settings.insert("type".into(), model.into());
                settings.insert("v".into(), volts.to_string());
                for (key, name) in [("amps", "limit"), ("ohms", "r")] {
                    if let Some(number) = power[key].as_f64() {
                        settings.insert(name.into(), number.to_string());
                    }
                }
                side.clipped.push((id, net.into()));
                continue;
            }
            let ohms = power["ohms"].as_f64().or_else(|| power["ohm"].as_f64()).unwrap_or(0.01);
            let amps = power["amps"].as_f64().unwrap_or(0.0);
            side.power.push((net.into(), volts, ohms, amps));
        }
        side.faults = value["faults"].as_array().cloned().unwrap_or_default();
        Ok(side)
    }
}

impl Session {
    pub fn open(files: Files, registry: Registry) -> Result<Self, String> {
        Self::open_with(files, registry, &[])
    }

    /// Opens a project with more defects than its own file lists.
    pub fn open_with(files: Files, registry: Registry, faults: &[Value]) -> Result<Self, String> {
        let mut project = None;
        for file in files.iter().filter(|file| file.0.ends_with(".json")) {
            let value: Value = serde_json::from_str(utf8(file)?).map_err(|error| format!("{}: {error}", file.0))?;
            let looks = value.as_object().is_some_and(|entries| {
                entries
                    .keys()
                    .any(|key| matches!(key.as_str(), "board" | "boards" | "parts" | "power" | "rules"))
            });
            if looks {
                if project.is_some() {
                    return Err("more than one JSON file looks like the project settings".into());
                }
                project = Some((file.0.clone(), value));
            }
        }
        let (project_name, configuration) = project.unzip();
        let configuration = configuration.unwrap_or(Value::Null);
        let wanted = configuration["board"].as_str().or(project_name.as_deref().map(|_| ""));
        let board_file = files.iter().find(|file| {
            (wanted.is_none_or(|name| name.is_empty() || file.0 == name || file.0.ends_with(&format!("/{name}"))))
                && (file.0.ends_with(".kicad_pcb") || file.0.ends_with(".txt") || file.0.ends_with(".net"))
        });
        let mut side = Sidecar::parse(&configuration)?;
        side.faults.extend_from_slice(faults);
        let mut notes = Vec::new();
        for file in files.iter().filter(|file| is_spice(&file.0)) {
            // Makers of parts write these in all kinds of old encodings; only comments suffer.
            let converted = spice::convert(&String::from_utf8_lossy(&file.1));
            // The project's own rules stay first.
            side.rules += "\n";
            side.rules += &converted.rules;
            let lines = converted.notes.iter();
            notes.extend(lines.map(|(line, what)| format!("{}, line {line}: {what}", file.0)));
        }
        // One board file: copper or text, with the tracks that a fault cuts.
        let read = |file: &(String, Vec<u8>), faults: &[Value]| -> Result<Design, String> {
            if !file.0.ends_with(".kicad_pcb") {
                return Design::from_text(utf8(file)?).map_err(|error| format!("{}: {error}", file.0));
            }
            let board = copper::Board::read(utf8(file)?).map_err(|error| format!("{}: {error}", file.0))?;
            let mut design = Design::from_copper(&board);
            for track in faults.iter().map(|fault| &fault["track"]) {
                if let (Some(x), Some(y)) = (track[0].as_f64(), track[1].as_f64()) {
                    design.cut_track(&board, x, y)?;
                }
            }
            Ok(design)
        };
        let mut design = if !configuration["boards"].is_null() {
            let named = |name: &str, faults: &[Value]| {
                let file = files
                    .iter()
                    .find(|file| file.0 == name || file.0.ends_with(&format!("/{name}")))
                    .ok_or_else(|| format!("there is no file {name}"))?;
                read(file, faults)
            };
            let faults = side.faults.clone();
            crate::cables::assemble(&configuration, &faults, &mut side, &named)?
        } else {
            match board_file {
                Some(file) => read(file, &side.faults)?,
                None => return Err("no board text or copper file".into()),
            }
        };
        crate::cables::solder(&mut design, &configuration, &mut side)?;
        for (id, net) in &side.clipped {
            design.clip_supply(id, net)?;
        }
        let mut session = Session::new(design, &side, registry)?;
        session.board.notes.splice(0..0, notes);
        Ok(session)
    }

    pub fn new(design: Design, side: &Sidecar, registry: Registry) -> Result<Self, String> {
        Ok(Self {
            board: Board::new(design, side, registry)?,
            console_at: 0,
            finding_at: 0,
        })
    }

    pub fn run(&mut self, seconds: f64) -> Result<(), String> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err("run time must be a finite, non-negative number of seconds".into());
        }
        let until = self.board.t.saturating_add((seconds * 1e12) as Ps);
        self.board.run(until)
    }

    /// Replaces the program of a controller of the open board: `firmware::read` says which files
    /// are taken, `Board::update` what becomes of the board. `part` may be left out when there is
    /// only one controller. Always answers
    /// `{ok, controller, chip, format, files, problems}`; with a problem nothing has changed.
    pub fn update_firmware(&mut self, part: Option<&str>, files: Files) -> Value {
        let controllers = self.board.controllers();
        let names = || {
            controllers
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let chosen = match part {
            Some(part) => controllers
                .iter()
                .find(|(id, _)| id == part)
                .ok_or_else(|| format!("{part} is no controller of this board: {}", names())),
            None => match &controllers[..] {
                [only] => Ok(only),
                [] => Err("this board has no controller that runs a program".into()),
                _ => Err(format!("name the controller: {}", names())),
            },
        };
        let mut answer = json!({
            "ok": false, "controller": null, "chip": null, "format": null, "files": [], "problems": [],
        });
        let result = chosen.and_then(|(id, chip)| {
            answer["controller"] = json!(id);
            answer["chip"] = json!(chip);
            let program = firmware::read(chip, files)?;
            answer["format"] = json!(program.format);
            answer["files"] = json!(program.names);
            self.board
                .update(id, &program.image)
                .map_err(|error| format!("{}: {error}", program.names.join(", ")))
        });
        match result {
            Ok(()) => answer["ok"] = json!(true),
            Err(problem) => answer["problems"] = json!([problem]),
        }
        answer
    }

    pub fn command(&mut self, command: &Value) -> Result<Value, String> {
        let action = command["do"].as_str().ok_or("a command needs \"do\"")?;
        if action == "fault" {
            self.board.fault(command)?;
            return Ok(Value::Null);
        }
        if let Some(answer) = crate::record::ask(&mut self.board, action, command) {
            return answer;
        }
        let part = command["part"].as_str().ok_or("a part command needs \"part\"")?;
        let chip = self
            .board
            .design
            .part(part)
            .is_some_and(|part| self.board.placed[part].status == Status::Chip);
        if chip && action == "send" {
            self.board
                .send(part, command["text"].as_str().ok_or("send needs a text")?)?;
            return Ok(Value::Null);
        }
        let value = command
            .get("value")
            .or_else(|| command.get("text"))
            .cloned()
            .unwrap_or(Value::Null);
        self.board.command(part, action, value)?;
        Ok(Value::Null)
    }

    /// Samples a page can play; ask again with the number after the last one.
    pub fn sound(&self, part: &str, from: u64) -> Option<(u32, u64, Vec<f32>)> {
        self.board.sound(part, from)
    }

    pub fn picture(&self, part: &str) -> Option<Picture> {
        self.board.picture(part)
    }

    fn shown_nets(&self) -> Vec<usize> {
        (0..self.board.design.nodes.len())
            .filter(|node| {
                let net = &self.board.design.nodes[*node];
                net.pins > 0 && !net.name.is_empty()
            })
            .collect()
    }

    /// The limits of a part that are watched while the board runs.
    fn checks(&self, part: usize) -> Vec<Value> {
        let rated = self.board.limits.iter().filter(|rated| rated.part == part);
        let mut checks = rated
            .flat_map(|rated| {
                let limit = &rated.limit;
                [(limit.amps, "A"), (limit.volts, "V")]
                    .into_iter()
                    // Zero stands for a limit that nobody has given.
                    .filter(|(most, _)| *most > 0.0 && most.is_finite())
                    .map(|(most, unit)| {
                        let reverse = unit == "V" && limit.reverse;
                        json!({"what": rated.what, "most": most, "unit": unit, "reverse": reverse, "source": limit.source})
                    })
            })
            .collect::<Vec<_>>();
        let supplied = self.board.supplies.iter().filter(|supply| supply.part == part);
        checks.extend(supplied.map(|supply| {
            json!({"what": "supply", "least": supply.min, "most": supply.max, "unit": "V", "source": supply.source})
        }));
        checks
    }

    pub fn describe(&self) -> Value {
        let parts = self
            .board
            .design
            .parts
            .iter()
            .zip(&self.board.placed)
            .enumerate()
            .map(|(index, (part, placed))| {
                let (status, why) = match &placed.status {
                    Status::Simulated => ("simulated", ""),
                    Status::Chip => ("chip", ""),
                    Status::Module => ("module", ""),
                    Status::Open => ("open", ""),
                    Status::Dnp => ("dnp", ""),
                    Status::Missing(why) => ("not simulated", why.as_str()),
                };
                let mut value = json!({
                    "id": part.id,
                    "value": part.value,
                    "status": status,
                    "footprint": part.footprint,
                    "kind": placed.spec.as_ref().map(|spec| spec.kind.as_str()),
                    "source": placed.spec.as_ref().map(|spec| spec.source.as_str()),
                    "pins": part.pins.iter().map(|pin| {
                        json!([pin.number, pin.function, self.board.net_name(pin.node)])
                    }).collect::<Vec<_>>(),
                });
                if !why.is_empty() {
                    value["why"] = json!(why);
                }
                let checks = self.checks(index);
                if !checks.is_empty() {
                    value["checks"] = json!(checks);
                }
                value
            })
            .collect::<Vec<_>>();
        json!({
            "parts": parts,
            "nets": self.shown_nets().into_iter().map(|node| self.board.design.nodes[node].name.clone()).collect::<Vec<_>>(),
        })
    }

    pub fn states(&self) -> Value {
        self.board.states()
    }

    pub fn snapshot(&mut self) -> Value {
        let nets = self.shown_nets();
        let volts = nets
            .iter()
            .map(|node| (self.board.volts(*node) * 1e4).round() / 1e4)
            .collect::<Vec<_>>();
        let mut by_name = Map::new();
        for node in &nets {
            by_name.insert(
                self.board.design.nodes[*node].name.clone(),
                json!(self.board.volts(*node)),
            );
        }
        let console = self.board.console[self.console_at..]
            .iter()
            .map(|line| json!({"part": line.part, "t": line.t as f64 * 1e-12, "text": line.text}))
            .collect::<Vec<_>>();
        self.console_at = self.board.console.len();
        let findings = self.board.findings[self.finding_at..]
            .iter()
            .map(|finding| {
                json!({
                    "t": finding.t as f64 * 1e-12,
                    "severity": format!("{:?}", finding.severity).to_lowercase(),
                    "code": finding.code,
                    "message": finding.message,
                    "part": finding.part,
                    "net": finding.net,
                    "measured": finding.measured.as_ref().map(|measured| json!({
                        "value": measured.value,
                        "limit": measured.limit,
                        "unit": measured.unit,
                        "across": measured.across,
                        "source": measured.source,
                    })),
                })
            })
            .collect::<Vec<_>>();
        self.finding_at = self.board.findings.len();
        json!({
            "t": self.board.t as f64 * 1e-12,
            "nets": volts,
            "volts": Value::Object(by_name),
            "parts": self.states(),
            "console": console,
            "serial": console,
            "findings": findings,
            "notes": std::mem::take(&mut self.board.notes),
        })
    }
}
