//! Converters on I2C: ADS1115, four channels of 16 bit (TI SBAS444), and INA219, which
//! measures the voltage over a shunt and on the bus behind it (TI SBOS448).

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, SEC, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ads1115" => boxed(Ads1115::new(spec)),
        "ina219" => boxed(Ina219::new(spec)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

/// The pointer and the 16 bit registers behind it, high byte first, as both chips do it.
#[derive(Default)]
struct Words {
    pointer: u8,
    /// Bytes of this transfer so far.
    count: usize,
    high: u8,
    out: u16,
}

impl Words {
    fn start(&mut self) {
        self.count = 0;
    }

    /// A whole register and its new value, once both bytes are there.
    fn write(&mut self, byte: u8) -> Option<(u8, u16)> {
        self.count += 1;
        match self.count {
            1 => self.pointer = byte,
            2 => self.high = byte,
            3 => {
                self.count = 1;
                return Some((self.pointer, u16::from_be_bytes([self.high, byte])));
            }
            _ => {}
        }
        None
    }

    fn read(&mut self, register: impl FnOnce(u8) -> u16) -> u8 {
        if self.count.is_multiple_of(2) {
            self.out = register(self.pointer);
        }
        self.count += 1;
        self.out.to_be_bytes()[(self.count - 1) % 2]
    }
}

/// Supply, ground and the two lines of the bus.
#[derive(Clone, Copy, Default)]
struct Body {
    supply: NodeId,
    ground: NodeId,
    scl: NodeId,
    sda: NodeId,
    current: ElId,
}

impl Body {
    fn build(build: &mut Build, supply: &str, min: f64, max: f64, source: &str) -> Self {
        let supply = build.pin(supply);
        let ground = build.pin("GND");
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        build.power(supply, ground, min, max, source.into());
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(name, node, supply, ground, Levels::Supply(0.3, 0.7), source.into());
        }
        let current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        Self {
            supply,
            ground,
            scl,
            sda,
            current,
        }
    }

    fn volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn above_ground(&self, context: &Context, node: NodeId) -> f64 {
        context.volts(node) - context.volts(self.ground)
    }

    /// What an address pin is tied to: 0 ground, 1 supply, 2 SDA, 3 SCL.
    fn strap(&self, node: Option<NodeId>, volts: &[f64]) -> u8 {
        match node {
            Some(node) if node == self.sda => 2,
            Some(node) if node == self.scl => 3,
            Some(node) => {
                let half = 0.5 * (volts[self.supply] - volts[self.ground]);
                (half > 0.0 && volts[node] - volts[self.ground] >= half) as u8
            }
            None => 0,
        }
    }
}

/// Says once when a pin is outside its absolute maximum ratings.
fn rating(context: &mut Context, told: &mut bool, part: &str, pin: &str, volts: f64, most: f64, source: &str) {
    if (volts > most + 0.05 || volts < -0.35) && !*told {
        *told = true;
        let message = format!(
            "{pin} of {part} is at {volts:.2} V, the pin takes -0.3 V to {most:.2} V; {source}, absolute maximum ratings"
        );
        context.note(Severity::Error, "pin-voltage", message);
    }
}

// Registers of the ADS1115.
const CONVERSION: u8 = 0;
const CONFIG: u8 = 1;
const LOW: u8 = 2;
const HIGH: u8 = 3;

/// The end of the pulse that says a conversion is ready.
const PULSE_ENDS: u32 = 1;

struct Ads1115 {
    spec: Spec,
    wire: Option<I2cWire>,
    body: Body,
    words: Words,
    address_pin: Option<NodeId>,
    inputs: [NodeId; 4],
    alert: Option<OpenDrain>,
    name: String,
    conversion: i16,
    config: u16,
    low: i16,
    high: i16,
    converting: bool,
    /// Conversions beyond a threshold in a row.
    beyond: u8,
    asserted: bool,
    powered: bool,
    told: bool,
    round: u32,
}

impl Ads1115 {
    fn new(spec: &Spec) -> Self {
        let mut adc = Self {
            spec: spec.clone(),
            wire: None,
            body: Body::default(),
            words: Words::default(),
            address_pin: None,
            inputs: [0; 4],
            alert: None,
            name: String::new(),
            conversion: 0,
            config: 0,
            low: 0,
            high: 0,
            converting: false,
            beyond: 0,
            asserted: false,
            powered: false,
            told: false,
            round: 0,
        };
        adc.reset();
        adc
    }

    /// Reset values of the registers (section "Register Map").
    fn reset(&mut self) {
        self.conversion = 0;
        self.config = 0x0583;
        self.low = i16::MIN;
        self.high = i16::MAX;
        self.converting = false;
        self.beyond = 0;
        self.asserted = false;
        self.words = Words::default();
    }

    fn single(&self) -> bool {
        self.config & 0x100 != 0
    }

    /// Time of one conversion at the data rate DR.
    fn period(&self) -> Ps {
        SEC / [8, 16, 32, 64, 128, 250, 475, 860][(self.config >> 5 & 7) as usize]
    }

    fn address(&self, volts: &[f64]) -> u8 {
        0x48 + self.body.strap(self.address_pin, volts)
    }

    /// The input of the multiplexer in volts.
    fn input_volts(&self, context: &Context) -> f64 {
        let at = |input: usize| self.body.above_ground(context, self.inputs[input]);
        match self.config >> 12 & 7 {
            0 => at(0) - at(1),
            1 => at(0) - at(3),
            2 => at(1) - at(3),
            3 => at(2) - at(3),
            mux => at(mux as usize - 4),
        }
    }

    /// Full scale of the gain PGA in volts.
    fn scale(&self) -> f64 {
        [6.144, 4.096, 2.048, 1.024, 0.512, 0.256, 0.256, 0.256][(self.config >> 9 & 7) as usize]
    }

    /// ALERT/RDY is open drain; COMP_POL says which level means asserted.
    fn show(&self, context: &mut Context) {
        let active_high = self.config & 8 != 0;
        let used = self.powered && self.config & 3 != 3;
        if let Some(alert) = self.alert {
            alert.low(context, used && self.asserted != active_high);
        }
    }

    /// The thresholds that turn the comparator into a ready signal.
    fn ready_mode(&self) -> bool {
        self.high < 0 && self.low >= 0
    }

    fn compare(&mut self, context: &mut Context) {
        let queue = self.config & 3;
        if queue == 3 {
            return;
        }
        if self.ready_mode() {
            self.asserted = true;
            // In continuous mode a pulse of about 8 us.
            if !self.single() {
                context.timer(self.round * 2 + PULSE_ENDS, 8 * US);
            }
            return;
        }
        let window = self.config & 0x10 != 0;
        let latched = self.config & 4 != 0;
        let value = self.conversion;
        if value > self.high || window && value < self.low {
            self.beyond = self.beyond.saturating_add(1);
            if self.beyond >= [1, 2, 4][queue as usize] {
                self.asserted = true;
            }
        } else {
            self.beyond = 0;
            let back = window || value < self.low;
            if back && !latched {
                self.asserted = false;
            }
        }
    }

    fn begin(&mut self, context: &mut Context) {
        self.round += 1;
        self.converting = true;
        context.timer(self.round * 2, self.period());
    }

    fn finish(&mut self, context: &mut Context) {
        let code = self.input_volts(context) / self.scale() * 32768.0;
        self.conversion = code.round().clamp(-32768.0, 32767.0) as i16;
        for (index, &node) in self.inputs.iter().enumerate() {
            let volts = self.body.above_ground(context, node);
            let most = self.body.volts(context) + 0.3;
            let pin = ["AIN0", "AIN1", "AIN2", "AIN3"][index];
            rating(
                context,
                &mut self.told,
                &self.name,
                pin,
                volts,
                most,
                "ADS1115 data sheet",
            );
        }
        self.compare(context);
        if self.single() {
            self.converting = false;
            self.draw(context);
        } else {
            context.timer(self.round * 2, self.period());
        }
        self.show(context);
    }

    fn draw(&self, context: &mut Context) {
        // 150 uA while it converts, 0.5 uA powered down (electrical characteristics).
        let amps = match (self.powered, self.converting) {
            (false, _) => 0.0,
            (true, true) => 150e-6,
            (true, false) => 0.5e-6,
        };
        let volts = self.body.volts(context);
        context.load(self.body.current, amps, volts);
    }

    fn check_power(&mut self, context: &mut Context) {
        // VDD from 2.0 V.
        let powered = self.body.volts(context) >= 2.0;
        if powered != self.powered {
            self.powered = powered;
            self.round += 1;
            self.reset();
            self.draw(context);
            self.show(context);
        }
    }

    fn write_register(&mut self, context: &mut Context, register: u8, value: u16) {
        match register {
            CONFIG => {
                let busy = self.converting && self.single();
                self.config = value & 0x7fff;
                self.beyond = 0;
                self.asserted = false;
                // OS starts a single conversion; without MODE they follow each other.
                if !self.single() || value & 0x8000 != 0 && !busy {
                    self.begin(context);
                }
                self.draw(context);
                self.show(context);
            }
            LOW => self.low = value as i16,
            HIGH => self.high = value as i16,
            _ => {}
        }
    }
}

impl I2cModel for Ads1115 {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.words.start();
        self.powered && address == self.address(context.volts)
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if let Some((register, value)) = self.words.write(byte) {
            self.write_register(context, register & 3, value);
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let ready = !self.converting || !self.single();
        let (conversion, config) = (self.conversion, self.config | (ready as u16) << 15);
        let (low, high) = (self.low, self.high);
        let byte = self.words.read(|pointer| match pointer & 3 {
            CONVERSION => conversion as u16,
            CONFIG => config,
            LOW => low as u16,
            _ => high as u16,
        });
        // A latched comparator is released by reading the result.
        if self.words.pointer & 3 == CONVERSION && self.config & 4 != 0 && self.asserted {
            self.asserted = false;
            self.show(context);
        }
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Ads1115 {
    fn build(&mut self, build: &mut Build) {
        self.body = Body::build(build, "VDD|VCC", 2.0, 5.5, &self.spec.source);
        self.name = build.part().id.clone();
        self.address_pin = build.try_pin("ADDR");
        for (index, input) in self.inputs.iter_mut().enumerate() {
            *input = build.pin(&format!("AIN{index}|A{index}"));
        }
        self.alert = build.try_pin("ALERT|ALRT|RDY").map(|node| OpenDrain::new(build, node));
        self.wire = Some(I2cWire::new(build, self.body.scl, self.body.sda));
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
        if id / 2 != self.round || !self.powered {
            return;
        }
        if id & PULSE_ENDS != 0 {
            self.asserted = false;
            self.show(context);
        } else if self.converting {
            self.finish(context);
        }
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x48,
            scl: self.body.scl,
            sda: self.body.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "adc",
            "volts": self.conversion as f64 * self.scale() / 32768.0,
            "code": self.conversion,
        })
    }
}

struct Ina219 {
    spec: Spec,
    wire: Option<I2cWire>,
    body: Body,
    words: Words,
    address_pins: [Option<NodeId>; 2],
    plus: NodeId,
    minus: NodeId,
    name: String,
    /// Configuration, shunt, bus, power, current, calibration.
    registers: [u16; 6],
    powered: bool,
    told: bool,
    round: u32,
}

const RESET_CONFIG: u16 = 0x399f;
/// Conversion ready and overflow, in the bus voltage register.
const READY: u16 = 2;
const OVERFLOW: u16 = 1;

/// Time and bits of one of the ADC settings BADC and SADC (table 5).
fn setting(field: u16) -> (Ps, u32) {
    if field & 8 != 0 {
        ((532 * US) << (field & 7), 12)
    } else {
        ([84, 148, 276, 532][(field & 3) as usize] * US, 9 + (field & 3) as u32)
    }
}

/// Counts of `step` volts, coarser by what the resolution leaves out.
fn counts(volts: f64, step: f64, bits: u32, most: i32) -> i32 {
    let coarse = 1 << (12 - bits);
    ((volts / (step * coarse as f64)).round() as i32 * coarse).clamp(-most, most)
}

impl Ina219 {
    fn new(spec: &Spec) -> Self {
        let mut meter = Self {
            spec: spec.clone(),
            wire: None,
            body: Body::default(),
            words: Words::default(),
            address_pins: [None; 2],
            plus: 0,
            minus: 0,
            name: String::new(),
            registers: [0; 6],
            powered: false,
            told: false,
            round: 0,
        };
        meter.registers[0] = RESET_CONFIG;
        meter
    }

    fn address(&self, volts: &[f64]) -> u8 {
        let [a0, a1] = self.address_pins.map(|pin| self.body.strap(pin, volts));
        0x40 | a1 << 2 | a0
    }

    /// Time of a round of conversions, nothing if it is powered down or the ADC is off.
    fn period(&self) -> Option<Ps> {
        let config = self.registers[0];
        let shunt = if config & 1 != 0 {
            setting(config >> 3 & 15).0
        } else {
            0
        };
        let bus = if config & 2 != 0 {
            setting(config >> 7 & 15).0
        } else {
            0
        };
        (shunt + bus > 0).then_some(shunt + bus)
    }

    fn schedule(&mut self, context: &mut Context) {
        self.round += 1;
        if let Some(period) = self.period() {
            context.timer(self.round, period);
        }
    }

    fn measure(&mut self, context: &mut Context) {
        let config = self.registers[0];
        let (plus, minus) = (
            self.body.above_ground(context, self.plus),
            self.body.above_ground(context, self.minus),
        );
        for (pin, volts) in [("IN+", plus), ("IN-", minus)] {
            rating(
                context,
                &mut self.told,
                &self.name,
                pin,
                volts,
                26.0,
                "INA219 data sheet",
            );
        }
        if config & 1 != 0 {
            // PG: 40, 80, 160 or 320 mV at 10 uV a count.
            let most = 4000 << (config >> 11 & 3);
            let bits = setting(config >> 3 & 15).1;
            self.registers[1] = counts(plus - minus, 10e-6, bits, most) as i16 as u16;
        }
        let mut flags = READY;
        if config & 2 != 0 {
            // BRNG: 16 or 32 V at 4 mV a count.
            let most = if config & 0x2000 != 0 { 8000 } else { 4000 };
            let bits = setting(config >> 7 & 15).1;
            let bus = counts(minus, 4e-3, bits, most).max(0);
            self.registers[2] = (bus as u16) << 3;
        }
        // Current = shunt x calibration / 4096, power = current x bus / 5000 (section 8.5).
        let current = (self.registers[1] as i16 as i64) * self.registers[5] as i64 / 4096;
        let power = current.abs() * (self.registers[2] >> 3) as i64 / 5000;
        if i16::try_from(current).is_err() || power > u16::MAX as i64 {
            flags |= OVERFLOW;
        }
        self.registers[4] = current.clamp(i16::MIN as i64, i16::MAX as i64) as u16;
        self.registers[3] = power.min(u16::MAX as i64) as u16;
        self.registers[2] = self.registers[2] & !7 | flags;
    }

    fn draw(&self, context: &mut Context) {
        // 0.7 mA while it measures, 6 uA powered down (electrical characteristics).
        let amps = match (self.powered, self.registers[0] & 3) {
            (false, _) => 0.0,
            (true, 0) => 6e-6,
            (true, _) => 0.7e-3,
        };
        let volts = self.body.volts(context);
        context.load(self.body.current, amps, volts);
    }

    fn check_power(&mut self, context: &mut Context) {
        // VS from 3 V.
        let powered = self.body.volts(context) >= 3.0;
        if powered != self.powered {
            self.powered = powered;
            self.registers = [RESET_CONFIG, 0, 0, 0, 0, 0];
            self.words = Words::default();
            self.round += 1;
            if powered {
                self.schedule(context);
            }
            self.draw(context);
        }
    }

    fn write_register(&mut self, context: &mut Context, register: u8, value: u16) {
        match register {
            0 => {
                if value & 0x8000 != 0 {
                    self.registers = [RESET_CONFIG, 0, 0, 0, 0, 0];
                } else {
                    self.registers[0] = value;
                    self.registers[2] &= !READY;
                }
                self.schedule(context);
                self.draw(context);
            }
            // The lowest bit of the calibration cannot be set.
            5 => self.registers[5] = value & !1,
            _ => {}
        }
    }
}

impl I2cModel for Ina219 {
    fn start(&mut self, context: &mut Context, address: u8, _read: bool) -> bool {
        self.words.start();
        self.powered && address == self.address(context.volts)
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if let Some((register, value)) = self.words.write(byte) {
            self.write_register(context, register, value);
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let registers = self.registers;
        let byte = self
            .words
            .read(|pointer| registers.get(pointer as usize).copied().unwrap_or(0));
        // Reading the power register clears the ready bit.
        if self.words.pointer == 3 {
            self.registers[2] &= !READY;
        }
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Ina219 {
    fn build(&mut self, build: &mut Build) {
        self.body = Body::build(build, "VS|VCC|VDD", 3.0, 5.5, &self.spec.source);
        self.name = build.part().id.clone();
        self.address_pins = [build.try_pin("A0"), build.try_pin("A1")];
        self.plus = build.pin("IN+|VIN+");
        self.minus = build.pin("IN-|VIN-");
        // Input impedance of the bus voltage measurement: 320 kohm.
        build.add(ElementDef::Resistor {
            a: self.minus,
            b: self.body.ground,
            ohms: 320e3,
        });
        if let Some(ohms) = self.spec.opt("shunt") {
            build.add(ElementDef::Resistor {
                a: self.plus,
                b: self.minus,
                ohms,
            });
        }
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [self.body.scl, self.body.sda] {
                build.add(ElementDef::Resistor {
                    a: self.body.supply,
                    b: line,
                    ohms,
                });
            }
        }
        self.wire = Some(I2cWire::new(build, self.body.scl, self.body.sda));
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
        if id != self.round || !self.powered {
            return;
        }
        self.measure(context);
        // MODE 5 to 7 go on; 1 to 3 are done once.
        if self.registers[0] & 4 != 0 {
            context.timer(self.round, self.period().unwrap_or(SEC));
        }
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x40,
            scl: self.body.scl,
            sda: self.body.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "meter",
            "shunt": self.registers[1] as i16 as f64 * 10e-6,
            "bus": (self.registers[2] >> 3) as f64 * 4e-3,
        })
    }
}
