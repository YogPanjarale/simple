//! ST LIS3MDL magnetometer on I2C. Register behaviour from DS9463 Rev 7, pages 18 to 25.

use super::i2c::{I2cModel, I2cWire};
use super::rail::Rail;
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, SEC};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "lis3mdl" => boxed(Lis3mdl {
            spec: spec.clone(),
            wire: None,
            rail: Rail::default(),
            select: None,
            strap: None,
            registers: [0; 64],
            at: 0,
            first: false,
            up: false,
            // Gauss, roughly the field of the earth seen from a low orbit.
            field: [0.2, 0.0, -0.4],
            temperature: 25.0,
            measured: 0,
            amps: 0.0,
            powered: false,
            told_select: false,
            round: 0,
        }),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
const NAMES: [&str; 3] = ["mx", "my", "mz"];

struct Lis3mdl {
    spec: Spec,
    wire: Option<I2cWire>,
    rail: Rail,
    /// CS high selects I2C.
    select: Option<NodeId>,
    /// SDO/SA1 is address bit 1.
    strap: Option<NodeId>,
    registers: [u8; 64],
    at: usize,
    /// The next byte written is the register number.
    first: bool,
    /// Bit 7 of the register number: go on to the next register after each byte.
    up: bool,
    /// Applied field in gauss.
    field: [f64; 3],
    temperature: f64,
    measured: u32,
    amps: f64,
    powered: bool,
    told_select: bool,
    round: u32,
}

impl Lis3mdl {
    fn reset(&mut self) {
        self.registers = [0; 64];
        for (at, value) in [(0x0f, 0x3d), (0x20, 0x10), (0x22, 0x03), (0x30, 0xe8)] {
            self.registers[at] = value;
        }
    }

    fn mode(&self) -> u8 {
        self.registers[0x22] & 3
    }

    /// DS9463 Rev 7, page 20, tables 19 and 21, and the LP bit on page 21.
    fn period(&self) -> Ps {
        let control = self.registers[0x20];
        if control & 2 != 0 {
            return SEC / [1000, 560, 300, 155][usize::from(control >> 5 & 3)];
        }
        let rate = if self.registers[0x22] & 0x20 != 0 {
            0
        } else {
            control >> 2 & 7
        };
        SEC * 8 / (5 << rate)
    }

    /// Starts over what the mode asks for.
    fn begin(&mut self, context: &mut Context) {
        self.round += 1;
        if !self.powered {
            return;
        }
        let on = self.mode() < 2;
        if on {
            context.timer(self.round, self.period());
        }
        // DS9463 Rev 7, page 5. No current is given for the two middle modes:
        // the last known one stays.
        let quality = self.registers[0x20] >> 5 & 3;
        match (on, quality) {
            (false, _) => self.amps = 1e-6,
            (true, 0) => self.amps = 40e-6,
            (true, 3) => self.amps = 270e-6,
            _ => {}
        }
        self.rail.draw(context, self.amps);
    }

    fn sample(&mut self) {
        // DS9463 Rev 7, page 4, table 2: counts per gauss.
        let scale = [6842.0, 3421.0, 2281.0, 1711.0][usize::from(self.registers[0x21] >> 5 & 3)];
        let big = self.registers[0x23] & 2 != 0;
        for axis in 0..3 {
            let at = 5 + 2 * axis;
            let offset = f64::from(i16::from_le_bytes([self.registers[at], self.registers[at + 1]]));
            let count = ((self.field[axis] * scale).round() - offset).clamp(-32768.0, 32767.0) as i16;
            let bytes = if big { count.to_be_bytes() } else { count.to_le_bytes() };
            self.registers[0x28 + 2 * axis..0x2a + 2 * axis].copy_from_slice(&bytes);
        }
        if self.registers[0x20] & 0x80 != 0 {
            // Page 5 gives only the change per degree: zero at 25 C is a choice of this model.
            let count = ((self.temperature - 25.0) * 8.0).round() as i16;
            self.registers[0x2e..0x30].copy_from_slice(&count.to_le_bytes());
        }
        let overrun = if self.registers[0x27] & 8 != 0 { 0xf0 } else { 0 };
        self.registers[0x27] = 0x0f | overrun;
        self.measured = self.measured.wrapping_add(1);
    }

    fn reserved(&self, context: &mut Context, byte: u8, allowed: u8) {
        if byte & !allowed != 0 {
            context.note(
                Severity::Warning,
                "sensor-reserved-bits",
                format!(
                    "write {byte:#04x} to register {:#04x} sets reserved bits, which have to stay at their documented values; ST LIS3MDL DS9463 Rev 7, pages 18 and 20 to 22",
                    self.at
                ),
            );
        }
    }

    fn store(&mut self, context: &mut Context, byte: u8) {
        match self.at {
            0x05..=0x0a | 0x32 | 0x33 => self.registers[self.at] = byte,
            0x20 => {
                self.registers[self.at] = byte;
                self.begin(context);
            }
            0x21 => {
                self.reserved(context, byte, 0x6c);
                if byte & 4 != 0 {
                    self.reset();
                } else {
                    // REBOOT restores trimming memory, not these registers.
                    self.registers[self.at] = byte & 0x60;
                }
                self.begin(context);
            }
            0x22 => {
                self.reserved(context, byte, 0x27);
                self.registers[self.at] = byte & 0x27;
                self.begin(context);
            }
            0x23 => {
                self.reserved(context, byte, 0x0e);
                self.registers[self.at] = byte & 0x0e;
            }
            0x24 => {
                self.reserved(context, byte, 0xc0);
                self.registers[self.at] = byte & 0xc0;
            }
            0x30 => {
                // Table 35: bit 3 has to be 1 and bit 4 has to be 0.
                if byte & 0x18 != 0x08 {
                    context.note(
                        Severity::Warning,
                        "sensor-reserved-bits",
                        format!(
                            "write {byte:#04x} to INT_CFG; its bit 3 has to be 1 and its bit 4 has to be 0; ST LIS3MDL DS9463 Rev 7, page 24, table 35"
                        ),
                    );
                }
                self.registers[self.at] = byte;
            }
            _ => context.note(
                Severity::Warning,
                "sensor-reserved-register",
                format!(
                    "write to register {:#04x}, which is reserved or read-only; ST LIS3MDL DS9463 Rev 7, page 18, table 15",
                    self.at
                ),
            ),
        }
    }

    fn advance(&mut self) {
        self.at = (self.at + usize::from(self.up)) & 63;
    }

    fn address(high: bool) -> u8 {
        0x1c | u8::from(high) << 1
    }

    fn check_power(&mut self, context: &mut Context) {
        let powered = self.rail.volts(context) >= 1.9;
        if powered != self.powered {
            self.powered = powered;
            self.told_select = false;
            self.reset();
            self.amps = 0.0;
            self.begin(context);
        }
        self.rail.draw(context, if self.powered { self.amps } else { 0.0 });
    }
}

impl I2cModel for Lis3mdl {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        let high = self.strap.is_some_and(|node| context.level(node));
        if !self.powered || address != Self::address(high) {
            return false;
        }
        if self.select.is_some_and(|node| !context.level(node)) {
            if !std::mem::replace(&mut self.told_select, true) {
                context.note(
                    Severity::Warning,
                    "lis3mdl-cs-low",
                    "CS is low, which selects SPI: the LIS3MDL does not acknowledge on I2C; ST LIS3MDL DS9463 Rev 7, pages 7 and 12",
                );
            }
            return false;
        }
        self.first = !read;
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            (self.at, self.up) = (usize::from(byte & 63), byte & 0x80 != 0);
        } else {
            self.store(context, byte);
            self.advance();
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = self.registers[self.at];
        if self.at == 0x2d {
            self.registers[0x27] &= 0xf0;
        }
        if self.at == 0x31 {
            self.registers[0x31] = 0;
        }
        self.advance();
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Lis3mdl {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.rail = Rail::build(build, false, (1.9, 3.6), "VDDIO|VDD_IO", &source);
        let scl = build.pin("SCL|SPC|SCK");
        let sda = build.pin("SDA|SDI");
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(
                name,
                node,
                self.rail.logic,
                self.rail.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        self.select = build.try_pin("CS");
        self.strap = build.try_pin("SA1|SDO|DO");
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            self.check_power(context);
        } else if id == self.round && self.powered {
            self.sample();
            // Single conversion: back to power-down afterwards.
            if self.mode() == 1 {
                self.registers[0x22] |= 3;
            }
            self.begin(context);
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let number = value.as_f64().filter(|number| number.is_finite());
        let number = number.ok_or_else(|| format!("{name} needs a number"))?;
        match NAMES.iter().position(|known| *known == name) {
            Some(axis) => self.field[axis] = number,
            None if name == "temp" => self.temperature = number,
            None => return Err(format!("understands mx, my, mz and temp, not {name:?}")),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref()?;
        Some(I2cAddress {
            address: Self::address(false),
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(Self::address(self.strap.is_some_and(|node| volts[node] >= 1.0)))
    }

    fn controls(&self) -> Vec<Control> {
        let labels = ["magnetic field X", "magnetic field Y", "magnetic field Z"];
        let mut controls: Vec<_> = labels
            .into_iter()
            .zip(NAMES)
            .zip(self.field)
            .map(|((label, name), value)| Control::new(name, label, (-4.0, 4.0), 0.01, "gauss", value))
            .collect();
        controls.push(Control::new(
            "temp",
            "temperature",
            (-40.0, 85.0),
            1.0,
            "°C",
            self.temperature,
        ));
        controls
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "magnetometer",
            "gauss": self.field,
            "temp": self.temperature,
            "asleep": self.mode() >= 2,
            "measured": self.measured,
        })
    }
}
