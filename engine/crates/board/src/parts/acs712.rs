//! ACS712 current sensor (Allegro ACS712 data sheet): the current flows through a path of
//! 1.2 milliohm, and the output is half the supply plus the sensitivity times the current.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "acs712" => boxed(Acs712 {
            spec: spec.clone(),
            name: String::new(),
            supply: 0,
            ground: 0,
            path: 0,
            output: 0,
            current: 0,
            volts: 0.0,
            amps: 0.0,
            told: false,
        }),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

struct Acs712 {
    spec: Spec,
    name: String,
    supply: NodeId,
    ground: NodeId,
    /// The primary conductor.
    path: ElId,
    output: ElId,
    current: ElId,
    /// What the output is set to, and the current it stands for.
    volts: f64,
    amps: f64,
    told: bool,
}

impl Acs712 {
    fn look(&mut self, context: &mut Context) {
        let vcc = context.volts(self.supply) - context.volts(self.ground);
        self.amps = context.amps(self.path);
        // Specified from 4.5 V, where the supply check speaks; off only well below that.
        let on = vcc >= 4.0;
        context.load(self.current, if on { 10e-3 } else { 0.0 }, vcc);
        let range = self.spec.num("range", 5.0);
        if on && self.amps.abs() > range && !self.told {
            self.told = true;
            let message = format!(
                "{:.2} A through {}, which measures up to {range} A either way; {}",
                self.amps, self.name, self.spec.source
            );
            context.note(Severity::Warning, "current-range", message);
        }
        // Zero and sensitivity follow the supply (ratiometric), the latter from its value at 5 V.
        let sensitivity = self.spec.num("sensitivity", 0.185) * vcc / 5.0;
        let volts = if on {
            (vcc / 2.0 + sensitivity * self.amps).clamp(0.0, vcc)
        } else {
            0.0
        };
        if (volts - self.volts).abs() > 1e-5 {
            self.volts = volts;
            context.voltage(self.output, volts);
        }
    }
}

impl Device for Acs712 {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND");
        let plus = build.pin("IP+|IP1");
        let minus = build.pin("IP-|IP2");
        let out = build.pin("VIOUT|OUT|VOUT");
        build.power(self.supply, self.ground, 4.5, 5.5, self.spec.source.clone());
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.path = build.add(ElementDef::Resistor {
            a: plus,
            b: minus,
            ohms: 1.2e-3,
        });
        let inner = build.fresh();
        self.output = build.add(ElementDef::Regulated {
            output: inner,
            reference: self.ground,
            supply: self.supply,
            volts: 0.0,
        });
        // DC output resistance.
        build.add(ElementDef::Resistor {
            a: inner,
            b: out,
            ohms: 1.5,
        });
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "current", "amps": self.amps, "volts": self.volts })
    }
}
