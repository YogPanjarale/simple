//! Three-axis magnetometers on I2C: HMC5883L (Honeywell data sheet 900405) and QMC5883L
//! (QST data sheet 13-52-04). The boards look alike; address and registers differ.

use super::i2c::{I2cModel, I2cWire};
use super::rail::Rail;
use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, SEC, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "hmc5883" => boxed(Compass::new(spec, false)),
        "qmc5883" => boxed(Compass::new(spec, true)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// The end of the pulse on DRDY of the HMC5883L.
const PULSE_ENDS: u32 = u32::MAX - 1;

// HMC5883L registers.
const CONFIG_A: usize = 0;
const CONFIG_B: usize = 1;
const MODE: usize = 2;
const STATUS: usize = 9;
/// A single measurement takes 6 ms.
const SINGLE: Ps = 6 * MS;

// QMC5883L registers.
const Q_STATUS: usize = 0x06;
const CONTROL_1: usize = 0x09;
const CONTROL_2: usize = 0x0a;
const CHIP_ID: usize = 0x0d;
const DATA_READY: u8 = 1;
const OVERFLOW: u8 = 2;
const SKIPPED: u8 = 4;

const NAMES: [&str; 3] = ["fieldX", "fieldY", "fieldZ"];

struct Compass {
    spec: Spec,
    qmc: bool,
    wire: Option<I2cWire>,
    rail: Rail,
    drdy: Option<PushPull>,
    registers: [u8; 16],
    at: usize,
    /// The next byte written is the register number.
    first: bool,
    /// The field in microtesla.
    field: [f64; 3],
    /// Data bytes of the HMC5883L read since the last result; new ones wait meanwhile.
    taken: u8,
    powered: bool,
    round: u32,
}

impl Compass {
    fn new(spec: &Spec, qmc: bool) -> Self {
        let mut compass = Self {
            spec: spec.clone(),
            qmc,
            wire: None,
            rail: Rail::default(),
            drdy: None,
            registers: [0; 16],
            at: 0,
            first: false,
            // A field as in middle Europe: about 20 uT north and 45 uT down.
            field: [20.0, 0.0, -45.0],
            taken: 0,
            powered: false,
            round: 0,
        };
        compass.reset();
        compass
    }

    fn reset(&mut self) {
        self.registers = [0; 16];
        if self.qmc {
            self.registers[CHIP_ID] = 0xff;
        } else {
            self.registers[CONFIG_A] = 0x10;
            self.registers[CONFIG_B] = 0x20;
            self.registers[MODE] = 0x01;
            self.registers[10..13].copy_from_slice(b"H43");
        }
        self.taken = 0;
    }

    /// Time between two results in continuous mode.
    fn period(&self) -> Ps {
        if self.qmc {
            SEC / [10, 50, 100, 200][(self.registers[CONTROL_1] >> 2 & 3) as usize]
        } else {
            // Output rates of 0.75 to 75 Hz, in quarters of a hertz.
            SEC * 4 / [3, 6, 12, 30, 60, 120, 300, 60][(self.registers[CONFIG_A] >> 2 & 7) as usize]
        }
    }

    fn measuring(&self) -> bool {
        if self.qmc {
            self.registers[CONTROL_1] & 3 == 1
        } else {
            self.registers[MODE] & 2 == 0
        }
    }

    /// Starts over what the mode asks for.
    fn schedule(&mut self, context: &mut Context) {
        self.round += 1;
        if !self.powered || !self.measuring() {
            return;
        }
        let wait = match () {
            _ if self.qmc => self.period(),
            _ if self.registers[MODE] & 1 != 0 => SINGLE,
            // The first result of the continuous mode comes after two periods.
            _ => 2 * self.period(),
        };
        context.timer(self.round, wait);
    }

    fn measure(&mut self, context: &mut Context) {
        if self.qmc {
            // 12000 counts per gauss at 2 G, 3000 at 8 G; 100 uT are one gauss.
            let scale = if self.registers[CONTROL_1] & 0x30 == 0 {
                120.0
            } else {
                30.0
            };
            let mut status = self.registers[Q_STATUS];
            if status & DATA_READY != 0 {
                status |= SKIPPED;
            }
            status &= !OVERFLOW;
            for (axis, field) in self.field.into_iter().enumerate() {
                let count = (field * scale).round();
                if !(-32768.0..=32767.0).contains(&count) {
                    status |= OVERFLOW;
                }
                let bytes = (count.clamp(-32768.0, 32767.0) as i16).to_le_bytes();
                self.registers[2 * axis..2 * axis + 2].copy_from_slice(&bytes);
            }
            self.registers[Q_STATUS] = status | DATA_READY;
            self.show(context);
        } else if self.taken == 0 {
            // Counts per gauss by the gain GN; out of the 12 bits gives -4096.
            let gain = [1370.0, 1090.0, 820.0, 660.0, 440.0, 390.0, 330.0, 230.0];
            let scale = gain[(self.registers[CONFIG_B] >> 5) as usize] / 100.0;
            let [x, y, z] = self.field.map(|field| {
                let count = (field * scale).round();
                if (-2048.0..=2047.0).contains(&count) {
                    count as i16
                } else {
                    -4096
                }
            });
            // The order in the registers is X, Z, Y.
            for (index, word) in [x, z, y].into_iter().enumerate() {
                self.registers[3 + 2 * index..5 + 2 * index].copy_from_slice(&word.to_be_bytes());
            }
            self.registers[STATUS] |= DATA_READY;
            // DRDY goes low for 250 us.
            if let Some(drdy) = self.drdy {
                drdy.drive(context, Some(false));
                context.timer(PULSE_ENDS, 250 * US);
            }
        }
    }

    /// DRDY: the QMC5883L holds it high while data waits, the HMC5883L rests high.
    fn show(&self, context: &mut Context) {
        let level = if !self.powered {
            None
        } else if self.qmc {
            (self.registers[CONTROL_2] & 1 == 0).then_some(self.registers[Q_STATUS] & DATA_READY != 0)
        } else {
            Some(true)
        };
        if let Some(drdy) = self.drdy {
            drdy.drive(context, level);
        }
    }

    fn draw(&self, context: &mut Context) {
        // About 100 uA measuring (both data sheets), 2 uA idle.
        let amps = match () {
            _ if !self.powered => 0.0,
            _ if self.measuring() => 100e-6,
            _ => 2e-6,
        };
        self.rail.draw(context, amps);
    }

    fn check_power(&mut self, context: &mut Context) {
        let volts = self.rail.volts(context);
        let powered = volts >= 2.16;
        if powered != self.powered {
            self.powered = powered;
            self.reset();
            self.schedule(context);
            self.draw(context);
            self.show(context);
        }
    }

    fn write_register(&mut self, context: &mut Context, value: u8) {
        let register = self.at;
        let writable = if self.qmc {
            matches!(register, CONTROL_1 | CONTROL_2 | 0x0b)
        } else {
            matches!(register, CONFIG_A | CONFIG_B | MODE)
        };
        if !writable {
            return;
        }
        if self.qmc && register == CONTROL_2 && value & 0x80 != 0 {
            self.reset();
        } else {
            self.registers[register] = value;
        }
        self.taken = 0;
        let restarts = if self.qmc {
            register == CONTROL_1 || register == CONTROL_2 && value & 0x80 != 0
        } else {
            register == MODE || register == CONFIG_A
        };
        if restarts {
            self.schedule(context);
            self.draw(context);
        }
        self.show(context);
    }

    /// Where the pointer goes after a byte.
    fn advance(&mut self) {
        self.at = match (self.qmc, self.at) {
            (true, Q_STATUS) if self.registers[CONTROL_2] & 0x40 != 0 => 0,
            (false, 8) => 3,
            (false, 12) => 0,
            _ => (self.at + 1) & 15,
        };
    }
}

impl I2cModel for Compass {
    fn start(&mut self, _context: &mut Context, address: u8, read: bool) -> bool {
        if !self.powered || address != if self.qmc { 0x0d } else { 0x1e } {
            return false;
        }
        self.first = !read;
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte as usize & 15;
        } else {
            self.write_register(context, byte);
            self.advance();
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let byte = self.registers[self.at];
        if self.qmc && self.at < Q_STATUS {
            self.registers[Q_STATUS] &= !(DATA_READY | SKIPPED);
            self.show(context);
        } else if !self.qmc && (3..9).contains(&self.at) {
            self.taken += 1;
            if self.taken == 6 {
                self.taken = 0;
                self.registers[STATUS] &= !DATA_READY;
            }
        }
        self.advance();
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Compass {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        let module = self.spec.opt("regulator").is_some();
        self.rail = Rail::build(build, module, (2.16, 3.6), "VDDIO|VDD_IO", &source);
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [scl, sda] {
                build.add(ElementDef::Resistor {
                    a: self.rail.logic,
                    b: line,
                    ohms,
                });
            }
        }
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
        self.drdy = build
            .try_pin("DRDY|INT")
            .map(|node| PushPull::new(build, node, self.rail.logic));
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
        match id {
            FIRST_LOOK => self.check_power(context),
            PULSE_ENDS => self.show(context),
            _ if id == self.round && self.powered => {
                self.measure(context);
                if !self.qmc && self.registers[MODE] & 1 != 0 {
                    // Done once: idle again.
                    self.registers[MODE] |= 3;
                    self.draw(context);
                } else {
                    context.timer(self.round, self.period());
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let axis = NAMES.iter().position(|known| *known == name);
        match (axis, value.as_f64()) {
            (Some(axis), Some(value)) if value.is_finite() => self.field[axis] = value,
            _ => return Err(format!("understands fieldX, fieldY and fieldZ, not {name:?}")),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: if self.qmc { 0x0d } else { 0x1e },
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    /// Somewhat more than the field of the earth; a command may go further.
    fn controls(&self) -> Vec<Control> {
        ["magnetic field X", "magnetic field Y", "magnetic field Z"]
            .into_iter()
            .zip(NAMES)
            .zip(self.field)
            .map(|((label, name), value)| Control::new(name, label, (-100.0, 100.0), 0.5, "µT", value))
            .collect()
    }

    fn state(&self, _seen: &Seen) -> Value {
        let [x, y, z] = self.field;
        json!({ "kind": "compass", "fieldX": x, "fieldY": y, "fieldZ": z })
    }
}
