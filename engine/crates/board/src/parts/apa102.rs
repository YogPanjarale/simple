//! APA102 and SK9822: LEDs with a data and a clock line, and a brightness of their own. With
//! `pixels=N` it is a strip of N as one part.
//!
//! Frames as in the APA102 data sheet: 32 zeros, then per LED three ones, five bits of brightness,
//! blue, green and red. Each LED passes the data on half a clock late, so LED k (from 0) has its
//! frame only k/2 clocks after the program sent it: the end frame is there to make those clocks.
//! An SK9822 (`sk=1`) takes the new colour into use only at the next start frame (as measured on
//! the part; its data sheet does not say so clearly).

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Picture, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    if spec.kind != "apa102" {
        return None;
    }
    let pixels = spec.num("pixels", 1.0) as usize;
    if !(1..=MOST_PIXELS).contains(&pixels) {
        return Some(Err(format!("a strip of pixels has 1 to {MOST_PIXELS} of them")));
    }
    boxed(Apa102 {
        spec: spec.clone(),
        sk: spec.num("sk", 0.0) != 0.0,
        supply: 0,
        ground: 0,
        data: 0,
        clock: 0,
        data_out: None,
        clock_out: None,
        current: 0,
        loaded_at: 0.0,
        awake: false,
        high: false,
        clocks: 0,
        zeros: 0,
        framing: false,
        frame: 0,
        bits: 0,
        next: 0,
        pending: Vec::new(),
        colours: vec![[0; 3]; pixels],
        coming: vec![None; pixels],
        silent_at: 0,
        waits: false,
        stray: false,
        told: [false; 2],
        version: 1,
    })
}

const MOST_PIXELS: usize = 1024;
/// A clock that has stopped for this long has ended its transfer. Own choice.
const PAUSE: Ps = 20 * MS;
/// Current of one colour at full brightness and of a dark LED, typical; not from a data sheet table.
const COLOUR_AMPS: f64 = 20e-3;
const DARK: f64 = 1e-3;
const OUTPUT_OHMS: f64 = 50.0;

struct Apa102 {
    spec: Spec,
    sk: bool,
    supply: NodeId,
    ground: NodeId,
    data: NodeId,
    clock: NodeId,
    data_out: Option<ElId>,
    clock_out: Option<ElId>,
    current: ElId,
    loaded_at: f64,
    awake: bool,
    high: bool,
    /// Rising edges so far.
    clocks: u64,
    zeros: u32,
    /// A start frame has come and LED frames may follow.
    framing: bool,
    frame: u32,
    bits: u32,
    /// The LED whose frame comes now.
    next: usize,
    /// Frames on the way: the clock that brings them to their LED, the LED, its colour.
    pending: Vec<(u64, usize, [u8; 3])>,
    colours: Vec<[u8; 3]>,
    /// What an SK9822 has but does not show yet.
    coming: Vec<Option<[u8; 3]>>,
    silent_at: Ps,
    waits: bool,
    /// Ones came without a start frame.
    stray: bool,
    told: [bool; 2],
    version: u64,
}

impl Apa102 {
    fn supply_volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn set_current(&mut self, context: &mut Context) {
        let sum: u32 = self.colours.iter().flatten().map(|&part| u32::from(part)).sum();
        let light = self.spec.num("led", COLOUR_AMPS) * f64::from(sum) / 255.0;
        self.loaded_at = self.supply_volts(context);
        let amps = if self.awake {
            DARK * self.colours.len() as f64 + light
        } else {
            0.0
        };
        context.load(self.current, amps, self.loaded_at);
    }

    fn show(&mut self, context: &mut Context, pixel: usize, colour: [u8; 3]) {
        if self.colours[pixel] != colour {
            self.colours[pixel] = colour;
            self.version += 1;
            self.set_current(context);
        }
    }

    fn bit(&mut self, context: &mut Context, one: bool) {
        self.clocks += 1;
        self.zeros = if one { 0 } else { self.zeros + 1 };
        if self.framing && (self.bits > 0 || one) && self.next < self.colours.len() {
            self.frame = self.frame << 1 | u32::from(one);
            self.bits += 1;
            if self.bits == 32 {
                let [start, blue, green, red] = self.frame.to_be_bytes();
                // The brightness lowers the current of all three colours.
                let bright = u32::from(start & 31);
                let colour = [red, green, blue].map(|part| (u32::from(part) * bright / 31) as u8);
                if start >> 5 == 7 {
                    let due = self.clocks + self.next.div_ceil(2) as u64;
                    self.pending.push((due, self.next, colour));
                }
                self.next += 1;
                (self.bits, self.frame) = (0, 0);
            }
        } else if one && !self.framing {
            self.stray = true;
        }
        if self.zeros == 32 {
            (self.framing, self.next, self.bits, self.frame) = (true, 0, 0, 0);
            for pixel in 0..self.coming.len() {
                if let Some(colour) = self.coming[pixel].take() {
                    self.show(context, pixel, colour);
                }
            }
        }
        while self.pending.first().is_some_and(|(due, ..)| *due <= self.clocks) {
            let (_, pixel, colour) = self.pending.remove(0);
            if self.sk {
                self.coming[pixel] = Some(colour);
            } else {
                self.show(context, pixel, colour);
            }
        }
        self.silent_at = context.t + PAUSE;
        if !self.waits {
            self.waits = true;
            context.timer(0, PAUSE);
        }
    }

    fn paused(&mut self, context: &mut Context) {
        if self.told[0] {
        } else if let Some(&(due, pixel, _)) = self.pending.last() {
            self.told[0] = true;
            context.note(
                Severity::Warning,
                "end-frame",
                format!(
                    "LED {pixel} has not got its colour: it needs {} more clocks. Send an end frame of at least half a clock for each LED; {}",
                    due - self.clocks,
                    self.spec.source
                ),
            );
        } else if self
            .coming
            .iter()
            .zip(&self.colours)
            .any(|(coming, shown)| coming.is_some_and(|colour| colour != *shown))
        {
            self.told[0] = true;
            context.note(
                Severity::Warning,
                "not-latched",
                format!(
                    "the new colours wait for the next start frame: end with 32 zeros and then half a clock for each LED; {}",
                    self.spec.source
                ),
            );
        }
        if self.stray && !self.framing && !self.told[1] {
            self.told[1] = true;
            context.note(
                Severity::Warning,
                "no-start-frame",
                format!(
                    "data came with no start frame of 32 zeros before it; {}",
                    self.spec.source
                ),
            );
        }
    }
}

impl Device for Apa102 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VDD|5V|+5V");
        self.ground = build.pin("GND|VSS");
        self.data = build.pin("DI|SDI|DIN|DAT");
        self.clock = build.pin("CI|CKI|CLK|CIN|SCK");
        let (supply, ground) = (self.supply, self.ground);
        let source = self.spec.source.clone();
        let (min, max) = (self.spec.num("min", 4.5), self.spec.num("max", 5.5));
        build.power(supply, ground, min, max, source.clone());
        for (name, node) in [("DI", self.data), ("CI", self.clock)] {
            build.logic(name, node, supply, ground, Levels::Supply(0.3, 0.7), source.clone());
        }
        self.current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        // Outputs for a strip that goes on.
        let output = |build: &mut Build, names: &str| {
            let listening = build.inputs.len();
            let node = build.try_pin(names);
            build.inputs.truncate(listening);
            node.filter(|&node| build.design.nodes[node].pins > 1).map(|node| {
                let inside = build.fresh();
                let source = build.add(ElementDef::Voltage {
                    plus: inside,
                    minus: ground,
                    volts: 0.0,
                });
                build.add(ElementDef::Resistor {
                    a: inside,
                    b: node,
                    ohms: OUTPUT_OHMS,
                });
                source
            })
        };
        self.data_out = output(build, "DO|SDO|DOUT");
        self.clock_out = output(build, "CO|CKO|COUT");
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        let supply = self.supply_volts(context);
        let awake = supply >= self.spec.num("works", 3.0);
        if awake != self.awake {
            self.awake = awake;
            self.colours.fill([0; 3]);
            self.coming.fill(None);
            self.pending.clear();
            (self.framing, self.zeros, self.bits, self.stray) = (false, 0, 0, false);
            self.version += 1;
            self.set_current(context);
        } else if awake && (supply - self.loaded_at).abs() > 0.02 * supply {
            self.set_current(context);
        }
        if node != self.clock {
            return;
        }
        let high = awake && context.volts(self.clock) - context.volts(self.ground) > 0.5 * supply;
        if high == self.high {
            return;
        }
        self.high = high;
        // Once every LED here has its frame, what follows goes on to the next strip.
        let pass = self.framing && self.next >= self.colours.len();
        if high {
            let one = context.volts(self.data) - context.volts(self.ground) > 0.5 * supply;
            self.bit(context, one);
        } else if let Some(output) = self.data_out {
            let one = context.volts(self.data) - context.volts(self.ground) > 0.5 * supply;
            context.voltage(output, if one && pass { supply } else { 0.0 });
        }
        if let Some(output) = self.clock_out {
            context.voltage(output, if high { supply } else { 0.0 });
        }
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        // Outputs for a strip that goes on change with every clock.
        (self.data_out.is_none() && self.clock_out.is_none()).then_some((self.clock, self.data, true))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        // Power is looked at when an input changes, and rows may be the first that comes.
        self.input(context, self.clock, 0.0);
        if !self.awake {
            return;
        }
        for bit in (0..count).rev() {
            self.bit(context, bits >> bit & 1 != 0);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.waits = context.t < self.silent_at;
        if self.waits {
            context.timer(0, self.silent_at - context.t);
        } else {
            self.paused(context);
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state = json!({ "kind": "rgb", "rgb": self.colours[0], "version": self.version });
        if self.colours.len() > 1 {
            state["leds"] = json!(self.colours);
        }
        state
    }

    fn picture(&self) -> Option<Picture> {
        const CELL: usize = 8;
        let columns = self.colours.len().min(32);
        let (width, height) = (columns * CELL, self.colours.len().div_ceil(columns) * CELL);
        let mut rgb = [16u8; 3].repeat(width * height);
        for (index, colour) in self.colours.iter().enumerate() {
            // A little of the dark board stays in an LED that is off; the eye sees weak light as more.
            let shown = colour.map(|part| (40.0 + 215.0 * (f64::from(part) / 255.0).powf(1.0 / 2.2)) as u8);
            let shown = if *colour == [0; 3] { [40; 3] } else { shown };
            let (x, y) = (index % columns * CELL, index / columns * CELL);
            for y in y + 1..y + CELL - 1 {
                for x in x + 1..x + CELL - 1 {
                    rgb[3 * (y * width + x)..][..3].copy_from_slice(&shown);
                }
            }
        }
        Some(Picture {
            width: width as u32,
            height: height as u32,
            rgb,
        })
    }
}
