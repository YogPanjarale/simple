//! Contacts with more than two ends: slide switch, solder jumper, and touch
//! pads under a finger.

use super::basic::OPEN;
use super::{Spec, boxed};
use crate::design::Part;
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};

pub(super) fn make(spec: &Spec, part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "selector" => boxed(Selector::new([
            spec.text("rest", "23") == "12",
            spec.text("rest", "23") == "23",
        ])),
        "jumper" => {
            // KiCad says in the name of a solder jumper what is joined:
            // `Open`, `Bridged`, `Bridged12`, `Bridged123`.
            let name = format!("{} {} {}", part.value, part.footprint, part.symbol).to_ascii_lowercase();
            let closed = spec
                .opt("closed")
                .map_or(name.contains("bridged"), |closed| closed != 0.0);
            let last = name.contains("bridged123") || name.contains("bridged23");
            boxed(Selector::new([closed && !name.contains("bridged23"), last]))
        }
        "estop" => boxed(Estop::default()),
        "touchpads" => boxed(TouchPads {
            farads: spec.num("finger", 40e-12),
            pads: Vec::new(),
        }),
        _ => None,
    }
}

fn ohms(closed: bool) -> f64 {
    if closed { 0.05 } else { OPEN }
}

/// Two pads, or three with the common one in the middle: slide switch, pin
/// header with a cap, solder jumper.
struct Selector {
    /// The first pad joined to the middle, and the middle to the last.
    closed: [bool; 2],
    elements: Vec<ElId>,
}

impl Selector {
    fn new(closed: [bool; 2]) -> Self {
        Self {
            closed,
            elements: Vec::new(),
        }
    }
}

impl Device for Selector {
    fn build(&mut self, build: &mut Build) {
        let ends = if build.part().pins.len() >= 3 {
            vec![build.pin("1|A"), build.pin("2|C"), build.pin("3|B")]
        } else {
            vec![build.pin("1|A"), build.pin("2|B|C")]
        };
        for (pair, closed) in ends.windows(2).zip(self.closed) {
            self.elements.push(build.add(ElementDef::Resistor {
                a: pair[0],
                b: pair[1],
                ohms: ohms(closed),
            }));
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let value = crate::session::text(value);
        self.closed = match (name, value.as_str()) {
            ("on" | "close" | "press", _) | ("set", "12" | "1" | "true") => [true, false],
            ("off" | "open" | "release", _) | ("set", "23" | "0" | "false") => [false, true],
            ("set", "123") => [true, true],
            ("set", "") => [false, false],
            _ => {
                return Err(format!(
                    "understands on, off and set with 12, 23, 123 or nothing, not {name:?} {value}"
                ));
            }
        };
        for (&element, closed) in self.elements.iter().zip(self.closed) {
            context.resistance(element, ohms(closed));
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        let at = match self.closed {
            [true, true] => "123",
            [true, false] => "12",
            [false, true] => "23",
            [false, false] => "",
        };
        json!({ "kind": "switch", "closed": self.closed[0], "at": at })
    }
}

/// An emergency stop: one red button with two break contacts, on pins 1 and 2 and pins 3 and 4.
/// Closed until the button is pushed; `open` pushes it, `close` pulls it out again.
#[derive(Default)]
struct Estop {
    open: bool,
    elements: [ElId; 2],
}

impl Device for Estop {
    fn build(&mut self, build: &mut Build) {
        for (element, ends) in self.elements.iter_mut().zip([["1", "2"], ["3", "4"]]) {
            let [a, b] = ends.map(|name| build.pin(name));
            *element = build.add(ElementDef::Resistor { a, b, ohms: ohms(true) });
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, _value: &Value) -> Result<(), String> {
        self.open = match name {
            "open" | "release" => true,
            "close" | "press" => false,
            _ => return Err(format!("understands open and close, not {name:?}")),
        };
        for element in self.elements {
            context.resistance(element, ohms(!self.open));
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "switch", "closed": !self.open, "estop": true })
    }
}

/// Bare copper that fingers touch. Whatever measures the pads sees the real
/// capacitance: a finger is a capacitor to ground behind the skin.
struct TouchPads {
    /// Finger to ground, 40 pF unless the project says otherwise.
    farads: f64,
    pads: Vec<TouchPad>,
}

struct TouchPad {
    /// Pin number and net, either of them names the pad.
    names: [String; 2],
    node: crate::NodeId,
    skin: ElId,
    touched: bool,
}

/// Resistance of a person in the human body model, ANSI/ESDA/JEDEC JS-001.
const SKIN_OHMS: f64 = 1500.0;

impl Device for TouchPads {
    fn build(&mut self, build: &mut Build) {
        let (pins, ground) = (build.part().pins.clone(), build.ground);
        for pin in pins.into_iter().filter(|pin| pin.node != ground) {
            let finger = build.fresh();
            build.add(ElementDef::Capacitor {
                a: finger,
                b: ground,
                farads: self.farads,
            });
            let skin = build.add(ElementDef::Resistor {
                a: pin.node,
                b: finger,
                ohms: OPEN,
            });
            self.pads.push(TouchPad {
                names: [pin.number, build.design.net_name(pin.node)],
                node: pin.node,
                skin,
                touched: false,
            });
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let touched = match name {
            "touch" => true,
            "release" => false,
            _ => return Err(format!("understands touch and release, not {name:?}")),
        };
        let wanted = crate::session::text(value);
        let pad = self.pads.iter_mut().find(|pad| pad.names.contains(&wanted));
        let pad = pad.ok_or_else(|| format!("has no pad {wanted}"))?;
        pad.touched = touched;
        context.touch(pad.node, if touched { self.farads } else { 0.0 });
        context.resistance(pad.skin, if touched { SKIN_OHMS } else { OPEN });
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        let touched = self.pads.iter().filter(|pad| pad.touched);
        json!({
            "kind": "touchpads",
            "pads": self.pads.iter().map(|pad| &pad.names[1]).collect::<Vec<_>>(),
            "touched": touched.map(|pad| &pad.names[1]).collect::<Vec<_>>(),
        })
    }
}
