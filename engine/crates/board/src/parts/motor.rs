//! A brushed DC motor: winding resistance and inductance, back-EMF, inertia and a constant
//! friction torque.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, US};
use std::f64::consts::TAU;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "dcmotor" => boxed(Motor::new(spec)),
        _ => None,
    }
}

/// The step of the mechanics.
const TICK: Ps = MS;
/// After a change of its voltage the current is read again after this time, and then after twice
/// as long each time: it bends within a few time constants of the winding.
const SOON: Ps = 50 * US;
const STEPS: u32 = 4;
/// A smaller change of the voltage is no switching edge.
const EDGE: f64 = 0.5;
/// Iron losses, across the inductance: the current of an opened winding has somewhere to go.
const LOSS_OHMS: f64 = 1e3;

struct Motor {
    pins: (NodeId, NodeId),
    ohms: f64,
    henries: f64,
    /// Volt seconds per radian, the same number as newton metres per ampere.
    constant: f64,
    inertia: f64,
    /// Newton metres of friction, and what hangs on the shaft.
    friction: f64,
    load: f64,
    blocked: bool,
    /// Radians per second, positive when `+` is the positive pin.
    speed: f64,
    /// Radians turned since the start, and the parts that asked to be told of them.
    angle: f64,
    watchers: Vec<String>,
    coil: ElId,
    emf: ElId,
    emf_volts: f64,
    /// Current and time of the last reading, and the charge since the last tick.
    amps: f64,
    at: Ps,
    charge: f64,
    /// Voltage at the last change, to tell a switching edge from the drift of a transient.
    volts: f64,
    /// Number of the latest edge, and readings that followed it.
    change: u32,
    looks: u32,
}

impl Motor {
    fn new(spec: &Spec) -> Self {
        let volts = spec.num("v", 6.0);
        let ohms = spec.num("r", 5.0);
        let idle_amps = spec.num("i0", 0.07);
        let idle_speed = spec.num("rpm", 9000.0) * TAU / 60.0;
        let constant = (volts - idle_amps * ohms) / idle_speed;
        Self {
            pins: (0, 0),
            ohms,
            henries: spec.num("l", 1e-3),
            constant,
            inertia: spec.num("j", 1e-6),
            friction: constant * idle_amps,
            load: spec.num("load", 0.0),
            blocked: false,
            speed: 0.0,
            angle: 0.0,
            watchers: Vec::new(),
            coil: 0,
            emf: 0,
            emf_volts: 0.0,
            amps: 0.0,
            at: 0,
            charge: 0.0,
            volts: 0.0,
            change: 0,
            looks: 0,
        }
    }

    fn read(&mut self, context: &Context) {
        let amps = context.amps(self.coil);
        self.charge += (self.amps + amps) / 2.0 * (context.t - self.at) as f64 * 1e-12;
        (self.amps, self.at) = (amps, context.t);
    }

    fn turn(&mut self, context: &mut Context) {
        let seconds = TICK as f64 * 1e-12;
        let before = self.speed;
        let pushed = self.speed + self.constant * std::mem::take(&mut self.charge) / self.inertia;
        // Friction and load only ever slow it down.
        let slowed = (self.friction + self.load) * seconds / self.inertia;
        self.speed = if self.blocked || pushed.abs() <= slowed {
            0.0
        } else {
            pushed - slowed * pushed.signum()
        };
        self.angle += (before + self.speed) / 2.0 * seconds;
        if before != 0.0 || self.speed != 0.0 {
            for part in &self.watchers {
                context.tell(part, "shaft", json!([self.angle, self.speed]));
            }
        }
        let volts = self.constant * self.speed;
        if (volts - self.emf_volts).abs() > 0.001 || (volts == 0.0 && self.emf_volts != 0.0) {
            self.emf_volts = volts;
            context.voltage(self.emf, volts);
        }
    }
}

impl Device for Motor {
    fn build(&mut self, build: &mut Build) {
        self.pins = (build.pin("+|1|A"), build.pin("-|2|B"));
        let (after_coil, after_winding) = (build.fresh(), build.fresh());
        self.coil = build.add(ElementDef::Coil {
            a: self.pins.0,
            b: after_coil,
            henries: self.henries,
        });
        build.add(ElementDef::Resistor {
            a: self.pins.0,
            b: after_coil,
            ohms: LOSS_OHMS,
        });
        build.add(ElementDef::Resistor {
            a: after_coil,
            b: after_winding,
            ohms: self.ohms,
        });
        self.emf = build.add(ElementDef::Voltage {
            plus: after_winding,
            minus: self.pins.1,
            volts: 0.0,
        });
        build.timer(0, TICK);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.read(context);
        let volts = context.volts(self.pins.0) - context.volts(self.pins.1);
        if (volts - std::mem::replace(&mut self.volts, volts)).abs() > EDGE {
            self.change = self.change.wrapping_add(1).max(1);
            self.looks = 0;
            context.timer(self.change, SOON);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == 0 {
            self.read(context);
            self.turn(context);
            context.timer(0, TICK);
        } else if id == self.change {
            self.read(context);
            self.looks += 1;
            if self.looks < STEPS {
                context.timer(id, SOON << self.looks);
            }
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("block", _) => self.blocked = value != &json!(false),
            // Newton metres that hold the shaft back.
            ("load", Some(torque)) => self.load = torque.max(0.0),
            // A sensor on the shaft, by its reference.
            ("watch", _) if value.is_string() => self.watchers.extend(value.as_str().map(String::from)),
            _ => return Err(format!("understands block and load with a number, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "dcmotor",
            "rpm": self.speed * 60.0 / TAU,
            "amps": seen.amps(self.coil),
            "blocked": self.blocked,
        })
    }
}
