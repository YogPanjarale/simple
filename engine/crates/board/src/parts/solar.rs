//! A solar cell or panel as one photocurrent and one diode. All four ratings
//! come from the project; none is invented. Temperature is not modelled.
//!
//! An orbit, if set, switches the light off for the eclipse part of each round.
//! There is no half shadow and no change of the angle to the sun.

use super::{Spec, value};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps};
use solver::Diode;

/// The photocurrent is a source of so many times Voc behind a resistance. This
/// is a choice of the solution, not a rating: the diode is fitted so that Isc,
/// the maximum-power point and Voc stay.
const STIFF: f64 = 50.0;
/// k/q times 300.15 K, the temperature the solver takes for its junctions.
const THERMAL: f64 = 1.380649e-23 / 1.602176634e-19 * 300.15;
/// How often the voltage and the orbit are looked at.
const LOOK: u32 = 0;
/// Shortest round of an orbit in simulated time, so that edges stay countable.
const SHORTEST: f64 = 0.01;

#[derive(Clone, Copy)]
struct Orbit {
    /// Seconds of one round.
    period: f64,
    /// Share of the round in shadow, at its end.
    eclipse: f64,
    /// Where in the round it starts, from 0 to 1.
    phase: f64,
    /// Seconds of the orbit that pass in one second of simulated time.
    speed: f64,
    /// Moment at which `phase` holds.
    since: Ps,
}

impl Orbit {
    fn new(period: f64, eclipse: f64, phase: f64, speed: f64) -> Result<Orbit, String> {
        let all = [period, eclipse, phase, speed];
        if all.iter().any(|number| !number.is_finite())
            || period <= 0.0
            || speed <= 0.0
            || !(0.0..=1.0).contains(&eclipse)
            || !(0.0..=1.0).contains(&phase)
            || period / speed < SHORTEST
        {
            return Err(format!(
                "an orbit needs a period in seconds above 0, an eclipse share and a phase from 0 to 1, and a speed above 0 with period / speed of at least {SHORTEST} s"
            ));
        }
        Ok(Orbit {
            period,
            eclipse,
            phase,
            speed,
            since: 0,
        })
    }

    /// Place in the round at `t`, from 0 to 1.
    fn at(&self, t: Ps) -> f64 {
        let seconds = t.saturating_sub(self.since) as f64 * 1e-12;
        (self.phase + seconds * self.speed / self.period).rem_euclid(1.0)
    }

    /// Whether it is in shadow at `t`, and the time until that changes.
    fn shadow(&self, t: Ps) -> (bool, Ps) {
        // A nanosecond ahead, so that rounding cannot leave it just before an edge.
        let place = self.at(t + 1000);
        let dusk = 1.0 - self.eclipse;
        let dark = place >= dusk;
        if self.eclipse <= 0.0 || self.eclipse >= 1.0 {
            return (self.eclipse >= 1.0, NEVER);
        }
        let left = if dark { 1.0 - place } else { dusk - place };
        let wait = (left * self.period / self.speed * 1e12).ceil() as Ps;
        (dark, wait.saturating_add(1000))
    }
}

struct Solar {
    /// Light as set, from 0 to 1.
    sun: f64,
    voc: f64,
    isc: f64,
    ideality: f64,
    saturation: f64,
    orbit: Option<Orbit>,
    dark: bool,
    /// Place in the orbit at the last look.
    place: f64,
    /// Next change between light and shadow.
    edge: Ps,
    source: ElId,
    series: ElId,
    diode: ElId,
    plus: NodeId,
    minus: NodeId,
    backfed: bool,
}

/// The model of a panel, or why the project's settings do not give one.
pub(super) fn make(spec: &Spec, part: &Part) -> Result<Box<dyn Device>, String> {
    let get = |key: &str, field: &str| {
        spec.opt(key)
            .or_else(|| part.field(&[field]).and_then(value).map(|number| number.0))
    };
    let (Some(voc), Some(isc), Some(vmp), Some(imp)) = (
        get("voc", "Voc"),
        get("isc", "Isc"),
        get("vmp", "Vmp"),
        get("imp", "Imp"),
    ) else {
        return Err("solar cell needs the ratings voc, isc, vmp and imp from the project".into());
    };
    if !(voc.is_finite() && voc > vmp && vmp > 0.0 && isc.is_finite() && isc > imp && imp > 0.0) {
        return Err("solar cell ratings must satisfy voc > vmp > 0 and isc > imp > 0".into());
    }
    if at_mpp(voc, isc, vmp, imp) <= 0.0 {
        return Err("solar cell: imp is too close to isc, the one-diode equation has no solution".into());
    }
    let sun = spec.num("sun", 1.0);
    if !sun.is_finite() {
        return Err("solar cell: sun must be a number from 0 to 1".into());
    }
    let orbit = match spec.opt("orbit") {
        Some(period) if period != 0.0 => Some(Orbit::new(
            period,
            spec.num("eclipse", 0.0),
            spec.num("phase", 0.0),
            spec.num("speed", 1.0),
        )?),
        _ => None,
    };
    let (ideality, saturation) = fit(voc, isc, vmp, imp);
    Ok(Box::new(Solar {
        sun: sun.clamp(0.0, 1.0),
        voc,
        isc,
        ideality,
        saturation,
        orbit,
        dark: false,
        place: 0.0,
        edge: NEVER,
        source: 0,
        series: 0,
        diode: 0,
        plus: 0,
        minus: 0,
        backfed: false,
    }))
}

/// Current left for the diode at maximum power.
fn at_mpp(voc: f64, isc: f64, vmp: f64, imp: f64) -> f64 {
    isc * (1.0 - vmp / (STIFF * voc)) - imp
}

/// Emission coefficient and saturation current that meet the diode current at
/// maximum power and at open circuit.
fn fit(voc: f64, isc: f64, vmp: f64, imp: f64) -> (f64, f64) {
    let at_open = isc * (1.0 - 1.0 / STIFF);
    let want = at_mpp(voc, isc, vmp, imp) / at_open;
    let ratio = |a: f64| (vmp / a).exp_m1() / (voc / a).exp_m1();
    // Below voc / 500 the exponentials leave the range of numbers.
    let (mut low, mut high) = (voc / 500.0, voc);
    for _ in 0..100 {
        let middle = (low + high) / 2.0;
        if ratio(middle) < want {
            low = middle;
        } else {
            high = middle;
        }
    }
    let a = (low + high) / 2.0;
    (a / THERMAL, at_open / (voc / a).exp_m1())
}

impl Solar {
    fn light(&self) -> f64 {
        if self.dark { 0.0 } else { self.sun }
    }

    fn volts(&self) -> f64 {
        self.light() * STIFF * self.voc
    }

    /// Follows the orbit and hands the light to the circuit.
    fn shine(&mut self, context: &mut Context) {
        let (dark, wait) = self.orbit.map_or((false, NEVER), |orbit| orbit.shadow(context.t));
        self.dark = dark;
        self.place = self.orbit.map_or(0.0, |orbit| orbit.at(context.t));
        self.edge = context.t.saturating_add(wait);
        if wait != NEVER {
            context.timer(1, wait);
        }
        context.voltage(self.source, self.volts());
    }

    fn check_backfeed(&mut self, context: &mut Context) {
        let volts = context.volts(self.plus) - context.volts(self.minus);
        // Less than half a millivolt is round-off of the solution.
        if volts < -5e-4 && !self.backfed {
            self.backfed = true;
            context.note(
                Severity::Warning,
                "solar-backfeed",
                format!(
                    "the panel is reverse biased at {volts:.3} V: a supply feeds into its positive terminal backwards; polarity of a solar cell, no reverse rating is assumed"
                ),
            );
        } else if volts >= -5e-4 {
            self.backfed = false;
        }
    }
}

impl Device for Solar {
    fn build(&mut self, build: &mut Build) {
        self.plus = build.pin("+|1|A");
        self.minus = build.pin("-|2|K|C");
        let inside = build.fresh();
        self.source = build.add(ElementDef::Voltage {
            plus: inside,
            minus: self.minus,
            volts: self.volts(),
        });
        self.series = build.add(ElementDef::Resistor {
            a: inside,
            b: self.plus,
            ohms: STIFF * self.voc / self.isc,
        });
        self.diode = build.add(ElementDef::Diode {
            anode: self.plus,
            cathode: self.minus,
            model: Diode {
                saturation: self.saturation,
                emission: self.ideality,
                series: 0.0,
                breakdown: None,
            },
        });
        build.timer(LOOK, 0);
        build.timer(1, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.check_backfeed(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == LOOK {
            self.check_backfeed(context);
            self.place = self.orbit.map_or(0.0, |orbit| orbit.at(context.t));
            context.timer(LOOK, 10 * MS);
        } else if context.t == 0 || context.t == self.edge {
            self.shine(context);
        }
    }

    /// `sun` takes the light from 0 to 1. `orbit` takes `{"period", "eclipse",
    /// "phase", "speed"}` and starts now; `false`, `null` or 0 ends it.
    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match name {
            "sun" => {
                let sun = value.as_f64().filter(|sun| sun.is_finite());
                self.sun = sun.ok_or("sun needs a number from 0 to 1")?.clamp(0.0, 1.0);
            }
            "orbit" => {
                let off = value.is_null() || value == &json!(false) || value.as_f64() == Some(0.0);
                let number = |key: &str, default: f64| match &value[key] {
                    Value::Null => Ok(default),
                    other => other.as_f64().ok_or_else(|| format!("orbit {key} needs a number")),
                };
                self.orbit = if off {
                    None
                } else if value.is_object() {
                    let mut orbit = Orbit::new(
                        number("period", 0.0)?,
                        number("eclipse", 0.0)?,
                        number("phase", 0.0)?,
                        number("speed", 1.0)?,
                    )?;
                    orbit.since = context.t;
                    Some(orbit)
                } else {
                    return Err("orbit needs {\"period\", \"eclipse\", \"phase\", \"speed\"}, or false".into());
                };
            }
            _ => return Err(format!("understands sun and orbit, not {name:?}")),
        }
        self.shine(context);
        Ok(())
    }

    fn controls(&self) -> Vec<Control> {
        vec![Control::new("sun", "sunlight", (0.0, 1.0), 0.01, "of full", self.sun)]
    }

    fn state(&self, seen: &Seen) -> Value {
        let mut state = json!({
            "kind": "solar",
            "sun": self.sun,
            "light": self.light(),
            "eclipse": self.dark,
            "voc": self.voc,
            "isc": self.isc,
            "ideality": self.ideality,
            "amps": seen.amps(self.series) - seen.amps(self.diode),
            "backfed": self.backfed,
        });
        if let Some(orbit) = self.orbit {
            state["orbit"] = json!({
                "period": orbit.period,
                "eclipse": orbit.eclipse,
                "speed": orbit.speed,
                "phase": self.place,
            });
        }
        state
    }
}
