//! Operational amplifiers on the real circuit: LM358 and LM324 (TI SLOS068, SLOS066) and
//! MCP6001, MCP6002 and MCP6004 (Microchip DS21733).
//!
//! Each amplifier is a small circuit of its own, so that feedback is solved together with the
//! resistors around it: a differential pair with its tail current, a compensation capacitor and
//! two output transistors in common source. Slew rate, bandwidth, output swing, current limit
//! and the end of the input range follow from it. Voltages inside are against the negative
//! supply pin.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "opamp" => boxed(Amplifiers {
            spec: spec.clone(),
            ..Amplifiers::default()
        }),
        _ => None,
    }
}

/// Own choice: small like the real one, and all currents inside scale with it.
const COMPENSATION: f64 = 10e-12;
/// In series with it, in volts. Own choice: about what the inner node reaches at most.
const SHIFT: f64 = 3.0;
/// Threshold of the output transistors and how far beyond it both stay at rest, so that one
/// takes over from the other without a gap. Own choice.
const THRESHOLD: f64 = 1.6;
const OPEN_AT_REST: f64 = 0.07;
/// The two gates share this voltage; half of it is the point of rest.
const SHARED: f64 = 2.0 * (THRESHOLD + OPEN_AT_REST);
/// Gate drive of a fully open output transistor. With the short circuit current it sets the
/// resistance near the rail: 33 ohm of a MCP6001, so 9 mV below the rail with 10 kohm.
const FULL_DRIVE: f64 = 1.5;
/// The clamps of the gates drop this much.
const CLAMP: f64 = 0.3;
/// For resistors that only turn a voltage into a current and back.
const UNIT: f64 = 1e6;
/// Threshold of the input pair: its drains stay below its source although the inner node moves
/// by some volts and the inputs may be at the negative supply. Own choice.
const PAIR_THRESHOLD: f64 = 3.6;
/// kT/q at 27 degrees, as in the solver.
const THERMAL: f64 = 0.025865;

const LOOK: u32 = 0;
/// How often the inputs are looked at when nothing happens, and how long one has to be wrong.
const EVERY: Ps = 5 * MS;

/// A diode that never conducts.
fn never() -> Diode {
    Diode {
        saturation: 1e-30,
        emission: 100.0,
        series: 0.0,
        breakdown: None,
    }
}

/// The diode of the substrate, an ordinary one of silicon.
pub(super) fn substrate() -> Diode {
    let (saturation, emission, series) = super::basic::fit(&[(0.65, 1e-3), (0.73, 1e-2), (0.95, 0.1)], 1.2);
    Diode {
        saturation,
        emission,
        series,
        breakdown: None,
    }
}

/// A channel that carries `amps` when its gate is `drive` beyond the threshold.
pub(super) fn channel(polarity: Polarity, threshold: f64, amps: f64, drive: f64, body: Diode) -> Mosfet {
    Mosfet {
        polarity,
        threshold: if polarity == Polarity::N { threshold } else { -threshold },
        transconductance: 2.0 * amps / (drive * drive),
        modulation: 0.0,
        body,
    }
}

/// Straight line between the points of a rule, `value@at`, and level beyond them.
pub(super) fn between(points: &[(f64, f64)], at: f64) -> f64 {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return 0.0;
    };
    if at <= first.1 {
        return first.0;
    }
    points.windows(2).find(|pair| at < pair[1].1).map_or(last.0, |pair| {
        pair[0].0 + (pair[1].0 - pair[0].0) * (at - pair[0].1) / (pair[1].1 - pair[0].1)
    })
}

/// What an input of an analog chip takes: its bias current, and nothing beyond the rails.
/// `above` and `below` are how far it may go beyond them; `inputs` that reach 36 V whatever the
/// supply have no upper end here.
pub(super) fn input(
    build: &mut Build,
    name: &str,
    node: NodeId,
    (plus, minus): (NodeId, NodeId),
    ohms: f64,
    above: Option<f64>,
    source: &str,
) {
    let up = build.add(ElementDef::Resistor { a: plus, b: node, ohms });
    let down = build.add(ElementDef::Resistor {
        a: node,
        b: minus,
        ohms: 1e11,
    });
    let mut limit = |element, volts, what: &str| {
        build.limit(
            element,
            &format!("input {name}, {what}"),
            Limit {
                volts,
                reverse: true,
                source: source.into(),
                ..Limit::default()
            },
        );
    };
    if let Some(volts) = above {
        limit(up, volts, "above the supply");
    }
    limit(down, 0.3, "below the negative supply");
}

/// The unit letters and the pin names of unit `number` of `count`: (output, minus, plus).
pub(super) fn unit_pins(number: usize, count: usize) -> [String; 3] {
    let letter = (b'A' + number as u8 - 1) as char;
    if count == 1 {
        return [
            "OUT|VOUT|OUTPUT".into(),
            "IN-|-IN|VIN-|INN|-".into(),
            "IN+|+IN|VIN+|INP|+".into(),
        ];
    }
    [
        format!("{number}OUT|OUT{number}|OUT{letter}|VOUT{letter}|OUTPUT{letter}"),
        format!("{number}IN-|IN{number}-|-IN{number}|IN{letter}-|-IN{letter}|VIN{letter}-|IN-{letter}"),
        format!("{number}IN+|IN{number}+|+IN{number}|IN{letter}+|+IN{letter}|VIN{letter}+|IN+{letter}"),
    ]
}

pub(super) const PLUS: &str = "V+|VCC|VDD|VCC+|VS+";
pub(super) const MINUS: &str = "V-|GND|VSS|VEE|VCC-|VS-";

/// The inputs without a wire of a unit that is used otherwise. None for a unit without any wire.
pub(super) fn open_inputs(build: &Build, [out, minus, plus]: [NodeId; 3]) -> Option<Vec<&'static str>> {
    let wired = |node: NodeId| build.design.nodes[node].pins > 1;
    if ![out, minus, plus].into_iter().any(wired) {
        return None;
    }
    let inputs = [("-", minus), ("+", plus)];
    Some(
        inputs
            .into_iter()
            .filter(|input| !wired(input.1))
            .map(|input| input.0)
            .collect(),
    )
}

struct Unit {
    /// As it is called in messages.
    name: String,
    out: NodeId,
    inputs: [NodeId; 2],
    tail: ElId,
    half: ElId,
    shared: ElId,
    /// Lowest and highest voltage of the inner node.
    clamps: [ElId; 2],
    open: Vec<&'static str>,
    /// Since when both inputs are beyond the range, and whether that was told.
    beyond: Option<Ps>,
    told: bool,
}

#[derive(Default)]
struct Amplifiers {
    spec: Spec,
    name: String,
    plus: NodeId,
    minus: NodeId,
    idle: ElId,
    units: Vec<Unit>,
    on: bool,
    /// The supply that the present currents were set for.
    set_for: f64,
    looked: bool,
}

impl Amplifiers {
    fn tail_amps(&self) -> f64 {
        // Half of it charges the capacitor, either way.
        2.0 * self.spec.num("sr", 0.5e6) * COMPENSATION
    }

    /// The gate drive that gives the short circuit current at this supply.
    fn drive(&self, supply: f64) -> f64 {
        let points = self.spec.points("limit");
        let most = points.last().map_or(1.0, |point| point.0);
        if points.is_empty() {
            return FULL_DRIVE;
        }
        FULL_DRIVE * (between(&points, supply) / most).sqrt()
    }

    fn unit(&mut self, build: &mut Build, name: String, [out, minus_in, plus_in]: [NodeId; 3]) -> Unit {
        let spec = self.spec.clone();
        let (plus, minus) = (self.plus, self.minus);
        let source = spec.source.clone();
        let sources = spec.num("source", 23e-3);
        let sinks = spec.num("sink", 23e-3);
        let volts = |build: &mut Build, plus, minus, volts| build.add(ElementDef::Voltage { plus, minus, volts });
        let unit = |build: &mut Build, a, b| build.add(ElementDef::Resistor { a, b, ohms: UNIT });

        // The input pair. Its bend gives the bandwidth: half its transconductance over the
        // capacitor. The whole tail current then swings over within about 0.1 V.
        let tail_amps = self.tail_amps();
        let transconductance = 2.0 * std::f64::consts::TAU * spec.num("gbw", 1e6) * COMPENSATION;
        let pair = Mosfet {
            polarity: Polarity::P,
            threshold: -PAIR_THRESHOLD,
            transconductance: transconductance * transconductance / tail_amps,
            modulation: 0.0,
            body: never(),
        };
        let (tail_node, inner) = (build.fresh(), build.fresh());
        let mosfet = |build: &mut Build, drain, gate, source, model| {
            build.add(ElementDef::Mosfet {
                drain,
                gate,
                source,
                model,
            })
        };
        mosfet(build, minus, minus_in, tail_node, pair);
        mosfet(build, inner, plus_in, tail_node, pair);
        let current = |build: &mut Build, from, to| build.add(ElementDef::Current { from, to, amps: 0.0 });
        let half = current(build, inner, minus);
        let tail = current(build, plus, tail_node);
        if let Some(below) = spec.opt("cm") {
            // The end of the input range: with both inputs near the supply the tail current goes
            // back there. Typical parts work a little beyond the guaranteed end.
            let volts = PAIR_THRESHOLD - below + 0.15;
            build.add(ElementDef::Diode {
                anode: tail_node,
                cathode: plus,
                model: Diode {
                    saturation: tail_amps / (volts / THERMAL).exp(),
                    emission: 1.0,
                    series: 0.0,
                    breakdown: None,
                },
            });
        }

        // Gain at rest: input pair, then the output transistors into the load of the data sheet.
        let (shared_node, follower, above) = (build.fresh(), build.fresh(), build.fresh());
        let shared = volts(build, shared_node, minus, 0.0);
        let second = 2.0 * sources / (FULL_DRIVE * FULL_DRIVE) * OPEN_AT_REST * spec.num("load", 10e3);
        let ohms = spec.num("gain", 1e5) / (transconductance / 2.0 * second);
        for end in [shared_node, minus] {
            build.add(ElementDef::Resistor {
                a: inner,
                b: end,
                ohms: 2.0 * ohms,
            });
        }
        let (lowest, highest) = (build.fresh(), build.fresh());
        let clamps = [volts(build, lowest, minus, 0.0), volts(build, highest, minus, 0.0)];
        let model = Diode {
            saturation: tail_amps / 2.0 / (CLAMP / THERMAL).exp(),
            emission: 1.0,
            series: 0.0,
            breakdown: None,
        };
        for (anode, cathode) in [(lowest, inner), (inner, highest)] {
            build.add(ElementDef::Diode { anode, cathode, model });
        }
        // The solver allows an error in proportion to the voltage of a capacitor. A fixed voltage
        // in series keeps that from passing zero, where the steps would become tiny.
        let shifted = build.fresh();
        volts(build, inner, shifted, SHIFT);
        build.add(ElementDef::Capacitor {
            a: shifted,
            b: out,
            farads: COMPENSATION,
        });

        // The upper transistor hangs on the positive supply. A current brings it the part of the
        // shared voltage that the lower one leaves.
        let mut top = plus;
        if let Some(drop) = spec.opt("drop") {
            top = build.fresh();
            // The two junctions of a follower: they lose voltage, and take no current back.
            let slope = 2.0 * THERMAL;
            let model = Diode {
                saturation: 1e-3 / (drop / slope).exp(),
                emission: 2.0,
                series: 0.0,
                breakdown: None,
            };
            build.add(ElementDef::Diode {
                anode: plus,
                cathode: top,
                model,
            });
        }
        let gate = build.fresh();
        build.add(ElementDef::Regulated {
            output: follower,
            reference: inner,
            supply: minus,
            volts: 0.0,
        });
        build.add(ElementDef::Regulated {
            output: above,
            reference: shared_node,
            supply: gate,
            volts: 0.0,
        });
        unit(build, above, follower);
        unit(build, top, gate);
        let body = if top == plus { substrate() } else { never() };
        let upper = channel(Polarity::P, THRESHOLD, sources, FULL_DRIVE, body);
        let upper = mosfet(build, out, gate, top, upper);
        let mut bottom = out;
        if let Some(weak) = spec.opt("weak") {
            // Below a junction voltage only a small current source pulls the output down.
            bottom = build.fresh();
            let (saturation, emission, series) = super::basic::fit(&[(0.6, 1e-3), (0.75, 1e-2)], 1.5);
            build.add(ElementDef::Diode {
                anode: out,
                cathode: bottom,
                model: Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: None,
                },
            });
            let model = channel(Polarity::N, SHARED - 0.3, weak, 0.3, substrate());
            mosfet(build, out, shared_node, minus, model);
        }
        let body = if bottom == out { substrate() } else { never() };
        let lower = channel(Polarity::N, THRESHOLD, sinks, FULL_DRIVE, body);
        let lower = mosfet(build, bottom, inner, minus, lower);
        for (element, what, amps) in [(upper, "sourcing", "isource"), (lower, "sinking", "isink")] {
            build.limit(
                element,
                &format!("output{name} ({what})"),
                Limit {
                    amps: spec.num(amps, 20e-3),
                    source: source.clone(),
                    ..Limit::default()
                },
            );
        }

        let ohms = 5.0 / spec.num("bias", 1e-12).max(5e-11);
        for (sign, node) in [("-", minus_in), ("+", plus_in)] {
            let above = spec.opt("cm").is_none().then(|| spec.num("above", 0.3));
            input(
                build,
                &format!("{sign}{name}"),
                node,
                (plus, minus),
                ohms,
                above,
                &source,
            );
        }
        Unit {
            name,
            out,
            inputs: [minus_in, plus_in],
            tail,
            half,
            shared,
            clamps,
            open: Vec::new(),
            beyond: None,
            told: false,
        }
    }

    fn supply(&self, context: &Context) -> f64 {
        context.volts(self.plus) - context.volts(self.minus)
    }

    fn look(&mut self, context: &mut Context) {
        let supply = self.supply(context);
        let least = self.spec.num("min", 1.8);
        let on = supply >= if self.on { 0.7 } else { 0.8 } * least;
        // A supply that only trembles changes nothing here.
        let moved = (supply - self.set_for).abs() > 0.03 * self.set_for.abs();
        if on != self.on || on && moved {
            self.on = on;
            self.set_for = supply;
            let when = |value: f64| if on { value } else { 0.0 };
            let reach = self.drive(supply) - OPEN_AT_REST - CLAMP;
            for unit in &self.units {
                context.current(unit.tail, when(self.tail_amps()));
                context.current(unit.half, when(self.tail_amps() / 2.0));
                context.voltage(unit.shared, when(SHARED));
                context.voltage(unit.clamps[0], when(SHARED / 2.0 - reach));
                context.voltage(unit.clamps[1], when(SHARED / 2.0 + reach));
            }
            // The transistors above take a part of the supply current already.
            let own = |amps: f64| amps * (OPEN_AT_REST / FULL_DRIVE).powi(2);
            let inside = self.tail_amps() + own(self.spec.num("source", 23e-3)) + self.spec.num("weak", 0.0);
            let rest = self.spec.num("iq", 100e-6) - inside * self.units.len() as f64;
            context.load(self.idle, when(rest.max(0.0)), supply);
        }
        self.range(context, supply);
    }

    /// Both inputs above the range; one alone does no harm.
    fn range(&mut self, context: &mut Context, supply: f64) {
        let Some(below) = self.spec.opt("cm") else { return };
        let end = context.volts(self.plus) - below;
        for unit in &mut self.units {
            let lower = context.volts(unit.inputs[0]).min(context.volts(unit.inputs[1]));
            if !self.on || lower <= end + 0.1 || !unit.open.is_empty() {
                unit.beyond = None;
                continue;
            }
            let since = *unit.beyond.get_or_insert(context.t);
            if context.t - since >= EVERY && !std::mem::replace(&mut unit.told, true) {
                context.note(
                    Severity::Warning,
                    "input-range",
                    format!(
                        "both inputs of {}{} are at {:.2} V or more, but with a supply of {supply:.2} V they work only up to {:.2} V; {}",
                        self.name,
                        unit.name,
                        lower - context.volts(self.minus),
                        supply - below,
                        self.spec.source
                    ),
                );
            }
        }
    }
}

/// Tells of the inputs that hang in the air.
pub(super) fn tell_open(context: &mut Context, part: &str, unit: &str, open: &[&str], source: &str) {
    for sign in open {
        context.note(
            Severity::Warning,
            "input-open",
            format!("the {sign} input of {part}{unit} is not connected: its output can be anything; {source}"),
        );
    }
}

impl Device for Amplifiers {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        self.plus = build.pin(PLUS);
        self.minus = build.pin(MINUS);
        let (least, most) = (self.spec.num("min", 1.8), self.spec.num("max", 6.0));
        build.power(self.plus, self.minus, least, most, self.spec.source.clone());
        self.idle = build.add(ElementDef::Resistor {
            a: self.plus,
            b: self.minus,
            ohms: f64::INFINITY,
        });
        let count = self.spec.num("units", 1.0) as usize;
        for number in 1..=count {
            let pins = unit_pins(number, count).map(|names| build.pin(&names));
            let name = if count == 1 {
                String::new()
            } else {
                format!(" unit {number}")
            };
            let Some(open) = open_inputs(build, pins) else {
                build.notes.push(format!(
                    "unit {number} is not used: its inputs belong on a fixed voltage, best as a follower"
                ));
                continue;
            };
            let mut unit = self.unit(build, name, pins);
            unit.open = open;
            self.units.push(unit);
        }
        build.timer(LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if !std::mem::replace(&mut self.looked, true) {
            for unit in &self.units {
                tell_open(context, &self.name, &unit.name, &unit.open, &self.spec.source);
            }
        }
        self.look(context);
        // Only an input range with an end has to be watched.
        if self.spec.opt("cm").is_some() {
            context.timer(LOOK, EVERY + US);
        }
    }

    fn state(&self, seen: &Seen) -> Value {
        let out: Vec<f64> = self.units.iter().map(|unit| seen.volts(unit.out)).collect();
        json!({ "kind": "opamp", "on": self.on, "volts": out })
    }
}
