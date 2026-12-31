//! A solid state relay (CPC1020N) and what a rocket fires with it: an igniter, or the wire of a
//! continuity check.

use super::basic::{OPEN, fit};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::time::{Ps, US};
use solver::Diode;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ssr" => boxed(SolidState {
            spec: spec.clone(),
            pins: [0; 2],
            led: 0,
            load: 0,
            on: false,
            asked: None,
        }),
        // The defaults stand for no particular igniter: a project gives its own.
        "igniter" => boxed(Igniter {
            ohms: spec.num("ohm", 1.5),
            needs: spec.num("fire", 5e-3),
            burns: spec.text("wire", "") != "1",
            ends: [0; 2],
            wire: 0,
            heat: 0.0,
            broken: false,
            at: None,
        }),
        _ => None,
    }
}

/// An LED that lights a pair of MOSFETs. Only light goes across.
struct SolidState {
    spec: Spec,
    pins: [NodeId; 2],
    led: ElId,
    load: ElId,
    on: bool,
    /// The change under way.
    asked: Option<bool>,
}

impl SolidState {
    /// Lit above the current that surely activates it, dark below the one that surely does not.
    fn wanted(&self, context: &Context) -> bool {
        let amps = context.amps(self.led);
        let edge = if self.on { "drop" } else { "pull" };
        amps >= self.spec.num(edge, 2e-3)
    }
}

impl Device for SolidState {
    fn build(&mut self, build: &mut Build) {
        self.pins = [build.pin("1|A|+"), build.pin("2|K|-")];
        let [one, two] = [build.pin("3"), build.pin("4")];
        let (saturation, emission, series) = fit(&self.spec.points("f"), 1.5);
        self.led = build.add(ElementDef::Diode {
            anode: self.pins[0],
            cathode: self.pins[1],
            model: Diode {
                saturation,
                emission,
                series,
                breakdown: None,
            },
        });
        self.load = build.add(ElementDef::Resistor {
            a: one,
            b: two,
            ohms: OPEN,
        });
        let source = self.spec.source.clone();
        for (element, what, amps, volts, reverse) in [
            (self.led, "LED", self.spec.num("led", 50e-3), 5.0, true),
            (
                self.load,
                "output",
                self.spec.num("i", 1.2),
                self.spec.num("v", 30.0),
                false,
            ),
        ] {
            let source = source.clone();
            build.limit(
                element,
                what,
                Limit {
                    amps,
                    volts,
                    reverse,
                    source,
                },
            );
        }
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let wanted = self.wanted(context);
        if wanted != self.on && self.asked != Some(wanted) {
            self.asked = Some(wanted);
            let time = self.spec.num(if wanted { "ton" } else { "toff" }, 1e-3);
            context.timer(0, (time * 1e12) as Ps);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.asked = None;
        let wanted = self.wanted(context);
        if wanted != self.on {
            self.on = wanted;
            let ohms = if wanted { self.spec.num("ron", 0.25) } else { OPEN };
            context.resistance(self.load, ohms);
        }
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({ "kind": "ssr", "on": self.on, "led": seen.amps(self.led), "amps": seen.amps(self.load) })
    }
}

/// How often a hot wire is looked at.
const LOOK: Ps = 50 * US;
/// The heat leaves with this time constant; own choice, a thin bridge wire cools in milliseconds.
const COOLS: f64 = 10e-3;

/// A bridge wire. Enough heat fires it, and the wire is gone. As `wire` it is the plain wire of
/// a continuity check, which only a pull breaks.
struct Igniter {
    ohms: f64,
    /// Joule that surely fire it.
    needs: f64,
    burns: bool,
    ends: [NodeId; 2],
    wire: ElId,
    heat: f64,
    broken: bool,
    /// The last look, while it is warm.
    at: Option<Ps>,
}

impl Igniter {
    fn part(&mut self, context: &mut Context) {
        self.broken = true;
        self.at = None;
        context.resistance(self.wire, OPEN);
    }
}

impl Device for Igniter {
    fn build(&mut self, build: &mut Build) {
        self.ends = [build.pin("1"), build.pin("2")];
        self.wire = build.add(ElementDef::Resistor {
            a: self.ends[0],
            b: self.ends[1],
            ohms: self.ohms,
        });
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let volts = context.volts(self.ends[0]) - context.volts(self.ends[1]);
        // Below this it stays cool for ever.
        let warms = volts * volts / self.ohms * COOLS > self.needs / 10.0;
        if self.burns && !self.broken && self.at.is_none() && warms {
            self.at = Some(context.t);
            context.timer(0, LOOK);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let Some(from) = self.at else { return };
        let gone = (context.t - from) as f64 * 1e-12;
        let volts = context.volts(self.ends[0]) - context.volts(self.ends[1]);
        self.heat += (volts * volts / self.ohms - self.heat / COOLS) * gone;
        if self.heat >= self.needs {
            return self.part(context);
        }
        self.at = (self.heat > self.needs * 1e-3).then_some(context.t);
        if self.at.is_some() {
            context.timer(0, LOOK);
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, _value: &Value) -> Result<(), String> {
        match name {
            "pull" => self.part(context),
            "renew" => {
                (self.broken, self.heat, self.at) = (false, 0.0, None);
                context.resistance(self.wire, self.ohms);
            }
            _ => return Err(format!("understands pull and renew, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({ "kind": "igniter", "fired": self.broken && self.burns, "broken": self.broken, "amps": seen.amps(self.wire) })
    }
}
