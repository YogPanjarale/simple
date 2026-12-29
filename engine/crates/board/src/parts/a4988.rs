//! Stepper driver A4988: a translator that walks through a table of two coil currents, one
//! entry per step pulse. Sections and tables are those of the Allegro data sheet.
//!
//! The outputs are ideal current sources: the chopper's ripple, decay modes and the time a
//! current needs to rise in a coil are not modelled, and no current is drawn from a supply.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::time::US;
use std::f64::consts::PI;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "a4988" => boxed(A4988::new(spec)),
        _ => None,
    }
}

/// Positions of one electrical turn (four full steps), in sixteenth steps (table 2).
const TURN: i32 = 64;
/// The home position is at 45 degrees: both coils at 70.71 % (table 2).
const HOME: i32 = 8;

#[derive(Default)]
struct A4988 {
    /// Full-scale coil current: VREF / (8 * RS).
    peak: f64,
    /// Least motor voltage; 0 leaves VMOT out of account.
    motor_min: f64,
    supply: NodeId,
    ground: NodeId,
    motor_supply: Option<NodeId>,
    step: NodeId,
    direction: NodeId,
    enable: NodeId,
    reset: NodeId,
    sleep: NodeId,
    select: [NodeId; 3],
    /// Bridge 1 (pins 1A, 1B) and bridge 2.
    bridges: [ElId; 2],
    position: i32,
    step_high: bool,
    amps: [f64; 2],
    pulses: u64,
}

impl A4988 {
    fn new(spec: &Spec) -> Self {
        Self {
            peak: spec.num("vref", 0.8) / (8.0 * spec.num("rs", 0.1)),
            motor_min: spec.num("vmin", 8.0),
            position: HOME,
            ..Self::default()
        }
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        context.volts(node) - context.volts(self.ground) >= 1.0
    }

    /// Sixteenth steps per pulse (table 1). Rows that the table does not have count as a
    /// full step.
    fn stride(&self, context: &Context) -> i32 {
        match self.select.map(|pin| self.high(context, pin)) {
            [true, false, false] => 8,
            [false, true, false] => 4,
            [true, true, false] => 2,
            [true, true, true] => 1,
            _ => 16,
        }
    }

    fn look(&mut self, context: &mut Context) {
        let volts = |node| context.volts(node) - context.volts(self.ground);
        // Logic supply of 3.0 to 5.5 V.
        let powered = volts(self.supply) >= 3.0;
        let motor = self.motor_min <= 0.0 || self.motor_supply.is_some_and(|node| volts(node) >= self.motor_min);
        let reset = !self.high(context, self.reset);
        let awake = powered && self.high(context, self.sleep);
        if !powered || reset {
            self.position = HOME;
        }
        let step = self.high(context, self.step);
        if step && !std::mem::replace(&mut self.step_high, step) && awake && !reset {
            // The docs of the board part: HIGH turns clockwise, with 2A and 2B on the
            // motor's A+ and A-, 1A and 1B on its B+ and B-.
            let by = self.stride(context);
            let by = if self.high(context, self.direction) { -by } else { by };
            self.position = (self.position + by).rem_euclid(TURN);
            self.pulses += 1;
        }
        self.step_high = step;
        // ENABLE high switches the outputs off; the translator goes on.
        let on = awake && !reset && motor && !self.high(context, self.enable);
        let angle = self.position as f64 * 2.0 * PI / TURN as f64;
        let amps = if on {
            [angle.cos() * self.peak, angle.sin() * self.peak]
        } else {
            [0.0; 2]
        };
        for ((element, now), wanted) in self.bridges.iter().zip(&mut self.amps).zip(amps) {
            if (*now - wanted).abs() > 1e-9 {
                *now = wanted;
                context.current(*element, wanted);
            }
        }
    }
}

impl Device for A4988 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VDD");
        self.ground = build.pin("GND");
        self.motor_supply = build.try_pin("VMOT");
        build.power(self.supply, self.ground, 3.0, 5.5, "A4988 data sheet".into());
        self.step = build.pin("STEP");
        self.direction = build.pin("DIR");
        self.enable = build.pin("ENABLE|EN");
        self.reset = build.pin("RESET");
        self.sleep = build.pin("SLEEP");
        self.select = [build.pin("MS1"), build.pin("MS2"), build.pin("MS3")];
        let mut pull = |a, b, ohms| {
            build.add(ElementDef::Resistor { a, b, ohms });
        };
        // The pull-downs of the MS pins are those of the data sheet (RMS1 to RMS3); the
        // others are those of the usual module or only keep an open pin low.
        let [first, second, third] = self.select;
        for (pin, ohms) in [(first, 100e3), (second, 50e3), (third, 100e3), (self.enable, 100e3)] {
            pull(pin, self.ground, ohms);
        }
        pull(self.sleep, self.supply, 100e3);
        for pin in [self.reset, self.step, self.direction] {
            pull(pin, self.ground, 10e6);
        }
        for (index, (plus, minus)) in [("1A", "1B"), ("2A", "2B")].into_iter().enumerate() {
            let (plus, minus) = (build.pin(plus), build.pin(minus));
            for node in [plus, minus] {
                build.add(ElementDef::Resistor {
                    a: node,
                    b: self.ground,
                    ohms: 100e3,
                });
            }
            self.bridges[index] = build.add(ElementDef::Current {
                from: minus,
                to: plus,
                amps: 0.0,
            });
        }
        build.timer(0, US);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.look(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.look(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "driver",
            "on": self.amps.iter().any(|amps| *amps != 0.0),
            "position": self.position,
            "pulses": self.pulses,
        })
    }
}
