//! Real time clocks with alarms: DS3231, with its temperature sensor and its supply from a
//! battery (data sheet 19-5170), and PCF8563, with its countdown timer (NXP data sheet).
//! Both count the time of the simulation only.

use super::ds1307::{advance, clock_of, parse, written};
use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, SEC, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ds3231" => boxed(Ds3231::new(spec)),
        "pcf8563" => boxed(Pcf8563::new(spec)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

// A timer number is a round times eight and what it is for; only the running round counts.
const HALF: u32 = 0;
const SQUARE: u32 = 1;
const CLOCK_OUT: u32 = 2;
const CONVERSION: u32 = 3;
const COUNTDOWN: u32 = 4;
const PULSE: u32 = 5;

/// A pin whose open drain toggles at a fixed rate.
#[derive(Clone, Copy, Default)]
struct Wave {
    output: Option<OpenDrain>,
    /// Nothing else on its net: no edges are worked out for nobody.
    wired: bool,
    rate: u64,
    high: bool,
    round: u32,
    from: Ps,
    edges: u64,
}

impl Wave {
    fn new(build: &mut Build, names: &str) -> Self {
        let node = build.try_pin(names);
        Self {
            wired: node.is_some_and(|node| build.design.nodes[node].pins > 1),
            output: node.map(|node| OpenDrain::new(build, node)),
            ..Self::default()
        }
    }

    /// Runs at `rate` hertz, or stands at 0. The same rate again keeps its phase.
    fn set(&mut self, context: &mut Context, kind: u32, rate: u64) {
        let rate = if self.wired { rate } else { 0 };
        if rate == self.rate {
            return;
        }
        (self.rate, self.high, self.from, self.edges) = (rate, false, context.t, 0);
        self.round += 1;
        if rate > 0 {
            self.next(context, kind);
        }
    }

    /// Edge times come from the start, so that rounding does not add up.
    fn next(&mut self, context: &mut Context, kind: u32) {
        self.edges += 1;
        let at = self.from + (self.edges as u128 * SEC as u128 / (2 * self.rate as u128)) as Ps;
        context.timer(self.round * 8 + kind, at.saturating_sub(context.t));
    }

    /// True if the edge is one of this wave as it runs now.
    fn edge(&mut self, context: &mut Context, kind: u32, round: u32) -> bool {
        if round != self.round || self.rate == 0 {
            return false;
        }
        self.high = !self.high;
        self.next(context, kind);
        true
    }

    fn low(&self, context: &mut Context, low: bool) {
        if let Some(output) = self.output {
            output.low(context, low);
        }
    }
}

/// Supply and ground with the lines of the bus, which work at 30 and 70 percent of the supply.
fn bus(build: &mut Build, min: f64, source: &str) -> (NodeId, NodeId, NodeId, NodeId) {
    let supply = build.pin("VCC|VDD");
    let ground = build.pin("GND|VSS");
    let scl = build.pin("SCL");
    let sda = build.pin("SDA");
    build.power(supply, ground, min, 5.5, source.into());
    for (name, node) in [("SCL", scl), ("SDA", sda)] {
        build.logic(name, node, supply, ground, Levels::Supply(0.3, 0.7), source.into());
    }
    (supply, ground, scl, sda)
}

fn time_command(name: &str, value: &Value) -> Result<[u32; 6], String> {
    value
        .as_str()
        .filter(|_| name == "time")
        .and_then(parse)
        .ok_or_else(|| {
            format!("understands time with a value like 2024-05-01T12:30:00 (2000 to 2099), not {name:?} {value}")
        })
}

// Registers of the DS3231.
const SECONDS: usize = 0x00;
const HOURS: usize = 0x02;
const DAY: usize = 0x03;
const DATE: usize = 0x04;
const MONTH: usize = 0x05;
const ALARM1: usize = 0x07;
const ALARM2: usize = 0x0b;
const CONTROL: usize = 0x0e;
const STATUS: usize = 0x0f;
const TEMPERATURE: usize = 0x11;
const LAST: usize = 0x12;
// Control bits.
const EOSC: u8 = 0x80;
const BBSQW: u8 = 0x40;
const CONV: u8 = 0x20;
const INTCN: u8 = 0x04;
// Status bits.
const OSF: u8 = 0x80;
const EN32K: u8 = 0x08;
const BSY: u8 = 0x04;
/// The power-fail voltage, typical.
const POWER_FAIL: f64 = 2.575;
/// Longest time of a temperature conversion.
const CONVERSION_TIME: Ps = 200 * MS;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Feed {
    Nothing,
    Supply,
    Battery,
}

struct Ds3231 {
    spec: Spec,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    battery: Option<NodeId>,
    battery_open: bool,
    name: String,
    current: ElId,
    drain: Option<ElId>,
    interrupt: Wave,
    clock_out: Wave,
    registers: [u8; LAST + 1],
    /// The time as it was at the start of a transfer.
    buffer: [u8; 7],
    at: usize,
    first: bool,
    feed: Feed,
    /// On a battery alone the oscillator waits until VCC has been there once.
    started: bool,
    running: bool,
    late: bool,
    /// Only the second halves and conversions of these rounds count.
    round: u32,
    conversion_round: u32,
    /// Seconds since the last conversion; one is due every 64.
    since: u32,
    celsius: f64,
}

impl Ds3231 {
    fn new(spec: &Spec) -> Self {
        let mut clock = Self {
            spec: spec.clone(),
            wire: None,
            supply: 0,
            ground: 0,
            battery: None,
            battery_open: false,
            name: String::new(),
            current: 0,
            drain: None,
            interrupt: Wave::default(),
            clock_out: Wave::default(),
            registers: [0; LAST + 1],
            buffer: [0; 7],
            at: 0,
            first: false,
            feed: Feed::Nothing,
            started: false,
            running: false,
            late: false,
            round: 0,
            conversion_round: 0,
            since: 0,
            celsius: 25.0,
        };
        clock.reset();
        clock
    }

    /// The registers as at power-on: interrupt mode, 32 kHz on, stop flag set.
    fn reset(&mut self) {
        self.registers = [0; LAST + 1];
        self.registers[..7].copy_from_slice(&clock_of([2000, 1, 1, 0, 0, 0]));
        self.registers[CONTROL] = 0x1c;
        self.registers[STATUS] = OSF | EN32K;
        self.since = 0;
        self.conversion_round += 1;
        self.measure();
    }

    /// Quarter degrees, two's complement, the fraction in the top of the second byte.
    fn measure(&mut self) {
        let quarters = ((self.celsius * 4.0).round() as i16) << 6;
        self.registers[TEMPERATURE..=LAST].copy_from_slice(&quarters.to_be_bytes());
    }

    fn convert(&mut self, context: &mut Context) {
        if self.registers[STATUS] & BSY == 0 {
            self.registers[STATUS] |= BSY;
            self.since = 0;
            self.conversion_round += 1;
            context.timer(self.conversion_round * 8 + CONVERSION, CONVERSION_TIME);
        }
    }

    /// Which supply the chip runs on (data sheet, table 1).
    fn feed_now(&self, context: &Context) -> Feed {
        let ground = context.volts(self.ground);
        let supply = context.volts(self.supply) - ground;
        let battery = self.battery.map_or(0.0, |node| context.volts(node) - ground);
        if supply >= POWER_FAIL || supply >= 2.3 && supply > battery {
            Feed::Supply
        } else if battery >= 2.3 {
            Feed::Battery
        } else {
            Feed::Nothing
        }
    }

    fn check_power(&mut self, context: &mut Context) {
        let feed = self.feed_now(context);
        if feed != self.feed {
            if feed == Feed::Nothing {
                self.reset();
                self.started = false;
            }
            self.started |= feed == Feed::Supply;
            self.feed = feed;
            self.oscillate(context);
            self.show(context);
        }
        let volts = context.volts(self.supply) - context.volts(self.ground);
        // Standby current: 170 uA at most at 5.5 V.
        let amps = if feed == Feed::Supply { 170e-6 } else { 0.0 };
        context.load(self.current, amps, volts);
        if let (Some(drain), Some(battery)) = (self.drain, self.battery) {
            let volts = context.volts(battery) - context.volts(self.ground);
            // 3 uA from the battery while the oscillator runs on it.
            let amps = if feed == Feed::Battery && self.running {
                3e-6
            } else {
                0.0
            };
            context.load(drain, amps, volts);
        }
    }

    /// Starts or stops the oscillator as the supply and EOSC have it.
    fn oscillate(&mut self, context: &mut Context) {
        let stopped = self.feed == Feed::Battery && self.registers[CONTROL] & EOSC != 0;
        let running = self.feed != Feed::Nothing && self.started && !stopped;
        if running == self.running {
            return;
        }
        self.running = running;
        if running {
            self.restart(context);
        } else {
            self.round += 1;
            self.registers[STATUS] |= OSF;
        }
    }

    /// The countdown of the second starts again.
    fn restart(&mut self, context: &mut Context) {
        self.round += 1;
        self.late = false;
        if self.running {
            context.timer(self.round * 8 + HALF, SEC / 2);
        }
    }

    /// Both outputs are open drain: low, or released.
    fn show(&mut self, context: &mut Context) {
        let control = self.registers[CONTROL];
        let status = self.registers[STATUS];
        let out = self.running && status & EN32K != 0;
        self.clock_out.set(context, CLOCK_OUT, if out { 32_768 } else { 0 });
        self.clock_out.low(context, out && !self.clock_out.high);
        // On the battery the pin is released unless BBSQW says otherwise.
        let allowed = self.feed == Feed::Supply || self.feed == Feed::Battery && control & BBSQW != 0;
        let rate = [1, 1024, 4096, 8192][(control >> 3 & 3) as usize];
        let square = allowed && self.running && control & INTCN == 0;
        self.interrupt
            .set(context, SQUARE, if square && rate > 1 { rate } else { 0 });
        let low = if control & INTCN != 0 {
            // The flags A1F and A2F with their enables A1IE and A2IE.
            allowed && control & status & 3 != 0
        } else if rate == 1 {
            square && !self.late
        } else {
            square && !self.interrupt.high
        };
        self.interrupt.low(context, low);
    }

    /// An alarm register matches if its mask bit is set or its value is the time's.
    fn matches(&self, register: usize, time: usize) -> bool {
        let alarm = self.registers[register];
        if alarm & 0x80 != 0 {
            return true;
        }
        if time != DATE {
            alarm & 0x7f == self.registers[time]
        } else if alarm & 0x40 != 0 {
            alarm & 0x0f == self.registers[DAY]
        } else {
            alarm & 0x3f == self.registers[DATE]
        }
    }

    fn second(&mut self, context: &mut Context) {
        let century = self.registers[MONTH] & 0x80;
        self.registers[MONTH] &= 0x1f;
        let over = advance(&mut self.registers[..7]);
        self.registers[MONTH] |= century ^ if over { 0x80 } else { 0 };
        if [SECONDS, 1, HOURS, DATE]
            .iter()
            .enumerate()
            .all(|(index, &time)| self.matches(ALARM1 + index, time))
        {
            self.registers[STATUS] |= 1;
        }
        // The second alarm has no seconds: it is compared when they are 00.
        if self.registers[SECONDS] == 0
            && [1, HOURS, DATE]
                .iter()
                .enumerate()
                .all(|(index, &time)| self.matches(ALARM2 + index, time))
        {
            self.registers[STATUS] |= 2;
        }
        self.since += 1;
        if self.since >= 64 {
            self.convert(context);
        }
    }

    fn write_register(&mut self, context: &mut Context, byte: u8) {
        let register = self.at;
        match register {
            0..=6 => self.registers[register] = byte & [0x7f, 0x7f, 0x7f, 0x07, 0x3f, 0x9f, 0xff][register],
            CONTROL => {
                let busy = self.registers[CONTROL] & CONV;
                self.registers[CONTROL] = byte & !CONV | busy;
                if byte & CONV != 0 {
                    self.registers[CONTROL] |= CONV;
                    self.convert(context);
                }
            }
            STATUS => {
                // The flags can only be cleared, BSY not at all.
                let old = self.registers[STATUS];
                self.registers[STATUS] = old & byte & (OSF | 3) | byte & EN32K | old & BSY;
            }
            TEMPERATURE..=LAST => {}
            _ => self.registers[register] = byte,
        }
        if register == SECONDS {
            self.restart(context);
        }
        self.show(context);
    }

    fn latch(&mut self) {
        self.buffer.copy_from_slice(&self.registers[..7]);
    }
}

impl I2cModel for Ds3231 {
    fn start(&mut self, _context: &mut Context, address: u8, read: bool) -> bool {
        // The bus is dead while the chip runs on its battery.
        if address != 0x68 || self.feed != Feed::Supply {
            return false;
        }
        self.first = !read;
        self.latch();
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte as usize % (LAST + 1);
        } else {
            self.write_register(context, byte);
            self.at = (self.at + 1) % (LAST + 1);
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = *self.buffer.get(self.at).unwrap_or(&self.registers[self.at]);
        self.at = (self.at + 1) % (LAST + 1);
        if self.at == 0 {
            self.latch();
        }
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Ds3231 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        let (supply, ground, scl, sda) = bus(build, 2.3, &source);
        (self.supply, self.ground) = (supply, ground);
        self.name = build.part().id.clone();
        self.current = build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: f64::INFINITY,
        });
        self.battery = build.try_pin("VBAT");
        if let Some(battery) = self.battery {
            let pins = build.design.parts.iter().flat_map(|part| &part.pins);
            self.battery_open = pins.filter(|pin| pin.node == battery).count() < 2;
            build.power(battery, ground, 2.3, 5.5, source.clone());
            self.drain = Some(build.add(ElementDef::Resistor {
                a: battery,
                b: ground,
                ohms: f64::INFINITY,
            }));
        }
        self.interrupt = Wave::new(build, "INT/SQW|INT|SQW");
        self.clock_out = Wave::new(build, "32KHZ|32K");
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
            if self.battery_open {
                let message = format!(
                    "VBAT of {} is not connected: without a battery it has to be tied to ground; DS3231 data sheet, pin description",
                    self.name
                );
                context.note(Severity::Warning, "vbat-open", message);
            }
            return self.check_power(context);
        }
        let (round, kind) = (id / 8, id % 8);
        match kind {
            HALF if round == self.round => {
                self.late = !self.late;
                if !self.late {
                    self.second(context);
                }
                context.timer(id, SEC / 2);
                self.show(context);
            }
            SQUARE => {
                if self.interrupt.edge(context, kind, round) {
                    self.show(context);
                }
            }
            CLOCK_OUT => {
                if self.clock_out.edge(context, kind, round) {
                    self.clock_out.low(context, !self.clock_out.high);
                }
            }
            CONVERSION if round == self.conversion_round => {
                self.measure();
                self.registers[STATUS] &= !BSY;
                self.registers[CONTROL] &= !CONV;
            }
            _ => {}
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        if name == "temperature" {
            let celsius = value.as_f64().filter(|value| (-40.0..=85.0).contains(value));
            self.celsius = celsius.ok_or("temperature needs a number from -40 to 85")?;
            // The registers follow with the next conversion.
            return Ok(());
        }
        let time = time_command(name, value)?;
        self.registers[..7].copy_from_slice(&clock_of(time));
        self.registers[STATUS] &= !OSF;
        self.restart(context);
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

    fn controls(&self) -> Vec<Control> {
        vec![Control::new(
            "temperature",
            "temperature",
            (-40.0, 85.0),
            0.25,
            "°C",
            self.celsius,
        )]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "rtc",
            "time": written(&self.registers[..7]),
            "running": self.running,
            "temperature": self.celsius,
        })
    }
}

// Registers of the PCF8563.
const CONTROL1: usize = 0x00;
const CONTROL2: usize = 0x01;
const TIME: usize = 0x02;
const ALARMS: usize = 0x09;
const CLKOUT: usize = 0x0d;
const TIMER: usize = 0x0e;
const COUNT: usize = 0x0f;
// Bits.
const STOP: u8 = 0x20;
const TI_TP: u8 = 0x10;
const AF: u8 = 0x08;
const TF: u8 = 0x04;
const VL: u8 = 0x80;
/// Below this the clock is not to be trusted (V_low, at most 1.0 V).
const LOW_VOLTAGE: f64 = 1.0;
/// From the end of STOP to the first second: the divider behind it starts half full (data sheet,
/// STOP bit function: 0.507813 s to 0.507935 s).
const AFTER_STOP: Ps = 507_813 * US;

struct Pcf8563 {
    spec: Spec,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    interrupt: Option<OpenDrain>,
    clock_out: Wave,
    registers: [u8; 16],
    buffer: [u8; 16],
    at: usize,
    first: bool,
    powered: bool,
    round: u32,
    /// The countdown: its round, when it reaches zero, and the value it was loaded with.
    timer_round: u32,
    zero_at: Option<Ps>,
    loaded: u8,
    pulsing: bool,
    pulse_round: u32,
}

impl Pcf8563 {
    fn new(spec: &Spec) -> Self {
        let mut clock = Self {
            spec: spec.clone(),
            wire: None,
            supply: 0,
            ground: 0,
            interrupt: None,
            clock_out: Wave::default(),
            registers: [0; 16],
            buffer: [0; 16],
            at: 0,
            first: false,
            powered: false,
            round: 0,
            timer_round: 0,
            zero_at: None,
            loaded: 0,
            pulsing: false,
            pulse_round: 0,
        };
        clock.reset();
        clock
    }

    /// The registers as at power-on. The time itself is undefined there; here it is the first
    /// second of 2000, a Saturday, with the voltage-low flag over it.
    fn reset(&mut self) {
        self.registers = [0; 16];
        self.registers[CONTROL1] = 0x08;
        self.set([2000, 1, 1, 0, 0, 0]);
        self.registers[TIME] |= VL;
        for alarm in &mut self.registers[ALARMS..CLKOUT] {
            *alarm = 0x80;
        }
        self.registers[CLKOUT] = 0x80;
        self.registers[TIMER] = 0x03;
        (self.zero_at, self.pulsing) = (None, false);
        self.timer_round += 1;
        self.pulse_round += 1;
    }

    /// Weekday 0 is Sunday here, and stands after the date.
    fn set(&mut self, time: [u32; 6]) {
        let [second, minute, hour, day, date, month, year] = clock_of(time);
        self.registers[TIME..ALARMS].copy_from_slice(&[second, minute, hour, date, day - 1, month, year]);
    }

    /// The time in the order that the shared counting knows.
    fn clock(&self) -> [u8; 7] {
        let [second, minute, hour, date, day, month, year] = self.registers[TIME..ALARMS].try_into().unwrap();
        [second & 0x7f, minute, hour, day + 1, date, month & 0x1f, year]
    }

    fn second(&mut self) {
        let mut clock = self.clock();
        let over = advance(&mut clock);
        let [second, minute, hour, day, date, month, year] = clock;
        let low = self.registers[TIME] & VL;
        let century = self.registers[TIME + 5] & 0x80 ^ if over { 0x80 } else { 0 };
        self.registers[TIME..ALARMS].copy_from_slice(&[
            second | low,
            minute,
            hour,
            date,
            day - 1,
            month | century,
            year,
        ]);
        if second == 0 {
            // Every alarm that is switched on has to match, and one has to be.
            let pairs = self.registers[ALARMS..CLKOUT].iter().zip([minute, hour, date, day - 1]);
            let mut used = pairs.filter(|(alarm, _)| *alarm & 0x80 == 0).peekable();
            if used.peek().is_some() && used.all(|(alarm, now)| *alarm == now) {
                self.registers[CONTROL2] |= AF;
            }
        }
    }

    fn stopped(&self) -> bool {
        self.registers[CONTROL1] & STOP != 0
    }

    /// Ticks of the countdown in a second, as a fraction.
    fn source(&self) -> (u64, u64) {
        [(4096, 1), (64, 1), (1, 1), (1, 60)][(self.registers[TIMER] & 3) as usize]
    }

    fn ticks(&self, count: u64) -> Ps {
        let (ticks, seconds) = self.source();
        (count as u128 * seconds as u128 * SEC as u128 / ticks as u128) as Ps
    }

    /// Loads the countdown and lets it run, if it is on and has something to count.
    fn count_down(&mut self, context: &mut Context) {
        self.timer_round += 1;
        let on = self.registers[TIMER] & 0x80 != 0 && self.loaded > 0 && !self.stopped() && self.powered;
        self.zero_at = on.then(|| context.t + self.ticks(self.loaded.into()));
        if on {
            context.timer(self.timer_round * 8 + COUNTDOWN, self.ticks(self.loaded.into()));
        }
    }

    /// What the timer register reads: the ticks still to go while it runs.
    fn remaining(&self, t: Ps) -> u8 {
        match self.zero_at {
            Some(zero) => zero.saturating_sub(t).div_ceil(self.ticks(1)).min(255) as u8,
            None => self.loaded,
        }
    }

    fn show(&mut self, context: &mut Context) {
        let control = self.registers[CONTROL2];
        let timer = if control & TI_TP != 0 {
            self.pulsing
        } else {
            control & TF != 0
        };
        let low = self.powered && (control & AF != 0 && control & 2 != 0 || control & 1 != 0 && timer);
        if let Some(interrupt) = self.interrupt {
            interrupt.low(context, low);
        }
        let out = self.registers[CLKOUT];
        let rate = [32_768, 1024, 32, 1][(out & 3) as usize];
        // STOP holds all of them but the 32 kHz of the quartz itself.
        let on = self.powered && out & 0x80 != 0 && (rate == 32_768 || !self.stopped());
        self.clock_out.set(context, CLOCK_OUT, if on { rate } else { 0 });
        self.clock_out.low(context, on && !self.clock_out.high);
    }

    fn tick(&mut self, context: &mut Context, first: Ps) {
        self.round += 1;
        if self.powered && !self.stopped() {
            context.timer(self.round * 8 + HALF, first);
        }
    }

    fn check_power(&mut self, context: &mut Context) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= LOW_VOLTAGE;
        if powered != self.powered {
            self.powered = powered;
            if !powered {
                self.reset();
            }
            self.tick(context, SEC);
            self.show(context);
        }
    }

    fn write_register(&mut self, context: &mut Context, byte: u8) {
        const BITS: [u8; 16] = [
            0xa8, 0x1f, 0xff, 0x7f, 0x3f, 0x3f, 0x07, 0x9f, 0xff, 0xff, 0xbf, 0xbf, 0x87, 0x83, 0x83, 0xff,
        ];
        let register = self.at;
        let byte = byte & BITS[register];
        let stopped = self.stopped();
        match register {
            // The flags can only be cleared.
            CONTROL2 => {
                let old = self.registers[CONTROL2];
                self.registers[CONTROL2] = byte & !(AF | TF) | old & byte & (AF | TF);
            }
            COUNT => {
                self.loaded = byte;
                self.count_down(context);
            }
            _ => self.registers[register] = byte,
        }
        if self.stopped() != stopped {
            self.tick(context, AFTER_STOP);
            self.count_down(context);
        }
        if register == TIMER {
            self.count_down(context);
        }
        self.show(context);
    }

    fn latch(&mut self, t: Ps) {
        self.buffer = self.registers;
        self.buffer[COUNT] = self.remaining(t);
    }
}

impl I2cModel for Pcf8563 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        // The bus works from 1.8 V; the clock goes on below that.
        if address != 0x51 || context.volts(self.supply) - context.volts(self.ground) < 1.8 {
            return false;
        }
        self.first = !read;
        self.latch(context.t);
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte as usize & 15;
        } else {
            self.write_register(context, byte);
            self.at = (self.at + 1) & 15;
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let byte = self.buffer[self.at];
        self.at = (self.at + 1) & 15;
        if self.at == 0 {
            self.latch(context.t);
        }
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Pcf8563 {
    fn build(&mut self, build: &mut Build) {
        let (supply, ground, scl, sda) = bus(build, LOW_VOLTAGE, &self.spec.source);
        (self.supply, self.ground) = (supply, ground);
        // About 0.5 uA while nothing talks to it.
        build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: 6e6,
        });
        self.interrupt = build.try_pin("INT").map(|node| OpenDrain::new(build, node));
        self.clock_out = Wave::new(build, "CLKOUT|CLK");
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
            return self.check_power(context);
        }
        let (round, kind) = (id / 8, id % 8);
        match kind {
            HALF if round == self.round => {
                self.second();
                context.timer(id, SEC);
                self.show(context);
            }
            CLOCK_OUT => {
                if self.clock_out.edge(context, kind, round) {
                    self.clock_out.low(context, !self.clock_out.high);
                }
            }
            COUNTDOWN if round == self.timer_round => {
                self.registers[CONTROL2] |= TF;
                self.count_down(context);
                // The length of the pulse of TI_TP (data sheet, INT operation).
                let fast = [8192, 128, 64, 64][(self.registers[TIMER] & 3) as usize];
                let hertz = match (self.registers[TIMER] & 3, self.loaded) {
                    (0 | 1, 2..) => fast / 2,
                    _ => fast,
                };
                self.pulsing = true;
                self.pulse_round += 1;
                context.timer(self.pulse_round * 8 + PULSE, SEC / hertz);
                self.show(context);
            }
            PULSE if round == self.pulse_round => {
                self.pulsing = false;
                self.show(context);
            }
            _ => {}
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let time = time_command(name, value)?;
        self.set(time);
        self.tick(context, SEC);
        self.show(context);
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: 0x51,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "rtc", "time": written(&self.clock()), "running": self.powered && !self.stopped() })
    }
}
