//! ST7735 and ST7789 colour TFT controllers on 4-line serial SPI, on the usual small modules.
//! Section numbers are those of the ST7735S and ST7789V datasheets.

use super::dcs::{BGR, Dcs};
use super::spi::{SpiModel, SpiWire};
use super::wires::{self, Loose};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, Picture, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "st7735" => boxed(St77xx::new(spec, false)),
        "st7789" => boxed(St77xx::new(spec, true)),
        _ => None,
    }
}

/// What the module makes of the controller: which part of the memory the glass shows, how it is
/// mounted and what its liquid crystal and filters do. These follow the usual modules and the
/// settings that the common libraries use for them; `Sim.Params` changes each.
struct Glass {
    width: usize,
    height: usize,
    /// Where in the memory the glass begins.
    column: usize,
    row: usize,
    /// The glass shows the memory turned left to right, and upside down.
    flip: (bool, bool),
    /// An IPS panel shows the right colours with inversion on.
    ips: bool,
    /// Filters in the order blue, green, red.
    bgr: bool,
}

struct St77xx {
    dcs: Dcs,
    glass: Glass,
    wire: Option<SpiWire>,
    cs: NodeId,
    dc: NodeId,
    reset: Option<NodeId>,
    backlight: Option<NodeId>,
    supply: NodeId,
    ground: NodeId,
    loose: Loose,
    powered: bool,
    /// The RESX pin is low, and since when if it was seen to fall.
    held: bool,
    fell: Option<Ps>,
    lit: bool,
    /// Until then no command is taken, and no sleep out.
    busy: Ps,
    no_wake: Ps,
    told_busy: bool,
}

/// Reset pulses shorter than this do not surely reset (reset timing table: 10 us).
const PULSE: Ps = 10 * US;
/// After a reset or sleep out no command for this long (reset timing and SLPOUT).
const SETTLE: Ps = 5 * MS;
/// After a reset in sleep out mode no sleep out for this long (SWRESET and reset timing).
const AWAKE: Ps = 120 * MS;

impl St77xx {
    fn new(spec: &Spec, large: bool) -> Self {
        let size = |key: &str, default: usize| (spec.num(key, default as f64) as usize).clamp(1, 480);
        let flag = |key: &str, default: bool| spec.num(key, default as u8 as f64) != 0.0;
        // ST7735: 132 x 162, or 128 x 160 as the modules of that glass set it with GM; ST7789: 240 x 320.
        let (width, height) = if large {
            (size("w", 240), size("h", 320))
        } else {
            (size("w", 128), size("h", 160))
        };
        let memory = if large { (240, 320) } else { (128, 160) };
        let memory = (size("ramw", memory.0).max(width), size("ramh", memory.1).max(height));
        // The ST7735 modules are mounted turned round: libraries set MX and MY for upright pictures.
        let turned = !large;
        Self {
            dcs: Dcs::new(memory.0, memory.1, true),
            glass: Glass {
                width,
                height,
                column: (spec.num("col", 0.0) as usize).min(memory.0 - width),
                row: (spec.num("row", 0.0) as usize).min(memory.1 - height),
                flip: (turned != flag("flipx", false), turned != flag("flipy", false)),
                ips: flag("ips", large),
                bgr: flag("bgr", false),
            },
            wire: None,
            cs: 0,
            dc: 0,
            reset: None,
            backlight: None,
            supply: 0,
            ground: 0,
            loose: Loose::default(),
            powered: false,
            held: false,
            fell: None,
            lit: true,
            busy: 0,
            no_wake: 0,
            told_busy: false,
        }
    }

    fn shown(&self) -> bool {
        self.powered && !self.held && self.lit && self.dcs.registers.on && !self.dcs.registers.sleeping
    }

    /// The controller resets; it needs a moment, and longer before it wakes if it was awake.
    fn reset_now(&mut self, t: Ps) {
        self.busy = t + SETTLE;
        if !self.dcs.registers.sleeping {
            self.no_wake = t + AWAKE;
        }
    }

    fn lost(&mut self, context: &mut Context, command: u8, why: &str) {
        // Without DC the data bytes are commands too; the wire is what to report then.
        if !self.loose.command && !std::mem::replace(&mut self.told_busy, true) {
            context.note(
                Severity::Warning,
                "display-busy",
                format!("command 0x{command:02x} to {} is lost: {why}", self.loose.part),
            );
        }
        // Its parameters go nowhere.
        self.dcs.command(0);
    }

    fn command(&mut self, context: &mut Context, command: u8) {
        if context.t < self.busy {
            return self.lost(context, command, "it needs 5 ms after a reset or sleep out");
        }
        match command {
            0x11 if context.t < self.no_wake => {
                return self.lost(
                    context,
                    command,
                    "sleep out needs 120 ms after a reset of an awake display",
                );
            }
            0x11 if self.dcs.registers.sleeping => self.busy = context.t + SETTLE,
            0x01 => self.reset_now(context.t),
            _ => {}
        }
        self.dcs.command(command);
    }

    fn picture_bytes(&self) -> Vec<u8> {
        let glass = &self.glass;
        let mut rgb = vec![0; glass.width * glass.height * 3];
        if !self.shown() {
            return rgb;
        }
        let registers = &self.dcs.registers;
        let invert = if registers.inverted != glass.ips { 0xff } else { 0 };
        let swapped = (registers.access & BGR != 0) != glass.bgr;
        for y in 0..glass.height {
            let down = if glass.flip.1 { glass.height - 1 - y } else { y };
            let line = self.dcs.line(glass.row + down);
            for x in 0..glass.width {
                let across = if glass.flip.0 { glass.width - 1 - x } else { x };
                let from = (line * self.dcs.width + glass.column + across) * 3;
                let at = (y * glass.width + x) * 3;
                for part in 0..3 {
                    let other = if swapped { 2 - part } else { part };
                    rgb[at + part] = self.dcs.memory[from + other] ^ invert;
                }
            }
        }
        rgb
    }
}

impl SpiModel for St77xx {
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
            self.command(context, byte);
        }
        0
    }
}

impl Device for St77xx {
    fn build(&mut self, build: &mut Build) {
        self.loose.part = build.part().id.clone();
        self.supply = build.pin("VCC|VDD|VIN");
        self.ground = build.pin("GND|VSS");
        build.leak(self.supply, self.ground);
        // Many small modules have no select pin: it is tied low on them.
        let select = build.try_pin("CS|CE");
        self.cs = select.unwrap_or(self.ground);
        let dc = build.try_pin("DC|D/C|A0|RS");
        self.dc = dc.unwrap_or_else(|| build.pin("DC"));
        let clock = build.pin("SCK|SCL|CLK|SCLK");
        let data = build.pin("MOSI|SDA|DIN|SDI");
        self.reset = build.try_pin("RST|RES|RESET");
        self.backlight = build.try_pin("BLK|BL|LED|BLA");
        self.loose.select = wires::open(build, select);
        self.loose.command = wires::open(build, dc);
        self.loose.reset = wires::open(build, self.reset);
        // A backlight pin that is left open is pulled up on the module.
        if wires::open(build, self.backlight) {
            self.backlight = None;
        }
        self.wire = Some(SpiWire::new(build, self.supply, self.cs, clock, data, None, 0));
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        // VDD of 2.5 V at least (electrical characteristics). Without it the memory is lost.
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
                self.fell = Some(context.t).filter(|&t| t > 0);
                self.dcs.version += 1;
            } else if self.fell.is_some_and(|fell| context.t - fell < PULSE) {
                context.note(
                    Severity::Warning,
                    "display-reset",
                    format!(
                        "the reset pulse of {} is shorter than 10 us and may not reset it",
                        self.loose.part
                    ),
                );
                self.dcs.version += 1;
            } else {
                self.reset_now(context.t);
                self.dcs.blank();
            }
        }
        let lit = self.backlight.is_none_or(|pin| context.level(pin));
        if lit != self.lit {
            self.lit = lit;
            self.dcs.version += 1;
        }
        if !self.powered {
            return;
        }
        self.loose.tell(context);
        let mut wire = self.wire.take().expect("built");
        // A select pin that is tied low never changes.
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
        json!({
            "kind": "display",
            "on": self.shown(),
            "width": self.glass.width,
            "height": self.glass.height,
            "version": self.dcs.version,
        })
    }

    fn picture(&self) -> Option<Picture> {
        Some(Picture {
            width: self.glass.width as u32,
            height: self.glass.height as u32,
            rgb: self.picture_bytes(),
        })
    }
}
