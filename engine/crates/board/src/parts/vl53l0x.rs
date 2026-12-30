//! VL53L0X, a distance sensor that times its own light (ST DS11555 rev 6 and UM2039 rev 2). The
//! registers that the data sheets leave out answer as the driver of Pololu expects.

use super::i2c::{I2cModel, I2cWire};
use super::rail::Rail;
use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "vl53l0x" => boxed(Vl53l0x {
            spec: spec.clone(),
            distance: spec.num("distance", 200.0),
            target: true,
            ..Vl53l0x::default()
        }),
        _ => None,
    }
}

const FIRST_LOOK: u32 = u32::MAX;
const HOME: u8 = 0x29;
/// tBOOT, section 2.9.
const BOOT: Ps = 1200 * US;
/// The time for one measurement after a reset.
const BUDGET: Ps = 33 * MS;

const START: usize = 0x00;
const SEQUENCE: usize = 0x01;
const PERIOD: usize = 0x04;
const INTERRUPT: usize = 0x0a;
const CLEAR: usize = 0x0b;
const READY: usize = 0x13;
const RESULT: usize = 0x14;
const INTERRUPT_HIGH: usize = 0x84;
const ADDRESS: usize = 0x8a;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    Single,
    BackToBack,
    Timed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Range,
    Wait,
}

#[derive(Default)]
struct Vl53l0x {
    spec: Spec,
    name: String,
    rail: Rail,
    wire: Option<I2cWire>,
    shutdown: Option<NodeId>,
    /// A program can switch it off, and so give several on one bus their own addresses.
    switched: bool,
    /// No other one is on the board that the program could mean.
    alone: bool,
    interrupt: Option<OpenDrain>,
    registers: Vec<u8>,
    at: usize,
    fresh: bool,
    address: u8,
    powered: bool,
    awake: bool,
    booted: Ps,
    told: bool,
    distance: f64,
    target: bool,
    mode: Mode,
    phase: Phase,
    round: u32,
}

impl Vl53l0x {
    fn reset(&mut self) {
        self.registers = vec![0; 256];
        // Table 5: what they hold after a reset.
        self.registers[0xc0..0xc3].copy_from_slice(&[0xee, 0xaa, 0x10]);
        self.registers[0x52] = 0x99;
        // Which of the light cells are good is burnt in; this one has 44, from cell 12 on.
        self.registers[0x92] = 0xac;
        self.registers[0xb0..0xb6].copy_from_slice(&[0xf0, 0xff, 0xff, 0xff, 0xff, 0xff]);
        self.registers[ADDRESS] = HOME;
        self.address = HOME;
        (self.phase, self.mode) = (Phase::Idle, Mode::Single);
        self.round += 1;
    }

    fn look(&mut self, context: &mut Context) {
        let volts = self.rail.volts(context);
        let powered = volts >= 0.9 * 2.6;
        let half = (context.volts(self.rail.logic) + context.volts(self.rail.ground)) / 2.0;
        let awake = powered && self.shutdown.is_none_or(|node| context.volts(node) > half);
        if (powered, awake) == (self.powered, self.awake) {
            return;
        }
        (self.powered, self.awake) = (powered, awake);
        self.booted = context.t + BOOT;
        self.reset();
        self.show(context);
        self.draw(context);
    }

    /// Data sheet: 5 uA in hardware standby, 6 uA in software standby, 16 uA between two timed
    /// measurements and 19 mA while it measures.
    fn draw(&self, context: &mut Context) {
        let amps = match (self.powered, self.awake, self.phase) {
            (false, ..) => 0.0,
            (_, false, _) => 5e-6,
            (_, _, Phase::Idle) => 6e-6,
            (_, _, Phase::Wait) => 16e-6,
            (_, _, Phase::Range) => 19e-3,
        };
        self.rail.draw(context, amps);
    }

    /// GPIO1 pulls low when a result is ready.
    fn show(&self, context: &mut Context) {
        if let Some(line) = self.interrupt {
            let ready = self.registers[READY] & 7 != 0 && self.registers[INTERRUPT] & 7 == 4;
            line.low(
                context,
                self.awake && ready && self.registers[INTERRUPT_HIGH] & 0x10 == 0,
            );
        }
    }

    fn enter(&mut self, context: &mut Context, phase: Phase, time: Ps) {
        self.phase = phase;
        self.round += 1;
        if phase != Phase::Idle {
            context.timer(self.round, time);
        }
        self.draw(context);
    }

    fn started(&mut self, context: &mut Context, byte: u8) {
        self.registers[START] = byte & !1;
        if byte == 1 && self.mode != Mode::Single {
            // A stop: the measurement at work is finished, a wait ends now.
            self.mode = Mode::Single;
            if self.phase == Phase::Wait {
                self.enter(context, Phase::Idle, 0);
            }
            return;
        }
        if byte & 1 != 0 && (byte & 0x40 != 0 || matches!(self.registers[SEQUENCE], 1 | 2)) {
            // Its calibration takes no time here.
            self.registers[READY] = 4;
            return self.show(context);
        }
        self.mode = match byte {
            1 => Mode::Single,
            2 => Mode::BackToBack,
            4 => Mode::Timed,
            _ => return,
        };
        self.registers[READY] = 0;
        self.show(context);
        self.enter(context, Phase::Range, BUDGET);
    }

    fn measured(&mut self, context: &mut Context) {
        // Bits 6 to 3 are the state: 11 for a good distance, 4 when no light came back.
        self.registers[RESULT] = if self.target { 11 } else { 4 } << 3;
        let millimetres = self.distance.round().clamp(0.0, 65535.0) as u16;
        self.registers[RESULT + 10..RESULT + 12].copy_from_slice(&millimetres.to_be_bytes());
        self.registers[READY] = 4;
        self.show(context);
        match self.mode {
            Mode::Single => self.enter(context, Phase::Idle, 0),
            Mode::BackToBack => self.enter(context, Phase::Range, BUDGET),
            Mode::Timed => {
                let period = self.registers[PERIOD..PERIOD + 4].iter();
                let period = period.fold(0, |period, &byte| period << 8 | Ps::from(byte));
                self.enter(context, Phase::Wait, period * MS);
            }
        }
    }
}

impl I2cModel for Vl53l0x {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        self.fresh = !read;
        if self.powered && !self.awake && address == HOME && self.alone && !self.told {
            self.told = true;
            let message = format!(
                "XSHUT of {} is low, so it is switched off and does not answer; {}, section 3.2",
                self.name, self.spec.source
            );
            context.note(Severity::Warning, "sensor-shutdown", message);
        }
        self.awake && context.t >= self.booted && address == self.address
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if std::mem::take(&mut self.fresh) {
            self.at = byte.into();
            return true;
        }
        let register = self.at;
        self.at = (register + 1) % 256;
        if register == START {
            // With another page chosen it is another register.
            if self.registers[0xff] == 0 {
                self.started(context, byte);
            }
            return true;
        }
        self.registers[register] = byte;
        match register {
            INTERRUPT | INTERRUPT_HIGH => self.show(context),
            CLEAR if byte & 1 != 0 => {
                self.registers[READY] = 0;
                self.show(context);
            }
            0x83 if byte == 0 && self.registers[0x94] == 0x6b => self.registers[0x83] = 1,
            ADDRESS => {
                self.address = byte & 0x7f;
                self.registers[ADDRESS] = self.address;
            }
            _ => {}
        }
        true
    }

    fn read(&mut self, _context: &mut Context) -> u8 {
        let byte = self.registers[self.at];
        self.at = (self.at + 1) % 256;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Vl53l0x {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.reset();
        let module = self.spec.opt("regulator").is_some();
        self.rail = Rail::build(build, module, (2.6, 3.5), "IOVDD", &source);
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        let (logic, ground) = (self.rail.logic, self.rail.ground);
        self.shutdown = build.try_pin("XSHUT|SHDN|SHUTDOWN");
        let mut pulled = Vec::new();
        if self.spec.opt("pullup").is_some() {
            pulled.extend([scl, sda]);
            pulled.extend(self.shutdown);
        }
        for node in pulled {
            build.add(ElementDef::Resistor {
                a: logic,
                b: node,
                ohms: self.spec.num("pullup", 10e3),
            });
        }
        self.switched = self
            .shutdown
            .is_some_and(|node| build.design.nodes[node].pins > 1 && node != self.rail.supply && node != ground);
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            let levels = Levels::Supply(0.3, 0.7);
            build.logic(name, node, logic, ground, levels, source.clone());
        }
        if let Some(node) = build.try_pin("GPIO1|INT") {
            self.interrupt = Some(OpenDrain::new(build, node));
        }
        let own = build.part;
        self.alone = !build
            .design
            .parts
            .iter()
            .enumerate()
            .any(|(index, part)| index != own && part.value.to_ascii_uppercase().contains("VL53L0X"));
        self.wire = Some(I2cWire::new(build, scl, sda));
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        self.look(context);
        let mut wire = self.wire.take().unwrap();
        wire.input(context, node, self);
        self.wire = Some(wire);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            return self.look(context);
        }
        if id != self.round {
            return;
        }
        match self.phase {
            Phase::Range => self.measured(context),
            Phase::Wait => self.enter(context, Phase::Range, BUDGET),
            Phase::Idle => {}
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64(), value.as_bool()) {
            ("distance", Some(distance), _) if distance >= 0.0 => self.distance = distance,
            ("target", _, Some(target)) => self.target = target,
            _ => return Err(format!("understands distance in mm and target, not {name:?}")),
        }
        Ok(())
    }

    /// With XSHUT on a pin of the program several may share the bus: it wakes one after the
    /// other and gives each an address.
    fn i2c_address(&self) -> Option<I2cAddress> {
        let wire = self.wire.as_ref().unwrap();
        Some(I2cAddress {
            address: HOME,
            scl: wire.scl,
            sda: wire.sda,
            shared: self.switched,
        })
    }

    /// The data sheet promises 2 m.
    fn controls(&self) -> Vec<Control> {
        vec![Control::new(
            "distance",
            "distance",
            (30.0, 2000.0),
            1.0,
            "mm",
            self.distance,
        )]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "distance",
            "distance": self.distance,
            "target": self.target,
            "awake": self.awake,
            "address": self.address,
            "measuring": self.phase != Phase::Idle,
        })
    }
}
