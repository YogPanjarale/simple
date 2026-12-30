//! DS1307 real time clock with its 56 bytes of memory, bare or on a module with a coin cell.
//! Registers, buffer and square wave: DS1307 data sheet. The module's cell keeps the clock
//! going without VCC, and it counts the time of the simulation only.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::time::{Ps, SEC};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ds1307" => boxed(Ds1307::new(spec)),
        _ => None,
    }
}

const SECONDS: usize = 0;
const MINUTES: usize = 1;
const HOURS: usize = 2;
const DAY: usize = 3;
const DATE: usize = 4;
const MONTH: usize = 5;
const YEAR: usize = 6;
const CONTROL: usize = 7;
/// Bit 7 of the seconds stops the oscillator.
const HALT: u8 = 0x80;
/// The bits that each register of the clock has.
const BITS: [u8; 8] = [0xff, 0x7f, 0x7f, 0x07, 0x3f, 0x1f, 0xff, 0x93];
/// Timer numbers are a round times two: this one is the square wave above 1 Hz.
const WAVE: u32 = 1;

pub(super) fn number(bcd: u8) -> u32 {
    (bcd >> 4) as u32 * 10 + (bcd & 15) as u32
}

pub(super) fn bcd(number: u32) -> u8 {
    (number / 10 * 16 + number % 10) as u8
}

/// Days of a month. The years are 2000 to 2099, where every fourth is a leap year.
fn days(month: u32, year: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Year, month, date, hour, minute and second of `2024-05-01T12:30:00`. A zone after it is left
/// alone: the clock holds the time as it is written.
pub(super) fn parse(text: &str) -> Option<[u32; 6]> {
    let bytes = text.as_bytes();
    let field = |from: usize, length: usize| {
        let digits = text.get(from..from + length)?;
        digits
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| digits.parse::<u32>().ok())?
    };
    let sign = |at: usize, signs: &[u8]| bytes.get(at).is_some_and(|c| signs.contains(c));
    let date = (sign(4, b"-") && sign(7, b"-")).then_some([field(0, 4)?, field(5, 2)?, field(8, 2)?])?;
    let time = if bytes.len() == 10 {
        [0; 3]
    } else {
        let marks = sign(10, b"T ") && sign(13, b":");
        let seconds = if sign(16, b":") { field(17, 2)? } else { 0 };
        marks.then_some([field(11, 2)?, field(14, 2)?, seconds])?
    };
    let [year, month, day] = date;
    let [hour, minute, second] = time;
    let fits = (2000..2100).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days(month, year)).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60;
    fits.then_some([year, month, day, hour, minute, second])
}

/// The seven registers of the clock, in the order of the DS1307 and in the 24 hour mode.
pub(super) fn clock_of([year, month, date, hour, minute, second]: [u32; 6]) -> [u8; 7] {
    let before: u32 = (2000..year)
        .map(|year| 365 + year.is_multiple_of(4) as u32)
        .sum::<u32>()
        + (1..month).map(|month| days(month, year)).sum::<u32>()
        + date
        - 1;
    let day = (before + 6) % 7 + 1;
    [second, minute, hour, day, date, month, year % 100].map(bcd)
}

/// Adds one to a BCD register; back to `first` after `last`, which answers true.
fn count(clock: &mut [u8], register: usize, first: u32, last: u32) -> bool {
    let next = number(clock[register]) + 1;
    let over = next > last;
    clock[register] = bcd(if over { first } else { next });
    over
}

/// One second more in such registers, with the hours in either mode. True when the year starts
/// again at 00. The registers hold nothing but the time: no halt or century bit.
pub(super) fn advance(clock: &mut [u8]) -> bool {
    if !(count(clock, SECONDS, 0, 59) && count(clock, MINUTES, 0, 59)) {
        return false;
    }
    let hours = clock[HOURS];
    let midnight = if hours & 0x40 == 0 {
        count(clock, HOURS, 0, 23)
    } else {
        // 12, 1, 2 ... 11; the half of the day changes at 12.
        let hour = number(hours & 0x1f) % 12 + 1;
        let afternoon = (hours & 0x20 != 0) != (hour == 12);
        clock[HOURS] = 0x40 | (afternoon as u8) << 5 | bcd(hour);
        hour == 12 && !afternoon
    };
    if !midnight {
        return false;
    }
    count(clock, DAY, 1, 7);
    let (month, year) = (number(clock[MONTH]), number(clock[YEAR]));
    count(clock, DATE, 1, days(month, year)) && count(clock, MONTH, 1, 12) && count(clock, YEAR, 0, 99)
}

/// The time in such registers as `2024-05-01 12:30:00`.
pub(super) fn written(clock: &[u8]) -> String {
    let hours = clock[HOURS];
    let hour = if hours & 0x40 == 0 {
        number(hours)
    } else {
        number(hours & 0x1f) % 12 + if hours & 0x20 != 0 { 12 } else { 0 }
    };
    format!(
        "20{:02}-{:02}-{:02} {hour:02}:{:02}:{:02}",
        number(clock[YEAR]),
        number(clock[MONTH] & 0x1f),
        number(clock[DATE]),
        number(clock[MINUTES]),
        number(clock[SECONDS] & !HALT),
    )
}

struct Ds1307 {
    spec: Spec,
    wire: Option<I2cWire>,
    /// Clock, control and memory, as the addresses 0 to 0x3f.
    registers: [u8; 64],
    /// The clock as it was at the start of a transfer, so that it does not move while being read.
    buffer: [u8; 7],
    at: usize,
    first: bool,
    supply: NodeId,
    ground: NodeId,
    output: OpenDrain,
    /// Second half of the running second.
    late: bool,
    wave_high: bool,
    /// Only the timers of these rounds count: of the seconds and of the faster square wave.
    round: u32,
    wave_round: u32,
    wave_from: Ps,
    wave_edges: u64,
}

impl Ds1307 {
    fn new(spec: &Spec) -> Self {
        let mut clock = Self {
            spec: spec.clone(),
            wire: None,
            registers: [0; 64],
            buffer: [0; 7],
            at: 0,
            first: false,
            supply: 0,
            ground: 0,
            output: OpenDrain::default(),
            late: false,
            wave_high: false,
            round: 0,
            wave_round: 0,
            wave_from: 0,
            wave_edges: 0,
        };
        // The control register as at power-on: no square wave, both rate bits set.
        clock.registers[CONTROL] = 0x03;
        // Saturday, 1 January 2000, until somebody sets it.
        clock.set([2000, 1, 1, 0, 0, 0]);
        clock
    }

    /// Sets the clock, running and in the 24 hour mode. Day 1 is Sunday.
    fn set(&mut self, time: [u32; 6]) {
        self.registers[..7].copy_from_slice(&clock_of(time));
    }

    fn halted(&self) -> bool {
        self.registers[SECONDS] & HALT != 0
    }

    /// Hertz of the square wave if it is faster than the clock's own second.
    fn fast(&self) -> Option<u64> {
        let control = self.registers[CONTROL];
        let rate = [1, 4096, 8192, 32_768][(control & 3) as usize];
        (control & 0x10 != 0 && rate > 1 && !self.halted()).then_some(rate)
    }

    fn powered(&self, context: &Context) -> bool {
        // Below 1.25 times the voltage of a 3 V cell the chip runs on it and does not talk.
        context.volts(self.supply) - context.volts(self.ground) >= 3.75
    }

    /// SQW is open drain: low, or released.
    fn show(&self, context: &mut Context) {
        let control = self.registers[CONTROL];
        let high = if control & 0x10 == 0 {
            control & 0x80 != 0
        } else if control & 3 == 0 {
            // Low in the first half of a second.
            self.late
        } else {
            self.wave_high
        };
        self.output.low(context, self.powered(context) && !high);
    }

    /// When edge number `edges` of the square wave comes, without the error of adding up halves.
    fn edge(&self, rate: u64, edges: u64) -> Ps {
        self.wave_from + (edges as u128 * SEC as u128 / (2 * rate as u128)) as Ps
    }

    fn start_wave(&mut self, context: &mut Context) {
        self.wave_round += 1;
        self.wave_high = false;
        if let Some(rate) = self.fast() {
            (self.wave_from, self.wave_edges) = (context.t, 1);
            context.timer(self.wave_round * 2 + WAVE, self.edge(rate, 1) - context.t);
        }
    }

    /// The countdown of the second starts again.
    fn restart(&mut self, context: &mut Context) {
        self.round += 1;
        self.late = false;
        if !self.halted() {
            context.timer(self.round * 2, SEC / 2);
        }
    }

    fn write_register(&mut self, context: &mut Context, byte: u8) {
        let register = self.at;
        self.registers[register] = byte & BITS.get(register).copied().unwrap_or(0xff);
        if register == SECONDS {
            self.restart(context);
        }
        if register == SECONDS || register == CONTROL {
            self.start_wave(context);
            self.show(context);
        }
    }

    fn latch(&mut self) {
        self.buffer.copy_from_slice(&self.registers[..7]);
    }
}

impl I2cModel for Ds1307 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        if address != 0x68 || !self.powered(context) {
            return false;
        }
        self.first = !read;
        self.latch();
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

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = *self.buffer.get(self.at).unwrap_or(&self.registers[self.at]);
        self.at = (self.at + 1) & 63;
        // Past the end it starts again, with the time of now.
        if self.at == 0 {
            self.latch();
        }
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Ds1307 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|5V");
        self.ground = build.pin("GND");
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        let square = build.pin("SQW|SQW/OUT|SQ|DS");
        let source = "DS1307 data sheet".to_string();
        build.power(self.supply, self.ground, 4.5, 5.5, source.clone());
        // Standby current: 200 uA at most.
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: 5.0 / 200e-6,
        });
        // The data sheet gives 0.8 V and 2.2 V at 5 V.
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.16, 0.44),
                source.clone(),
            );
        }
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [scl, sda] {
                build.add(ElementDef::Resistor {
                    a: self.supply,
                    b: line,
                    ohms,
                });
            }
        }
        self.output = OpenDrain::new(build, square);
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(0, SEC / 2);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.supply {
            self.show(context);
        }
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id & WAVE != 0 {
            let Some(rate) = self.fast() else { return };
            if id / 2 == self.wave_round {
                self.wave_high = !self.wave_high;
                self.wave_edges += 1;
                context.timer(id, self.edge(rate, self.wave_edges).saturating_sub(context.t));
                self.show(context);
            }
        } else if id / 2 == self.round {
            self.late = !self.late;
            if !self.late {
                advance(&mut self.registers);
            }
            context.timer(id, SEC / 2);
            self.show(context);
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let Some(time) = value.as_str().filter(|_| name == "time").and_then(parse) else {
            return Err(format!(
                "understands time with a value like 2024-05-01T12:30:00 (2000 to 2099), not {name:?} {value}"
            ));
        };
        self.set(time);
        self.restart(context);
        self.start_wave(context);
        self.show(context);
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: 0x68,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn state(&self, _seen: &Seen) -> Value {
        let time = written(&self.registers);
        json!({ "kind": "rtc", "time": time, "running": !self.halted() })
    }
}
