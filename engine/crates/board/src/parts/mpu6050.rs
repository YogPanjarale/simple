//! MPU-6050 accelerometer and gyroscope, bare or on the usual module (GY-521).
//! Register numbers and scales: register map RM-MPU-6000A; limits: product specification
//! PS-MPU-6000A.

use super::i2c::{I2cModel, I2cWire};
use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, I2cAddress, Levels, Seen};
use serde_json::{Value, json};
use silicon::time::{Ps, SEC, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "mpu6050" => boxed(Mpu6050::new(spec)),
        _ => None,
    }
}

const SMPLRT_DIV: usize = 0x19;
const CONFIG: usize = 0x1a;
const GYRO_CONFIG: usize = 0x1b;
const ACCEL_CONFIG: usize = 0x1c;
const INT_PIN_CFG: usize = 0x37;
const INT_ENABLE: usize = 0x38;
const INT_STATUS: usize = 0x3a;
/// Accelerometer, temperature and gyroscope: seven words, high byte first.
const DATA: usize = 0x3b;
const SIGNALS: usize = 14;
const PWR_MGMT_1: usize = 0x6b;
const WHO_AM_I: usize = 0x75;

/// What can be set from outside: the name of the command and the value at the start.
const MEASURED: [(&str, f64); 7] = [
    ("accelX", 0.0),
    ("accelY", 0.0),
    ("accelZ", 1.0),
    ("rotationX", 0.0),
    ("rotationY", 0.0),
    ("rotationZ", 0.0),
    ("temp", 24.0),
];

struct Mpu6050 {
    spec: Spec,
    wire: Option<I2cWire>,
    registers: [u8; 128],
    at: usize,
    /// The next byte written is the register number.
    first: bool,
    /// In the order of `MEASURED`: g, deg/s and degrees Celsius.
    values: [f64; 7],
    supply: NodeId,
    ground: NodeId,
    /// Feeds the logic: the pin VLOGIC or VDD, or the output of the module's regulator.
    rail: NodeId,
    regulator: Option<ElId>,
    regulated: f64,
    current: ElId,
    address_pin: NodeId,
    interrupt: PushPull,
    powered: bool,
    /// Since when samples are taken, and until which of them INT_STATUS has told.
    woke: Ps,
    seen: u64,
    /// Only the timers of this round count; `ticking` says that one is on its way.
    round: u32,
    ticking: bool,
}

/// Timer numbers: a round times two, plus this for the end of a pulse on INT.
const PULSE_ENDS: u32 = 1;
/// The look at the supply at the start, which no edge would announce.
const FIRST_LOOK: u32 = u32::MAX;

impl Mpu6050 {
    fn new(spec: &Spec) -> Self {
        let mut model = Self {
            spec: spec.clone(),
            wire: None,
            registers: [0; 128],
            at: 0,
            first: false,
            values: MEASURED.map(|(_, start)| start),
            supply: 0,
            ground: 0,
            rail: 0,
            regulator: None,
            regulated: 0.0,
            current: 0,
            address_pin: 0,
            interrupt: PushPull::default(),
            powered: false,
            woke: 0,
            seen: 0,
            round: 0,
            ticking: false,
        };
        model.reset();
        model
    }

    /// The values after power-on: all zero, asleep, and WHO_AM_I.
    fn reset(&mut self) {
        self.registers = [0; 128];
        self.registers[PWR_MGMT_1] = 0x40;
        self.registers[WHO_AM_I] = 0x68;
    }

    fn asleep(&self) -> bool {
        self.registers[PWR_MGMT_1] & 0x40 != 0
    }

    /// Time between two samples: the gyroscope gives 8 kHz without its low pass filter and
    /// 1 kHz with it, and SMPLRT_DIV divides that.
    fn period(&self) -> Ps {
        let rate = if matches!(self.registers[CONFIG] & 7, 0 | 7) {
            8000
        } else {
            1000
        };
        SEC / rate * (1 + self.registers[SMPLRT_DIV] as Ps)
    }

    /// Number of samples taken since waking.
    fn samples(&self, t: Ps) -> u64 {
        if self.asleep() {
            0
        } else {
            t.saturating_sub(self.woke) / self.period()
        }
    }

    /// Puts what is measured now into the data registers. Asleep they keep what they had.
    fn sample(&mut self) {
        if self.asleep() {
            return;
        }
        // Sensitivity in counts per g and per deg/s, by the full scale that is set.
        let accel = 16384.0 / (1 << (self.registers[ACCEL_CONFIG] >> 3 & 3)) as f64;
        let gyro = [131.0, 65.5, 32.8, 16.4][(self.registers[GYRO_CONFIG] >> 3 & 3) as usize];
        let [ax, ay, az, gx, gy, gz, temp] = self.values;
        let words = [
            ax * accel,
            ay * accel,
            az * accel,
            (temp - 36.53) * 340.0,
            gx * gyro,
            gy * gyro,
            gz * gyro,
        ];
        for (index, word) in words.into_iter().enumerate() {
            // The conversion saturates at the ends of the range.
            let bytes = (word.round() as i16).to_be_bytes();
            self.registers[DATA + 2 * index..DATA + 2 * index + 2].copy_from_slice(&bytes);
        }
    }

    /// INT in its resting state or asserted, as INT_PIN_CFG says.
    fn drive(&self, context: &mut Context, asserted: bool) {
        let config = self.registers[INT_PIN_CFG];
        let high = asserted != (config & 0x80 != 0);
        let open_drain = config & 0x40 != 0;
        let level = (self.powered && !(open_drain && high)).then_some(high);
        self.interrupt.drive(context, level);
    }

    fn draw(&self, context: &mut Context) {
        // Product specification 6.3: 3.9 mA with everything on, 5 uA asleep.
        let amps = match (self.powered, self.asleep()) {
            (false, _) => 0.0,
            (true, true) => 5e-6,
            (true, false) => 3.9e-3,
        };
        let volts = context.volts(self.supply) - context.volts(self.ground);
        context.load(self.current, amps, volts);
    }

    /// Starts or stops the timer of the data-ready interrupt.
    fn schedule(&mut self, context: &mut Context) {
        let wanted = self.powered && !self.asleep() && self.registers[INT_ENABLE] & 1 != 0;
        if wanted && !self.ticking {
            let period = self.period();
            let next = period - context.t.saturating_sub(self.woke) % period;
            context.timer(self.round * 2, next);
        } else if !wanted && self.ticking {
            self.round += 1;
            self.drive(context, false);
        }
        self.ticking = wanted;
    }

    fn check_power(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        if let Some(regulator) = self.regulator {
            // The regulator of the module gives 3.3 V, or what it gets if that is less.
            let output = volts.clamp(0.0, 3.3);
            if (output - self.regulated).abs() > 0.01 {
                self.regulated = output;
                context.voltage(regulator, output);
            }
        }
        // VDD from 2.375 V (product specification 6.3).
        let powered = volts >= 2.375;
        if powered != self.powered {
            self.powered = powered;
            self.round += 1;
            self.ticking = false;
            self.reset();
            self.draw(context);
            self.drive(context, false);
        }
    }

    fn write_register(&mut self, context: &mut Context, byte: u8) {
        let register = self.at;
        match register {
            // Read only.
            INT_STATUS | WHO_AM_I => return,
            _ if (DATA..DATA + SIGNALS).contains(&register) => return,
            PWR_MGMT_1 => {
                let slept = self.asleep();
                if byte & 0x80 != 0 {
                    self.reset();
                } else {
                    self.registers[register] = byte;
                }
                if slept != self.asleep() {
                    self.woke = context.t;
                    self.seen = 0;
                    self.draw(context);
                }
            }
            _ => self.registers[register] = byte,
        }
        match register {
            INT_PIN_CFG => self.drive(context, false),
            INT_ENABLE | PWR_MGMT_1 | SMPLRT_DIV | CONFIG => {
                // A new rate starts a new round.
                if self.ticking {
                    self.round += 1;
                    self.ticking = false;
                    self.drive(context, false);
                }
                self.schedule(context);
            }
            _ => {}
        }
    }
}

impl I2cModel for Mpu6050 {
    fn start(&mut self, context: &mut Context, address: u8, read: bool) -> bool {
        // AD0 is the lowest bit of the address.
        let own = 0x68 | context.level(self.address_pin) as u8;
        if !self.powered || address != own {
            return false;
        }
        self.first = !read;
        // One sample for a whole burst, so that the bytes of a word belong together.
        if read {
            self.sample();
        }
        true
    }

    fn write(&mut self, context: &mut Context, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.at = byte as usize & 127;
        } else {
            self.write_register(context, byte);
            self.at = (self.at + 1) & 127;
        }
        true
    }

    fn read(&mut self, context: &mut Context) -> u8 {
        let mut byte = self.registers[self.at];
        let config = self.registers[INT_PIN_CFG];
        if self.at == INT_STATUS {
            let samples = self.samples(context.t);
            byte = (samples > self.seen) as u8;
            self.seen = samples;
        }
        // A latched interrupt ends with INT_STATUS, or with any read if INT_RD_CLEAR is set.
        if config & 0x20 != 0 && (self.at == INT_STATUS || config & 0x10 != 0) {
            self.drive(context, false);
        }
        self.at = (self.at + 1) & 127;
        byte
    }

    fn stop(&mut self, _context: &mut Context) {}
}

impl Device for Mpu6050 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND");
        let scl = build.pin("SCL");
        let sda = build.pin("SDA");
        self.address_pin = build.pin("AD0|SA0");
        let int = build.pin("INT");
        let source = "MPU-6000/MPU-6050 product specification".to_string();
        // The module takes what its regulator takes; 6 V is the limit of the small ones used there.
        let module = self.spec.opt("regulator").is_some();
        let (min, max) = if module { (2.5, 6.0) } else { (2.375, 3.46) };
        build.power(self.supply, self.ground, min, max, source.clone());
        self.current = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        if module {
            self.rail = build.fresh();
            // What flows through the pull-ups comes from VCC; the chip itself is the load on VCC below.
            self.regulator = Some(build.add(ElementDef::Regulated {
                output: self.rail,
                reference: self.ground,
                supply: self.supply,
                volts: 0.0,
            }));
            build.power(self.rail, self.ground, 0.0, 3.46, source.clone());
            // AD0 is low unless somebody pulls it up.
            build.add(ElementDef::Resistor {
                a: self.address_pin,
                b: self.ground,
                ohms: 4.7e3,
            });
        } else {
            self.rail = build.try_pin("VLOGIC").unwrap_or(self.supply);
        }
        if let Some(ohms) = self.spec.opt("pullup") {
            for line in [scl, sda] {
                build.add(ElementDef::Resistor {
                    a: self.rail,
                    b: line,
                    ohms,
                });
            }
        }
        for (name, node) in [("SCL", scl), ("SDA", sda)] {
            build.logic(
                name,
                node,
                self.rail,
                self.ground,
                Levels::Supply(0.3, 0.7),
                source.clone(),
            );
        }
        self.interrupt = PushPull::new(build, int, self.rail);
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
        if id / 2 != self.round {
            return;
        }
        if id & PULSE_ENDS != 0 {
            return self.drive(context, false);
        }
        self.drive(context, true);
        // Without the latch the pin gives a pulse of 50 us.
        if self.registers[INT_PIN_CFG] & 0x20 == 0 {
            context.timer(self.round * 2 + PULSE_ENDS, 50 * US);
        }
        context.timer(self.round * 2, self.period());
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let index = MEASURED.iter().position(|(known, _)| *known == name);
        match (index, value.as_f64()) {
            (Some(index), Some(value)) if value.is_finite() => self.values[index] = value,
            _ => return Err(format!("understands accelX/Y/Z, rotationX/Y/Z and temp, not {name:?}")),
        }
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

    fn i2c_strap(&self) -> Option<NodeId> {
        Some(self.address_pin)
    }

    /// The full scales after power-on, 2 g and 250 deg/s, and the temperature range of the
    /// product specification.
    fn controls(&self) -> Vec<Control> {
        let labels = [
            "acceleration X",
            "acceleration Y",
            "acceleration Z",
            "rotation X",
            "rotation Y",
            "rotation Z",
            "temperature",
        ];
        MEASURED
            .iter()
            .zip(labels)
            .zip(self.values)
            .enumerate()
            .map(|(index, (((name, _), label), value))| {
                let (range, step, unit) = match index {
                    0..3 => ((-2.0, 2.0), 0.01, "g"),
                    3..6 => ((-250.0, 250.0), 1.0, "°/s"),
                    _ => ((-40.0, 85.0), 0.1, "°C"),
                };
                Control::new(name, label, range, step, unit, value)
            })
            .collect()
    }

    fn state(&self, _seen: &Seen) -> Value {
        let mut state = json!({ "kind": "mpu6050", "asleep": self.asleep() });
        for ((name, _), value) in MEASURED.into_iter().zip(self.values) {
            state[name] = json!(value);
        }
        state
    }
}
