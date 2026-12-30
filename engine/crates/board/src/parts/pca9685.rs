//! PCA9685: sixteen PWM outputs of 12 bits on I2C (NXP, data sheet PCA9685 rev. 4).
//!
//! All outputs share one counter, so one timer steps from one edge of any output to the next.
//! Outputs that stay at one level, or have no wire, cost nothing.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "pca9685" => boxed(Pca9685::new(spec)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// The oscillator is up, 500 us after sleep ends (section 7.3.1.1).
const OSCILLATOR: Ps = 500 * US;
/// One clock of the internal 25 MHz oscillator.
const CLOCK: Ps = 40_000;

const MODE1: usize = 0x00;
const MODE2: usize = 0x01;
const LED0: usize = 0x06;
const LED_END: usize = 0x46;
const ALL_LED: usize = 0xfa;
const PRE_SCALE: usize = 0xfe;

// Bits of MODE1 and MODE2.
const RESTART: u8 = 0x80;
const EXTCLK: u8 = 0x40;
const AUTO_INCREMENT: u8 = 0x20;
const SLEEP: u8 = 0x10;
const ALLCALL: u8 = 0x01;
const INVERT: u8 = 0x10;
const CHANGE_ON_ACK: u8 = 0x08;
const TOTEM: u8 = 0x04;

/// One output: the counts where it goes on and off, or a fixed level.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wave {
    Fixed(bool),
    Pulse(u16, u16),
}

impl Wave {
    /// From the four registers of a channel; full off has precedence over full on, and equal
    /// counts, which the data sheet does not allow, are taken as off.
    fn of(registers: &[u8]) -> Wave {
        let on = u16::from_le_bytes([registers[0], registers[1]]);
        let off = u16::from_le_bytes([registers[2], registers[3]]);
        if off & 0x1000 != 0 {
            Wave::Fixed(false)
        } else if on & 0x1000 != 0 {
            Wave::Fixed(true)
        } else if on & 0xfff == off & 0xfff {
            Wave::Fixed(false)
        } else {
            Wave::Pulse(on & 0xfff, off & 0xfff)
        }
    }

    fn level(self, count: u16) -> bool {
        match self {
            Wave::Fixed(level) => level,
            Wave::Pulse(on, off) if on < off => (on..off).contains(&count),
            Wave::Pulse(on, off) => count >= on || count < off,
        }
    }

    fn duty(self) -> f64 {
        match self {
            Wave::Fixed(level) => f64::from(u8::from(level)),
            Wave::Pulse(on, off) => f64::from((off + 4096 - on) % 4096) / 4096.0,
        }
    }
}

#[derive(Clone, Copy)]
struct Output {
    node: NodeId,
    high: ElId,
    low: ElId,
    wired: bool,
    /// The level driven now; `None` is high impedance.
    shown: Option<bool>,
}

struct Pca9685 {
    spec: Spec,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    scl: NodeId,
    sda: NodeId,
    enable: Option<NodeId>,
    enable_open: bool,
    address_pins: [Option<NodeId>; 6],
    outputs: [Output; 16],
    current: ElId,
    name: String,
    registers: [u8; 256],
    waves: [Wave; 16],
    at: u8,
    /// Bytes of this transfer so far.
    count: usize,
    /// A write of an output waits for the stop.
    changed: bool,
    general: bool,
    software_reset: bool,
    /// Outputs that were stopped by sleep wait for RESTART.
    held: bool,
    powered: bool,
    /// The counter is zero at this time and every 4096 counts after it.
    origin: Ps,
    round: u32,
}

impl Pca9685 {
    fn new(spec: &Spec) -> Self {
        let mut chip = Self {
            spec: spec.clone(),
            wire: None,
            supply: 0,
            ground: 0,
            scl: 0,
            sda: 0,
            enable: None,
            enable_open: false,
            address_pins: [None; 6],
            outputs: [Output {
                node: 0,
                high: 0,
                low: 0,
                wired: false,
                shown: None,
            }; 16],
            current: 0,
            name: String::new(),
            registers: [0; 256],
            waves: [Wave::Fixed(false); 16],
            at: 0,
            count: 0,
            changed: false,
            general: false,
            software_reset: false,
            held: false,
            powered: false,
            origin: 0,
            round: 0,
        };
        chip.reset();
        chip
    }

    /// Values after power-on and software reset (table 4).
    fn reset(&mut self) {
        self.registers = [0; 256];
        self.registers[MODE1] = SLEEP | ALLCALL;
        self.registers[MODE2] = TOTEM;
        self.registers[2..6].copy_from_slice(&[0xe2, 0xe4, 0xe8, 0xe0]);
        for channel in 0..16 {
            // Full off.
            self.registers[LED0 + 4 * channel + 3] = 0x10;
        }
        self.registers[PRE_SCALE] = 0x1e;
        self.waves = [Wave::Fixed(false); 16];
        self.held = false;
        self.changed = false;
    }

    /// Time of one of the 4096 counts.
    fn step(&self) -> Ps {
        (Ps::from(self.registers[PRE_SCALE]) + 1) * CLOCK
    }

    fn address(&self, volts: &[f64]) -> u8 {
        let ground = volts[self.ground];
        let half = 0.5 * (volts[self.supply] - ground);
        self.address_pins.iter().enumerate().fold(0x40, |address, (bit, node)| {
            let high = half > 0.0 && node.is_some_and(|node| volts[node] - ground >= half);
            address | u8::from(high) << bit
        })
    }

    /// Own address, all call and sub addresses (section 7.1).
    fn answers(&self, context: &Context, address: u8) -> bool {
        let mode = self.registers[MODE1];
        address == self.address(context.volts)
            || mode & ALLCALL != 0 && address == self.registers[5] >> 1
            || (0..3).any(|sub| mode & (8 >> sub) != 0 && address == self.registers[2 + sub] >> 1)
    }

    fn oscillating(&self) -> bool {
        self.powered && self.registers[MODE1] & (SLEEP | EXTCLK) == 0
    }

    fn disabled(&self, context: &Context) -> bool {
        self.enable
            .is_some_and(|node| context.volts(node) - context.volts(self.ground) >= 0.5 * self.vdd(context))
    }

    fn vdd(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    /// Whether the edges of the outputs have to be followed.
    fn running(&self, context: &Context) -> bool {
        self.oscillating() && !self.held && !self.disabled(context) && context.t >= self.origin
    }

    /// Puts the level of each output on its pin.
    fn show(&mut self, context: &mut Context) {
        let mode = self.registers[MODE2];
        let disabled = self.disabled(context);
        let running = self.running(context);
        let count = if running {
            ((context.t - self.origin) / self.step() % 4096) as u16
        } else {
            0
        };
        let totem = mode & TOTEM != 0;
        for (output, wave) in self.outputs.iter_mut().zip(self.waves) {
            if !output.wired {
                continue;
            }
            let level = if !self.powered {
                None
            } else if disabled {
                // OUTNE, table 6: low, high (totem pole only), or high impedance.
                match mode & 3 {
                    0 => Some(false),
                    1 if totem => Some(true),
                    _ => None,
                }
            } else {
                let high = (running && wave.level(count)) != (mode & INVERT != 0);
                (totem || !high).then_some(high)
            };
            if level != output.shown {
                output.shown = level;
                // 25 mA sink and 10 mA source; about 16 and 50 ohm (own reading of figures).
                context.resistance(output.high, if level == Some(true) { 50.0 } else { f64::INFINITY });
                context.resistance(output.low, if level == Some(false) { 16.0 } else { f64::INFINITY });
            }
        }
    }

    /// The timer for the next edge of any output.
    fn schedule(&mut self, context: &mut Context) {
        self.round += 1;
        if !self.powered || context.t < self.origin {
            if self.oscillating() {
                context.timer(self.round, self.origin - context.t);
            }
            return;
        }
        if !self.running(context) {
            return;
        }
        let step = self.step();
        let passed = context.t - self.origin;
        let count = (passed / step % 4096) as u16;
        let mut next: Option<u16> = None;
        for (output, wave) in self.outputs.iter().zip(self.waves) {
            if let (true, Wave::Pulse(on, off)) = (output.wired, wave) {
                for edge in [on, off] {
                    // Counts from now until the edge, 1 to 4096.
                    let ahead = (edge + 4095 - count) % 4096 + 1;
                    next = Some(next.map_or(ahead, |next| next.min(ahead)));
                }
            }
        }
        if let Some(ahead) = next {
            let at = (passed / step + Ps::from(ahead)) * step;
            context.timer(self.round, at - passed);
        }
    }

    fn draw(&self, context: &mut Context) {
        // Electrical characteristics: 6 mA typical while it runs, 2.2 uA asleep.
        let amps = match (self.powered, self.oscillating()) {
            (false, _) => 0.0,
            (true, true) => 6e-3,
            (true, false) => 2.2e-6,
        };
        let volts = self.vdd(context);
        context.load(self.current, amps, volts);
    }

    fn update(&mut self, context: &mut Context) {
        self.draw(context);
        self.show(context);
        self.schedule(context);
    }

    fn check_power(&mut self, context: &mut Context) {
        let powered = self.vdd(context) >= 2.3;
        if powered != self.powered {
            self.powered = powered;
            self.reset();
            self.update(context);
        }
    }

    /// Takes the registers of the outputs into use.
    fn latch(&mut self, context: &mut Context) {
        self.changed = false;
        for (channel, wave) in self.waves.iter_mut().enumerate() {
            *wave = Wave::of(&self.registers[LED0 + 4 * channel..][..4]);
        }
        self.show(context);
        self.schedule(context);
    }

    /// The outputs have something to do that sleep would break off.
    fn busy(&self) -> bool {
        self.waves.iter().any(|wave| *wave != Wave::Fixed(false))
    }

    fn write_register(&mut self, context: &mut Context, register: usize, byte: u8) {
        match register {
            MODE1 => {
                let old = self.registers[MODE1];
                // EXTCLK stays until power-off or reset and is set only asleep.
                let external = old & EXTCLK | if old & byte & SLEEP != 0 { byte & EXTCLK } else { 0 };
                self.registers[MODE1] = byte & !(RESTART | EXTCLK) | external;
                if external != 0 && old & EXTCLK == 0 {
                    let message = format!("{} waits for a clock on EXTCLK, which is not modelled", self.name);
                    context.note(Severity::Warning, "extclk-not-modelled", message);
                }
                let asleep = byte & SLEEP != 0;
                if asleep && old & SLEEP == 0 {
                    self.held = self.busy();
                } else if !asleep && old & SLEEP != 0 {
                    self.origin = context.t + OSCILLATOR;
                } else if byte & RESTART != 0 && !asleep {
                    self.held = false;
                }
                self.update(context);
            }
            MODE2 => {
                self.registers[MODE2] = byte & 0x1f;
                self.show(context);
                self.schedule(context);
            }
            2..LED0 => self.registers[register] = byte & 0xfe,
            LED0..LED_END => {
                let mask = if register % 2 == 1 { 0x1f } else { 0xff };
                self.registers[register] = byte & mask;
                (self.changed, self.held) = (true, false);
            }
            ALL_LED..PRE_SCALE => {
                let part = register - ALL_LED;
                let mask = if part % 2 == 1 { 0x1f } else { 0xff };
                for channel in 0..16 {
                    self.registers[LED0 + 4 * channel + part] = byte & mask;
                }
                (self.changed, self.held) = (true, false);
            }
            // Only while asleep; 3 is the least the chip takes.
            PRE_SCALE if self.registers[MODE1] & SLEEP != 0 => self.registers[PRE_SCALE] = byte.max(3),
            _ => {}
        }
    }

    fn advance(&mut self) {
        if self.registers[MODE1] & AUTO_INCREMENT != 0 {
            self.at = if usize::from(self.at) == LED_END - 1 {
                0
            } else {
                self.at.wrapping_add(1)
            };
        }
    }
}

impl I2cModel for Pca9685 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        self.count = 0;
        self.general = address == 0 && !read;
        self.software_reset = false;
        self.powered && (self.general || self.answers(context, address))
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        self.count += 1;
        if self.general {
            // SWRST (section 7.6) is this one byte and then a stop.
            self.software_reset = self.count == 1 && byte == 0x06;
            return self.software_reset;
        }
        if self.count == 1 {
            self.at = byte;
            return true;
        }
        self.write_register(context, self.at.into(), byte);
        if self.changed && self.registers[MODE2] & CHANGE_ON_ACK != 0 {
            self.latch(context);
        }
        self.advance();
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let register = usize::from(self.at);
        let byte = match register {
            MODE1 => self.registers[MODE1] | if self.held { RESTART } else { 0 },
            // ALL_LED is write only.
            ALL_LED..PRE_SCALE => 0,
            _ => self.registers[register],
        };
        self.advance();
        byte
    }

    fn stop(&mut self, context: &mut Context) {
        if self.software_reset {
            self.software_reset = false;
            self.reset();
            self.update(context);
        } else if self.changed {
            self.latch(context);
        }
    }
}

impl Device for Pca9685 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VDD|VCC");
        self.ground = build.pin("VSS|GND");
        self.scl = build.pin("SCL");
        self.sda = build.pin("SDA");
        self.enable = build.try_pin("OE");
        self.enable_open = self.enable.is_some_and(|node| build.design.nodes[node].pins <= 1);
        self.enable = self.enable.filter(|_| !self.enable_open);
        for (bit, pin) in self.address_pins.iter_mut().enumerate() {
            *pin = build.try_pin(&format!("A{bit}"));
        }
        build.power(self.supply, self.ground, 2.3, 5.5, source.clone());
        for (name, node) in [("SCL", Some(self.scl)), ("SDA", Some(self.sda)), ("OE", self.enable)] {
            if let Some(node) = node {
                build.logic(
                    name,
                    node,
                    self.supply,
                    self.ground,
                    Levels::Supply(0.3, 0.7),
                    source.clone(),
                );
            }
        }
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        self.wire = Some(I2cWire::new(build, self.scl, self.sda));
        for (channel, output) in self.outputs.iter_mut().enumerate() {
            // The edges of the own outputs are no news to the chip.
            let listening = build.inputs.len();
            let Some(node) = build.try_pin(&format!("LED{channel}|PWM{channel}")) else {
                continue;
            };
            build.inputs.truncate(listening);
            if build.design.nodes[node].pins <= 1 {
                continue;
            }
            output.node = node;
            output.wired = true;
            output.high = build.add(ElementDef::Resistor {
                a: node,
                b: self.supply,
                ohms: f64::INFINITY,
            });
            output.low = build.add(ElementDef::Resistor {
                a: node,
                b: self.ground,
                ohms: f64::INFINITY,
            });
            for (element, amps) in [(output.high, 0.010), (output.low, 0.025)] {
                build.limit(
                    element,
                    &format!("LED{channel} output"),
                    Limit {
                        amps,
                        source: source.clone(),
                        ..Limit::default()
                    },
                );
            }
        }
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        if Some(node) == self.enable {
            self.show(context);
            self.schedule(context);
        }
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            if self.enable_open {
                let message = format!(
                    "OE of {} is not connected: tie it to ground; data sheet, section 7.4",
                    self.name
                );
                context.note(Severity::Warning, "oe-open", message);
            }
            return self.check_power(context);
        }
        if id == self.round {
            self.show(context);
            self.schedule(context);
        }
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: 0x40,
            scl: self.scl,
            sda: self.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        let stopped = !self.oscillating() || self.held;
        let duty: Vec<f64> = self
            .waves
            .iter()
            .map(|wave| if stopped { 0.0 } else { wave.duty() })
            .collect();
        json!({
            "kind": "pwm",
            "frequency": 1e12 / (self.step() as f64 * 4096.0),
            "asleep": self.registers[MODE1] & SLEEP != 0,
            "duty": duty,
        })
    }
}
