//! What a car hangs on its control units: a wheel with brake valve, tyre and speed sensor, and
//! an engine with throttle and crank sensor. The two act on each other without a wire: the
//! engine tells the wheel its torque, the wheel tells the engine its turns.
//!
//! The numbers of the tyre are MathWorks' typical sets; all numbers of the car, of the two
//! actuators and of the sensors are assumed. Each can be set in the project file.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};
use std::f64::consts::TAU;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "wheel" => boxed(Wheel::new(spec)),
        "engine" => boxed(Engine::new(spec)),
        _ => None,
    }
}

/// The step of the mechanics, and the steps of the tyre within it.
const TICK: Ps = MS;
const STEPS: usize = 20;
const G: f64 = 9.81;
/// After a switching edge the current of an actuator is read again after this time, and then
/// after twice as long each time.
const SOON: Ps = 50 * US;
const LOOKS: u32 = 4;
/// A smaller change of the voltage is no switching edge.
const EDGE: f64 = 0.5;
/// Iron losses across the winding, so that the current of an opened one has a way. Assumed.
const LOSS_OHMS: f64 = 1e3;
/// Timers: the tick, the two edges of a sensor, and from here on the readings after an edge.
const STEP: u32 = 0;
const FALL: u32 = 1;
const RISE: u32 = 2;
const READ: u32 = 16;

/// Magic formula, force over load, for a slip of -1 (locked) to 1 (spinning). Numbers for a
/// road: MathWorks, "Tire-Road Interaction (Magic Formula)", typical sets.
fn grip(road: &str, slip: f64) -> f64 {
    let (b, c, d, e) = match road {
        "wet" => (12.0, 2.3, 0.82, 1.0),
        "snow" => (5.0, 2.0, 0.3, 1.0),
        "ice" => (4.0, 2.0, 0.1, 1.0),
        _ => (10.0, 1.9, 1.0, 0.97),
    };
    let x = b * slip;
    d * (c * (x - e * (x - x.atan())).atan()).sin()
}

/// The most this road holds a braking tyre, a negative number like `grip`.
fn best(road: &str) -> f64 {
    (1..=100).map(|k| grip(road, k as f64 * -0.01)).fold(0.0, f64::min)
}

/// The winding of an actuator between two pins, and the mean of its current.
#[derive(Default)]
struct Actuator {
    pins: (NodeId, NodeId),
    winding: ElId,
    /// Current and time of the last reading, and the charge since the last tick.
    amps: f64,
    at: Ps,
    charge: f64,
    volts: f64,
    change: u32,
    looks: u32,
}

impl Actuator {
    fn build(build: &mut Build, henries: f64, ohms: f64) -> Actuator {
        let pins = (build.pin("V+|1"), build.pin("V-|2"));
        let inside = build.fresh();
        build.add(ElementDef::Coil {
            a: pins.0,
            b: inside,
            henries,
        });
        build.add(ElementDef::Resistor {
            a: pins.0,
            b: inside,
            ohms: LOSS_OHMS,
        });
        let winding = build.add(ElementDef::Resistor {
            a: inside,
            b: pins.1,
            ohms,
        });
        Actuator {
            pins,
            winding,
            ..Actuator::default()
        }
    }

    fn read(&mut self, context: &Context) {
        let amps = context.amps(self.winding).abs();
        self.charge += (self.amps + amps) / 2.0 * (context.t - self.at) as f64 * 1e-12;
        (self.amps, self.at) = (amps, context.t);
    }

    fn input(&mut self, context: &mut Context) {
        self.read(context);
        let volts = context.volts(self.pins.0) - context.volts(self.pins.1);
        if (volts - std::mem::replace(&mut self.volts, volts)).abs() > EDGE {
            self.change = self.change.wrapping_add(1) % 1_000_000;
            self.looks = 0;
            context.timer(READ + self.change, SOON);
        }
    }

    fn look(&mut self, context: &mut Context, id: u32) {
        if id == READ + self.change {
            self.read(context);
            self.looks += 1;
            if self.looks < LOOKS {
                context.timer(id, SOON << self.looks);
            }
        }
    }

    /// The mean current since the last call, a tick ago.
    fn mean(&mut self, context: &Context) -> f64 {
        self.read(context);
        std::mem::take(&mut self.charge) / (TICK as f64 * 1e-12)
    }
}

/// An open-collector sensor over a toothed ring: low while a tooth passes. It takes 4 mA from
/// 3 to 24 V and sinks through 50 ohm (all assumed).
struct Ring {
    out: ElId,
    /// Teeth gone by, whole ones and the part of the next.
    at: f64,
    teeth: f64,
}

impl Ring {
    fn build(build: &mut Build, teeth: f64) -> Option<Ring> {
        // Without its three pins the part has no sensor.
        if !build.has("VS|3") {
            return None;
        }
        let (supply, ground) = (build.pin("VS|3"), build.pin("SG|4"));
        build.power(supply, ground, 3.0, 24.0, "speed sensor, assumed".into());
        build.add(ElementDef::Resistor {
            a: supply,
            b: ground,
            ohms: 3e3,
        });
        let pin = build.pin("OUT|5");
        let out = build.add(ElementDef::Resistor {
            a: pin,
            b: ground,
            ohms: f64::INFINITY,
        });
        Some(Ring { out, at: 0.0, teeth })
    }

    /// Lets the shaft turn on at `w` rad/s for one tick; edges come on time.
    fn turn(&mut self, context: &mut Context, w: f64) {
        let step = w.max(0.0) / TAU * self.teeth * TICK as f64 * 1e-12;
        let end = self.at + step;
        let mut half = (self.at * 2.0).floor() + 1.0;
        while half <= end * 2.0 {
            let delay = ((half / 2.0 - self.at) / step * TICK as f64) as Ps;
            context.timer(
                if (half as u64).is_multiple_of(2) { RISE } else { FALL },
                delay.min(TICK - 1),
            );
            half += 1.0;
        }
        self.at = end % 1e6;
    }

    fn edge(&self, context: &mut Context, id: u32) {
        context.resistance(self.out, if id == FALL { 50.0 } else { f64::INFINITY });
    }
}

/// One wheel and the quarter of the car above it. A proportional valve presses the brake as hard
/// as its current; the tyre holds as its slip allows.
struct Wheel {
    spec: Spec,
    valve: Actuator,
    ring: Option<Ring>,
    road: String,
    /// Car, m/s; wheel, rad/s; brake and drive torque, Nm.
    v: f64,
    w: f64,
    brake: f64,
    push: f64,
    metres: f64,
    /// Metres since the brake was last pressed.
    stop: f64,
    locked: Ps,
    told: f64,
}

impl Wheel {
    fn new(spec: &Spec) -> Wheel {
        let v = spec.num("kmh", 0.0) / 3.6;
        Wheel {
            spec: spec.clone(),
            valve: Actuator::default(),
            ring: None,
            road: spec.text("road", "dry").into(),
            v,
            w: v / spec.num("radius", 0.3),
            brake: 0.0,
            push: 0.0,
            metres: 0.0,
            stop: 0.0,
            locked: 0,
            told: 0.0,
        }
    }

    fn step(&mut self, context: &mut Context) {
        // Assumed: a quarter of 1400 kg, the inertia of the wheel 1 kg m2, radius 0.3 m.
        let (mass, inertia, radius) = (
            self.spec.num("mass", 350.0),
            self.spec.num("j", 1.0),
            self.spec.num("radius", 0.3),
        );
        let dt = TICK as f64 * 1e-12;
        // Full torque at the current of 12 V over the coil. Assumed: 2000 Nm, after 20 ms.
        let full = self.spec.num("nm", 2000.0);
        let share = self.valve.mean(context) * self.spec.num("ohm", 2.4) / 12.0;
        let want = full * share.min(1.0);
        self.brake += (want - self.brake) * (dt / self.spec.num("lag", 0.02)).min(1.0);
        let d = dt / STEPS as f64;
        for _ in 0..STEPS {
            let fast = self.v.max(self.w * radius).max(0.5);
            let force = mass * G * grip(&self.road, (self.w * radius - self.v) / fast);
            // Rolling resistance, 1.5 % of the weight: assumed.
            let roll = if self.v > 0.0 { 0.015 * mass * G } else { 0.0 };
            self.v = (self.v + (force - roll) / mass * d).max(0.0);
            // The brake only ever slows the wheel down.
            let w = self.w + (self.push - force * radius) / inertia * d;
            self.w = (w - self.brake / inertia * d).max(0.0);
            self.metres += self.v * d;
        }
        if self.brake < 0.02 * full {
            self.stop = 0.0;
        } else {
            self.stop += self.v * dt;
        }
        if self.v > 10.0 / 3.6 && self.w * radius < 0.1 * self.v {
            self.locked += TICK;
            if self.locked == 200 * MS {
                let lost = 100.0 * (1.0 - grip(&self.road, -1.0) / best(&self.road));
                context.note(
                    Severity::Warning,
                    "wheel-locked",
                    format!(
                        "the wheel stands while the car goes {:.0} km/h: it slides {lost:.0} % less well than it could, and does not steer; Magic formula, MathWorks typical set for this road",
                        self.v * 3.6
                    ),
                );
            }
        } else {
            self.locked = 0;
        }
        if (self.w - self.told).abs() > 0.1 {
            self.told = self.w;
            let engine = self.spec.text("engine", "");
            if !engine.is_empty() {
                context.tell(engine, "turn", json!(self.w));
            }
        }
        if let Some(ring) = &mut self.ring {
            ring.turn(context, self.w);
        }
    }
}

impl Device for Wheel {
    fn build(&mut self, build: &mut Build) {
        // Assumed: 5 mH and 2.4 ohm, 48 teeth.
        self.valve = Actuator::build(build, self.spec.num("l", 5e-3), self.spec.num("ohm", 2.4));
        self.ring = Ring::build(build, self.spec.num("teeth", 48.0));
        build.timer(STEP, TICK);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.valve.input(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            STEP => {
                self.step(context);
                context.timer(STEP, TICK);
            }
            FALL | RISE => {
                if let Some(ring) = &self.ring {
                    ring.edge(context, id);
                }
            }
            id => self.valve.look(context, id),
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64(), value.as_str()) {
            ("kmh", Some(speed), _) => {
                self.v = speed.max(0.0) / 3.6;
                self.w = self.v / self.spec.num("radius", 0.3);
            }
            ("push", Some(torque), _) => self.push = torque,
            ("road", _, Some(road)) if ["dry", "wet", "snow", "ice"].contains(&road) => self.road = road.into(),
            _ => {
                return Err(format!(
                    "understands kmh, push (Nm) and road (dry, wet, snow, ice), not {name:?} {value}"
                ));
            }
        }
        Ok(())
    }

    fn controls(&self) -> Vec<Control> {
        vec![Control::new(
            "kmh",
            "speed of the car",
            (0.0, 200.0),
            1.0,
            "km/h",
            (self.v * 36.0).round() / 10.0,
        )]
    }

    fn state(&self, seen: &Seen) -> Value {
        let radius = self.spec.num("radius", 0.3);
        let slip = if self.v > 0.5 {
            1.0 - self.w * radius / self.v
        } else {
            0.0
        };
        json!({
            "kind": "wheel", "kmh": self.v * 3.6, "wheel": self.w * radius * 3.6, "slip": slip,
            "brake": self.brake, "push": self.push, "metres": self.metres, "stop": self.stop,
            "road": self.road, "amps": seen.amps(self.valve.winding).abs(),
        })
    }
}

/// An engine that pushes as far as its throttle is open. The throttle opens with the current in
/// its actuator and closes by a spring.
struct Engine {
    spec: Spec,
    actuator: Actuator,
    ring: Option<Ring>,
    open: f64,
    /// Turns of the wheel and of the crank, rad/s.
    wheel: f64,
    w: f64,
    told: f64,
}

impl Engine {
    fn new(spec: &Spec) -> Engine {
        Engine {
            spec: spec.clone(),
            actuator: Actuator::default(),
            ring: None,
            open: 0.0,
            wheel: 0.0,
            w: 0.0,
            told: 0.0,
        }
    }

    fn step(&mut self, context: &mut Context) {
        let dt = TICK as f64 * 1e-12;
        let share = self.actuator.mean(context) * self.spec.num("ohm", 8.0) / 12.0;
        // Assumed: the throttle follows within 100 ms.
        self.open += (share.min(1.0) - self.open) * (dt / self.spec.num("lag", 0.1)).min(1.0);
        // One gear of 8; below the idle speed of 800 rpm the clutch slips (assumed).
        let idle = self.spec.num("idle", 800.0) * TAU / 60.0;
        let to = (self.wheel * self.spec.num("gear", 8.0)).max(idle * (1.0 + 2.0 * self.open));
        self.w += (to - self.w) * (dt / 0.05);
        // Assumed: 600 Nm at the wheel with the throttle open.
        let push = self.spec.num("nm", 600.0) * self.open;
        if (push - self.told).abs() > 1.0 {
            self.told = push;
            let wheel = self.spec.text("wheel", "");
            if !wheel.is_empty() {
                context.tell(wheel, "push", json!(push));
            }
        }
        if let Some(ring) = &mut self.ring {
            ring.turn(context, self.w);
        }
    }
}

impl Device for Engine {
    fn build(&mut self, build: &mut Build) {
        // Assumed: 5 mH and 8 ohm, 36 teeth on the crank.
        self.actuator = Actuator::build(build, self.spec.num("l", 5e-3), self.spec.num("ohm", 8.0));
        self.ring = Ring::build(build, self.spec.num("teeth", 36.0));
        build.timer(STEP, TICK);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.actuator.input(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            STEP => {
                self.step(context);
                context.timer(STEP, TICK);
            }
            FALL | RISE => {
                if let Some(ring) = &self.ring {
                    ring.edge(context, id);
                }
            }
            id => self.actuator.look(context, id),
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("turn", Some(w)) => self.wheel = w,
            _ => return Err(format!("understands turn (rad/s of the wheel), not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "engine", "throttle": self.open, "rpm": self.w * 60.0 / TAU,
            "amps": seen.amps(self.actuator.winding).abs(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{best, grip};

    /// The peak is D. At full slip by hand, for the wet road: atan(12) = 1.488, atan of that
    /// 0.979, times 2.3 its sine is 0.777, times D 0.637.
    #[test]
    fn tyres() {
        for (road, peak, locked) in [
            ("dry", 1.0, 0.915),
            ("wet", 0.82, 0.637),
            ("snow", 0.3, 0.286),
            ("ice", 0.1, 0.0962),
        ] {
            let most = -best(road);
            assert!((most - peak).abs() < 0.01 * peak, "{road} {most}");
            assert!(
                (-grip(road, -1.0) - locked).abs() < 0.002,
                "{road} {}",
                grip(road, -1.0)
            );
            assert_eq!(grip(road, 0.3), -grip(road, -0.3));
        }
    }
}
