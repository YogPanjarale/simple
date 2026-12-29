//! Solutions seen before. A digital net knows few states and changes between them all the time,
//! and without curved parts and memories its solution depends on the values of its elements alone:
//! then a look at the table replaces the calculation, with exactly the same result.

use crate::circuit::{Circuit, Kind, Node, Wave};
use crate::newton::{Held, Plan};

/// Places in the table, a power of two. Own choice: a few wires with a handful of states each.
/// An entry may be at its place or at the neighbour, so two of them do not chase each other out.
const PLACES: usize = 256;

/// Most sets of resistances whose equations are kept. Own choice, as above.
const SHAPES: usize = 32;

#[derive(Clone, Default)]
struct Entry {
    values: Vec<f64>,
    volts: Vec<f64>,
    currents: Vec<[f64; 3]>,
    floating: Vec<Node>,
}

/// The equations for one set of resistances; sources only change their right side.
#[derive(Clone, Default)]
struct Shape {
    resistances: Vec<f64>,
    plan: Plan,
    held: Held,
}

#[derive(Clone, Default)]
pub(crate) struct Known {
    entries: Vec<Entry>,
    /// Values of the present elements and their place in the table.
    values: Vec<f64>,
    place: usize,
    /// The present solution comes from this place.
    from: Option<usize>,
    shapes: Vec<Shape>,
    /// The shape whose plan is with the circuit now, not in the list.
    active: Option<usize>,
    resistances: Vec<f64>,
}

impl Known {
    /// The circuit is no longer the one all this was found for.
    pub fn forget(&mut self) {
        self.entries.clear();
        self.shapes.clear();
        (self.from, self.active) = (None, None);
    }

    /// Nodes without a path to ground, if the present solution comes from the table.
    pub fn floating(&self) -> Option<&[Node]> {
        self.from.map(|place| &self.entries[place].floating[..])
    }
}

/// The value that decides what a simple element does; None if there is more to it.
fn value(kind: &Kind) -> Option<f64> {
    match *kind {
        Kind::Resistor(value)
        | Kind::VoltageSource(Wave::Constant(value))
        | Kind::Regulated(Wave::Constant(value))
        | Kind::CurrentSource(Wave::Constant(value)) => Some(value),
        Kind::Removed => Some(0.0),
        _ => None,
    }
}

impl Circuit {
    /// Looks for the present values in the table and takes over the solution. Remembers where
    /// `keep` has to put it otherwise. None if the circuit is not simple enough for the table.
    pub(crate) fn recall(&mut self) -> Option<bool> {
        let known = &mut self.known;
        known.values.clear();
        known.from = None;
        let mut hash = 0u64;
        for slot in &self.slots {
            let value = value(&slot.kind)?;
            known.values.push(value);
            // The factor is 2^64 divided by the golden ratio: Knuth, "The Art of Computer
            // Programming", volume 3, section 6.4.
            hash = (hash.rotate_left(5) ^ value.to_bits()).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        known.place = (hash >> 32) as usize % PLACES;
        // No match in an empty table, and none in an empty circuit.
        let fits = |place: usize| {
            let entry = known.entries.get(place);
            entry.is_some_and(|entry| entry.values == known.values && !entry.volts.is_empty())
        };
        let neighbour = known.place ^ 1;
        if fits(neighbour) {
            known.place = neighbour;
        } else if !fits(known.place) {
            return Some(false);
        }
        let entry = &known.entries[known.place];
        self.solution.volts.clone_from(&entry.volts);
        self.solution.currents.clone_from(&entry.currents);
        known.from = Some(known.place);
        Some(true)
    }

    /// Puts the solution for the values that `recall` did not find into the table.
    pub(crate) fn keep(&mut self) {
        let known = &mut self.known;
        known.entries.resize(PLACES, Entry::default());
        // The one that was here moves over.
        known.entries.swap(known.place, known.place ^ 1);
        let entry = &mut known.entries[known.place];
        entry.values.clone_from(&known.values);
        entry.volts.clone_from(&self.solution.volts);
        entry.currents.clone_from(&self.solution.currents);
        entry.floating.clone_from(&self.held.floating);
    }

    /// Fetches the equations for the present resistances, or makes them.
    pub(crate) fn prepare_simple(&mut self) {
        let known = &mut self.known;
        known.resistances.clear();
        known
            .resistances
            .extend(self.slots.iter().filter_map(|slot| match slot.kind {
                Kind::Resistor(ohms) => Some(ohms),
                _ => None,
            }));
        let wanted = known
            .shapes
            .iter()
            .position(|shape| shape.resistances == known.resistances);
        if wanted.is_some() && wanted == known.active {
            return;
        }
        if let Some(active) = known.active {
            let shape = &mut known.shapes[active];
            std::mem::swap(&mut shape.plan, &mut self.plan);
            std::mem::swap(&mut shape.held, &mut self.held);
        }
        if let Some(wanted) = wanted {
            let shape = &mut known.shapes[wanted];
            std::mem::swap(&mut shape.plan, &mut self.plan);
            std::mem::swap(&mut shape.held, &mut self.held);
            known.active = Some(wanted);
            return;
        }
        if known.shapes.len() == SHAPES {
            known.shapes.clear();
        }
        known.active = Some(known.shapes.len());
        known.shapes.push(Shape {
            resistances: known.resistances.clone(),
            ..Shape::default()
        });
        self.prepare();
    }
}
