//! A relay with two changeover contacts and a bare coil.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::time::MS;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "dpdt" => boxed(Dpdt::default()),
        _ => None,
    }
}

/// The KS2E-M-DC5 is sold as comparable to Panasonic's DS2E-M-DC5V, whose data these are:
/// 62.5 ohm, pulls in at 70 % of 5 V and drops at 10 %, within 10 ms and 5 ms; 50 milliohm a
/// contact, 2 A.
const COIL_OHMS: f64 = 62.5;
const PULLS_IN: f64 = 3.5;
const DROPS: f64 = 0.5;
const CONTACT_OHMS: f64 = 0.05;
const OPEN: f64 = f64::INFINITY;

#[derive(Default)]
struct Dpdt {
    coil: [NodeId; 2],
    /// Of each half, common to NC and common to NO.
    contacts: [[ElId; 2]; 2],
    on: bool,
}

impl Dpdt {
    /// The coil has no polarity.
    fn pulled(&self, context: &Context) -> bool {
        let volts = (context.volts(self.coil[0]) - context.volts(self.coil[1])).abs();
        volts >= if self.on { DROPS } else { PULLS_IN }
    }
}

impl Device for Dpdt {
    fn build(&mut self, build: &mut Build) {
        self.coil = [build.pin("COIL1"), build.pin("COIL2")];
        build.add(ElementDef::Resistor {
            a: self.coil[0],
            b: self.coil[1],
            ohms: COIL_OHMS,
        });
        for (half, names) in [["P1", "NC1", "NO1"], ["P2", "NC2", "NO2"]].into_iter().enumerate() {
            let [common, closed, open] = names.map(|name| build.pin(name));
            for (k, (end, ohms)) in [(closed, CONTACT_OHMS), (open, OPEN)].into_iter().enumerate() {
                self.contacts[half][k] = build.add(ElementDef::Resistor {
                    a: common,
                    b: end,
                    ohms,
                });
                build.limit(
                    self.contacts[half][k],
                    "contact",
                    Limit {
                        amps: 2.0,
                        source: "Panasonic DS2E data sheet, a relay of the same kind".into(),
                        ..Limit::default()
                    },
                );
            }
        }
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let wanted = self.pulled(context);
        if wanted != self.on {
            context.timer(0, if wanted { 10 * MS } else { 5 * MS });
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let on = self.pulled(context);
        if on == self.on {
            return;
        }
        self.on = on;
        for [closed, open] in self.contacts {
            context.resistance(closed, if on { OPEN } else { CONTACT_OHMS });
            context.resistance(open, if on { CONTACT_OHMS } else { OPEN });
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "dpdt", "on": self.on })
    }
}
