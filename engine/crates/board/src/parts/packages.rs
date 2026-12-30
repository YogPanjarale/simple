//! Packages with several units, one table per chip, and the 8 channel analog switch.
//! 74HC138 (3 to 8 decoder), 74HC14 (six Schmitt inverters), 74HC74 (two D flip-flops with set
//! and clear), CD4017 (decade counter with ten decoded outputs), 74HC393 (two 4 bit ripple
//! counters, counting on the falling clock edge) and 74HC4051 / CD4051 (8 channel analog switch,
//! TI CD74HC4051 data sheet SCHS122). Pin numbers are in rules.txt. The names in the tables are
//! those of the data sheets; `|` lists alternatives, `~` marks a bar over the name.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part, pin_words};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::Ps;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "multi" => {
            let name = spec.text("chip", "");
            let Some(chip) = CHIPS.iter().copied().find(|chip| chip.name == name) else {
                return Some(Err(format!("no package called {name:?}")));
            };
            boxed(Package::new(spec, chip))
        }
        "analog" => boxed(Switch::new(spec)),
        _ => None,
    }
}

/// From a change at an input to the outputs: the order of a fast logic family, as in logic.rs.
const DELAY: Ps = 10_000;
const LOOK: u32 = 0;
const FIRST: u32 = 1;

/// Levels of the 74HCT types at 5 V: VIL 0.8 V and VIH 2 V.
const TTL_LOW: f64 = 0.8;
const TTL_HIGH: f64 = 2.0;
/// Typical thresholds of the Schmitt inputs, down and up (Nexperia 74HC_HCT14, transfer
/// characteristics): 1.40 V and 2.38 V at a supply of 4.5 V, and about the same shares at others.
const SCHMITT: (f64, f64) = (1.40 / 4.5, 2.38 / 4.5);
/// The 74HCT14 in volts, at 4.5 V. Its limits are 0.5 V to 1.2 V and 1.2 V to 1.9 V; these are
/// the middle of both.
const SCHMITT_TTL: (f64, f64) = (0.85, 1.55);

/// Resistance of a CD4051B channel by its supply, typical (TI SCHS047, electrical
/// characteristics), straight lines between.
const CD4051_OHMS: [(f64, f64); 3] = [(5.0, 470.0), (10.0, 180.0), (15.0, 125.0)];

fn cd4051_ohms(supply: f64) -> f64 {
    let [first, middle, last] = CD4051_OHMS;
    let (from, to) = if supply < middle.0 {
        (first, middle)
    } else {
        (middle, last)
    };
    let share = ((supply - from.0) / (to.0 - from.0)).clamp(0.0, 1.0);
    from.1 + share * (to.1 - from.1)
}

/// Read as high: above the middle of the input levels.
fn reads_high(volts: f64, supply: f64, ttl: bool) -> bool {
    let threshold = if ttl { (TTL_LOW + TTL_HIGH) / 2.0 } else { supply / 2.0 };
    volts > threshold
}

/// The first of the alternatives of a name, for messages and logic levels.
fn label(name: &'static str) -> &'static str {
    name.split('|').next().unwrap_or(name)
}

/// A pin by one of its names; a name with `~` is the pin whose name has the bar.
fn find_pin(build: &Build, names: &str) -> Option<NodeId> {
    names.split('|').find_map(|name| {
        let (word, bar) = match name.strip_prefix('~') {
            Some(word) => (word, true),
            None => (name, false),
        };
        let pin = build.part().pins.iter().find(|pin| {
            pin.function.contains('~') == bar && pin_words(&pin.function).iter().any(|text| text.as_str() == word)
        });
        pin.map(|pin| pin.node)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Active low outputs, selected by three address inputs and enabled by three more.
    Decoder,
    /// Inverter with hysteresis.
    Schmitt,
    /// D flip-flop with active low set and clear, Q and its bar.
    Latch,
    /// Decade counter; the clock inhibit and the reset are active high.
    Decade,
    /// Four bit counter that counts on the falling clock edge; the reset is active high.
    Binary,
}

/// The names of one unit: the inputs in the order the logic reads them, and the outputs.
struct Unit {
    inputs: &'static [&'static str],
    outputs: &'static [&'static str],
}

struct Chip {
    name: &'static str,
    kind: Kind,
    units: &'static [Unit],
}

const DECODER: Chip = Chip {
    name: "74HC138",
    kind: Kind::Decoder,
    units: &[Unit {
        inputs: &["A0", "A1", "A2", "E1", "E2", "E3"],
        outputs: &["Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Y6", "Y7"],
    }],
};

const INVERTER: Chip = Chip {
    name: "74HC14",
    kind: Kind::Schmitt,
    units: &[
        Unit {
            inputs: &["1A"],
            outputs: &["1Y"],
        },
        Unit {
            inputs: &["2A"],
            outputs: &["2Y"],
        },
        Unit {
            inputs: &["3A"],
            outputs: &["3Y"],
        },
        Unit {
            inputs: &["4A"],
            outputs: &["4Y"],
        },
        Unit {
            inputs: &["5A"],
            outputs: &["5Y"],
        },
        Unit {
            inputs: &["6A"],
            outputs: &["6Y"],
        },
    ],
};

const LATCH: Chip = Chip {
    name: "74HC74",
    kind: Kind::Latch,
    units: &[
        Unit {
            inputs: &["1D", "1CLK", "1PRE", "1CLR"],
            outputs: &["1Q", "~1Q"],
        },
        Unit {
            inputs: &["2D", "2CLK", "2PRE", "2CLR"],
            outputs: &["2Q", "~2Q"],
        },
    ],
};

const DECADE: Chip = Chip {
    name: "CD4017",
    kind: Kind::Decade,
    units: &[Unit {
        inputs: &["CLK|CP", "INH|CI|CLK_INH", "RST|MR|RESET"],
        outputs: &["Q0", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7", "Q8", "Q9", "COUT|CARRY"],
    }],
};

const BINARY: Chip = Chip {
    name: "74HC393",
    kind: Kind::Binary,
    units: &[
        Unit {
            inputs: &["1CP", "1MR"],
            outputs: &["1Q0", "1Q1", "1Q2", "1Q3"],
        },
        Unit {
            inputs: &["2CP", "2MR"],
            outputs: &["2Q0", "2Q1", "2Q2", "2Q3"],
        },
    ],
};

const CHIPS: [&Chip; 5] = [&DECODER, &INVERTER, &LATCH, &DECADE, &BINARY];

/// Run-time state of one unit.
#[derive(Default)]
struct Slot {
    inputs: Vec<Option<NodeId>>,
    outputs: Vec<PushPull>,
    /// An input has no wire: the outputs of the unit stay off.
    open: bool,
    /// Last reading of each input, as the logic sees it.
    seen: Vec<bool>,
    /// Count of a counter, the state of a flip-flop, or the latch of a Schmitt input.
    held: u32,
    /// Clock level when it was last read.
    clock: bool,
    shown: Vec<Option<bool>>,
}

struct Package {
    spec: Spec,
    chip: &'static Chip,
    supply: NodeId,
    ground: NodeId,
    least: f64,
    most: f64,
    ttl: bool,
    slots: Vec<Slot>,
    open: Vec<&'static str>,
    name: String,
}

impl Package {
    fn new(spec: &Spec, chip: &'static Chip) -> Self {
        Self {
            spec: spec.clone(),
            chip,
            supply: 0,
            ground: 0,
            least: spec.num("min", 2.0),
            most: spec.num("max", 6.0),
            ttl: spec.num("ttl", 0.0) != 0.0,
            slots: Vec::new(),
            open: Vec::new(),
            name: String::new(),
        }
    }

    fn supply_volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    /// Reads the inputs of every unit, and moves the latches, counters and flip-flops.
    fn advance(&mut self, context: &Context) {
        let supply = self.supply_volts(context);
        let raw: Vec<Vec<f64>> = self
            .slots
            .iter()
            .map(|slot| {
                let ground = context.volts(self.ground);
                slot.inputs
                    .iter()
                    .map(|node| node.map_or(0.0, |node| context.volts(node) - ground))
                    .collect()
            })
            .collect();
        let (kind, ttl) = (self.chip.kind, self.ttl);
        for (slot, volts) in self.slots.iter_mut().zip(raw) {
            let bit = |index: usize| reads_high(volts[index], supply, ttl);
            slot.seen = (0..volts.len()).map(bit).collect();
            match kind {
                Kind::Decoder => {}
                Kind::Schmitt => {
                    let (down, up) = if ttl {
                        SCHMITT_TTL
                    } else {
                        (SCHMITT.0 * supply, SCHMITT.1 * supply)
                    };
                    if volts[0] > up {
                        slot.held = 1;
                    } else if volts[0] < down {
                        slot.held = 0;
                    }
                }
                Kind::Latch => {
                    // Clear wins over set, and both act without the clock.
                    let (clear, preset, clock) = (!bit(3), !bit(2), bit(1));
                    if clear {
                        slot.held = 0;
                    } else if preset {
                        slot.held = 1;
                    } else if clock && !slot.clock {
                        slot.held = u32::from(bit(0));
                    }
                    slot.clock = clock;
                }
                Kind::Decade => {
                    // The inhibit gates the clock: released while the clock is high it counts, too.
                    let (clock, reset) = (bit(0) && !bit(1), bit(2));
                    if reset {
                        slot.held = 0;
                    } else if clock && !slot.clock {
                        slot.held = (slot.held + 1) % 10;
                    }
                    slot.clock = clock;
                }
                Kind::Binary => {
                    let (clock, reset) = (bit(0), bit(1));
                    if reset {
                        slot.held = 0;
                    } else if !clock && slot.clock {
                        slot.held = (slot.held + 1) & 15;
                    }
                    slot.clock = clock;
                }
            }
        }
    }

    /// What the outputs of a unit should show, from its state and its inputs.
    fn outputs(kind: Kind, slot: &Slot) -> Vec<Option<bool>> {
        let bit = |index: usize| slot.seen[index];
        match kind {
            Kind::Decoder => {
                let selected = usize::from(bit(0)) | usize::from(bit(1)) << 1 | usize::from(bit(2)) << 2;
                let enabled = !bit(3) && !bit(4) && bit(5);
                (0..8).map(|line| Some(!(enabled && line == selected))).collect()
            }
            Kind::Schmitt => vec![Some(slot.held == 0)],
            Kind::Latch => {
                let (clear, preset) = (!bit(3), !bit(2));
                let held = slot.held == 1;
                // Both set and clear active: Q and its bar both high, as the data sheet table has it.
                let (q, bar) = match (preset, clear) {
                    (true, true) => (true, true),
                    (false, true) => (false, true),
                    (true, false) => (true, false),
                    (false, false) => (held, !held),
                };
                vec![Some(q), Some(bar)]
            }
            Kind::Decade => {
                let count = slot.held;
                let mut out: Vec<Option<bool>> = (0..10).map(|line| Some(count == line)).collect();
                // The carry is high during the first half of the count.
                out.push(Some(count < 5));
                out
            }
            Kind::Binary => (0..4).map(|bit_index| Some(slot.held >> bit_index & 1 == 1)).collect(),
        }
    }

    fn look(&mut self, context: &mut Context) {
        let powered = self.supply_volts(context) >= 0.9 * self.least;
        let kind = self.chip.kind;
        for slot in &mut self.slots {
            let levels = if powered && !slot.open {
                Self::outputs(kind, slot)
            } else {
                vec![None; slot.outputs.len()]
            };
            if levels == slot.shown {
                continue;
            }
            for (output, level) in slot.outputs.iter().zip(&levels) {
                output.drive(context, *level);
            }
            slot.shown = levels;
        }
    }
}

impl Device for Package {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        let (supply, ground, chip) = (self.supply, self.ground, self.chip);
        build.power(supply, ground, self.least, self.most, source.clone());
        let levels = if chip.kind == Kind::Schmitt {
            if self.ttl {
                Levels::Volts(SCHMITT_TTL.0, SCHMITT_TTL.1)
            } else {
                Levels::Supply(SCHMITT.0, SCHMITT.1)
            }
        } else if self.ttl {
            Levels::Volts(TTL_LOW, TTL_HIGH)
        } else {
            Levels::Supply(0.3, 0.7)
        };
        for unit in chip.units {
            let mut slot = Slot::default();
            for &name in unit.inputs {
                let node = build.try_pin(name);
                match node.filter(|&node| build.design.nodes[node].pins > 1) {
                    Some(node) => build.logic(label(name), node, supply, ground, levels, source.clone()),
                    None => {
                        slot.open = true;
                        self.open.push(label(name));
                    }
                }
                slot.inputs.push(node);
            }
            for &name in unit.outputs {
                let node = match find_pin(build, name) {
                    Some(node) => node,
                    None => {
                        build.notes.push(format!("has no pin named {name}"));
                        build.fresh()
                    }
                };
                slot.outputs.push(PushPull::new(build, node, supply));
            }
            self.slots.push(slot);
        }
        build.timer(FIRST, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.advance(context);
        context.timer(LOOK, DELAY);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST {
            for name in &self.open {
                let message = format!(
                    "{name} of {} is not connected: tie it to the supply or to ground; the outputs it controls stay off",
                    self.name
                );
                context.note(Severity::Warning, "input-open", message);
            }
        }
        // The first look comes before any input has been read.
        self.advance(context);
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let held: Vec<u32> = self.slots.iter().map(|slot| slot.held).collect();
        json!({ "kind": "package", "chip": self.chip.name, "held": held })
    }
}

/// An 8 channel analog switch, 74HC4051 or CD4051. The common pin joins the channel chosen by
/// S0 to S2 through a resistance while E is low; otherwise every channel is open.
#[derive(Default)]
struct Switch {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    least: f64,
    ttl: bool,
    /// S0, S1, S2 and E, in that order.
    inputs: Vec<Option<NodeId>>,
    common: NodeId,
    channels: Vec<ElId>,
    open: Vec<&'static str>,
    name: String,
    shown: Option<Option<usize>>,
}

const CONTROLS: [&str; 4] = ["S0|A", "S1|B", "S2|C", "E|INH"];

impl Switch {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            least: spec.num("min", 2.0),
            ttl: spec.num("ttl", 0.0) != 0.0,
            ..Self::default()
        }
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        let ground = context.volts(self.ground);
        let supply = context.volts(self.supply) - ground;
        reads_high(context.volts(node) - ground, supply, self.ttl)
    }

    fn look(&mut self, context: &mut Context) {
        let supply = context.volts(self.supply) - context.volts(self.ground);
        let powered = supply >= 0.9 * self.least;
        let enabled = match self.inputs.get(3).copied().flatten() {
            Some(node) => !self.high(context, node),
            None => false,
        };
        let on = powered && self.open.is_empty() && enabled;
        let channel = on.then(|| {
            (0..3).fold(0, |sum, bit| {
                let high = self.inputs[bit].is_some_and(|node| self.high(context, node));
                sum | usize::from(high) << bit
            })
        });
        if self.shown == Some(channel) {
            return;
        }
        self.shown = Some(channel);
        let ron = self.spec.opt("ron").unwrap_or_else(|| cd4051_ohms(supply));
        for (line, &element) in self.channels.iter().enumerate() {
            let ohms = if channel == Some(line) { ron } else { f64::INFINITY };
            context.resistance(element, ohms);
        }
    }
}

impl Device for Switch {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        let (supply, ground) = (self.supply, self.ground);
        let most = self.spec.num("max", 6.0);
        build.power(supply, ground, self.least, most, source.clone());
        let levels = if self.ttl {
            Levels::Volts(TTL_LOW, TTL_HIGH)
        } else {
            Levels::Supply(0.3, 0.7)
        };
        for name in CONTROLS {
            let node = build.try_pin(name);
            match node.filter(|&node| build.design.nodes[node].pins > 1) {
                Some(node) => build.logic(label(name), node, supply, ground, levels, source.clone()),
                None => self.open.push(label(name)),
            }
            self.inputs.push(node);
        }
        // VEE sets the negative end of the switch; without it the switches cannot conduct.
        let vee = build.try_pin("VEE").filter(|&node| build.design.nodes[node].pins > 1);
        if vee.is_none() {
            self.open.push("VEE");
        }
        self.common = build.pin("COM|Z|X");
        for line in 0..8 {
            // The channel pins of the data sheet are CH A0 to CH A7; the symbols number them Y0 to Y7.
            let node = build.pin(&format!("Y{line}|X{line}|CH{line}|A{line}|I{line}"));
            let element = build.add(ElementDef::Resistor {
                a: self.common,
                b: node,
                ohms: f64::INFINITY,
            });
            // Absolute maximum of the switch current: 25 mA (CD74HC4051 data sheet, 5.1).
            let limit = Limit {
                amps: 0.025,
                source: source.clone(),
                ..Limit::default()
            };
            build.limit(element, &format!("channel {line}"), limit);
            self.channels.push(element);
        }
        build.timer(FIRST, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        context.timer(LOOK, DELAY);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST {
            for name in &self.open {
                let message = format!(
                    "{name} of {} is not connected: tie it to the supply or to ground; the switches stay off",
                    self.name
                );
                context.note(Severity::Warning, "input-open", message);
            }
        }
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "switch", "channel": self.shown.flatten() })
    }
}
