//! MCP4725, a 12 bit digital to analog converter on I2C with its value in an EEPROM
//! (Microchip DS22039).

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, I2cAddress, Levels, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "mcp4725" => boxed(Mcp4725::new(spec)),
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// DC output impedance, typical.
const OUTPUT: f64 = 1.0;
/// The resistors to ground in the power-down modes 1 to 3.
const PULL_DOWN: [f64; 3] = [1e3, 100e3, 500e3];
/// Longest time of an EEPROM write.
const WRITE_TIME: Ps = 50 * MS;

struct Mcp4725 {
    spec: Spec,
    wire: Option<I2cWire>,
    supply: NodeId,
    ground: NodeId,
    address_pin: Option<NodeId>,
    address_open: bool,
    name: String,
    source: ElId,
    series: ElId,
    pull: ElId,
    current: ElId,
    /// The DAC register and the EEPROM: code and power-down mode.
    code: u16,
    mode: u8,
    stored: (u16, u8),
    busy: Ps,
    powered: bool,
    /// The transfer: whether it is a general call, its bytes, and the read position.
    general: bool,
    bytes: Vec<u8>,
    at: usize,
    /// Volts last given to the output, to say it once.
    shown: f64,
}

impl Mcp4725 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            wire: None,
            supply: 0,
            ground: 0,
            address_pin: None,
            address_open: false,
            name: String::new(),
            source: 0,
            series: 0,
            pull: 0,
            current: 0,
            code: 0,
            mode: 0,
            // The factory default: half of the supply.
            stored: (0x800, 0),
            busy: 0,
            powered: false,
            general: false,
            bytes: Vec::new(),
            at: 0,
            shown: 0.0,
        }
    }

    fn volts(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn address(&self, volts: &[f64]) -> u8 {
        let half = 0.5 * (volts[self.supply] - volts[self.ground]);
        let high = self
            .address_pin
            .is_some_and(|node| half > 0.0 && volts[node] - volts[self.ground] >= half);
        self.spec.num("addr", 0x60 as f64) as u8 | high as u8
    }

    /// The supply is the reference; the output amplifier stops short of the rails.
    fn wanted(&self, supply: f64) -> f64 {
        (supply * f64::from(self.code) / 4096.0).clamp(0.01, (supply - 0.04).max(0.01))
    }

    fn output(&mut self, context: &mut Context) {
        let supply = self.volts(context);
        let driving = self.powered && self.mode == 0;
        let volts = if driving { self.wanted(supply) } else { 0.0 };
        if (volts - self.shown).abs() > 1e-4 {
            self.shown = volts;
            context.voltage(self.source, volts);
        }
        context.resistance(self.series, if driving { OUTPUT } else { f64::INFINITY });
        let pull = match self.mode {
            1..=3 if self.powered => PULL_DOWN[self.mode as usize - 1],
            _ => f64::INFINITY,
        };
        context.resistance(self.pull, pull);
        // 210 uA while the output is on, 0.06 uA powered down.
        let amps = match (self.powered, self.mode) {
            (false, _) => 0.0,
            (true, 0) => 210e-6,
            _ => 0.06e-6,
        };
        context.load(self.current, amps, supply);
    }

    fn check_power(&mut self, context: &mut Context) {
        // The power-on reset at about 2 V loads the EEPROM.
        let powered = self.volts(context) >= 2.0;
        if powered != self.powered {
            self.powered = powered;
            (self.code, self.mode) = self.stored;
            self.busy = 0;
        }
        self.output(context);
    }

    fn command_byte(&mut self, context: &mut Context) {
        if context.t < self.busy {
            self.bytes.clear();
            return;
        }
        let first = self.bytes[0];
        if first >> 6 == 0 {
            // Fast mode: mode and code in two bytes.
            if self.bytes.len() == 2 {
                self.mode = first >> 4 & 3;
                self.code = u16::from(first & 15) << 8 | u16::from(self.bytes[1]);
                self.bytes.clear();
                self.output(context);
            }
        } else if self.bytes.len() == 3 {
            let command = first >> 5;
            if command == 0b010 || command == 0b011 {
                self.mode = first >> 1 & 3;
                self.code = u16::from(self.bytes[1]) << 4 | u16::from(self.bytes[2] >> 4);
                if command == 0b011 {
                    self.stored = (self.code, self.mode);
                    self.busy = context.t + WRITE_TIME;
                }
                self.output(context);
            }
            self.bytes.clear();
        }
    }
}

impl I2cModel for Mcp4725 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        self.bytes.clear();
        self.at = 0;
        self.general = address == 0 && !read;
        self.powered && (self.general || address == self.address(context.volts))
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.general {
            // General call: 06 reloads the EEPROM, 09 wakes up.
            match byte {
                0x06 => (self.code, self.mode) = self.stored,
                0x09 => self.mode = 0,
                _ => return true,
            }
            self.output(context);
        } else {
            self.bytes.push(byte);
            self.command_byte(context);
        }
        true
    }

    /// Status, the DAC register and the EEPROM, five bytes.
    fn read(&mut self, context: &mut Context) -> u8 {
        let ready = (context.t >= self.busy) as u8;
        let (code, mode) = self.stored;
        let bytes = [
            ready << 7 | 0x40 | self.mode << 1,
            (self.code >> 4) as u8,
            (self.code << 4) as u8,
            mode << 5 | (code >> 8) as u8,
            code as u8,
        ];
        let byte = bytes[self.at % bytes.len()];
        self.at += 1;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Mcp4725 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND|VSS");
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        let output = build.pin("VOUT|OUT");
        self.name = build.part().id.clone();
        self.address_pin = build.try_pin("A0");
        if let Some(node) = self.address_pin {
            let pins = build.design.parts.iter().flat_map(|part| &part.pins);
            self.address_open = pins.filter(|pin| pin.node == node).count() < 2;
        }
        build.power(self.supply, self.ground, 2.7, 5.5, source.clone());
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.3, 0.7),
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
        let inner = build.fresh();
        self.source = build.add(ElementDef::Regulated {
            output: inner,
            reference: self.ground,
            supply: self.supply,
            volts: 0.0,
        });
        let open = |a, b| ElementDef::Resistor {
            a,
            b,
            ohms: f64::INFINITY,
        };
        self.series = build.add(open(inner, output));
        self.pull = build.add(open(output, self.ground));
        self.current = build.add(open(self.supply, self.ground));
        // The short circuit current is 24 mA at most: more is not to be had from the pin.
        build.limit(
            self.series,
            "output",
            Limit {
                amps: 0.024,
                source,
                ..Limit::default()
            },
        );
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.check_power(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if self.address_open {
            let message = format!(
                "A0 of {} is not connected: tie it to ground or the supply, or the I2C address is undefined; MCP4725 data sheet, A0 pin",
                self.name
            );
            context.note(Severity::Warning, "addr-open", message);
        }
        self.check_power(context);
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: self.spec.num("addr", 0x60 as f64) as u8,
            scl: wire.scl,
            sda: wire.sda,
            shared: false,
        })
    }

    fn i2c_strapped(&self, volts: &[f64]) -> Option<u8> {
        Some(self.address(volts))
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "dac", "code": self.code, "power_down": self.mode, "volts": self.shown })
    }
}
