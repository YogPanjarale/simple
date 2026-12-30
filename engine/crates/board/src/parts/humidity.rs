//! Humidity and temperature sensors on I2C: SHT30, SHT31 and SHT35 (Sensirion, data sheet
//! SHT3x-DIS) and AHT20 (Aosong, data sheet AHT20 version 1.1).

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::{OpenDrain, PushPull};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "sht3x" => boxed(Sht3x::new(spec)),
        "aht20" => boxed(Aht20::new(spec)),
        _ => None,
    }
}

/// CRC-8 of both makers: polynomial 0x31, start value 0xff.
fn crc(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0xff, |crc, byte| {
        (0..8).fold(crc ^ byte, |crc, _| crc << 1 ^ if crc & 0x80 != 0 { 0x31 } else { 0 })
    })
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// The sensor lets SCL go.
const STRETCH_ENDS: u32 = u32::MAX - 1;

/// The values a person sets, and the sliders for them: degrees Celsius and percent.
#[derive(Clone, Copy)]
struct Air {
    celsius: f64,
    percent: f64,
}

impl Air {
    fn new(spec: &Spec) -> Self {
        Self {
            celsius: spec.num("temperature", 25.0),
            percent: spec.num("humidity", 50.0),
        }
    }

    fn set(&mut self, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("temperature", Some(value)) if value.is_finite() => self.celsius = value,
            ("humidity", Some(value)) if value.is_finite() => self.percent = value.clamp(0.0, 100.0),
            _ => return Err(format!("understands temperature, humidity, not {name:?}")),
        }
        Ok(())
    }

    fn controls(&self, (low, high): (f64, f64)) -> Vec<Control> {
        vec![
            Control::new("temperature", "temperature", (low, high), 0.1, "°C", self.celsius),
            Control::new("humidity", "humidity", (0.0, 100.0), 0.1, "%", self.percent),
        ]
    }

    fn state(&self) -> Value {
        json!({ "kind": "climate", "temperature": self.celsius, "humidity": self.percent })
    }
}

/// Supply, ground, the two lines of the bus and the current the chip takes.
#[derive(Clone, Copy, Default)]
struct Body {
    supply: NodeId,
    ground: NodeId,
    scl: NodeId,
    sda: NodeId,
    current: ElId,
}

impl Body {
    fn build(build: &mut Build, min: f64, source: &str) -> Self {
        let supply = build.pin("VDD|VCC");
        let ground = build.pin("GND|VSS");
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        build.power(supply, ground, min, 5.5, source.into());
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(name, node, supply, ground, Levels::Supply(0.3, 0.7), source.into());
        }
        let current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        build.timer(FIRST_LOOK, 0);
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

    fn draw(&self, context: &mut Context, amps: f64) {
        let volts = self.volts(context);
        context.load(self.current, amps, volts);
    }
}

/// Times of the SHT3x (data sheet, tables 4 and 5): power-up 0.5 ms, soft reset 1.5 ms at most,
/// and the typical measurement times of high, medium and low repeatability.
const SHT_POWER_UP: Ps = 500 * US;
const SHT_RESET: Ps = 1500 * US;
const SHT_MEASURE: [Ps; 3] = [12_500 * US, 4_500 * US, 2_500 * US];

/// Bits of the status register (table 17).
const ALERT_PENDING: u16 = 1 << 15;
const HEATER: u16 = 1 << 13;
const RH_ALERT: u16 = 1 << 11;
const T_ALERT: u16 = 1 << 10;
const RESET_SEEN: u16 = 1 << 4;
const COMMAND_FAILED: u16 = 1 << 1;

struct Periodic {
    start: Ps,
    period: Ps,
    measure: Ps,
    /// The last result that was fetched.
    fetched: u64,
}

struct Sht3x {
    spec: Spec,
    wire: Option<I2cWire>,
    body: Body,
    air: Air,
    address_pin: Option<NodeId>,
    reset_pin: Option<NodeId>,
    alert: Option<PushPull>,
    hold: Option<OpenDrain>,
    name: String,
    address_open: bool,
    powered: bool,
    /// Bytes of the running write.
    command: Vec<u8>,
    general: bool,
    status: u16,
    /// Until then the chip does not answer at all.
    ready: Ps,
    /// A single shot: when it is done, whether SCL is held, and the six bytes.
    shot: Option<(Ps, bool, [u8; 6])>,
    periodic: Option<Periodic>,
    fetching: bool,
    /// The status, waiting to be read.
    out: Vec<u8>,
    /// What the running read gives, and how long it holds SCL first.
    answer: Vec<u8>,
    held_until: Ps,
    at: usize,
    /// Until then it measures a single shot.
    measuring: Ps,
}

impl Sht3x {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            wire: None,
            body: Body::default(),
            air: Air::new(spec),
            address_pin: None,
            reset_pin: None,
            alert: None,
            hold: None,
            name: String::new(),
            address_open: false,
            powered: false,
            command: Vec::new(),
            general: false,
            status: 0,
            ready: 0,
            shot: None,
            periodic: None,
            fetching: false,
            out: Vec::new(),
            answer: Vec::new(),
            held_until: 0,
            at: 0,
            measuring: 0,
        }
    }

    fn reset(&mut self, context: &mut Context, wait: Ps) {
        self.status = ALERT_PENDING | RESET_SEEN;
        self.ready = context.t + wait;
        self.shot = None;
        self.periodic = None;
        self.fetching = false;
        self.command.clear();
        self.out.clear();
        self.answer.clear();
        (self.held_until, self.measuring) = (0, 0);
        if let Some(hold) = self.hold {
            hold.low(context, false);
        }
        self.draw(context);
    }

    fn draw(&self, context: &mut Context) {
        // Table 3: 600 uA while measuring, 45 uA idle in periodic mode, 0.2 uA otherwise.
        let amps = match () {
            _ if !self.powered => 0.0,
            _ if context.t < self.measuring => 600e-6,
            _ if self.periodic.is_some() => 45e-6,
            _ => 0.2e-6,
        };
        self.body.draw(context, amps);
    }

    fn check_power(&mut self, context: &mut Context) {
        let powered = self.body.volts(context) >= 2.15
            && self.reset_pin.is_none_or(|node| {
                // An open nRESET is pulled up inside (data sheet, section 2.3).
                context.volts(node) - context.volts(self.body.ground) >= 0.5 * self.body.volts(context)
            });
        if powered != self.powered {
            self.powered = powered;
            self.reset(context, SHT_POWER_UP);
            if let Some(alert) = self.alert {
                // Low while there is no alert; the alert limits are not modelled.
                alert.drive(context, powered.then_some(false));
            }
        }
    }

    fn address(&self, volts: &[f64]) -> u8 {
        let ground = volts[self.body.ground];
        let supply = volts[self.body.supply] - ground;
        let high = self
            .address_pin
            .is_some_and(|node| supply > 0.0 && volts[node] - ground >= 0.5 * supply);
        0x44 | high as u8
    }

    /// Temperature and humidity as the chip sends them (section 4.13).
    fn words(&self) -> [u8; 6] {
        let word = |value: f64| ((value * 65535.0).round().clamp(0.0, 65535.0) as u16).to_be_bytes();
        let [t0, t1] = word((self.air.celsius + 45.0) / 175.0);
        let [h0, h1] = word(self.air.percent / 100.0);
        [t0, t1, crc(&[t0, t1]), h0, h1, crc(&[h0, h1])]
    }

    fn execute(&mut self, context: &mut Context, command: u16) {
        self.out.clear();
        self.fetching = false;
        // Commands of the single shot (table 9), with and without clock stretching, and of the
        // periodic mode (table 10): the period and the repeatability.
        let single = match command {
            0x2c06 => Some((true, 0)),
            0x2c0d => Some((true, 1)),
            0x2c10 => Some((true, 2)),
            0x2400 => Some((false, 0)),
            0x240b => Some((false, 1)),
            0x2416 => Some((false, 2)),
            _ => None,
        };
        let periodic = match command {
            0x2032 => Some((2000, 0)),
            0x2024 => Some((2000, 1)),
            0x202f => Some((2000, 2)),
            0x2130 => Some((1000, 0)),
            0x2126 => Some((1000, 1)),
            0x212d => Some((1000, 2)),
            0x2236 => Some((500, 0)),
            0x2220 => Some((500, 1)),
            0x222b => Some((500, 2)),
            0x2334 => Some((250, 0)),
            0x2322 => Some((250, 1)),
            0x2329 => Some((250, 2)),
            0x2737 => Some((100, 0)),
            0x2721 => Some((100, 1)),
            0x272a => Some((100, 2)),
            // ART, four a second.
            0x2b32 => Some((250, 0)),
            _ => None,
        };
        // The bit tells of the command before, so reading it keeps it.
        if command != 0xf32d {
            self.status &= !COMMAND_FAILED;
        }
        if (single.is_some() || periodic.is_some()) && self.periodic.is_some() {
            // Break (0x3093) has to come first (section 4.8).
            self.status |= COMMAND_FAILED;
            return;
        }
        if let Some((stretch, repeat)) = single {
            let time = SHT_MEASURE[repeat];
            self.shot = Some((context.t + time, stretch, self.words()));
            self.measuring = context.t + time;
            context.timer(0, time);
            self.draw(context);
            return;
        }
        if let Some((millis, repeat)) = periodic {
            self.shot = None;
            self.periodic = Some(Periodic {
                start: context.t,
                period: millis * MS,
                measure: SHT_MEASURE[repeat],
                fetched: 0,
            });
            self.draw(context);
            return;
        }
        match command {
            0xe000 => self.fetching = true,
            0x3093 => {
                self.periodic = None;
                self.ready = context.t + MS;
                self.draw(context);
            }
            0x30a2 => self.reset(context, SHT_RESET),
            0x306d => self.status |= HEATER,
            0x3066 => self.status &= !HEATER,
            0x3041 => self.status &= !(ALERT_PENDING | RH_ALERT | T_ALERT | RESET_SEEN),
            0xf32d => {
                let [high, low] = self.status.to_be_bytes();
                self.out = vec![high, low, crc(&[high, low])];
            }
            _ => self.status |= COMMAND_FAILED,
        }
    }

    /// Takes the bytes of a read, each result once (section 4.3); `false` if there is none.
    fn prepare(&mut self, t: Ps) -> bool {
        (self.at, self.held_until) = (0, 0);
        self.answer = std::mem::take(&mut self.out);
        if !self.answer.is_empty() {
            return true;
        }
        if let Some((ready, stretch, words)) = self.shot {
            if t < ready && !stretch {
                return false;
            }
            self.shot = None;
            self.held_until = ready;
            self.answer = words.to_vec();
            return true;
        }
        let words = self.words();
        if let (true, Some(periodic)) = (self.fetching, self.periodic.as_mut()) {
            let done = (t + periodic.period).saturating_sub(periodic.start + periodic.measure) / periodic.period;
            if done > periodic.fetched {
                periodic.fetched = done;
                self.fetching = false;
                self.answer = words.to_vec();
                return true;
            }
        }
        false
    }
}

impl I2cModel for Sht3x {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        self.general = address == 0 && !read;
        self.command.clear();
        if !self.powered || context.t < self.ready || !self.general && address != self.address(context.volts) {
            return false;
        }
        match self.shot {
            // While it measures without clock stretching it does not answer.
            Some((ready, false, _)) if context.t < ready => false,
            _ => !read || self.prepare(context.t),
        }
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.general {
            // General call reset (section 4.9).
            if byte == 0x06 {
                self.reset(context, SHT_RESET);
            }
            return true;
        }
        self.command.push(byte);
        if let [high, low] = self.command[..] {
            self.execute(context, u16::from_be_bytes([high, low]));
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        if let (0, Some(hold)) = (self.at, self.hold)
            && context.t < self.held_until
        {
            hold.low(context, true);
            context.timer(STRETCH_ENDS, self.held_until - context.t);
        }
        let byte = self.answer.get(self.at).copied().unwrap_or(0xff);
        self.at += 1;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Sht3x {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.body = Body::build(build, 2.15, &source);
        self.name = build.part().id.clone();
        self.address_pin = build.try_pin("ADDR");
        self.address_open = self.address_pin.is_some_and(|node| build.design.nodes[node].pins <= 1);
        self.reset_pin = build
            .try_pin("RESET|NRESET")
            .filter(|&node| build.design.nodes[node].pins > 1);
        self.alert = build
            .try_pin("ALERT")
            .filter(|&node| build.design.nodes[node].pins > 1)
            .map(|node| PushPull::new(build, node, self.body.supply));
        self.hold = Some(OpenDrain::new(build, self.body.scl));
        self.wire = Some(I2cWire::new(build, self.body.scl, self.body.sda));
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            FIRST_LOOK => {
                if self.address_open {
                    let message = format!(
                        "ADDR of {} is not connected: the I2C address is then undefined; data sheet, table 6",
                        self.name
                    );
                    context.note(Severity::Warning, "addr-open", message);
                }
                self.check_power(context);
            }
            STRETCH_ENDS => {
                if let Some(hold) = self.hold {
                    hold.low(context, false);
                }
                self.draw(context);
            }
            _ => self.draw(context),
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        self.air.set(name, value)
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x44,
            scl: self.body.scl,
            sda: self.body.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    /// The range the sensor measures (data sheet, section 1).
    fn controls(&self) -> Vec<Control> {
        self.air.controls((-40.0, 125.0))
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state = self.air.state();
        state["heater"] = json!(self.status & HEATER != 0);
        state
    }
}

/// Times of the AHT20: it answers 20 ms after power-on and after a soft reset, a calibration
/// takes 10 ms and a measurement 80 ms (data sheet, sections 5.3 and 5.4).
const AHT_START: Ps = 20 * MS;
const AHT_CALIBRATE: Ps = 10 * MS;
const AHT_MEASURE: Ps = 80 * MS;
const BUSY: u8 = 0x80;
/// The status of a calibrated sensor.
const IDLE: u8 = 0x18;

struct Aht20 {
    spec: Spec,
    wire: Option<I2cWire>,
    body: Body,
    air: Air,
    powered: bool,
    ready: Ps,
    /// Busy until then, and whether a measurement ends there.
    busy: Ps,
    measuring: bool,
    /// The five bytes of the last measurement.
    result: [u8; 5],
    command: Vec<u8>,
    out: [u8; 7],
    at: usize,
}

impl Aht20 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            wire: None,
            body: Body::default(),
            air: Air::new(spec),
            powered: false,
            ready: 0,
            busy: 0,
            measuring: false,
            result: [0; 5],
            command: Vec::new(),
            out: [0; 7],
            at: 0,
        }
    }

    /// Takes over a measurement that is done.
    fn finish(&mut self, t: Ps) {
        if self.measuring && t >= self.busy {
            self.measuring = false;
            let raw = |value: f64| (value * f64::from(1 << 20)).round().clamp(0.0, 1_048_575.0) as u32;
            // Section 6: RH = S / 2^20 x 100 %, T = S / 2^20 x 200 - 50.
            let humidity = raw(self.air.percent / 100.0);
            let temperature = raw((self.air.celsius + 50.0) / 200.0);
            let bytes = ((humidity as u64) << 20 | temperature as u64).to_be_bytes();
            self.result.copy_from_slice(&bytes[3..]);
        }
    }

    fn draw(&self, context: &mut Context) {
        // Table 2: 980 uA while measuring, 250 nA asleep.
        let amps = match () {
            _ if !self.powered => 0.0,
            _ if context.t < self.busy => 980e-6,
            _ => 0.25e-6,
        };
        self.body.draw(context, amps);
    }

    fn work(&mut self, context: &mut Context, time: Ps) {
        self.busy = context.t + time;
        context.timer(0, time);
        self.draw(context);
    }

    fn check_power(&mut self, context: &mut Context) {
        let powered = self.body.volts(context) >= 2.0;
        if powered != self.powered {
            self.powered = powered;
            self.ready = context.t + AHT_START;
            (self.busy, self.measuring) = (0, false);
            self.result = [0; 5];
            self.command.clear();
            self.draw(context);
        }
    }
}

impl I2cModel for Aht20 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        self.command.clear();
        if !self.powered || context.t < self.ready || address != 0x38 {
            return false;
        }
        if read {
            self.finish(context.t);
            self.out[0] = IDLE | if context.t < self.busy { BUSY } else { 0 };
            self.out[1..6].copy_from_slice(&self.result);
            self.out[6] = crc(&self.out[..6]);
            self.at = 0;
        }
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        self.command.push(byte);
        self.finish(context.t);
        match self.command[..] {
            [0xba] => {
                self.ready = context.t + AHT_START;
                (self.busy, self.measuring) = (0, false);
                self.draw(context);
            }
            [0xac, _, _] if context.t >= self.busy => {
                self.measuring = true;
                self.work(context, AHT_MEASURE);
            }
            [0xbe, _, _] if context.t >= self.busy => self.work(context, AHT_CALIBRATE),
            _ => {}
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = self.out.get(self.at).copied().unwrap_or(0xff);
        self.at += 1;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Aht20 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.body = Body::build(build, 2.0, &source);
        self.wire = Some(I2cWire::new(build, self.body.scl, self.body.sda));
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
        self.finish(context.t);
        self.draw(context);
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        self.air.set(name, value)
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x38,
            scl: self.body.scl,
            sda: self.body.sda,
            shared: false,
        })
    }

    fn controls(&self) -> Vec<Control> {
        self.air.controls((-40.0, 85.0))
    }

    fn state(&self, _seen: &Seen) -> Value {
        self.air.state()
    }
}
