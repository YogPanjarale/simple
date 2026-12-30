//! 74HC165: eight bits in at once, out one after the other (Nexperia data sheet
//! 74HC165; 74HCT165). The HCT type takes the levels of TTL and needs 4.5 V.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::Ps;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "hc165" => boxed(Hc165 {
            spec: spec.clone(),
            ..Hc165::default()
        }),
        _ => None,
    }
}

/// Typical time from the clock to Q7 at 4.5 V, in ps. It lets the next chip of a chain
/// take the old bit at the same edge.
const DELAY: Ps = 16_000;
const FIRST_LOOK: u32 = 0;
const SHOW: u32 = 1;

/// An output: the elements towards the supply and towards ground.
#[derive(Clone, Copy)]
struct Output {
    high: ElId,
    low: ElId,
    inverted: bool,
}

#[derive(Default)]
struct Hc165 {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    load: NodeId,
    clock: NodeId,
    enable: NodeId,
    serial: NodeId,
    data: [NodeId; 8],
    outputs: Vec<Output>,
    open: Vec<&'static str>,
    name: String,
    /// Bit 0 is the stage behind DS, bit 7 is Q7.
    register: u8,
    /// CP or CE is high.
    clock_high: bool,
    powered: bool,
}

impl Hc165 {
    fn ttl(&self) -> bool {
        self.spec.num("ttl", 0.0) != 0.0
    }

    /// The least supply.
    fn least(&self) -> f64 {
        if self.ttl() { 4.5 } else { 2.0 }
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        let ground = context.volts(self.ground);
        // An HCT input switches between 0.8 and 2 V, at 1.4 V of a supply of 5 V.
        let part = if self.ttl() { 0.28 } else { 0.5 };
        context.volts(node) - ground >= part * (context.volts(self.supply) - ground)
    }

    fn drive(&self, context: &mut Context) {
        for output in &self.outputs {
            let high = (self.register & 0x80 != 0) != output.inverted;
            let resistance = |on: bool| if on { 40.0 } else { f64::INFINITY };
            context.resistance(output.high, resistance(self.powered && high));
            context.resistance(output.low, resistance(self.powered && !high));
        }
    }

    fn look(&mut self, context: &mut Context) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= self.least();
        let clock = powered && (self.high(context, self.clock) || self.high(context, self.enable));
        if powered != self.powered {
            self.powered = powered;
            self.register = 0;
            self.clock_high = clock;
            self.drive(context);
        }
        if !powered {
            return;
        }
        let edge = clock && !self.clock_high;
        self.clock_high = clock;
        let old = self.register;
        if !self.high(context, self.load) {
            // PL low: the register follows the parallel inputs.
            self.register = (0..8).fold(0, |byte, bit| byte | (self.high(context, self.data[bit]) as u8) << bit);
        } else if edge {
            self.register = self.register << 1 | self.high(context, self.serial) as u8;
        }
        if (old ^ self.register) & 0x80 != 0 {
            context.timer(SHOW, DELAY);
        }
    }
}

impl Device for Hc165 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND");
        self.load = build.pin("PL|LD|SH");
        self.clock = build.pin("CP|CLK");
        self.enable = build.pin("CE|INH|CLK_INH");
        self.serial = build.pin("DS|SER");
        for (bit, node) in self.data.iter_mut().enumerate() {
            let letter = char::from(b'A' + bit as u8);
            *node = build.pin(&format!("D{bit}|{letter}"));
        }
        let (least, most) = (self.least(), if self.ttl() { 5.5 } else { 6.0 });
        build.power(self.supply, self.ground, least, most, source.clone());
        let controls = [
            ("PL", self.load),
            ("CP", self.clock),
            ("CE", self.enable),
            ("DS", self.serial),
        ];
        for (name, node) in controls {
            if build.design.nodes[node].pins <= 1 {
                self.open.push(name);
            }
        }
        // VIL 0.8 V and VIH 2 V of the HCT type, at 5 V.
        let (low, high) = if self.ttl() { (0.16, 0.4) } else { (0.3, 0.7) };
        let names = ["D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7"];
        for (name, node) in controls.into_iter().chain(names.into_iter().zip(self.data)) {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(low, high),
                source.clone(),
            );
        }
        // Q7 and its complement differ only in the bar over the name.
        let named = |inverted: bool| {
            let pins = &build.part().pins;
            let pin = pins.iter().find(|pin| {
                let words = crate::design::pin_words(&pin.function);
                words.iter().any(|word| word == "Q7" || word == "QH") && pin.function.contains('~') == inverted
            });
            pin.map(|pin| (pin.node, inverted))
        };
        let outputs = [named(false), named(true)];
        for (node, inverted) in outputs.into_iter().flatten() {
            let mut switch = |a, b| {
                let element = build.add(ElementDef::Resistor {
                    a,
                    b,
                    ohms: f64::INFINITY,
                });
                // Limiting values: 25 mA at an output.
                let limit = Limit {
                    amps: 0.025,
                    source: source.clone(),
                    ..Limit::default()
                };
                build.limit(element, if inverted { "output ~Q7" } else { "output Q7" }, limit);
                element
            };
            let high = switch(self.supply, node);
            let low = switch(node, self.ground);
            self.outputs.push(Output { high, low, inverted });
        }
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == SHOW {
            return self.drive(context);
        }
        for name in &self.open {
            let message = format!(
                "input {name} of {} is not connected: an unused input has to be tied to the supply or to ground",
                self.name
            );
            context.note(Severity::Warning, "input-open", message);
        }
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "shift", "register": self.register })
    }
}
