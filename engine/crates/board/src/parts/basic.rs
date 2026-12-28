//! Passive parts, junctions, contacts and networked voltage sources.

use super::{Spec, boxed, value, with_unit};
use crate::design::Part;
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::time::{MS, Ps};
use solver::{Bipolar, Diode, Mosfet, Polarity};

pub(super) const OPEN: f64 = f64::INFINITY;

fn number(spec: &Spec, part: &Part, fields: &[&str]) -> Option<f64> {
    spec.opt("value")
        .or_else(|| part.field(fields).and_then(|text| value(text).map(|number| number.0)))
        .or_else(|| value(&part.value).map(|number| number.0))
}

pub(super) fn make(spec: &Spec, part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    let bad = |what: &str| Some(Err(format!("{what} is not readable from {:?}", part.value)));
    match spec.kind.as_str() {
        "resistor" => match number(spec, part, &["Sim.R", "Resistance"]) {
            Some(ohms) if ohms.is_finite() && ohms > 0.0 => boxed(Passive {
                element: 0,
                kind: PassiveKind::Resistor(ohms),
            }),
            _ => bad("the resistance"),
        },
        "capacitor" => match number(spec, part, &["Sim.C", "Capacitance"]) {
            Some(farads) if farads.is_finite() && farads > 0.0 && farads < 1.0 => boxed(Passive {
                element: 0,
                kind: PassiveKind::Capacitor(farads),
            }),
            _ => bad("the capacitance"),
        },
        "inductor" => match number(spec, part, &["Sim.L", "Inductance"]) {
            Some(henries) if henries.is_finite() && henries > 0.0 && henries < 10.0 => boxed(Passive {
                element: 0,
                kind: PassiveKind::Coil(henries),
            }),
            _ => bad("the inductance"),
        },
        "diode" => boxed(Junction {
            spec: spec.clone(),
            led: None,
            element: 0,
        }),
        "led" => Some(led(spec, part).map(|led| {
            Box::new(Junction {
                spec: led.0,
                led: Some(led.1),
                element: 0,
            }) as Box<dyn Device>
        })),
        "bjt" => boxed(BipolarPart { spec: spec.clone() }),
        "mos" => boxed(MosfetPart { spec: spec.clone() }),
        "pot" => match number(spec, part, &["Resistance"]) {
            Some(ohms) if ohms > 0.0 => boxed(Potentiometer {
                ohms,
                at: spec.num("at", 0.5).clamp(0.0, 1.0),
                elements: [0; 2],
            }),
            _ => bad("the resistance"),
        },
        "button" => boxed(Contact::new(spec, part, false)),
        "switch" => boxed(Contact::new(spec, part, true)),
        "battery" | "source" => {
            let volts = spec
                .opt("v")
                .or_else(|| {
                    part.field(&["Voltage", "Sim.V", "Rating"])
                        .and_then(|text| with_unit(text, 'V').or_else(|| value(text).map(|number| number.0)))
                })
                .or_else(|| with_unit(&part.value, 'V'));
            match volts {
                Some(volts) if volts.is_finite() => boxed(Source {
                    kind: spec.kind.clone(),
                    volts,
                    ohms: spec.num("r", if spec.kind == "battery" { 0.15 } else { 1e-3 }),
                    on: spec.text("plugged", "1") != "0",
                    source: 0,
                    series: 0,
                }),
                _ => bad("the voltage"),
            }
        }
        _ => None,
    }
}

enum PassiveKind {
    Resistor(f64),
    Capacitor(f64),
    Coil(f64),
}

struct Passive {
    kind: PassiveKind,
    element: ElId,
}

impl Device for Passive {
    fn build(&mut self, build: &mut Build) {
        let (a, b) = (build.pin("1|A|+"), build.pin("2|B|-"));
        self.element = build.add(match self.kind {
            PassiveKind::Resistor(ohms) => ElementDef::Resistor { a, b, ohms },
            PassiveKind::Capacitor(farads) => ElementDef::Capacitor { a, b, farads },
            PassiveKind::Coil(henries) => ElementDef::Coil { a, b, henries },
        });
        if let PassiveKind::Capacitor(_) = self.kind {
            let part = build.part();
            let text = format!(
                "{} {}",
                part.value,
                part.field(&["Rating", "Dielectric", "Description"]).unwrap_or("")
            );
            let volts = part
                .field(&["Voltage"])
                .and_then(|text| with_unit(text, 'V'))
                .or_else(|| with_unit(&text, 'V'))
                .unwrap_or(0.0);
            build.limit(
                self.element,
                "capacitor",
                Limit {
                    volts,
                    source: "voltage rating of the capacitor".into(),
                    ..Limit::default()
                },
            );
        }
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({ "amps": seen.amps(self.element) })
    }

    fn passive(&self) -> bool {
        true
    }
}

const THERMAL_VOLTAGE: f64 = 1.380649e-23 / 1.602176634e-19 * 300.15;

/// Fits the diode equation to datasheet forward-voltage/current points.
pub fn fit(points: &[(f64, f64)], guess: f64) -> (f64, f64, f64) {
    match points {
        [] => (1e-9, 1.8, 0.05),
        [(volts, amps)] => (amps / (volts / (guess * THERMAL_VOLTAGE)).exp(), guess, 0.0),
        _ => {
            let (v1, i1) = points[0];
            let (v2, i2) = points[points.len() / 2];
            let (v3, i3) = points[points.len() - 1];
            let (mut emission, mut series) = ((v3 - v1) / (THERMAL_VOLTAGE * (i3 / i1).ln()), 0.0);
            if points.len() > 2 {
                let (a, b, c) = ((i2 / i1).ln() * THERMAL_VOLTAGE, i2 - i1, v2 - v1);
                let (d, e, f) = ((i3 / i1).ln() * THERMAL_VOLTAGE, i3 - i1, v3 - v1);
                let determinant = a * e - b * d;
                let (x, y) = ((c * e - b * f) / determinant, (a * f - c * d) / determinant);
                if x > 0.5 && y >= 0.0 {
                    (emission, series) = (x, y);
                }
            }
            let saturation = i1 / ((v1 - series * i1) / (emission * THERMAL_VOLTAGE)).exp();
            (saturation, emission, series)
        }
    }
}

struct Led {
    color: String,
    rated: f64,
}

struct Junction {
    spec: Spec,
    led: Option<Led>,
    element: ElId,
}

fn led(spec: &Spec, part: &Part) -> Result<(Spec, Led), String> {
    let text = format!(
        "{} {} {}",
        spec.text("color", ""),
        part.field(&["Color", "Colour"]).unwrap_or(""),
        part.value
    )
    .to_lowercase();
    // Typical forward voltage at 20 mA by the emitting material.
    let table = [
        ("infrared", 1.25),
        ("ir", 1.25),
        ("red", 2.0),
        ("orange", 2.05),
        ("amber", 2.05),
        ("yellow", 2.05),
        ("green", 2.2),
        ("blue", 3.1),
        ("white", 3.0),
        ("pink", 3.0),
        ("uv", 3.4),
    ];
    let words: Vec<_> = text.split(|character: char| !character.is_ascii_alphabetic()).collect();
    let hit = table.iter().find(|entry| words.contains(&entry.0));
    let rating = part.field(&["Rating"]).unwrap_or("");
    let explicit = spec.opt("vf").or_else(|| with_unit(rating, 'V'));
    let rated = spec.opt("i").or_else(|| with_unit(rating, 'A')).unwrap_or(0.02);
    let volts = explicit.or(hit.map(|entry| entry.1)).unwrap_or(2.0);
    let color = hit.map_or("red", |entry| entry.0).to_string();
    let current = if explicit.is_some() { rated } else { 0.02 };
    let drop = if volts > 2.6 { 0.30 } else { 0.18 };
    let mut fitted = spec.clone();
    if !fitted.params.contains_key("f") {
        fitted.params.insert(
            "f".into(),
            format!(
                "{}@{},{}@{},{}@{}",
                volts - 1.7 * drop,
                current * 1e-2,
                volts - drop,
                current * 0.1,
                volts,
                current
            ),
        );
    }
    fitted.params.insert("i".into(), rated.to_string());
    Ok((fitted, Led { color, rated }))
}

impl Device for Junction {
    fn build(&mut self, build: &mut Build) {
        let (anode, cathode) = (build.pin("A|2"), build.pin("K|C|1"));
        let (saturation, emission, series) = fit(&self.spec.points("f"), 1.8);
        let reverse = self.spec.num("vr", if self.led.is_some() { 0.0 } else { 100.0 });
        self.element = build.add(ElementDef::Diode {
            anode,
            cathode,
            model: Diode {
                saturation,
                emission,
                series: if self.led.is_some() { series } else { series.max(1e-3) },
                breakdown: (self.led.is_none() && reverse > 0.0).then_some((reverse * 1.2, 1e-3)),
            },
        });
        build.limit(
            self.element,
            if self.led.is_some() { "LED" } else { "diode" },
            Limit {
                amps: self.spec.num("i", 0.0),
                volts: if self.led.is_some() { 5.0 } else { reverse },
                reverse: true,
                source: if self.spec.source.is_empty() {
                    "rating of the LED".into()
                } else {
                    self.spec.source.clone()
                },
            },
        );
    }

    fn state(&self, seen: &Seen) -> Value {
        let amps = seen.amps(self.element);
        match &self.led {
            Some(led) => json!({
                "kind": "led",
                "color": led.color,
                "amps": amps,
                "light": (amps / led.rated).clamp(0.0, 1.0),
            }),
            None => json!({ "amps": amps }),
        }
    }

    fn passive(&self) -> bool {
        self.led.is_none()
    }
}

struct BipolarPart {
    spec: Spec,
}

impl Device for BipolarPart {
    fn build(&mut self, build: &mut Build) {
        let (collector, base, emitter) = (build.pin("C|3"), build.pin("B|1"), build.pin("E|2"));
        build.add(ElementDef::Bipolar {
            collector,
            base,
            emitter,
            model: Bipolar {
                polarity: if self.spec.text("type", "npn") == "pnp" {
                    Polarity::P
                } else {
                    Polarity::N
                },
                saturation: self.spec.num("is", 1e-14),
                forward_gain: self.spec.num("bf", 200.0),
                reverse_gain: 3.0,
                early: self.spec.num("vaf", 80.0),
                knee: self.spec.num("ikf", 0.1),
            },
        });
    }

    fn passive(&self) -> bool {
        true
    }
}

struct MosfetPart {
    spec: Spec,
}

impl Device for MosfetPart {
    fn build(&mut self, build: &mut Build) {
        let (drain, gate, source) = (build.pin("D|3"), build.pin("G|1"), build.pin("S|2"));
        let threshold = self.spec.num("vt", 1.5);
        let (on_resistance, gate_volts) = self.spec.points("rds").first().copied().unwrap_or((0.05, 4.5));
        let (saturation, emission, series) = fit(&[(0.55, 3e-4), (0.65, 3e-3), (0.95, 0.3)], 1.3);
        build.add(ElementDef::Mosfet {
            drain,
            gate,
            source,
            model: Mosfet {
                polarity: if self.spec.text("type", "n") == "p" {
                    Polarity::P
                } else {
                    Polarity::N
                },
                threshold,
                transconductance: 1.0 / (on_resistance * (gate_volts - threshold).abs().max(0.1)),
                modulation: 0.01,
                body: Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: None,
                },
            },
        });
    }

    fn passive(&self) -> bool {
        true
    }
}

struct Potentiometer {
    ohms: f64,
    at: f64,
    elements: [ElId; 2],
}

impl Potentiometer {
    fn set(&self, context: &mut Context) {
        context.resistance(self.elements[0], (self.ohms * self.at).max(1e-3));
        context.resistance(self.elements[1], (self.ohms * (1.0 - self.at)).max(1e-3));
    }
}

impl Device for Potentiometer {
    fn build(&mut self, build: &mut Build) {
        let (end, wiper, other) = (build.pin("1"), build.pin("2"), build.pin("3"));
        self.elements[0] = build.add(ElementDef::Resistor {
            a: wiper,
            b: end,
            ohms: (self.ohms * self.at).max(1e-3),
        });
        self.elements[1] = build.add(ElementDef::Resistor {
            a: other,
            b: wiper,
            ohms: (self.ohms * (1.0 - self.at)).max(1e-3),
        });
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("turn" | "set", Some(at)) => self.at = at.clamp(0.0, 1.0),
            _ => return Err(format!("understands `turn` with 0 to 1, not {name:?}")),
        }
        self.set(context);
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": "pot", "at": self.at })
    }
}

struct Contact {
    closed: bool,
    latching: bool,
    bounce: Ps,
    steps: u32,
    seed: u64,
    element: ElId,
}

impl Contact {
    fn new(spec: &Spec, part: &Part, latching: bool) -> Self {
        let closed = latching && spec.num("closed", 0.0) != 0.0;
        Self {
            closed,
            latching,
            bounce: (spec.num("bounce", 1.5e-3) * 1e12) as Ps,
            steps: 0,
            seed: part
                .id
                .bytes()
                .fold(1, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte as u64)),
            element: 0,
        }
    }

    fn ohms(closed: bool) -> f64 {
        if closed { 0.05 } else { OPEN }
    }

    fn go(&mut self, context: &mut Context, closed: bool) {
        if self.closed == closed {
            return;
        }
        self.closed = closed;
        context.resistance(self.element, Self::ohms(closed));
        self.steps = if self.bounce == 0 { 0 } else { 6 };
        if self.steps > 0 {
            context.timer(0, self.wait());
        }
    }

    fn wait(&mut self) -> Ps {
        self.seed = self
            .seed
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        self.bounce / 12 + (self.seed >> 33) % (self.bounce / 6).max(1)
    }
}

impl Device for Contact {
    fn build(&mut self, build: &mut Build) {
        let (a, b) = if self.latching {
            (build.pin("2|B|C"), build.pin("1|A"))
        } else {
            (build.pin("1|A"), build.pin("2|B"))
        };
        self.element = build.add(ElementDef::Resistor {
            a,
            b,
            ohms: Self::ohms(self.closed),
        });
        if self.latching {
            build.timer(1, MS);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == 1 || self.steps == 0 {
            return;
        }
        self.steps -= 1;
        let closed = self.closed ^ (self.steps % 2 == 1);
        context.resistance(self.element, Self::ohms(closed));
        if self.steps > 0 {
            context.timer(0, self.wait());
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "press" | "close" | "on" => self.go(context, true),
            "release" | "open" | "off" => self.go(context, false),
            "set" => self.go(
                context,
                value
                    .as_bool()
                    .unwrap_or(value.as_f64().is_some_and(|number| number != 0.0)),
            ),
            _ => return Err(format!("understands press, release and set, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({ "kind": if self.latching { "switch" } else { "button" }, "closed": self.closed })
    }
}

struct Source {
    kind: String,
    volts: f64,
    ohms: f64,
    on: bool,
    source: ElId,
    series: ElId,
}

impl Source {
    fn ohms(&self) -> f64 {
        if self.on { self.ohms } else { OPEN }
    }
}

impl Device for Source {
    fn build(&mut self, build: &mut Build) {
        let (plus, minus) = (build.pin("+|1"), build.pin("-|2"));
        let internal = build.fresh();
        self.source = build.add(ElementDef::Voltage {
            plus: internal,
            minus,
            volts: self.volts,
        });
        self.series = build.add(ElementDef::Resistor {
            a: internal,
            b: plus,
            ohms: self.ohms(),
        });
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "plug" | "unplug" | "on" | "off" => {
                self.on = matches!(name, "plug" | "on");
                context.resistance(self.series, self.ohms());
            }
            "volts" => {
                self.volts = value.as_f64().ok_or("volts needs a number")?;
                context.voltage(self.source, self.volts);
            }
            _ => return Err(format!("understands plug, unplug and volts, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": self.kind,
            "volts": self.volts,
            "on": self.on,
            "amps": seen.amps(self.series),
        })
    }
}
