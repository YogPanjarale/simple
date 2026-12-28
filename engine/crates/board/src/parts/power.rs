//! Fixed linear regulators, including enable and input headroom.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::MS;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ldo" => boxed(Regulator {
            spec: spec.clone(),
            input: 0,
            output: 0,
            ground: 0,
            enable: None,
            source: 0,
            series: 0,
            quiescent: 0,
            dropout: (0.0, 0.0),
            target: 0.0,
            on: false,
        }),
        _ => None,
    }
}

struct Regulator {
    spec: Spec,
    input: NodeId,
    output: NodeId,
    ground: NodeId,
    enable: Option<NodeId>,
    source: ElId,
    series: ElId,
    quiescent: ElId,
    dropout: (f64, f64),
    target: f64,
    on: bool,
}

impl Regulator {
    fn update(&mut self, context: &mut Context) {
        let input = context.volts(self.input) - context.volts(self.ground);
        let enabled = self
            .enable
            .is_none_or(|pin| context.volts(pin) - context.volts(self.ground) >= self.spec.num("en", 1.4));
        self.on = input > 0.0 && enabled;
        self.target = if self.on {
            self.spec.num("v", 0.0).min((input - self.dropout.0).max(0.0))
        } else {
            0.0
        };
        context.voltage(self.source, self.target);
        context.resistance(
            self.series,
            if self.on {
                self.spec.num("rout", 0.02) + self.dropout.1
            } else {
                f64::INFINITY
            },
        );
        context.current(self.quiescent, if self.on { self.spec.num("iq", 100e-6) } else { 0.0 });
        context.timer(0, MS);
    }
}

impl Device for Regulator {
    fn build(&mut self, build: &mut Build) {
        self.input = build.pin("VIN|VI|IN|INPUT|VCC");
        self.ground = build.pin("GND|VSS");
        self.output = build.pin("VOUT|VO|OUT|OUTPUT");
        self.enable = build.try_pin("EN|CE|SHDN");
        let points = self.spec.points("drop");
        self.dropout = match points.as_slice() {
            [(volts, amps)] if *volts > 0.6 => (volts * 0.8, volts * 0.2 / amps),
            [(volts, amps)] => (0.0, volts / amps),
            [(v1, i1), .., (v2, i2)] => {
                let resistance = (v2 - v1) / (i2 - i1);
                (v1 - resistance * i1, resistance)
            }
            _ => (0.0, 0.0),
        };
        let internal = build.fresh();
        self.source = build.add(ElementDef::Voltage {
            plus: internal,
            minus: self.ground,
            volts: 0.0,
        });
        self.series = build.add(ElementDef::Resistor {
            a: internal,
            b: self.output,
            ohms: f64::INFINITY,
        });
        self.quiescent = build.add(ElementDef::Current {
            from: self.input,
            to: self.ground,
            amps: 0.0,
        });
        build.timer(0, 0);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.update(context);
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "regulator",
            "on": self.on,
            "amps": seen.amps(self.series),
            "volts": self.target,
        })
    }
}
