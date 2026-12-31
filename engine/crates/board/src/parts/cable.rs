//! A cable between connectors: one resistance per wire, from pin `a1` to `b1` and so on.
//! `cables.rs` makes these from the project file.

use super::{Spec, boxed};
use crate::design::Part;
use crate::device::{Build, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "cable" => match spec.opt("ohm") {
            Some(ohms) if ohms > 0.0 && ohms.is_finite() => boxed(Cable {
                ohms,
                wires: Vec::new(),
            }),
            _ => Some(Err("a cable needs ohm above 0".into())),
        },
        _ => None,
    }
}

struct Cable {
    ohms: f64,
    wires: Vec<ElId>,
}

impl Device for Cable {
    fn build(&mut self, build: &mut Build) {
        let pins = &build.part().pins;
        let end = |number: String| pins.iter().find(|pin| pin.number == number).map(|pin| pin.node);
        let ends: Vec<_> = (1..)
            .map_while(|wire| Some((end(format!("a{wire}"))?, end(format!("b{wire}"))?)))
            .collect();
        let ohms = self.ohms;
        self.wires = ends
            .into_iter()
            .map(|(a, b)| build.add(ElementDef::Resistor { a, b, ohms }))
            .collect();
    }

    /// The largest current in any of the wires.
    fn state(&self, seen: &Seen) -> Value {
        let amps = self.wires.iter().map(|&wire| seen.amps(wire).abs());
        json!({ "kind": "cable", "ohm": self.ohms, "amps": amps.fold(0.0, f64::max) })
    }

    fn passive(&self) -> bool {
        true
    }
}
