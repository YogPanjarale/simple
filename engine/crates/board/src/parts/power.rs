//! Fixed linear regulators, including enable and input headroom.

use super::basic::fit;
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};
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
            series: 0,
            quiescent: 0,
            dropout: (0.0, 0.0),
            target: 0.0,
            on: false,
            state: State::Off,
            since: 0,
            lift: 0.0,
            short: 0,
            short_from: 0.0,
            last_input: 0.0,
            falling: false,
        }),
        _ => None,
    }
}

/// So many times the rated current is an overload. Own choice: data sheets give a typical limit
/// between once and twice the rated current.
const OVERLOAD: f64 = 2.0;

struct Regulator {
    spec: Spec,
    input: NodeId,
    output: NodeId,
    ground: NodeId,
    enable: Option<NodeId>,
    /// Voltage from input to output, so that the output current comes from the
    /// input, and the resistance behind it.
    source: ElId,
    series: ElId,
    quiescent: ElId,
    dropout: (f64, f64),
    target: f64,
    on: bool,
    state: State,
    /// The moment of the last change of state.
    since: Ps,
    lift: f64,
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
    /// It tries to regulate, but the current is far above the rated one.
    Overload,
    /// Fully open, because the input is too close to the output.
    Dropout,
    /// The input is below the output: nothing flows back.
    Blocked,
}

impl Regulator {
    fn set(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        let input = context.volts(self.input) - ground;
        let output = context.volts(self.output) - ground;
        let amps = context.amps(self.series);
        let wanted = self.spec.num("v", 0.0);
        // The data sheet gives the dropout up to the rated current. More is a short circuit or a
        // capacitor being charged, and no reason to open fully: the output would shoot up to the
        // input. A change of state moves the current at once, so it is judged at a later moment.
        let rated = self.spec.num("i", f64::INFINITY);
        let load = amps.clamp(0.0, rated);
        let overloaded = match self.state {
            State::Overload => amps > rated || context.t == self.since,
            _ => amps > OVERLOAD * rated && context.t != self.since,
        };
        let state = if !self.on {
            State::Off
        } else if input - self.dropout.0 - self.dropout.1 * load >= wanted {
            if overloaded { State::Overload } else { State::Regulating }
        } else if self.state == State::Dropout && amps < 0.0
            || self.state == State::Blocked && input - self.dropout.0 <= output
        {
            State::Blocked
        } else {
            State::Dropout
        };
        let changed = state != self.state;
        if changed {
            self.state = state;
            self.since = context.t;
            let ohms = match state {
                State::Off | State::Blocked => f64::INFINITY,
                State::Regulating => self.spec.num("rout", 0.02),
                State::Dropout | State::Overload => self.spec.num("rout", 0.02) + self.dropout.1,
            };
            context.resistance(self.series, ohms);
        }
        self.target = match state {
            State::Off => 0.0,
            State::Regulating | State::Overload => wanted,
            State::Dropout | State::Blocked => (input - self.dropout.0).max(0.0),
        };
        let lift = match state {
            State::Regulating | State::Overload => wanted - input,
            _ => -self.dropout.0,
        };
        // The first rush of current may pull the input down; that is over before the next look.
        if (changed || context.t != self.since) && (lift - self.lift).abs() > 1e-5 {
            self.lift = lift;
            context.voltage(self.source, lift);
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
        context.timer(0, MS);
    }

    /// With its input too close to its output the output sags with the input.
    fn headroom(&mut self, context: &mut Context, input: f64) {
        let wanted = self.spec.num("v", 0.0);
        let output = context.volts(self.output) - context.volts(self.ground);
        let amps = context.amps(self.series);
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
        let internal = build.fresh();
        self.source = build.add(ElementDef::Voltage {
            plus: internal,
            minus: self.input,
            volts: 0.0,
        });
        self.series = build.add(ElementDef::Resistor {
            a: internal,
            b: self.output,
            ohms: f64::INFINITY,
        });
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
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.set(context);
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.update(context);
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "regulator",
            "on": self.on,
            "amps": seen.amps(self.series),
            "volts": self.target,
        })
    }
}
