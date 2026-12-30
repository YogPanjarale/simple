//! Ideal logic of a diagram: gates, a multiplexer, D flip-flops and a clock.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::Ps;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    let op = match spec.kind.as_str() {
        "clock" => return boxed(Clock::new(spec)),
        "gate" => match spec.text("op", "") {
            "not" => Op::Not,
            "and" => Op::And,
            "or" => Op::Or,
            "nand" => Op::Nand,
            "nor" => Op::Nor,
            "xor" => Op::Xor,
            "xnor" => Op::Xnor,
            "mux" => Op::Mux,
            other => return Some(Err(format!("no gate called {other:?}"))),
        },
        "flipflop" => Op::Flipflop,
        _ => return None,
    };
    boxed(Gate {
        op,
        supply: 0,
        ground: 0,
        inputs: Vec::new(),
        outputs: Vec::new(),
        clock: false,
        held: false,
        shown: None,
    })
}

/// From a change at an input to the output; the order of a fast logic family.
const DELAY: Ps = 10_000;

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Not,
    And,
    Or,
    Nand,
    Nor,
    Xor,
    Xnor,
    Mux,
    Flipflop,
}

struct Gate {
    op: Op,
    supply: NodeId,
    ground: NodeId,
    /// In the order of the names below; a missing set or reset is not wired.
    inputs: Vec<Option<NodeId>>,
    outputs: Vec<PushPull>,
    /// Level of the clock of a flip-flop when it was last looked at, and what it holds.
    clock: bool,
    held: bool,
    shown: Option<bool>,
}

impl Gate {
    fn powered(&self, context: &Context) -> bool {
        context.volts(self.supply) - context.volts(self.ground) >= 1.5
    }

    fn high(&self, context: &Context, input: usize) -> bool {
        let half = (context.volts(self.supply) - context.volts(self.ground)) / 2.0;
        self.inputs[input].is_some_and(|node| context.volts(node) - context.volts(self.ground) > half)
    }

    fn result(&self, context: &Context) -> bool {
        let a = self.high(context, 0);
        let b = || self.high(context, 1);
        match self.op {
            Op::Not => !a,
            Op::And => a && b(),
            Op::Or => a || b(),
            Op::Nand => !(a && b()),
            Op::Nor => !(a || b()),
            Op::Xor => a != b(),
            Op::Xnor => a == b(),
            // SEL low passes A, high passes B.
            Op::Mux => {
                if self.high(context, 2) {
                    b()
                } else {
                    a
                }
            }
            Op::Flipflop => self.held,
        }
    }
}

impl Device for Gate {
    fn build(&mut self, build: &mut Build) {
        // The parts have no supply pins of their own: the diagram gives them the rails.
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        let (inputs, outputs): (&[&str], &[&str]) = match self.op {
            Op::Not => (&["IN"], &["OUT"]),
            Op::Mux => (&["A", "B", "SEL"], &["OUT"]),
            Op::Flipflop => (&["D", "CLK", "R", "S"], &["Q", "NOTQ"]),
            _ => (&["A", "B"], &["OUT"]),
        };
        for name in inputs {
            let node = build.try_pin(name);
            // An input without a wire reads low.
            if let Some(node) = node {
                build.add(ElementDef::Resistor {
                    a: node,
                    b: self.ground,
                    ohms: 10e6,
                });
            }
            self.inputs.push(node);
        }
        for name in outputs {
            let node = build.pin(name);
            self.outputs.push(PushPull::new(build, node, self.supply));
        }
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        if self.op == Op::Flipflop {
            let clock = self.high(context, 1);
            // Set and reset do not wait for the clock, and reset wins over set.
            if self.high(context, 2) {
                self.held = false;
            } else if self.high(context, 3) {
                self.held = true;
            } else if clock && !self.clock {
                self.held = self.high(context, 0);
            }
            self.clock = clock;
        }
        context.timer(0, DELAY);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let now = self.powered(context).then(|| self.result(context));
        if now == self.shown {
            return;
        }
        self.shown = now;
        for (k, output) in self.outputs.iter().enumerate() {
            // The second output of a flip-flop is the opposite of the first.
            output.drive(context, now.map(|level| level != (k == 1)));
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "gate", "out": self.shown == Some(true) })
    }
}

/// A square wave with equal halves, low first.
struct Clock {
    half: Ps,
    hertz: f64,
    supply: NodeId,
    ground: NodeId,
    output: PushPull,
    high: bool,
}

impl Clock {
    fn new(spec: &Spec) -> Self {
        let hertz = spec.num("hertz", 10e3).clamp(1e-3, 50e6);
        Self {
            half: (0.5e12 / hertz) as Ps,
            hertz,
            supply: 0,
            ground: 0,
            output: PushPull::default(),
            high: false,
        }
    }
}

impl Device for Clock {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        let out = build.pin("CLK");
        self.output = PushPull::new(build, out, self.supply);
        build.timer(0, 0);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 1.5;
        self.output.drive(context, powered.then_some(self.high));
        self.high = !self.high;
        context.timer(0, self.half);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "clock", "hz": self.hertz })
    }
}
