//! Hobby servo: the length of a pulse is the angle it turns to.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "servo" => boxed(Servo {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            input: 0,
            current: 0,
            high: false,
            rose: 0,
            wanted: 90.0,
            angle: 90.0,
            moving: false,
            driven: false,
        }),
        _ => None,
    }
}

const STEP: Ps = 10 * MS;

struct Servo {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    input: NodeId,
    current: ElId,
    high: bool,
    rose: Ps,
    wanted: f64,
    angle: f64,
    moving: bool,
    /// Has had a pulse.
    driven: bool,
}

impl Servo {
    fn volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn powered(&self, context: &Context) -> bool {
        self.volts(context) >= self.spec.num("works", 3.5)
    }

    fn draw(&self, context: &mut Context) {
        let volts = self.volts(context);
        let amps = match (self.powered(context), self.moving) {
            (false, _) => 0.0,
            (_, true) => self.spec.num("run", 0.25),
            (_, false) => self.spec.num("idle", 8e-3),
        };
        context.load(self.current, amps, volts);
    }

    fn pulse(&mut self, context: &mut Context, seconds: f64) {
        let (shortest, longest) = (self.spec.num("shortest", 0.5e-3), self.spec.num("longest", 2.4e-3));
        // Outside of what it can turn to it stands at its end; much longer is no pulse for it.
        if !(0.5 * shortest..2.0 * longest).contains(&seconds) {
            return;
        }
        self.driven = true;
        self.wanted = ((seconds - shortest) / (longest - shortest) * 180.0).clamp(0.0, 180.0);
        // 10 us of dead band are a little less than one degree.
        if (self.wanted - self.angle).abs() > 1.0 && !self.moving {
            self.moving = true;
            self.draw(context);
            context.timer(0, STEP);
        }
    }
}

impl Device for Servo {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|V+|+|VDD|2");
        self.ground = build.pin("GND|-|3");
        self.input = build.pin("PWM|SIG|SIGNAL|S|1");
        let (min, max) = (self.spec.num("min", 4.0), self.spec.num("max", 7.2));
        build.power(self.supply, self.ground, min, max, self.spec.source.clone());
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        build.timer(1, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node != self.input {
            self.draw(context);
            return;
        }
        // Takes the signal of a 3.3 V chip as well as that of a 5 V one.
        let high = context.volts(self.input) - context.volts(self.ground) > 1.5;
        if high == self.high {
            return;
        }
        self.high = high;
        if high {
            self.rose = context.t;
        } else if self.powered(context) {
            self.pulse(context, (context.t - self.rose) as f64 * 1e-12);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == 0 {
            if self.powered(context) {
                let most = self.spec.num("speed", 600.0) * STEP as f64 * 1e-12;
                self.angle += (self.wanted - self.angle).clamp(-most, most);
                self.moving = (self.wanted - self.angle).abs() > 0.1;
            } else {
                self.moving = false;
            }
            if self.moving {
                context.timer(0, STEP);
            }
        }
        self.draw(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "servo", "angle": self.angle, "driven": self.driven })
    }
}
