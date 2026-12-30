//! The sensor modules of a breadboard kit: gas, flame, sound and heartbeat.

use super::{Spec, boxed};
use crate::bus::PushPull;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    let what = match spec.kind.as_str() {
        "gas" => What::Gas,
        "level" => What::Level,
        "heartbeat" => return boxed(Beat::new(spec)),
        _ => return None,
    };
    boxed(Compared {
        value: match what {
            What::Gas => spec.num("ppm", 400.0),
            What::Level => spec.num("level", 0.0),
        },
        threshold: spec.num("threshold", if what == What::Gas { 4.4 } else { 2.5 }),
        what,
        top: 0,
        bottom: 0,
        supply: 0,
        ground: 0,
        analog: 0,
        output: PushPull::default(),
        seen: None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    /// An MQ-2 between the supply and the analog pin.
    Gas,
    /// Anything whose module puts out a part of the supply: flame and sound.
    Level,
}

/// MQ-2 data sheet: the heater has 31 ohm. The curve of the sensing resistance against the gas
/// (LPG) falls from 1.6 R0 at 200 ppm to 0.26 R0 at 10000 ppm, a slope of 0.46 on logarithmic
/// paper. How large R0 is against the load resistor is not fixed by any source: 10 k of each
/// at 1000 ppm.
const HEATER_OHMS: f64 = 31.0;
const LOAD_OHMS: f64 = 10e3;
const SLOPE: f64 = 0.46;

/// Analog output against a comparator: the digital pin goes low once the analog one is higher
/// than the threshold, as Wokwi's page of the gas sensor says.
struct Compared {
    what: What,
    /// ppm of the gas, or percent of the supply.
    value: f64,
    threshold: f64,
    top: ElId,
    bottom: ElId,
    supply: NodeId,
    ground: NodeId,
    analog: NodeId,
    output: PushPull,
    seen: Option<bool>,
}

impl Compared {
    /// Resistances from the supply to the analog pin and from there to ground.
    fn ohms(&self) -> [f64; 2] {
        match self.what {
            What::Gas => [LOAD_OHMS * (self.value.max(0.1) / 1000.0).powf(-SLOPE), LOAD_OHMS],
            What::Level => {
                let part = (self.value / 100.0).clamp(1e-4, 1.0 - 1e-4);
                [LOAD_OHMS * (1.0 - part), LOAD_OHMS * part]
            }
        }
    }

    fn compare(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        let powered = context.volts(self.supply) - ground > 2.0;
        // A little more to go than to come, so that it does not flutter at the threshold.
        let gap = if self.seen == Some(true) { -0.01 } else { 0.01 };
        let above = context.volts(self.analog) - ground > self.threshold + gap;
        let seen = powered.then_some(above);
        if seen != self.seen {
            self.seen = seen;
            self.output.drive(context, seen.map(|above| !above));
        }
    }
}

impl Device for Compared {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        self.analog = build.pin("AOUT");
        let digital = build.pin("DOUT");
        // The comparator is an LM393: 2 to 36 V. The MQ-2 wants 5 V.
        build.power(self.supply, self.ground, 2.0, 36.0, "LM393 data sheet".into());
        if self.what == What::Gas {
            build.add(ElementDef::Resistor {
                a: self.supply,
                b: self.ground,
                ohms: HEATER_OHMS,
            });
        }
        let [top, bottom] = self.ohms();
        self.top = build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.analog,
            ohms: top,
        });
        self.bottom = build.add(ElementDef::Resistor {
            a: self.analog,
            b: self.ground,
            ohms: bottom,
        });
        self.output = PushPull::new(build, digital, self.supply);
        build.timer(0, 0);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.compare(context);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.compare(context);
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        let wanted = if self.what == What::Gas { "ppm" } else { "level" };
        match value.as_f64() {
            Some(value) if name == wanted && value >= 0.0 => self.value = value,
            _ => return Err(format!("understands {wanted}, not {name:?}")),
        }
        let [top, bottom] = self.ohms();
        context.resistance(self.top, top);
        context.resistance(self.bottom, bottom);
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        let detected = self.seen == Some(true);
        match self.what {
            What::Gas => json!({ "kind": "gas", "ppm": self.value, "detected": detected }),
            What::Level => json!({ "kind": "level", "level": self.value, "detected": detected }),
        }
    }
}

/// A heartbeat module: a pulse on OUT for every beat. No page says how Wokwi's one behaves;
/// 100 ms high is our own choice.
struct Beat {
    bpm: f64,
    supply: NodeId,
    ground: NodeId,
    output: PushPull,
    high: bool,
}

const PULSE: Ps = 100 * MS;

impl Beat {
    fn new(spec: &Spec) -> Self {
        Self {
            bpm: spec.num("bpm", 70.0),
            supply: 0,
            ground: 0,
            output: PushPull::default(),
            high: false,
        }
    }

    /// From one beat to the next.
    fn period(&self) -> Ps {
        (60e12 / self.bpm.clamp(1.0, 300.0)) as Ps
    }
}

impl Device for Beat {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VCC");
        self.ground = build.pin("GND");
        let out = build.pin("OUT");
        build.power(self.supply, self.ground, 3.0, 5.5, "usual pulse sensor modules".into());
        self.output = PushPull::new(build, out, self.supply);
        build.timer(0, 0);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let powered = context.volts(self.supply) - context.volts(self.ground) >= 2.5;
        self.high = !self.high && powered;
        self.output.drive(context, powered.then_some(self.high));
        let wait = if self.high {
            PULSE
        } else if powered {
            self.period().saturating_sub(PULSE).max(PULSE)
        } else {
            // Look again for power.
            10 * MS
        };
        context.timer(0, wait);
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match value.as_f64() {
            // The new rate counts from the next beat on.
            Some(bpm) if name == "bpm" && bpm > 0.0 => self.bpm = bpm,
            _ => return Err(format!("understands bpm, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "heartbeat", "bpm": self.bpm, "high": self.high })
    }
}
