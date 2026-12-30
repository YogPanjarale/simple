//! BH1750FVI: ambient light in lux on I2C (ROHM, data sheet BH1750FVI).

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "bh1750" => boxed(Bh1750::new(spec)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

/// The measurement time register after power-on; the times and the count are for this value.
const MT_DEFAULT: u8 = 69;
/// The range of the register that the data sheet gives.
const MT_RANGE: (u8, u8) = (31, 254);

struct Bh1750 {
    spec: Spec,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    scl: NodeId,
    sda: NodeId,
    /// Reference of the bus and asynchronous reset.
    dvi: NodeId,
    address_pin: Option<NodeId>,
    current: ElId,
    lux: f64,
    powered: bool,
    /// Power on, as the command says it; a one-time measurement ends it.
    on: bool,
    /// The running mode: the opcode of a measurement.
    mode: Option<u8>,
    time: u8,
    data: u16,
    out: u16,
    at: usize,
    round: u32,
}

impl Bh1750 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            wire: None,
            supply: 0,
            ground: 0,
            scl: 0,
            sda: 0,
            dvi: 0,
            address_pin: None,
            current: 0,
            lux: spec.num("lux", 500.0),
            powered: false,
            on: false,
            mode: None,
            time: MT_DEFAULT,
            data: 0,
            out: 0,
            at: 0,
            round: 0,
        }
    }

    /// ADDR at 0.7 VCC or more gives 0x5C, at 0.3 VCC or less 0x23.
    fn address(&self, volts: &[f64]) -> u8 {
        let ground = volts[self.ground];
        let supply = volts[self.supply] - ground;
        let high = self
            .address_pin
            .is_some_and(|node| supply > 0.0 && volts[node] - ground >= 0.7 * supply);
        if high { 0x5c } else { 0x23 }
    }

    /// The register is written in two halves, so it can be out of range for a moment.
    fn measurement_time(&self) -> u8 {
        self.time.clamp(MT_RANGE.0, MT_RANGE.1)
    }

    /// Typical time of a measurement: 120 ms in high resolution, 16 ms in low, in proportion
    /// to the measurement time register.
    fn duration(&self, mode: u8) -> Ps {
        let base = if mode & 3 == 3 { 16 * MS } else { 120 * MS };
        base * Ps::from(self.measurement_time()) / Ps::from(MT_DEFAULT)
    }

    /// Counts are 1.2 for each lux at the default time; the second high mode has half a lux
    /// steps, the low one steps of 4 lux.
    fn counts(&self, mode: u8) -> u16 {
        let lux = if mode & 3 == 3 {
            (self.lux / 4.0).round() * 4.0
        } else {
            self.lux
        };
        let steps = if mode & 3 == 1 { 2.0 } else { 1.0 };
        (lux * 1.2 * steps * f64::from(self.measurement_time()) / f64::from(MT_DEFAULT))
            .round()
            .min(65535.0) as u16
    }

    fn draw(&self, context: &mut Context) {
        // 120 uA while it measures, 0.01 uA powered down.
        let amps = match (self.powered, self.mode.is_some()) {
            (false, _) => 0.0,
            (true, true) => 120e-6,
            (true, false) => 0.01e-6,
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    fn reset(&mut self, context: &mut Context) {
        self.round += 1;
        (self.on, self.mode, self.time, self.data) = (false, None, MT_DEFAULT, 0);
        self.draw(context);
    }

    fn check_power(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        let powered = context.volts(self.supply) - ground >= 2.4 && context.volts(self.dvi) - ground >= 0.4;
        if powered != self.powered {
            self.powered = powered;
            self.reset(context);
        }
    }

    fn opcode(&mut self, context: &mut Context, byte: u8) {
        match byte {
            0x00 => {
                self.round += 1;
                (self.on, self.mode) = (false, None);
            }
            0x01 => self.on = true,
            // Only the result, and not while powered down.
            0x07 if self.on => self.data = 0,
            0x10 | 0x11 | 0x13 | 0x20 | 0x21 | 0x23 => {
                self.round += 1;
                (self.on, self.mode) = (true, Some(byte));
                context.timer(self.round, self.duration(byte));
            }
            // Measurement time: the three high bits and the five low ones, from the next
            // measurement on.
            0x40..=0x47 => self.time = self.time & 0x1f | byte << 5,
            0x60..=0x7f => self.time = self.time & 0xe0 | byte & 0x1f,
            _ => {}
        }
        self.draw(context);
    }
}

impl I2cModel for Bh1750 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        if read {
            (self.out, self.at) = (self.data, 0);
        }
        self.powered && address == self.address(context.volts)
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        self.opcode(context, byte);
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = self.out.to_be_bytes().get(self.at).copied().unwrap_or(0xff);
        self.at += 1;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Bh1750 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        self.scl = build.pin("SCL");
        self.sda = build.pin("SDA");
        // A module without the pin has it wired on the board.
        self.dvi = build.try_pin("DVI").unwrap_or(self.supply);
        self.address_pin = build.try_pin("ADDR|ADD|ADO");
        build.power(self.supply, self.ground, 2.4, 3.6, source.clone());
        for (name, node) in [("SCL", self.scl), ("SDA", self.sda)] {
            build.logic(
                name,
                node,
                self.dvi,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.wire = Some(I2cWire::new(build, self.scl, self.sda));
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
            return self.check_power(context);
        }
        let (true, Some(mode)) = (id == self.round, self.mode) else {
            return;
        };
        self.data = self.counts(mode);
        if mode & 0x20 != 0 {
            // One time: powered down again, the result stays.
            (self.on, self.mode) = (false, None);
            self.draw(context);
        } else {
            context.timer(self.round, self.duration(mode));
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("lux", Some(lux)) if lux >= 0.0 && lux.is_finite() => self.lux = lux,
            _ => return Err(format!("understands lux, not {name:?}")),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x23,
            scl: self.scl,
            sda: self.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    /// 16 bit of counts at the default time reach 54612 lux.
    fn controls(&self) -> Vec<Control> {
        vec![Control {
            powers: true,
            ..Control::new("lux", "light", (0.1, 100_000.0), 0.05, "lux", self.lux)
        }]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "light", "lux": self.lux, "counts": self.data })
    }
}
