//! Heaters and the thermistors that feel their warmth.

use super::{Spec, boxed, value};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};

pub(super) fn make(spec: &Spec, part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "heater" => boxed(Heater::new(spec)),
        "ntc" => {
            let resistance = spec
                .opt("value")
                .or_else(|| {
                    part.field(&["Resistance"])
                        .and_then(|text| value(text).map(|number| number.0))
                })
                .or_else(|| value(&part.value).map(|number| number.0));
            match resistance {
                Some(ohms) if ohms > 0.0 => boxed(Thermistor {
                    ohms_at_25: ohms,
                    beta: spec.num("beta", 3950.0),
                    temperature: spec.num("temp", 25.0),
                    element: 0,
                }),
                _ => Some(Err(format!(
                    "the resistance at 25 C is not readable from {:?}",
                    part.value
                ))),
            }
        }
        _ => None,
    }
}

/// The temperature is followed this closely.
const TICK: Ps = 20 * MS;

/// Heating cartridge or bed: electric power against heat capacity and loss.
/// Its sensor is another part, named by `warms`; several are joined by `+`.
struct Heater {
    spec: Spec,
    pins: (NodeId, NodeId),
    element: ElId,
    ohms: f64,
    /// Power since the voltage last changed, and the energy up to then.
    power: f64,
    since: Ps,
    joules: f64,
    watts: f64,
    temperature: f64,
    room: f64,
    /// 0 to 1: how hard a fan blows on it.
    fan: f64,
    /// What the sensor feels, a little behind.
    near: f64,
    told: f64,
    loose: bool,
    too_hot: bool,
}

impl Heater {
    fn new(spec: &Spec) -> Self {
        let (volts, watts) = (spec.num("v", 24.0), spec.num("w", 40.0));
        let room = spec.num("room", 25.0);
        Self {
            spec: spec.clone(),
            pins: (0, 0),
            element: 0,
            ohms: spec.num("ohm", volts * volts / watts),
            power: 0.0,
            since: 0,
            joules: 0.0,
            watts: 0.0,
            temperature: room,
            room,
            fan: 0.0,
            near: room,
            told: f64::MIN,
            loose: false,
            too_hot: false,
        }
    }

    /// The voltage is constant between two changes, so the energy is exact, also with PWM.
    fn meter(&mut self, context: &Context) {
        self.joules += self.power * (context.t - self.since) as f64 * 1e-12;
        self.since = context.t;
        let volts = context.volts(self.pins.0) - context.volts(self.pins.1);
        self.power = volts * volts / self.ohms;
    }
}

impl Device for Heater {
    fn build(&mut self, build: &mut Build) {
        self.pins = (build.pin("+|1|A"), build.pin("-|2|B"));
        self.element = build.add(ElementDef::Resistor {
            a: self.pins.0,
            b: self.pins.1,
            ohms: self.ohms,
        });
        let rated = (self.spec.num("w", 40.0) / self.ohms).sqrt();
        build.limit(
            self.element,
            "heater",
            Limit {
                // Half more power than rated.
                amps: rated * 1.5f64.sqrt(),
                source: self.spec.source.clone(),
                ..Limit::default()
            },
        );
        build.timer(0, TICK);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.meter(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.meter(context);
        let seconds = TICK as f64 * 1e-12;
        self.watts = std::mem::take(&mut self.joules) / seconds;
        // A small fan at full speed nearly doubles what a hot end loses.
        let loss = self.spec.num("loss", 0.12) * (1.0 + 0.8 * self.fan);
        self.temperature += (self.watts - loss * (self.temperature - self.room)) / self.spec.num("heat", 9.0) * seconds;
        self.near += (self.temperature - self.near) * (seconds / self.spec.num("lag", 1.5)).min(1.0);
        // A sensor that has fallen out feels the room.
        let felt = if self.loose { self.room } else { self.near };
        if (felt - self.told).abs() > 0.02 {
            self.told = felt;
            for sensor in self.spec.text("warms", "").split('+').filter(|part| !part.is_empty()) {
                context.tell(sensor, "temp", json!(felt));
            }
        }
        let max = self.spec.num("max", 300.0);
        if self.temperature > max && !self.too_hot {
            self.too_hot = true;
            context.note(
                Severity::Error,
                "heater-too-hot",
                format!(
                    "the heater reached {:.0} C, its parts stand {max:.0} C",
                    self.temperature
                ),
            );
        } else if self.temperature < max - 20.0 {
            self.too_hot = false;
        }
        context.timer(0, TICK);
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("temp", Some(temperature)) => (self.temperature, self.near) = (temperature, temperature),
            ("room", Some(temperature)) => self.room = temperature,
            ("fan", Some(share)) => self.fan = share.clamp(0.0, 1.0),
            // The thermistor slips out of the block, or is put back.
            ("loose", _) => self.loose = value != &json!(false),
            _ => return Err(format!("understands temp, room, fan and loose, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "heater",
            "temp": self.temperature,
            "watts": self.watts,
            "amps": seen.amps(self.element),
        })
    }
}

/// Resistance falls with temperature by the beta equation.
struct Thermistor {
    ohms_at_25: f64,
    beta: f64,
    temperature: f64,
    element: ElId,
}

impl Thermistor {
    fn ohms(&self) -> f64 {
        self.ohms_at_25 * (self.beta * (1.0 / (self.temperature + 273.15) - 1.0 / 298.15)).exp()
    }
}

impl Device for Thermistor {
    fn build(&mut self, build: &mut Build) {
        let (a, b) = (build.pin("1|A"), build.pin("2|B"));
        self.element = build.add(ElementDef::Resistor {
            a,
            b,
            ohms: self.ohms(),
        });
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("temp", Some(temperature)) if temperature > -273.0 => self.temperature = temperature,
            _ => return Err(format!("understands temp in degrees C, not {name:?}")),
        }
        context.resistance(self.element, self.ohms());
        Ok(())
    }

    /// The range is a choice: what common NTC thermistors are rated for.
    fn controls(&self) -> Vec<Control> {
        vec![Control::new(
            "temp",
            "temperature",
            (-40.0, 125.0),
            0.1,
            "°C",
            self.temperature,
        )]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "ntc", "temp": self.temperature, "ohm": self.ohms() })
    }
}
