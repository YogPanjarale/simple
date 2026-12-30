//! TLC5947: 24 current sinks of up to 30 mA with 12 bit PWM from its own oscillator, set by a
//! resistor at IREF (Texas Instruments, data sheet SBVS114B).
//!
//! An output sinks its mean current all the time, the set current times its grey value: the PWM
//! of about 1 kHz is not stepped, so the peak in an LED is not seen. BLANK and XLAT act as the
//! data sheet says.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use solver::{Diode, Mosfet, Polarity};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "tlc5947" {
        return None;
    }
    boxed(Tlc5947 {
        spec: spec.clone(),
        name: String::new(),
        supply: 0,
        ground: 0,
        input: 0,
        clock: 0,
        latch: 0,
        blank: 0,
        blank_open: false,
        iref: 0,
        reference: (0, 0),
        current: 0,
        output: None,
        chained: false,
        outputs: [None; 24],
        shift: [0; BITS],
        head: 0,
        count: 0,
        grey: [0; 24],
        high: (false, false),
        powered: false,
        set: 0.0,
        told: [false; 3],
        looked: false,
    })
}

const BITS: usize = 288;
/// VIREF, typical, and the factor of equation 1: the current of an output is 41 x VIREF / RIREF.
const VIREF: f64 = 1.2;
const FACTOR: f64 = 41.0;
/// An ideal source of VIREF behind this little resistance, to read the current at IREF.
const SENSE: f64 = 1.0;
/// Gate drive of the sinks: an output keeps its current down to half a volt or less.
const GAIN: f64 = 2.0 * 30e-3 / (0.5 * 0.5);
const THRESHOLD: f64 = 1.0;

struct Tlc5947 {
    spec: Spec,
    name: String,
    supply: NodeId,
    ground: NodeId,
    input: NodeId,
    clock: NodeId,
    latch: NodeId,
    blank: NodeId,
    blank_open: bool,
    iref: NodeId,
    /// The source of VIREF: its node and element.
    reference: (NodeId, ElId),
    current: ElId,
    output: Option<PushPull>,
    /// SOUT is wired to something.
    chained: bool,
    /// Node and gate source of the wired outputs.
    outputs: [Option<ElId>; 24],
    /// A ring of the bits; `head` is where the next one goes and so the oldest.
    shift: [u8; BITS],
    head: usize,
    count: usize,
    grey: [u16; 24],
    high: (bool, bool),
    powered: bool,
    /// Current of a fully on output.
    set: f64,
    told: [bool; 3],
    looked: bool,
}

impl Tlc5947 {
    fn note(&mut self, context: &mut Context, which: usize, code: &'static str, words: String) {
        if !self.told[which] {
            self.told[which] = true;
            context.note(Severity::Warning, code, format!("{words}; {}", self.spec.source));
        }
    }

    fn blanked(&self, context: &Context) -> bool {
        !self.blank_open && context.level(self.blank)
    }

    fn amps(&self, context: &Context, channel: usize) -> f64 {
        if !self.powered || self.blanked(context) {
            return 0.0;
        }
        self.set.min(0.04) * f64::from(self.grey[channel]) / 4095.0
    }

    fn shift_in(&mut self, bit: u8) {
        self.shift[self.head] = bit;
        self.head = (self.head + 1) % BITS;
        self.count += 1;
    }

    fn show(&mut self, context: &mut Context) {
        let mut on = false;
        for (channel, gate) in self.outputs.iter().enumerate() {
            let amps = self.amps(context, channel);
            on |= amps > 0.0;
            if let Some(gate) = gate {
                let volts = if amps > 0.0 {
                    THRESHOLD + (2.0 * amps / GAIN).sqrt()
                } else {
                    0.0
                };
                context.voltage(*gate, volts);
            }
        }
        // ICC: 1 mA blanked, 15 mA with the outputs on (electrical characteristics, typical).
        let amps = match (self.powered, on) {
            (false, _) => 0.0,
            (true, false) => 1e-3,
            (true, true) => 15e-3,
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    /// Takes the current of the outputs from what flows out of IREF.
    fn reference(&mut self, context: &Context) -> bool {
        let amps = if self.powered {
            (context.volts(self.reference.0) - context.volts(self.iref)) / SENSE
        } else {
            0.0
        };
        let set = (FACTOR * amps).max(0.0);
        let changed = (set - self.set).abs() > 1e-5;
        if changed {
            self.set = set;
        }
        changed
    }

    fn check_current(&mut self, context: &mut Context) {
        if !self.powered || !self.grey.iter().any(|&grey| grey > 0) {
            return;
        }
        if self.set > 0.0305 * 1.05 {
            let words = format!(
                "the resistor at IREF of {} sets {:.0} mA for each output, more than the 30 mA it may take: use 1.6 kOhm or more",
                self.name,
                self.set * 1e3
            );
            self.note(context, 0, "iref-current", words);
        } else if self.set < 1e-4 {
            let words = format!(
                "no resistor from IREF of {} to ground, so its outputs stay off",
                self.name
            );
            self.note(context, 0, "iref-open", words);
        }
    }
}

impl Device for Tlc5947 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        self.input = build.pin("SIN|DIN");
        self.clock = build.pin("SCLK|CLK");
        self.latch = build.pin("XLAT|LAT");
        self.blank = build.pin("BLANK|OE");
        self.blank_open = build.design.nodes[self.blank].pins <= 1;
        self.iref = build.pin("IREF");
        let (supply, ground) = (self.supply, self.ground);
        build.power(supply, ground, 3.0, 5.5, source.clone());
        for (name, node) in [
            ("SIN", self.input),
            ("SCLK", self.clock),
            ("XLAT", self.latch),
            ("BLANK", self.blank),
        ] {
            build.logic(name, node, supply, ground, Levels::Supply(0.3, 0.7), source.clone());
        }
        self.current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        let inside = build.fresh();
        let element = build.add(ElementDef::Voltage {
            plus: inside,
            minus: ground,
            volts: 0.0,
        });
        build.add(ElementDef::Resistor {
            a: inside,
            b: self.iref,
            ohms: SENSE,
        });
        self.reference = (inside, element);
        let listening = build.inputs.len();
        self.output = build.try_pin("SOUT|DOUT").map(|node| {
            self.chained = build.design.nodes[node].pins > 1;
            PushPull::new(build, node, supply)
        });
        for (channel, wired) in self.outputs.iter_mut().enumerate() {
            let Some(node) = build.try_pin(&format!("OUT{channel}")) else {
                continue;
            };
            if build.design.nodes[node].pins <= 1 {
                continue;
            }
            let gate = build.fresh();
            let drive = build.add(ElementDef::Voltage {
                plus: gate,
                minus: ground,
                volts: 0.0,
            });
            build.add(ElementDef::Mosfet {
                drain: node,
                gate,
                source: ground,
                model: Mosfet {
                    polarity: Polarity::N,
                    threshold: THRESHOLD,
                    transconductance: GAIN,
                    modulation: 0.0,
                    body: Diode {
                        saturation: 1e-14,
                        emission: 1.5,
                        series: 1.0,
                        breakdown: None,
                    },
                },
            });
            *wired = Some(drive);
        }
        build.inputs.truncate(listening);
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 3.0;
        if powered != self.powered {
            self.powered = powered;
            (self.shift, self.head, self.count, self.grey) = ([0; BITS], 0, 0, [0; 24]);
            context.voltage(self.reference.1, if powered { VIREF } else { 0.0 });
            if let Some(output) = self.output {
                output.drive(context, powered.then_some(false));
            }
            self.show(context);
        }
        if self.reference(context) || node == self.blank {
            self.show(context);
            self.check_current(context);
        }
        let now = (context.level(self.clock), context.level(self.latch));
        let before = std::mem::replace(&mut self.high, now);
        if !self.powered {
            return;
        }
        if now.0 && !before.0 {
            self.shift_in(u8::from(context.level(self.input)));
        } else if !now.0 && before.0 {
            // SOUT changes on the falling edge and gives the oldest bit.
            if let Some(output) = self.output {
                output.drive(context, Some(self.shift[self.head] != 0));
            }
        }
        if now.1 && !before.1 {
            if !self.count.is_multiple_of(BITS) {
                let words = format!(
                    "XLAT of {} after {} bits, not whole sets of 288: the values land in the wrong outputs",
                    self.name, self.count
                );
                self.note(context, 1, "xlat-short", words);
            }
            self.count = 0;
            // Output 23 comes first, its highest bit first.
            for (index, grey) in self.grey.iter_mut().enumerate() {
                let first = 12 * (23 - index);
                *grey = (0..12).fold(0, |value, bit| {
                    value << 1 | u16::from(self.shift[(self.head + first + bit) % BITS])
                });
            }
            self.show(context);
            self.check_current(context);
        }
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        // SOUT changes with every clock.
        let apart = ![self.clock, self.input]
            .iter()
            .any(|node| [self.latch, self.blank].contains(node));
        (!self.chained && apart).then_some((self.clock, self.input, true))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        // Power is looked at when an input changes, and rows may be the first that comes.
        self.input(context, self.clock, 0.0);
        if !self.powered {
            return;
        }
        for bit in (0..count).rev() {
            self.shift_in((bits >> bit & 1) as u8);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if !self.looked && self.blank_open {
            let words = format!("BLANK of {} is not connected: tie it to ground or to a pin", self.name);
            self.note(context, 2, "blank-open", words);
        }
        self.looked = true;
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "pwm",
            "frequency": 4e6 / 4096.0,
            "duty": self.grey.map(|grey| f64::from(grey) / 4095.0),
            "amps": self.set,
        })
    }
}
