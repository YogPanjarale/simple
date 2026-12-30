//! Stepper motors: a bipolar one with the axis it pushes and its end switches, and a unipolar
//! one with a gear, as the 28BYJ-48.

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

/// Half windings that carry current in opposite directions for this long are wired wrongly.
const CROSSED: Ps = 2 * MS;

/// A coil, or half of one in a unipolar motor.
struct Winding {
    coil: ElId,
    emf: ElId,
    /// Which of the two currents of the field it adds to, and in which direction.
    axis: usize,
    sign: f64,
}

/// A unipolar motor has two half windings for each of the two coils, joined at a common wire:
/// the current of one half less that of the other makes the field. The halves are wound
/// together, but their coupling is not modelled: each is a coil of its own.
///
/// The rotor hangs on the field of its coils like on a spring. With too little torque it
/// falls behind by four steps at a time, and that is what "lost steps" means. The field is
/// nothing but the two currents; the turning rotor answers with a voltage in each coil.
///
/// Positions are in full steps. The two coils pull to 0 and 1, and every 4 steps the
/// field looks the same. Where the rotor stands before the first current is not known; it is
/// taken to stand on the first field, so that the axis begins at `at` without a jump.
struct Stepper {
    spec: Spec,
    windings: Vec<Winding>,
    /// Turns of the rotor for one of the output, 1 without a gear.
    gear: f64,
    /// Constants of the motor and axis: newton metres per ampere (or volt seconds), inertia.
    constant: f64,
    inertia: f64,
    /// Newton metres at the rotor of the motor's own friction, and of that and whatever hangs
    /// on the axis.
    friction: f64,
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
    /// Since when current goes in at one end of a unipolar motor and out at another.
    crossed: Option<Ps>,
    told_crossed: bool,
}

impl Stepper {
    fn new(spec: &Spec) -> Self {
        let mut stepper = Self {
            spec: spec.clone(),
            windings: Vec::new(),
            gear: spec.num("gear", 1.0),
            // The holding torque is given for both coils at the rated current.
            constant: spec.num("nm", 0.4) / (spec.num("i", 1.5) * 2f64.sqrt()),
            inertia: 0.0,
            friction: spec.num("friction", 0.0),
            load: spec.num("friction", 0.0) + spec.num("load", 0.02) / spec.num("gear", 1.0),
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
            crossed: None,
            told_crossed: false,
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

    /// The current that makes each half of the field.
    fn field_amps(&self, amps: impl Fn(ElId) -> f64) -> [f64; 2] {
        let mut sum = [0.0; 2];
        for winding in &self.windings {
            sum[winding.axis] += winding.sign * amps(winding.coil);
        }
        sum
    }

    /// With the common wire at its place, all currents of a unipolar motor flow away from it,
    /// or all towards it.
    fn check_common(&mut self, context: &mut Context) {
        let limit = 0.1 * self.spec.num("i", 1.5);
        let amps = |sign: f64| {
            let mut windings = self.windings.iter();
            windings.any(|winding| sign * context.amps(winding.coil) > limit)
        };
        if self.told_crossed || self.spec.num("unipolar", 0.0) == 0.0 || !(amps(1.0) && amps(-1.0)) {
            self.crossed = None;
            return;
        }
        let since = *self.crossed.get_or_insert(context.t);
        if context.t - since >= CROSSED {
            self.told_crossed = true;
            context.note(
                Severity::Warning,
                "common-wire",
                "the motor's red common wire is not on its supply: \
                 current goes in at one of the other wires and out at the next, \
                 so it will not turn. On the motor's plug the common is pin 5; \
                 KiCad's symbol draws it at pin 1"
                    .to_string(),
            );
        }
    }

    /// Degrees that the output shaft has turned.
    fn angle_out(&self) -> f64 {
        self.rotor * self.step_angle().to_degrees() / self.gear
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
        // Each winding from its first end to its last, and what it adds to the field.
        let windings = if self.spec.num("unipolar", 0.0) != 0.0 {
            // The plug of the 28BYJ-48: blue, pink, yellow, orange and the red common wire.
            // Blue, pink, yellow, orange is the order that turns the field.
            let common = build.pin("RED|COM|5");
            let ends = ["BLUE|1", "PINK|2", "YELLOW|3", "ORANGE|4"].map(|name| build.pin(name));
            (0..4)
                .map(|index| (common, ends[index], index % 2, if index < 2 { 1.0 } else { -1.0 }))
                .collect()
        } else {
            [("A+|1", "A-|2"), ("B+|3", "B-|4")]
                .into_iter()
                .enumerate()
                .map(|(axis, (plus, minus))| (build.pin(plus), build.pin(minus), axis, 1.0))
                .collect::<Vec<_>>()
        };
        for (plus, minus, axis, sign) in windings {
            let (after_coil, after_winding) = (build.fresh(), build.fresh());
            let coil = build.add(ElementDef::Coil {
                a: plus,
                b: after_coil,
                henries: self.spec.num("l", 2.8e-3),
            });
            build.add(ElementDef::Resistor {
                a: after_coil,
                b: after_winding,
                ohms: self.spec.num("ohm", 1.65),
            });
            let emf = build.add(ElementDef::Voltage {
                plus: after_winding,
                minus,
                volts: 0.0,
            });
            build.limit(
                coil,
                "motor coil",
                Limit {
                    amps: 1.5 * self.spec.num("i", 1.5),
                    source: self.spec.source.clone(),
                    ..Limit::default()
                },
            );
            self.windings.push(Winding { coil, emf, axis, sign });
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
        let amps = self.field_amps(|coil| context.amps(coil));
        let before = std::mem::replace(&mut self.currents, amps);
        let field = self.field;
        self.follow_field(seconds);
        self.turn(before, seconds);
        self.report(context);
        self.check_common(context);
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
        let induced = [-volts * sine, volts * cosine];
        for winding in &self.windings {
            context.voltage(winding.emf, winding.sign * induced[winding.axis]);
        }
        if self.awake {
            context.timer(0, TICK);
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            // Newton metres that hold the axis back.
            ("load", Some(torque)) => {
                self.load = self.friction + torque.max(0.0) / self.gear;
                self.wake(context);
            }
            // Pushed by hand to a place in millimetres.
            ("move", Some(place)) if self.gear == 1.0 => {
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
        let [a, b] = self.field_amps(|coil| seen.amps(coil));
        if self.spec.num("unipolar", 0.0) != 0.0 {
            let mut amps = [0.0; 4];
            for (amps, winding) in amps.iter_mut().zip(&self.windings) {
                *amps = seen.amps(winding.coil);
            }
            return json!({
                "kind": "motor",
                "angle": self.angle_out(),
                "steps": self.rotor,
                "lost": self.lost,
                "strain": self.strain,
                "speed": self.speed * self.step_angle().to_degrees() / self.gear,
                "coils": amps,
                "amps": a.hypot(b),
            });
        }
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
