//! Circuit construction, independent solver islands and the deterministic event loop.

use crate::checks::Audit;
use crate::design::{Design, NodeId};
use crate::device::{
    Action, Build, Context, Device, ElId, ElementDef, ElementLimit, FELT, I2cAddress, Levels, LogicInput, Picture,
    Seen, SupplyLimit,
};
use crate::fake::Scripted;
use crate::faults::{self, Fault, Noise, Step, Weak};
use crate::parts::{self, Spec, Table};
use crate::record::Record;
use serde_json::{Map, Value, json};
use silicon::chip::{
    BitRow, BitWires, Chip, Event, Finding, I2cAnswer, I2cRow, I2cWires, Pad, Severity, Source, Stamped,
};
use silicon::elf::Image;
use silicon::time::{NEVER, Ps};
use solver::{Circuit, Element, GROUND, Node, Wave};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

/// How far a chip may run ahead of another one: it hears the other at most that much late.
const QUANTUM: Ps = 250_000;

/// Answers of parts to each other at one moment; more means that they chase each other for ever.
const ROUNDS: usize = 10_000;
/// So many of the last rounds tell which parts those are.
const NAMED: usize = 10;

/// A smaller change of a voltage is noise of the solution, and nobody is told.
/// Without it a chip and its supply can answer each other for ever.
const STILL: f64 = 1e-6;

/// The same for the supply of a chip. All its pads follow the supply, so each ripple that the
/// chip's own current makes would come back as a change of every pad. Own choice, a thirtieth
/// of what a step of the solver may miss at 3.3 V.
const SUPPLY_STILL: f64 = 1e-4;

fn moved(last: Option<f64>, volts: f64) -> bool {
    last.is_none_or(|last| (last - volts).abs() > STILL)
}

pub type Registry<'a> = &'a dyn Fn(&str) -> Option<Box<dyn Chip>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Simulated,
    Chip,
    /// A small circuit whose parts are simulated.
    Module,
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
    /// Supplies with a `type`, as part and net: each becomes a part of the board, set up in `parts`.
    pub clipped: Vec<(String, String)>,
    pub rules: String,
    /// Defects to build in, see `faults.rs`.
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
    /// Takes no part in anything any more: a deliberate fault.
    silent: bool,
    noise: Noise,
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
    /// A voltage source holds the node, whatever the chip draws.
    firm: bool,
    amps: f64,
    last_volts: Option<f64>,
}

struct ChipSlot {
    part: usize,
    chip: Box<dyn Chip>,
    time: Ps,
    scripted: bool,
    pads: Vec<ChipPad>,
    /// The pads that are wired, one bit each.
    wired: u128,
    supplies: Vec<ChipSupply>,
    reset: Option<ResetPin>,
    /// The ground of its board.
    ground: NodeId,
    /// Bytes from the USB serial port that are not yet a whole character.
    typed: Vec<u8>,
}

/// CHIP_EN, CHIP_PU, RUN or NRST: the chip rests while it is low.
struct ResetPin {
    node: NodeId,
    asserted: bool,
}

/// Low and high level of the reset pin as shares of the supply: VIL_nRST and
/// VIH_nRST in the ESP32-C3 datasheet, DC characteristics.
const RESET_LOW: f64 = 0.25;
const RESET_HIGH: f64 = 0.75;

/// While a chip rests nothing else may happen on the board, so somebody has to
/// look whether its reset pin has risen. Own choice.
const RESET_LOOK: Ps = 100 * silicon::time::US;

struct Island {
    circuit: Circuit,
    /// What of the board is in here, and where.
    nodes: Vec<(NodeId, Node)>,
    elements: Vec<(ElId, Element)>,
    /// The version of the solution that was copied to the board last.
    copied: Option<u64>,
    /// The probes whose nodes the circuit notes, in its order.
    probes: Vec<usize>,
}

/// How much work the board has done so far, to see where time goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Moments at which the circuit was brought to rest, and rounds that took.
    pub moments: u64,
    pub rounds: u64,
    /// How often the equations of an island were solved.
    pub solves: u64,
    /// Calls of `Chip::run`.
    pub slices: u64,
    /// Changes of pads that came from chips.
    pub events: u64,
}

/// An I2C bus while bytes go over it without the circuit.
struct I2cBus {
    /// The switches of the targets on SDA, with their resistance.
    pulls: Vec<(ElId, f64)>,
    /// All voltages, those of the two lines as they would be now.
    volts: Vec<f64>,
    low: f64,
    high: f64,
    t: Ps,
    /// What else the targets did.
    answers: Vec<(usize, Vec<Action>)>,
}

impl I2cBus {
    fn level(&self, high: bool) -> f64 {
        if high { self.high } else { self.low }
    }

    fn pulled(&self) -> bool {
        self.pulls.iter().any(|(_, ohms)| ohms.is_finite())
    }
}

/// What a chip does to its pads.
enum Sent {
    Pad(Event),
    Bits(BitRow),
    Bytes(I2cRow),
}

/// Below this a resistor on an I2C line is no pull-up but a closed switch or a short. Own choice.
const PULL_UP: f64 = 500.0;

pub struct Board {
    work: Work,
    /// Every edge goes through the circuit, also where rows of bits would do.
    exact: bool,
    pub design: Design,
    pub placed: Vec<Placed>,
    pub elements: Vec<ElementDef>,
    /// The ground of the first board: zero volts of the circuit.
    pub ground: NodeId,
    pub t: Ps,
    pub findings: Vec<Finding>,
    pub console: Vec<Console>,
    pub notes: Vec<String>,
    pub faults: Vec<Fault>,
    /// Dates at which faults come and go, in order.
    pub(crate) plan: Vec<(Ps, usize, bool)>,
    /// Supplies of the project file, each with its voltage source.
    pub(crate) rails: Vec<(String, ElId)>,
    /// Parts that are not what they should be: how many times their value.
    drifts: BTreeMap<ElId, f64>,
    /// Supplies with another voltage than their own.
    forced: BTreeMap<ElId, Weak>,
    devices: Vec<DeviceSlot>,
    /// By node, the devices that hear of its changes, and the voltage they were told last.
    listeners: Vec<Vec<usize>>,
    device_volts: Vec<f64>,
    /// Nodes that may have another voltage than `device_volts`.
    moved: Vec<NodeId>,
    /// The devices that answered to the last changes.
    acted: Vec<usize>,
    /// An empty list for the next answer of a device, so that its memory is used again.
    spare: Vec<Action>,
    chips: Vec<ChipSlot>,
    islands: Vec<Island>,
    element_at: Vec<Option<(usize, Element)>>,
    volts: Vec<f64>,
    amps: Vec<f64>,
    timers: BTreeMap<Ps, Vec<(usize, u32)>>,
    /// In order of time, then of arrival; with the chip each came from.
    chip_events: VecDeque<(Ps, usize, Sent)>,
    pub(crate) element_parts: Vec<Option<usize>>,
    pub(crate) limits: Vec<ElementLimit>,
    pub(crate) supplies: Vec<SupplyLimit>,
    pub(crate) logic: Vec<LogicInput>,
    pub(crate) audit: Audit,
    /// What fingers add to the nodes they touch, in farads.
    fingers: BTreeMap<NodeId, f64>,
    /// The parts with an I2C address.
    i2c_devices: Vec<(usize, I2cAddress)>,
    /// By device, the pairs of wires that it makes one now.
    joined: BTreeMap<usize, Vec<(NodeId, NodeId)>>,
    /// Pairs of parts that were reported for the same I2C address.
    conflicts: HashSet<(usize, usize)>,
    /// What probes have seen.
    pub(crate) record: Record,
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

/// Takes the text out of `bytes`; the beginning of a character at the end stays there.
pub(crate) fn whole_characters(bytes: &mut Vec<u8>) -> String {
    // Asked after every step of a chip: nothing typed must not cost an allocation.
    if bytes.is_empty() {
        return String::new();
    }
    let whole = match std::str::from_utf8(bytes) {
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        _ => bytes.len(),
    };
    let rest = bytes.split_off(whole);
    String::from_utf8_lossy(&std::mem::replace(bytes, rest)).into_owned()
}

/// The pad that a pin names. KiCad's symbols add what else a pad can do, as `GPIO26_ADC0`, and
/// Espressif's module symbols write `IO6` and `IO20/RXD` for `GPIO6` and `GPIO20`.
fn pad_of(chip: &dyn Chip, function: &str) -> Option<u8> {
    // KiCad's ATmega symbols write `XTAL1/PB6` and `~{RESET}/PC6`.
    let port = || function.split('/').skip(1).find_map(|name| chip.pad_by_name(name));
    chip.pad_by_name(function).or_else(port).or_else(|| {
        let first = function.split(['/', '_']).next()?;
        let number = first.strip_prefix("GPIO").or_else(|| first.strip_prefix("IO"))?;
        chip.pad_by_name(&format!("GPIO{}", number.parse::<u8>().ok()?))
    })
}

/// Whether a net has more on it than this part and capacitors.
fn is_fed(design: &Design, chip: usize, node: NodeId) -> bool {
    design.parts.iter().enumerate().any(|(index, part)| {
        let name = part.id.rsplit('.').next().unwrap_or("");
        let capacitor = name
            .strip_prefix('C')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        index != chip && !capacitor && part.pins.iter().any(|pin| pin.node == node)
    })
}

fn supply_names(index: u8) -> String {
    match index {
        0 => "IOVDD|VDDIO|VDDIN|VDD|3V3|VCC|VDD3P3|VDDA3P3|AVDD".into(),
        1 => "VREGIN|VREG_VIN|VDDPST1|VDD3P3_RTC|VDD3P3RTC|VDDA".into(),
        2 => "VDD2|VDDPST2|VDDA2|VBAT".into(),
        _ => format!("VDD{index}|VDDPST{index}|VDDA{index}"),
    }
}

impl Board {
    pub fn new(mut design: Design, side: &Sidecar, registry: Registry) -> Result<Self, String> {
        let ground = design
            .grounds
            .first()
            .map(|&(_, node)| node)
            .or_else(|| design.ground())
            .ok_or("the board has no ground net (no net name contains GND)")?;
        let mut notes = Vec::new();
        let kind = |id: &str| side.parts.get(id)?.get("kind").cloned();
        // The project's own rules may hold modules as well. Every line keeps its number.
        let split = |modules: bool| -> String {
            let lines = side.rules.lines();
            lines
                .flat_map(|line| {
                    [
                        if crate::modules::Modules::owns(line) == modules {
                            line
                        } else {
                            ""
                        },
                        "\n",
                    ]
                })
                .collect()
        };
        let modules = crate::modules::expand(&mut design, &kind, &split(true), &mut notes)?;
        let mut table = Table::standard();
        table.add(&split(false), true)?;
        let mut elements = Vec::new();
        let mut devices = Vec::new();
        let mut chips = Vec::new();
        let mut placed = Vec::new();
        let mut missing = Vec::new();
        let mut initial_timers = Vec::new();
        let mut device_inputs: Vec<HashSet<NodeId>> = Vec::new();
        let mut i2c_devices: Vec<(usize, I2cAddress)> = Vec::new();
        let mut element_parts = Vec::new();
        let mut limits = Vec::new();
        let mut supply_limits = Vec::new();
        let mut logic: Vec<LogicInput> = Vec::new();
        let rail_names: Vec<_> = side.power.iter().map(|(net, ..)| format!("PWR_{net}")).collect();
        if !side.faults.is_empty() {
            // A fault may name a pin as the rules do.
            for part in &mut design.parts {
                table.find(part);
            }
        }
        let planned = faults::cut(&mut design, &side.faults, &rail_names)?;
        // A board without a cable to the first one has a ground that nothing holds. This keeps
        // it at zero and carries no current worth naming. Own choice.
        for &(_, node) in design.grounds.iter().skip(1) {
            elements.push(ElementDef::Resistor {
                a: node,
                b: ground,
                ohms: 1e9,
            });
        }

        // Values first: a part may ask what else is on the board.
        for part in &mut design.parts {
            if let Some(value) = side.parts.get(&part.id).and_then(|settings| settings.get("value")) {
                part.value = value.clone();
            }
        }

        for part_index in 0..design.parts.len() {
            let id = design.parts[part_index].id.clone();
            // The ground of the part's own board.
            let home = design.ground_of(&id).unwrap_or(ground);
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
            if let Some(module) = modules.get(&part_index) {
                placed.push(Placed {
                    spec: Some(Spec {
                        kind: "module".into(),
                        params: BTreeMap::from([("name".into(), module.name.clone())]),
                        source: module.source.clone(),
                        by: "modules.txt".into(),
                    }),
                    status: Status::Module,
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
                parts::Made::Missing(code, why) => {
                    missing.push(Finding::new(0, Severity::Warning, code, why.clone()).of(&id));
                    placed.push(Placed {
                        spec: Some(spec),
                        status: Status::Missing(why),
                        at: None,
                    });
                }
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
                        ground: home,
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
                        silent: false,
                        noise: Noise::new(part_index),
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
                        let Some(number) = pad_of(chip.as_ref(), &function) else {
                            continue;
                        };
                        if !seen.insert(number) {
                            continue;
                        }
                        let pad = chip.pad(number);
                        let drive = source_pair(&mut design, &mut elements, home, node, pad.drive);
                        let pull = source_pair(&mut design, &mut elements, home, node, pad.pull);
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
                        let part = &design.parts[part_index];
                        // Pins of one name are one supply: the first that something feeds counts.
                        let same: Vec<_> = part.find(&names).into_iter().map(|pin| &part.pins[pin]).collect();
                        let (alive, dead): (Vec<&crate::design::Pin>, Vec<_>) = same.into_iter().partition(|pin| {
                            let rail = &design.nodes[pin.node].name;
                            side.power.iter().any(|(net, ..)| net == rail) || is_fed(&design, part_index, pin.node)
                        });
                        for pin in dead.iter().filter(|_| index == 0) {
                            let message = format!(
                                "supply pin {} ({}) is connected to nothing that could feed it",
                                pin.number, pin.function
                            );
                            missing.push(Finding::new(0, Severity::Warning, "supply-pin-open", message).of(&id));
                        }
                        let fed = alive.first().or(dead.first()).map(|pin| pin.node);
                        let node = fed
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
                            .unwrap_or(home);
                        let current = elements.len();
                        elements.push(ElementDef::Current {
                            from: node,
                            to: home,
                            amps: 0.0,
                        });
                        supplies.push(ChipSupply {
                            index,
                            node,
                            current,
                            firm: false,
                            amps: 0.0,
                            last_volts: None,
                        });
                        supply_limits.push(SupplyLimit {
                            part: part_index,
                            vdd: node,
                            gnd: home,
                            min: range.min,
                            max: range.max,
                            source: "supply range in the chip datasheet".into(),
                        });
                    }
                    let part = &design.parts[part_index];
                    let pin = part
                        .find("CHIP_EN|EN|CHIP_PU|EN/CHIP_PU|RUN|NRST|RESET|RESETN|~{RESET}")
                        .first()
                        .map(|&pin| &part.pins[pin]);
                    let reset = pin.map(|pin| (pin.function.clone(), pin.node));
                    let reset = reset.and_then(|(name, node)| {
                        let pins = design.parts.iter().flat_map(|part| &part.pins);
                        if ["RUN", "NRST", "RESET", "RESETN", "~{RESET}"]
                            .iter()
                            .any(|own| name.eq_ignore_ascii_case(own))
                        {
                            // The RP2040, the STM32 and the SAMD21 pull it up themselves, the ESP32 family does not.
                            elements.push(ElementDef::Resistor {
                                a: supplies.first().map_or(home, |supply| supply.node),
                                b: node,
                                ohms: 50e3,
                            });
                        } else if pins.filter(|pin| pin.node == node).count() < 2 {
                            notes.push(format!(
                                "{id}: {name} hangs in the air and needs a pull-up; taken as high"
                            ));
                            return None;
                        }
                        Some(ResetPin { node, asserted: false })
                    });
                    let chip_index = chips.len();
                    chips.push(ChipSlot {
                        part: part_index,
                        chip,
                        time: 0,
                        scripted,
                        pads,
                        wired: watched,
                        supplies,
                        reset,
                        ground: home,
                        typed: Vec::new(),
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

        let mut rails = Vec::new();
        for ((net, volts, ohms, _limit), name) in side.power.iter().zip(rail_names) {
            let node = design
                .find(net)
                .ok_or_else(|| format!("no supply net called {net:?}"))?;
            if !volts.is_finite() || !ohms.is_finite() || *ohms <= 0.0 {
                return Err(format!("supply on {net} needs finite volts and positive resistance"));
            }
            let home = design.ground_of(&design.nodes[node].name).unwrap_or(ground);
            let (voltage, _) = source_pair(
                &mut design,
                &mut elements,
                home,
                node,
                Some(Source {
                    volts: *volts,
                    ohms: *ohms,
                }),
            );
            rails.push((name, voltage));
        }

        let held = chips.iter_mut().flat_map(|slot| {
            let home = slot.ground;
            slot.supplies.iter_mut().map(move |supply| (home, supply))
        });
        for (ground, supply) in held {
            supply.firm = supply.node == ground
                || elements.iter().any(|element| match *element {
                    ElementDef::Voltage { plus, minus, .. } => {
                        (plus, minus) == (supply.node, ground) || (minus, plus) == (supply.node, ground)
                    }
                    _ => false,
                });
        }

        element_parts.resize(elements.len(), None);
        let readers: BTreeSet<_> = logic.iter().map(|input| input.part).collect();
        let built = faults::Built {
            elements: &elements,
            element_parts: &element_parts,
            placed: &placed,
            readers: &readers,
            rails: &rails,
        };
        let (faults, switches) = faults::arm(planned, &built)?;
        elements.extend(switches);
        element_parts.resize(elements.len(), None);
        let node_count = design.nodes.len();
        let mut parents: Vec<_> = (0..node_count).collect();
        for element in &elements {
            // Ground joins nothing. An element with ground at its middle pin still joins the others.
            let mut nodes = element.nodes().into_iter().filter(|node| *node != ground);
            if let Some(first) = nodes.next() {
                for other in nodes {
                    join(&mut parents, first, other);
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
                        nodes: Vec::new(),
                        elements: Vec::new(),
                        copied: None,
                        probes: Vec::new(),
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
                islands[island].nodes.push((node, local));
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
                ElementDef::Regulated {
                    output,
                    reference,
                    supply,
                    volts,
                } => circuit.regulated_source(local(output), local(reference), local(supply), Wave::Constant(volts)),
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
            islands[island].elements.push((element_at.len(), added));
            element_at.push(Some((island, added)));
        }

        let mut listeners = vec![Vec::new(); node_count];
        for (device, inputs) in device_inputs.iter().enumerate() {
            for &node in inputs {
                listeners[node].push(device);
            }
        }

        let mut board = Self {
            work: Work::default(),
            exact: false,
            volts: vec![0.0; node_count],
            amps: vec![0.0; elements.len()],
            design,
            placed,
            elements,
            ground,
            t: 0,
            findings: missing,
            console: Vec::new(),
            notes,
            plan: faults::plan(&faults),
            faults,
            rails,
            drifts: BTreeMap::new(),
            forced: BTreeMap::new(),
            devices,
            listeners,
            moved: Vec::new(),
            acted: Vec::new(),
            spare: Vec::new(),
            device_volts: vec![0.0; node_count],
            chips,
            islands,
            element_at,
            timers: BTreeMap::new(),
            chip_events: VecDeque::new(),
            element_parts,
            limits,
            supplies: supply_limits,
            logic,
            audit: Audit::default(),
            fingers: BTreeMap::new(),
            i2c_devices: Vec::new(),
            joined: BTreeMap::new(),
            conflicts: HashSet::new(),
            record: Record::default(),
        };
        // What is broken from the start never carried a current.
        board.faults_due();
        board.start()?;
        board.device_volts.clone_from(&board.volts);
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
        // Straps have a level only now that the board stands.
        for (part, address) in &mut i2c_devices {
            let strap = board.placed[*part]
                .at
                .and_then(|at| board.devices[at].device.i2c_strap());
            let zero = board.volts(board.home(*part));
            address.address |= strap.is_some_and(|node| board.volts(node) - zero >= 1.0) as u8;
            let whole = board.placed[*part]
                .at
                .and_then(|at| board.devices[at].device.i2c_strapped(&board.volts));
            address.address = whole.unwrap_or(address.address);
        }
        board.i2c_devices = i2c_devices;
        board.pass_i2c();
        board.i2c_conflicts();
        board.i2c_pull_ups();
        Ok(board)
    }

    /// The state at power-on. A chip drives and pulls its pads with its supply, which is known only
    /// once the circuit has been solved without them: they must not feed a board without power.
    fn start(&mut self) -> Result<(), String> {
        for chip in 0..self.chips.len() {
            for pad in 0..self.chips[chip].pads.len() {
                let ChipPad { drive, pull, .. } = self.chips[chip].pads[pad];
                self.set_source(drive.0, 0.0);
                self.set_source(pull.0, 0.0);
            }
        }
        self.rest()?;
        for index in 0..self.chips.len() {
            let slot = &mut self.chips[index];
            for supply in &mut slot.supplies {
                let volts = self.volts[supply.node] - self.volts[slot.ground];
                slot.chip.set_supply(0, supply.index, volts);
                supply.last_volts = Some(volts);
            }
            for pad in 0..slot.pads.len() {
                let slot = &self.chips[index];
                let pin = slot.pads[pad].pin;
                let pad = slot.chip.pad(pin);
                self.apply_chip_event(index, Event::Pad { pin, pad });
            }
        }
        self.rest()?;
        self.pass_bits();
        self.feel();
        Ok(())
    }

    /// Tells the chips how much hangs on their pads: the copper and whoever touches it.
    fn feel(&mut self) {
        /// Pad, bond wire and the way through a module. Own choice; the finger brings about 40 pF.
        const PIN: f64 = 8e-12;
        for chip in 0..self.chips.len() {
            for pad in 0..self.chips[chip].pads.len() {
                let ChipPad { pin, node, .. } = self.chips[chip].pads[pad];
                let farads = self.one_signal(node).into_iter().map(|node| {
                    let finger = self.fingers.get(&node).copied().unwrap_or(0.0);
                    self.design.nodes[node].farads + finger
                });
                let farads = PIN + farads.sum::<f64>();
                self.chips[chip].chip.set_capacitance(pin, farads);
            }
        }
        for index in 0..self.devices.len() {
            let electrodes = self.devices[index].device.electrodes();
            if electrodes.is_empty() {
                continue;
            }
            let farads: Vec<f64> = electrodes
                .into_iter()
                .map(|node| {
                    let fingers = self.one_signal(node).into_iter();
                    fingers
                        .map(|node| self.fingers.get(&node).copied().unwrap_or(0.0))
                        .sum()
                })
                .collect();
            if self.devices[index].device.felt(&farads) {
                self.timers.entry(self.t).or_default().push((index, FELT));
            }
        }
    }

    /// Nodes that are one signal with this one: joined by closed contacts and series resistors.
    /// Supplies end the search.
    fn one_signal(&self, node: NodeId) -> Vec<NodeId> {
        let mut reached = vec![node];
        let mut index = 0;
        while let Some(&from) = reached.get(index) {
            index += 1;
            for element in &self.elements {
                let ElementDef::Resistor { a, b, ohms } = *element else {
                    continue;
                };
                let to = if a == from { b } else { a };
                let supply = self.is_ground(to) || self.supplies.iter().any(|supply| supply.vdd == to);
                if (a == from || b == from) && ohms < 10e3 && !supply && !reached.contains(&to) {
                    reached.push(to);
                }
            }
        }
        reached
    }

    fn rest(&mut self) -> Result<(), String> {
        for island in &mut self.islands {
            island.circuit.settle().map_err(|error| error.to_string())?;
        }
        self.refresh();
        Ok(())
    }

    /// Do two parts on the same wires have the same address?
    fn i2c_conflicts(&mut self) {
        let mut parents: Vec<_> = (0..self.volts.len()).collect();
        for &(a, b) in self.joined.values().flatten() {
            join(&mut parents, a, b);
        }
        for (index, &(part, a)) in self.i2c_devices.iter().enumerate() {
            for &(other, b) in &self.i2c_devices[index + 1..] {
                if a.address != b.address || a.shared && b.shared {
                    continue;
                }
                let mut one = |a, b| root(&mut parents, a) == root(&mut parents, b);
                if one(a.scl, b.scl) && one(a.sda, b.sda) && self.conflicts.insert((part, other)) {
                    let message = format!(
                        "{} and {} both answer I2C address 0x{:02x}",
                        self.design.parts[part].id, self.design.parts[other].id, a.address
                    );
                    self.findings
                        .push(Finding::new(self.t, Severity::Warning, "i2c-address-conflict", message));
                }
            }
        }
    }

    fn i2c_pull_ups(&mut self) {
        let mut checked = HashSet::new();
        for &(part, address) in &self.i2c_devices {
            let zero = self.volts[self.home(part)];
            if !checked.insert((address.scl, address.sda)) {
                continue;
            }
            let missing = [address.scl, address.sda]
                .into_iter()
                .filter(|&node| self.volts[node] - zero < 1.0 && !self.pulled_up(node))
                .map(|node| self.net_name(node))
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                self.findings.push(
                    Finding::new(
                        0,
                        Severity::Warning,
                        "i2c-no-pullup",
                        format!("I2C lines stay low without pull-ups: {}", missing.join(", ")),
                    )
                    .on(missing.join(", ")),
                );
            }
        }
    }

    /// Do resistors lead from here to a supply? It may still be on its way up.
    fn pulled_up(&self, node: NodeId) -> bool {
        let mut reached = vec![node];
        let mut index = 0;
        while let Some(&from) = reached.get(index) {
            index += 1;
            if self.supplies.iter().any(|supply| supply.vdd == from) {
                return true;
            }
            for element in &self.elements {
                // Above a megohm it is an input or a broken joint, not a pull-up.
                let ElementDef::Resistor { a, b, ohms } = *element else {
                    continue;
                };
                let to = if a == from { b } else { a };
                if (a == from || b == from) && ohms <= 1e6 && !self.is_ground(to) && !reached.contains(&to) {
                    reached.push(to);
                }
            }
        }
        false
    }

    pub fn work(&self) -> Work {
        let solves = self.islands.iter().map(|island| island.circuit.calculated()).sum();
        Work { solves, ..self.work }
    }

    pub fn island_count(&self) -> usize {
        self.islands.len()
    }

    pub fn volts(&self, node: NodeId) -> f64 {
        self.volts[node]
    }

    /// The ground of the board that a part is on.
    pub(crate) fn home(&self, part: usize) -> NodeId {
        self.design
            .ground_of(&self.design.parts[part].id)
            .unwrap_or(self.ground)
    }

    pub(crate) fn is_ground(&self, node: NodeId) -> bool {
        node == self.ground || self.design.grounds.iter().any(|&(_, ground)| ground == node)
    }

    pub fn net_volts(&self, net: &str) -> Option<f64> {
        self.design.find(net).map(|node| self.volts(node))
    }

    /// Every chip pin that is wired: part, net, volts on it, volts of the chip's supply.
    pub(crate) fn chip_pins(&self) -> Vec<(usize, NodeId, f64, f64)> {
        let mut pins = Vec::new();
        for chip in &self.chips {
            let ground = self.volts[chip.ground];
            let supply = chip
                .supplies
                .first()
                .map_or(0.0, |supply| self.volts[supply.node] - ground);
            pins.extend(
                chip.pads
                    .iter()
                    .map(|pad| (chip.part, pad.node, self.volts[pad.node] - ground, supply)),
            );
        }
        pins
    }

    pub fn net_name(&self, node: NodeId) -> String {
        self.design.net_name(node)
    }

    pub fn element_amps(&self, element: ElId) -> f64 {
        self.amps[element]
    }

    fn refresh(&mut self) {
        for island in &mut self.islands {
            let version = Some(island.circuit.version());
            if island.copied == version {
                continue;
            }
            island.copied = version;
            for &(node, local) in &island.nodes {
                let volts = island.circuit.voltage(local);
                if self.volts[node] != volts {
                    self.volts[node] = volts;
                    self.moved.push(node);
                }
            }
            for &(element, local) in &island.elements {
                self.amps[element] = island.circuit.current(local, 0);
            }
        }
    }

    /// Lets the circuit run to a time, which is that of the board from then on.
    fn solve(&mut self, t: Ps) -> Result<(), String> {
        self.run_islands(t)?;
        self.t = t;
        self.refresh();
        self.keep_record();
        Ok(())
    }

    /// Puts probes on these nets, and on no others. They listen and change nothing.
    pub fn probe(&mut self, nets: &[String]) -> Result<(), String> {
        let mut nodes = Vec::new();
        for net in nets {
            let node = (0..self.design.nodes.len())
                .find(|&node| self.net_name(node) == *net)
                .or_else(|| self.design.find(net))
                .ok_or_else(|| format!("no net called {net}"))?;
            nodes.push((net.clone(), node));
        }
        self.record.keep_only(&nodes);
        for island in &mut self.islands {
            let (mut places, mut locals) = (Vec::new(), Vec::new());
            for (place, (_, node)) in nodes.iter().enumerate() {
                if let Some(&(_, local)) = island.nodes.iter().find(|(at, _)| at == node) {
                    places.push(place);
                    locals.push(local);
                }
            }
            island.probes = places;
            island.circuit.watch(locals);
        }
        for (place, (_, node)) in nodes.iter().enumerate() {
            self.record.add(place, self.t, self.volts[*node], true);
        }
        self.keep_record();
        self.pass_bits();
        Ok(())
    }

    fn keep_record(&mut self) {
        if self.record.tracks.is_empty() {
            return;
        }
        for island in &mut self.islands {
            for seen in island.circuit.seen() {
                self.record
                    .add(island.probes[seen.place], seen.time, seen.volts, seen.jump);
            }
        }
    }

    /// The supply of the chip on this net, or of the first chip: what high means there.
    pub(crate) fn logic_volts(&self, node: NodeId) -> f64 {
        let on = |slot: &&ChipSlot| slot.pads.iter().any(|pad| pad.node == node);
        let chip = self.chips.iter().find(on).or(self.chips.first());
        let volts = chip
            .and_then(|slot| slot.supplies.first())
            .zip(chip)
            .map_or(0.0, |(supply, slot)| self.volts[supply.node] - self.volts[slot.ground]);
        if volts > 1.0 { volts } else { 3.3 }
    }

    fn run_islands(&mut self, until: Ps) -> Result<(), String> {
        for index in 0..self.islands.len() {
            if let Err(error) = self.islands[index].circuit.run_to(until) {
                return Err(self.failure(index, error));
            }
        }
        Ok(())
    }

    /// An island numbers its nodes on its own, so the message names the net.
    fn failure(&self, island: usize, error: solver::Error) -> String {
        let (solver::Error::NoConvergence { node, .. }
        | solver::Error::NoSolution { node, .. }
        | solver::Error::StepTooSmall { node, .. }) = error;
        match self.islands[island].nodes.iter().find(|(_, local)| *local == node) {
            Some(&(node, _)) => format!("net {}: {error}", self.net_name(node)),
            None => error.to_string(),
        }
    }

    fn set_resistance(&mut self, element: ElId, ohms: f64) {
        if let ElementDef::Resistor { ohms: known, .. } = &mut self.elements[element] {
            *known = ohms;
        }
        if let Some((island, local)) = self.element_at[element] {
            let drift = self.drifts.get(&element).copied().unwrap_or(1.0);
            self.islands[island].circuit.set_resistance(local, ohms * drift);
        }
    }

    fn set_source(&mut self, element: ElId, value: f64) {
        // A regulator's source stands on its input, all others on ground.
        let zero = self.element_parts.get(element).copied().flatten();
        let zero = zero.map_or(self.ground, |part| self.home(part));
        let mut below = 0.0;
        if let ElementDef::Voltage { volts, minus, .. } = &mut self.elements[element] {
            *volts = value;
            below = self.volts[*minus] - self.volts[zero];
        } else if let ElementDef::Regulated { volts, .. } = &mut self.elements[element] {
            *volts = value;
        }
        let value = match self.forced.get(&element) {
            Some(Weak::AtMost(volts)) => value.min(volts - below),
            // Switched off, it stays so.
            Some(Weak::Exactly(volts)) if value != 0.0 => *volts,
            _ => value,
        };
        if let Some((island, local)) = self.element_at[element] {
            self.islands[island].circuit.set_source(local, Wave::Constant(value));
        }
    }

    pub(crate) fn fault_step(&mut self, step: Step) {
        self.take_step(step);
        self.pass_bits();
    }

    fn take_step(&mut self, step: Step) {
        match step {
            Step::Joint(element, ohms) => self.set_resistance(element, ohms),
            Step::Drift(element, factor) => {
                self.drifts.insert(element, factor);
                match self.elements[element] {
                    ElementDef::Resistor { ohms, .. } => self.set_resistance(element, ohms),
                    ElementDef::Capacitor { farads: value, .. } | ElementDef::Coil { henries: value, .. } => {
                        if let Some((island, local)) = self.element_at[element] {
                            self.islands[island].circuit.set_storage(local, value * factor);
                        }
                    }
                    _ => {}
                }
            }
            Step::Clock(part, factor) => {
                if let Some(chip) = self.placed[part].at {
                    let slot = &mut self.chips[chip];
                    slot.time = slot.time.max(self.t);
                    slot.chip.set_clock(self.t, factor);
                    self.queue_chip_output(chip);
                }
            }
            Step::Supply(element, forced) => {
                match forced {
                    Some(forced) => self.forced.insert(element, forced),
                    None => self.forced.remove(&element),
                };
                if let ElementDef::Voltage { volts, .. } | ElementDef::Regulated { volts, .. } = self.elements[element]
                {
                    self.set_source(element, volts);
                }
            }
            Step::Silent(part, silent) => match (&self.placed[part].status, self.placed[part].at) {
                (Status::Simulated, Some(device)) => self.devices[device].silent = silent,
                (Status::Chip, Some(chip)) => {
                    let slot = &mut self.chips[chip];
                    slot.time = slot.time.max(self.t);
                    slot.chip.reset(self.t, silent);
                    self.queue_chip_output(chip);
                }
                _ => {}
            },
            Step::Errors(part, rate) => {
                if let (Status::Simulated, Some(device)) = (&self.placed[part].status, self.placed[part].at) {
                    self.devices[device].noise.rate = rate;
                }
            }
        }
    }

    /// What a device with bit errors sees: at an edge of one line, the others may be wrong.
    fn misread(&mut self, device: usize, node: NodeId) -> Option<Vec<f64>> {
        let slot = &mut self.devices[device];
        if slot.noise.rate <= 0.0 {
            return None;
        }
        let mut volts = self.volts.clone();
        for input in self.logic.iter().filter(|input| input.part == slot.part) {
            if input.node != node && slot.noise.hits() {
                let middle = (volts[input.vdd] + volts[input.gnd]) / 2.0;
                volts[input.node] = if volts[input.node] > middle {
                    volts[input.gnd]
                } else {
                    volts[input.vdd]
                };
            }
        }
        Some(volts)
    }

    fn apply_device_actions(&mut self, device: usize, mut actions: Vec<Action>) {
        let silent = self.devices.get(device).is_some_and(|slot| slot.silent);
        for action in actions.drain(..) {
            // Its clock goes on, so that it wakes up again when the fault ends.
            if silent && !matches!(action, Action::Timer { .. }) {
                continue;
            }
            match action {
                Action::Resistance(element, ohms) => self.set_resistance(element, ohms),
                Action::Voltage(element, volts) | Action::Current(element, volts) => self.set_source(element, volts),
                Action::Timer { id, at } => self.timers.entry(at).or_default().push((device, id)),
                Action::Say(text) => self.console.push(Console {
                    part: self.design.parts[self.devices[device].part].id.clone(),
                    t: self.t,
                    text,
                }),
                Action::Touch(node, farads) => {
                    self.fingers.insert(node, farads);
                    self.feel();
                }
                Action::Joined(wires) => {
                    self.joined.insert(device, wires);
                    self.i2c_conflicts();
                }
                Action::Finding(finding) => {
                    let part = self.devices[device].part;
                    self.findings.push(finding.of(&self.design.parts[part].id));
                }
                Action::Tell { part, name, value } if part.starts_with('~') => {
                    self.broadcast(device, &part, name, &value);
                }
                Action::Tell { part, name, value } => {
                    if let Err(error) = self.tell(&part, name, &value) {
                        let note = format!(
                            "{} cannot reach {error}",
                            self.design.parts[self.devices[device].part].id
                        );
                        if !self.notes.contains(&note) {
                            self.notes.push(note);
                        }
                    }
                }
            }
        }
        self.spare = actions;
    }

    /// Hands a message to every other part that listens on a medium, such as radios on the air.
    fn broadcast(&mut self, from: usize, medium: &str, name: &str, value: &Value) {
        for device in 0..self.devices.len() {
            let slot = &self.devices[device];
            if device == from || slot.silent || slot.device.medium() != Some(medium) {
                continue;
            }
            let mut actions = Vec::new();
            let mut context = Context {
                t: self.t,
                volts: &self.volts,
                amps: &self.amps,
                actions: &mut actions,
            };
            // A listener takes what it can use: nothing to report back to the sender.
            if self.devices[device].device.command(&mut context, name, value).is_ok() {
                self.apply_device_actions(device, actions);
            }
        }
    }

    /// Hands a command to a part; the circuit is solved later.
    fn tell(&mut self, part: &str, name: &str, value: &Value) -> Result<(), String> {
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
            .command(&mut context, name, value)
            .map_err(|error| format!("{part}: {error}"))?;
        self.apply_device_actions(device, actions);
        Ok(())
    }

    fn sync_inputs(&mut self) -> bool {
        let t = self.t;
        let mut changed = false;
        for slot in &mut self.chips {
            let mut met = false;
            for pad in &mut slot.pads {
                let volts = self.volts[pad.node] - self.volts[slot.ground];
                if moved(pad.last_volts, volts) {
                    slot.chip.set_pad(t, pad.pin, volts);
                    pad.last_volts = Some(volts);
                    changed = true;
                    met = true;
                }
            }
            for supply in &mut slot.supplies {
                let volts = self.volts[supply.node] - self.volts[slot.ground];
                if supply.last_volts.is_none_or(|last| (last - volts).abs() > SUPPLY_STILL) {
                    slot.chip.set_supply(t, supply.index, volts);
                    supply.last_volts = Some(volts);
                    changed = true;
                    met = true;
                }
            }
            if let (Some(reset), Some(supply)) = (&mut slot.reset, slot.supplies.first()) {
                let volts = self.volts[reset.node] - self.volts[slot.ground];
                let full = self.volts[supply.node] - self.volts[slot.ground];
                // Below zero the two thresholds would change places, and the chip never come to rest.
                let asserted = full <= 0.0 || volts < if reset.asserted { RESET_HIGH } else { RESET_LOW } * full;
                if asserted != reset.asserted {
                    reset.asserted = asserted;
                    slot.chip.reset(t, asserted);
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
        self.acted.clear();
        if self.moved.is_empty() {
            return false;
        }
        let mut changed = std::mem::take(&mut self.moved);
        changed.sort_unstable();
        changed.dedup();
        changed.retain(|&node| moved(Some(self.device_volts[node]), self.volts[node]));
        for &node in &changed {
            self.device_volts[node] = self.volts[node];
        }
        let mut acted = false;
        for &node in &changed {
            for listener in 0..self.listeners[node].len() {
                let device = self.listeners[node][listener];
                if self.devices[device].silent {
                    continue;
                }
                let misread = self.misread(device, node);
                let mut actions = std::mem::take(&mut self.spare);
                let mut context = Context {
                    t: self.t,
                    volts: misread.as_deref().unwrap_or(&self.volts),
                    amps: &self.amps,
                    actions: &mut actions,
                };
                self.devices[device].device.input(&mut context, node, self.volts[node]);
                if !actions.is_empty() {
                    acted = true;
                    self.acted.push(device);
                }
                self.apply_device_actions(device, actions);
            }
        }
        // Nothing was added meanwhile; this only keeps the memory.
        changed.clear();
        self.moved = changed;
        acted
    }

    /// Asks the chips what they draw. True if that is another current than before on a supply that
    /// gives way to it.
    fn update_loads(&mut self) -> bool {
        let mut moves = false;
        for chip in 0..self.chips.len() {
            for supply in 0..self.chips[chip].supplies.len() {
                let slot = &mut self.chips[chip];
                let ChipSupply {
                    index, current, firm, ..
                } = slot.supplies[supply];
                let amps = slot.chip.current(index);
                let amps = if amps.is_finite() { amps.max(0.0) } else { 0.0 };
                moves |= !firm && std::mem::replace(&mut slot.supplies[supply].amps, amps) != amps;
                self.set_source(current, amps);
            }
        }
        moves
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
            self.findings.push(finding.of(&self.design.parts[part].id));
        }
        slot.typed.extend(slot.chip.serial_read());
        let text = whole_characters(&mut slot.typed);
        if !text.is_empty() {
            self.console.push(Console {
                part: self.design.parts[part].id.clone(),
                t: slot.time,
                text,
            });
        }
        let mut events = slot.chip.drain_events();
        events.sort_by_key(|Stamped { t, .. }| *t);
        let rows = slot.chip.drain_bits();
        let bytes = slot.chip.drain_i2c();
        for Stamped { t, event } in events {
            // A pad without a wire only marks a moment, which another event may do as well.
            let Event::Pad { pin, .. } = event;
            let wired = slot.wired >> pin & 1 != 0;
            if !wired && self.chip_events.iter().any(|event| event.0 == t) {
                continue;
            }
            // Nearly always the end of the queue.
            let later = self.chip_events.iter().rev().take_while(|event| event.0 > t).count();
            self.chip_events
                .insert(self.chip_events.len() - later, (t, index, Sent::Pad(event)));
        }
        for row in rows {
            let later = self
                .chip_events
                .iter()
                .rev()
                .take_while(|event| event.0 > row.t)
                .count();
            self.chip_events
                .insert(self.chip_events.len() - later, (row.t, index, Sent::Bits(row)));
        }
        for row in bytes {
            let later = self
                .chip_events
                .iter()
                .rev()
                .take_while(|event| event.0 > row.t)
                .count();
            self.chip_events
                .insert(self.chip_events.len() - later, (row.t, index, Sent::Bytes(row)));
        }
    }

    fn apply_chip_event(&mut self, index: usize, event: Event) {
        let Event::Pad {
            pin,
            pad: Pad { drive, pull },
        } = event;
        // A chip has each pad at most once.
        let Some(pad) = self.chips[index].pads.iter().find(|pad| pad.pin == pin) else {
            return;
        };
        for (pair, source) in [(pad.drive, drive), (pad.pull, pull)] {
            self.set_source(pair.0, source.map_or(0.0, |source| source.volts));
            self.set_resistance(pair.1, source.map_or(f64::INFINITY, |source| source.ohms));
        }
    }

    fn process_chip_events(&mut self) {
        while self.chip_events.front().is_some_and(|event| event.0 <= self.t) {
            let (_, chip, event) = self.chip_events.pop_front().unwrap();
            self.work.events += 1;
            match event {
                Sent::Pad(event) => self.apply_chip_event(chip, event),
                Sent::Bits(row) => self.hand_over(chip, row),
                Sent::Bytes(row) => {
                    let answer = self.write_i2c(chip, &row);
                    self.chips[chip].chip.answer_i2c(row.wires, answer);
                }
            }
        }
    }

    /// Gives a row of bits to the parts on its wires.
    fn hand_over(&mut self, chip: usize, row: BitRow) {
        let pads = &self.chips[chip].pads;
        let Some(clock) = pads.iter().find(|pad| pad.pin == row.wires.clock).map(|pad| pad.node) else {
            return;
        };
        for listener in 0..self.listeners[clock].len() {
            let device = self.listeners[clock][listener];
            if self.devices[device].silent {
                continue;
            }
            let mut actions = std::mem::take(&mut self.spare);
            let mut context = Context {
                t: self.t,
                volts: &self.volts,
                amps: &self.amps,
                actions: &mut actions,
            };
            self.devices[device].device.bits(&mut context, row.bits, row.count);
            self.apply_device_actions(device, actions);
        }
    }

    /// Every edge through the circuit, or rows of bits where nobody can tell the difference.
    pub fn set_exact(&mut self, exact: bool) {
        self.exact = exact;
        self.pass_bits();
    }

    /// Tells the chips on which pads they may hand over rows of bits: only parts that take them
    /// are on the two nets, no other element, no probe, and no fault that needs the edges.
    fn pass_bits(&mut self) {
        for index in 0..self.chips.len() {
            let mut wires = Vec::new();
            for device in self.devices.iter().filter(|_| !self.exact) {
                let Some(own) = device.device.bit_wires() else {
                    continue;
                };
                let pads = &self.chips[index].pads;
                let pad = |node| pads.iter().find(|pad| pad.node == node).map(|pad| pad.pin);
                let (Some(clock), Some(data)) = (pad(own.0), pad(own.1)) else {
                    continue;
                };
                let pair = BitWires {
                    clock,
                    data,
                    rising: own.2,
                };
                if !wires.contains(&pair) && self.plain(index, own.0, own) && self.plain(index, own.1, own) {
                    wires.push(pair);
                }
            }
            self.chips[index].chip.pass_bits(&wires);
        }
        self.pass_i2c();
    }

    /// The same for whole bytes on the I2C buses.
    fn pass_i2c(&mut self) {
        for index in 0..self.chips.len() {
            let mut buses = Vec::new();
            for (_, own) in self.i2c_devices.iter().filter(|_| !self.exact) {
                let pads = &self.chips[index].pads;
                let pad = |node| pads.iter().find(|pad| pad.node == node).map(|pad| pad.pin);
                let (Some(scl), Some(sda)) = (pad(own.scl), pad(own.sda)) else {
                    continue;
                };
                let wires = I2cWires { scl, sda };
                if !buses.contains(&wires) && self.pulls(index, own.scl, own.sda).is_some() {
                    buses.push(wires);
                }
            }
            self.chips[index].chip.pass_i2c(&buses);
        }
    }

    /// The switches with which targets pull SDA down, if on both lines of this I2C bus there is
    /// nothing but one pad of the chip, targets, pull-ups, open buttons, capacitance and clamps,
    /// and nobody else looks at the edges.
    fn pulls(&self, chip: usize, scl: NodeId, sda: NodeId) -> Option<Vec<(ElId, f64)>> {
        let mut pulls = Vec::new();
        for node in [scl, sda] {
            let on = |slot: &ChipSlot| slot.pads.iter().filter(|pad| pad.node == node).count();
            let quiet = !self.record.tracks.iter().any(|track| track.node == node)
                && !self.joined.values().flatten().any(|&(a, b)| a == node || b == node);
            if !quiet || self.chips.iter().map(on).sum::<usize>() != 1 {
                return None;
            }
            let targets = self.listeners[node].iter().all(|&device| {
                let slot = &self.devices[device];
                let own = slot.device.i2c_address();
                let target = own.is_some_and(|own| own.scl == scl && own.sda == sda) && !slot.silent;
                (target || !slot.device.hears_edges()) && slot.noise.rate <= 0.0
            });
            if !targets {
                return None;
            }
            let pad = self.chips[chip].pads.iter().find(|pad| pad.node == node)?;
            for (at, element) in self.elements.iter().enumerate() {
                if at == pad.drive.1 || at == pad.pull.1 || !element.nodes().contains(&node) {
                    continue;
                }
                match *element {
                    ElementDef::Capacitor { .. } | ElementDef::Diode { .. } => {}
                    ElementDef::Resistor { a, b, ohms } => {
                        let part = self.element_parts.get(at).copied().flatten();
                        let of = |heard: bool| {
                            let mut own = (self.listeners[node].iter()).map(|&device| &self.devices[device]);
                            own.any(|slot| Some(slot.part) == part && slot.device.hears_edges() == heard)
                        };
                        let target = of(true);
                        if node == sda && a == sda && self.is_ground(b) && target {
                            pulls.push((at, ohms));
                        } else if ohms < PULL_UP || ohms.is_infinite() && !of(false) {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(pulls)
    }

    /// Writes bytes to the targets on a bus as the wires would, clock by clock, but without the
    /// circuit: each target gets the levels through its own inputs and answers with its own
    /// switch. `None` if the bus is not as simple any more.
    fn write_i2c(&mut self, chip: usize, row: &I2cRow) -> Option<I2cAnswer> {
        let slot = &self.chips[chip];
        let node = |pin| slot.pads.iter().find(|pad| pad.pin == pin).map(|pad| pad.node);
        let (scl, sda) = (node(row.wires.scl)?, node(row.wires.sda)?);
        let mut bus = I2cBus {
            pulls: self.pulls(chip, scl, sda)?,
            volts: self.volts.clone(),
            low: self.volts[slot.ground],
            high: self.volts[slot.supplies.first()?.node],
            t: row.t,
            answers: Vec::new(),
        };
        let released = !bus.pulled();
        bus.volts[sda] = bus.level(released);
        self.tell_i2c(&mut bus, scl, false);
        let mut answer = I2cAnswer {
            taken: 0,
            acknowledged: false,
        };
        for &byte in &row.bytes {
            for bit in 0..9 {
                // The master lets go for the ninth.
                let sent = bit == 8 || byte >> (7 - bit) & 1 != 0;
                let high = sent && !bus.pulled();
                self.tell_i2c(&mut bus, sda, high);
                bus.t += row.clock / 2;
                self.tell_i2c(&mut bus, scl, true);
                bus.t += row.clock - row.clock / 2;
                self.tell_i2c(&mut bus, scl, false);
                answer.acknowledged = !high;
            }
            answer.taken += 1;
            if row.check && !answer.acknowledged {
                break;
            }
        }
        let released = !bus.pulled();
        self.tell_i2c(&mut bus, sda, released);
        for (device, answers) in std::mem::take(&mut bus.answers) {
            self.apply_device_actions(device, answers);
        }
        for (element, ohms) in bus.pulls {
            self.set_resistance(element, ohms);
        }
        Some(answer)
    }

    /// Gives one of the two lines a level and tells the targets, if it is another one.
    fn tell_i2c(&mut self, bus: &mut I2cBus, node: NodeId, high: bool) {
        let volts = bus.level(high);
        if bus.volts[node] == volts {
            return;
        }
        bus.volts[node] = volts;
        for listener in 0..self.listeners[node].len() {
            let device = self.listeners[node][listener];
            let mut actions = std::mem::take(&mut self.spare);
            let mut context = Context {
                t: bus.t,
                volts: &bus.volts,
                amps: &self.amps,
                actions: &mut actions,
            };
            self.devices[device].device.input(&mut context, node, volts);
            let mut others = Vec::new();
            for action in actions.drain(..) {
                match action {
                    Action::Resistance(element, ohms) if bus.pulls.iter().any(|pull| pull.0 == element) => {
                        (bus.pulls.iter_mut().filter(|pull| pull.0 == element)).for_each(|pull| pull.1 = ohms);
                    }
                    other => others.push(other),
                }
            }
            if !others.is_empty() {
                bus.answers.push((device, others));
            }
            self.spare = actions;
        }
    }

    /// Whether a net joins one pad of this chip to parts that take bits from this pair, and
    /// nothing else.
    fn plain(&self, chip: usize, node: NodeId, own: (NodeId, NodeId, bool)) -> bool {
        let slot = &self.chips[chip];
        let mut pads = slot.pads.iter().filter(|pad| pad.node == node);
        let (Some(pad), None) = (pads.next(), pads.next()) else {
            return false;
        };
        let alone = (self.elements.iter().enumerate())
            .all(|(at, element)| at == pad.drive.1 || at == pad.pull.1 || !element.nodes().contains(&node));
        let taken = self.listeners[node].iter().all(|&device| {
            let slot = &self.devices[device];
            slot.device.bit_wires() == Some(own) && slot.noise.rate <= 0.0
        });
        // A high level that a part may not see as high is for the check of levels to find.
        let supply = slot.supplies.first().map_or(0.0, |supply| self.volts[supply.node]);
        let strong = self.logic.iter().filter(|input| input.node == node).all(|input| {
            let high = match input.levels {
                Levels::Supply(_, high) => high * (self.volts[input.vdd] - self.volts[input.gnd]),
                Levels::Volts(_, high) => high,
            };
            supply - self.volts[slot.ground] > high + 0.1
        });
        alone && taken && strong && !self.record.tracks.iter().any(|track| track.node == node)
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
        self.faults_due();
        self.work.moments += 1;
        let mut restless = BTreeSet::new();
        for round in 0..ROUNDS {
            self.work.rounds += 1;
            self.process_chip_events();
            self.process_timers()?;
            // A chip answers with the mean since it was asked last. A supply that moves with it is
            // news for the chips, so there would be another round at this same moment, which asks
            // again and gets the current of a chip at rest. That answer is the one that stays:
            // asking twice at once leads there without a dip of the supply that lasts no time.
            if self.update_loads() && round == 0 {
                self.update_loads();
            }
            self.solve(self.t)?;
            let inputs_changed = self.sync_inputs();
            let devices_changed = self.sync_device_inputs();
            if round + NAMED >= ROUNDS {
                restless.extend(self.acted.iter().copied());
            }
            for index in 0..self.chips.len() {
                let slot = &mut self.chips[index];
                if (inputs_changed || slot.scripted) && slot.chip.wake() <= self.t {
                    self.work.slices += 1;
                    slot.time = slot.chip.run(self.t).at;
                    self.queue_chip_output(index);
                }
            }
            for index in 0..self.chips.len() {
                self.queue_chip_output(index);
            }
            let more = self.chip_events.front().is_some_and(|event| event.0 <= self.t)
                || self.timers.first_key_value().is_some_and(|(at, _)| *at <= self.t);
            if !inputs_changed && !devices_changed && !more {
                return Ok(());
            }
        }
        let names: Vec<_> = restless
            .iter()
            .map(|&device| self.design.parts[self.devices[device].part].id.as_str())
            .collect();
        let who = if names.is_empty() {
            String::new()
        } else {
            format!(" (still changing: {})", names.join(", "))
        };
        Err(format!(
            "the circuit does not come to rest at {} s{who}",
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
            let next_timer = next_timer.min(self.plan.first().map_or(NEVER, |(at, ..)| *at));
            let next_output = self.chip_events.front().map_or(NEVER, |event| event.0);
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
            let resting = |slot: &ChipSlot| slot.reset.as_ref().is_some_and(|reset| reset.asserted);
            let next_look = match self.chips.iter().any(resting) {
                true => self.t + RESET_LOOK,
                false => NEVER,
            };
            let mut next = until
                .min(next_look)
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
            if candidate.is_none()
                && next < until
                && next_output > next
                && next_timer > next
                && next_sample > next
                && next_look > next
            {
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
                self.work.slices += 1;
                let run = self.chips[index].chip.run(target);
                if run.at < from {
                    return Err(format!("chip {index} moved backwards from {from} to {}", run.at));
                }
                self.chips[index].time = run.at;
                self.queue_chip_output(index);
                continue;
            }
            self.solve(next)?;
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
        self.tell(part, name, &value)?;
        self.take_effect()
    }

    /// Brings a change from outside into the circuit.
    pub(crate) fn take_effect(&mut self) -> Result<(), String> {
        self.update_loads();
        self.solve(self.t)?;
        self.sync_inputs();
        self.sync_device_inputs();
        self.solve(self.t)?;
        self.sync_inputs();
        Ok(())
    }

    /// Samples of a speaker from number `from` on: rate, number of the first one, samples.
    pub fn sound(&self, part: &str, from: u64) -> Option<(u32, u64, Vec<f32>)> {
        let placed = &self.placed[self.design.part(part)?];
        let device = placed.at.filter(|_| placed.status == Status::Simulated)?;
        let sound = self.devices[device].device.sound()?;
        let skip = from.saturating_sub(sound.first);
        let samples = sound.samples.iter().skip(skip as usize).copied().collect();
        Some((sound.rate, sound.first + skip, samples))
    }

    pub fn picture(&self, part: &str) -> Option<Picture> {
        let placed = &self.placed[self.design.part(part)?];
        let device = placed.at.filter(|_| placed.status == Status::Simulated)?;
        self.devices[device].device.picture()
    }

    /// Types text into the USB serial port of a chip.
    pub fn send(&mut self, part: &str, text: &str) -> Result<(), String> {
        let t = self.t;
        let slot = self.chip(part)?;
        if !slot.chip.serial_write(t, text.as_bytes()) {
            return Err(format!("{part} has no USB serial port"));
        }
        slot.time = slot.time.max(t);
        Ok(())
    }

    pub fn load(&mut self, part: &str, image: &Image) -> Result<(), String> {
        self.chip(part)?.chip.load(image)
    }

    /// Replaces the program of a chip while the board runs, as flashing does. The flash is
    /// written, and then the reset input is pulsed: the pads let go, and RAM and peripherals are
    /// as after power-on. What is around the chip stays as it is, and time goes on. An image
    /// that the chip does not take changes nothing.
    pub fn update(&mut self, part: &str, image: &Image) -> Result<(), String> {
        let t = self.t;
        self.chip(part)?;
        let index = self
            .chips
            .iter()
            .position(|slot| self.design.parts[slot.part].id == part)
            .ok_or_else(|| format!("{part} is not a chip"))?;
        // What the old program said until now is its own.
        self.queue_chip_output(index);
        let slot = &mut self.chips[index];
        slot.chip.flash(image)?;
        slot.typed.clear();
        slot.chip.reset(t, true);
        // A button or a circuit that holds the chip in reset goes on doing so.
        if !slot.reset.as_ref().is_some_and(|reset| reset.asserted) {
            slot.chip.reset(t, false);
        }
        slot.time = slot.time.max(t);
        self.queue_chip_output(index);
        // Edges that the old program had still to make never happen; the pads are what the
        // chip has now.
        self.chip_events.retain(|event| event.1 != index);
        let pins: Vec<u8> = self.chips[index].pads.iter().map(|pad| pad.pin).collect();
        for pin in pins {
            let pad = self.chips[index].chip.pad(pin);
            self.apply_chip_event(index, Event::Pad { pin, pad });
        }
        self.take_effect()
    }

    /// The chips that run a program, each with the name of its kind in the part rules.
    pub fn controllers(&self) -> Vec<(String, String)> {
        let parts = self.design.parts.iter().zip(&self.placed);
        parts
            .filter(|(_, placed)| placed.status == Status::Chip)
            .filter_map(|(part, placed)| {
                let chip = placed.spec.as_ref()?.text("chip", "");
                (!matches!(chip, "script" | "")).then(|| (part.id.clone(), chip.to_string()))
            })
            .collect()
    }

    fn chip(&mut self, part: &str) -> Result<&mut ChipSlot, String> {
        let part_index = self.design.part(part).ok_or_else(|| format!("no part called {part}"))?;
        let placed = &self.placed[part_index];
        if placed.status != Status::Chip {
            return Err(format!("{part} is not a chip"));
        }
        let chip = placed.at.ok_or_else(|| format!("{part} is not a chip"))?;
        Ok(&mut self.chips[chip])
    }

    pub fn states(&self) -> Value {
        let seen = Seen {
            amps: &self.amps,
            volts: &self.volts,
        };
        let mut parts = Map::new();
        for device in &self.devices {
            let mut state = device.device.state(&seen);
            if !state.is_null() {
                let controls = device.device.controls();
                if !controls.is_empty() {
                    state["controls"] = controls
                        .iter()
                        .map(|control| {
                            json!({
                                "do": control.name, "label": control.label, "min": control.min,
                                "max": control.max, "step": control.step, "unit": control.unit,
                                "value": control.value, "powers": control.powers,
                            })
                        })
                        .collect();
                }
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
