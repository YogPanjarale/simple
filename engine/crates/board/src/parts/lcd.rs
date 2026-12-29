//! HD44780 character display, on its own pins or behind a PCF8574 on I2C.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, I2cAddress, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "lcd" => boxed(Lcd {
            columns: (spec.num("cols", 16.0) as usize).clamp(8, 40),
            rows: (spec.num("rows", 2.0) as usize).clamp(1, 4),
            supply: 0,
            ground: 0,
            pins: None,
            wire: None,
            address: spec.num("addr", 39.0) as u8,
            port: 0,
            powered: false,
            strobe: false,
            memory: Memory::default(),
            told: false,
            spec: spec.clone(),
        }),
        _ => None,
    }
}

/// Table 6 of the data sheet, at the usual 270 kHz.
const SHORT: Ps = 37 * US;
const LONG: Ps = 1520 * US;
/// The controller sets itself up after power comes.
const WAKES: Ps = 10 * MS;

struct Pins {
    select: NodeId,
    read: Option<NodeId>,
    enable: NodeId,
    data: [Option<NodeId>; 8],
    light: Option<(NodeId, NodeId)>,
}

/// What a loss of power clears.
struct Memory {
    text: [u8; 128],
    glyphs: [[u8; 8]; 8],
    /// Place of the next character, or of the next row of an own character.
    at: usize,
    glyph: Option<usize>,
    four_bits: bool,
    high_half: Option<u8>,
    on: bool,
    backwards: bool,
    follows: bool,
    /// So many places the display is shifted to the left.
    shift: usize,
    ready: Ps,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            text: [b' '; 128],
            glyphs: [[0; 8]; 8],
            at: 0,
            glyph: None,
            four_bits: false,
            high_half: None,
            on: false,
            backwards: false,
            follows: false,
            shift: 0,
            ready: 0,
        }
    }
}

struct Lcd {
    spec: Spec,
    columns: usize,
    rows: usize,
    supply: NodeId,
    ground: NodeId,
    pins: Option<Pins>,
    wire: Option<I2cWire>,
    address: u8,
    /// Last byte written to the PCF8574.
    port: u8,
    powered: bool,
    strobe: bool,
    memory: Memory,
    told: bool,
}

impl Memory {
    fn moves(&mut self, backwards: bool) {
        // Two lines of 40 characters, at 0x00 and at 0x40.
        self.at = match (self.at, backwards) {
            (0x27, false) => 0x40,
            (0x67, false) => 0,
            (0, true) => 0x67,
            (0x40, true) => 0x27,
            (at, false) => (at + 1) & 127,
            (at, true) => at - 1,
        };
    }

    fn slides(&mut self, right: bool) {
        self.shift = (self.shift + if right { 39 } else { 1 }) % 40;
    }

    fn character(&mut self, byte: u8) {
        if let Some(at) = self.glyph {
            self.glyphs[at / 8][at % 8] = byte & 31;
            self.glyph = Some(if self.backwards { at + 63 } else { at + 1 } % 64);
            return;
        }
        self.text[self.at] = byte;
        self.moves(self.backwards);
        if self.follows {
            self.slides(self.backwards);
        }
    }

    fn command(&mut self, byte: u8) {
        match byte {
            0x80.. => (self.at, self.glyph) = (byte as usize & 127, None),
            0x40.. => self.glyph = Some(byte as usize & 63),
            0x20.. => self.four_bits = byte & 0x10 == 0,
            0x10.. if byte & 8 != 0 => self.slides(byte & 4 != 0),
            0x10.. => self.moves(byte & 4 == 0),
            0x08.. => self.on = byte & 4 != 0,
            0x04.. => (self.backwards, self.follows) = (byte & 2 == 0, byte & 1 != 0),
            0x02.. => (self.at, self.shift, self.glyph) = (0, 0, None),
            1 => {
                self.text = [b' '; 128];
                (self.at, self.shift, self.glyph, self.backwards) = (0, 0, None, false);
            }
            0 => {}
        }
    }
}

impl Lcd {
    fn takes(&mut self, context: &mut Context, character: bool, byte: u8) {
        let memory = &mut self.memory;
        let byte = match (memory.four_bits, memory.high_half.take()) {
            (false, _) => byte,
            // The upper half comes first.
            (true, None) => {
                memory.high_half = Some(byte & 0xf0);
                return;
            }
            (true, Some(high)) => high | byte >> 4,
        };
        if context.t < memory.ready && !self.told {
            self.told = true;
            context.note(
                Severity::Warning,
                "lcd-busy",
                format!(
                    "got {byte:#04x} {} us before the command before it was done; {}",
                    (memory.ready - context.t).div_ceil(US),
                    self.spec.source
                ),
            );
        }
        if character {
            memory.character(byte);
        } else {
            memory.command(byte);
        }
        let long = !character && (1..4).contains(&byte);
        memory.ready = context.t + if long { LONG } else { SHORT };
    }

    fn check_power(&mut self, context: &mut Context) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= self.spec.num("works", 2.7);
        if powered != self.powered {
            self.powered = powered;
            self.memory = Memory {
                ready: context.t + WAKES,
                ..Memory::default()
            };
        }
    }

    fn line(&self, row: usize) -> String {
        let memory = &self.memory;
        let first = if row >= 2 { self.columns } else { 0 };
        (0..self.columns)
            .map(|column| {
                let at = row % 2 * 0x40 + (first + column + memory.shift) % 40;
                if memory.on { memory.text[at] as char } else { ' ' }
            })
            .collect()
    }
}

impl I2cModel for Lcd {
    fn start(&mut self, _context: &mut Context, address: u8, _read: bool) -> bool {
        address == self.address
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        // P0 is RS, P1 RW, P2 E, P3 the light, P4 to P7 are D4 to D7.
        let before = std::mem::replace(&mut self.port, byte);
        if before & 4 != 0 && byte & 4 == 0 && before & 2 == 0 {
            self.takes(context, before & 1 != 0, before & 0xf0);
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        self.port
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Lcd {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VDD|VCC|2");
        self.ground = build.pin("VSS|GND|1");
        let (min, max) = (self.spec.num("min", 4.5), self.spec.num("max", 5.5));
        build.power(self.supply, self.ground, min, max, self.spec.source.clone());
        build.timer(0, 0);
        // Some 1.5 mA for the controller.
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: 3.3e3,
        });
        if build.has("SDA") {
            let (scl, sda) = (build.pin("SCL"), build.pin("SDA"));
            // The board with the PCF8574 brings the resistors of the bus along.
            let ohms = self.spec.num("pullup", 4.7e3);
            for line in [scl, sda] {
                build.add(ElementDef::Resistor {
                    a: self.supply,
                    b: line,
                    ohms,
                });
            }
            self.wire = Some(I2cWire::new(build, scl, sda));
            return;
        }
        let light = (build.has("A|LED+|15") && build.has("K|LED-|16"))
            .then(|| (build.pin("A|LED+|15"), build.pin("K|LED-|16")));
        if let Some((a, b)) = light {
            // About 15 mA at 5 V, with the resistor on the module. Typical.
            build.add(ElementDef::Resistor { a, b, ohms: 330.0 });
        }
        self.pins = Some(Pins {
            select: build.pin("RS|4"),
            read: build.try_pin("RW|R/W|5"),
            enable: build.pin("E|EN|6"),
            data: std::array::from_fn(|bit| build.try_pin(&format!("D{bit}|DB{bit}|{}", 7 + bit))),
            light,
        });
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        if !self.powered {
            return;
        }
        if let Some(mut wire) = self.wire.take() {
            wire.input(context, node, self);
            self.wire = Some(wire);
        }
        let Some(pins) = &self.pins else { return };
        // It takes what lies on its pins when E falls.
        let strobe = context.level(pins.enable);
        let falls = self.strobe && !strobe;
        self.strobe = strobe;
        if falls && !pins.read.is_some_and(|read| context.level(read)) {
            let bit = |bit: usize| pins.data[bit].is_some_and(|node| context.level(node)) as u8;
            let byte = (0..8).fold(0, |byte, index| byte | bit(index) << index);
            let character = context.level(pins.select);
            self.takes(context, character, byte);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.check_power(context);
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        self.wire.as_ref().map(|wire| I2cAddress {
            address: self.address,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn state(&self, seen: &Seen) -> Value {
        let light = match &self.pins {
            Some(pins) => pins
                .light
                .is_some_and(|(plus, minus)| seen.volts[plus] - seen.volts[minus] > 2.0),
            None => self.powered && self.port & 8 != 0,
        };
        json!({
            "kind": "text",
            "on": self.memory.on,
            "light": light,
            "lines": (0..self.rows).map(|row| self.line(row)).collect::<Vec<_>>(),
            "glyphs": self.memory.glyphs,
        })
    }
}
