//! One moment of the circuit: all voltages and currents that fit together.
//!
//! Modified nodal analysis (Ho, Ruehli and Brennan, IEEE Transactions on
//! Circuits and Systems, 1975): the unknowns are the node voltages and the
//! currents of voltage sources, capacitors and coils. Capacitors get a current
//! of their own because a large one would otherwise drown the small
//! conductances around it.

use crate::circuit::{Circuit, Kind, Node};
use crate::matrix::{Equations, Key};
use crate::models::Tangent;
use std::collections::HashMap;
use std::fmt;

/// Rounds before the search is given up: default of the option ITL1 (ngspice manual).
const ROUNDS: usize = 100;
/// From this round on it is enough that the currents fit: where only leakage flows beside a wire,
/// rounding moves the voltages by more than `POINT_ABSOLUTE`, and they never come to rest.
/// Own choice; searches that get anywhere are done long before.
const ONLY_CURRENTS: usize = 50;
/// After this many rounds junctions turn off by small steps only: in a loop of high gain the
/// quick way can lead round in circles. Own choice; most searches end within ten rounds.
const QUICK: usize = 20;

/// A working point has to repeat within these, in volts. A solution errs only by the square of
/// what its tangents missed, so the error of a diode current stays below one in a million:
/// (32 µV / 26 mV)² / 2 at 12 V.
const POINT_RELATIVE: f64 = 1e-6;
const POINT_ABSOLUTE: f64 = 2e-5;

/// Holds a floating node, in siemens. Own choice: 0.1 µA at 10 V, yet large
/// enough to survive rounding next to a wire of 0.1 milliohm.
const HOLD: f64 = 1e-8;

/// Help for a difficult start, in siemens from every node to ground: begins
/// strong and fades by decades to the leakage of a junction ("gmin stepping",
/// ngspice manual).
const FIRST_SHUNT: f64 = 1e-2;
const LAST_SHUNT: f64 = 1e-12;

/// Why there is no solution, and the node where it shows. The circuit stays as
/// it was at `time`, in picoseconds, the last time that was solved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    /// The working point of a part at this node never came to rest.
    NoConvergence { time: u64, node: Node },
    /// The equations contradict each other or leave something open, such as
    /// two voltage sources in parallel.
    NoSolution { time: u64, node: Node },
    /// The voltage or current of a capacitor or coil at this node jumps faster
    /// than one picosecond.
    StepTooSmall { time: u64, node: Node },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (what, time, node) = match self {
            Error::NoConvergence { time, node } => ("no convergence", time, node),
            Error::NoSolution { time, node } => ("no unique solution", time, node),
            Error::StepTooSmall { time, node } => ("a jump without end", time, node),
        };
        write!(f, "{what} at node {} after {time} ps", node.0)
    }
}

impl std::error::Error for Error {}

#[derive(Default, PartialEq)]
pub(crate) struct Solution {
    /// By node; ground comes first and stays zero.
    pub volts: Vec<f64>,
    /// By element: the working point of its tangent.
    pub points: Vec<[f64; 3]>,
    /// By element and pin.
    pub currents: Vec<[f64; 3]>,
}

impl Clone for Solution {
    fn clone(&self) -> Self {
        Self {
            volts: self.volts.clone(),
            points: self.points.clone(),
            currents: self.currents.clone(),
        }
    }

    /// Uses the memory that is there; this happens before every step.
    fn clone_from(&mut self, other: &Self) {
        self.volts.clone_from(&other.volts);
        self.points.clone_from(&other.points);
        self.currents.clone_from(&other.currents);
    }
}

/// The nodes that need a conductance to ground.
#[derive(Clone, Default)]
pub(crate) struct Held {
    /// One node of each group without a path to ground.
    at_rest: Vec<usize>,
    /// The same while capacitors carry current and so count as paths.
    running: Vec<usize>,
    /// All nodes of the groups at rest.
    pub floating: Vec<Node>,
    /// The open switches these were found for, if nothing was added since.
    of: Option<Vec<usize>>,
}

/// Most sets of open switches whose groups are kept. Own choice.
const GROUPS: usize = 256;

/// The moment to solve.
#[derive(Clone, Copy)]
pub(crate) enum Moment<'a> {
    /// Nothing moves: capacitors are open, coils are wires.
    Rest,
    /// `later` picoseconds after the time reached. Each capacitor and coil
    /// has come from its value in `base` within `span` seconds.
    Moving { later: f64, span: f64, base: &'a [f64] },
}

/// The equations with what is needed to write and read them. It stays while nothing is changed.
#[derive(Clone, Default)]
pub(crate) struct Plan {
    equations: Equations,
    /// The plan fits the elements there are.
    pub built: bool,
    /// What the matrix was written for, with the values of all elements.
    written: Option<Key>,
    written_values: Vec<u64>,
    /// Groups found before, by the open switches.
    groups: HashMap<Vec<usize>, Held>,
    /// By node: the number of the unknown that is its voltage. None for ground and `fixed` nodes.
    unknowns: Vec<Option<usize>>,
    /// The other way round, by unknown.
    nodes: Vec<usize>,
    /// Nodes that a voltage source holds against ground, with that source. No unknowns are spent
    /// on them, and boards have many: every supply and every pin that drives.
    fixed: Vec<(usize, usize)>,
    /// By element: the number of the unknown that is its current, if it is one.
    branches: Vec<Option<usize>>,
    size: usize,
    /// Elements whose tangent changes, and those that remember.
    curved: Vec<usize>,
    pub stores: Vec<usize>,
    /// Nodes of the curved elements, by the number of the unknown.
    curved_nodes: Vec<usize>,
    /// Sources of all kinds.
    pub sources: Vec<usize>,
    /// Elements that can add to the right side.
    right: Vec<usize>,
    /// For each of `fixed`, the pins of other elements on its node, with the end of each part.
    around: Vec<(usize, usize)>,
    around_end: Vec<usize>,
    /// By curved element: tangent, and place of each pin among `curved_nodes`.
    tangents: Vec<Tangent>,
    places: Vec<[Option<usize>; 3]>,
}

impl Plan {
    pub fn is_linear(&self) -> bool {
        self.curved.is_empty()
    }
}

impl Held {
    fn nodes(&mut self, moment: Moment) -> &mut Vec<usize> {
        match moment {
            Moment::Rest => &mut self.at_rest,
            Moment::Moving { .. } => &mut self.running,
        }
    }
}

impl Circuit {
    /// Voltage of a capacitor or current of a coil in the present solution.
    pub(crate) fn stored(&self, element: usize) -> f64 {
        let slot = &self.slots[element];
        match slot.kind {
            Kind::Capacitor(_) => self.solution.volts[slot.pins[0]] - self.solution.volts[slot.pins[1]],
            _ => self.solution.currents[element][0],
        }
    }

    /// After a change: finds the groups of nodes that nothing joins to ground, and lays out the
    /// equations. Both only as far as the change asks for it.
    pub(crate) fn prepare(&mut self) {
        if !self.plan.built {
            self.make_plan();
        }
        if !self.plan.groups.is_empty() && self.held.of.as_ref() == Some(&self.opened) {
            return;
        }
        if let Some(held) = self.plan.groups.get(&self.opened) {
            self.held.clone_from(held);
            return;
        }
        let running = self.groups(true);
        let at_rest = self.groups(false);
        let first_of_each = |groups: &[usize]| (1..groups.len()).filter(|&node| groups[node] == node).collect();
        self.held = Held {
            at_rest: first_of_each(&at_rest),
            running: first_of_each(&running),
            floating: (1..at_rest.len())
                .filter(|&node| at_rest[node] != 0)
                .map(Node)
                .collect(),
            of: Some(self.opened.clone()),
        };
        if self.plan.groups.len() >= GROUPS {
            self.plan.groups.clear();
        }
        self.plan.groups.insert(self.opened.clone(), self.held.clone());
    }

    fn make_plan(&mut self) {
        let plan = &mut self.plan;
        plan.built = true;
        plan.written = None;
        plan.groups.clear();
        plan.equations.forget();
        plan.fixed.clear();
        plan.branches.clear();
        plan.curved.clear();
        plan.stores.clear();
        plan.curved_nodes.clear();
        plan.places.clear();
        plan.unknowns.clear();
        plan.unknowns.resize(self.solution.volts.len(), Some(0));
        plan.unknowns[0] = None;
        for (element, slot) in self.slots.iter().enumerate() {
            if let (Kind::VoltageSource(_), [node, 0, _] | [0, node, _]) = (slot.kind, slot.pins)
                && plan.unknowns[node].take().is_some()
            {
                plan.fixed.push((node, element));
            }
        }
        plan.nodes.clear();
        for (node, unknown) in plan.unknowns.iter_mut().enumerate() {
            if let Some(unknown) = unknown {
                *unknown = plan.nodes.len();
                plan.nodes.push(node);
            }
        }
        plan.size = plan.nodes.len();
        for (element, slot) in self.slots.iter().enumerate() {
            let has_branch = slot.kind.has_branch() && !plan.fixed.iter().any(|&(_, source)| source == element);
            plan.branches.push(has_branch.then_some(plan.size));
            plan.size += has_branch as usize;
            if slot.kind.has_memory() {
                plan.stores.push(element);
            }
            if slot.kind.curved().is_some() {
                plan.curved.push(element);
                let nodes = &mut plan.curved_nodes;
                plan.places.push(slot.pins.map(|pin| {
                    let unknown = plan.unknowns[pin]?;
                    Some(nodes.iter().position(|&node| node == unknown).unwrap_or_else(|| {
                        nodes.push(unknown);
                        nodes.len() - 1
                    }))
                }));
            }
        }
        plan.tangents.clear();
        plan.tangents.resize(plan.curved.len(), Tangent::default());

        plan.sources.clear();
        plan.right.clear();
        for (element, slot) in self.slots.iter().enumerate() {
            if matches!(
                slot.kind,
                Kind::VoltageSource(_) | Kind::CurrentSource(_) | Kind::Regulated(_)
            ) {
                plan.sources.push(element);
            }
            // A resistor adds only what a known voltage drives through it.
            let adds = match slot.kind {
                Kind::Resistor(_) => (slot.pins.iter()).any(|&pin| plan.fixed.iter().any(|&(node, _)| node == pin)),
                Kind::CurrentSource(_) => true,
                _ => plan.branches[element].is_some(),
            };
            if adds {
                plan.right.push(element);
            }
        }
        plan.around.clear();
        plan.around_end.clear();
        for &(node, _) in &plan.fixed {
            for (element, slot) in self.slots.iter().enumerate() {
                let pins = slot.pins.iter().enumerate();
                plan.around
                    .extend(pins.filter(|&(_, &at)| at == node).map(|(pin, _)| (element, pin)));
            }
            plan.around_end.push(plan.around.len());
        }
    }

    /// For each node the lowest node it is joined to.
    fn groups(&self, through_capacitors: bool) -> Vec<usize> {
        fn lowest(groups: &[usize], mut node: usize) -> usize {
            while groups[node] != node {
                node = groups[node];
            }
            node
        }
        let mut groups: Vec<usize> = (0..self.solution.volts.len()).collect();
        for slot in &self.slots {
            let [a, b, c] = slot.pins;
            let joined = match slot.kind {
                Kind::Resistor(ohms) if ohms.is_finite() => [a, b, b],
                Kind::VoltageSource(_) | Kind::Coil(_) | Kind::Diode(_) => [a, b, b],
                Kind::Capacitor(_) if through_capacitors => [a, b, b],
                Kind::Bipolar(_) => [a, b, c],
                // Nothing flows through a gate, nor at the reference of a regulator.
                Kind::Mosfet(_) | Kind::Regulated(_) => [a, c, c],
                _ => continue,
            };
            let roots = joined.map(|node| lowest(&groups, node));
            for root in roots {
                groups[root] = *roots.iter().min().unwrap();
            }
        }
        (0..groups.len()).map(|node| lowest(&groups, node)).collect()
    }

    /// Solves a moment that may lie far from the present solution. If the
    /// direct way fails, a strong shunt at every node leads there.
    pub(crate) fn solve_far(&mut self, moment: Moment) -> Result<(), Error> {
        let mut before = std::mem::take(&mut self.work.far);
        before.clone_from(&self.solution);
        let mut result = self.solve(moment, 0.0);
        if let Err(Error::NoConvergence { .. }) = result {
            self.solution.clone_from(&before);
            result = self.solve_with_shunts(moment);
        }
        if result.is_err() {
            self.solution.clone_from(&before);
        }
        self.work.far = before;
        result
    }

    fn solve_with_shunts(&mut self, moment: Moment) -> Result<(), Error> {
        let mut shunt = FIRST_SHUNT;
        while shunt > LAST_SHUNT {
            self.solve(moment, shunt)?;
            shunt /= 10.0;
        }
        self.solve(moment, 0.0)
    }

    /// Newton's iteration: replaces each curved part by its tangent, solves, and
    /// repeats until no part wants another tangent. Starts from the present
    /// solution and spoils it on failure.
    pub(crate) fn solve(&mut self, moment: Moment, shunt: f64) -> Result<(), Error> {
        self.calculated += 1;
        let time = self.time;
        let mut plan = std::mem::take(&mut self.plan);
        let result = loop {
            self.write(&mut plan, moment, shunt);
            match self.search(&mut plan) {
                Ok(()) => {
                    self.read(&mut plan, moment);
                    break match self.solution.volts.iter().position(|value| !value.is_finite()) {
                        Some(node) => Err(Error::NoConvergence { time, node: Node(node) }),
                        None => Ok(()),
                    };
                }
                Err(Failure::Open(unknown)) => {
                    let node = match plan.nodes.get(unknown) {
                        Some(&node) if self.hold(node, moment) => {
                            plan.written = None;
                            plan.equations.forget();
                            continue;
                        }
                        Some(&node) => Node(node),
                        None => {
                            let element = plan.branches.iter().position(|&branch| branch == Some(unknown));
                            self.node_of(element.expect("the unknown is a node or a branch"))
                        }
                    };
                    break Err(Error::NoSolution { time, node });
                }
                Err(Failure::Restless(element)) => {
                    break Err(Error::NoConvergence {
                        time,
                        node: self.node_of(element),
                    });
                }
            }
        };
        self.plan = plan;
        result
    }

    /// Writes the equations of all linear elements. The matrix still holds, or is kept, if the
    /// values, the span and the shunt are the same as then; only the right side is new then.
    fn write(&mut self, plan: &mut Plan, moment: Moment, shunt: f64) {
        let (span, later) = match moment {
            Moment::Rest => (0.0, 0.0),
            Moment::Moving { span, later, .. } => (span, later),
        };
        let key = (self.values_sum, span.to_bits(), shunt.to_bits());
        let written = plan.written == Some(key) && plan.written_values == self.values;
        let new = !written && !plan.equations.recall(&key, &self.values);
        plan.written = Some(key);
        if !written {
            plan.written_values.clone_from(&self.values);
        }
        for &(node, source) in &plan.fixed {
            if let Kind::VoltageSource(wave) = self.slots[source].kind {
                let volts = wave.value(self.time, later);
                self.solution.volts[node] = if self.slots[source].pins[0] == node {
                    volts
                } else {
                    -volts
                };
            }
        }
        let equations = &mut plan.equations;
        if new {
            equations.clear(plan.size);
            for unknown in 0..plan.nodes.len() {
                equations.add(unknown, unknown, shunt);
            }
            for &mut node in self.held.nodes(moment) {
                if let Some(unknown) = plan.unknowns[node] {
                    equations.add(unknown, unknown, HOLD);
                }
            }
        } else if written {
            equations.clear_right();
        }
        let count = if new { self.slots.len() } else { plan.right.len() };
        for k in 0..count {
            let element = if new { k } else { plan.right[k] };
            let slot = &self.slots[element];
            let [plus, minus, third] = slot.pins.map(|pin| plan.unknowns[pin]);
            // What is known goes to the right side; these are zero for an unknown.
            let [plus_volts, minus_volts, _] = slot.pins.map(|pin| {
                if plan.unknowns[pin].is_some() {
                    0.0
                } else {
                    self.solution.volts[pin]
                }
            });
            // The equation of a branch: across * voltage + along * current = right.
            let (across, along, right) = match (slot.kind, moment) {
                (Kind::VoltageSource(wave) | Kind::Regulated(wave), _) => (1.0, 0.0, wave.value(self.time, later)),
                (Kind::Capacitor(_), Moment::Rest) => (0.0, 1.0, 0.0),
                (Kind::Coil(_), Moment::Rest) => (1.0, 0.0, 0.0),
                (Kind::Capacitor(farads), Moment::Moving { span, base, .. }) => (1.0, -span / farads, base[element]),
                (Kind::Coil(henries), Moment::Moving { span, base, .. }) => {
                    (1.0, -henries / span, -henries / span * base[element])
                }
                (Kind::Resistor(ohms), _) => {
                    for (row, other, other_volts) in [(plus, minus, minus_volts), (minus, plus, plus_volts)] {
                        let Some(row) = row else { continue };
                        equations.add_right(row, other_volts / ohms);
                        if new {
                            equations.add(row, row, 1.0 / ohms);
                            if let Some(other) = other {
                                equations.add(row, other, -1.0 / ohms);
                            }
                        }
                    }
                    continue;
                }
                (Kind::CurrentSource(wave), _) => {
                    let amperes = wave.value(self.time, later);
                    for (pin, amperes) in [(plus, -amperes), (minus, amperes)] {
                        if let Some(pin) = pin {
                            equations.add_right(pin, amperes);
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            let Some(branch) = plan.branches[element] else { continue };
            equations.add_right(branch, right - across * (plus_volts - minus_volts));
            if new {
                // Where its current comes back.
                let back = if matches!(slot.kind, Kind::Regulated(_)) {
                    third
                } else {
                    minus
                };
                for (pin, sign) in [(plus, 1.0), (back, -1.0)] {
                    if let Some(pin) = pin {
                        equations.add(pin, branch, sign);
                    }
                }
                for (pin, sign) in [(plus, 1.0), (minus, -1.0)] {
                    if let Some(pin) = pin {
                        equations.add(branch, pin, sign * across);
                    }
                }
                equations.add(branch, branch, along);
            }
        }
        if new {
            equations.reduce(&plan.curved_nodes);
            equations.keep(key, &self.values);
        }
        equations.reduce_right();
    }

    /// Looks for the working points of the curved elements.
    fn search(&mut self, plan: &mut Plan) -> Result<(), Failure> {
        let mut restless = 0;
        for round in 0..ROUNDS {
            plan.equations.start_rest();
            let rest = &mut plan.equations.rest;
            let first = rest.size - plan.curved_nodes.len();
            for (k, &element) in plan.curved.iter().enumerate() {
                let part = self.slots[element].kind.curved().expect("curved");
                let tangent = part.tangent(self.solution.points[element]);
                if !tangent.is_finite() {
                    return Err(Failure::Restless(element));
                }
                let pins = self.slots[element].pins;
                for (pin, row) in plan.places[k].iter().enumerate() {
                    let Some(row) = row else { continue };
                    let mut known = tangent.offset[pin];
                    for (by, column) in plan.places[k].iter().enumerate() {
                        match column {
                            Some(column) => rest.add(first + row, first + column, tangent.slope[pin][by]),
                            None => known += tangent.slope[pin][by] * self.solution.volts[pins[by]],
                        }
                    }
                    rest.add_right(first + row, -known);
                }
                plan.tangents[k] = tangent;
            }
            let unknowns = match rest.solve() {
                Ok(unknowns) => &unknowns[first..],
                Err(open) => return Err(Failure::Open(plan.equations.unknown(open))),
            };

            let mut largest_miss = 0.0;
            for (k, &element) in plan.curved.iter().enumerate() {
                let pins = self.slots[element].pins;
                let volts =
                    [0, 1, 2].map(|pin| plan.places[k][pin].map_or(self.solution.volts[pins[pin]], |k| unknowns[k]));
                if volts.iter().any(|value| !value.is_finite()) {
                    return Err(Failure::Restless(element));
                }
                let part = self.slots[element].kind.curved().expect("curved");
                let used = self.solution.points[element];
                let wanted = part.wanted(volts, used, &plan.tangents[k]);
                for (wanted, used) in wanted.iter().zip(used) {
                    if round >= ONLY_CURRENTS && plan.tangents[k].hardly_moves((wanted - used).abs()) {
                        continue;
                    }
                    let miss = (wanted - used).abs() / (POINT_RELATIVE * wanted.abs() + POINT_ABSOLUTE);
                    if miss > largest_miss {
                        largest_miss = miss;
                        restless = element;
                    }
                }
                self.solution.points[element] = part.limited(wanted, used, round < QUICK);
            }
            if largest_miss <= 1.0 {
                return Ok(());
            }
        }
        Err(Failure::Restless(restless))
    }

    /// Reads all voltages and currents from the solved equations.
    fn read(&mut self, plan: &mut Plan, moment: Moment) {
        let later = match moment {
            Moment::Rest => 0.0,
            Moment::Moving { later, .. } => later,
        };
        let unknowns = plan.equations.finish();
        let volts = &mut self.solution.volts;
        for (&node, value) in plan.nodes.iter().zip(unknowns) {
            volts[node] = *value;
        }
        if self.stored_only {
            for &element in &plan.stores {
                let current = plan.branches[element].map_or(0.0, |branch| unknowns[branch]);
                self.solution.currents[element] = [current, -current, 0.0];
            }
            return;
        }
        for (element, slot) in self.slots.iter().enumerate() {
            let current = match slot.kind {
                Kind::Resistor(ohms) => (volts[slot.pins[0]] - volts[slot.pins[1]]) / ohms,
                Kind::CurrentSource(wave) => wave.value(self.time, later),
                _ => plan.branches[element].map_or(0.0, |branch| unknowns[branch]),
            };
            self.solution.currents[element] = match slot.kind {
                Kind::Regulated(_) => [current, 0.0, -current],
                _ => [current, -current, 0.0],
            };
        }
        for (tangent, &element) in plan.tangents.iter().zip(&plan.curved) {
            let at = self.slots[element].pins.map(|pin| volts[pin]);
            self.solution.currents[element] = [0, 1, 2].map(|pin| tangent.current(pin, at));
        }
        // The source at a fixed node delivers what all others take from it.
        let mut from = 0;
        for (&(node, source), &end) in plan.fixed.iter().zip(&plan.around_end) {
            let mut taken: f64 = 0.0;
            for &(element, pin) in &plan.around[from..end] {
                taken += self.solution.currents[element][pin];
            }
            from = end;
            let sign = if self.slots[source].pins[0] == node { -1.0 } else { 1.0 };
            self.solution.currents[source] = [sign * taken, -sign * taken, 0.0];
        }
    }

    /// Holds a node that turned out to float, for instance behind blocking
    /// diodes. False if it is held already.
    fn hold(&mut self, node: usize, moment: Moment) -> bool {
        let held = self.held.nodes(moment);
        if held.contains(&node) {
            return false;
        }
        held.push(node);
        // Not what the switches alone ask for any more: found anew at the next change.
        self.held.of = None;
        self.plan.groups.clear();
        if let Err(place) = self.held.floating.binary_search(&Node(node)) {
            self.held.floating.insert(place, Node(node));
        }
        true
    }

    /// The first pin of an element that is not ground, to name it in an error.
    pub(crate) fn node_of(&self, element: usize) -> Node {
        Node(self.slots[element].pins.into_iter().find(|&pin| pin != 0).unwrap_or(0))
    }
}

/// Why the search for the working points ended.
enum Failure {
    /// The equations leave this unknown open.
    Open(usize),
    /// This element never came to rest.
    Restless(usize),
}
