//! Bus buffers that also join 3.3 V and 5 V sides: 74x125 (four, an enable each, low active)
//! and 74x245 (eight, with direction and enable). TI data sheets SN74HC125, SN74HCT125,
//! SN74AHCT125, SN74LVC125A, SN74HC245, SN74HCT245. The rules give each family its supply,
//! input levels, output resistance and the most an output may carry.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::Ps;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "buffer" => boxed(Buffer {
            spec: spec.clone(),
            ..Buffer::default()
        }),
        _ => None,
    }
}

/// From a change at an input to the output, the order of these families.
const DELAY: Ps = 10_000;
const LOOK: u32 = 0;
const FIRST: u32 = 1;

struct Output {
    node: NodeId,
    high: ElId,
    low: ElId,
    shown: Option<bool>,
}

struct Way {
    a: NodeId,
    b: NodeId,
    enable: NodeId,
    /// Drives B from A, and on a transceiver also A from B.
    forward: Output,
    back: Option<Output>,
}

#[derive(Default)]
struct Buffer {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    direction: Option<NodeId>,
    ways: Vec<Way>,
    /// Control inputs without a wire.
    open: Vec<(String, NodeId)>,
    name: String,
    /// A change is on its way to the outputs.
    pending: bool,
}

impl Buffer {
    fn ttl(&self) -> bool {
        self.spec.num("ttl", 0.0) != 0.0
    }

    fn levels(&self) -> Levels {
        let (low, high) = (self.spec.num("vil", 0.3), self.spec.num("vih", 0.7));
        if self.ttl() {
            Levels::Volts(low, high)
        } else {
            Levels::Supply(low, high)
        }
    }

    fn supply_volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        let threshold = match self.levels() {
            Levels::Volts(low, high) => (low + high) / 2.0,
            Levels::Supply(low, high) => (low + high) / 2.0 * self.supply_volts(context),
        };
        context.volts(node) - context.volts(self.ground) > threshold
    }

    /// An enable or direction without a wire leaves the outputs off.
    fn wired(&self, node: NodeId) -> bool {
        self.open.iter().all(|(_, open)| *open != node)
    }

    /// What each way should drive: B, and A on a transceiver that is turned round.
    fn wanted(&self, context: &Context, powered: bool, way: &Way) -> [Option<bool>; 2] {
        let towards_b = self.direction.is_none_or(|node| self.high(context, node));
        let on = powered
            && self.wired(way.enable)
            && self.direction.is_none_or(|node| self.wired(node))
            && !self.high(context, way.enable);
        [
            (on && towards_b).then(|| self.high(context, way.a)),
            (on && !towards_b).then(|| self.high(context, way.b)),
        ]
    }

    fn powered(&self, context: &Context) -> bool {
        self.supply_volts(context) >= 0.9 * self.spec.num("min", 2.0)
    }

    fn look(&mut self, context: &mut Context) {
        let powered = self.powered(context);
        let ohms = self.spec.num("r", 40.0);
        let mut ways = std::mem::take(&mut self.ways);
        for way in &mut ways {
            let [forward, back] = self.wanted(context, powered, way);
            for (output, level) in [(Some(&mut way.forward), forward), (way.back.as_mut(), back)] {
                let Some(output) = output else { continue };
                if output.shown == level {
                    continue;
                }
                output.shown = level;
                context.resistance(output.high, if level == Some(true) { ohms } else { f64::INFINITY });
                context.resistance(output.low, if level == Some(false) { ohms } else { f64::INFINITY });
            }
        }
        self.ways = ways;
    }
}

impl Device for Buffer {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND");
        let (supply, ground, levels) = (self.supply, self.ground, self.levels());
        let (least, most) = (self.spec.num("min", 2.0), self.spec.num("max", 6.0));
        build.power(supply, ground, least, most, source.clone());
        let amps = self.spec.num("i", 0.035);
        let count = self.spec.num("ways", 4.0) as usize;
        let both = count == 8;
        // KiCad's symbol of the 245 counts from A0, the data sheets from A1.
        let first = usize::from(!(both && build.has("A0")));
        let control = |build: &mut Build, open: &mut Vec<(String, NodeId)>, name: &str, names: &str| {
            let node = build.pin(names);
            if build.design.nodes[node].pins <= 1 {
                open.push((name.into(), node));
            }
            build.logic(name, node, supply, ground, levels, source.clone());
            node
        };
        let mut shared = None;
        if both {
            self.direction = Some(control(build, &mut self.open, "DIR", "DIR|A->B"));
            shared = Some(control(build, &mut self.open, "OE", "OE|CE|G"));
        }
        for way in 0..count {
            let k = way + first;
            let (a_names, b_names) = if both {
                (format!("A{k}"), format!("B{k}"))
            } else {
                (format!("{k}A|A{k}"), format!("{k}Y|Y{k}"))
            };
            let enable = shared
                .unwrap_or_else(|| control(build, &mut self.open, &format!("{k}OE"), &format!("{k}OE|OE{k}|{k}G")));
            let a = build.pin(&a_names);
            let b = build.pin(&b_names);
            let mut inputs = vec![(a_names, a)];
            if both {
                inputs.push((b_names.clone(), b));
            }
            for (name, node) in inputs {
                let name = name.split('|').next().unwrap_or_default();
                build.logic(name, node, supply, ground, levels, source.clone());
                // HC and HCT inputs have a diode to VCC: 0.5 V above it is the limit.
                // LVC inputs do not, and take 6.5 V.
                let (to, volts, what) = match self.spec.opt("vin") {
                    Some(volts) => (ground, volts, format!("input {name}")),
                    None if self.spec.num("clamp", 0.0) != 0.0 => (supply, 0.5, format!("input {name} above VCC")),
                    None => continue,
                };
                let element = build.add(ElementDef::Resistor {
                    a: to,
                    b: node,
                    ohms: 1e9,
                });
                let limit = Limit {
                    volts,
                    reverse: true,
                    source: source.clone(),
                    ..Limit::default()
                };
                build.limit(element, &what, limit);
            }
            let output = |build: &mut Build, node: NodeId, name: &str| {
                let name = name.split('|').next().unwrap_or_default();
                let mut switch = |a, b| {
                    let element = build.add(ElementDef::Resistor {
                        a,
                        b,
                        ohms: f64::INFINITY,
                    });
                    let limit = Limit {
                        amps,
                        source: source.clone(),
                        ..Limit::default()
                    };
                    build.limit(element, &format!("output {name}"), limit);
                    element
                };
                Output {
                    node,
                    high: switch(supply, node),
                    low: switch(node, ground),
                    shown: None,
                }
            };
            let forward = output(build, b, &b_names);
            let back = both.then(|| output(build, a, &format!("A{k}")));
            self.ways.push(Way {
                a,
                b: forward.node,
                enable,
                forward,
                back,
            });
        }
        build.timer(FIRST, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        // A voltage that only drifts changes no output and needs no timer.
        let powered = self.powered(context);
        let changed = self.ways.iter().any(|way| {
            let back = way.back.as_ref().and_then(|output| output.shown);
            self.wanted(context, powered, way) != [way.forward.shown, back]
        });
        if changed && !self.pending {
            self.pending = true;
            context.timer(LOOK, DELAY);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST {
            for (name, _) in &self.open {
                let message = format!(
                    "{name} of {} is not connected: tie it to the supply or to ground; the outputs it controls stay off",
                    self.name
                );
                context.note(Severity::Warning, "input-open", message);
            }
        }
        self.pending = false;
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let out: Vec<bool> = self.ways.iter().map(|way| way.forward.shown == Some(true)).collect();
        json!({ "kind": "buffer", "out": out })
    }
}
