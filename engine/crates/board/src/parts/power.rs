//! Fixed linear regulators, including enable and input headroom.

use super::basic::fit;
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, US};
use solver::Diode;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "ldo" => boxed(Regulator {
            spec: spec.clone(),
            input: 0,
            output: 0,
            ground: 0,
            enable: None,
            source: 0,
            pass: 0,
            open: 0,
            quiescent: 0,
            dropout: (0.0, 0.0),
            on: false,
            state: State::Off,
            ohms: f64::INFINITY,
            changes: (0, 0),
            short: 0,
            short_from: 0.0,
            last_input: 0.0,
            falling: false,
        }),
        _ => None,
    }
}

/// So many times the rated current is the most it gives. Own choice: data sheets give a typical
/// limit between once and twice the rated current.
const LIMIT: f64 = 2.0;

/// So much current into the output closes it, in ampere. Own choice, above the noise of a
/// capacitor that settles.
const BACKWARD: f64 = 5e-3;

/// After so many changes at one moment it keeps its state and looks again a little later. Two
/// regulators with one load can otherwise take turns for ever.
const TURNS: u32 = 20;
const LOOK: u32 = 0;
const AGAIN: u32 = 1;
const SOON: Ps = 5 * US;

/// Its current is the least of three: what the regulated voltage drives through the resistance
/// of the output, what the fully open transistor lets through, and the limit. It never flows back.
struct Regulator {
    spec: Spec,
    input: NodeId,
    output: NodeId,
    ground: NodeId,
    enable: Option<NodeId>,
    /// The regulated voltage, before the resistance of the output. A defect may lower it.
    source: NodeId,
    /// From the regulated voltage to the output. That source stands on the ground, so the output
    /// does not feel the input, but its current comes from the input.
    pass: ElId,
    /// From the input to the output, with the transistor fully open.
    open: ElId,
    quiescent: ElId,
    /// Fixed part of the dropout in volt, and its resistance.
    dropout: (f64, f64),
    on: bool,
    state: State,
    /// Resistance of `pass` or `open`, whichever is in use.
    ohms: f64,
    /// A moment, and the changes at it.
    changes: (Ps, u32),
    /// Looks in a row with too little input voltage, and the input at the first.
    short: u32,
    short_from: f64,
    /// Input at the last look, and whether it fell at every one of them.
    last_input: f64,
    falling: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Off,
    Regulating,
    /// It gives the largest current it can, into a short circuit or an empty capacitor.
    Limiting,
    /// Fully open, because the input is too low for the voltage of the output.
    Dropout,
    /// The output is above its voltage or above the input: nothing flows back.
    Blocked,
}

impl Regulator {
    fn wanted(&self) -> f64 {
        self.spec.num("v", 0.0)
    }

    fn output_ohms(&self) -> f64 {
        self.spec.num("rout", 0.02)
    }

    fn open_ohms(&self) -> f64 {
        self.output_ohms() + self.dropout.1
    }

    fn most(&self) -> f64 {
        LIMIT * self.spec.num("i", 1.0)
    }

    fn amps(&self, amps: impl Fn(ElId) -> f64) -> f64 {
        match self.state {
            State::Off | State::Blocked => 0.0,
            State::Regulating | State::Limiting => amps(self.pass),
            State::Dropout => amps(self.open),
        }
    }

    /// The state for these voltages, and the resistance that gives its current.
    fn fitting(&self, wanted: f64, input: f64, output: f64) -> (State, f64) {
        if !self.on {
            return (State::Off, f64::INFINITY);
        }
        let missing = wanted - output;
        let regulated = missing / self.output_ohms();
        let headroom = input - self.dropout.0;
        let open = (headroom - output) / self.open_ohms();
        // Its own current tells whether something flows back.
        let blocks = match self.state {
            State::Regulating | State::Limiting => regulated < -BACKWARD,
            State::Dropout => open < -BACKWARD,
            State::Off | State::Blocked => regulated.min(open) < 0.0,
        };
        if blocks {
            (State::Blocked, f64::INFINITY)
        } else if regulated <= open.min(self.most()) {
            (State::Regulating, self.output_ohms())
        } else if headroom <= wanted && open <= self.most() {
            (State::Dropout, self.open_ohms())
        } else {
            // Towards its voltage, so that a capacitor behind it is never charged above that.
            let ohms = missing.max(0.0) / open.clamp(1e-3, self.most());
            (State::Limiting, ohms.max(self.output_ohms()))
        }
    }

    fn set(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        let input = context.volts(self.input) - ground;
        let output = context.volts(self.output) - ground;
        let (state, ohms) = self.fitting(context.volts(self.source) - ground, input, output);
        if state == self.state && (ohms == self.ohms || (ohms / self.ohms - 1.0).abs() < 1e-3) {
            return;
        }
        if self.changes.0 != context.t {
            self.changes = (context.t, 0);
        }
        self.changes.1 += 1;
        if self.changes.1 > TURNS {
            if self.changes.1 == TURNS + 1 {
                context.timer(AGAIN, SOON);
            }
            return;
        }
        (self.state, self.ohms) = (state, ohms);
        let when = |on: bool| if on { ohms } else { f64::INFINITY };
        context.resistance(self.pass, when(matches!(state, State::Regulating | State::Limiting)));
        context.resistance(self.open, when(state == State::Dropout));
        // Nobody tells it when a capacitor behind it is charged, or empty.
        if matches!(state, State::Limiting | State::Blocked) {
            context.timer(AGAIN, SOON);
        }
    }

    fn update(&mut self, context: &mut Context) {
        let input = context.volts(self.input) - context.volts(self.ground);
        let enabled = self
            .enable
            .is_none_or(|pin| context.volts(pin) - context.volts(self.ground) >= self.spec.num("en", 1.4));
        self.on = input > 0.0 && enabled;
        self.set(context);
        let own = if self.on { self.spec.num("iq", 100e-6) } else { 0.0 };
        context.load(self.quiescent, own, input);
        self.headroom(context, input);
        context.timer(LOOK, MS);
    }

    /// With its input too close to its output the output sags with the input.
    fn headroom(&mut self, context: &mut Context, input: f64) {
        let wanted = self.spec.num("v", 0.0);
        let output = context.volts(self.output) - context.volts(self.ground);
        let amps = self.amps(|element| context.amps(element));
        let need = self.dropout.0 + self.dropout.1 * amps;
        let sags = self.on && output < 0.97 * wanted && output > 0.3 * wanted && input - output < need + 0.05;
        // An input that falls all the time is a board that was switched off.
        // A cell loses far less than 10 uV in the millisecond between two looks.
        let fell = input < self.last_input - 1e-5;
        self.last_input = input;
        if !sags || self.short > 0 && (input / self.short_from - 1.0).abs() > 0.01 {
            self.short = 0;
            return;
        }
        if self.short == 0 {
            self.short_from = input;
            self.falling = true;
        } else {
            self.falling &= fell;
        }
        self.short += 1;
        if self.short == 20 && self.falling {
            self.short = 0;
        } else if self.short == 20 {
            context.note(
                Severity::Warning,
                "no-headroom",
                format!(
                    "{input:.2} V at the input leave {output:.2} V at the output instead of {wanted:.2} V: at {amps:.2} A the regulator needs {need:.2} V more than it gives; {}",
                    self.spec.source
                ),
            );
        }
    }
}

impl Device for Regulator {
    fn build(&mut self, build: &mut Build) {
        self.input = build.pin("VIN|VI|IN|INPUT|VCC");
        self.ground = build.pin("GND|VSS");
        self.output = build.pin("VOUT|VO|OUT|OUTPUT");
        self.enable = build.try_pin("EN|CE|SHDN");
        let points = self.spec.points("drop");
        self.dropout = match points.as_slice() {
            [(volts, amps)] if *volts > 0.6 => (volts * 0.8, volts * 0.2 / amps),
            [(volts, amps)] => (0.0, volts / amps),
            [(v1, i1), .., (v2, i2)] => {
                let resistance = (v2 - v1) / (i2 - i1);
                (v1 - resistance * i1, resistance)
            }
            _ => (0.0, 0.0),
        };
        let (input, output, ground) = (self.input, self.output, self.ground);
        let closed = |a, b| ElementDef::Resistor {
            a,
            b,
            ohms: f64::INFINITY,
        };
        self.source = build.fresh();
        build.add(ElementDef::Regulated {
            output: self.source,
            reference: ground,
            supply: input,
            volts: self.wanted(),
        });
        self.pass = build.add(closed(self.source, output));
        let dropped = build.fresh();
        build.add(ElementDef::Voltage {
            plus: dropped,
            minus: input,
            volts: -self.dropout.0,
        });
        self.open = build.add(closed(dropped, output));
        self.quiescent = build.add(ElementDef::Resistor {
            a: self.input,
            b: self.ground,
            ohms: f64::INFINITY,
        });
        if self.spec.num("back", 0.0) > 0.0 {
            // The 1117 family has a diode from output to input inside (LM1117
            // data sheet, "Protection Diodes"). It gives the surge current
            // only; the curve is that of any silicon diode of 1 A.
            let (saturation, emission, series) = fit(&[(0.55, 1e-3), (0.65, 1e-2), (0.95, 1.0)], 1.3);
            build.add(ElementDef::Diode {
                anode: self.output,
                cathode: self.input,
                model: Diode {
                    saturation,
                    emission,
                    series,
                    breakdown: None,
                },
            });
        }
        build.timer(LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.set(context);
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == AGAIN {
            self.set(context);
            return;
        }
        self.update(context);
    }

    fn state(&self, seen: &Seen) -> Value {
        let volts = match self.state {
            State::Off => 0.0,
            State::Regulating | State::Limiting => self.wanted(),
            State::Dropout | State::Blocked => {
                (seen.volts[self.input] - seen.volts[self.ground] - self.dropout.0).max(0.0)
            }
        };
        json!({
            "kind": "regulator",
            "on": self.on,
            "amps": self.amps(|element| seen.amps(element)),
            "volts": volts,
        })
    }
}
