//! ILI9341 colour TFT controller, 240 x 320, on 4-line serial SPI. Section numbers are those of
//! the ILI9341 datasheet.

use super::dcs::{BGR, Dcs};
use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, Picture, Seen};
use serde_json::{Value, json};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ili9341" => boxed(Ili9341 {
            wire: None,
            cs: 0,
            dc: 0,
            reset: None,
            supply: 0,
            ground: 0,
            powered: false,
            held: false,
            dcs: Dcs::new(WIDTH, HEIGHT, false),
            flip: (spec.num("flipx", 0.0) != 0.0, spec.num("flipy", 0.0) != 0.0),
            transposed: spec.num("swapxy", 0.0) != 0.0,
        }),
        _ => None,
    }
}

const WIDTH: usize = 240;
const HEIGHT: usize = 320;

struct Ili9341 {
    wire: Option<SpiWire>,
    cs: NodeId,
    dc: NodeId,
    reset: Option<NodeId>,
    supply: NodeId,
    ground: NodeId,
    powered: bool,
    /// The RESX pin is low.
    held: bool,
    dcs: Dcs,
    flip: (bool, bool),
    transposed: bool,
}

impl Ili9341 {
    fn command(&mut self, command: u8) {
        self.dcs.command(command);
        // The identification (8.2); a dummy byte comes first where there are several.
        match command {
            0x04 => self.dcs.reply.extend([0, 0, 0, 0]),
            0xd3 => self.dcs.reply.extend([0, 0x00, 0x93, 0x41]),
            0xda..=0xdc => self.dcs.reply.push_back(0),
            _ => {}
        }
    }

    /// The glass as it is looked at. On the usual modules the columns run from the right and the
    /// filters are in the order blue, green, red: libraries set MX and BGR for upright pictures
    /// in the right colours.
    fn glass(&self) -> Vec<u8> {
        let registers = &self.dcs.registers;
        let mut rgb = vec![0; WIDTH * HEIGHT * 3];
        if !self.powered || registers.sleeping || !registers.on {
            return rgb;
        }
        let invert = if registers.inverted { 0xff } else { 0 };
        let swapped = registers.access & BGR == 0;
        for y in 0..HEIGHT {
            let line = self.dcs.line(if self.flip.1 { HEIGHT - 1 - y } else { y });
            for x in 0..WIDTH {
                let column = if self.flip.0 { x } else { WIDTH - 1 - x };
                let from = (line * WIDTH + column) * 3;
                let at = if self.transposed {
                    (x * HEIGHT + y) * 3
                } else {
                    (y * WIDTH + x) * 3
                };
                for part in 0..3 {
                    let other = if swapped { 2 - part } else { part };
                    rgb[at + part] = self.dcs.memory[from + other] ^ invert;
                }
            }
        }
        rgb
    }
}

impl SpiModel for Ili9341 {
    fn select(&mut self, _context: &mut Context, _selected: bool) -> u8 {
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if self.held {
            return 0;
        }
        if context.level(self.dc) {
            self.dcs.data(byte);
        } else {
            self.command(byte);
        }
        self.dcs.reply.pop_front().unwrap_or(0)
    }
}

impl Device for Ili9341 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VDD|VIN");
        self.ground = build.pin("GND|VSS");
        build.leak(self.supply, self.ground);
        self.cs = build.pin("CS");
        self.dc = build.pin("DC|D/C");
        let sck = build.pin("SCK|CLK|SCL");
        let mosi = build.pin("MOSI|SDI|SDA|DIN");
        let miso = build.has("MISO|SDO").then(|| build.pin("MISO|SDO"));
        self.reset = build.has("RST|RESET").then(|| build.pin("RST|RESET"));
        self.wire = Some(SpiWire::new(build, self.supply, self.cs, sck, mosi, miso, 0));
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        // Works from 2.5 V on (VCI, chapter 17). Without it the memory is lost.
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 2.5;
        if powered != self.powered {
            self.powered = powered;
            self.dcs.memory.fill(0);
            self.dcs.blank();
        }
        let held = self.reset.is_some_and(|reset| !context.level(reset));
        if held != self.held {
            self.held = held;
            if held {
                self.dcs.blank();
            }
        }
        if !self.powered {
            return;
        }
        let mut wire = self.wire.take().expect("built");
        // A select pin that is tied low never changes.
        wire.input(context, self.cs, self);
        if node != self.cs {
            wire.input(context, node, self);
        }
        self.wire = Some(wire);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        self.wire.as_ref().map(SpiWire::bit_wires)
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        // Power is looked at when an input changes, and rows may be the first that comes.
        self.input(context, self.wire.as_ref().expect("built").bit_wires().0, 0.0);
        if !self.powered {
            return;
        }
        let mut wire = self.wire.take().expect("built");
        wire.bits(context, bits, count, self);
        self.wire = Some(wire);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let (width, height) = if self.transposed {
            (HEIGHT, WIDTH)
        } else {
            (WIDTH, HEIGHT)
        };
        json!({
            "kind": "display",
            "on": self.powered && self.dcs.registers.on && !self.dcs.registers.sleeping,
            "width": width,
            "height": height,
            "version": self.dcs.version,
        })
    }

    fn picture(&self) -> Option<Picture> {
        let (width, height) = if self.transposed {
            (HEIGHT, WIDTH)
        } else {
            (WIDTH, HEIGHT)
        };
        Some(Picture {
            width: width as u32,
            height: height as u32,
            rgb: self.glass(),
        })
    }
}
