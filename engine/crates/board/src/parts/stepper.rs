//! Bipolar stepper motor and the axis it pushes, with end switches.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};
use std::f64::consts::{FRAC_PI_2, TAU};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "steppermotor" => boxed(Stepper::new(spec)),
        _ => None,
    }
}

/// How often the coil currents are read while it moves, and the step of the mechanics.
const TICK: Ps = 100 * US;
const FINE: f64 = 10e-6;
/// Field and rotor must stand still this long before the motor is left alone.
const REST: Ps = 5 * MS;
/// Below this current the direction of the field means nothing.
const FIELD_AMPS: f64 = 0.02;
/// Smoothing of the field's speed; steps come one by one.
const SPEED_TIME: f64 = 4e-3;

/// The rotor hangs on the field of its coils like on a spring. With too little torque it
/// falls behind by four steps at a time, and that is what "lost steps" means. The field is
/// nothing but the two currents; the turning rotor answers with a voltage in each coil.
///
/// Positions are in full steps. The two coils pull to 0 and 1, and every 4 steps the
/// field looks the same. Where the rotor stands before the first current is not known; it is
/// taken to stand on the first field, so that the axis begins at `at` without a jump.
struct Stepper {
    spec: Spec,
    coils: [ElId; 2],
    emf: [ElId; 2],
    /// Constants of the motor and axis: newton metres per ampere (or volt seconds), inertia.
    constant: f64,
    inertia: f64,
    /// Newton metres of friction and of whatever hangs on the axis.
    load: f64,
    currents: [f64; 2],
    /// Direction of the field at rotor position 0, known from the first current on.
    origin: Option<f64>,
    field: f64,
    field_speed: f64,
    rotor: f64,
    speed: f64,
    /// Field position minus this is where the rotor locks to.
    lock: f64,
    lost: f64,
    /// Share of the torque in use, smoothed.
    strain: f64,
    at: Ps,
    moved: Ps,
    awake: bool,
    ends: [bool; 2],
    against_end: bool,
    told: bool,
}

impl Stepper {
    fn new(spec: &Spec) -> Self {
        let mut stepper = Self {
            spec: spec.clone(),
            coils: [0; 2],
            emf: [0; 2],
            // The holding torque is given for both coils at the rated current.
            constant: spec.num("nm", 0.4) / (spec.num("i", 1.5) * 2f64.sqrt()),
            inertia: 0.0,
            load: spec.num("load", 0.02),
            currents: [0.0; 2],
            origin: None,
            field: 0.0,
            field_speed: 0.0,
            rotor: 0.0,
            speed: 0.0,
            lock: 0.0,
            lost: 0.0,
            strain: 0.0,
            at: 0,
            moved: 0,
            awake: false,
            ends: [false; 2],
            against_end: false,
            told: false,
        };
        let metres_per_radian = stepper.pitch() * 1e-3 / stepper.step_angle();
        stepper.inertia = spec.num("j", 5.4e-6) + spec.num("kg", 0.3) * metres_per_radian.powi(2);
        stepper
    }

    /// Radians per full step.
    fn step_angle(&self) -> f64 {
        TAU / self.spec.num("steps", 200.0)
    }

    /// Millimetres per full step.
    fn pitch(&self) -> f64 {
        self.spec.num("mm", 40.0) / self.spec.num("steps", 200.0)
    }

    fn start(&self) -> f64 {
        self.spec.num("at", 50.0)
    }

    fn place(&self) -> f64 {
        self.start() + self.rotor * self.pitch()
    }

    fn wake(&mut self, context: &mut Context) {
        if !self.awake {
            self.awake = true;
            self.at = context.t;
            self.moved = context.t;
            context.timer(0, TICK);
        }
    }

    /// Follows the direction of the field from the currents.
    fn follow_field(&mut self, seconds: f64) {
        let [a, b] = self.currents;
        let before = self.field;
        if a.hypot(b) > FIELD_AMPS {
            let direction = b.atan2(a) / FRAC_PI_2;
            let origin = *self.origin.get_or_insert(direction - self.rotor);
            let turn = direction - origin - self.field;
            // The nearest of the places that look the same.
            self.field += turn - (turn / 4.0).round() * 4.0;
        }
        let speed = (self.field - before) / seconds;
        self.field_speed += (speed - self.field_speed) * (seconds / SPEED_TIME).min(1.0);
    }

    /// Sine and cosine of the rotor within one turn of the field.
    fn angle(&self) -> (f64, f64) {
        ((self.rotor + self.origin.unwrap_or(0.0)) * FRAC_PI_2).sin_cos()
    }

    fn turn(&mut self, before: [f64; 2], seconds: f64) {
        let step = self.step_angle();
        let count = (seconds / FINE).ceil().max(1.0);
        let slice = seconds / count;
        let strongest = self.constant * self.currents[0].hypot(self.currents[1]);
        // Own choice: eddy currents and the belt damp with about a sixth of critical.
        let damping = 2.0 * 0.15 * (strongest * FRAC_PI_2 / step * self.inertia).sqrt().max(1e-6);
        let limits = self
            .spec
            .opt("travel")
            .map(|travel| (-self.start() / self.pitch(), (travel - self.start()) / self.pitch()));
        self.against_end = false;
        let mut used = 0.0f64;
        for index in 0..count as usize {
            let share = (index + 1) as f64 / count;
            let current = |coil: usize| before[coil] + (self.currents[coil] - before[coil]) * share;
            let (sine, cosine) = self.angle();
            let pull = self.constant * (current(1) * cosine - current(0) * sine);
            used = used.max(pull.abs());
            let push = pull - damping * (self.speed - self.field_speed) * step;
            // Friction works against the movement and holds a rotor at rest.
            let speed = self.speed + push / self.inertia * slice / step;
            let slowed = self.load / self.inertia * slice / step;
            self.speed = if speed.abs() <= slowed {
                0.0
            } else {
                speed - slowed * speed.signum()
            };
            self.rotor += self.speed * slice;
            if let Some((low, high)) = limits
                && (self.rotor < low || self.rotor > high)
            {
                self.rotor = self.rotor.clamp(low, high);
                self.speed = 0.0;
                self.against_end = true;
            }
        }
        // Four full steps are one turn of the field: from there on the rotor locks to the
        // next one.
        let slip = ((self.field - self.rotor - self.lock) / 4.0).round() * 4.0;
        if slip != 0.0 && strongest > self.constant * FIELD_AMPS {
            self.lock += slip;
            self.lost += slip.abs();
        }
        let used = if strongest > 0.0 {
            (used / strongest).min(1.0)
        } else {
            0.0
        };
        self.strain += (used - self.strain) * (seconds / if used > self.strain { 2e-3 } else { 15e-3 }).min(1.0);
    }

    fn report(&mut self, context: &mut Context) {
        // Own choice: five slips are no accident of the start.
        if self.lost >= 20.0 && !self.told {
            self.told = true;
            let why = if self.against_end {
                "it stands against the end of the axis".into()
            } else {
                format!(
                    "at {:.0} steps per second and {:.2} A it cannot follow",
                    self.field_speed.abs(),
                    self.currents[0].hypot(self.currents[1])
                )
            };
            context.note(
                Severity::Warning,
                "steps-lost",
                format!("the motor lost {:.0} steps: {why}", self.lost),
            );
        }
        let Some(travel) = self.spec.opt("travel") else {
            return;
        };
        let (place, trigger) = (self.place(), self.spec.num("trigger", 0.5));
        let near = [place <= trigger, place >= travel - trigger];
        for (index, switch) in ["stop", "stopmax"].into_iter().enumerate() {
            if near[index] != self.ends[index] {
                self.ends[index] = near[index];
                let switch = self.spec.text(switch, "");
                if !switch.is_empty() {
                    context.tell(switch, if near[index] { "press" } else { "release" }, Value::Null);
                }
            }
        }
    }
}

impl Device for Stepper {
    fn build(&mut self, build: &mut Build) {
        for (index, (plus, minus)) in [("A+|1", "A-|2"), ("B+|3", "B-|4")].into_iter().enumerate() {
            let (plus, minus) = (build.pin(plus), build.pin(minus));
            let (after_coil, after_winding) = (build.fresh(), build.fresh());
            self.coils[index] = build.add(ElementDef::Coil {
                a: plus,
                b: after_coil,
                henries: self.spec.num("l", 2.8e-3),
            });
            build.add(ElementDef::Resistor {
                a: after_coil,
                b: after_winding,
                ohms: self.spec.num("ohm", 1.65),
            });
            self.emf[index] = build.add(ElementDef::Voltage {
                plus: after_winding,
                minus,
                volts: 0.0,
            });
            build.limit(
                self.coils[index],
                "motor coil",
                Limit {
                    amps: 1.5 * self.spec.num("i", 1.5),
                    source: self.spec.source.clone(),
                    ..Limit::default()
                },
            );
        }
        self.awake = true;
        build.timer(0, MS);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.wake(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let seconds = (context.t - self.at) as f64 * 1e-12;
        self.at = context.t;
        let before = std::mem::replace(&mut self.currents, self.coils.map(|coil| context.amps(coil)));
        let field = self.field;
        self.follow_field(seconds);
        self.turn(before, seconds);
        self.report(context);
        if (self.field - field).abs() > 1e-3 || self.speed.abs() > 0.5 {
            self.moved = context.t;
        }
        self.awake = context.t - self.moved < REST;
        if !self.awake {
            self.speed = 0.0;
            self.field_speed = 0.0;
        }
        let (sine, cosine) = self.angle();
        let volts = self.constant * self.speed * self.step_angle();
        context.voltage(self.emf[0], -volts * sine);
        context.voltage(self.emf[1], volts * cosine);
        if self.awake {
            context.timer(0, TICK);
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            // Newton metres that hold the axis back.
            ("load", Some(torque)) => {
                self.load = torque.max(0.0);
                self.wake(context);
            }
            // Pushed by hand to a place in millimetres.
            ("move", Some(place)) => {
                self.rotor = (place - self.start()) / self.pitch();
                self.lock = ((self.field - self.rotor) / 4.0).round() * 4.0;
                self.report(context);
                self.wake(context);
            }
            _ => return Err(format!("understands load and move with a number, not {name:?}")),
        }
        Ok(())
    }

    fn state(&self, seen: &Seen) -> Value {
        let [a, b] = self.coils.map(|coil| seen.amps(coil));
        json!({
            "kind": "motor",
            "steps": self.rotor,
            "mm": self.place(),
            "lost": self.lost,
            "strain": self.strain,
            "speed": self.speed * self.pitch(),
            "amps": a.hypot(b),
        })
    }
}
