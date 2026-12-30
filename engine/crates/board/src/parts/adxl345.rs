//! ADXL345 accelerometer on I2C or SPI (Analog Devices data sheet ADXL345).

use super::i2c::{I2cModel, I2cWire};
use super::rail::Rail;
use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, SEC};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "adxl345" => boxed(Adxl345::new(spec)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

const DEVID: usize = 0x00;
const OFSX: usize = 0x1e;
const THRESH_ACT: usize = 0x24;
const ACT_INACT_CTL: usize = 0x27;
const BW_RATE: usize = 0x2c;
const POWER_CTL: usize = 0x2d;
const INT_ENABLE: usize = 0x2e;
const INT_MAP: usize = 0x2f;
const INT_SOURCE: usize = 0x30;
const DATA_FORMAT: usize = 0x31;
const DATA: usize = 0x32;
const DATA_END: usize = 0x38;
/// Bits of the interrupt registers.
const DATA_READY: u8 = 0x80;
const ACTIVITY: u8 = 0x10;
const OVERRUN: u8 = 0x01;

const NAMES: [&str; 3] = ["accelX", "accelY", "accelZ"];

struct Adxl345 {
    spec: Spec,
    i2c: Option<I2cWire>,
    spi: Option<SpiWire>,
    rail: Rail,
    name: String,
    cs: NodeId,
    sck: NodeId,
    sdo: NodeId,
    /// CS and SDO lead somewhere else than to a supply: wired for SPI.
    wired_spi: bool,
    cs_open: bool,
    sdo_open: bool,
    interrupts: [Option<PushPull>; 2],
    registers: [u8; 64],
    at: usize,
    /// The next byte written is the register number (I2C) or the command (SPI).
    first: bool,
    /// The command byte of SPI, and whether the clock idled low when CS fell.
    command: u8,
    wrong_mode: bool,
    told_mode: bool,
    /// The data registers as they were when the transfer began.
    held: [u8; 6],
    /// Acceleration in g.
    values: [f64; 3],
    /// What AC-coupled activity compares with.
    reference: Option<[f64; 3]>,
    powered: bool,
    round: u32,
}

impl Adxl345 {
    fn new(spec: &Spec) -> Self {
        let mut model = Self {
            spec: spec.clone(),
            i2c: None,
            spi: None,
            rail: Rail::default(),
            name: String::new(),
            cs: 0,
            sck: 0,
            sdo: 0,
            wired_spi: false,
            cs_open: false,
            sdo_open: false,
            interrupts: [None; 2],
            registers: [0; 64],
            at: 0,
            first: false,
            command: 0,
            wrong_mode: false,
            told_mode: false,
            held: [0; 6],
            values: [0.0, 0.0, 1.0],
            reference: None,
            powered: false,
            round: 0,
        };
        model.reset();
        model
    }

    /// Reset values (table 19).
    fn reset(&mut self) {
        self.registers = [0; 64];
        self.registers[DEVID] = 0xe5;
        self.registers[BW_RATE] = 0x0a;
        self.registers[INT_SOURCE] = 0x02;
        self.held = [0; 6];
        self.reference = None;
    }

    fn measuring(&self) -> bool {
        self.powered && self.registers[POWER_CTL] & 0x08 != 0
    }

    /// Output data rate: 3200 Hz at code 15, halved with each step down (table 7).
    fn period(&self) -> Ps {
        (SEC / 3200) << (15 - (self.registers[BW_RATE] & 15))
    }

    fn schedule(&mut self, context: &mut Context) {
        self.round += 1;
        if self.measuring() {
            context.timer(self.round, self.period());
        }
    }

    /// Takes a sample: the data registers, DATA_READY, OVERRUN and activity.
    fn sample(&mut self) {
        let format = self.registers[DATA_FORMAT];
        let range = (format & 3) as u32;
        let full = format & 0x08 != 0;
        // 256 counts per g at 2 g or in full resolution, else half per step of the range.
        let per_g = if full { 256 } else { 256 >> range };
        let most = (2 << range) * per_g;
        let bits = if full { 10 + range } else { 10 };
        let mut seen = [0.0; 3];
        for (axis, value) in self.values.into_iter().enumerate() {
            // Offsets of 15.6 mg a count are added.
            seen[axis] = value + self.registers[OFSX + axis] as i8 as f64 * 0.0156;
            let count = (seen[axis] * per_g as f64)
                .round()
                .clamp(-most as f64, (most - 1) as f64) as i16;
            let count = if format & 0x04 != 0 {
                count << (16 - bits)
            } else {
                count
            };
            self.registers[DATA + 2 * axis..DATA + 2 * axis + 2].copy_from_slice(&count.to_le_bytes());
        }
        if self.registers[INT_SOURCE] & DATA_READY != 0 {
            self.registers[INT_SOURCE] |= OVERRUN;
        }
        self.registers[INT_SOURCE] |= DATA_READY;
        let control = self.registers[ACT_INACT_CTL];
        let reference = if control & 0x80 != 0 {
            *self.reference.get_or_insert(seen)
        } else {
            [0.0; 3]
        };
        let threshold = self.registers[THRESH_ACT] as f64 * 0.0625;
        if (0..3).any(|axis| control & (0x40 >> axis) != 0 && (seen[axis] - reference[axis]).abs() > threshold) {
            self.registers[INT_SOURCE] |= ACTIVITY;
        }
    }

    /// INT1 and INT2, push-pull, active high unless INT_INVERT.
    fn show(&self, context: &mut Context) {
        let pending = self.registers[INT_SOURCE] & self.registers[INT_ENABLE];
        let map = self.registers[INT_MAP];
        let low_active = self.registers[DATA_FORMAT] & 0x20 != 0;
        for (index, pin) in self.interrupts.iter().enumerate() {
            if let Some(pin) = pin {
                let mine = pending & if index == 0 { !map } else { map };
                pin.drive(context, self.powered.then_some((mine != 0) != low_active));
            }
        }
    }

    fn draw(&self, context: &mut Context) {
        // 140 uA measuring at 100 Hz and above, 0.1 uA in standby (table 1).
        let amps = match () {
            _ if !self.powered => 0.0,
            _ if self.measuring() => 140e-6,
            _ => 0.1e-6,
        };
        self.rail.draw(context, amps);
    }

    fn check_power(&mut self, context: &mut Context) {
        let volts = self.rail.volts(context);
        let powered = volts >= 2.0;
        if powered != self.powered {
            self.powered = powered;
            self.reset();
            self.schedule(context);
            self.draw(context);
            self.show(context);
        }
    }

    /// CS low selects SPI; an open CS counts as high here.
    fn over_spi(&self, context: &Context) -> bool {
        !self.cs_open && !context.level(self.cs)
    }

    fn peek(&self) -> u8 {
        match self.at {
            DATA..DATA_END => self.held[self.at - DATA],
            at => self.registers[at],
        }
    }

    /// What reading a register does: data ends DATA_READY, INT_SOURCE ends the events.
    fn taken(&mut self, context: &mut Context) {
        let cleared = match self.at {
            DATA..DATA_END => DATA_READY | OVERRUN,
            INT_SOURCE => ACTIVITY,
            _ => return,
        };
        self.registers[INT_SOURCE] &= !cleared;
        self.show(context);
    }

    fn write_register(&mut self, context: &mut Context, value: u8) {
        let register = self.at;
        if !matches!(register, 0x1d..=0x2a | BW_RATE..=INT_MAP | DATA_FORMAT | 0x38) {
            return;
        }
        let measured = self.measuring();
        self.registers[register] = value;
        if register == ACT_INACT_CTL || measured != self.measuring() {
            self.reference = None;
        }
        if measured != self.measuring() || register == BW_RATE {
            self.schedule(context);
            self.draw(context);
        }
        self.show(context);
    }

    fn hold(&mut self) {
        self.held.copy_from_slice(&self.registers[DATA..DATA_END]);
    }
}

impl I2cModel for Adxl345 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        // ALT ADDRESS high gives 0x1D, low 0x53.
        let own = if context.level(self.sdo) { 0x1d } else { 0x53 };
        if !self.powered || self.over_spi(context) || address != own {
            return false;
        }
        self.first = !read;
        if read {
            self.hold();
        }
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte as usize & 63;
        } else {
            self.write_register(context, byte);
            self.at = (self.at + 1) & 63;
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let byte = self.peek();
        self.taken(context);
        self.at = (self.at + 1) & 63;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl SpiModel for Adxl345 {
    fn select(&mut self, context: &mut Context, selected: bool) -> u8 {
        if selected {
            self.first = true;
            self.wrong_mode = !context.level(self.sck);
            self.hold();
        }
        0
    }

    /// The first byte is read (bit 7), several bytes (bit 6) and the register.
    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if !self.powered {
            return 0;
        }
        if self.wrong_mode && !self.told_mode {
            self.told_mode = true;
            let message = format!(
                "SCK is low when CS of {} falls; its SPI is mode 3, the clock rests high; {}, SPI",
                self.name, self.spec.source
            );
            context.note(Severity::Warning, "spi-mode", message);
        }
        let step = |model: &mut Self| {
            if model.command & 0x40 != 0 {
                model.at = (model.at + 1) & 63;
            }
        };
        if self.first {
            self.first = false;
            self.command = byte;
            self.at = byte as usize & 63;
        } else if self.command & 0x80 != 0 {
            self.taken(context);
            step(self);
        } else {
            self.write_register(context, byte);
            step(self);
        }
        if self.command & 0x80 != 0 { self.peek() } else { 0 }
    }
}

impl Device for Adxl345 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        let module = self.spec.opt("regulator").is_some();
        self.name = build.part().id.clone();
        self.rail = Rail::build(build, module, (2.0, 3.6), "VDD_I|VDDIO|VDD_IO", &source);
        self.cs = build.pin("CS");
        self.sck = build.pin("SCL|SCLK");
        let sda = build.pin("SDA|SDI|SDIO");
        self.sdo = build.pin("SDO|ALT_ADDRESS|SA0");
        let elsewhere = |build: &Build, node: NodeId| {
            build.design.nodes[node].pins > 1 && ![self.rail.supply, self.rail.ground, self.rail.logic].contains(&node)
        };
        self.wired_spi = elsewhere(build, self.cs) && elsewhere(build, self.sdo);
        if module {
            // The board holds CS high for I2C and ALT ADDRESS low.
            build.add(ElementDef::Resistor {
                a: self.rail.logic,
                b: self.cs,
                ohms: 10e3,
            });
            build.add(ElementDef::Resistor {
                a: self.sdo,
                b: self.rail.ground,
                ohms: 10e3,
            });
        } else {
            self.cs_open = build.design.nodes[self.cs].pins <= 1;
            self.sdo_open = build.design.nodes[self.sdo].pins <= 1;
        }
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [self.sck, sda] {
                build.add(ElementDef::Resistor {
                    a: self.rail.logic,
                    b: line,
                    ohms,
                });
            }
        }
        for (name, node) in [("SCL", self.sck), ("SDA", sda), ("CS", self.cs)] {
            build.logic(
                name,
                node,
                self.rail.logic,
                self.rail.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        self.interrupts = ["INT1", "INT2"].map(|name| {
            build
                .try_pin(name)
                .map(|node| PushPull::new(build, node, self.rail.logic))
        });
        let logic = self.rail.logic;
        self.spi = Some(SpiWire::new(build, logic, self.cs, self.sck, sda, Some(self.sdo), 3));
        self.i2c = Some(I2cWire::new(build, self.sck, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        if !self.cs_open {
            let mut spi = self.spi.take().unwrap();
            spi.input(context, node, self);
            self.spi = Some(spi);
        }
        if !self.over_spi(context) {
            let mut i2c = self.i2c.take().unwrap();
            i2c.input(context, node, self);
            self.i2c = Some(i2c);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            if self.cs_open {
                let message = format!(
                    "CS of {} is not connected; it has to be tied to VDD I/O for I2C; {}, I2C",
                    self.name, self.spec.source
                );
                context.note(Severity::Warning, "cs-open", message);
            } else if self.sdo_open && !self.wired_spi {
                let message = format!(
                    "ALT ADDRESS of {} is not connected: the I2C address is then undefined; {}, I2C",
                    self.name, self.spec.source
                );
                context.note(Severity::Warning, "addr-open", message);
            }
            return self.check_power(context);
        }
        if id != self.round || !self.measuring() {
            return;
        }
        self.sample();
        self.show(context);
        context.timer(self.round, self.period());
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let axis = NAMES.iter().position(|known| *known == name);
        match (axis, value.as_f64()) {
            (Some(axis), Some(value)) if value.is_finite() => self.values[axis] = value,
            _ => return Err(format!("understands accelX, accelY and accelZ, not {name:?}")),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        (!self.wired_spi).then(|| I2cAddress {
            address: 0x53,
            scl: self.sck,
            sda: self.i2c.as_ref().unwrap().sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        let high = volts[self.sdo] - volts[self.rail.ground] >= 1.0;
        Some(if high { 0x1d } else { 0x53 })
    }

    /// The widest range, 16 g.
    fn controls(&self) -> Vec<Control> {
        ["acceleration X", "acceleration Y", "acceleration Z"]
            .into_iter()
            .zip(NAMES)
            .zip(self.values)
            .map(|((label, name), value)| Control::new(name, label, (-16.0, 16.0), 0.01, "g", value))
            .collect()
    }

    fn state(&self, _seen: &Seen) -> Value {
        let [x, y, z] = self.values;
        json!({ "kind": "accelerometer", "accelX": x, "accelY": y, "accelZ": z })
    }
}
