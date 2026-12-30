//! Level translators with two supplies that find the direction themselves: TXS0108E (TI
//! SCES642) and TXB0104 (TI SCES650). Small models: the edge accelerators ("one-shots") are
//! left out, so only the pass transistor, pull-ups and keepers of the data sheets remain.
//!
//! TXS0108E: an N channel pass transistor per channel with a pull-up on each side, 4 kohm
//! while the line is high and 40 kohm while it is low. For open-drain and push-pull lines.
//! TXB0104: both sides are driven through 4 kohm to the level that was last forced on either
//! side. An external driver overrides that; pull-ups weaker than the data sheet's 50 kohm
//! fight it, so it is no part for I2C.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "translator" => boxed(Translator {
            spec: spec.clone(),
            ..Translator::default()
        }),
        _ => None,
    }
}

const PULL_HIGH: f64 = 4e3;
const PULL_LOW: f64 = 40e3;
const KEEPER: f64 = 4e3;

#[derive(Default)]
struct Side {
    node: NodeId,
    /// Towards its own supply and, on the TXB, towards ground.
    high: ElId,
    low: ElId,
    seen: bool,
}

struct Channel {
    sides: [Side; 2],
    /// In series with the pass transistor of the TXS, so that OE can open it.
    switch: ElId,
    state: bool,
}

#[derive(Default)]
struct Translator {
    spec: Spec,
    supplies: [NodeId; 2],
    ground: NodeId,
    enable: NodeId,
    open_enable: bool,
    /// Gate of the pass transistors: towards VCCA and towards ground.
    gate: [ElId; 2],
    channels: Vec<Channel>,
    name: String,
}

impl Translator {
    fn pass(&self) -> bool {
        self.spec.num("pass", 0.0) != 0.0
    }

    fn volts(&self, context: &Context, node: NodeId) -> f64 {
        context.volts(node) - context.volts(self.ground)
    }

    fn look(&mut self, context: &mut Context) {
        let supply = self.supplies.map(|node| self.volts(context, node));
        let pass = self.pass();
        // OE is measured against VCCA.
        let on = supply[0] >= 0.9 * self.spec.num("amin", 1.2)
            && supply[1] >= 0.9 * 1.65
            && !self.open_enable
            && self.volts(context, self.enable) > 0.5 * supply[0];
        if pass {
            context.resistance(self.gate[0], if on { 1e3 } else { f64::INFINITY });
            context.resistance(self.gate[1], if on { f64::INFINITY } else { 1e3 });
        }
        let ground = self.ground;
        for channel in &mut self.channels {
            for (side, supply) in channel.sides.iter_mut().zip(supply) {
                let volts = context.volts(side.node) - context.volts(ground);
                // Between VIL and VIH the side stays as it was.
                let (low, high) = if pass { (0.5, 0.5) } else { (0.35, 0.65) };
                let level = on && (volts > high * supply || side.seen && volts >= low * supply);
                if level != side.seen {
                    side.seen = level;
                    channel.state = level;
                }
            }
            if pass {
                context.resistance(channel.switch, if on { 10.0 } else { f64::INFINITY });
                for side in &channel.sides {
                    let ohms = if side.seen { PULL_HIGH } else { PULL_LOW };
                    context.resistance(side.high, if on { ohms } else { f64::INFINITY });
                }
            } else {
                channel.state &= on;
                for side in &channel.sides {
                    let ohms = |drive: bool| if on && drive { KEEPER } else { f64::INFINITY };
                    context.resistance(side.high, ohms(channel.state));
                    context.resistance(side.low, ohms(!channel.state));
                }
            }
        }
    }
}

impl Device for Translator {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supplies = [build.pin("VCCA"), build.pin("VCCB")];
        self.ground = build.pin("GND");
        self.enable = build.pin("OE");
        self.open_enable = build.design.nodes[self.enable].pins <= 1;
        let (ground, supplies) = (self.ground, self.supplies);
        let amin = self.spec.num("amin", 1.2);
        build.power(supplies[0], ground, amin, 3.6, source.clone());
        build.power(supplies[1], ground, 1.65, 5.5, source.clone());
        let pass = self.pass();
        let resistor = |build: &mut Build, a, b| {
            build.add(ElementDef::Resistor {
                a,
                b,
                ohms: f64::INFINITY,
            })
        };
        let gate = pass.then(|| {
            let gate = build.fresh();
            self.gate = [resistor(build, supplies[0], gate), resistor(build, gate, ground)];
            gate
        });
        // VIL and VIH: 0.15 V and VCC - 0.2 V of the TXS at 3.3 V, 35 % and 65 % of the TXB.
        let (low, high) = if pass { (0.05, 0.9) } else { (0.35, 0.65) };
        for k in 1..=self.spec.num("ways", 4.0) as usize {
            let names = [format!("A{k}"), format!("B{k}")];
            let nodes = [build.pin(&names[0]), build.pin(&names[1])];
            let mut sides: [Side; 2] = Default::default();
            for (i, side) in sides.iter_mut().enumerate() {
                side.node = nodes[i];
                side.high = resistor(build, supplies[i], nodes[i]);
                if !pass {
                    side.low = resistor(build, nodes[i], ground);
                }
                let levels = Levels::Supply(low, high);
                build.logic(&names[i], nodes[i], supplies[i], ground, levels, source.clone());
            }
            let mut switch = 0;
            if let Some(gate) = gate {
                let inner = build.fresh();
                switch = resistor(build, nodes[0], inner);
                // Holds the inner node while the switch is open.
                build.leak(inner, ground);
                let (saturation, emission, series) = super::basic::fit(&[(0.55, 3e-4), (0.65, 3e-3), (0.95, 0.3)], 1.3);
                build.add(ElementDef::Mosfet {
                    drain: nodes[1],
                    gate,
                    source: inner,
                    // Assumed: opens at 0.7 V, about 20 ohm at VCCA = 3.3 V.
                    model: Mosfet {
                        polarity: Polarity::N,
                        threshold: 0.7,
                        transconductance: 0.02,
                        modulation: 0.01,
                        body: Diode {
                            saturation,
                            emission,
                            series,
                            breakdown: None,
                        },
                    },
                });
            }
            self.channels.push(Channel {
                sides,
                switch,
                state: false,
            });
        }
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if self.open_enable {
            let message = format!(
                "OE of {} is not connected: tie it to VCCA, or to a pin that can; the translator stays off",
                self.name
            );
            context.note(Severity::Warning, "input-open", message);
        }
        let [a, b] = self.supplies.map(|node| self.volts(context, node));
        if a > b + 0.1 && b > 1.0 {
            let message = format!(
                "VCCA of {} is at {a:.2} V, above VCCB at {b:.2} V: the lower supply belongs on the A side; {}",
                self.name, self.spec.source
            );
            context.note(Severity::Error, "supply-high", message);
        }
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let high: Vec<bool> = self.channels.iter().map(|channel| channel.sides[0].seen).collect();
        json!({ "kind": "translator", "high": high })
    }
}
