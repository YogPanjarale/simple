//! Passive parts, junctions, contacts and networked voltage sources.

use super::{Spec, boxed, value, with_unit};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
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
            // `2000mAh` beside the part. A cell with a capacity gets its voltage from its charge.
            let capacity = || value(part.field(&["Capacity"])?).map(|ampere_hours| ampere_hours.0 * 1000.0);
            let capacity = spec.opt("mah").or_else(capacity).filter(|_| spec.kind == "battery");
            match volts.or(capacity.map(|_| 3.7)) {
                Some(volts) if volts.is_finite() => {
                    let cell = match capacity {
                        Some(mah) if mah.is_finite() && mah > 0.0 => {
                            let soc = spec.num("soc", 0.8);
                            Some(Cell {
                                mah,
                                soc: if soc > 1.5 { soc / 100.0 } else { soc },
                                at: 0,
                                told: [false; 2],
                            })
                        }
                        Some(_) => return bad("the capacity"),
                        _ => None,
                    };
                    boxed(Source {
                        kind: spec.kind.clone(),
                        volts,
                        ohms: spec.num("r", spec.num("esr", if spec.kind == "battery" { 0.15 } else { 1e-3 })),
                        on: spec.text("plugged", "1") != "0",
                        source: 0,
                        series: 0,
                        cell,
                    })
                }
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
        // The same material as blue.
        ("cyan", 3.1),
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
    // Nobody named a rating: say where the number comes from.
    if spec.opt("i").is_none() && with_unit(rating, 'A').is_none() {
        fitted.source = "usual for a small LED".into();
    }
    Ok((fitted, Led { color, rated }))
}

impl Device for Junction {
    fn build(&mut self, build: &mut Build) {
        let (anode, cathode) = (build.pin("A|2"), build.pin("K|C|1"));
        let (mut saturation, mut emission, mut series) = fit(&self.spec.points("f"), 1.8);
        // Given as such, for instance by a SPICE model.
        if let Some(amps) = self.spec.opt("is") {
            (saturation, emission, series) = (amps, self.spec.num("n", 1.0), self.spec.num("rs", 0.0));
        }
        let zener = self.spec.opt("bv").map(|volts| (volts, self.spec.num("ibv", 1e-3)));
        let reverse = self.spec.num("vr", if self.led.is_some() { 0.0 } else { 100.0 });
        self.element = build.add(ElementDef::Diode {
            anode,
            cathode,
            model: Diode {
                saturation,
                emission,
                series: if self.led.is_some() { series } else { series.max(1e-3) },
                breakdown: zener.or((self.led.is_none() && reverse > 0.0).then_some((reverse * 1.2, 1e-3))),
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

/// The node behind a pin: the pin itself, or one behind the resistance that the rule gives it.
fn behind(build: &mut Build, spec: &Spec, pin: &str, ohms: &str) -> NodeId {
    let outside = build.pin(pin);
    match spec.opt(ohms).filter(|ohms| *ohms > 0.0) {
        Some(ohms) => {
            let inside = build.fresh();
            build.add(ElementDef::Resistor {
                a: outside,
                b: inside,
                ohms,
            });
            inside
        }
        None => outside,
    }
}

struct BipolarPart {
    spec: Spec,
}

impl Device for BipolarPart {
    fn build(&mut self, build: &mut Build) {
        let pins = [("C|3", "rc"), ("B|1", "rb"), ("E|2", "re")];
        let [collector, base, emitter] = pins.map(|(pin, ohms)| behind(build, &self.spec, pin, ohms));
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
                reverse_gain: self.spec.num("br", 3.0),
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
        let drain = behind(build, &self.spec, "D|3", "rd");
        let gate = build.pin("G|1");
        let source = behind(build, &self.spec, "S|2", "rs");
        let threshold = self.spec.num("vt", 1.5);
        let (on_resistance, gate_volts) = self.spec.points("rds").first().copied().unwrap_or((0.05, 4.5));
        let (mut saturation, mut emission, mut series) = fit(&[(0.55, 3e-4), (0.65, 3e-3), (0.95, 0.3)], 1.3);
        if let Some(amps) = self.spec.opt("bis") {
            (saturation, emission, series) = (amps, self.spec.num("bn", 1.0), self.spec.num("brs", 0.0));
        }
        let of_resistance = || 1.0 / (on_resistance * (gate_volts - threshold).abs().max(0.1));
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
                transconductance: self.spec.opt("kp").unwrap_or_else(of_resistance),
                modulation: self
                    .spec
                    .num("lambda", if self.spec.opt("kp").is_some() { 0.0 } else { 0.01 }),
                body: Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: self.spec.opt("bbv").map(|volts| (volts, self.spec.num("bibv", 1e-3))),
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

    fn controls(&self) -> Vec<Control> {
        vec![Control::new("turn", "position", (0.0, 1.0), 0.01, "", self.at)]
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

/// Open-circuit voltage of an NMC/graphite cell in 5% charge steps.
/// Chen et al.'s LG M50 measurements, parameter set `Chen2020`; the final
/// point is the 4.2 V charge voltage used by that reference model.
const CELL_OCV: [f64; 21] = [
    2.5, 3.107, 3.292, 3.431, 3.484, 3.526, 3.578, 3.626, 3.664, 3.702, 3.746, 3.793, 3.835, 3.882, 3.941, 3.987,
    4.034, 4.076, 4.095, 4.114, 4.2,
];

fn cell_ocv(soc: f64) -> f64 {
    if soc >= 1.0 {
        return 4.2 + (soc - 1.0) * 8.0;
    }
    if soc <= 0.0 {
        return (2.5 + soc * 60.0).max(0.0);
    }
    let position = soc * 20.0;
    let index = (position as usize).min(19);
    CELL_OCV[index] + (CELL_OCV[index + 1] - CELL_OCV[index]) * (position - index as f64)
}

struct Cell {
    mah: f64,
    soc: f64,
    at: Ps,
    /// Damage that has been reported: charged too far, discharged too far.
    told: [bool; 2],
}

impl Cell {
    fn check(&mut self, context: &mut Context, at_pins: f64) {
        // IEC 62133: 4.20 V +/- 50 mV at the end of the charge.
        if at_pins > 4.25 && self.soc > 0.98 && !std::mem::replace(&mut self.told[0], true) {
            context.note(
                Severity::Error,
                "cell-overcharge",
                format!("the cell is charged to {at_pins:.2} V, a lithium-ion cell stands 4.25 V; IEC 62133"),
            );
        }
        let rest = cell_ocv(self.soc);
        if rest < 2.45 && !std::mem::replace(&mut self.told[1], true) {
            context.note(
                Severity::Error,
                "cell-deep-discharge",
                format!(
                    "the cell is discharged to {rest:.2} V; below 2.5 V, the lower limit of the cell, its copper dissolves and it is no longer safe to charge"
                ),
            );
        }
    }
}

struct Source {
    kind: String,
    volts: f64,
    ohms: f64,
    on: bool,
    source: ElId,
    series: ElId,
    cell: Option<Cell>,
}

impl Source {
    fn ohms(&self) -> f64 {
        // The last tenth of a cell's charge comes through a growing resistance.
        let empty = self
            .cell
            .as_ref()
            .map_or(0.0, |cell| 2.0 * (-cell.soc.max(0.0) / 0.05).exp());
        if self.on { self.ohms * (1.0 + empty) } else { OPEN }
    }
}

impl Device for Source {
    fn build(&mut self, build: &mut Build) {
        let (plus, minus) = (build.pin("+|VBUS|1"), build.pin("-|GND|2"));
        let internal = build.fresh();
        if let Some(cell) = &self.cell {
            self.volts = cell_ocv(cell.soc);
            build.timer(0, 10 * MS);
        }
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

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let ohms = self.ohms();
        let Some(cell) = &mut self.cell else {
            return;
        };
        let elapsed = (context.t - cell.at) as f64 * 1e-12;
        cell.at = context.t;
        let amps = context.amps(self.series);
        cell.soc -= amps * elapsed / (cell.mah * 3.6);
        self.volts = cell_ocv(cell.soc);
        // Nothing flows through a cell that is taken out.
        let drop = if self.on { amps * ohms } else { 0.0 };
        cell.check(context, self.volts - drop);
        context.resistance(self.series, self.ohms());
        context.voltage(self.source, self.volts);
        context.timer(0, 10 * MS);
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
            "soc" => {
                let cell = self.cell.as_mut().ok_or("soc needs a battery with a capacity")?;
                let soc = value.as_f64().ok_or("soc needs a number")?;
                cell.soc = if soc > 1.5 { soc / 100.0 } else { soc };
                self.volts = cell_ocv(cell.soc);
                context.voltage(self.source, self.volts);
                context.resistance(self.series, self.ohms());
            }
            _ => return Err(format!("understands plug, unplug, soc and volts, not {name:?}")),
        }
        Ok(())
    }

    /// Only a cell with a capacity has a charge. As a share: `soc` reads more than 1.5 as percent.
    fn controls(&self) -> Vec<Control> {
        let charge = |cell: &Cell| Control::new("soc", "charge", (0.0, 1.0), 0.01, "of full", cell.soc);
        self.cell.iter().map(charge).collect()
    }

    fn state(&self, seen: &Seen) -> Value {
        let mut state = json!({
            "kind": self.kind,
            "volts": self.volts,
            "on": self.on,
            "amps": seen.amps(self.series),
        });
        if let Some(cell) = &self.cell {
            state["soc"] = json!(cell.soc);
            state["mah"] = json!(cell.soc * cell.mah);
        }
        state
    }
}
