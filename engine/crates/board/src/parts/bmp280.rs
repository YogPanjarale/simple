//! BMP280 and BME280: pressure, temperature and, on the BME280, humidity, on I2C or SPI.
//! Registers, times and compensation: data sheets BST-BMP280-DS001 and BST-BME280-DS002.

use super::i2c::{I2cModel, I2cWire};
use super::spi::{SpiModel, SpiWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "bmp280" => boxed(Bmp280::new(spec)),
        _ => None,
    }
}

/// The calibration constants of this model. For temperature and pressure they are those of
/// the worked example (BMP280 data sheet, section 3.12); it has none for humidity, so those
/// are values as a real sensor might hold.
const T: [i32; 3] = [27504, 26435, -1000];
const P: [i64; 9] = [36477, -10685, 3024, 2855, 140, -7, 15500, -14600, 6000];
const H: [i32; 6] = [75, 362, 0, 315, 50, 30];

/// The finest step of temperature the compensation knows, from a raw value of 20 bits.
fn fine(raw: i32) -> i32 {
    let first = (((raw >> 3) - (T[0] << 1)) * T[1]) >> 11;
    let apart = (raw >> 4) - T[0];
    let second = (((apart * apart) >> 12) * T[2]) >> 14;
    first + second
}

/// Pascal times 256, the formula with 64 bit integers.
fn pressure(raw: i32, fine: i32) -> i64 {
    let mut first = fine as i64 - 128_000;
    let mut second = first * first * P[5];
    second += (first * P[4]) << 17;
    second += P[3] << 35;
    first = ((first * first * P[2]) >> 8) + ((first * P[1]) << 12);
    first = (((1_i64 << 47) + first) * P[0]) >> 33;
    let mut value = 1_048_576 - raw as i64;
    value = (((value << 31) - second) * 3125) / first;
    first = (P[8] * (value >> 13) * (value >> 13)) >> 25;
    second = (P[7] * value) >> 19;
    ((value + first + second) >> 8) + (P[6] << 4)
}

/// Percent times 1024.
fn humidity(raw: i32, fine: i32) -> i32 {
    let [h1, h2, h3, h4, h5, h6] = H;
    let around = fine - 76_800;
    let first = ((raw << 14) - (h4 << 20) - h5 * around + 16_384) >> 15;
    let slope = (((around * h6) >> 10) * (((around * h3) >> 11) + 32_768)) >> 10;
    let value = first * (((slope + 2_097_152) * h2 + 8192) >> 14);
    let value = value - (((((value >> 15) * (value >> 15)) >> 7) * h1) >> 4);
    value.clamp(0, 419_430_400) >> 12
}

/// The raw value, a multiple of `step` below `end`, whose result is closest to `wanted`.
/// The result has to rise with the raw value.
fn raw_for(wanted: f64, end: i32, step: i32, result: impl Fn(i32) -> f64) -> i32 {
    let (mut low, mut high) = (0, (end - 1) / step);
    while low < high {
        let middle = (low + high) / 2;
        if result(middle * step) < wanted {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let above = low * step;
    let below = (low - 1).max(0) * step;
    if (result(below) - wanted).abs() < (result(above) - wanted).abs() {
        below
    } else {
        above
    }
}

const CALIBRATION: usize = 0x88;
const ID: usize = 0xd0;
const RESET: usize = 0xe0;
const CTRL_HUM: usize = 0xf2;
const STATUS: usize = 0xf3;
const CTRL_MEAS: usize = 0xf4;
const CONFIG: usize = 0xf5;
const DATA: usize = 0xf7;

const FIRST_LOOK: u32 = u32::MAX;

struct Bmp280 {
    spec: Spec,
    i2c: Option<I2cWire>,
    spi: Option<SpiWire>,
    humid: bool,
    registers: [u8; 256],
    /// The registers as one transfer sees them, so that a burst belongs together.
    shadow: [u8; 256],
    at: u8,
    /// I2C: the next byte is a register address. SPI: the next byte is a command.
    first: bool,
    /// SPI: a read goes on to the end of the transfer.
    reading: bool,
    /// ctrl_hum as the last write of ctrl_meas took it over.
    hum_control: u8,
    /// What the IIR filter keeps of temperature and pressure.
    filtered: Option<[f64; 2]>,
    /// Temperature in degrees Celsius, pressure in pascal, humidity in percent.
    values: [f64; 3],
    supply: NodeId,
    ground: NodeId,
    io: NodeId,
    csb: Option<NodeId>,
    sdo: Option<NodeId>,
    open: [bool; 2],
    /// CSB is tied to the supply or not there, so it is I2C for good.
    only_i2c: bool,
    /// CSB has been low: SPI until the power goes.
    in_spi: bool,
    name: String,
    current: ElId,
    powered: bool,
    measuring: bool,
    round: u32,
}

impl Bmp280 {
    fn new(spec: &Spec) -> Self {
        let mut sensor = Self {
            spec: spec.clone(),
            i2c: None,
            spi: None,
            humid: spec.num("humidity", 0.0) != 0.0,
            registers: [0; 256],
            shadow: [0; 256],
            at: 0,
            first: false,
            reading: false,
            hum_control: 0,
            filtered: None,
            values: [25.0, 101_325.0, 50.0],
            supply: 0,
            ground: 0,
            io: 0,
            csb: None,
            sdo: None,
            open: [false; 2],
            only_i2c: true,
            in_spi: false,
            name: String::new(),
            current: 0,
            powered: false,
            measuring: false,
            round: 0,
        };
        sensor.reset();
        sensor
    }

    /// The registers after power-on: the calibration from the NVM and no result.
    fn reset(&mut self) {
        self.registers = [0; 256];
        let mut at = CALIBRATION;
        for value in T.map(i64::from).into_iter().chain(P) {
            self.registers[at..at + 2].copy_from_slice(&(value as u16).to_le_bytes());
            at += 2;
        }
        if self.humid {
            let [h1, h2, h3, h4, h5, h6] = H;
            self.registers[0xa1] = h1 as u8;
            self.registers[0xe1..0xe3].copy_from_slice(&(h2 as i16).to_le_bytes());
            self.registers[0xe3] = h3 as u8;
            // H4 and H5 have twelve bits each and share a byte.
            self.registers[0xe4] = (h4 >> 4) as u8;
            self.registers[0xe5] = (h4 & 15 | (h5 & 15) << 4) as u8;
            self.registers[0xe6] = (h5 >> 4) as u8;
            self.registers[0xe7] = h6 as u8;
        }
        self.registers[ID] = if self.humid { 0x60 } else { 0x58 };
        self.registers[DATA] = 0x80;
        self.registers[DATA + 3] = 0x80;
        if self.humid {
            self.registers[DATA + 6] = 0x80;
        }
        self.hum_control = 0;
        self.filtered = None;
        self.measuring = false;
    }

    fn mode(&self) -> u8 {
        self.registers[CTRL_MEAS] & 3
    }

    /// Samples of temperature, pressure and humidity; 0 is skipped.
    fn oversampling(&self) -> [u32; 3] {
        let control = self.registers[CTRL_MEAS];
        [control >> 5, control >> 2 & 7, self.hum_control & 7].map(|field| match field {
            0 => 0,
            field => 1 << (field.min(5) - 1),
        })
    }

    /// The typical measurement time (section 3.8.1, BME280 section 9.1).
    fn duration(&self) -> Ps {
        let [t, p, h] = self.oversampling().map(Ps::from);
        let mut time = MS + 2 * MS * t;
        for samples in [p, h] {
            if samples > 0 {
                time += 2 * MS * samples + 500 * US;
            }
        }
        time
    }

    /// Time between two measurements in normal mode, t_sb.
    fn standby(&self) -> Ps {
        let code = (self.registers[CONFIG] >> 5) as usize;
        let micros = match (self.humid, code) {
            (true, 6) => 10_000,
            (true, 7) => 20_000,
            _ => [500, 62_500, 125_000, 250_000, 500_000, 1_000_000, 2_000_000, 4_000_000][code],
        };
        micros * US
    }

    fn measure(&mut self) {
        let [celsius, pascal, percent] = self.values;
        let [temperature, press, hum] = self.oversampling();
        let filter = [1.0, 2.0, 4.0, 8.0, 16.0, 16.0, 16.0, 16.0][(self.registers[CONFIG] >> 2 & 7) as usize];
        // Without the filter a result has 16 bits and one more for each doubling of the
        // samples (section 3.4); with it always 20.
        let step = |samples: u32| {
            if filter > 1.0 || samples == 0 {
                1
            } else {
                16 >> samples.trailing_zeros()
            }
        };
        let temperature_raw = raw_for(celsius * 5120.0, 1 << 20, step(temperature), |raw| fine(raw) as f64);
        let t_fine = fine(temperature_raw);
        let press_raw = raw_for(-pascal * 256.0, 1 << 20, step(press), |raw| {
            -(pressure(raw, t_fine) as f64)
        });
        let new = [temperature_raw as f64, press_raw as f64];
        let kept = self.filtered.map_or(new, |old| {
            [0, 1].map(|index| (old[index] * (filter - 1.0) + new[index]) / filter)
        });
        self.filtered = Some(kept);
        let words = [
            (DATA, press, kept[1].round() as u32),
            (DATA + 3, temperature, kept[0].round() as u32),
        ];
        for (at, samples, raw) in words {
            let raw = if samples > 0 { raw } else { 0x80000 };
            self.registers[at..at + 3].copy_from_slice(&(raw << 4).to_be_bytes()[1..]);
        }
        if self.humid {
            let t_fine = fine(kept[0].round() as i32);
            let raw = if hum > 0 {
                raw_for(percent * 1024.0, 1 << 16, 1, |raw| humidity(raw, t_fine) as f64)
            } else {
                0x8000
            };
            self.registers[DATA + 6..DATA + 8].copy_from_slice(&(raw as u16).to_be_bytes());
        }
    }

    fn draw(&self, context: &mut Context) {
        // Section 1: 0.7 mA while pressure is measured, 0.1 uA asleep.
        let amps = match (self.powered, self.measuring) {
            (false, _) => 0.0,
            (true, true) => 0.7e-3,
            (true, false) => 0.1e-6,
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    fn begin(&mut self, context: &mut Context) {
        self.round += 1;
        self.measuring = true;
        context.timer(self.round, self.duration());
        self.draw(context);
    }

    fn check_power(&mut self, context: &mut Context) {
        // VDD from 1.71 V, VDDIO from 1.2 V.
        let ground = context.volts(self.ground);
        let powered = context.volts(self.supply) - ground >= 1.71 && context.volts(self.io) - ground >= 1.2;
        if powered != self.powered {
            self.powered = powered;
            self.round += 1;
            self.reset();
            self.in_spi = powered && self.csb_low(context);
            self.draw(context);
        }
    }

    fn csb_low(&self, context: &Context) -> bool {
        // An open CSB is taken for I2C; the finding says that it must not be.
        !self.open[0]
            && self.csb.is_some_and(|node| {
                context.volts(node) - context.volts(self.ground)
                    < 0.5 * (context.volts(self.io) - context.volts(self.ground))
            })
    }

    fn write_register(&mut self, context: &mut Context, register: u8, byte: u8) {
        match register as usize {
            RESET if byte == 0xb6 => {
                self.round += 1;
                self.reset();
                self.draw(context);
            }
            CTRL_HUM if self.humid => self.registers[CTRL_HUM] = byte & 7,
            CONFIG => self.registers[CONFIG] = byte & 0xfd,
            CTRL_MEAS => {
                self.registers[CTRL_MEAS] = byte;
                // A change of ctrl_hum counts from here on (BME280 section 5.4.3).
                self.hum_control = self.registers[CTRL_HUM];
                if self.mode() == 0 {
                    self.round += 1;
                    self.measuring = false;
                    self.draw(context);
                } else if !self.measuring {
                    self.begin(context);
                }
            }
            _ => {}
        }
    }

    fn latch(&mut self) {
        self.shadow = self.registers;
        self.shadow[STATUS] = (self.measuring as u8) << 3;
    }

    fn next(&mut self) -> u8 {
        let byte = self.shadow[self.at as usize];
        self.at = self.at.wrapping_add(1);
        byte
    }
}

impl I2cModel for Bmp280 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        let high = self.sdo.is_some_and(|node| {
            context.volts(node) - context.volts(self.ground)
                >= 0.5 * (context.volts(self.io) - context.volts(self.ground))
        });
        if !self.powered || self.in_spi || address != 0x76 | high as u8 {
            return false;
        }
        self.first = !read;
        self.latch();
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        // Writes come in pairs of register and value (section 5.2.1).
        if self.first {
            self.at = byte;
        } else {
            self.write_register(context, self.at, byte);
        }
        self.first = !self.first;
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        self.next()
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl SpiModel for Bmp280 {
    fn select(&mut self, _context: &mut Context, _selected: bool) -> u8 {
        self.first = true;
        self.reading = false;
        self.latch();
        0
    }

    fn byte(&mut self, context: &mut Context, byte: u8) -> u8 {
        if !self.powered {
            return 0;
        }
        if self.reading {
            return self.next();
        }
        // Section 5.3: bit 7 of the first byte says read; all registers are above 0x7f.
        if self.first {
            self.at = byte | 0x80;
            self.reading = byte & 0x80 != 0;
            self.first = false;
            if self.reading {
                return self.next();
            }
        } else {
            self.write_register(context, self.at, byte);
            self.first = true;
        }
        0
    }
}

impl Device for Bmp280 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VDD|VCC");
        self.ground = build.pin("GND");
        self.io = build.try_pin("VDDIO").unwrap_or(self.supply);
        let sck = build.pin("SCK|SCL");
        let sdi = build.pin("SDI|SDA|MOSI");
        self.sdo = build.try_pin("SDO|MISO|SD0");
        self.csb = build.try_pin("CSB|CS");
        self.open = [self.csb, self.sdo].map(|pin| pin.is_some_and(|node| build.design.nodes[node].pins <= 1));
        self.only_i2c = self.open[0] || self.csb.is_none_or(|node| node == self.supply || node == self.io);
        build.power(self.supply, self.ground, 1.71, 3.6, source.clone());
        if self.io != self.supply {
            build.power(self.io, self.ground, 1.2, 3.6, source.clone());
        }
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        for (name, node) in [("SCK", sck), ("SDI", sdi)] {
            build.logic(
                name,
                node,
                self.io,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        // Modules bring the resistors of the bus along.
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [sck, sdi] {
                build.add(ElementDef::Resistor {
                    a: self.supply,
                    b: line,
                    ohms,
                });
            }
        }
        self.i2c = Some(I2cWire::new(build, sck, sdi));
        if let (false, Some(csb)) = (self.only_i2c, self.csb) {
            build.logic(
                "CSB",
                csb,
                self.io,
                self.ground,
                Levels::Supply(0.2, 0.8),
                source.clone(),
            );
            self.spi = Some(SpiWire::new(build, self.io, csb, sck, sdi, self.sdo, 0));
        }
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        self.in_spi |= self.powered && self.csb_low(context);
        if self.in_spi {
            if let Some(mut wire) = self.spi.take() {
                wire.input(context, node, self);
                self.spi = Some(wire);
            }
        } else {
            let mut wire = self.i2c.take().unwrap();
            wire.input(context, node, self);
            self.i2c = Some(wire);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            let what = [
                (
                    "CSB",
                    "csb-open",
                    "tie it to VDDIO for I2C; data sheet, table of the pins",
                ),
                (
                    "SDO",
                    "sdo-open",
                    "the I2C address is then undefined; data sheet, section 5.2",
                ),
            ];
            for ((pin, code, why), open) in what.into_iter().zip(self.open) {
                if open && self.only_i2c {
                    let message = format!("{pin} of {} is not connected: {why}", self.name);
                    context.note(Severity::Warning, code, message);
                }
            }
            return self.check_power(context);
        }
        if id != self.round || !self.powered {
            return;
        }
        if self.measuring {
            self.measure();
            self.measuring = false;
            if self.mode() == 3 {
                self.round += 1;
                context.timer(self.round, self.standby());
            } else {
                // Forced mode ends in sleep.
                self.registers[CTRL_MEAS] &= !3;
            }
            self.draw(context);
        } else if self.mode() == 3 {
            self.begin(context);
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let known = ["temperature", "pressure", "humidity"];
        let known = &known[..if self.humid { 3 } else { 2 }];
        let index = known.iter().position(|known| *known == name);
        match (index, value.as_f64()) {
            (Some(index), Some(value)) if value.is_finite() => self.values[index] = value,
            _ => return Err(format!("understands {}, not {name:?}", known.join(", "))),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.i2c.as_ref().unwrap();
        self.only_i2c.then_some(I2cAddress {
            address: 0x76,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        let ground = volts[self.ground];
        let high = self
            .sdo
            .is_some_and(|node| volts[node] - ground >= 0.5 * (volts[self.io] - ground) && volts[self.io] > ground);
        Some(0x76 | high as u8)
    }

    /// The ranges the sensor works in (BMP280 and BME280 data sheets, section 1).
    fn controls(&self) -> Vec<Control> {
        let [temperature, pressure, humidity] = self.values;
        let mut controls = vec![
            Control::new("temperature", "temperature", (-40.0, 85.0), 0.1, "°C", temperature),
            Control::new("pressure", "pressure", (30_000.0, 110_000.0), 100.0, "Pa", pressure),
        ];
        if self.humid {
            controls.push(Control::new("humidity", "humidity", (0.0, 100.0), 0.1, "%", humidity));
        }
        controls
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state = json!({
            "kind": "pressure",
            "temperature": self.values[0],
            "pressure": self.values[1],
        });
        if self.humid {
            state["humidity"] = json!(self.values[2]);
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worked example of the data sheet, section 3.12.
    #[test]
    fn the_formulas_give_the_example_of_the_data_sheet() {
        let t_fine = fine(519_888);
        assert_eq!((t_fine, (t_fine * 5 + 128) >> 8), (128_422, 2508));
        // The example says 100653.27 Pa; the integers and the floating point formula both
        // come to 100653.25.
        let pascal = pressure(415_148, t_fine) as f64 / 256.0;
        assert!((pascal - 100_653.27).abs() < 0.03, "{pascal}");
    }
}
