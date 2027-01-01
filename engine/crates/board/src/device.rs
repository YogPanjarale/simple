//! The contract between a part model and the board's circuit and event loop.

use crate::design::{Design, NodeId, Part};
use serde_json::Value;
use silicon::chip::{Finding, Severity};
use silicon::time::Ps;
use solver::{Bipolar, Diode, Mosfet};

pub type ElId = usize;

/// The timer of a device whose electrodes feel something new.
pub const FELT: u32 = u32::MAX - 1;

#[derive(Clone, Debug, Default)]
pub struct Limit {
    pub amps: f64,
    pub volts: f64,
    pub reverse: bool,
    pub source: String,
}

#[derive(Clone, Debug)]
pub struct ElementLimit {
    pub element: ElId,
    pub part: usize,
    pub what: String,
    pub limit: Limit,
}

#[derive(Clone, Debug)]
pub struct SupplyLimit {
    pub part: usize,
    pub vdd: NodeId,
    pub gnd: NodeId,
    pub min: f64,
    pub max: f64,
    pub source: String,
}

#[derive(Clone, Copy, Debug)]
pub enum Levels {
    Supply(f64, f64),
    /// Highest voltage that reads low and lowest that reads high, whatever the supply.
    Volts(f64, f64),
}

#[derive(Clone, Debug)]
pub struct LogicInput {
    pub part: usize,
    pub node: NodeId,
    pub vdd: NodeId,
    pub gnd: NodeId,
    pub name: String,
    pub levels: Levels,
    pub source: String,
}

#[derive(Clone, Copy, Debug)]
pub enum ElementDef {
    Resistor {
        a: NodeId,
        b: NodeId,
        ohms: f64,
    },
    Capacitor {
        a: NodeId,
        b: NodeId,
        farads: f64,
    },
    Coil {
        a: NodeId,
        b: NodeId,
        henries: f64,
    },
    Voltage {
        plus: NodeId,
        minus: NodeId,
        volts: f64,
    },
    /// Holds `output` at `volts` against `reference` and takes the current from `supply`.
    Regulated {
        output: NodeId,
        reference: NodeId,
        supply: NodeId,
        volts: f64,
    },
    Current {
        from: NodeId,
        to: NodeId,
        amps: f64,
    },
    Diode {
        anode: NodeId,
        cathode: NodeId,
        model: Diode,
    },
    Bipolar {
        collector: NodeId,
        base: NodeId,
        emitter: NodeId,
        model: Bipolar,
    },
    Mosfet {
        drain: NodeId,
        gate: NodeId,
        source: NodeId,
        model: Mosfet,
    },
}

impl ElementDef {
    pub fn nodes(self) -> Vec<NodeId> {
        match self {
            Self::Resistor { a, b, .. }
            | Self::Capacitor { a, b, .. }
            | Self::Coil { a, b, .. }
            | Self::Voltage { plus: a, minus: b, .. }
            | Self::Current { from: a, to: b, .. }
            | Self::Diode {
                anode: a, cathode: b, ..
            } => vec![a, b],
            Self::Regulated {
                output,
                reference,
                supply,
                ..
            } => vec![output, reference, supply],
            Self::Bipolar {
                collector,
                base,
                emitter,
                ..
            } => vec![collector, base, emitter],
            Self::Mosfet {
                drain, gate, source, ..
            } => vec![drain, gate, source],
        }
    }
}

pub struct Build<'a> {
    pub design: &'a mut Design,
    pub part: usize,
    pub elements: &'a mut Vec<ElementDef>,
    pub limits: &'a mut Vec<ElementLimit>,
    pub supplies: &'a mut Vec<SupplyLimit>,
    pub logic: &'a mut Vec<LogicInput>,
    pub first_timer: Vec<(u32, Ps)>,
    pub notes: Vec<String>,
    pub inputs: Vec<NodeId>,
    pub ground: NodeId,
}

impl Build<'_> {
    pub fn part(&self) -> &Part {
        &self.design.parts[self.part]
    }

    pub fn pin(&mut self, names: &str) -> NodeId {
        match self.try_pin(names) {
            Some(node) => node,
            None => {
                self.notes.push(format!("has no pin named {names}"));
                self.fresh()
            }
        }
    }

    pub fn try_pin(&mut self, names: &str) -> Option<NodeId> {
        let hits = self.part().find(names);
        let node = hits
            .iter()
            .map(|&index| self.part().pins[index].node)
            .max_by_key(|&node| self.design.nodes[node].pins);
        if let Some(node) = node {
            self.inputs.push(node);
        }
        node
    }

    pub fn has(&self, names: &str) -> bool {
        !self.part().find(names).is_empty()
    }

    pub fn fresh(&mut self) -> NodeId {
        self.design.fresh_node()
    }

    pub fn add(&mut self, element: ElementDef) -> ElId {
        self.elements.push(element);
        self.elements.len() - 1
    }

    pub fn timer(&mut self, id: u32, at: Ps) {
        self.first_timer.push((id, at));
    }

    pub fn limit(&mut self, element: ElId, what: &str, limit: Limit) {
        self.limits.push(ElementLimit {
            element,
            part: self.part,
            what: what.into(),
            limit,
        });
    }

    /// A part that is off still leaks a little (own choice, far below any data sheet's current).
    /// Without this a ground pin with a broken joint stays at 0 V while the part is off, so the
    /// part starts, pulls that pin up, stops, and so on for ever at one moment.
    pub fn leak(&mut self, vdd: NodeId, gnd: NodeId) {
        self.add(ElementDef::Resistor {
            a: vdd,
            b: gnd,
            ohms: 10e6,
        });
    }

    pub fn power(&mut self, vdd: NodeId, gnd: NodeId, min: f64, max: f64, source: String) {
        self.leak(vdd, gnd);
        self.supplies.push(SupplyLimit {
            part: self.part,
            vdd,
            gnd,
            min,
            max,
            source,
        });
    }

    pub fn logic(&mut self, name: &str, node: NodeId, vdd: NodeId, gnd: NodeId, levels: Levels, source: String) {
        self.logic.push(LogicInput {
            part: self.part,
            node,
            vdd,
            gnd,
            name: name.into(),
            levels,
            source,
        });
    }

    pub fn param(&self, names: &[&str]) -> Option<f64> {
        crate::parts::value(self.part().field(names)?).map(|value| value.0)
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Resistance(ElId, f64),
    Voltage(ElId, f64),
    Current(ElId, f64),
    Timer {
        id: u32,
        at: Ps,
    },
    Finding(Finding),
    /// Text for the person at the computer.
    Say(String),
    /// A finger comes near a node, adding so many farads to ground, or leaves with none.
    Touch(NodeId, f64),
    /// A command to another part: what a push rod or warm metal does, not a signal.
    Tell {
        part: String,
        name: &'static str,
        value: Value,
    },
    /// All the wires that this part makes one now, in pairs, for the check of I2C addresses.
    Joined(Vec<(NodeId, NodeId)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2cAddress {
    pub address: u8,
    pub scl: NodeId,
    pub sda: NodeId,
    /// A documented shared address, such as a broadcast address.
    pub shared: bool,
}

pub struct Context<'a> {
    pub t: Ps,
    pub volts: &'a [f64],
    pub amps: &'a [f64],
    pub actions: &'a mut Vec<Action>,
}

impl Context<'_> {
    pub fn resistance(&mut self, element: ElId, ohms: f64) {
        self.actions.push(Action::Resistance(element, ohms));
    }

    pub fn voltage(&mut self, element: ElId, volts: f64) {
        self.actions.push(Action::Voltage(element, volts));
    }

    pub fn current(&mut self, element: ElId, amps: f64) {
        self.actions.push(Action::Current(element, amps));
    }

    /// A part that takes `amps` at the `volts` it has now. A resistance, unlike
    /// a current source, cannot pull a supply below ground. Under 1 V it takes
    /// less in proportion (own choice): the full current down to 0 V would make
    /// the part a short circuit.
    pub fn load(&mut self, element: ElId, amps: f64, volts: f64) {
        let ohms = if amps > 0.0 && volts > 0.0 {
            volts.max(1.0) / amps
        } else {
            f64::INFINITY
        };
        self.resistance(element, ohms);
    }

    pub fn timer(&mut self, id: u32, delay: Ps) {
        self.actions.push(Action::Timer {
            id,
            at: self.t.saturating_add(delay),
        });
    }

    pub fn say(&mut self, text: String) {
        self.actions.push(Action::Say(text));
    }

    pub fn touch(&mut self, node: NodeId, farads: f64) {
        self.actions.push(Action::Touch(node, farads));
    }

    pub fn tell(&mut self, part: &str, name: &'static str, value: Value) {
        self.actions.push(Action::Tell {
            part: part.into(),
            name,
            value,
        });
    }

    pub fn joined(&mut self, wires: Vec<(NodeId, NodeId)>) {
        self.actions.push(Action::Joined(wires));
    }

    pub fn volts(&self, node: NodeId) -> f64 {
        self.volts[node]
    }

    pub fn amps(&self, element: ElId) -> f64 {
        self.amps[element]
    }

    pub fn level(&self, node: NodeId) -> bool {
        self.volts(node) >= 1.0
    }

    pub fn note(&mut self, severity: Severity, code: &'static str, message: impl Into<String>) {
        self.actions
            .push(Action::Finding(Finding::new(self.t, severity, code, message)));
    }
}

pub struct Seen<'a> {
    pub amps: &'a [f64],
    pub volts: &'a [f64],
}

impl Seen<'_> {
    pub fn amps(&self, element: ElId) -> f64 {
        self.amps[element]
    }

    pub fn volts(&self, node: NodeId) -> f64 {
        self.volts[node]
    }
}

/// What a listener hears: pressure in pascal at 1 m.
pub struct Sound<'a> {
    pub rate: u32,
    /// Number of the first sample that is still there.
    pub first: u64,
    pub samples: &'a std::collections::VecDeque<f32>,
}

/// A colour screen as it looks: red, green and blue of each pixel, row by row. It is large, so
/// it is not part of the state; the state carries a `version` that tells when to fetch it.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// A value of a part that a person sets from outside, as a sensor's: the command is `name`
/// with a number, in `unit`.
#[derive(Clone, Copy, Debug)]
pub struct Control {
    pub name: &'static str,
    /// The quantity, in words.
    pub label: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub unit: &'static str,
    /// The value the part has now.
    pub value: f64,
    /// Felt by its power of ten, so a slider should be too; `step` then counts decades.
    pub powers: bool,
}

impl Control {
    pub fn new(
        name: &'static str,
        label: &'static str,
        (min, max): (f64, f64),
        step: f64,
        unit: &'static str,
        value: f64,
    ) -> Self {
        Self {
            name,
            label,
            min,
            max,
            step,
            unit,
            value,
            powers: false,
        }
    }
}

#[allow(unused_variables)]
pub trait Device: Send {
    fn build(&mut self, build: &mut Build);
    fn timer(&mut self, context: &mut Context, id: u32) {}
    fn input(&mut self, context: &mut Context, node: NodeId, volts: f64) {}
    /// Whether the part does anything when the voltage on a pin changes. One that does not may
    /// share a wire on which whole bytes are handed over.
    fn hears_edges(&self) -> bool {
        true
    }
    /// The inputs for clock and data, if the part takes bits in rows as well as edge by edge, and
    /// whether it does so at rising edges.
    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        None
    }
    /// A row of bits, the first one at the top of `count` bits. The last one is taken now.
    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {}
    fn i2c_address(&self) -> Option<I2cAddress> {
        None
    }
    /// A shared medium the part listens on, such as `~radio`.
    fn medium(&self) -> Option<&'static str> {
        None
    }
    /// A pin that adds one to the I2C address while it is high.
    fn i2c_strap(&self) -> Option<NodeId> {
        None
    }
    /// The whole address, for parts with several address pins, read from the voltages
    /// of the board once it stands.
    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        None
    }
    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        Err(format!("does not understand {name:?}"))
    }
    fn state(&self, seen: &Seen) -> Value {
        Value::Null
    }
    /// What a person can set, for the page to show; each goes to `command` by its name. A part
    /// that has any also has a state.
    fn controls(&self) -> Vec<Control> {
        Vec::new()
    }
    fn passive(&self) -> bool {
        false
    }
    /// Pins that measure capacitance, so that fingers on their copper are seen.
    fn electrodes(&self) -> Vec<NodeId> {
        Vec::new()
    }
    /// What fingers add at each of the electrodes, in farads. Answers whether that is news; the
    /// part then gets the timer `FELT`.
    fn felt(&mut self, farads: &[f64]) -> bool {
        false
    }
    fn sound(&self) -> Option<Sound<'_>> {
        None
    }
    fn picture(&self) -> Option<Picture> {
        None
    }
}
