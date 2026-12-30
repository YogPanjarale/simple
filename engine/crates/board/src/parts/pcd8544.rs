//! PCD8544 controller of the 84 x 48 display of the Nokia 5110. Section numbers are those of the
//! Philips PCD8544 datasheet of 1999.

use super::spi::{SpiModel, SpiWire};
use super::wires::{self, Loose};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "pcd8544" => boxed(Pcd8544 {
            spec: spec.clone(),
            chip: Chip::new(),
            wire: None,
            cs: 0,
            dc: 0,
            reset: None,
            supply: 0,
            ground: 0,
            loose: Loose::default(),
            powered: false,
            held: false,
            was_reset: false,
            told_reset: false,
            told_contrast: false,
            version: 0,
        }),
        _ => None,
    }
}

const WIDTH: usize = 84;
const BANKS: usize = 6;

/// Registers and memory (8.1).
struct Chip {
    /// Six banks of eight rows, the lowest bit on top.
    memory: Vec<u8>,
    x: usize,
    y: usize,
    down: bool,
    extended: bool,
    power_down: bool,
    /// D and E of the display control.
    display: (bool, bool),
    /// Operating voltage of the glass; at 0 it shows nothing.
    contrast: u8,
}

impl Chip {
    fn new() -> Self {
        Self {
            // The memory is undefined after power-up: a pattern shows who forgets to clear it.
            memory: (0..(WIDTH * BANKS) as u32)
                .map(|index| (index.wrapping_mul(0x9e37_79b1) >> 13) as u8)
                .collect(),
            x: 0,
            y: 0,
            down: false,
            extended: false,
            power_down: true,
            display: (false, false),
            contrast: 0,
        }
    }

    /// A reset leaves the memory (8.1).
    fn reset(&mut self) {
        let memory = std::mem::take(&mut self.memory);
        *self = Self { memory, ..Self::new() };
    }

    /// The instruction set of table 1.
    fn command(&mut self, command: u8) {
        match command {
            0x20..=0x27 => {
                self.power_down = command & 4 != 0;
                self.down = command & 2 != 0;
                self.extended = command & 1 != 0;
            }
            // Temperature and bias settings change nothing that is seen here.
            0x80.. if self.extended => self.contrast = command & 0x7f,
            _ if self.extended => {}
            0x08..=0x0d => self.display = (command & 4 != 0, command & 1 != 0),
            0x40..=0x45 => self.y = command as usize & 7,
            0x80.. if (command as usize & 0x7f) < WIDTH => self.x = command as usize & 0x7f,
            _ => {}
        }
    }

    fn data(&mut self, byte: u8) {
        self.memory[self.y * WIDTH + self.x] = byte;
        if self.down {
            self.y = (self.y + 1) % BANKS;
            if self.y == 0 {
                self.x = (self.x + 1) % WIDTH;
            }
        } else {
            self.x = (self.x + 1) % WIDTH;
            if self.x == 0 {
                self.y = (self.y + 1) % BANKS;
            }
        }
    }

    fn rows(&self) -> Vec<String> {
        (0..BANKS * 8)
            .map(|y| {
                (0..WIDTH)
                    .map(|x| {
                        let bit = self.memory[y / 8 * WIDTH + x] >> (y % 8) & 1 != 0;
                        let lit = !self.power_down
                            && self.contrast > 0
                            && match self.display {
                                (false, false) => false,
                                (false, true) => true,
                                (true, inverse) => bit != inverse,
                            };
                        if lit { '#' } else { '.' }
                    })
                    .collect()
            })
            .collect()
    }
}

struct Pcd8544 {
    spec: Spec,
    chip: Chip,
    wire: Option<SpiWire>,
    cs: NodeId,
    dc: NodeId,
    reset: Option<NodeId>,
    supply: NodeId,
    ground: NodeId,
    loose: Loose,
    powered: bool,
    held: bool,
    /// The reset pin was low since power-up, as it has to be (8.1).
    was_reset: bool,
    told_reset: bool,
    told_contrast: bool,
    version: u64,
}

impl SpiModel for Pcd8544 {
    fn select(&mut self, _context: &mut Context, _selected: bool) -> u8 {
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if self.held {
            return 0;
        }
        if !self.was_reset {
            if !std::mem::replace(&mut self.told_reset, true) {
                context.note(
                    Severity::Warning,
                    "display-reset",
                    format!(
                        "{} was not reset after power-up: RST has to be pulled low once, or it stays blank",
                        self.loose.part
                    ),
                );
            }
            return 0;
        }
        self.version += 1;
        if context.level(self.dc) {
            self.chip.data(byte);
        } else {
            self.chip.command(byte);
            let shown = self.chip.display != (false, false);
            if shown && self.chip.contrast == 0 && !std::mem::replace(&mut self.told_contrast, true) {
                context.note(
                    Severity::Warning,
                    "display-contrast",
                    format!(
                        "{} is switched on with an operating voltage of 0: set it (0x21, 0x80 | value, 0x20) or \
                         nothing shows",
                        self.loose.part
                    ),
                );
            }
        }
        0
    }
}

impl Device for Pcd8544 {
    fn build(&mut self, build: &mut Build) {
        self.loose.part = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        build.power(
            self.supply,
            self.ground,
            self.spec.num("min", 2.7),
            self.spec.num("max", 3.3),
            self.spec.source.clone(),
        );
        let select = build.try_pin("CE|CS|SCE");
        self.cs = select.unwrap_or(self.ground);
        let dc = build.try_pin("DC|D/C|A0");
        self.dc = dc.unwrap_or_else(|| build.pin("DC"));
        let clock = build.pin("CLK|SCK|SCLK|SCL");
        let data = build.pin("DIN|MOSI|SDIN|SDA|SDI|DN");
        // Without the pin the module resets itself.
        self.reset = build.try_pin("RST|RES|RESET");
        self.was_reset = self.reset.is_none();
        self.loose.select = wires::open(build, select);
        self.loose.command = wires::open(build, dc);
        self.loose.reset = wires::open(build, self.reset);
        self.wire = Some(SpiWire::new(build, self.supply, self.cs, clock, data, None, 0));
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        // Works from 2.7 V on (chapter 11); own choice: everything is lost below 2 V.
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 2.0;
        if powered != self.powered {
            self.powered = powered;
            self.chip = Chip::new();
            (self.was_reset, self.held) = (self.reset.is_none(), false);
            self.version += 1;
        }
        if !self.powered {
            return;
        }
        let held = self.reset.is_some_and(|reset| !context.level(reset));
        if held != self.held {
            self.held = held;
            if held {
                self.chip.reset();
                self.was_reset = true;
                self.version += 1;
            }
        }
        self.loose.tell(context);
        let mut wire = self.wire.take().expect("built");
        wire.input(context, self.cs, self);
        if node != self.cs {
            wire.input(context, node, self);
        }
        self.wire = Some(wire);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        // The data or command pin has to keep its own level during a byte.
        (self.wire.as_ref().map(SpiWire::bit_wires)).filter(|&(clock, data, _)| ![clock, data].contains(&self.dc))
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
        let rows = if self.powered {
            self.chip.rows()
        } else {
            vec![".".repeat(WIDTH); BANKS * 8]
        };
        json!({
            "kind": "display",
            "on": self.powered && !self.chip.power_down && self.chip.display != (false, false),
            "width": WIDTH,
            "height": BANKS * 8,
            "version": self.version,
            "picture": rows,
        })
    }
}
