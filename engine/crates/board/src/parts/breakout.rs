//! Small modules for breadboards: light sensor, motion sensor, relay, and the shift register.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "light" => boxed(Light {
            lux: spec.num("lux", 500.0),
            spec: spec.clone(),
            cell: 0,
            supply: 0,
            ground: 0,
            analog: 0,
            output: PushPull::default(),
            dark: None,
        }),
        "motion" => boxed(Motion {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            output: 0,
            high: false,
            deaf: false,
            ends: 0,
        }),
        "relay" => boxed(Relay {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            input: 0,
            coil: 0,
            contacts: [0; 2],
            fed: false,
            on: false,
        }),
        "hc595" => boxed(ShiftRegister::new(spec)),
        _ => None,
    }
}

const OPEN: f64 = f64::INFINITY;

/// A photoresistor below 10 k, and a comparator that tells dark from light.
struct Light {
    spec: Spec,
    lux: f64,
    cell: ElId,
    supply: NodeId,
    ground: NodeId,
    analog: NodeId,
    output: PushPull,
    dark: Option<bool>,
}

impl Light {
    /// The usual curve of a photoresistor: a straight line on double logarithmic paper through
    /// its resistance at 10 lux.
    fn ohms(&self) -> f64 {
        let at_10 = self.spec.num("rl10", 50.0) * 1e3;
        at_10 * (10.0 / self.lux.max(0.01)).powf(self.spec.num("gamma", 0.7))
    }

    fn compare(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        let powered = context.volts(self.supply) - ground > 2.0;
        // A little more to go than to come, so that it does not flutter at the threshold.
        let gap = if self.dark == Some(true) { -0.01 } else { 0.01 };
        let above = context.volts(self.analog) - ground > self.spec.num("threshold", 2.5) + gap;
        let dark = powered.then_some(above);
        if dark != self.dark {
            self.dark = dark;
            self.output.drive(context, dark);
        }
    }
}

impl Device for Light {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        self.analog = build.pin("AO");
        let digital = build.pin("DO");
        // The comparator is an LM393: 2 to 36 V.
        build.power(self.supply, self.ground, 2.0, 36.0, "LM393 data sheet".into());
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.analog,
            ohms: 10e3,
        });
        self.cell = build.add(ElementDef::Resistor {
            a: self.analog,
            b: self.ground,
            ohms: self.ohms(),
        });
        self.output = PushPull::new(build, digital, self.supply);
        build.timer(0, 0);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.compare(context);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.compare(context);
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("lux", Some(lux)) if lux >= 0.0 => self.lux = lux,
            _ => return Err(format!("understands lux, not {name:?}")),
        }
        context.resistance(self.cell, self.ohms());
        Ok(())
    }

    /// From moonlight to the sun: a choice, as for the light sensor of the Wokwi drawing.
    fn controls(&self) -> Vec<Control> {
        vec![Control {
            powers: true,
            ..Control::new("lux", "light", (0.1, 100_000.0), 0.05, "lux", self.lux)
        }]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "light", "lux": self.lux, "dark": self.dark == Some(true) })
    }
}

/// HC-SR501: its output is high for a while after something warm has moved.
struct Motion {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    output: ElId,
    high: bool,
    /// Just went low and does not look yet.
    deaf: bool,
    ends: Ps,
}

impl Motion {
    fn seconds(&self, key: &str, default: f64) -> Ps {
        (self.spec.num(key, default).max(0.0) * 1e12) as Ps
    }

    fn drive(&mut self, context: &mut Context, high: bool) {
        self.high = high;
        // The module has a 3.3 V regulator of its own; the output never gets higher.
        context.voltage(self.output, if high { 3.3 } else { 0.0 });
    }
}

impl Device for Motion {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        let pin = build.pin("OUT");
        build.power(self.supply, self.ground, 4.5, 20.0, "HC-SR501 data sheet".into());
        // 65 uA at rest in the data sheet.
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: 5.0 / 65e-6,
        });
        let inside = build.fresh();
        self.output = build.add(ElementDef::Voltage {
            plus: inside,
            minus: self.ground,
            volts: 0.0,
        });
        build.add(ElementDef::Resistor {
            a: inside,
            b: pin,
            ohms: 1e3,
        });
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if context.t < self.ends {
            context.timer(0, self.ends - context.t);
        } else if self.high {
            self.drive(context, false);
            self.deaf = true;
            self.ends = context.t + self.seconds("inhibit", 1.2);
            context.timer(0, self.ends - context.t);
        } else {
            self.deaf = false;
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, _value: &Value) -> Result<(), String> {
        if name != "move" {
            return Err(format!("understands move, not {name:?}"));
        }
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 3.0;
        let again = self.spec.num("retrigger", 1.0) != 0.0;
        if !powered || self.deaf || self.high && !again {
            return Ok(());
        }
        self.ends = context.t + self.seconds("delay", 5.0);
        if !self.high {
            self.drive(context, true);
            context.timer(0, self.ends - context.t);
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "motion", "high": self.high })
    }
}

/// A relay for 5 V behind a transistor, with the contacts that the coil throws over.
struct Relay {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    input: NodeId,
    coil: ElId,
    /// Common to NC, and common to NO.
    contacts: [ElId; 2],
    /// The transistor lets current through the coil.
    fed: bool,
    on: bool,
}

/// SRD-05VDC-SL-C data sheet: 70 ohm; pulls in at 75 % of 5 V within 10 ms, drops at 10 % within
/// 5 ms; the contacts have at most 100 milliohm and carry 10 A.
const COIL_OHMS: f64 = 70.0;
const PULLS_IN: f64 = 3.75;
const DROPS: f64 = 0.5;
const CONTACT_OHMS: f64 = 0.1;

impl Relay {
    fn active_low(&self) -> bool {
        self.spec.text("transistor", "npn") == "pnp"
    }

    fn look(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let input = context.volts(self.input);
        // An NPN transistor needs its 0.7 V behind a resistor. Modules that switch on with a low
        // input have an LED and an optocoupler in the way, 2 V together. Own choice of the numbers.
        let fed = if self.active_low() {
            context.volts(self.supply) - input > 2.0
        } else {
            input - context.volts(self.ground) > 1.0
        };
        if fed != self.fed {
            self.fed = fed;
            context.resistance(self.coil, if fed { COIL_OHMS } else { OPEN });
        }
        let wanted = self.fed && volts >= if self.on { DROPS } else { PULLS_IN };
        if wanted != self.on {
            context.timer(wanted as u32, if wanted { 10 * MS } else { 5 * MS });
        }
    }
}

impl Device for Relay {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        self.input = build.pin("IN");
        let [closed, common, open] = [build.pin("NC"), build.pin("COM"), build.pin("NO")];
        build.power(self.supply, self.ground, PULLS_IN, 6.5, "SRD-05VDC data sheet".into());
        self.coil = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: OPEN,
        });
        // An open input leaves the relay off.
        let (to, ohms) = if self.active_low() {
            (self.supply, 1e6)
        } else {
            (self.ground, 10e3)
        };
        build.add(ElementDef::Resistor {
            a: self.input,
            b: to,
            ohms,
        });
        for (k, (end, ohms)) in [(closed, CONTACT_OHMS), (open, OPEN)].into_iter().enumerate() {
            self.contacts[k] = build.add(ElementDef::Resistor {
                a: common,
                b: end,
                ohms,
            });
            build.limit(
                self.contacts[k],
                "contact",
                Limit {
                    amps: 10.0,
                    source: "SRD-05VDC data sheet".into(),
                    ..Limit::default()
                },
            );
        }
        build.timer(2, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == 2 {
            return self.look(context);
        }
        let on = id == 1;
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let still = self.fed && volts >= if self.on { DROPS } else { PULLS_IN };
        // The coil may have changed its mind on the way.
        if on == self.on || still != on {
            return;
        }
        self.on = on;
        context.resistance(self.contacts[0], if on { OPEN } else { CONTACT_OHMS });
        context.resistance(self.contacts[1], if on { CONTACT_OHMS } else { OPEN });
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "relay", "on": self.on })
    }
}

/// 74HC595: eight bits go in one after the other and come out side by side.
struct ShiftRegister {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    data: NodeId,
    shift: NodeId,
    store: NodeId,
    clear: Option<NodeId>,
    enable: Option<NodeId>,
    outputs: Vec<PushPull>,
    last: PushPull,
    bits: u8,
    held: u8,
    /// The bit that goes on is wired to something.
    chained: bool,
    /// Levels of the two clocks when they were last looked at.
    clocks: [bool; 2],
    /// What the pins do now: nothing while disabled, and the bit that goes on to the next chip.
    shown: Option<(Option<u8>, bool)>,
}

/// From a clock to the outputs at 4.5 V, typical.
const DELAY: Ps = 20_000;

impl ShiftRegister {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            data: 0,
            shift: 0,
            store: 0,
            clear: None,
            enable: None,
            outputs: Vec::new(),
            last: PushPull::default(),
            bits: 0,
            held: 0,
            chained: false,
            clocks: [false; 2],
            shown: None,
        }
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.volts(node) - context.volts(self.ground) > volts / 2.0
    }
}

impl Device for ShiftRegister {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|16");
        self.ground = build.pin("GND|8");
        self.data = build.pin("DS|SER|14");
        self.shift = build.pin("SHCP|SRCLK|11");
        self.store = build.pin("STCP|RCLK|12");
        self.clear = build.try_pin("MR|SRCLR|10");
        self.enable = build.try_pin("OE|13");
        let source = "74HC595 data sheet".to_string();
        build.power(self.supply, self.ground, 2.0, 6.0, source.clone());
        for (name, node) in [("DS", self.data), ("SHCP", self.shift), ("STCP", self.store)] {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        for names in [
            "Q0|QA|15", "Q1|QB|1", "Q2|QC|2", "Q3|QD|3", "Q4|QE|4", "Q5|QF|5", "Q6|QG|6", "Q7|QH|7",
        ] {
            let node = build.pin(names);
            self.outputs.push(PushPull::new(build, node, self.supply));
        }
        let last = build.pin("Q7S|QH'|9");
        self.last = PushPull::new(build, last, self.supply);
        self.chained = build.design.nodes[last].pins > 1;
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= self.spec.num("works", 1.5);
        let clocks = [self.shift, self.store].map(|node| powered && self.high(context, node));
        let [shifts, stores] = [0, 1].map(|k| clocks[k] && !self.clocks[k]);
        self.clocks = clocks;
        // With both clocks at once the outputs get what was there before.
        if stores {
            self.held = self.bits;
        }
        if shifts {
            self.bits = self.bits << 1 | self.high(context, self.data) as u8;
        }
        if self.clear.is_some_and(|node| !self.high(context, node)) {
            self.bits = 0;
        }
        context.timer(0, DELAY);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        // Q7S changes with every clock, and so do the outputs if both clocks are one.
        let others = [Some(self.store), self.clear, self.enable];
        let apart = !(others.into_iter().flatten()).any(|node| node == self.shift || node == self.data);
        (!self.chained && apart).then_some((self.shift, self.data, true))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        if context.volts(self.supply) - context.volts(self.ground) < self.spec.num("works", 1.5) {
            return;
        }
        for bit in (0..count).rev() {
            self.bits = self.bits << 1 | (bits >> bit & 1) as u8;
        }
        if self.clear.is_some_and(|node| !self.high(context, node)) {
            self.bits = 0;
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= self.spec.num("works", 1.5);
        let enabled = powered && !self.enable.is_some_and(|node| self.high(context, node));
        let now = powered.then_some((enabled.then_some(self.held), self.bits & 0x80 != 0));
        if now == self.shown {
            return;
        }
        self.shown = now;
        for (k, output) in self.outputs.iter().enumerate() {
            output.drive(context, now.and_then(|now| now.0).map(|held| held >> k & 1 == 1));
        }
        self.last.drive(context, now.map(|now| now.1));
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "hc595", "held": self.held })
    }
}
