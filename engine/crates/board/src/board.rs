//! Circuit construction, independent solver islands and the deterministic event loop.

use crate::checks::Audit;
use crate::design::{Design, NodeId};
use crate::device::{
    Action, Build, Context, Device, ElId, ElementDef, ElementLimit, I2cAddress, LogicInput, Seen, SupplyLimit,
};
use crate::fake::Scripted;
use crate::parts::{self, Spec, Table};
use serde_json::{Map, Value, json};
use silicon::chip::{Chip, Event, Finding, Pad, Severity, Source, Stamped};
use silicon::elf::Image;
use silicon::time::{NEVER, Ps};
use solver::{Circuit, Element, GROUND, Node, Wave};
use std::collections::{BTreeMap, HashSet};

/// How far a chip may run ahead of another one: it hears the other at most that much late.
const QUANTUM: Ps = 250_000;

/// Answers of parts to each other at one moment; more means that they chase each other for ever.
const ROUNDS: usize = 10_000;

pub type Registry<'a> = &'a dyn Fn(&str) -> Option<Box<dyn Chip>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Simulated,
    Chip,
    Open,
    Dnp,
    Missing(String),
}

#[derive(Clone, Debug)]
pub struct Placed {
    pub spec: Option<Spec>,
    pub status: Status,
    pub at: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Sidecar {
    pub parts: BTreeMap<String, BTreeMap<String, String>>,
    /// Net, volts, series resistance and a current limit reserved for checks.
    pub power: Vec<(String, f64, f64, f64)>,
    pub rules: String,
    pub faults: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Console {
    pub part: String,
    pub t: Ps,
    pub text: String,
}

struct DeviceSlot {
    part: usize,
    device: Box<dyn Device>,
}

struct ChipPad {
    pin: u8,
    node: NodeId,
    drive: (ElId, ElId),
    pull: (ElId, ElId),
    last_volts: Option<f64>,
}

struct ChipSupply {
    index: u8,
    node: NodeId,
    current: ElId,
    last_volts: Option<f64>,
}

struct ChipSlot {
    part: usize,
    chip: Box<dyn Chip>,
    time: Ps,
    scripted: bool,
    pads: Vec<ChipPad>,
    supplies: Vec<ChipSupply>,
}

struct Island {
    circuit: Circuit,
}

pub struct Board {
    pub design: Design,
    pub placed: Vec<Placed>,
    pub elements: Vec<ElementDef>,
    pub ground: NodeId,
    pub t: Ps,
    pub findings: Vec<Finding>,
    pub console: Vec<Console>,
    pub notes: Vec<String>,
    devices: Vec<DeviceSlot>,
    device_inputs: Vec<HashSet<NodeId>>,
    device_volts: Vec<f64>,
    chips: Vec<ChipSlot>,
    islands: Vec<Island>,
    node_at: Vec<Option<(usize, Node)>>,
    element_at: Vec<Option<(usize, Element)>>,
    volts: Vec<f64>,
    amps: Vec<f64>,
    timers: BTreeMap<Ps, Vec<(usize, u32)>>,
    chip_events: BTreeMap<Ps, Vec<(usize, Event)>>,
    pub(crate) element_parts: Vec<Option<usize>>,
    pub(crate) limits: Vec<ElementLimit>,
    pub(crate) supplies: Vec<SupplyLimit>,
    pub(crate) logic: Vec<LogicInput>,
    pub(crate) audit: Audit,
}

fn root(parents: &mut [usize], node: usize) -> usize {
    let mut top = node;
    while parents[top] != top {
        top = parents[top];
    }
    let mut node = node;
    while parents[node] != node {
        let next = parents[node];
        parents[node] = top;
        node = next;
    }
    top
}

fn join(parents: &mut [usize], a: usize, b: usize) {
    let (a, b) = (root(parents, a), root(parents, b));
    if a != b {
        let (low, high) = if a < b { (a, b) } else { (b, a) };
        parents[high] = low;
    }
}

fn source_pair(
    design: &mut Design,
    elements: &mut Vec<ElementDef>,
    ground: NodeId,
    node: NodeId,
    source: Option<Source>,
) -> (ElId, ElId) {
    let internal = design.fresh_node();
    let voltage = elements.len();
    elements.push(ElementDef::Voltage {
        plus: internal,
        minus: ground,
        volts: source.map_or(0.0, |source| source.volts),
    });
    let series = elements.len();
    elements.push(ElementDef::Resistor {
        a: internal,
        b: node,
        ohms: source.map_or(f64::INFINITY, |source| source.ohms),
    });
    (voltage, series)
}

fn supply_names(index: u8) -> String {
    match index {
        0 => "IOVDD|VDD|3V3|VCC|VDD3P3|VDDA3P3|AVDD".into(),
        1 => "VREGIN|VREG_VIN|VDDPST1|VDD3P3_RTC|VDD3P3RTC".into(),
        _ => format!("VDD{index}|VDDPST{index}|VDDA{index}"),
    }
}

impl Board {
    pub fn new(mut design: Design, side: &Sidecar, registry: Registry) -> Result<Self, String> {
        let ground = design
            .ground()
            .ok_or("the board has no ground net (no net name contains GND)")?;
        let mut table = Table::standard();
        table.add(&side.rules, true)?;
        let mut elements = Vec::new();
        let mut devices = Vec::new();
        let mut chips = Vec::new();
        let mut placed = Vec::new();
        let mut initial_timers = Vec::new();
        let mut device_inputs = Vec::new();
        let mut i2c_devices: Vec<(usize, I2cAddress)> = Vec::new();
        let mut notes = Vec::new();
        let mut element_parts = Vec::new();
        let mut limits = Vec::new();
        let mut supply_limits = Vec::new();
        let mut logic = Vec::new();

        for part_index in 0..design.parts.len() {
            let id = design.parts[part_index].id.clone();
            let settings = side.parts.get(&id).cloned().unwrap_or_default();
            for (key, name) in &settings {
                if let Some(number) = key.strip_prefix("pins.") {
                    for pin in design.parts[part_index]
                        .pins
                        .iter_mut()
                        .filter(|pin| pin.number == number)
                    {
                        pin.function = name.clone();
                    }
                }
            }
            if design.parts[part_index].dnp || settings.get("dnp").is_some_and(|value| value == "1" || value == "true")
            {
                placed.push(Placed {
                    spec: None,
                    status: Status::Dnp,
                    at: None,
                });
                continue;
            }
            let mut spec = if let Some(kind) = settings.get("kind") {
                Some(Spec {
                    kind: kind.clone(),
                    source: "project settings".into(),
                    by: "project settings".into(),
                    ..Spec::default()
                })
            } else {
                table.find(&mut design.parts[part_index])
            };
            if let Some(spec) = &mut spec {
                spec.params.extend(
                    settings
                        .iter()
                        .filter(|(key, _)| {
                            !matches!(key.as_str(), "kind" | "script" | "dnp") && !key.starts_with("pins.")
                        })
                        .map(|(key, value)| (key.clone(), value.clone())),
                );
            }
            let Some(spec) = spec else {
                placed.push(Placed {
                    spec: None,
                    status: Status::Missing("no rule matches this part".into()),
                    at: None,
                });
                continue;
            };
            match parts::make(&spec, &design.parts[part_index]).map_err(|error| format!("{id}: {error}"))? {
                parts::Made::Open => placed.push(Placed {
                    spec: Some(spec),
                    status: Status::Open,
                    at: None,
                }),
                parts::Made::Device(mut device) => {
                    let device_index = devices.len();
                    let element_start = elements.len();
                    let mut build = Build {
                        design: &mut design,
                        part: part_index,
                        elements: &mut elements,
                        limits: &mut limits,
                        supplies: &mut supply_limits,
                        logic: &mut logic,
                        first_timer: Vec::new(),
                        notes: Vec::new(),
                        inputs: Vec::new(),
                        ground,
                    };
                    device.build(&mut build);
                    notes.extend(build.notes.into_iter().map(|note| format!("{id} {note}")));
                    device_inputs.push(build.inputs.into_iter().collect());
                    if let Some(address) = device.i2c_address() {
                        i2c_devices.push((part_index, address));
                    }
                    initial_timers.push((device_index, build.first_timer));
                    element_parts.resize(elements.len(), None);
                    element_parts[element_start..].fill(Some(part_index));
                    devices.push(DeviceSlot {
                        part: part_index,
                        device,
                    });
                    placed.push(Placed {
                        spec: Some(spec),
                        status: Status::Simulated,
                        at: Some(device_index),
                    });
                }
                parts::Made::Chip(name) => {
                    let script = settings
                        .get("script")
                        .cloned()
                        .or_else(|| design.parts[part_index].field(&["Script"]).map(str::to_string))
                        .unwrap_or_default();
                    let scripted = name == "script";
                    let mut chip: Box<dyn Chip> = if scripted {
                        Box::new(Scripted::new(&script).map_err(|error| format!("{id}: {error}"))?)
                    } else {
                        match registry(&name) {
                            Some(chip) => chip,
                            None => {
                                placed.push(Placed {
                                    spec: Some(spec),
                                    status: Status::Missing(format!("no chip model called {name:?}")),
                                    at: None,
                                });
                                continue;
                            }
                        }
                    };
                    let element_start = elements.len();
                    let mut pads = Vec::new();
                    let mut seen = HashSet::new();
                    let mut watched = 0u128;
                    let pin_nodes = design.parts[part_index]
                        .pins
                        .iter()
                        .map(|pin| (pin.function.clone(), pin.node))
                        .collect::<Vec<_>>();
                    for (function, node) in pin_nodes {
                        let Some(number) = chip.pad_by_name(&function) else {
                            continue;
                        };
                        if !seen.insert(number) {
                            continue;
                        }
                        let pad = chip.pad(number);
                        let drive = source_pair(&mut design, &mut elements, ground, node, pad.drive);
                        let pull = source_pair(&mut design, &mut elements, ground, node, pad.pull);
                        watched |= 1u128 << number;
                        pads.push(ChipPad {
                            pin: number,
                            node,
                            drive,
                            pull,
                            last_volts: None,
                        });
                    }
                    chip.stop_on(watched);
                    let mut supplies = Vec::new();
                    for index in 0..=u8::MAX {
                        let Some(range) = chip.supply(index) else {
                            break;
                        };
                        let names = supply_names(index);
                        let node = design.parts[part_index]
                            .find(&names)
                            .into_iter()
                            .next()
                            .map(|pin| design.parts[part_index].pins[pin].node)
                            .or_else(|| {
                                (index > 0)
                                    .then(|| {
                                        design.parts[part_index]
                                            .find(&supply_names(0))
                                            .into_iter()
                                            .next()
                                            .map(|pin| design.parts[part_index].pins[pin].node)
                                    })
                                    .flatten()
                            })
                            .unwrap_or(ground);
                        let current = elements.len();
                        elements.push(ElementDef::Current {
                            from: node,
                            to: ground,
                            amps: 0.0,
                        });
                        supplies.push(ChipSupply {
                            index,
                            node,
                            current,
                            last_volts: None,
                        });
                        supply_limits.push(SupplyLimit {
                            part: part_index,
                            vdd: node,
                            gnd: ground,
                            min: range.min,
                            max: range.max,
                            source: "supply range in the chip datasheet".into(),
                        });
                    }
                    let chip_index = chips.len();
                    chips.push(ChipSlot {
                        part: part_index,
                        chip,
                        time: 0,
                        scripted,
                        pads,
                        supplies,
                    });
                    placed.push(Placed {
                        spec: Some(spec),
                        status: Status::Chip,
                        at: Some(chip_index),
                    });
                    element_parts.resize(elements.len(), None);
                    element_parts[element_start..].fill(Some(part_index));
                }
            }
        }

        for (net, volts, ohms, _limit) in &side.power {
            let node = design
                .find(net)
                .ok_or_else(|| format!("no supply net called {net:?}"))?;
            if !volts.is_finite() || !ohms.is_finite() || *ohms <= 0.0 {
                return Err(format!("supply on {net} needs finite volts and positive resistance"));
            }
            source_pair(
                &mut design,
                &mut elements,
                ground,
                node,
                Some(Source {
                    volts: *volts,
                    ohms: *ohms,
                }),
            );
        }

        element_parts.resize(elements.len(), None);
        let node_count = design.nodes.len();
        let mut parents: Vec<_> = (0..node_count).collect();
        for element in &elements {
            let nodes = element.nodes();
            for pair in nodes.windows(2) {
                if pair[0] != ground && pair[1] != ground {
                    join(&mut parents, pair[0], pair[1]);
                }
            }
        }
        let mut roots = BTreeMap::new();
        let mut islands = Vec::new();
        for element in &elements {
            for node in element.nodes().into_iter().filter(|node| *node != ground) {
                let root = root(&mut parents, node);
                if let std::collections::btree_map::Entry::Vacant(entry) = roots.entry(root) {
                    let island = islands.len();
                    islands.push(Island {
                        circuit: Circuit::new(),
                    });
                    entry.insert(island);
                }
            }
        }
        let mut node_at = vec![None; node_count];
        for (node, place) in node_at.iter_mut().enumerate() {
            if node == ground {
                continue;
            }
            let root = root(&mut parents, node);
            if let Some(island) = roots.get(&root).copied() {
                let local = islands[island].circuit.node();
                *place = Some((island, local));
            }
        }
        let mut element_at = Vec::with_capacity(elements.len());
        for element in &elements {
            let nodes = element.nodes();
            let island = nodes.iter().find_map(|node| node_at[*node].map(|place| place.0));
            let Some(island) = island else {
                element_at.push(None);
                continue;
            };
            let local = |node: NodeId| node_at[node].map_or(GROUND, |place| place.1);
            let circuit = &mut islands[island].circuit;
            let added = match *element {
                ElementDef::Resistor { a, b, ohms } => circuit.resistor(local(a), local(b), ohms),
                ElementDef::Capacitor { a, b, farads } => circuit.capacitor(local(a), local(b), farads),
                ElementDef::Coil { a, b, henries } => circuit.coil(local(a), local(b), henries),
                ElementDef::Voltage { plus, minus, volts } => {
                    circuit.voltage_source(local(plus), local(minus), Wave::Constant(volts))
                }
                ElementDef::Current { from, to, amps } => {
                    circuit.current_source(local(from), local(to), Wave::Constant(amps))
                }
                ElementDef::Diode { anode, cathode, model } => circuit.diode(local(anode), local(cathode), model),
                ElementDef::Bipolar {
                    collector,
                    base,
                    emitter,
                    model,
                } => circuit.bipolar(local(collector), local(base), local(emitter), model),
                ElementDef::Mosfet {
                    drain,
                    gate,
                    source,
                    model,
                } => circuit.mosfet(local(drain), local(gate), local(source), model),
            };
            element_at.push(Some((island, added)));
        }

        let mut board = Self {
            volts: vec![0.0; node_count],
            amps: vec![0.0; elements.len()],
            design,
            placed,
            elements,
            ground,
            t: 0,
            findings: Vec::new(),
            console: Vec::new(),
            notes,
            devices,
            device_inputs,
            device_volts: vec![0.0; node_count],
            chips,
            islands,
            node_at,
            element_at,
            timers: BTreeMap::new(),
            chip_events: BTreeMap::new(),
            element_parts,
            limits,
            supplies: supply_limits,
            logic,
            audit: Audit::default(),
        };
        for island in &mut board.islands {
            island.circuit.settle().map_err(|error| error.to_string())?;
        }
        board.refresh();
        board.device_volts.clone_from(&board.volts);
        board.check_i2c(&i2c_devices);
        for (device, timers) in initial_timers {
            for (id, at) in timers {
                board.timers.entry(at).or_default().push((device, id));
            }
        }
        for index in 0..board.chips.len() {
            let run = board.chips[index].chip.run(0);
            board.chips[index].time = run.at;
            board.queue_chip_output(index);
        }
        board.run(0)?;
        Ok(board)
    }

    fn check_i2c(&mut self, devices: &[(usize, I2cAddress)]) {
        for (index, &(part, a)) in devices.iter().enumerate() {
            for &(other, b) in &devices[index + 1..] {
                if (a.scl, a.sda, a.address) == (b.scl, b.sda, b.address) && !(a.shared && b.shared) {
                    let message = format!(
                        "{} and {} both answer I2C address 0x{:02x}",
                        self.design.parts[part].id, self.design.parts[other].id, a.address
                    );
                    self.findings
                        .push(Finding::new(0, Severity::Warning, "i2c-address-conflict", message));
                }
            }
        }
        let mut checked = HashSet::new();
        for &(_, address) in devices {
            if !checked.insert((address.scl, address.sda)) {
                continue;
            }
            let missing = [address.scl, address.sda]
                .into_iter()
                .filter(|&node| self.volts[node] < 1.0)
                .map(|node| self.net_name(node))
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                self.findings.push(Finding::new(
                    0,
                    Severity::Warning,
                    "i2c-no-pullup",
                    format!("I2C lines stay low without pull-ups: {}", missing.join(", ")),
                ));
            }
        }
    }

    pub fn island_count(&self) -> usize {
        self.islands.len()
    }

    pub fn volts(&self, node: NodeId) -> f64 {
        self.volts[node]
    }

    pub fn net_volts(&self, net: &str) -> Option<f64> {
        self.design.find(net).map(|node| self.volts(node))
    }

    pub fn net_name(&self, node: NodeId) -> String {
        self.design.net_name(node)
    }

    pub fn element_amps(&self, element: ElId) -> f64 {
        self.amps[element]
    }

    fn refresh(&mut self) {
        for node in 0..self.design.nodes.len() {
            self.volts[node] =
                self.node_at[node].map_or(0.0, |(island, local)| self.islands[island].circuit.voltage(local));
        }
        for (element, place) in self.element_at.iter().enumerate() {
            self.amps[element] = place.map_or(0.0, |(island, local)| self.islands[island].circuit.current(local, 0));
        }
    }

    fn solve(&mut self) -> Result<(), String> {
        for island in &mut self.islands {
            island.circuit.run_to(self.t).map_err(|error| error.to_string())?;
        }
        self.refresh();
        Ok(())
    }

    fn set_resistance(&mut self, element: ElId, ohms: f64) {
        if let Some((island, local)) = self.element_at[element] {
            self.islands[island].circuit.set_resistance(local, ohms);
        }
    }

    fn set_source(&mut self, element: ElId, value: f64) {
        if let Some((island, local)) = self.element_at[element] {
            self.islands[island].circuit.set_source(local, Wave::Constant(value));
        }
    }

    fn apply_device_actions(&mut self, device: usize, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Resistance(element, ohms) => self.set_resistance(element, ohms),
                Action::Voltage(element, volts) | Action::Current(element, volts) => self.set_source(element, volts),
                Action::Timer { id, at } => self.timers.entry(at).or_default().push((device, id)),
                Action::Finding(finding) => self.findings.push(finding),
            }
        }
    }

    fn sync_inputs(&mut self) -> bool {
        let t = self.t;
        let mut changed = false;
        for slot in &mut self.chips {
            let mut met = false;
            for pad in &mut slot.pads {
                let volts = self.volts[pad.node];
                if pad.last_volts != Some(volts) {
                    slot.chip.set_pad(t, pad.pin, volts);
                    pad.last_volts = Some(volts);
                    changed = true;
                    met = true;
                }
            }
            for supply in &mut slot.supplies {
                let volts = self.volts[supply.node] - self.volts[self.ground];
                if supply.last_volts != Some(volts) {
                    slot.chip.set_supply(t, supply.index, volts);
                    supply.last_volts = Some(volts);
                    changed = true;
                    met = true;
                }
            }
            if met {
                slot.time = slot.time.max(t);
            }
        }
        changed
    }

    fn sync_device_inputs(&mut self) -> bool {
        let changed = (0..self.volts.len())
            .filter(|&node| self.device_volts[node] != self.volts[node])
            .collect::<Vec<_>>();
        for &node in &changed {
            self.device_volts[node] = self.volts[node];
        }
        let mut acted = false;
        for node in changed {
            for device in 0..self.devices.len() {
                if !self.device_inputs[device].contains(&node) {
                    continue;
                }
                let mut actions = Vec::new();
                let mut context = Context {
                    t: self.t,
                    volts: &self.volts,
                    amps: &self.amps,
                    actions: &mut actions,
                };
                self.devices[device].device.input(&mut context, node, self.volts[node]);
                acted |= !actions.is_empty();
                self.apply_device_actions(device, actions);
            }
        }
        acted
    }

    fn update_loads(&mut self) {
        let mut changes = Vec::new();
        for slot in &mut self.chips {
            for supply in &slot.supplies {
                let amps = slot.chip.current(supply.index);
                changes.push((supply.current, if amps.is_finite() { amps.max(0.0) } else { 0.0 }));
            }
        }
        for (element, amps) in changes {
            self.set_source(element, amps);
        }
    }

    fn queue_chip_output(&mut self, index: usize) {
        let slot = &mut self.chips[index];
        let part = slot.part;
        for finding in slot.chip.drain_findings() {
            if finding.code == "console" {
                self.console.push(Console {
                    part: self.design.parts[part].id.clone(),
                    t: finding.t,
                    text: finding.message.clone(),
                });
            }
            self.findings.push(finding);
        }
        let mut events = slot.chip.drain_events();
        events.sort_by_key(|Stamped { t, .. }| *t);
        for Stamped { t, event } in events {
            self.chip_events.entry(t).or_default().push((index, event));
        }
    }

    fn apply_chip_event(&mut self, index: usize, event: Event) {
        let slot = &self.chips[index];
        let Event::Pad {
            pin,
            pad: Pad { drive, pull },
        } = event;
        let mut actions = Vec::new();
        for pad in slot.pads.iter().filter(|pad| pad.pin == pin) {
            for (pair, source) in [(pad.drive, drive), (pad.pull, pull)] {
                actions.push(Action::Voltage(pair.0, source.map_or(0.0, |source| source.volts)));
                actions.push(Action::Resistance(
                    pair.1,
                    source.map_or(f64::INFINITY, |source| source.ohms),
                ));
            }
        }
        self.apply_device_actions(usize::MAX, actions);
    }

    fn process_chip_events(&mut self) {
        while self.chip_events.first_key_value().is_some_and(|(at, _)| *at <= self.t) {
            let at = *self.chip_events.first_key_value().unwrap().0;
            let due = self.chip_events.remove(&at).unwrap();
            for (chip, event) in due {
                self.apply_chip_event(chip, event);
            }
        }
    }

    fn process_timers(&mut self) -> Result<(), String> {
        while self.timers.first_key_value().is_some_and(|(at, _)| *at <= self.t) {
            let at = *self.timers.first_key_value().unwrap().0;
            let due = self.timers.remove(&at).unwrap();
            for (device, id) in due {
                let mut actions = Vec::new();
                let mut context = Context {
                    t: self.t,
                    volts: &self.volts,
                    amps: &self.amps,
                    actions: &mut actions,
                };
                self.devices[device].device.timer(&mut context, id);
                self.apply_device_actions(device, actions);
            }
        }
        Ok(())
    }

    fn settle(&mut self) -> Result<(), String> {
        for _ in 0..ROUNDS {
            self.process_chip_events();
            self.process_timers()?;
            self.update_loads();
            self.solve()?;
            let inputs_changed = self.sync_inputs();
            let devices_changed = self.sync_device_inputs();
            for index in 0..self.chips.len() {
                let slot = &self.chips[index];
                if (inputs_changed || slot.scripted) && slot.chip.wake() <= self.t {
                    let run = self.chips[index].chip.run(self.t);
                    self.chips[index].time = run.at;
                    self.queue_chip_output(index);
                }
            }
            for index in 0..self.chips.len() {
                self.queue_chip_output(index);
            }
            let more = self.chip_events.first_key_value().is_some_and(|(at, _)| *at <= self.t)
                || self.timers.first_key_value().is_some_and(|(at, _)| *at <= self.t);
            if !inputs_changed && !devices_changed && !more {
                return Ok(());
            }
        }
        Err(format!(
            "the circuit does not come to rest at {} s",
            self.t as f64 * 1e-12
        ))
    }

    pub fn run(&mut self, until: Ps) -> Result<(), String> {
        if until < self.t {
            return Err(format!("time runs forward only: {until} is before {}", self.t));
        }
        self.settle()?;
        loop {
            let next_timer = self.timers.first_key_value().map(|(at, _)| *at).unwrap_or(NEVER);
            let next_output = self.chip_events.first_key_value().map(|(at, _)| *at).unwrap_or(NEVER);
            let next_sample = self
                .chips
                .iter()
                .filter(|slot| slot.scripted)
                .map(|slot| slot.chip.wake())
                .filter(|at| *at > self.t)
                .min()
                .unwrap_or(NEVER);
            let next_audit = if self.chips.iter().all(|slot| slot.scripted) {
                self.audit.next
            } else {
                NEVER
            };
            let mut next = until
                .min(next_timer)
                .min(next_output)
                .min(next_sample)
                .min(next_audit)
                .max(self.t);
            let behind = |board: &Board, next| {
                board
                    .chips
                    .iter()
                    .enumerate()
                    .filter(|(_, slot)| {
                        slot.time < next && !(slot.scripted && slot.time + 1 == next && slot.chip.wake() == next)
                    })
                    .min_by_key(|(_, slot)| slot.time)
                    .map(|(index, _)| index)
            };
            let mut candidate = behind(self, next);
            if candidate.is_none() && next < until && next_output > next && next_timer > next && next_sample > next {
                let reached = self.chips.iter().map(|slot| slot.time).max().unwrap_or(next);
                next = next.max(reached).min(until);
                candidate = behind(self, next);
            }
            if let Some(index) = candidate {
                let slot = &self.chips[index];
                let from = slot.time;
                let mut target = if !slot.scripted && next_sample == next && next_output > next {
                    until.min(next_output)
                } else {
                    next
                };
                // Nobody runs further ahead than this of a chip that may still speak to it.
                for (other, slot) in self.chips.iter().enumerate() {
                    if other != index {
                        target = target.min(slot.chip.wake().max(slot.time).saturating_add(QUANTUM));
                    }
                }
                target = target.max(from + 1);
                if slot.scripted && slot.chip.wake() == target {
                    target -= 1;
                }
                let run = self.chips[index].chip.run(target);
                if run.at < from {
                    return Err(format!("chip {index} moved backwards from {from} to {}", run.at));
                }
                self.chips[index].time = run.at;
                self.queue_chip_output(index);
                continue;
            }
            for island in &mut self.islands {
                island.circuit.run_to(next).map_err(|error| error.to_string())?;
            }
            self.t = next;
            self.refresh();
            self.settle()?;
            if self.t >= self.audit.next {
                crate::checks::audit(self);
                self.audit.next = self.t + crate::checks::EVERY;
            }
            if self.t == until && self.chips.iter().all(|slot| slot.time >= until) {
                return Ok(());
            }
        }
    }

    pub fn command(&mut self, part: &str, name: &str, value: Value) -> Result<(), String> {
        let part_index = self.design.part(part).ok_or_else(|| format!("no part called {part}"))?;
        let placed = &self.placed[part_index];
        if placed.status != Status::Simulated {
            return Err(format!("{part} takes no commands"));
        }
        let device = placed.at.ok_or_else(|| format!("{part} takes no commands"))?;
        let mut actions = Vec::new();
        let mut context = Context {
            t: self.t,
            volts: &self.volts,
            amps: &self.amps,
            actions: &mut actions,
        };
        self.devices[device]
            .device
            .command(&mut context, name, &value)
            .map_err(|error| format!("{part}: {error}"))?;
        self.apply_device_actions(device, actions);
        self.update_loads();
        self.solve()?;
        self.sync_inputs();
        self.sync_device_inputs();
        self.solve()?;
        self.sync_inputs();
        Ok(())
    }

    pub fn load(&mut self, part: &str, image: &Image) -> Result<(), String> {
        let part_index = self.design.part(part).ok_or_else(|| format!("no part called {part}"))?;
        let placed = &self.placed[part_index];
        if placed.status != Status::Chip {
            return Err(format!("{part} is not a chip"));
        }
        let chip = placed.at.ok_or_else(|| format!("{part} is not a chip"))?;
        self.chips[chip].chip.load(image)
    }

    pub fn states(&self) -> Value {
        let seen = Seen {
            amps: &self.amps,
            volts: &self.volts,
        };
        let mut parts = Map::new();
        for device in &self.devices {
            let state = device.device.state(&seen);
            if !state.is_null() {
                parts.insert(self.design.parts[device.part].id.clone(), state);
            }
        }
        for chip in &self.chips {
            parts.insert(
                self.design.parts[chip.part].id.clone(),
                json!({
                    "kind": "chip",
                    "name": self.design.parts[chip.part].value,
                    "volts": chip.supplies.first().map(|supply| self.volts[supply.node]),
                    "asleep": chip.chip.wake() == NEVER,
                }),
            );
        }
        Value::Object(parts)
    }
}
