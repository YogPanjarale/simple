//! Switching converters: LM2596 and MP1584 buck, MT3608 boost, TPS63020
//! buck-boost, and the small modules built around them.
//!
//! They are averaged, not switched: no single switching cycle exists, so there
//! is no ripple, and inductor and switch losses are one efficiency. The output
//! is held where its feedback pin has the reference voltage, the input gives
//! the output power divided by the efficiency, and a soft start, the enable
//! pin, the undervoltage lockout and the current limit act as in the data sheet.

use super::basic::{OPEN, fit};
use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, NEVER, Ps, US};
use solver::Diode;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "converter" => boxed(Converter::new(spec)),
        _ => None,
    }
}

/// How often it looks while something changes, and at rest. Choices of this model.
const BUSY: Ps = 100 * US;
const REST: Ps = MS;

/// Resistance of the averaged output, which the loop makes up for.
/// Own choice, small against any load.
const OUTPUT_OHMS: f64 = 0.05;

/// Keeps anything from flowing back into the converter. Its emission coefficient is far
/// below that of silicon, so it loses only about 0.1 V, which the loop makes up for too.
const ONE_WAY: Diode = Diode {
    saturation: 1e-17,
    emission: 0.1,
    series: 0.0,
    breakdown: None,
};

/// What the output loses at this current: the diode (thermal voltage 25.85 mV) and the resistance.
fn lost(amps: f64) -> f64 {
    ONE_WAY.emission * 0.02585 * (amps / ONE_WAY.saturation).ln_1p() + amps * OUTPUT_OHMS
}

/// What it waits for, as places in `Converter::since`.
const UNDER: usize = 0;
const SAGS: usize = 1;
const OVER: usize = 2;
const BOOST: usize = 3;
const FEEDBACK: usize = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Topology {
    Buck,
    Boost,
    BuckBoost,
}

struct Converter {
    spec: Spec,
    topology: Topology,
    /// A module sets its output with a trimmer, a chip with its feedback pin.
    module: bool,
    input: NodeId,
    ground: NodeId,
    /// Where the regulated voltage appears: behind the inductor or the diode.
    output: NodeId,
    feedback: Option<NodeId>,
    enable: Option<NodeId>,
    source: ElId,
    pass: ElId,
    load: ElId,
    /// Position of the trimmer, in volt at the output.
    trimmer: f64,
    on: bool,
    started: Ps,
    volts: f64,
    ohms: f64,
    limiting: bool,
    input_amps: f64,
    last_input: f64,
    since: [Ps; 5],
    told: [bool; 5],
    next_look: Ps,
}

/// The other pin of a two pin part of one sort that hangs on `node`: the inductor of a
/// buck, or the diode of a boost (only from its anode).
fn behind(build: &Build, node: NodeId, inductor: bool) -> Option<NodeId> {
    let design = &*build.design;
    design
        .parts
        .iter()
        .filter(|part| !part.dnp && part.pins.len() == 2)
        .find_map(|part| {
            let symbol = part.symbol.rsplit(':').next().unwrap_or("");
            let letter = if inductor { 'L' } else { 'D' };
            let short = part.short();
            let named = short.starts_with(letter) && short[1..].starts_with(|c: char| c.is_ascii_digit());
            let sort = symbol == letter.to_string() || symbol.starts_with(&format!("{letter}_")) || named;
            if !sort {
                return None;
            }
            let here = part.pins.iter().position(|pin| pin.node == node)?;
            let pin = &part.pins[here];
            // Pin 1 of a diode is its cathode.
            let anode = pin.function == "A" || pin.function != "K" && pin.number == "2";
            (inductor || anode).then_some(part.pins[1 - here].node)
        })
}

impl Converter {
    fn new(spec: &Spec) -> Self {
        let topology = match spec.text("type", "buck") {
            "boost" => Topology::Boost,
            "buckboost" => Topology::BuckBoost,
            _ => Topology::Buck,
        };
        Self {
            spec: spec.clone(),
            topology,
            module: spec.num("module", 0.0) > 0.0,
            input: 0,
            ground: 0,
            output: 0,
            feedback: None,
            enable: None,
            source: 0,
            pass: 0,
            load: 0,
            trimmer: spec.num("v", 5.0),
            on: false,
            started: 0,
            volts: 0.0,
            ohms: OPEN,
            limiting: false,
            input_amps: 0.0,
            last_input: 0.0,
            since: [NEVER; 5],
            told: [false; 5],
            next_look: 0,
        }
    }

    fn most_volts(&self) -> f64 {
        self.spec.num("vmax", 37.0)
    }

    fn schedule(&mut self, context: &mut Context, delay: Ps) {
        self.next_look = context.t + delay;
        context.timer(0, delay);
    }

    /// Says a finding once, after its condition has held for `delay`.
    fn tell(
        &mut self,
        context: &mut Context,
        which: usize,
        holds: bool,
        delay: Ps,
        code: &'static str,
        text: impl FnOnce() -> String,
    ) {
        if !holds {
            self.since[which] = NEVER;
            return;
        }
        self.since[which] = self.since[which].min(context.t);
        if context.t - self.since[which] >= delay && !self.told[which] {
            self.told[which] = true;
            context.note(Severity::Warning, code, format!("{}; {}", text(), self.spec.source));
        }
    }

    fn enabled(&self, context: &Context) -> bool {
        let Some(pin) = self.enable else { return true };
        let volts = context.volts(pin) - context.volts(self.ground);
        let threshold = self.spec.num(if self.on { "enoff" } else { "en" }, 1.4);
        // The ON/OFF pin of the LM2596 switches off while it is high.
        (volts >= threshold) != (self.spec.num("offhigh", 0.0) > 0.0)
    }

    fn set_ohms(&mut self, context: &mut Context, ohms: f64) {
        if ohms != self.ohms && (ohms / self.ohms - 1.0).abs() >= 1e-3 {
            self.ohms = ohms;
            context.resistance(self.pass, ohms);
        }
    }

    fn set_source(&mut self, context: &mut Context, volts: f64) {
        if (volts - self.volts).abs() > 1e-4 {
            self.volts = volts;
            context.voltage(self.source, volts);
        }
    }

    fn look(&mut self, context: &mut Context) {
        let ground = context.volts(self.ground);
        let input = context.volts(self.input) - ground;
        let output = context.volts(self.output) - ground;
        // An input that falls all the time is a board that was switched off.
        let fell = input < self.last_input - 1e-5;
        self.last_input = input;
        let enabled = self.enabled(context);
        let lowest = self.spec.num("uvlo", 2.0) - if self.on { self.spec.num("hys", 0.2) } else { 0.0 };
        let on = enabled && input >= lowest;
        let starting = enabled && !on && !self.on && input > 1.0 && !fell;
        self.tell(context, UNDER, starting, 50 * MS, "converter-undervoltage", || {
            format!("{input:.2} V at the input are too little: the converter starts at {lowest:.2} V")
        });
        if !on {
            self.on = false;
            self.limiting = false;
            self.set_ohms(context, OPEN);
            self.set_source(context, 0.0);
            self.since[SAGS..].fill(NEVER);
            self.input_amps = self.spec.num("off", 1e-6);
            context.load(self.load, self.input_amps, input);
            self.schedule(context, REST);
            return;
        }
        if !self.on {
            (self.on, self.started) = (true, context.t);
        }
        let start = (self.spec.num("ss", 1e-3) * 1e12) as Ps;
        let progress = ((context.t - self.started) as f64 / start.max(1) as f64).min(1.0);
        let started = progress >= 1.0;
        let amps = context.amps(self.pass).max(0.0);
        let most = self.most_volts();

        // The voltage the feedback asks for at the output.
        let wanted = match self.feedback {
            None => self.trimmer * progress,
            Some(pin) => {
                let reference = self.spec.num("v", 1.25) * progress;
                let feedback = context.volts(pin) - ground;
                let share = if output > 0.05 { feedback / output } else { 1.0 };
                if share > 1e-3 {
                    reference / share
                } else {
                    most * progress
                }
            }
        };
        let ceiling = match self.topology {
            Topology::Buck => input - self.spec.num("drop", 0.0) - self.spec.num("rdrop", 0.0) * amps,
            // 90 % is the largest duty cycle of the MT3608.
            Topology::Boost => 10.0 * input,
            Topology::BuckBoost => most,
        };
        let goal = wanted.min(most).min(ceiling).max(0.0);

        let efficiency = self.spec.num("eff", 0.85);
        // The limit is that of the switch; a boost has the larger current at its input.
        let limit = self.spec.num("ilim", 2.0) * (efficiency * input / output.max(0.1)).min(1.0);
        // Above the limit the path gets so much resistance that just the limit flows,
        // towards its voltage, so that a capacitor behind it is never charged above that.
        let missing = goal - output;
        self.limiting = missing > limit * OUTPUT_OHMS;
        let source = goal + lost(if self.limiting { limit } else { amps });
        let moved = (source - self.volts).abs() > 2e-3;
        self.set_source(context, source);
        let ohms = if self.limiting {
            OUTPUT_OHMS + missing / limit
        } else {
            OUTPUT_OHMS
        };
        self.set_ohms(context, ohms);

        let power = output.max(0.0) * amps;
        let taken = power / (efficiency * input.max(1.0)) + self.spec.num("iq", 1e-4);
        let taken = 0.5 * (self.input_amps + taken);
        let draws = (taken - self.input_amps).abs() > 0.02 * taken;
        self.input_amps = taken;
        context.load(self.load, taken, input);

        let lost = self.feedback.is_some() && wanted >= most * 0.999;
        self.tell(
            context,
            FEEDBACK,
            started && lost,
            20 * MS,
            "converter-no-feedback",
            || format!("the feedback pin sees nothing of the output, which rises to {output:.2} V"),
        );
        let sags = self.topology == Topology::Buck && !lost && !fell && wanted.min(most) > ceiling + 0.05;
        self.tell(context, SAGS, started && sags, 20 * MS, "no-headroom", || {
            format!(
                "{input:.2} V at the input leave {output:.2} V at the output instead of {wanted:.2} V: a buck converter cannot give more than it gets"
            )
        });
        let limiting = self.limiting;
        self.tell(
            context,
            OVER,
            started && limiting,
            20 * MS,
            "converter-overload",
            || {
                format!(
                    "the load asks for more than the current limit of {limit:.2} A: the output falls to {output:.2} V"
                )
            },
        );
        let below = self.topology == Topology::Boost && !fell && wanted < input - 0.3;
        self.tell(context, BOOST, started && below, 20 * MS, "boost-input-high", || {
            format!(
                "set to {wanted:.2} V with {input:.2} V at the input: a boost converter cannot go lower, the input passes through its diode"
            )
        });

        let busy = !started || limiting || moved || draws;
        self.schedule(context, if busy { BUSY } else { REST });
    }
}

impl Device for Converter {
    fn build(&mut self, build: &mut Build) {
        if self.module {
            self.input = build.pin("IN+|VIN+|VIN|IN");
            self.ground = build.pin("IN-|VIN-|GND");
            self.output = build.pin("OUT+|VOUT+|VOUT|VO+");
            if let Some(back) = build.try_pin("OUT-|VOUT-").filter(|&node| node != self.ground) {
                // The copper of the module.
                build.add(ElementDef::Resistor {
                    a: back,
                    b: self.ground,
                    ohms: 0.01,
                });
            }
        } else {
            self.input = build.pin("VIN|IN");
            self.ground = build.pin("GND|PGND");
            self.output = match self.topology {
                Topology::Buck => {
                    let switch = build.pin("SW|OUT|OUTPUT");
                    behind(build, switch, true).unwrap_or(switch)
                }
                Topology::Boost => {
                    let switch = build.pin("SW|LX");
                    behind(build, switch, false).unwrap_or_else(|| {
                        build.notes.push("has no diode from SW to an output".into());
                        build.fresh()
                    })
                }
                Topology::BuckBoost => build.pin("VOUT"),
            };
            self.feedback = Some(build.pin("FB|FEEDBACK"));
        }
        self.enable = build.try_pin("EN|ONOFF|ON");
        let (input, output, ground) = (self.input, self.output, self.ground);
        if self.module {
            if let (Some(pin), Some(ohms)) = (self.enable, self.spec.opt("pullup")) {
                build.add(ElementDef::Resistor { a: input, b: pin, ohms });
            }
            if let Some(farads) = self.spec.opt("cout") {
                build.add(ElementDef::Capacitor {
                    a: output,
                    b: ground,
                    farads,
                });
            }
            // Its feedback divider discharges the output.
            build.add(ElementDef::Resistor {
                a: output,
                b: ground,
                ohms: 100e3,
            });
            if self.topology == Topology::Boost {
                // A 3 A Schottky diode behind the inductor, as on these modules.
                let (saturation, emission, series) = fit(&[(0.2, 10e-3), (0.3, 100e-3), (0.5, 3.0)], 1.1);
                build.add(ElementDef::Diode {
                    anode: input,
                    cathode: output,
                    model: Diode {
                        saturation,
                        emission,
                        series,
                        breakdown: None,
                    },
                });
            }
        }
        let (inside, behind) = (build.fresh(), build.fresh());
        self.source = build.add(ElementDef::Voltage {
            plus: inside,
            minus: ground,
            volts: 0.0,
        });
        build.add(ElementDef::Diode {
            anode: inside,
            cathode: behind,
            model: ONE_WAY,
        });
        self.pass = build.add(ElementDef::Resistor {
            a: behind,
            b: output,
            ohms: OPEN,
        });
        self.load = build.add(ElementDef::Resistor {
            a: input,
            b: ground,
            ohms: OPEN,
        });
        build.power(input, ground, 0.0, self.spec.num("max", 40.0), self.spec.source.clone());
        build.timer(0, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if !self.on || node != self.output {
            return;
        }
        // A short circuit must not wait for the next look.
        if context.amps(self.pass) > 1.5 * self.spec.num("ilim", 2.0) && self.next_look > context.t + US {
            self.schedule(context, US);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if context.t == self.next_look {
            self.look(context);
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        if !self.module || name != "v" {
            return Err(format!("does not understand {name:?}"));
        }
        let volts = value.as_f64().ok_or("v needs volts")?;
        self.trimmer = volts.clamp(self.spec.num("vmin", 0.0), self.most_volts());
        self.schedule(context, US);
        Ok(())
    }

    fn controls(&self) -> Vec<Control> {
        if !self.module {
            return Vec::new();
        }
        let range = (self.spec.num("vmin", 0.0), self.most_volts());
        vec![Control::new(
            "v",
            "output voltage (trimmer)",
            range,
            0.1,
            "V",
            self.trimmer,
        )]
    }

    fn state(&self, seen: &Seen) -> Value {
        json!({
            "kind": "converter",
            "on": self.on,
            "volts": seen.volts(self.output) - seen.volts(self.ground),
            "amps": seen.amps(self.pass),
            "input_amps": self.input_amps,
            "limiting": self.limiting,
        })
    }
}
