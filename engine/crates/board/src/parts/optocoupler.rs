//! Optocouplers with a transistor output: PC817 and its relatives (Sharp PC817X, Lite-On
//! LTV-817), 4N25 and 4N35 (Vishay), SFH617A (Vishay), TLP185 and TLP291 (Toshiba).
//!
//! Only light goes across: a current from collector to base follows the current of the LED, and
//! no voltage of one side means anything to the other.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use solver::{Bipolar, Diode, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "optocoupler" => boxed(Couplers {
            spec: spec.clone(),
            channels: Vec::new(),
        }),
        _ => None,
    }
}

/// Current gain of the phototransistor, its Early voltage and the current where the gain falls.
/// Own choice; the transfer ratio is what the data sheets give, and it is met at 5 mA and 5 V.
const GAIN: f64 = 300.0;
const EARLY: f64 = 100.0;
const KNEE: f64 = 0.2;
/// Capacitances of the transistor, so that it takes about 4 us into 100 ohm at 2 mA, and longer
/// into more: 60 us or so into 10 kohm.
const BASE_EMITTER: f64 = 350e-12;
const BASE_COLLECTOR: f64 = 10e-12;
/// The current of the LED is read here.
const SHUNT: f64 = 1.0;

struct Channel {
    led: ElId,
    collector: ElId,
}

struct Couplers {
    spec: Spec,
    channels: Vec<Channel>,
}

impl Couplers {
    fn channel(
        &self,
        build: &mut Build,
        [anode, cathode, emitter, collector, base]: [NodeId; 5],
        name: &str,
    ) -> Channel {
        let spec = &self.spec;
        let source = spec.source.clone();
        let behind = build.fresh();
        let (saturation, emission, series) = super::basic::fit(&spec.points("f"), 1.5);
        let led = build.add(ElementDef::Diode {
            anode,
            cathode: behind,
            model: Diode {
                saturation,
                emission,
                series: (series - SHUNT).max(0.0),
                breakdown: None,
            },
        });
        build.add(ElementDef::Resistor {
            a: behind,
            b: cathode,
            ohms: SHUNT,
        });
        // Two followers carry the voltage of the shunt over; the resistor between them turns it
        // into a current that enters at the collector and leaves at the base.
        let [high, low] = [behind, cathode].map(|reference| (reference, build.fresh()));
        for ((reference, output), supply) in [(high, collector), (low, base)] {
            build.add(ElementDef::Regulated {
                output,
                reference,
                supply,
                volts: 0.0,
            });
        }
        // What the gain is at 5 mA and 5 V, by the equations of the transistor.
        let gain = GAIN * (1.0 + 4.3 / EARLY) / ((1.0 + (1.0 + 4.0 * 5e-3 / KNEE).sqrt()) / 2.0) + 1.0;
        build.add(ElementDef::Resistor {
            a: high.1,
            b: low.1,
            ohms: SHUNT * gain / spec.num("ctr", 1.0),
        });
        let transistor = build.add(ElementDef::Bipolar {
            collector,
            base,
            emitter,
            model: Bipolar {
                polarity: Polarity::N,
                saturation: 1e-14,
                forward_gain: GAIN,
                reverse_gain: 5.0,
                early: EARLY,
                knee: KNEE,
            },
        });
        for (b, farads) in [(emitter, BASE_EMITTER), (collector, BASE_COLLECTOR)] {
            build.add(ElementDef::Capacitor { a: base, b, farads });
        }
        let leak = build.add(ElementDef::Resistor {
            a: collector,
            b: emitter,
            ohms: 1e10,
        });
        let limits = [
            (led, "LED", spec.num("i", 50e-3), spec.num("vr", 6.0), true),
            (transistor, "phototransistor", spec.num("ic", 50e-3), 0.0, false),
            (leak, "phototransistor", 0.0, spec.num("vce", 80.0), false),
        ];
        for (element, what, amps, volts, reverse) in limits {
            build.limit(
                element,
                &format!("{what}{name}"),
                Limit {
                    amps,
                    volts,
                    reverse,
                    source: source.clone(),
                },
            );
        }
        Channel {
            led,
            collector: transistor,
        }
    }
}

impl Device for Couplers {
    fn build(&mut self, build: &mut Build) {
        let count = self.spec.num("units", 1.0) as usize;
        for number in 1..=count {
            let (prefix, name) = if count == 1 {
                (String::new(), String::new())
            } else {
                (number.to_string(), format!(" {number}"))
            };
            let [anode, cathode, emitter, collector] = [
                format!("{prefix}A|{prefix}ANODE"),
                format!("{prefix}K|{prefix}CATHODE"),
                format!("{prefix}E|{prefix}EMITTER"),
                format!("{prefix}C|{prefix}COLLECTOR"),
            ]
            .map(|names| build.pin(&names));
            let base = if build.has("B|BASE") {
                build.pin("B|BASE")
            } else {
                build.fresh()
            };
            let channel = self.channel(build, [anode, cathode, emitter, collector, base], &name);
            self.channels.push(channel);
        }
    }

    fn state(&self, seen: &Seen) -> Value {
        let amps = |element: fn(&Channel) -> ElId| -> Vec<f64> {
            self.channels
                .iter()
                .map(|channel| seen.amps(element(channel)))
                .collect()
        };
        json!({ "kind": "optocoupler", "led": amps(|channel| channel.led), "amps": amps(|channel| channel.collector) })
    }
}
