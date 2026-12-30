//! DHT11 and DHT22, temperature and humidity on one wire.

use super::{Spec, boxed};
use crate::bus::OpenDrain;
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps, US};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "dht" => boxed(Dht {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            data: 0,
            output: OpenDrain::default(),
            temp: 25.0,
            humidity: 50.0,
            high: true,
            fell: 0,
            bits: 0,
            step: 0,
        }),
        _ => None,
    }
}

struct Dht {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    data: NodeId,
    output: OpenDrain,
    temp: f64,
    humidity: f64,
    high: bool,
    fell: Ps,
    /// The answer, first bit at bit 39, and how much of it is sent.
    bits: u64,
    step: u32,
}

impl Dht {
    fn small(&self) -> bool {
        self.spec.params.get("type").is_some_and(|kind| kind == "dht11")
    }

    fn answer(&self) -> u64 {
        let (humidity, temp) = if self.small() {
            // Whole numbers only.
            ((self.humidity as u64) << 8, (self.temp.max(0.0) as u64) << 8)
        } else {
            let sign = if self.temp < 0.0 { 0x8000 } else { 0 };
            (
                (self.humidity * 10.0).round() as u64,
                (self.temp.abs() * 10.0).round() as u64 | sign,
            )
        };
        let data = humidity << 16 | temp;
        let sum = (0..4).map(|byte| data >> (8 * byte) & 0xff).sum::<u64>() & 0xff;
        data << 8 | sum
    }
}

impl Device for Dht {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VDD|VCC|1");
        self.data = build.pin("DATA|SDA|IO|OUT|2");
        self.ground = build.pin("GND|4");
        let (min, max) = (self.spec.num("min", 3.3), self.spec.num("max", 5.5));
        build.power(self.supply, self.ground, min, max, self.spec.source.clone());
        self.output = OpenDrain::new(build, self.data);
        // It takes some 50 uA while it waits.
        build.add(ElementDef::Resistor {
            a: self.supply,
            b: self.ground,
            ohms: 100e3,
        });
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node != self.data {
            return;
        }
        let high = context.level(self.data);
        if high == self.high {
            return;
        }
        self.high = high;
        let asked = if self.small() { 18 * MS } else { 800 * US };
        if !high {
            self.fell = context.t;
        // While it answers, and as it lets go at the end, it hears itself.
        } else if self.step == 0
            && context.t - self.fell >= asked
            && context.volts(self.supply) - context.volts(self.ground) >= self.spec.num("works", 3.0)
        {
            self.bits = self.answer();
            self.step = 1;
            context.timer(0, 30 * US);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        // 80 us low and 80 us high, then each bit: 50 us low and 27 or 70 us high.
        let (low, micros) = match self.step {
            1 => (true, 80),
            2 => (false, 80),
            step if step < 83 => {
                let one = self.bits >> (39 - (step - 3) / 2) & 1 != 0;
                match (step % 2 == 1, one) {
                    (true, _) => (true, 50),
                    (false, true) => (false, 70),
                    (false, false) => (false, 27),
                }
            }
            83 => (true, 50),
            _ => {
                self.step = 0;
                self.output.low(context, false);
                return;
            }
        };
        self.output.low(context, low);
        self.step += 1;
        context.timer(0, micros * US);
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("temp", Some(temp)) => self.temp = temp.clamp(-40.0, 80.0),
            ("humidity", Some(humidity)) => self.humidity = humidity.clamp(0.0, 100.0),
            _ => return Err(format!("understands temp and humidity, not {name:?}")),
        }
        Ok(())
    }

    /// DHT22: the limits of `command`. DHT11 (data sheet): 0 to 50 degrees, 20 to 90 %, in whole numbers.
    fn controls(&self) -> Vec<Control> {
        let (temp, humidity, step) = if self.small() {
            ((0.0, 50.0), (20.0, 90.0), 1.0)
        } else {
            ((-40.0, 80.0), (0.0, 100.0), 0.1)
        };
        vec![
            Control::new("temp", "temperature", temp, step, "°C", self.temp),
            Control::new("humidity", "humidity", humidity, step, "%", self.humidity),
        ]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "climate", "temp": self.temp, "humidity": self.humidity })
    }
}
