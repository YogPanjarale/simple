//! Drivers with bipolar outputs: the L298N dual H-bridge (ST L298 data sheet) and the
//! ULN2003A array of seven Darlingtons (TI SLRS027).
//!
//! A switch is a resistance that opens and closes, in series with a junction that stands for
//! the voltage the transistor drops.

use super::basic::fit;
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::US;
use solver::Diode;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "l298" => boxed(L298::new(spec)),
        "uln2003" => boxed(Uln::new(spec)),
        _ => None,
    }
}

fn diode(build: &mut Build, anode: NodeId, cathode: NodeId, model: Diode) {
    build.add(ElementDef::Diode { anode, cathode, model });
}

/// Saturation current of an emission coefficient of 1.5, so that the L298N drops 1.35 V and
/// 2 V above, 1.2 V and 1.7 V below, at 1 A and 2 A (typical values).
const SATURATION: f64 = 6.8e-9;

/// A conducting transistor without its resistance in series.
fn drop_of(series: f64) -> Diode {
    Diode {
        saturation: SATURATION,
        emission: 1.5,
        series,
        breakdown: None,
    }
}

/// From ground to an output: the diode of the substrate, which gives way at `volts`. It is
/// all that holds the output of a part without flyback diodes.
fn substrate(build: &mut Build, ground: NodeId, out: NodeId, volts: f64) {
    let (saturation, emission, series) = fit(&[(0.7, 1e-2), (1.1, 1.0)], 1.5);
    diode(
        build,
        ground,
        out,
        Diode {
            saturation,
            emission,
            series,
            breakdown: Some((volts, 1e-3)),
        },
    );
}

#[derive(Default)]
struct Output {
    out: NodeId,
    high: ElId,
    low: ElId,
    driven: Option<bool>,
}

#[derive(Default)]
struct L298 {
    spec: Spec,
    name: String,
    ground: NodeId,
    motor: NodeId,
    logic: NodeId,
    /// ENA and ENB, and whether each is open.
    enables: [(NodeId, bool); 2],
    inputs: [NodeId; 4],
    outputs: [Output; 4],
    idle: [ElId; 2],
    idle_on: Option<bool>,
    told: bool,
}

impl L298 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            ..Self::default()
        }
    }

    fn look(&mut self, context: &mut Context) {
        let volts = |node| context.volts(node) - context.volts(self.ground);
        // VIL 1.5 V, VIH 2.3 V.
        let high = |node| volts(node) >= 1.9;
        let (motor, logic) = (volts(self.motor), volts(self.logic));
        let powered = logic >= 4.5 && motor >= 4.0;
        let wanted: [Option<bool>; 4] = std::array::from_fn(|index| {
            let enabled = powered && high(self.enables[index / 2].0);
            enabled.then(|| high(self.inputs[index]))
        });
        let spike = self.outputs.iter().any(|output| {
            let out = volts(output.out);
            out > motor.max(0.0) + 3.0 || out < -3.0
        });
        if spike && !std::mem::replace(&mut self.told, true) {
            context.note(
                Severity::Error,
                "no-flyback",
                format!(
                    "an output of {} went far beyond its supply when it switched an inductive load: the chip has no diodes of its own, each output needs one to VS and one to ground; {}",
                    self.name, self.spec.source
                ),
            );
        }
        for (output, wanted) in self.outputs.iter_mut().zip(wanted) {
            if output.driven == wanted {
                continue;
            }
            output.driven = wanted;
            let when = |on: bool| if on { 10e-3 } else { f64::INFINITY };
            context.resistance(output.high, when(wanted == Some(true)));
            context.resistance(output.low, when(wanted == Some(false)));
        }
        if self.idle_on != Some(powered) {
            self.idle_on = Some(powered);
            // Quiescent currents: about 24 mA from VSS and 13 mA from VS.
            let on = |amps| if powered { amps } else { 0.0 };
            context.load(self.idle[0], on(24e-3), logic);
            context.load(self.idle[1], on(13e-3), motor);
        }
    }
}

impl Device for L298 {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        let source = self.spec.source.clone();
        self.ground = build.pin("GND");
        self.motor = build.pin("VS");
        self.logic = build.pin("VSS|VCC");
        let ground = self.ground;
        build.power(self.motor, ground, 4.8, 46.0, source.clone());
        build.power(self.logic, ground, 4.5, 7.0, source.clone());
        self.inputs = ["IN1", "IN2", "IN3", "IN4"].map(|name| {
            let node = build.pin(name);
            build.add(ElementDef::Resistor {
                a: node,
                b: ground,
                ohms: 1e6,
            });
            node
        });
        // Inside a module the board's copper decides, not the count of pins on a net.
        let alone = build.part().inside.is_none();
        let senses = ["SENSEA|ISENA|CSA", "SENSEB|ISENB|CSB"].map(|name| {
            let node = build.try_pin(name);
            if alone && node.is_some_and(|node| build.design.nodes[node].pins <= 1) {
                build.notes.push(format!(
                    "{}: a sense pin is not connected, so its outputs cannot sink; it goes to ground or to a resistor",
                    build.part().id
                ));
            }
            node.unwrap_or(ground)
        });
        let outputs = ["OUT1", "OUT2", "OUT3", "OUT4"].map(|name| build.pin(name));
        for (index, out) in outputs.into_iter().enumerate() {
            let (above, below) = (build.fresh(), build.fresh());
            let open = |a, b| ElementDef::Resistor {
                a,
                b,
                ohms: f64::INFINITY,
            };
            let high = build.add(open(self.motor, above));
            diode(build, above, out, drop_of(0.62));
            diode(build, out, below, drop_of(0.47));
            let low = build.add(open(below, senses[index / 2]));
            substrate(build, ground, out, 55.0);
            for element in [high, low] {
                build.limit(
                    element,
                    ["output 1", "output 2", "output 3", "output 4"][index],
                    Limit {
                        amps: self.spec.num("i", 2.0),
                        source: source.clone(),
                        ..Limit::default()
                    },
                );
            }
            self.outputs[index] = Output {
                out,
                high,
                low,
                driven: None,
            };
        }
        for (index, name) in ["ENA", "ENB"].into_iter().enumerate() {
            let node = build.try_pin(name);
            let open = node.is_none_or(|node| build.design.nodes[node].pins <= 1);
            let node = node.unwrap_or_else(|| build.fresh());
            // A floating input of this chip reads either way; it is taken as low.
            build.add(ElementDef::Resistor {
                a: node,
                b: ground,
                ohms: 1e6,
            });
            // Only a bridge that drives something needs its enable.
            let used = [0, 1]
                .iter()
                .any(|&side| build.design.nodes[outputs[2 * index + side]].pins > 1);
            self.enables[index] = (node, open && used && alone);
            if !open || !alone {
                build.logic(name, node, self.logic, ground, Levels::Volts(1.5, 2.3), source.clone());
            }
        }
        for (name, node) in ["IN1", "IN2", "IN3", "IN4"].into_iter().zip(self.inputs) {
            build.logic(name, node, self.logic, ground, Levels::Volts(1.5, 2.3), source.clone());
        }
        self.idle = [self.logic, self.motor].map(|supply| {
            build.add(ElementDef::Resistor {
                a: supply,
                b: ground,
                ohms: f64::INFINITY,
            })
        });
        build.timer(0, US);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        for (name, (_, open)) in ["ENA", "ENB"].into_iter().zip(self.enables) {
            if open {
                context.note(
                    Severity::Warning,
                    "input-open",
                    format!(
                        "{name} of {} is not connected: its bridge stays off; {}",
                        self.name, self.spec.source
                    ),
                );
            }
        }
        self.look(context);
    }

    fn state(&self, seen: &Seen) -> Value {
        // Current out of the first output of each bridge into the load.
        let amps = |output: &Output| seen.amps(output.high) - seen.amps(output.low);
        json!({
            "kind": "driver",
            "on": self.outputs.iter().any(|output| output.driven.is_some()),
            "amps": [amps(&self.outputs[0]), amps(&self.outputs[2])],
        })
    }
}

struct Channel {
    input: NodeId,
    out: NodeId,
    switch: ElId,
    on: bool,
}

struct Uln {
    spec: Spec,
    name: String,
    ground: NodeId,
    common: NodeId,
    common_open: bool,
    channels: Vec<(usize, Channel)>,
    told: bool,
}

impl Uln {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            name: String::new(),
            ground: 0,
            common: 0,
            common_open: true,
            channels: Vec::new(),
            told: false,
        }
    }

    fn look(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        for (number, channel) in &mut self.channels {
            // Two base-emitter junctions have to conduct.
            let on = context.volts(channel.input) - ground >= 1.4;
            if on != channel.on {
                channel.on = on;
                context.resistance(channel.switch, if on { 10e-3 } else { f64::INFINITY });
            }
            if context.volts(channel.out) - ground > 45.0 && !std::mem::replace(&mut self.told, true) {
                let why = if self.common_open {
                    "COM is not connected, so the clamp diodes have nowhere to lead"
                } else {
                    "COM is at too high a voltage"
                };
                context.note(
                    Severity::Error,
                    "no-flyback",
                    format!(
                        "output {number} of {} rose to the 50 V that it stands when it switched off an inductive load: {why}; {}",
                        self.name, self.spec.source
                    ),
                );
            }
        }
    }
}

impl Device for Uln {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        let source = self.spec.source.clone();
        self.ground = build.pin("GND|E");
        let common = build.try_pin("COM");
        self.common_open = common.is_none_or(|node| build.design.nodes[node].pins <= 1);
        self.common = common.unwrap_or_else(|| build.fresh());
        for number in 1..=7 {
            let input = build.try_pin(&format!("I{number}|{number}B|IN{number}"));
            let out = build.try_pin(&format!("O{number}|{number}C|OUT{number}"));
            let used = |node: Option<NodeId>| node.is_some_and(|node| build.design.nodes[node].pins > 1);
            if !used(input) && !used(out) {
                continue;
            }
            let input = input.unwrap_or_else(|| build.fresh());
            let out = out.unwrap_or_else(|| build.fresh());
            // 2.7 kohm into two junctions: 0.93 mA at 3.85 V (data sheet, input current).
            let base = build.fresh();
            build.add(ElementDef::Resistor {
                a: input,
                b: base,
                ohms: 2.7e3,
            });
            diode(
                build,
                base,
                self.ground,
                Diode {
                    saturation: 7.6e-12,
                    emission: 3.0,
                    series: 0.0,
                    breakdown: None,
                },
            );
            // Saturation voltage: 0.9 V at 100 mA, 1.2 V at 350 mA (typical).
            let below = build.fresh();
            diode(
                build,
                out,
                below,
                Diode {
                    saturation: 3.7e-7,
                    emission: 2.5,
                    series: 0.87,
                    breakdown: None,
                },
            );
            let switch = build.add(ElementDef::Resistor {
                a: below,
                b: self.ground,
                ohms: f64::INFINITY,
            });
            build.limit(
                switch,
                [
                    "output 1", "output 2", "output 3", "output 4", "output 5", "output 6", "output 7",
                ][number - 1],
                Limit {
                    amps: self.spec.num("i", 0.5),
                    source: source.clone(),
                    ..Limit::default()
                },
            );
            // Clamp diode to COM: 1.7 V at 350 mA (typical).
            let (saturation, emission, series) = fit(&[(0.7, 1e-3), (1.7, 0.35)], 1.5);
            diode(
                build,
                out,
                self.common,
                Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: None,
                },
            );
            substrate(build, self.ground, out, 50.0);
            self.channels.push((
                number,
                Channel {
                    input,
                    out,
                    switch,
                    on: false,
                },
            ));
        }
        build.timer(0, US);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.look(context);
    }

    fn state(&self, seen: &Seen) -> Value {
        let mut amps = [0.0; 7];
        let mut on = [false; 7];
        for (number, channel) in &self.channels {
            (on[number - 1], amps[number - 1]) = (channel.on, seen.amps(channel.switch));
        }
        json!({
            "kind": "driver",
            "on": on.contains(&true),
            "outputs": on,
            "amps": amps,
        })
    }
}
