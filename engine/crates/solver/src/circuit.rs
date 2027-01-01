//! The circuit as its user sees it: nodes, elements, changes and readings.

use crate::known::Known;
use crate::models::{Bipolar, Curved, Diode, Mosfet};
use crate::newton::{Held, Plan, Solution};
use crate::transient::FIRST_STEP;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Node(pub(crate) usize);

/// The node all voltages are measured against.
pub const GROUND: Node = Node(0);

/// An element of a circuit. Its number is never given to another element,
/// not even after it was removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Element(pub(crate) usize);

/// What a source does over time. Times are absolute, in picoseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wave {
    Constant(f64),
    /// `from` until `start`, then straight to `to`, reached at `end`.
    Ramp {
        from: f64,
        to: f64,
        start: u64,
        end: u64,
    },
    /// `offset + amplitude * sin(2 pi hertz t)`.
    Sine {
        offset: f64,
        amplitude: f64,
        hertz: f64,
    },
}

impl Wave {
    /// The value `later` picoseconds after `time`. Two parts, because a
    /// fraction of a picosecond would be lost in one large number.
    pub(crate) fn value(&self, time: u64, later: f64) -> f64 {
        match *self {
            Wave::Constant(value) => value,
            Wave::Ramp { from, to, start, end } => {
                let passed = if time >= start {
                    (time - start) as f64
                } else {
                    -((start - time) as f64)
                };
                from + (to - from) * ((passed + later) / (end - start) as f64).clamp(0.0, 1.0)
            }
            Wave::Sine {
                offset,
                amplitude,
                hertz,
            } => {
                let turns = (time as f64 + later) * 1e-12 * hertz;
                offset + amplitude * (std::f64::consts::TAU * turns.fract()).sin()
            }
        }
    }

    fn check(&self) {
        let good = match *self {
            Wave::Constant(value) => value.is_finite(),
            Wave::Ramp { from, to, start, end } => from.is_finite() && to.is_finite() && start < end,
            Wave::Sine {
                offset,
                amplitude,
                hertz,
            } => offset.is_finite() && amplitude.is_finite() && hertz.is_finite() && hertz > 0.0,
        };
        assert!(good, "not a usable source: {self:?}");
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Resistor(f64),
    VoltageSource(Wave),
    /// Pins: output, reference, supply. The current of the output comes from the supply.
    Regulated(Wave),
    CurrentSource(Wave),
    Capacitor(f64),
    Coil(f64),
    Diode(Diode),
    Bipolar(Bipolar),
    Mosfet(Mosfet),
    Removed,
}

impl Kind {
    pub fn curved(&self) -> Option<&dyn Curved> {
        match self {
            Kind::Diode(part) => Some(part),
            Kind::Bipolar(part) => Some(part),
            Kind::Mosfet(part) => Some(part),
            _ => None,
        }
    }

    /// Whether the current is an unknown of its own.
    pub fn has_branch(&self) -> bool {
        matches!(self, Kind::VoltageSource(_) | Kind::Regulated(_)) || self.has_memory()
    }

    pub fn has_memory(&self) -> bool {
        matches!(self, Kind::Capacitor(_) | Kind::Coil(_))
    }
}

/// Lists that a step needs, kept so that it need not make them.
#[derive(Clone, Default)]
pub(crate) struct Work {
    pub start: Vec<f64>,
    pub base: Vec<f64>,
    pub first: Vec<f64>,
    pub pace: Vec<f64>,
    pub far: Solution,
}

/// The part of an element with a value in a sum: splitmix64 (Steele, Lea and Flood, "Fast
/// splittable pseudorandom number generators", 2014).
fn mark(element: usize, bits: u64) -> u64 {
    let mut x = bits ^ (element as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[derive(Clone, Copy)]
pub(crate) struct Slot {
    pub kind: Kind,
    /// Nodes of the pins; an element with two pins leaves the third at ground.
    pub pins: [usize; 3],
    /// Voltage of a capacitor or current of a coil. It lives here, with its
    /// element, so that no other element can take it over.
    pub memory: f64,
}

/// A voltage at a moment that was solved on the way of [`Circuit::run_to`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    pub time: u64,
    /// Place of the node in the list given to [`Circuit::watch`].
    pub place: usize,
    pub volts: f64,
    /// Right after a change: until this moment the voltage was the one before.
    pub jump: bool,
}

/// A circuit and its state at one moment.
///
/// Values that make no sense, such as a resistance of zero, and elements of
/// the wrong kind are mistakes of the caller and panic.
#[derive(Clone)]
pub struct Circuit {
    pub(crate) slots: Vec<Slot>,
    pub(crate) solution: Solution,
    /// The solution before the step under way, to go back to.
    pub(crate) before: Solution,
    pub(crate) plan: Plan,
    /// Time reached, in picoseconds.
    pub(crate) time: u64,
    /// Length of the next step in picoseconds.
    pub(crate) step: u64,
    /// Something was changed since the last solution.
    pub(crate) changed: bool,
    pub(crate) held: Held,
    /// One more step would give this same solution again, bit for bit.
    pub(crate) still: bool,
    /// Steps until the next look whether all has come to rest, and how many the last one waited.
    pub(crate) look: (u32, u32),
    /// The time constant found last, and the values of the elements it belongs to.
    pub(crate) tau: Option<(Vec<u64>, Option<f64>)>,
    /// Counts the solutions, and those that had to be calculated.
    pub(crate) version: u64,
    pub(crate) calculated: u64,
    pub(crate) known: Known,
    pub(crate) watched: Vec<Node>,
    pub(crate) seen: Vec<Seen>,
    /// By element, the bits of the value that it has in the matrix, zero for one without.
    pub(crate) values: Vec<u64>,
    /// A sum over them, to find a matrix again. Whether it is the same one, `values` tells.
    pub(crate) values_sum: u64,
    /// The open switches, in order.
    pub(crate) opened: Vec<usize>,
    /// Of the solution under way only what the memories hold is wanted.
    pub(crate) stored_only: bool,
    /// Memory for the next step.
    pub(crate) work: Work,
}

impl Default for Circuit {
    fn default() -> Self {
        Self::new()
    }
}

impl Circuit {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            solution: Solution {
                volts: vec![0.0],
                ..Solution::default()
            },
            before: Solution::default(),
            plan: Plan::default(),
            time: 0,
            step: FIRST_STEP,
            changed: true,
            held: Held::default(),
            still: false,
            look: (1, 1),
            tau: None,
            version: 0,
            calculated: 0,
            known: Known::default(),
            watched: Vec::new(),
            seen: Vec::new(),
            values: Vec::new(),
            values_sum: 0,
            opened: Vec::new(),
            work: Work::default(),
            stored_only: false,
        }
    }

    /// Notes from now on every solved voltage of these nodes. The steps stay as they are.
    pub fn watch(&mut self, nodes: Vec<Node>) {
        self.watched = nodes;
        self.seen.clear();
        self.note(true);
    }

    /// What was noted since the last call, in order of time.
    pub fn seen(&mut self) -> std::vec::Drain<'_, Seen> {
        self.seen.drain(..)
    }

    pub(crate) fn note(&mut self, jump: bool) {
        for (place, node) in self.watched.iter().enumerate() {
            self.seen.push(Seen {
                time: self.time,
                place,
                volts: self.solution.volts[node.0],
                jump,
            });
        }
    }

    pub fn node(&mut self) -> Node {
        self.solution.volts.push(0.0);
        self.known.forget();
        self.plan.built = false;
        self.changed = true;
        Node(self.solution.volts.len() - 1)
    }

    /// A resistor, or a switch: see [`Circuit::set_resistance`].
    pub fn resistor(&mut self, a: Node, b: Node, ohms: f64) -> Element {
        check_resistance(ohms);
        self.add(Kind::Resistor(ohms), [a, b, GROUND])
    }

    pub fn voltage_source(&mut self, plus: Node, minus: Node, wave: Wave) -> Element {
        wave.check();
        self.add(Kind::VoltageSource(wave), [plus, minus, GROUND])
    }

    /// Holds `output` at a voltage against `reference` like a source, but takes the current from
    /// `supply`: a linear regulator. Nothing flows at the reference.
    pub fn regulated_source(&mut self, output: Node, reference: Node, supply: Node, wave: Wave) -> Element {
        wave.check();
        self.add(Kind::Regulated(wave), [output, reference, supply])
    }

    /// Takes its current out of `from` and pushes it into `to`.
    pub fn current_source(&mut self, from: Node, to: Node, wave: Wave) -> Element {
        wave.check();
        self.add(Kind::CurrentSource(wave), [from, to, GROUND])
    }

    /// An empty capacitor.
    pub fn capacitor(&mut self, a: Node, b: Node, farads: f64) -> Element {
        assert!(farads.is_finite() && farads > 0.0, "not a usable capacitance: {farads}");
        self.add(Kind::Capacitor(farads), [a, b, GROUND])
    }

    /// A coil without current.
    pub fn coil(&mut self, a: Node, b: Node, henries: f64) -> Element {
        assert!(
            henries.is_finite() && henries > 0.0,
            "not a usable inductance: {henries}"
        );
        self.add(Kind::Coil(henries), [a, b, GROUND])
    }

    pub fn diode(&mut self, anode: Node, cathode: Node, model: Diode) -> Element {
        self.add(Kind::Diode(model), [anode, cathode, GROUND])
    }

    pub fn bipolar(&mut self, collector: Node, base: Node, emitter: Node, model: Bipolar) -> Element {
        self.add(Kind::Bipolar(model), [collector, base, emitter])
    }

    pub fn mosfet(&mut self, drain: Node, gate: Node, source: Node, model: Mosfet) -> Element {
        self.add(Kind::Mosfet(model), [drain, gate, source])
    }

    fn add(&mut self, kind: Kind, pins: [Node; 3]) -> Element {
        let pins = pins.map(|node| node.0);
        assert!(
            pins.iter().all(|&pin| pin < self.solution.volts.len()),
            "node of another circuit"
        );
        self.slots.push(Slot {
            kind,
            pins,
            memory: 0.0,
        });
        self.solution.points.push([0.0; 3]);
        self.solution.currents.push([0.0; 3]);
        self.values.push(0);
        self.values_sum ^= mark(self.slots.len() - 1, 0);
        self.take_value(self.slots.len() - 1);
        self.known.forget();
        self.plan.built = false;
        self.changed = true;
        Element(self.slots.len() - 1)
    }

    /// Takes an element out. All others keep their number and their memory.
    pub fn remove(&mut self, element: Element) {
        self.slots[element.0].kind = Kind::Removed;
        self.take_value(element.0);
        self.known.forget();
        self.plan.built = false;
        self.changed = true;
    }

    /// Writes down the value that an element has now.
    fn take_value(&mut self, element: usize) {
        let (value, open) = match self.slots[element].kind {
            Kind::Resistor(ohms) => (ohms.to_bits(), ohms.is_infinite()),
            Kind::Capacitor(value) | Kind::Coil(value) => (value.to_bits(), false),
            _ => (0, false),
        };
        let before = std::mem::replace(&mut self.values[element], value);
        self.values_sum ^= mark(element, before) ^ mark(element, value);
        match self.opened.binary_search(&element) {
            Ok(at) if !open => drop(self.opened.remove(at)),
            Err(at) if open => self.opened.insert(at, element),
            _ => {}
        }
    }

    /// `f64::INFINITY` opens a switch completely.
    pub fn set_resistance(&mut self, element: Element, ohms: f64) {
        check_resistance(ohms);
        match self.slots[element.0].kind {
            // Nothing to solve again: what there is fits.
            Kind::Resistor(value) if value == ohms => return,
            Kind::Resistor(_) => {
                self.slots[element.0].kind = Kind::Resistor(ohms);
                self.take_value(element.0);
            }
            _ => panic!("{element:?} is not a resistor"),
        }
        self.changed = true;
    }

    pub fn set_source(&mut self, element: Element, wave: Wave) {
        wave.check();
        match &mut self.slots[element.0].kind {
            Kind::VoltageSource(value) | Kind::CurrentSource(value) | Kind::Regulated(value) if *value == wave => {
                return;
            }
            Kind::VoltageSource(value) | Kind::CurrentSource(value) | Kind::Regulated(value) => *value = wave,
            _ => panic!("{element:?} is not a source"),
        }
        self.changed = true;
    }

    /// Another capacitance or inductance; the voltage or current stays.
    pub fn set_storage(&mut self, element: Element, value: f64) {
        assert!(value.is_finite() && value > 0.0, "not a usable value: {value}");
        match &mut self.slots[element.0].kind {
            Kind::Capacitor(known) | Kind::Coil(known) => *known = value,
            _ => panic!("{element:?} is neither capacitor nor coil"),
        }
        self.take_value(element.0);
        self.changed = true;
    }

    /// Voltage of a capacitor or current of a coil.
    pub fn memory(&self, element: Element) -> f64 {
        let slot = &self.slots[element.0];
        assert!(slot.kind.has_memory(), "{element:?} is neither capacitor nor coil");
        slot.memory
    }

    /// Charges a capacitor to a voltage or gives a coil a current.
    pub fn set_memory(&mut self, element: Element, value: f64) {
        let slot = &mut self.slots[element.0];
        assert!(slot.kind.has_memory(), "{element:?} is neither capacitor nor coil");
        assert!(value.is_finite(), "not a usable value: {value}");
        slot.memory = value;
        self.changed = true;
    }

    /// Time reached, in picoseconds.
    pub fn time(&self) -> u64 {
        self.time
    }

    /// Another number means that voltages and currents may have changed.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// How often the equations were solved so far, to see where time goes.
    pub fn calculated(&self) -> u64 {
        self.calculated
    }

    /// Voltage against ground. Like all readings it belongs to the last
    /// successful `settle` or `run_to`; `run_to(time())` brings in a change.
    pub fn voltage(&self, node: Node) -> f64 {
        self.solution.volts[node.0]
    }

    /// Current that flows into an element at a pin, counted in the order the
    /// pins were given. Pin 0 of a resistor from `a` to `b` is `a`.
    pub fn current(&self, element: Element, pin: usize) -> f64 {
        self.solution.currents[element.0][pin]
    }

    /// Nodes without a path to ground for a steady current, as of the last
    /// solution. A tiny conductance holds each group of them, so their
    /// voltage against ground is a convention, not a prediction.
    pub fn floating(&self) -> &[Node] {
        self.known.floating().unwrap_or(&self.held.floating)
    }
}

fn check_resistance(ohms: f64) {
    assert!(ohms > 0.0, "not a usable resistance: {ohms}");
}
