//! Deliberate defects: broken and bridged copper, missing and drifted parts, weak supplies,
//! silent devices and bit errors. Defects that change the circuit's structure are built in
//! from the start as switches, so they have to be listed before the board starts; the others
//! can come at any time.

use crate::board::{Board, Placed, Status};
use crate::design::{Design, NodeId};
use crate::device::{ElId, ElementDef};
use crate::parts::value;
use crate::session::text;
use serde_json::{Value, json};
use silicon::time::Ps;
use std::collections::BTreeSet;

/// A good joint, in ohm.
const JOINT: f64 = 1e-3;
/// Missing copper. Not a very large resistance: next to a pin that nothing else holds even
/// that is a pull-up.
const GAP: f64 = f64::INFINITY;
/// A solder bridge, in ohm.
const BRIDGE: f64 = 0.05;

/// The voltage of a supply that has a defect.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Weak {
    Exactly(f64),
    /// A regulator gives no more than this above ground, and less if its input is too low.
    AtMost(f64),
}

#[derive(Clone, Debug)]
pub(crate) enum Step {
    /// A joint or a bridge gets this resistance.
    Joint(ElId, f64),
    /// A resistance, capacitance or inductance is this many times what the part says.
    Drift(ElId, f64),
    /// The clock of the chip that this part is, as a factor of its crystal.
    Clock(usize, f64),
    /// A supply gives this instead of its own voltage.
    Supply(ElId, Option<Weak>),
    Silent(usize, bool),
    /// So many of the bits a part reads are wrong.
    Errors(usize, f64),
}

#[derive(Clone, Debug)]
pub struct Fault {
    pub id: String,
    pub text: String,
    on: Vec<Step>,
    off: Vec<Step>,
    at: Option<Ps>,
    until: Option<Ps>,
}

/// Seconds from a number, or from a text such as `20ms`.
pub fn seconds(time: &Value) -> Option<f64> {
    match time {
        Value::String(text) => crate::fake::time(text).ok().map(|time| time as f64 * 1e-12),
        time => time.as_f64(),
    }
}

fn time(time: &Value) -> Result<Option<Ps>, String> {
    if time.is_null() {
        return Ok(None);
    }
    match seconds(time) {
        Some(seconds) if seconds.is_finite() && seconds >= 0.0 => Ok(Some((seconds * 1e12) as Ps)),
        _ => Err(format!("fault: {time} is no time")),
    }
}

fn number(number: &Value) -> Option<f64> {
    number.as_f64().or_else(|| value(number.as_str()?).map(|value| value.0))
}

/// The pins with this number, or else with this name.
fn pins(design: &Design, part: usize, pin: &str) -> Vec<usize> {
    let pins = &design.parts[part].pins;
    let numbered: Vec<_> = (0..pins.len()).filter(|&index| pins[index].number == pin).collect();
    if !numbered.is_empty() {
        return numbered;
    }
    (0..pins.len())
        .filter(|&index| pins[index].function.eq_ignore_ascii_case(pin))
        .collect()
}

/// One line for people.
pub fn describe(fault: &Value) -> String {
    let words = |key: &str| match &fault[key] {
        Value::Array(list) => list.iter().map(text).collect::<Vec<_>>().join(" and "),
        Value::Null => String::new(),
        value => text(value),
    };
    let what = match fault["kind"].as_str().unwrap_or("") {
        "open" if !fault["track"].is_null() => {
            format!("broken track at {} mm", words("track").replace(" and ", ", "))
        }
        "open" => format!("open joint at {}.{}", words("part"), words("pin")),
        "resistance" => format!(
            "{} ohm in the joint at {}.{}",
            words("ohm"),
            words("part"),
            words("pin")
        ),
        "short" => format!("bridge between {}{}", words("nets"), words("pins")),
        "remove" => format!("{} is missing", words("part")),
        "drift" => format!("{} has {} times its value", words("part"), words("factor")),
        "supply" => format!("{} gives {} V", words("part"), words("volts")),
        "silent" => format!("{} is dead", words("part")),
        "errors" => format!("bit errors at {} ({} per bit)", words("part"), words("rate")),
        kind => format!("unknown fault {kind:?}"),
    };
    match &fault["at"] {
        Value::Null => what,
        time => format!("{what} from {}", text(time)),
    }
}

/// What a fault still needs once all parts have added their elements.
pub(crate) struct Planned {
    fault: Value,
    /// New elements: ends, and ohms without and with the fault.
    joints: Vec<(NodeId, NodeId, f64, f64)>,
    part: Option<usize>,
}

fn open(design: &mut Design, part: usize, pins: Vec<usize>, ohms: f64) -> Vec<(NodeId, NodeId, f64, f64)> {
    pins.into_iter()
        .map(|pin| {
            let old = design.parts[part].pins[pin].node;
            let new = design.detach(old);
            design.parts[part].pins[pin].node = new;
            (old, new, JOINT, ohms)
        })
        .collect()
}

/// First half: cuts the design where joints and tracks can open.
pub(crate) fn cut(design: &mut Design, faults: &[Value], rails: &[String]) -> Result<Vec<Planned>, String> {
    let mut planned = Vec::new();
    for fault in faults {
        let kind = fault["kind"]
            .as_str()
            .ok_or_else(|| format!("fault {fault} needs a kind"))?;
        // A supply of the project file has no part, but the name of one.
        let rail = kind == "supply"
            && fault["part"]
                .as_str()
                .is_some_and(|name| rails.iter().any(|r| r == name));
        let part = match fault["part"].as_str() {
            Some(_) if rail => None,
            Some(name) => Some(
                design
                    .part(name)
                    .ok_or_else(|| format!("fault: no part called {name}"))?,
            ),
            None => None,
        };
        let needed = || part.ok_or_else(|| format!("fault {kind} needs a part"));
        let mut joints = Vec::new();
        match kind {
            "open" | "resistance" if fault["track"].is_null() => {
                let part = needed()?;
                let pin = text(&fault["pin"]);
                let list = pins(design, part, &pin);
                if list.is_empty() {
                    return Err(format!("fault: {} has no pin {pin}", design.parts[part].id));
                }
                let ohms = if kind == "open" {
                    GAP
                } else {
                    number(&fault["ohm"])
                        .filter(|ohms| *ohms > 0.0)
                        .ok_or("fault resistance needs ohm above 0")?
                };
                joints = open(design, part, list, ohms);
            }
            "open" => {
                let (Some(x), Some(y)) = (fault["track"][0].as_f64(), fault["track"][1].as_f64()) else {
                    return Err("fault: track needs [x, y] in mm".into());
                };
                let cut = design
                    .cuts
                    .iter()
                    .find(|cut| (cut.x, cut.y) == (x, y))
                    .ok_or("fault: only a board file has tracks to cut")?;
                joints.extend(cut.pairs.iter().map(|&(a, b)| (a, b, JOINT, GAP)));
            }
            "remove" => {
                let part = needed()?;
                let all = (0..design.parts[part].pins.len()).collect();
                joints = open(design, part, all, GAP);
            }
            "short" => {
                let mut ends = Vec::new();
                for net in fault["nets"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    ends.push(design.find(net).ok_or_else(|| format!("fault: no net called {net}"))?);
                }
                for name in fault["pins"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    let (part, pin) = name
                        .rsplit_once('.')
                        .ok_or_else(|| format!("fault: {name} should look like U1.5"))?;
                    let part = design
                        .part(part)
                        .ok_or_else(|| format!("fault: no part called {part}"))?;
                    let pin = *pins(design, part, pin)
                        .first()
                        .ok_or_else(|| format!("fault: no pin {name}"))?;
                    ends.push(design.parts[part].pins[pin].node);
                }
                let [a, b] = ends[..] else {
                    return Err("fault short needs two nets or two pins".into());
                };
                let ohms = number(&fault["ohm"]).unwrap_or(BRIDGE);
                if ohms <= 0.0 {
                    return Err("fault short needs ohm above 0".into());
                }
                joints.push((a, b, GAP, ohms));
            }
            "supply" if rail => {}
            "drift" | "supply" | "silent" | "errors" => {
                needed()?;
            }
            kind => return Err(format!("unknown fault {kind:?}")),
        }
        planned.push(Planned {
            fault: fault.clone(),
            joints,
            part,
        });
    }
    Ok(planned)
}

/// What the second half needs to know of the parts.
pub(crate) struct Built<'a> {
    pub elements: &'a [ElementDef],
    pub element_parts: &'a [Option<usize>],
    pub placed: &'a [Placed],
    /// Parts with logic inputs, whose bits can be wrong.
    pub readers: &'a BTreeSet<usize>,
    /// Supplies of the project file by name.
    pub rails: &'a [(String, ElId)],
}

/// Second half: the switches themselves.
pub(crate) fn arm(planned: Vec<Planned>, built: &Built) -> Result<(Vec<Fault>, Vec<ElementDef>), String> {
    let mut faults = Vec::new();
    let mut switches = Vec::new();
    for plan in planned {
        let spec = &plan.fault;
        let (mut on, mut off) = (Vec::new(), Vec::new());
        for &(a, b, was, will) in &plan.joints {
            let element = built.elements.len() + switches.len();
            switches.push(ElementDef::Resistor { a, b, ohms: was });
            on.push(Step::Joint(element, will));
            off.push(Step::Joint(element, was));
        }
        if plan.joints.is_empty() {
            (on, off) = change(spec, plan.part, built)?;
        }
        let mut at = time(&spec["at"])?;
        // Without a time and with a name it waits for a command.
        if at.is_none() && spec["id"].is_null() {
            at = Some(0);
        }
        let length = time(&spec["for"])?;
        faults.push(Fault {
            id: spec["id"].as_str().map_or_else(|| describe(spec), str::to_string),
            text: describe(spec),
            on,
            off,
            at,
            until: at.zip(length).map(|(at, length)| at.saturating_add(length)),
        });
    }
    Ok((faults, switches))
}

/// Steps for a fault that leaves the wiring alone.
fn change(fault: &Value, part: Option<usize>, built: &Built) -> Result<(Vec<Step>, Vec<Step>), String> {
    let (mut on, mut off) = (Vec::new(), Vec::new());
    let own = |element: &usize| part.is_some() && built.element_parts[*element] == part;
    let kind = fault["kind"].as_str().unwrap_or("");
    match (kind, part) {
        // A chip has no value to drift but its clock.
        ("drift", Some(part)) if built.placed[part].status == Status::Chip => {
            let factor = number(&fault["factor"])
                .filter(|factor| *factor > 0.0 && factor.is_finite())
                .ok_or("fault drift needs a factor above 0")?;
            on.push(Step::Clock(part, factor));
            off.push(Step::Clock(part, 1.0));
        }
        ("drift", _) => {
            let factor = number(&fault["factor"])
                .filter(|factor| *factor > 0.0 && factor.is_finite())
                .ok_or("fault drift needs a factor above 0")?;
            for element in (0..built.elements.len()).filter(own) {
                if matches!(
                    built.elements[element],
                    ElementDef::Resistor { .. } | ElementDef::Capacitor { .. } | ElementDef::Coil { .. }
                ) {
                    on.push(Step::Drift(element, factor));
                    off.push(Step::Drift(element, 1.0));
                }
            }
        }
        ("supply", _) => {
            let volts = number(&fault["volts"]).ok_or("fault supply needs volts")?;
            let rail = built.rails.iter().find(|rail| fault["part"] == rail.0);
            let weak = match part.and_then(|part| built.placed[part].spec.as_ref()) {
                Some(spec) if spec.kind == "ldo" => Some(Weak::AtMost(volts)),
                Some(spec) if matches!(spec.kind.as_str(), "battery" | "source") => Some(Weak::Exactly(volts)),
                None if rail.is_some() => Some(Weak::Exactly(volts)),
                _ => None,
            };
            if let Some(weak) = weak {
                let sources = (0..built.elements.len())
                    .filter(own)
                    .filter(|&element| {
                        matches!(
                            built.elements[element],
                            ElementDef::Voltage { .. } | ElementDef::Regulated { .. }
                        )
                    })
                    .chain(rail.map(|rail| rail.1));
                for element in sources {
                    on.push(Step::Supply(element, Some(weak)));
                    off.push(Step::Supply(element, None));
                }
            }
        }
        ("silent", Some(part)) if matches!(built.placed[part].status, Status::Simulated | Status::Chip) => {
            on.push(Step::Silent(part, true));
            off.push(Step::Silent(part, false));
        }
        ("errors", Some(part)) => {
            let rate = number(&fault["rate"])
                .filter(|rate| (0.0..=1.0).contains(rate))
                .ok_or("fault errors needs a rate per bit from 0 to 1")?;
            if built.readers.contains(&part) {
                on.push(Step::Errors(part, rate));
                off.push(Step::Errors(part, 0.0));
            }
        }
        ("silent", _) => {}
        ("errors", None) => return Err("fault errors needs a part".into()),
        _ => {
            return Err(format!(
                "{kind:?} changes the wiring: list it under `faults` before the board starts"
            ));
        }
    }
    if on.is_empty() {
        return Err(format!("fault {kind} does not fit this part"));
    }
    Ok((on, off))
}

/// When faults come and go, in order.
pub(crate) fn plan(faults: &[Fault]) -> Vec<(Ps, usize, bool)> {
    let mut plan = Vec::new();
    for (index, fault) in faults.iter().enumerate() {
        plan.extend(fault.at.map(|at| (at, index, true)));
        plan.extend(fault.until.map(|until| (until, index, false)));
    }
    plan.sort();
    plan
}

/// The bits a part misreads. The numbers are the same in every run.
#[derive(Clone, Debug)]
pub(crate) struct Noise {
    pub rate: f64,
    state: u64,
}

impl Noise {
    pub fn new(part: usize) -> Self {
        Self {
            rate: 0.0,
            state: 0x9e37_79b9_7f4a_7c15 ^ (part as u64) << 20,
        }
    }

    pub fn hits(&mut self) -> bool {
        // Marsaglia's xorshift; 53 bits are what fits into the number between 0 and 1.
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        ((self.state >> 11) as f64) < self.rate * (1u64 << 53) as f64
    }
}

impl Board {
    /// Does what the fault plan asks for up to the present time.
    pub(crate) fn faults_due(&mut self) {
        while self.plan.first().is_some_and(|(at, ..)| *at <= self.t) {
            let (_, fault, on) = self.plan.remove(0);
            self.switch_fault(fault, on);
        }
    }

    fn switch_fault(&mut self, fault: usize, on: bool) {
        let fault = &self.faults[fault];
        let steps = if on { fault.on.clone() } else { fault.off.clone() };
        for step in steps {
            self.fault_step(step);
        }
    }

    /// `{"do": "fault", "id": "...", "on": true}` for a listed fault, or a fault that leaves
    /// the wiring alone, effective now.
    pub fn fault(&mut self, command: &Value) -> Result<(), String> {
        let on = command["on"].as_bool().unwrap_or(true);
        let listed = command["id"]
            .as_str()
            .and_then(|id| self.faults.iter().position(|fault| fault.id == id));
        if let Some(fault) = listed {
            self.switch_fault(fault, on);
            return self.take_effect();
        }
        let name = command["part"].as_str();
        let part = name.and_then(|name| self.design.part(name));
        if part.is_none() && !self.rails.iter().any(|rail| Some(rail.0.as_str()) == name) {
            return Err("fault: no such part or fault id".into());
        }
        let readers = self.logic.iter().map(|input| input.part).collect();
        let built = Built {
            elements: &self.elements,
            element_parts: &self.element_parts,
            placed: &self.placed,
            readers: &readers,
            rails: &self.rails,
        };
        let (start, end) = change(command, part, &built)?;
        for step in if on { start } else { end } {
            self.fault_step(step);
        }
        self.take_effect()
    }
}

/// Faults worth trying on a board: `opens` breaks every joint, `shorts` bridges neighbouring
/// pads, `missing` leaves out one part at a time.
pub fn propose(board: &Board, kind: &str) -> Vec<Value> {
    let design = &board.design;
    let fitted = |part: usize| board.placed[part].status != Status::Dnp;
    let used = |node: NodeId| {
        let pins = design.parts.iter().enumerate().filter(|(index, _)| fitted(*index));
        pins.flat_map(|(_, part)| &part.pins)
            .filter(|pin| pin.node == node)
            .count()
            > 1
    };
    let mut faults = Vec::new();
    for (index, part) in design.parts.iter().enumerate() {
        if !matches!(board.placed[index].status, Status::Simulated | Status::Chip) {
            continue;
        }
        let mut seen = BTreeSet::new();
        let pads: Vec<_> = (0..part.pins.len())
            .filter(|&pin| seen.insert(part.pins[pin].number.clone()))
            .collect();
        match kind {
            "opens" => {
                for pin in pads.iter().map(|&pad| &part.pins[pad]).filter(|pin| used(pin.node)) {
                    faults.push(json!({ "kind": "open", "part": part.id, "pin": pin.number }));
                }
            }
            "missing" => faults.push(json!({ "kind": "remove", "part": part.id })),
            "shorts" => {
                let place = |pin: usize| design.copper.as_ref()?.place(index, pin);
                for (order, &pad) in pads.iter().enumerate() {
                    // The nearest pad after this one, or else the next number.
                    let next = match place(pad) {
                        Some((x, y)) => pads[order + 1..]
                            .iter()
                            .filter_map(|&other| place(other).map(|at| (other, (at.0 - x).hypot(at.1 - y))))
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(other, _)| other),
                        None => pads.get(order + 1).copied(),
                    };
                    let (from, to) = (&part.pins[pad], next.map(|next| &part.pins[next]));
                    if let Some(to) = to.filter(|to| to.node != from.node) {
                        let ends = [from, to].map(|pin| format!("{}.{}", part.id, pin.number));
                        faults.push(json!({ "kind": "short", "pins": ends }));
                    }
                }
            }
            _ => {}
        }
    }
    faults
}
