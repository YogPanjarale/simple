//! SSD1306 display memory and its I2C or SPI wire interface, and the SH1106 that is nearly the same.

use super::i2c::{I2cModel, I2cWire};
use super::spi::{SpiModel, SpiWire};
use super::wires::{self, Loose};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ssd1306" => boxed(Ssd1306::new(spec)),
        _ => None,
    }
}

enum DisplayBus {
    I2c(I2cWire),
    Spi(SpiWire),
}

struct Ssd1306 {
    spec: Spec,
    bus: Option<DisplayBus>,
    width: usize,
    height: usize,
    columns: usize,
    address: u8,
    ram: Vec<u8>,
    on: bool,
    invert: bool,
    all: bool,
    pump: bool,
    contrast: u8,
    mode: u8,
    at: (usize, usize),
    column_window: (usize, usize),
    page_window: (usize, usize),
    start: usize,
    offset: usize,
    mux: usize,
    flip: (bool, bool),
    command: Vec<u8>,
    control: Option<(bool, bool)>,
    dc: Option<NodeId>,
    version: u64,
    lit: u32,
    supply: NodeId,
    ground: NodeId,
    supply_current: ElId,
    /// Has the voltage to work; without it the memory is lost.
    powered: bool,
    /// An SH1106: page addressing only, and its own way to switch the voltage converter.
    sh1106: bool,
    /// The reset pin of an SH1106 module, and whether it is low.
    reset: Option<NodeId>,
    held: bool,
    /// SPI without a select pin: it is tied low on the module.
    untied: Option<NodeId>,
    loose: Loose,
    /// A command to set a window came, which the SH1106 does not have.
    window: bool,
    told_window: bool,
}

impl Ssd1306 {
    fn new(spec: &Spec) -> Self {
        let width = spec.num("w", 128.0) as usize;
        let height = spec.num("h", 64.0) as usize;
        let columns = spec.num("ram", width as f64) as usize;
        let sh1106 = spec.num("sh1106", 0.0) != 0.0;
        Self {
            spec: spec.clone(),
            bus: None,
            width,
            height,
            columns,
            address: spec.num("addr", 0x3c as f64) as u8,
            ram: vec![0; columns * 8],
            on: false,
            invert: false,
            all: false,
            pump: sh1106,
            contrast: if sh1106 { 0x80 } else { 0x7f },
            mode: 2,
            at: (0, 0),
            column_window: (0, columns - 1),
            page_window: (0, 7),
            start: 0,
            offset: 0,
            mux: height - 1,
            flip: (false, false),
            command: Vec::new(),
            control: None,
            dc: None,
            version: 0,
            lit: 0,
            supply: 0,
            ground: 0,
            supply_current: 0,
            powered: false,
            sh1106,
            reset: None,
            held: false,
            untied: None,
            loose: Loose::default(),
            window: false,
            told_window: false,
        }
    }

    fn arguments(command: u8) -> usize {
        match command {
            0x20 | 0x81 | 0x8d | 0xa8 | 0xad | 0xd3 | 0xd5 | 0xd8 | 0xd9 | 0xda | 0xdb => 1,
            0x21 | 0x22 | 0xa3 => 2,
            0x26 | 0x27 => 6,
            0x29 | 0x2a => 5,
            _ => 0,
        }
    }

    fn command(&mut self, byte: u8) {
        // The SH1106 has no addressing mode, window, scroll or charge pump command of the
        // SSD1306: what follows one of them is taken as commands of its own.
        if self.sh1106 && self.command.is_empty() && matches!(byte, 0x20..=0x2f | 0x8d | 0xa3) {
            self.window |= matches!(byte, 0x21 | 0x22);
            return;
        }
        self.command.push(byte);
        let command = self.command[0];
        if self.command.len() <= Self::arguments(command) {
            return;
        }
        let bytes = std::mem::take(&mut self.command);
        let argument = |index: usize| bytes[index] as usize;
        self.version += 1;
        match command {
            0x00..=0x0f if self.mode == 2 || self.columns > 128 => {
                self.at.0 = self.at.0 & 0xf0 | command as usize;
            }
            0x10..=0x1f if self.mode == 2 || self.columns > 128 => {
                self.at.0 = self.at.0 & 0x0f | (command as usize & 15) << 4;
            }
            0x20 => self.mode = bytes[1] & 3,
            0x21 => {
                self.column_window = (argument(1) & 127, argument(2) & 127);
                self.at.0 = self.column_window.0;
            }
            0x22 => {
                self.page_window = (argument(1) & 7, argument(2) & 7);
                self.at.1 = self.page_window.0;
            }
            0x40..=0x7f => self.start = command as usize & 63,
            0x81 => self.contrast = bytes[1],
            0x8d => self.pump = bytes[1] & 4 != 0,
            0xad => self.pump = bytes[1] & 1 != 0,
            0xa0 | 0xa1 => self.flip.0 = command & 1 != 0,
            0xa4 | 0xa5 => self.all = command & 1 != 0,
            0xa6 | 0xa7 => self.invert = command & 1 != 0,
            0xa8 => self.mux = argument(1) & 63,
            0xae | 0xaf => self.on = command & 1 != 0,
            0xb0..=0xb7 => self.at.1 = command as usize & 7,
            0xc0..=0xcf => self.flip.1 = command & 8 != 0,
            0xd3 => self.offset = argument(1) & 63,
            _ => {}
        }
    }

    fn data(&mut self, byte: u8) {
        let (x, y) = self.at;
        if x < self.columns {
            let index = y * self.columns + x;
            self.lit = self.lit + byte.count_ones() - self.ram[index].count_ones();
            self.ram[index] = byte;
            self.version += 1;
        }
        match self.mode {
            0 => {
                self.at.0 = if x >= self.column_window.1 {
                    self.column_window.0
                } else {
                    x + 1
                };
                if x >= self.column_window.1 {
                    self.at.1 = if y >= self.page_window.1 {
                        self.page_window.0
                    } else {
                        y + 1
                    };
                }
            }
            1 => {
                self.at.1 = if y >= self.page_window.1 {
                    self.page_window.0
                } else {
                    y + 1
                };
                if y >= self.page_window.1 {
                    self.at.0 = if x >= self.column_window.1 {
                        self.column_window.0
                    } else {
                        x + 1
                    };
                }
            }
            _ if self.columns > 128 => self.at.0 = (x + 1).min(self.columns),
            _ => self.at.0 = (x + 1) & 127,
        }
    }

    /// Fully lit modules take about 20 mA; 430 uA is the controller baseline.
    fn amps(&self) -> f64 {
        if !self.powered {
            return 0.0;
        }
        if !self.on {
            return 10e-6;
        }
        let share = if self.all {
            1.0
        } else if self.invert {
            1.0 - self.lit as f64 / (self.width * self.height) as f64
        } else {
            self.lit as f64 / (self.width * self.height) as f64
        };
        430e-6 + 20e-3 * share * (0.25 + 0.75 * self.contrast as f64 / 255.0)
    }

    fn draw(&self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.supply_current, self.amps(), volts);
    }

    /// The controller works from 1.65 V on and starts empty and dark.
    fn check_power(&mut self, context: &mut Context) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 1.65;
        if powered == self.powered {
            return;
        }
        self.powered = powered;
        self.restart();
        self.ram.fill(0);
        self.lit = 0;
        self.draw(context);
    }

    /// The registers as after a reset; the memory stays.
    fn restart(&mut self) {
        *self = Self {
            bus: self.bus.take(),
            address: self.address,
            dc: self.dc,
            version: self.version + 1,
            supply: self.supply,
            ground: self.ground,
            supply_current: self.supply_current,
            powered: self.powered,
            reset: self.reset,
            held: self.held,
            untied: self.untied,
            loose: std::mem::take(&mut self.loose),
            told_window: self.told_window,
            ram: std::mem::take(&mut self.ram),
            lit: self.lit,
            ..Self::new(&self.spec)
        };
    }

    fn report_window(&mut self, context: &mut Context) {
        if std::mem::take(&mut self.window) && !std::mem::replace(&mut self.told_window, true) {
            context.note(
                Severity::Warning,
                "display-command",
                format!(
                    "{} is an SH1106 and has no window commands (0x21, 0x22): set page and column for each page, \
                     not the SSD1306 way",
                    self.loose.part
                ),
            );
        }
    }

    fn picture(&self) -> Vec<String> {
        let shift = (self.columns - self.width) / 2;
        let mut rows = vec![String::new(); self.height];
        if !self.on || !self.pump {
            return rows;
        }
        for (y, row_text) in rows.iter_mut().enumerate().take(self.height.min(self.mux + 1)) {
            let row = if self.flip.1 { y } else { self.mux - y };
            let row = (row + self.start + self.offset) & 63;
            for x in 0..self.width {
                let column = shift + if self.flip.0 { x } else { self.width - 1 - x };
                let pixel =
                    self.all || ((self.ram[(row / 8) * self.columns + column] >> (row % 8)) & 1 != 0) ^ self.invert;
                row_text.push(if pixel { '#' } else { '.' });
            }
        }
        rows
    }
}

impl I2cModel for Ssd1306 {
    fn start(&mut self, _context: &mut Context, address: u8, _read: bool) -> bool {
        self.control = None;
        address == self.address
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        match self.control {
            None => self.control = Some((byte & 0x40 != 0, byte & 0x80 != 0)),
            Some((data, single)) => {
                if data {
                    self.data(byte);
                } else {
                    self.command(byte);
                }
                if single {
                    self.control = None;
                }
                self.report_window(context);
            }
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        if self.on { 0 } else { 0x40 }
    }

    fn stop(&mut self, context: &mut Context) {
        self.draw(context);
    }
}

impl SpiModel for Ssd1306 {
    fn select(&mut self, context: &mut Context, selected: bool) -> u8 {
        if !selected {
            self.draw(context);
        }
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if self.dc.is_some_and(|dc| context.level(dc)) {
            self.data(byte);
        } else {
            self.command(byte);
            self.report_window(context);
        }
        0
    }
}

impl Device for Ssd1306 {
    fn build(&mut self, build: &mut Build) {
        if let Some(address) = build.part().field(&["I2CAddress", "I2C_Address", "Address"]) {
            let address = address.trim_start_matches("0x");
            if let Ok(address) = u8::from_str_radix(address, 16) {
                self.address = if address > 0x77 { address >> 1 } else { address };
            }
        }
        let supply = build.pin("VCC|VDD|VIN|VBAT");
        let ground = build.pin("GND|VSS");
        (self.supply, self.ground) = (supply, ground);
        build.leak(supply, ground);
        self.supply_current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        self.loose.part = build.part().id.clone();
        if self.sh1106 {
            self.reset = build.try_pin("RES|RST|RESET");
            self.loose.reset = wires::open(build, self.reset);
        }
        // The SH1106 modules on SPI often have no select pin.
        let command = if self.sh1106 { "DC|D/C|A0" } else { "DC" };
        self.bus = if (self.sh1106 || build.has("CS")) && build.has(command) {
            let select = build.try_pin("CS|CE");
            let cs = select.unwrap_or(ground);
            self.untied = select.is_none().then_some(cs);
            let sck = build.pin("SCK|SCL|CLK|D0");
            let mosi = build.pin("MOSI|SDA|DIN|D1|SDI");
            let dc = build.pin(command);
            self.dc = Some(dc);
            self.loose.select = self.sh1106 && wires::open(build, select);
            self.loose.command = self.sh1106 && wires::open(build, Some(dc));
            let wire = SpiWire::new(build, supply, cs, sck, mosi, None, 0);
            Some(DisplayBus::Spi(wire))
        } else {
            let scl = build.pin("SCL|SCK|D0");
            let sda = build.pin("SDA|D1");
            // Most display modules bring the resistors of the bus along.
            if let Some(ohms) = self.spec.opt("pullup") {
                for line in [scl, sda] {
                    build.add(ElementDef::Resistor {
                        a: supply,
                        b: line,
                        ohms,
                    });
                }
            }
            Some(DisplayBus::I2c(I2cWire::new(build, scl, sda)))
        };
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let held = self.reset.is_some_and(|reset| !context.level(reset));
        if held != self.held {
            self.held = held;
            if held {
                self.restart();
                self.draw(context);
            }
        }
        if !self.powered {
            return;
        }
        self.loose.tell(context);
        if self.held {
            return;
        }
        let mut bus = self.bus.take().unwrap();
        match &mut bus {
            DisplayBus::I2c(wire) => wire.input(context, node, self),
            DisplayBus::Spi(wire) => {
                // A select that is tied low never changes by itself.
                if let Some(tied) = self.untied {
                    wire.input(context, tied, self);
                }
                if self.untied != Some(node) {
                    wire.input(context, node, self);
                }
            }
        }
        self.bus = Some(bus);
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        let Some(DisplayBus::Spi(wire)) = &self.bus else {
            return None;
        };
        // The data or command pin has to keep its own level during a byte.
        Some(wire.bit_wires()).filter(|&(clock, data, _)| !self.dc.is_some_and(|dc| [clock, data].contains(&dc)))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        // Power is looked at when an input changes, and rows may be the first that comes.
        self.input(context, self.bit_wires().expect("asked for rows").0, 0.0);
        if !self.powered || self.held {
            return;
        }
        let mut bus = self.bus.take().unwrap();
        if let DisplayBus::Spi(wire) = &mut bus {
            wire.bits(context, bits, count, self);
        }
        self.bus = Some(bus);
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        match self.bus.as_ref().unwrap() {
            DisplayBus::I2c(wire) => Some(I2cAddress {
                address: self.address,
                scl: wire.scl,
                sda: wire.sda,
                shared: self.spec.num("shared", 0.0) != 0.0,
            }),
            DisplayBus::Spi(_) => None,
        }
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "display",
            "on": self.on,
            "width": self.width,
            "height": self.height,
            "version": self.version,
            "charge_pump": self.pump,
            "picture": self.picture(),
        })
    }
}
