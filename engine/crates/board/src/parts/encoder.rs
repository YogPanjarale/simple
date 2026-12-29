//! Rotary encoder with a push button.

use super::basic::OPEN;
use super::{Spec, boxed};
use crate::design::Part;
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "encoder" => boxed(Encoder::default()),
        _ => None,
    }
}

/// One of the four contact changes of a detent, turned by hand.
const QUARTER: Ps = 3 * MS;
const CLOSED: f64 = 0.05;

#[derive(Default)]
struct Encoder {
    a: ElId,
    b: ElId,
    button: Option<ElId>,
    pressed: bool,
    /// Detents still to go.
    steps: i64,
    phase: usize,
    position: i64,
    turning: bool,
}

fn contact(build: &mut Build, first: &str, second: &str) -> ElId {
    let (a, b) = (build.pin(first), build.pin(second));
    build.add(ElementDef::Resistor { a, b, ohms: OPEN })
}

impl Device for Encoder {
    fn build(&mut self, build: &mut Build) {
        self.a = contact(build, "A", "C|COM");
        self.b = contact(build, "B", "C|COM");
        if build.has("S1|SW1|D") {
            self.button = Some(contact(build, "S1|SW1|D", "S2|SW2|E"));
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if self.steps == 0 {
            self.turning = false;
            return;
        }
        let clockwise = self.steps > 0;
        self.phase = (self.phase + if clockwise { 1 } else { 3 }) % 4;
        // A leads B when turned clockwise.
        let (a, b) = [(false, false), (true, false), (true, true), (false, true)][self.phase];
        for (element, closed) in [(self.a, a), (self.b, b)] {
            context.resistance(element, if closed { CLOSED } else { OPEN });
        }
        if self.phase == 0 {
            self.position += self.steps.signum();
            self.steps -= self.steps.signum();
        }
        context.timer(0, QUARTER);
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "turn" => {
                self.steps += value.as_i64().ok_or("turn needs a whole number of detents")?;
                if !self.turning {
                    self.turning = true;
                    context.timer(0, MS);
                }
            }
            "press" | "release" => {
                let button = self.button.ok_or("this encoder has no button")?;
                self.pressed = name == "press";
                context.resistance(button, if self.pressed { CLOSED } else { OPEN });
            }
            _ => return Err(format!("understands turn, press and release, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "encoder", "at": self.position, "pressed": self.pressed })
    }
}
