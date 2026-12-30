//! The timer 555: NE555 (TI SLFS022) and its CMOS version LMC555 (TI SNAS558).
//!
//! Its three resistors, the discharge transistor and the output are in the circuit, so CONT can
//! be moved from outside. The two comparators and the flip-flop are logic.

use super::opamp::{between, channel, input, substrate};
use super::watch::{Alarm, Way};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::Ps;
use solver::{Diode, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "timer555" => boxed(Timer {
            spec: spec.clone(),
            ..Timer::default()
        }),
        _ => None,
    }
}

/// From a crossing to the output: 0.1 us, the order of the propagation delay in the data sheets.
const DELAY: Ps = 100_000;
/// Below this RESET stops the timer, whatever the supply (typical value of both).
const RESET: f64 = 0.7;
/// Gate of the discharge transistor. Own choice.
const THRESHOLD: f64 = 1.0;

const LOOK: u32 = 0;
const FIRST: u32 = 1;
const SWITCH: u32 = 2;

#[derive(Default)]
struct Timer {
    spec: Spec,
    name: String,
    plus: NodeId,
    ground: NodeId,
    trigger: NodeId,
    threshold: NodeId,
    reset: NodeId,
    control: NodeId,
    /// Half of the control voltage.
    half: NodeId,
    reset_open: bool,
    open: Vec<&'static str>,
    idle: ElId,
    high: ElId,
    low: ElId,
    gate: ElId,
    on: bool,
    /// The flip-flop, and what the output shows.
    set: bool,
    shown: Option<bool>,
    pending: bool,
    alarm: Alarm,
    /// The way to the next threshold, and that of RESET.
    ways: [Way; 2],
}

impl Timer {
    /// What the comparators make of the flip-flop.
    fn wanted(&self, context: &Context) -> bool {
        if !self.on || !self.reset_open && context.volts(self.reset) - context.volts(self.ground) < RESET {
            false
        } else if context.volts(self.trigger) < context.volts(self.half) {
            // The trigger wins over the threshold.
            true
        } else {
            self.set && context.volts(self.threshold) <= context.volts(self.control)
        }
    }

    fn look(&mut self, context: &mut Context) {
        let supply = context.volts(self.plus) - context.volts(self.ground);
        let on = supply >= if self.on { 0.7 } else { 0.8 } * self.spec.num("min", 4.5);
        if on != self.on {
            self.on = on;
            let amps = if on {
                between(&self.spec.points("iq"), supply)
            } else {
                0.0
            };
            // The three resistors take their part.
            let divider = supply / (3.0 * self.spec.num("r", 5e3));
            context.load(self.idle, (amps - divider).max(0.0), supply);
        }
        let wanted = self.wanted(context);
        if !self.pending && self.shown != self.on.then_some(wanted) {
            self.pending = true;
            context.timer(SWITCH, DELAY);
        }
        if !self.on || self.pending {
            return;
        }
        let difference = if self.set {
            context.volts(self.threshold) - context.volts(self.control)
        } else {
            context.volts(self.trigger) - context.volts(self.half)
        };
        let mut wait = self.ways[0].next(context.t, difference, DELAY / 2);
        if self.reset != self.plus && !self.reset_open {
            let reset = context.volts(self.reset) - context.volts(self.ground);
            wait = wait.min(self.ways[1].next(context.t, reset - RESET, DELAY));
        }
        self.alarm.set(context, LOOK, wait);
    }

    fn switch(&mut self, context: &mut Context) {
        self.pending = false;
        self.set = self.wanted(context);
        let shown = self.on.then_some(self.set);
        if shown != self.shown {
            self.shown = shown;
            let when = |on: bool, ohms: f64| if on { ohms } else { f64::INFINITY };
            context.resistance(self.high, when(shown == Some(true), 10e-3));
            context.resistance(self.low, when(shown == Some(false), self.spec.num("rlow", 13.0)));
            let open = THRESHOLD + self.drive();
            context.voltage(self.gate, if shown == Some(false) { open } else { 0.0 });
        }
        self.ways[0].turn(context.t);
    }

    /// The gate drive that joins the resistance of the discharge transistor and its most current.
    fn drive(&self) -> f64 {
        2.0 * self.spec.num("sink", 0.2) * self.spec.num("rdis", 10.0)
    }
}

impl Device for Timer {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        let source = self.spec.source.clone();
        self.plus = build.pin("VCC|VDD|V+|VS");
        self.ground = build.pin("GND|VSS");
        self.trigger = build.pin("TRIG|TRIGGER|TR|TRI");
        self.threshold = build.pin("THRES|THR|THRESHOLD|TH");
        self.control = build.pin("CONT|CTRL|CONTROL|CV|CTL|VC");
        self.reset = build.pin("RESET|RST|R|RES");
        let discharge = build.pin("DISCH|DIS|DISCHARGE|DC");
        let out = build.pin("OUT|Q|OUTPUT");
        self.half = build.fresh();
        let (plus, ground) = (self.plus, self.ground);
        let (least, most) = (self.spec.num("min", 4.5), self.spec.num("max", 16.0));
        build.power(plus, ground, least, most, source.clone());
        let resistor = |build: &mut Build, a, b, ohms| build.add(ElementDef::Resistor { a, b, ohms });
        let third = self.spec.num("r", 5e3);
        resistor(build, plus, self.control, third);
        resistor(build, self.control, self.half, third);
        resistor(build, self.half, ground, third);
        self.idle = resistor(build, plus, ground, f64::INFINITY);

        let wired = |build: &Build, node: NodeId| build.design.nodes[node].pins > 1;
        for (name, node) in [("TRIG", self.trigger), ("THRES", self.threshold)] {
            input(build, name, node, (plus, ground), 1e11, Some(0.3), &source);
            if !wired(build, node) {
                self.open.push(name);
            }
        }
        input(build, "RESET", self.reset, (plus, ground), 1e6, Some(0.3), &source);
        self.reset_open = !wired(build, self.reset);
        if self.reset_open {
            self.open.push("RESET");
        }

        // The upper half loses voltage in its transistors, the lower one in its resistance.
        let points = self.spec.points("high");
        let above = if points.is_empty() {
            out
        } else {
            let node = build.fresh();
            let (saturation, emission, series) = super::basic::fit(&points, 2.0);
            build.add(ElementDef::Diode {
                anode: node,
                cathode: out,
                model: Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: None,
                },
            });
            node
        };
        let rhigh = self.spec.num("rhigh", 0.0);
        let switched = if rhigh > 0.0 {
            let node = build.fresh();
            resistor(build, node, above, rhigh);
            node
        } else {
            above
        };
        self.high = resistor(build, plus, switched, f64::INFINITY);
        self.low = resistor(build, out, ground, f64::INFINITY);
        let gate_node = build.fresh();
        self.gate = build.add(ElementDef::Voltage {
            plus: gate_node,
            minus: ground,
            volts: 0.0,
        });
        let model = channel(
            Polarity::N,
            THRESHOLD,
            self.spec.num("sink", 0.2),
            self.drive(),
            substrate(),
        );
        let element = build.add(ElementDef::Mosfet {
            drain: discharge,
            gate: gate_node,
            source: ground,
            model,
        });
        let limits = [
            (self.high, "output (high)", "i"),
            (self.low, "output (low)", "i"),
            (element, "discharge transistor", "idis"),
        ];
        for (element, what, amps) in limits {
            build.limit(
                element,
                what,
                Limit {
                    amps: self.spec.num(amps, 0.2),
                    source: source.clone(),
                    ..Limit::default()
                },
            );
        }
        build.timer(FIRST, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            LOOK if !self.alarm.rings(context.t) => return,
            LOOK => {}
            FIRST => {
                for name in &self.open {
                    let why = if *name == "RESET" {
                        "tie it to the supply, or noise may stop the timer; taken as high"
                    } else {
                        "the timer waits for its voltage"
                    };
                    context.note(
                        Severity::Warning,
                        "input-open",
                        format!("{name} of {} is not connected: {why}; {}", self.name, self.spec.source),
                    );
                }
            }
            _ => self.switch(context),
        }
        self.look(context);
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "timer555",
            "on": self.on,
            "out": self.shown == Some(true),
            "control": seen.volts(self.control) - seen.volts(self.ground),
        })
    }
}
