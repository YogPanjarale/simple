//! AS5600 magnetic angle sensor on I2C, in 3.3 V operation. Page numbers are those of the data
//! sheet v1-06 (2018-Jun-20). Not modelled: the OUT and PGO pins, the filters, the hysteresis,
//! the watchdog and the one-time burn.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};
use std::f64::consts::TAU;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "as5600" => match As5600::new(spec) {
            Ok(device) => boxed(device),
            Err(why) => Some(Err(why)),
        },
        _ => None,
    }
}

/// The look at the board at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;
/// Page 12.
const ADDRESS: u8 = 0x36;
/// Page 6, figure 10.
const POWER_UP: Ps = 10 * MS;
/// Page 4: supply current in the power modes NOM, LPM1, LPM2 and LPM3.
const AMPS: [f64; 4] = [6.5e-3, 3.4e-3, 1.8e-3, 1.5e-3];

// Register map, page 17. CONF is at 0x07 and 0x08: the addresses there stand in row order,
// and 0xFF is the BURN command.
const ZPOS: u8 = 0x01;
const MPOS: u8 = 0x03;
const MANG: u8 = 0x05;
const CONF: u8 = 0x07;
const STATUS: u8 = 0x0b;
const RAW_ANGLE: u8 = 0x0c;
const ANGLE: u8 = 0x0e;
const AGC: u8 = 0x1a;
const MAGNITUDE: u8 = 0x1b;
const BURN: u8 = 0xff;

/// STATUS bits, pages 17 and 19.
const MH: u8 = 1 << 3;
const ML: u8 = 1 << 4;
const MD: u8 = 1 << 5;

#[derive(Clone, Copy, PartialEq)]
enum Magnet {
    None,
    Weak,
    Ok,
    Strong,
}

struct As5600 {
    spec: Spec,
    wire: Option<I2cWire>,
    /// Reference of this part.
    name: String,
    supply: NodeId,
    ground: NodeId,
    scl: NodeId,
    sda: NodeId,
    /// GND or open: the angle counts up clockwise (page 29).
    dir: Option<NodeId>,
    current: ElId,
    magnet: Magnet,
    /// The `dcmotor` whose shaft carries the magnet, and its turns for one of the magnet.
    motor: String,
    gear: f64,
    /// Degrees set by hand, without a motor.
    degrees: f64,
    /// Shaft of the motor as last told: radians, radians per second, and when.
    shaft: (f64, f64, Ps),
    powered: bool,
    ready: Ps,
    /// ZPOS, MPOS, MANG and CONF, 0x01 to 0x08. Zero until burnt (page 17, note 2).
    registers: [u8; 8],
    at: u8,
    /// The pointer was set to the high byte of a two byte result, which reads do not leave.
    hold: Option<u8>,
    /// The next byte written is the register number.
    first: bool,
    /// Low byte that belongs to the high byte last read.
    low: u8,
    told_burn: bool,
}

impl As5600 {
    fn new(spec: &Spec) -> Result<Self, String> {
        let magnet = match spec.text("magnet", "ok") {
            "none" => Magnet::None,
            "weak" => Magnet::Weak,
            "ok" => Magnet::Ok,
            "strong" => Magnet::Strong,
            other => return Err(format!("magnet is none, weak, ok or strong, not {other:?}")),
        };
        let gear = spec.num("gear", 1.0);
        if gear == 0.0 || !gear.is_finite() {
            return Err("gear is motor turns for one turn of the magnet, not 0".into());
        }
        Ok(Self {
            spec: spec.clone(),
            wire: None,
            name: String::new(),
            supply: 0,
            ground: 0,
            scl: 0,
            sda: 0,
            dir: None,
            current: 0,
            magnet,
            motor: spec.text("motor", "").into(),
            gear,
            degrees: spec.num("angle", 0.0),
            shaft: (0.0, 0.0, 0),
            powered: false,
            ready: 0,
            registers: [0; 8],
            at: 0,
            hold: None,
            first: false,
            low: 0,
            told_burn: false,
        })
    }

    /// Where the magnet stands, in degrees clockwise.
    fn position(&self, t: Ps) -> f64 {
        if self.motor.is_empty() {
            return self.degrees;
        }
        let (radians, speed, since) = self.shaft;
        let now = radians + speed * t.saturating_sub(since) as f64 * 1e-12;
        (now / self.gear / TAU * 360.0).rem_euclid(360.0)
    }

    /// RAW ANGLE, 12 bit. `reverse` is DIR at VDD.
    fn raw(&self, t: Ps, reverse: bool) -> u16 {
        let counts = (self.position(t) / 360.0 * 4096.0).round() as i64;
        let counts = if reverse { -counts } else { counts };
        counts.rem_euclid(4096) as u16
    }

    fn pair(&self, at: u8) -> u16 {
        let index = usize::from(at - ZPOS);
        u16::from_be_bytes([self.registers[index], self.registers[index + 1]])
    }

    /// ANGLE counts from ZPOS and is not stretched to a narrower range (page 18). The range is
    /// MANG, or else up to MPOS; outside it the nearer end holds (page 24).
    fn angle(&self, raw: u16) -> u16 {
        let (start, stop, most) = (self.pair(ZPOS), self.pair(MPOS), self.pair(MANG));
        let from = raw.wrapping_sub(start) & 0x0fff;
        let span = match (most, stop) {
            (0, 0) => return from,
            (0, stop) => stop.wrapping_sub(start) & 0x0fff,
            (most, _) => most,
        };
        if from <= span {
            from
        } else if from - span <= (4096 - span) / 2 {
            span
        } else {
            0
        }
    }

    /// Page 19. Without a magnet the gain is at its most and nothing is detected.
    fn status(&self) -> u8 {
        match self.magnet {
            Magnet::None => ML,
            Magnet::Weak => MD | ML,
            Magnet::Ok => MD,
            Magnet::Strong => MD | MH,
        }
    }

    fn valid(at: u8) -> bool {
        matches!(at, 0x00..=0x08 | 0x0b..=0x0f | 0x1a..=0x1c | BURN)
    }

    /// Two bytes of a result, taken together.
    fn result(&self, context: &Context, at: u8) -> u16 {
        let reverse = self.dir.is_some_and(|node| {
            let ground = context.volts(self.ground);
            context.volts(node) - ground >= 0.5 * (context.volts(self.supply) - ground)
        });
        match at {
            RAW_ANGLE => self.raw(context.t, reverse),
            ANGLE => self.angle(self.raw(context.t, reverse)),
            // Assumed: a plausible length of the field vector, none without a magnet.
            _ => match self.magnet {
                Magnet::None => 0,
                Magnet::Weak => 600,
                Magnet::Ok => 1900,
                Magnet::Strong => 3500,
            },
        }
    }

    fn register(&mut self, context: &Context, at: u8) -> u8 {
        match at {
            ZPOS..=0x08 => self.registers[usize::from(at - ZPOS)],
            STATUS => self.status(),
            // Assumed: the middle of the 0 to 128 of 3.3 V operation (page 19), or an end of it.
            AGC => match self.magnet {
                Magnet::None | Magnet::Weak => 128,
                Magnet::Ok => 64,
                Magnet::Strong => 0,
            },
            RAW_ANGLE | ANGLE | MAGNITUDE => {
                let [high, low] = self.result(context, at).to_be_bytes();
                self.low = low;
                high
            }
            0x0d | 0x0f | 0x1c => self.low,
            // ZMCO (never burnt), BURN, and invalid addresses, which read zero (page 12).
            _ => 0,
        }
    }

    fn draw(&self, context: &mut Context) {
        let mode = usize::from(self.registers[usize::from(CONF + 1 - ZPOS)] & 3);
        let amps = if self.powered { AMPS[mode] } else { 0.0 };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    fn check_power(&mut self, context: &mut Context) {
        // Page 4: 3.0 to 3.6 V.
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 3.0;
        if powered != self.powered {
            self.powered = powered;
            self.ready = context.t + POWER_UP;
            (self.registers, self.at, self.hold) = ([0; 8], 0, None);
        }
        self.draw(context);
    }

    fn store(&mut self, context: &mut Context, byte: u8) {
        match self.at {
            ZPOS..=0x08 => {
                // The high bytes hold 4 bits, the one of CONF 6 (page 18).
                let mask = match self.at {
                    CONF => 0x3f,
                    at if (at - ZPOS).is_multiple_of(2) => 0x0f,
                    _ => 0xff,
                };
                self.registers[usize::from(self.at - ZPOS)] = byte & mask;
                self.draw(context);
            }
            // Page 20.
            BURN if matches!(byte, 0x80 | 0x40) && !std::mem::replace(&mut self.told_burn, true) => {
                context.note(
                    Severity::Warning,
                    "as5600-burn",
                    "a BURN command writes the one-time memory of the AS5600, which is not modelled: the settings are lost with the power; AS5600 data sheet v1-06, page 20",
                );
            }
            _ => {}
        }
    }
}

impl I2cModel for As5600 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        if !self.powered || context.t < self.ready || address != ADDRESS {
            return false;
        }
        self.first = !read;
        if let (true, Some(base)) = (read, self.hold) {
            self.at = base;
        }
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte;
            self.hold = matches!(byte, RAW_ANGLE | ANGLE | MAGNITUDE).then_some(byte);
            return Self::valid(byte);
        }
        // Page 12: no acknowledge at an invalid address, but the pointer goes on.
        let ack = Self::valid(self.at);
        self.store(context, byte);
        (self.at, self.hold) = (self.at.wrapping_add(1), None);
        ack
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let at = self.at;
        let byte = self.register(context, at);
        // Page 12: the pointer does not move on from these results. Taken here as: it goes
        // back and forth between their two bytes.
        self.at = match self.hold {
            Some(base) if at == base => base + 1,
            Some(base) => base,
            None => at.wrapping_add(1),
        };
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for As5600 {
    fn build(&mut self, build: &mut Build) {
        self.name = build.part().id.clone();
        let source = self.spec.source.clone();
        // In 3.3 V operation VDD5V and VDD3V3 are tied together (page 8).
        self.supply = build.pin("VCC|VDD|VDD3V3|VDD5V|3V3");
        self.ground = build.pin("GND|VSS");
        self.scl = build.pin("SCL");
        self.sda = build.pin("SDA");
        self.dir = build.try_pin("DIR");
        build.power(self.supply, self.ground, 3.0, 3.6, source.clone());
        for (name, node) in [("SCL", self.scl), ("SDA", self.sda)] {
            // Page 10.
            build.logic(
                name,
                node,
                self.supply,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        // Modules bring the resistors of the bus along.
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [self.scl, self.sda] {
                build.add(ElementDef::Resistor {
                    a: self.supply,
                    b: line,
                    ohms,
                });
            }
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
            self.check_power(context);
            if !self.motor.is_empty() {
                // The motor tells its shaft to whoever asks.
                context.tell(&self.motor, "watch", json!(self.name));
            }
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("angle", Some(degrees)) if self.motor.is_empty() && degrees.is_finite() => {
                self.degrees = degrees.rem_euclid(360.0);
            }
            ("shaft", _) => {
                let number = |index: usize| value[index].as_f64().unwrap_or(0.0);
                self.shaft = (number(0), number(1), context.t);
            }
            _ if self.motor.is_empty() => return Err(format!("understands angle, not {name:?}")),
            _ => return Err(format!("turns with {} and takes no {name:?}", self.motor)),
        }
        Ok(())
    }

    fn i2c_address(&self) -> Option<I2cAddress> {
        Some(I2cAddress {
            address: ADDRESS,
            scl: self.scl,
            sda: self.sda,
            shared: false,
        })
    }

    fn controls(&self) -> Vec<Control> {
        if !self.motor.is_empty() {
            return Vec::new();
        }
        vec![Control::new(
            "angle",
            "angle of the magnet",
            (0.0, 360.0),
            1.0,
            "°",
            self.degrees,
        )]
    }

    fn state(&self, _seen: &Seen) -> Value {
        // The last told place of a motor's shaft: at most a tick old.
        let degrees = self.position(self.shaft.2);
        let magnet = ["none", "weak", "ok", "strong"][self.magnet as usize];
        json!({ "kind": "angle", "angle": degrees, "magnet": magnet })
    }
}
