//! ILI9341 colour TFT controller, 240 x 320, on 4-line serial SPI. Section numbers are those of
//! the ILI9341 datasheet.

use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, Picture, Seen};
use serde_json::{Value, json};
use std::collections::VecDeque;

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
            memory: vec![0; WIDTH * HEIGHT * 3],
            registers: Registers::default(),
            command: 0,
            arguments: Vec::new(),
            reply: VecDeque::new(),
            flip: (spec.num("flipx", 0.0) != 0.0, spec.num("flipy", 0.0) != 0.0),
            transposed: spec.num("swapxy", 0.0) != 0.0,
            version: 0,
        }),
        _ => None,
    }
}

const WIDTH: usize = 240;
const HEIGHT: usize = 320;

/// MADCTL bits (8.2.29).
const MY: u8 = 0x80;
const MX: u8 = 0x40;
const MV: u8 = 0x20;
const BGR: u8 = 0x08;

/// What a reset puts back, each to the value of its command's table in chapter 8.
struct Registers {
    sleeping: bool,
    on: bool,
    inverted: bool,
    access: u8,
    sixteen: bool,
    columns: (usize, usize),
    pages: (usize, usize),
    /// Column and page of the next pixel.
    at: (usize, usize),
    /// Top fixed area and scrolling area in lines, and the line that the area starts with.
    fixed: usize,
    scrolled: usize,
    start: usize,
    scrolling: bool,
}

impl Default for Registers {
    fn default() -> Self {
        Self {
            sleeping: true,
            on: false,
            inverted: false,
            access: 0,
            sixteen: false,
            columns: (0, WIDTH - 1),
            pages: (0, HEIGHT - 1),
            at: (0, 0),
            fixed: 0,
            scrolled: HEIGHT,
            start: 0,
            scrolling: false,
        }
    }
}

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
    /// Frame memory, red, green and blue of each pixel.
    memory: Vec<u8>,
    registers: Registers,
    command: u8,
    /// Parameters so far, or the bytes of the pixel that is coming in.
    arguments: Vec<u8>,
    /// What the next bytes of a read give.
    reply: VecDeque<u8>,
    flip: (bool, bool),
    transposed: bool,
    version: u64,
}

/// Six bits of a colour over the whole range of a byte.
fn wide(six: u8) -> u8 {
    six << 2 | six >> 4
}

impl Ili9341 {
    fn command(&mut self, command: u8) {
        self.command = command;
        self.arguments.clear();
        self.reply.clear();
        let registers = &mut self.registers;
        let shown = (
            registers.sleeping,
            registers.on,
            registers.inverted,
            registers.scrolling,
        );
        match command {
            0x01 => {
                // A software reset leaves the memory and the access control as they are.
                let access = registers.access;
                *registers = Registers {
                    access,
                    ..Registers::default()
                };
                self.version += 1;
                return;
            }
            0x10 => registers.sleeping = true,
            0x11 => registers.sleeping = false,
            0x13 => registers.scrolling = false,
            0x20 => registers.inverted = false,
            0x21 => registers.inverted = true,
            0x28 => registers.on = false,
            0x29 => registers.on = true,
            0x2c => registers.at = (registers.columns.0, registers.pages.0),
            // Reads (8.2): a dummy byte comes first where there are several.
            0x04 => self.reply.extend([0, 0, 0, 0]),
            0x0a => self.reply.push_back(
                0x08 | (registers.on as u8) << 2 | (!registers.sleeping as u8) << 4 | (registers.sleeping as u8) << 7,
            ),
            0x0b => self.reply.push_back(registers.access),
            0x0c => self.reply.push_back(if registers.sixteen { 5 } else { 6 }),
            0xd3 => self.reply.extend([0, 0x00, 0x93, 0x41]),
            0xda..=0xdc => self.reply.push_back(0),
            _ => {}
        }
        if shown
            != (
                registers.sleeping,
                registers.on,
                registers.inverted,
                registers.scrolling,
            )
        {
            self.version += 1;
        }
    }

    fn data(&mut self, byte: u8) {
        if matches!(self.command, 0x2c | 0x3c) {
            return self.colour(byte);
        }
        // Commands that are not listed here take their parameters and nothing changes.
        let wanted = match self.command {
            0x36 | 0x3a => 1,
            0x37 => 2,
            0x2a | 0x2b => 4,
            0x33 => 6,
            _ => return,
        };
        if self.arguments.len() == wanted {
            return;
        }
        self.arguments.push(byte);
        if self.arguments.len() < wanted {
            return;
        }
        let bytes = self.arguments.clone();
        let word = |index: usize| (bytes[index] as usize) << 8 | bytes[index + 1] as usize;
        let registers = &mut self.registers;
        match self.command {
            0x2a => registers.columns = (word(0), word(2)),
            0x2b => registers.pages = (word(0), word(2)),
            0x33 => (registers.fixed, registers.scrolled) = (word(0), word(2)),
            0x36 => {
                registers.access = bytes[0];
                self.version += 1;
            }
            0x37 => {
                (registers.start, registers.scrolling) = (word(0), true);
                self.version += 1;
            }
            _ => registers.sixteen = bytes[0] & 7 == 5,
        }
    }

    /// One byte of a pixel: two of them in 16 bit (7.6.6), three in 18 bit (7.6.8).
    fn colour(&mut self, byte: u8) {
        self.arguments.push(byte);
        let registers = &self.registers;
        let rgb = match self.arguments[..] {
            [high, low] if registers.sixteen => {
                let word = (high as u16) << 8 | low as u16;
                let five = |part: u16| (part as u8 & 31) << 1 | (part as u8 & 31) >> 4;
                [wide(five(word >> 11)), wide((word >> 5) as u8 & 63), wide(five(word))]
            }
            [red, green, blue] => [wide(red >> 2), wide(green >> 2), wide(blue >> 2)],
            _ => return,
        };
        self.arguments.clear();
        let (column, page) = registers.at;
        // Exchange first, then mirror the columns and rows of the memory (7.1, address mapping).
        let (x, y) = if registers.access & MV != 0 {
            (page, column)
        } else {
            (column, page)
        };
        if x < WIDTH && y < HEIGHT {
            let x = if registers.access & MX != 0 { WIDTH - 1 - x } else { x };
            let y = if registers.access & MY != 0 { HEIGHT - 1 - y } else { y };
            let at = (y * WIDTH + x) * 3;
            if self.memory[at..at + 3] != rgb {
                self.memory[at..at + 3].copy_from_slice(&rgb);
                self.version += 1;
            }
        }
        let registers = &mut self.registers;
        registers.at = if column < registers.columns.1 {
            (column + 1, page)
        } else if page < registers.pages.1 {
            (registers.columns.0, page + 1)
        } else {
            (registers.columns.0, registers.pages.0)
        };
    }

    /// The line of the memory that a line of the glass shows (8.2.25, 8.2.30).
    fn line(&self, line: usize) -> usize {
        let registers = &self.registers;
        let (fixed, scrolled) = (registers.fixed, registers.scrolled);
        if !registers.scrolling || scrolled == 0 || line < fixed || line >= fixed + scrolled {
            return line;
        }
        let ahead = registers.start as isize - fixed as isize;
        (fixed + (line as isize - fixed as isize + ahead).rem_euclid(scrolled as isize) as usize) % HEIGHT
    }

    /// The glass as it is looked at. On the usual modules the columns run from the right and the
    /// filters are in the order blue, green, red: libraries set MX and BGR for upright pictures
    /// in the right colours.
    fn glass(&self) -> Vec<u8> {
        let registers = &self.registers;
        let mut rgb = vec![0; WIDTH * HEIGHT * 3];
        if !self.powered || registers.sleeping || !registers.on {
            return rgb;
        }
        let invert = if registers.inverted { 0xff } else { 0 };
        let swapped = registers.access & BGR == 0;
        for y in 0..HEIGHT {
            let line = self.line(if self.flip.1 { HEIGHT - 1 - y } else { y });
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
                    rgb[at + part] = self.memory[from + other] ^ invert;
                }
            }
        }
        rgb
    }

    fn blank(&mut self) {
        self.registers = Registers::default();
        self.command = 0;
        self.arguments.clear();
        self.reply.clear();
        self.version += 1;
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
            self.data(byte);
        } else {
            self.command(byte);
        }
        self.reply.pop_front().unwrap_or(0)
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
            self.memory.fill(0);
            self.blank();
        }
        let held = self.reset.is_some_and(|reset| !context.level(reset));
        if held != self.held {
            self.held = held;
            if held {
                self.blank();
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

    fn state(&self, _seen: &Seen) -> Value {
        let (width, height) = if self.transposed {
            (HEIGHT, WIDTH)
        } else {
            (WIDTH, HEIGHT)
        };
        json!({
            "kind": "display",
            "on": self.powered && self.registers.on && !self.registers.sleeping,
            "width": width,
            "height": height,
            "version": self.version,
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
