//! The adjustable shunt regulator TL431 (TI SLVS543): it takes as much current from its cathode
//! as it needs to hold REF at 2.495 V.

use super::opamp::substrate;
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "tl431" => boxed(Shunt {
            spec: spec.clone(),
            ..Shunt::default()
        }),
        _ => None,
    }
}

/// The reference voltage is measured at this current, and there the dynamic impedance is 0.22 ohm.
/// Both together give the curve: a square law with 1 / impedance as its slope.
const MEASURED: f64 = 10e-3;
const IMPEDANCE: f64 = 0.22;
/// Own choice: any threshold will do, for the reference is subtracted.
const THRESHOLD: f64 = 1.0;
const EVERY: Ps = 5 * MS;
/// Looks in a row with too little current before it is told. Own choice.
const LOOKS: u32 = 5;

#[derive(Default)]
struct Shunt {
    spec: Spec,
    name: String,
    anode: NodeId,
    cathode: NodeId,
    element: ElId,
    reference_open: bool,
    started: bool,
    starved: u32,
}

impl Device for Shunt {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        let source = self.spec.source.clone();
        self.anode = build.pin("A|ANODE");
        self.cathode = build.pin("K|C|CATHODE");
        let reference = build.pin("REF|R|ADJ");
        self.reference_open = build.design.nodes[reference].pins <= 1;
        let (anode, cathode) = (self.anode, self.cathode);
        let volts = self.spec.num("v", 2.495);
        let (gate, drain) = (build.fresh(), build.fresh());
        let drive = 2.0 * MEASURED * IMPEDANCE;
        build.add(ElementDef::Regulated {
            output: gate,
            reference,
            supply: anode,
            volts: THRESHOLD + drive - volts,
        });
        // The chip feeds itself from the cathode: it cannot pull it below about 1.8 V.
        build.add(ElementDef::Diode {
            anode: cathode,
            cathode: drain,
            model: Diode {
                saturation: 1e-3 / (1.75f64 / 0.025865).exp(),
                emission: 1.0,
                series: 0.0,
                breakdown: None,
            },
        });
        self.element = build.add(ElementDef::Mosfet {
            drain,
            gate,
            source: anode,
            model: Mosfet {
                polarity: Polarity::N,
                threshold: THRESHOLD,
                transconductance: 1.0 / (IMPEDANCE * drive),
                modulation: 0.0,
                body: Diode {
                    saturation: 1e-30,
                    emission: 100.0,
                    series: 0.0,
                    breakdown: None,
                },
            },
        });
        build.add(ElementDef::Diode {
            anode,
            cathode,
            model: substrate(),
        });
        // The current into REF.
        let input = build.add(ElementDef::Resistor {
            a: reference,
            b: anode,
            ohms: volts / self.spec.num("iref", 2e-6),
        });
        let off = build.add(ElementDef::Resistor {
            a: cathode,
            b: anode,
            ohms: 36.0 / 0.1e-6,
        });
        let limits = [
            (self.element, "cathode", self.spec.num("i", 0.1), 0.0),
            (off, "cathode", 0.0, self.spec.num("max", 36.0)),
        ];
        for (element, what, amps, volts) in limits {
            build.limit(
                element,
                what,
                Limit {
                    amps,
                    volts,
                    source: source.clone(),
                    ..Limit::default()
                },
            );
        }
        // More than 10 mA into REF would destroy it; it is a diode's drop above the reference then.
        build.limit(
            input,
            "REF pin",
            Limit {
                volts: 4.0,
                source,
                ..Limit::default()
            },
        );
        build.timer(0, 0);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if !std::mem::replace(&mut self.started, true) && self.reference_open {
            context.note(
                Severity::Warning,
                "input-open",
                format!(
                    "REF of {} is not connected: it goes to the cathode or to a divider; {}",
                    self.name, self.spec.source
                ),
            );
        }
        // It regulates, but on less current than it needs for that.
        let amps = context.amps(self.element);
        let least = self.spec.num("imin", 1e-3);
        self.starved = if amps > 20e-6 && amps < 0.98 * least {
            self.starved + 1
        } else {
            0
        };
        if self.starved == LOOKS {
            context.note(
                Severity::Warning,
                "low-current",
                format!(
                    "{} regulates with only {:.2} mA at its cathode, it needs {:.0} mA: the resistor before it is too large for the load; {}",
                    self.name,
                    amps * 1e3,
                    least * 1e3,
                    self.spec.source
                ),
            );
        }
        if self.starved <= LOOKS {
            context.timer(0, EVERY);
        }
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "reference",
            "volts": seen.volts(self.cathode) - seen.volts(self.anode),
            "amps": seen.amps(self.element),
        })
    }
}
