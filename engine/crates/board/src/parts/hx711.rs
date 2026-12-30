//! HX711 with a load cell: a 24 bit converter for bridge sensors, read by its own two-wire
//! protocol. Times and numbers of pulses are those of the Avia Semiconductor data sheet.
//!
//! The cell is not a circuit: its weight is set from outside and counts 420 per kilogram at
//! the gain of 128, as in the public docs of the Wokwi part (2100 at 5 kg, 21000 at 50 kg).
//! Channel B has nothing connected and reads 0.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "hx711" => boxed(Hx711::new(spec)),
        _ => None,
    }
}

const PER_KILOGRAM: f64 = 420.0;
/// 10 samples a second (RATE low), and the settling after power up or a change of gain.
const SAMPLE: Ps = 100 * MS;
const SETTLE: Ps = 400 * MS;
/// The clock held high this long switches the chip off.
const OFF_AFTER: Ps = 60 * US;

const CONVERT: u32 = 0;
const SLEEP: u32 = 1;

#[derive(Default)]
struct Hx711 {
    supply: NodeId,
    ground: NodeId,
    clock: NodeId,
    output: PushPull,
    load: f64,
    most: f64,
    /// Gain in use: 128 or 64 on channel A, 32 on channel B.
    gain: u32,
    /// The sample on its way out, and the clock pulses that have fetched it.
    word: u32,
    pulses: u32,
    /// Level of DOUT.
    high: bool,
    clock_high: bool,
    rose: Ps,
    asleep: bool,
    powered: bool,
    /// When the next sample is ready.
    due: Ps,
}

impl Hx711 {
    fn new(spec: &Spec) -> Self {
        let most = spec.num("max", 50.0);
        Self {
            load: spec.num("load", 0.0).clamp(0.0, most),
            most,
            gain: 128,
            high: true,
            ..Self::default()
        }
    }

    fn drive(&self, context: &mut Context) {
        // Off, the output is high (data sheet: DOUT goes high in power down).
        self.output
            .drive(context, self.powered.then_some(self.high || self.asleep));
    }

    /// 24 bits in two's complement.
    fn sample(&self) -> u32 {
        let counts = match self.gain {
            32 => 0.0,
            gain => self.load * PER_KILOGRAM * f64::from(gain) / 128.0,
        };
        (counts.round() as i32 as u32) & 0xff_ffff
    }

    fn schedule(&mut self, context: &mut Context, after: Ps) {
        self.due = context.t + after;
        context.timer(CONVERT, after);
    }

    fn restart(&mut self, context: &mut Context) {
        self.gain = 128;
        self.pulses = 0;
        self.high = true;
        self.schedule(context, SETTLE);
    }

    fn look(&mut self, context: &mut Context) {
        let volts = context.volts(self.supply) - context.volts(self.ground);
        let powered = volts >= 2.6;
        if powered != self.powered {
            self.powered = powered;
            if powered {
                self.asleep = false;
                self.restart(context);
            }
        }
        let clock = context.volts(self.clock) - context.volts(self.ground) >= 1.0;
        if clock != self.clock_high {
            self.clock_high = clock;
            if clock {
                self.rose = context.t;
                context.timer(SLEEP, OFF_AFTER);
                // Pulses count once a sample is ready.
                if self.powered && !self.asleep && (self.pulses > 0 || !self.high) && self.pulses < 27 {
                    self.pulses += 1;
                    self.high = self.pulses > 24 || self.word >> (24 - self.pulses) & 1 != 0;
                }
            } else if self.asleep {
                self.asleep = false;
                self.restart(context);
            }
        }
        self.drive(context);
    }

    fn convert(&mut self, context: &mut Context) {
        // A timer of before a restart or a sleep.
        if context.t < self.due || !self.powered || self.asleep {
            return;
        }
        // In the middle of a read the old sample stays.
        if self.pulses == 0 || self.pulses >= 24 {
            let gain = match self.pulses {
                25 => 128,
                26 => 32,
                27 => 64,
                _ => self.gain,
            };
            self.pulses = 0;
            if gain != self.gain {
                self.gain = gain;
                self.high = true;
                self.schedule(context, SETTLE);
                return self.drive(context);
            }
            self.word = self.sample();
            self.high = false;
        }
        self.schedule(context, SAMPLE);
        self.drive(context);
    }
}

impl Device for Hx711 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        self.clock = build.pin("SCK|PD_SCK");
        let data = build.pin("DT|DOUT");
        build.power(self.supply, self.ground, 2.6, 5.5, "HX711 data sheet".into());
        self.output = PushPull::new(build, data, self.supply);
        build.timer(CONVERT, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            SLEEP => {
                if self.clock_high && context.t - self.rose >= OFF_AFTER {
                    self.asleep = true;
                    self.drive(context);
                }
            }
            _ => {
                self.look(context);
                self.convert(context);
            }
        }
    }

    /// `load` puts this many kilograms on the cell.
    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("load", Some(kilograms)) if kilograms.is_finite() => {
                self.load = kilograms.clamp(0.0, self.most);
                Ok(())
            }
            _ => Err(format!("understands load with a number, not {name:?}")),
        }
    }

    fn controls(&self) -> Vec<Control> {
        vec![Control::new("load", "weight", (0.0, self.most), 0.01, "kg", self.load)]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "scale", "load": self.load, "gain": self.gain })
    }
}
