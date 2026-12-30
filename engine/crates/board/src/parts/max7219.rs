//! 8 x 8 LED modules with a MAX7219 each, in a chain of `chain` of them. Register names and table
//! numbers are those of the MAX7219/MAX7221 datasheet.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "max7219" {
        return None;
    }
    let chain = spec.num("chain", 1.0) as usize;
    if !(1..=MOST_MODULES).contains(&chain) {
        return Some(Err(format!("a chain of LED modules has 1 to {MOST_MODULES} of them")));
    }
    boxed(Max7219 {
        modules: vec![Module::default(); chain],
        // How the digits and segments reach the LEDs: the hardware pages of the MD_MAX72XX
        // library, "Parola Custom Module" and "FC-16 Module".
        fc16: spec.text("layout", "parola") == "fc16",
        supply: 0,
        ground: 0,
        clock: 0,
        data: 0,
        load: 0,
        output: None,
        chained: false,
        current: 0,
        high: (false, false),
        powered: false,
    })
}

const MOST_MODULES: usize = 32;

/// Peak current of a segment with the 10 kohm of the usual modules (table 11).
const SEGMENT_AMPS: f64 = 40e-3;

/// Segments of the Code B font (table 2): DP A B C D E F G from the top bit down.
const FONT: [u8; 16] = [
    0x7e, 0x30, 0x6d, 0x79, 0x33, 0x5b, 0x5f, 0x70, 0x7f, 0x7b, 0x01, 0x4f, 0x37, 0x0e, 0x67, 0x00,
];

/// The registers of one chip, as they are after power-up: everything zero, so it is in shutdown
/// and scans one digit.
#[derive(Clone, Default)]
struct Module {
    shift: u16,
    digits: [u8; 8],
    decode: u8,
    intensity: u8,
    limit: u8,
    awake: bool,
    test: bool,
}

impl Module {
    /// Segments that are lit of a digit.
    fn lit(&self, digit: usize) -> u8 {
        if self.test {
            return 0xff;
        }
        if !self.awake || digit > self.limit as usize {
            return 0;
        }
        let value = self.digits[digit];
        if self.decode >> digit & 1 != 0 {
            FONT[(value & 15) as usize] | value & 0x80
        } else {
            value
        }
    }

    /// Share of the time for which a lit LED is on, of 1 for all of it (table 7); a test is at
    /// full intensity.
    fn duty(&self) -> f64 {
        if self.test {
            31.0 / 32.0
        } else {
            (2 * self.intensity + 1) as f64 / 32.0
        }
    }

    fn amps(&self) -> f64 {
        if !self.awake && !self.test {
            return 150e-6;
        }
        let lit: u32 = (0..8).map(|digit| self.lit(digit).count_ones()).sum();
        let scanned = if self.test { 8 } else { self.limit + 1 };
        8e-3 + SEGMENT_AMPS * lit as f64 * self.duty() / scanned as f64
    }

    fn latch(&mut self) {
        let [address, value] = self.shift.to_be_bytes();
        match address & 15 {
            digit @ 1..=8 => self.digits[digit as usize - 1] = value,
            9 => self.decode = value,
            10 => self.intensity = value & 15,
            11 => self.limit = value & 7,
            12 => self.awake = value & 1 != 0,
            15 => self.test = value & 1 != 0,
            // 0 is the no-op that lets a word reach a chip further on.
            _ => {}
        }
    }
}

struct Max7219 {
    /// The one that DIN goes into comes first.
    modules: Vec<Module>,
    fc16: bool,
    supply: NodeId,
    ground: NodeId,
    clock: NodeId,
    data: NodeId,
    load: NodeId,
    output: Option<PushPull>,
    /// DOUT is wired to something.
    chained: bool,
    current: ElId,
    /// Levels of the clock and of LOAD.
    high: (bool, bool),
    powered: bool,
}

impl Max7219 {
    fn draw(&self, context: &mut Context) {
        let amps = if self.powered {
            self.modules.iter().map(Module::amps).sum()
        } else {
            0.0
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    /// One clock moves a bit through the whole chain.
    fn shift_in(&mut self, mut carry: u16) {
        for module in &mut self.modules {
            let out = module.shift >> 15;
            module.shift = module.shift << 1 | carry;
            carry = out;
        }
    }

    /// The module furthest from DIN is at the left; row 0 is at the top.
    fn picture(&self) -> Vec<String> {
        (0..8)
            .map(|row| {
                let modules = self.modules.iter().rev();
                modules
                    .flat_map(|module| {
                        let segments = if self.powered { module.lit(row) } else { 0 };
                        (0..8).map(move |x| {
                            let bit = if self.fc16 { 7 - x } else { x };
                            if segments >> bit & 1 != 0 { '#' } else { '.' }
                        })
                    })
                    .collect()
            })
            .collect()
    }
}

impl Device for Max7219 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|V+");
        self.ground = build.pin("GND|VSS");
        self.data = build.pin("DIN");
        self.load = build.pin("CS|LOAD");
        self.clock = build.pin("CLK|SCK");
        let (supply, ground) = (self.supply, self.ground);
        build.power(supply, ground, 4.0, 5.5, "MAX7219 datasheet".into());
        // Logic inputs: 3.5 V is high and 0.8 V low, here as shares of 5 V.
        for (name, node) in [("DIN", self.data), ("CS", self.load), ("CLK", self.clock)] {
            let levels = Levels::Supply(0.16, 0.7);
            build.logic(name, node, supply, ground, levels, "MAX7219 datasheet".into());
        }
        self.current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        self.output = build.has("DOUT").then(|| {
            let output = build.pin("DOUT");
            self.chained = build.design.nodes[output].pins > 1;
            PushPull::new(build, output, supply)
        });
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 4.0;
        if powered != self.powered {
            self.powered = powered;
            self.modules.fill(Module::default());
            if let Some(output) = self.output {
                output.drive(context, powered.then_some(false));
            }
            self.draw(context);
        }
        let now = (context.level(self.clock), context.level(self.load));
        let before = std::mem::replace(&mut self.high, now);
        if !self.powered {
            return;
        }
        // The shift registers run whatever LOAD says; its rising edge takes their words.
        if now.0 && !before.0 {
            self.shift_in(context.level(self.data) as u16);
        } else if !now.0 && before.0 {
            // DOUT changes on the falling edge, 16.5 clocks after the bit went in.
            if let Some(output) = self.output {
                let last = self.modules.last().expect("at least one");
                output.drive(context, Some(last.shift & 0x8000 != 0));
            }
        }
        if now.1 && !before.1 {
            self.modules.iter_mut().for_each(Module::latch);
            self.draw(context);
        }
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        // DOUT changes with every clock.
        let apart = ![self.clock, self.data].contains(&self.load);
        (!self.chained && apart).then_some((self.clock, self.data, true))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        // Power is looked at when an input changes, and rows may be the first that comes.
        self.input(context, self.clock, 0.0);
        if !self.powered {
            return;
        }
        for bit in (0..count).rev() {
            self.shift_in((bits >> bit & 1) as u16);
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "matrix",
            "width": 8 * self.modules.len(),
            "height": 8,
            "picture": self.picture(),
            // Brightness of each module from left to right.
            "duty": self.modules.iter().rev().map(Module::duty).collect::<Vec<_>>(),
        })
    }
}
