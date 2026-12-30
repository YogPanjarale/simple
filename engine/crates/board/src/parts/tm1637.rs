//! TM1637 (Titan Micro): four digits on a two-wire bus of its own.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::Ps;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "tm1637" => boxed(Tm1637::default()),
        _ => None,
    }
}

/// Until the chip has moved the data line after a clock edge; our own choice.
const DELAY: Ps = 100_000;

#[derive(Default)]
struct Tm1637 {
    supply: NodeId,
    ground: NodeId,
    clock: NodeId,
    data: NodeId,
    output: PushPull,
    /// Levels of clock and data when they were last looked at.
    lines: [bool; 2],
    /// Between a start and a stop.
    listening: bool,
    byte: u8,
    bits: u8,
    /// The chip holds the data line low to answer.
    answers: bool,
    /// The next byte is the first one after a start: a command.
    first: bool,
    /// The bytes that follow go into the digits.
    writing: bool,
    fixed: bool,
    address: usize,
    segments: [u8; 6],
    on: bool,
    brightness: u8,
}

impl Tm1637 {
    fn take(&mut self, byte: u8) {
        if !self.first {
            if self.writing && self.address < 6 {
                self.segments[self.address] = byte;
                if !self.fixed {
                    self.address += 1;
                }
            }
            return;
        }
        self.first = false;
        self.writing = false;
        match byte >> 6 {
            // Data command: bit 2 keeps the address. Bit 1 reads keys, which the module lacks.
            0b01 => self.fixed = byte & 4 != 0,
            0b10 => {
                self.on = byte & 8 != 0;
                self.brightness = byte & 7;
            }
            0b11 => {
                self.address = (byte & 7) as usize;
                self.writing = true;
            }
            _ => {}
        }
    }
}

impl Device for Tm1637 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        self.clock = build.pin("CLK");
        self.data = build.pin("DIO");
        build.power(self.supply, self.ground, 3.0, 5.5, "TM1637 data sheet".into());
        // The libraries let go of a line to make it high: the module pulls both up.
        for line in [self.clock, self.data] {
            build.add(ElementDef::Resistor {
                a: line,
                b: self.supply,
                ohms: 10e3,
            });
        }
        self.output = PushPull::new(build, self.data, self.supply);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let ground = context.volts(self.ground);
        let supply = context.volts(self.supply) - ground;
        if supply < 2.5 {
            self.listening = false;
            self.on = false;
            return;
        }
        // A line pulled up to 5 V by the module and driven with 3.3 V still counts as high.
        let lines = [self.clock, self.data].map(|node| context.volts(node) - ground > 1.8);
        let [clock, data] = lines;
        let [clock_was, data_was] = std::mem::replace(&mut self.lines, lines);
        if clock && clock_was && data != data_was {
            // Data that moves while the clock is high: a start or a stop.
            self.listening = !data;
            self.first = true;
            self.bits = 0;
            self.byte = 0;
        } else if self.listening && clock && !clock_was {
            if self.bits < 8 {
                // The low bit goes first.
                self.byte |= (data as u8) << self.bits;
            }
            self.bits += 1;
        } else if self.listening && !clock && clock_was {
            if self.bits == 8 {
                self.answers = true;
                context.timer(0, DELAY);
            } else if self.bits == 9 {
                self.answers = false;
                context.timer(0, DELAY);
                self.take(self.byte);
                self.bits = 0;
                self.byte = 0;
            }
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.output.drive(context, self.answers.then_some(false));
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "tm1637", "segments": self.segments, "on": self.on, "brightness": self.brightness })
    }
}
