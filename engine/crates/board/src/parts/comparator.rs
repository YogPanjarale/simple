//! Comparators with open collector outputs: LM393 and LM339 (TI SLCS005, SLCS006).

use super::opamp::{MINUS, PLUS, channel, input, open_inputs, substrate, tell_open, unit_pins};
use super::watch::{Alarm, Way};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};
use solver::Polarity;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "comparator" => boxed(Comparators {
            spec: spec.clone(),
            ..Comparators::default()
        }),
        _ => None,
    }
}

/// Response time with 5 mV of overdrive.
const RESPONSE: Ps = 1_300_000;
/// Gate drive of the output transistor and its threshold. With 16 mA it leaves 150 mV at 4 mA.
const DRIVE: f64 = 1.2;
const THRESHOLD: f64 = 1.0;
/// So long an input or an output has to be wrong before it is told.
const WRONG: Ps = 50 * MS;

const LOOK: u32 = 0;
const FIRST: u32 = 1;
const SWITCH: u32 = 2;

struct Unit {
    name: String,
    out: NodeId,
    inputs: [NodeId; 2],
    gate: ElId,
    low: bool,
    /// A change is on its way to the output.
    pending: bool,
    way: Way,
    open: Vec<&'static str>,
    beyond: Option<Ps>,
    /// Since when the output is off and yet at ground, and whether it ever rose.
    down: Option<Ps>,
    rose: bool,
    told: [bool; 2],
}

#[derive(Default)]
struct Comparators {
    spec: Spec,
    name: String,
    plus: NodeId,
    minus: NodeId,
    idle: ElId,
    units: Vec<Unit>,
    on: bool,
    alarm: Alarm,
}

impl Comparators {
    fn supply(&self, context: &Context) -> f64 {
        context.volts(self.plus) - context.volts(self.minus)
    }

    /// Whether the output should pull down.
    fn wanted(&self, context: &Context, unit: &Unit) -> bool {
        let [minus, plus] = unit.inputs.map(|node| context.volts(node));
        // With both inputs beyond the range the output stays off.
        self.on && plus < minus && !self.beyond(context, plus.min(minus))
    }

    fn beyond(&self, context: &Context, lower: f64) -> bool {
        lower > context.volts(self.plus) - self.spec.num("cm", 1.5) + 0.1
    }

    fn look(&mut self, context: &mut Context) {
        let supply = self.supply(context);
        let on = supply >= if self.on { 0.7 } else { 0.8 } * self.spec.num("min", 2.0);
        if on != self.on {
            self.on = on;
            let amps = if on { self.spec.num("iq", 0.4e-3) } else { 0.0 };
            context.load(self.idle, amps, supply);
        }
        let mut units = std::mem::take(&mut self.units);
        let mut soonest = Ps::MAX;
        for (index, unit) in units.iter_mut().enumerate() {
            let [minus, plus] = unit.inputs.map(|node| context.volts(node));
            if self.wanted(context, unit) != unit.low && !unit.pending {
                unit.pending = true;
                context.timer(SWITCH + index as u32, RESPONSE);
            }
            if self.on && !unit.pending {
                soonest = soonest.min(unit.way.next(context.t, plus - minus, RESPONSE / 10));
            }
            self.judge(context, unit, supply);
        }
        // Several outputs on one wire: one that pulls it down explains the others.
        let pulled: Vec<NodeId> = units.iter().filter(|unit| unit.low).map(|unit| unit.out).collect();
        for unit in units.iter_mut().filter(|unit| pulled.contains(&unit.out)) {
            unit.down = None;
        }
        self.units = units;
        if soonest < Ps::MAX {
            self.alarm.set(context, LOOK, soonest);
        }
    }

    fn judge(&self, context: &mut Context, unit: &mut Unit, supply: f64) {
        let lower = context.volts(unit.inputs[0]).min(context.volts(unit.inputs[1]));
        if self.on && self.beyond(context, lower) && unit.open.is_empty() {
            let since = *unit.beyond.get_or_insert(context.t);
            if context.t - since >= WRONG && !std::mem::replace(&mut unit.told[0], true) {
                let most = supply - self.spec.num("cm", 1.5);
                context.note(
                    Severity::Warning,
                    "input-range",
                    format!(
                        "both inputs of {}{} are above {most:.2} V, the end of their range with a supply of {supply:.2} V: the output says nothing; {}",
                        self.name, unit.name, self.spec.source
                    ),
                );
            }
        } else {
            unit.beyond = None;
        }
        let volts = context.volts(unit.out) - context.volts(self.minus);
        unit.rose |= volts > 0.3;
        if !self.on || unit.low || unit.rose || unit.pending {
            unit.down = None;
            return;
        }
        let since = *unit.down.get_or_insert(context.t);
        if context.t - since >= WRONG && !std::mem::replace(&mut unit.told[1], true) {
            context.note(
                Severity::Warning,
                "no-pullup",
                format!(
                    "the output of {}{} is off, but nothing pulls it up: it can only pull down and needs a resistor to the supply of the next part; {}",
                    self.name, unit.name, self.spec.source
                ),
            );
        }
    }
}

impl Device for Comparators {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        self.plus = build.pin(PLUS);
        self.minus = build.pin(MINUS);
        let source = self.spec.source.clone();
        let (plus, minus) = (self.plus, self.minus);
        let (least, most) = (self.spec.num("min", 2.0), self.spec.num("max", 36.0));
        build.power(plus, minus, least, most, source.clone());
        self.idle = build.add(ElementDef::Resistor {
            a: plus,
            b: minus,
            ohms: f64::INFINITY,
        });
        let count = self.spec.num("units", 2.0) as usize;
        for number in 1..=count {
            let pins = unit_pins(number, count).map(|names| build.pin(&names));
            let [out, minus_in, plus_in] = pins;
            let Some(open) = open_inputs(build, pins) else {
                build
                    .notes
                    .push(format!("unit {number} is not used: its inputs belong on ground"));
                continue;
            };
            let name = format!(" unit {number}");
            for (sign, node) in [("-", minus_in), ("+", plus_in)] {
                let ohms = 5.0 / self.spec.num("bias", 25e-9);
                input(
                    build,
                    &format!("{sign}{name}"),
                    node,
                    (plus, minus),
                    ohms,
                    None,
                    &source,
                );
            }
            let gate_node = build.fresh();
            let gate = build.add(ElementDef::Voltage {
                plus: gate_node,
                minus,
                volts: 0.0,
            });
            let model = channel(Polarity::N, THRESHOLD, self.spec.num("sink", 16e-3), DRIVE, substrate());
            let element = build.add(ElementDef::Mosfet {
                drain: out,
                gate: gate_node,
                source: minus,
                model,
            });
            build.limit(
                element,
                &format!("output{name} (sinking)"),
                Limit {
                    amps: self.spec.num("isink", 6e-3),
                    source: source.clone(),
                    ..Limit::default()
                },
            );
            // The output stands 36 V whatever the supply.
            let leak = build.add(ElementDef::Resistor {
                a: out,
                b: minus,
                ohms: 1e10,
            });
            build.limit(
                leak,
                &format!("output{name}"),
                Limit {
                    volts: most,
                    source: source.clone(),
                    ..Limit::default()
                },
            );
            // An output without a wire needs no pull-up.
            let rose = build.design.nodes[out].pins <= 1;
            self.units.push(Unit {
                name,
                out,
                inputs: [minus_in, plus_in],
                gate,
                low: false,
                pending: false,
                way: Way::default(),
                open,
                beyond: None,
                down: None,
                rose,
                told: [false; 2],
            });
        }
        build.timer(FIRST, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            LOOK if !self.alarm.rings(context.t) => return,
            LOOK => {}
            FIRST => {
                for unit in &self.units {
                    tell_open(context, &self.name, &unit.name, &unit.open, &self.spec.source);
                }
            }
            _ => {
                let index = (id - SWITCH) as usize;
                let low = self.wanted(context, &self.units[index]);
                let unit = &mut self.units[index];
                unit.pending = false;
                if low != unit.low {
                    unit.low = low;
                    context.voltage(unit.gate, if low { THRESHOLD + DRIVE } else { 0.0 });
                }
                unit.way.turn(context.t);
            }
        }
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let low: Vec<bool> = self.units.iter().map(|unit| unit.low).collect();
        json!({ "kind": "comparator", "on": self.on, "low": low })
    }
}
