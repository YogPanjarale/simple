//! HC-SR04: answers a trigger pulse with a pulse as long as its sound was under way.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "sonar" => boxed(Sonar {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            trigger: 0,
            echo: PushPull::default(),
            distance: spec.num("cm", 100.0),
            high: false,
            rose: 0,
            busy: false,
        }),
        _ => None,
    }
}

const START: u32 = 0;
const END: u32 = 1;

/// Eight waves of 40 kHz go out before the echo pin rises, and a little more. As in the old model.
const BURST: Ps = 450 * US;
/// How long the echo pin stays high when nothing comes back.
const NOTHING: Ps = 38_000 * US;

struct Sonar {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    trigger: NodeId,
    echo: PushPull,
    distance: f64,
    high: bool,
    rose: Ps,
    /// Listens for its echo and takes no trigger.
    busy: bool,
}

impl Device for Sonar {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|1");
        self.trigger = build.pin("TRIG|TRIGGER|2");
        let echo = build.pin("ECHO|3");
        self.ground = build.pin("GND|4");
        let (min, max) = (self.spec.num("min", 4.5), self.spec.num("max", 5.5));
        build.power(self.supply, self.ground, min, max, self.spec.source.clone());
        // 15 mA at 5 V in the data sheet.
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: 5.0 / 15e-3,
        });
        self.echo = PushPull::new(build, echo, self.supply);
        build.timer(END, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node != self.trigger {
            return;
        }
        let high = context.volts(self.trigger) - context.volts(self.ground) > 1.5;
        if high == self.high {
            return;
        }
        self.high = high;
        let powered = context.volts(self.supply) - context.volts(self.ground) >= self.spec.num("works", 4.0);
        if high {
            self.rose = context.t;
        } else if context.t - self.rose >= 10 * US && !self.busy && powered {
            self.busy = true;
            context.timer(START, BURST);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        self.echo.drive(context, Some(id == START));
        self.busy = id == START;
        if id == START {
            // There and back at 343 m/s.
            let there_and_back = 2.0 * self.distance / 34_300.0;
            let heard = (2.0..=400.0).contains(&self.distance);
            context.timer(END, if heard { (there_and_back * 1e12) as Ps } else { NOTHING });
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("distance", Some(distance)) => self.distance = distance,
            _ => return Err(format!("understands distance in cm, not {name:?}")),
        }
        Ok(())
    }

    /// What an HC-SR04 hears an echo from (user guide).
    fn controls(&self) -> Vec<Control> {
        vec![Control::new(
            "distance",
            "distance",
            (2.0, 400.0),
            1.0,
            "cm",
            self.distance,
        )]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "sonar", "distance": self.distance })
    }
}
