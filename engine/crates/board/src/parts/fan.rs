//! A fan: a brushed DC motor with winding, back-EMF, inertia and friction.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};
use std::f64::consts::TAU;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "fan" => boxed(Fan::new(spec)),
        _ => None,
    }
}

const TICK: Ps = MS;

struct Fan {
    /// Parts it blows on, joined by `+`.
    blows: String,
    pins: (NodeId, NodeId),
    ohms: f64,
    henries: f64,
    /// Volt seconds per radian, the same number as newton metres per ampere.
    constant: f64,
    inertia: f64,
    friction: f64,
    blocked: bool,
    /// Radians per second at the rated voltage, and now.
    rated: f64,
    speed: f64,
    winding: ElId,
    emf: ElId,
    emf_volts: f64,
    /// Voltage between the pins, constant between two changes, and its integral.
    volts: f64,
    since: Ps,
    volt_seconds: f64,
    last_amps: f64,
    told: f64,
}

impl Fan {
    fn new(spec: &Spec) -> Self {
        let ohms = spec.num("r", 60.0);
        let idle_amps = spec.num("i0", 0.05);
        let rated = spec.num("rpm", 5000.0) * TAU / 60.0;
        let constant = (spec.num("v", 24.0) - idle_amps * ohms) / rated;
        Self {
            blows: spec.text("blows", "").into(),
            pins: (0, 0),
            ohms,
            henries: spec.num("l", 1.5e-3),
            constant,
            inertia: spec.num("j", 5e-7),
            friction: constant * idle_amps,
            blocked: false,
            rated,
            speed: 0.0,
            winding: 0,
            emf: 0,
            emf_volts: 0.0,
            volts: 0.0,
            since: 0,
            volt_seconds: 0.0,
            last_amps: 0.0,
            told: 0.0,
        }
    }

    fn meter(&mut self, context: &Context) {
        self.volt_seconds += self.volts * (context.t - self.since) as f64 * 1e-12;
        self.since = context.t;
        self.volts = context.volts(self.pins.0) - context.volts(self.pins.1);
    }
}

impl Device for Fan {
    fn build(&mut self, build: &mut Build) {
        self.pins = (build.pin("+|1|A"), build.pin("-|2|B"));
        let (after_coil, after_winding) = (build.fresh(), build.fresh());
        build.add(ElementDef::Coil {
            a: self.pins.0,
            b: after_coil,
            henries: self.henries,
        });
        self.winding = build.add(ElementDef::Resistor {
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
        self.meter(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.meter(context);
        let seconds = TICK as f64 * 1e-12;
        // What resistance and back-EMF leave of the voltage goes into the coil. This gives
        // the charge of the whole tick, also when PWM switches many times in it.
        let amps = context.amps(self.winding);
        let charge = (std::mem::take(&mut self.volt_seconds)
            - self.emf_volts * seconds
            - self.henries * (amps - self.last_amps))
            / self.ohms;
        self.last_amps = amps;
        let pushed = self.speed + self.constant * charge / self.inertia;
        // Friction only ever slows it down.
        let slowed = self.friction * seconds / self.inertia;
        self.speed = if self.blocked || pushed.abs() <= slowed {
            0.0
        } else {
            pushed - slowed * pushed.signum()
        };
        let volts = self.constant * self.speed;
        if (volts - self.emf_volts).abs() > 0.001 {
            self.emf_volts = volts;
            context.voltage(self.emf, volts);
        }
        let share = (self.speed / self.rated).clamp(0.0, 1.0);
        if (share - self.told).abs() > 0.01 {
            self.told = share;
            for part in self.blows.split('+').filter(|part| !part.is_empty()) {
                context.tell(part, "fan", json!(share));
            }
        }
        context.timer(0, TICK);
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "block" => self.blocked = value != &json!(false),
            _ => return Err(format!("understands block, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "fan",
            "rpm": self.speed * 60.0 / TAU,
            "blocked": self.blocked,
            "amps": seen.amps(self.winding),
        })
    }
}
