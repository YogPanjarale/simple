//! Sound: buzzer, class-D amplifier and loudspeaker. What a listener hears is
//! kept as samples, so a test, a person or a page can play it.

use super::{Spec, boxed, value, with_unit};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen, Sound};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, SEC};
use std::collections::VecDeque;
use std::f64::consts::{PI, TAU};

pub(super) fn make(spec: &Spec, part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "buzzer" => boxed(Buzzer::new(spec)),
        "amplifier" => boxed(Amplifier::new(spec)),
        "speaker" => boxed(Speaker::new(spec, part)),
        _ => None,
    }
}

/// Piezo or magnetic sounder, or one with its own oscillator.
struct Buzzer {
    spec: Spec,
    pins: [NodeId; 2],
    element: ElId,
    high: bool,
    rose: Ps,
    hertz: f64,
    /// Largest current seen at the last edges: an edge on one leg makes no
    /// sound while the other hangs in the air.
    amps: f64,
    silent_at: Ps,
    timer_runs: bool,
}

/// Without an edge for this long the tone has ended, or for three of its periods if that is shorter.
const SILENCE: Ps = 100 * MS;
/// So often it looks whether the tone has ended.
const LISTEN: Ps = 5 * MS;

impl Buzzer {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            pins: [0; 2],
            element: 0,
            high: false,
            rose: 0,
            hertz: 0.0,
            amps: 0.0,
            silent_at: 0,
            timer_runs: false,
        }
    }

    fn active(&self) -> bool {
        self.spec.text("type", "piezo") == "active"
    }
}

impl Device for Buzzer {
    fn build(&mut self, build: &mut Build) {
        self.pins = [build.pin("+|1|A"), build.pin("-|2|B")];
        let [plus, minus] = self.pins;
        self.element = match self.spec.text("type", "piezo") {
            "active" => {
                // Takes its rated current from about 5 V on.
                let ohms = 5.0 / self.spec.num("i", 25e-3);
                build.add(ElementDef::Resistor {
                    a: plus,
                    b: minus,
                    ohms,
                })
            }
            "magnetic" => coil(build, plus, minus, 0.5e-3, self.spec.num("ohm", 16.0)),
            // A piezo disc is a capacitor; its losses stand for the sound.
            _ => build.add(ElementDef::Resistor {
                a: plus,
                b: minus,
                ohms: self.spec.num("ohm", 1e3),
            }),
        };
        build.limit(
            self.element,
            "buzzer",
            Limit {
                amps: self.spec.num("max", 0.0),
                source: self.spec.source.clone(),
                ..Limit::default()
            },
        );
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        let across = (context.volts(self.pins[0]) - context.volts(self.pins[1])).abs();
        let high = if self.high { across > 0.25 } else { across > 0.5 };
        let amps = context.amps(self.element).abs();
        if high == self.high {
            self.amps = self.amps.max(amps);
            return;
        }
        self.high = high;
        if high {
            let period = context.t - self.rose;
            self.rose = context.t;
            // The first edge after a silence says nothing about the pitch.
            self.hertz = if self.timer_runs && period < SILENCE {
                SEC as f64 / period.max(1) as f64
            } else {
                0.0
            };
            self.amps = amps;
        } else {
            self.amps = self.amps.max(amps);
        }
        let rest = if self.hertz > 0.0 {
            (3.0 * SEC as f64 / self.hertz) as Ps
        } else {
            SILENCE
        };
        self.silent_at = context.t + rest.clamp(LISTEN, SILENCE);
        if !self.timer_runs {
            self.timer_runs = true;
            context.timer(0, LISTEN);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        self.timer_runs = context.t < self.silent_at;
        if self.timer_runs {
            context.timer(0, LISTEN.min(self.silent_at - context.t));
        } else {
            self.hertz = 0.0;
        }
    }

    fn state(&self, seen: &Seen) -> Value {
        let amps = seen.amps(self.element).abs();
        let hertz = match self.active() {
            true if amps > 5e-3 => self.spec.num("hz", 2300.0),
            false if self.amps > 20e-6 => self.hertz,
            _ => 0.0,
        };
        json!({ "kind": "buzzer", "hz": hertz, "amps": amps })
    }
}

/// A voice coil: inductance, resistance, and the eddy currents in the magnet
/// that damp it. Without them the current of an opened coil has nowhere to go.
fn coil(build: &mut Build, plus: NodeId, minus: NodeId, henries: f64, ohms: f64) -> ElId {
    let inside = build.fresh();
    let element = build.add(ElementDef::Coil {
        a: plus,
        b: inside,
        henries,
    });
    build.add(ElementDef::Resistor {
        a: inside,
        b: minus,
        ohms,
    });
    build.add(ElementDef::Resistor {
        a: plus,
        b: minus,
        ohms: 1e3,
    });
    element
}

/// Samples per second, of the amplifier's input as well as of the speaker.
const RATE: u64 = 48_000;

/// Time of sample `number`: exact over any length of time.
fn sample_time(number: u64) -> Ps {
    (number as u128 * SEC as u128 / RATE as u128) as Ps
}

/// When nothing has happened for this many samples only every eighth is taken.
const QUIET: u32 = 4800;

fn stride(quiet: u32) -> u64 {
    if quiet >= QUIET { 8 } else { 1 }
}

/// Mean of a current between two samples, from its value at every event. A
/// pulse-width signal far above the sampling rate would be heard wrongly from
/// single looks.
#[derive(Clone, Copy, Default)]
struct Mean {
    at: Ps,
    last: f64,
    charge: f64,
    from: Ps,
}

impl Mean {
    fn see(&mut self, now: Ps, amps: f64) {
        self.charge += (self.last + amps) / 2.0 * (now - self.at) as f64;
        (self.at, self.last) = (now, amps);
    }

    fn take(&mut self, now: Ps, amps: f64) -> f64 {
        self.see(now, amps);
        let mean = if now > self.from {
            self.charge / (now - self.from) as f64
        } else {
            amps
        };
        (self.charge, self.from) = (0.0, now);
        mean
    }
}

struct Channel {
    input_source: ElId,
    input: ElId,
    input_mean: Mean,
    output_sources: [ElId; 2],
    outputs: [ElId; 2],
    /// Input voltage at the last two samples, and what the outputs are set to.
    volts: f64,
    before: f64,
    set: [f64; 2],
}

/// PAM8403: two bridges that switch at 260 kHz. Averaged over the switching:
/// each output is a voltage behind the resistance of its transistors, and the
/// supply delivers what arrives at the load.
struct Amplifier {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    shutdown: Option<NodeId>,
    mute: Option<NodeId>,
    current: ElId,
    channels: Vec<Channel>,
    sample: u64,
    quiet: u32,
    up: bool,
    /// Current from the supply, smoothed by the capacitors inside.
    amps: f64,
    told_amps: f64,
    /// Half the supply as the inputs see it: it follows through the capacitor at VREF.
    half: f64,
    off_until: u64,
    /// Current that leaves one side and does not come back on the other.
    stray: f64,
    told_stray: bool,
    told_short: bool,
}

/// An output that is switched off.
const OFF_OHMS: f64 = 1e6;

impl Amplifier {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            shutdown: None,
            mute: None,
            current: 0,
            channels: Vec::new(),
            sample: 0,
            quiet: 0,
            up: false,
            amps: 0.0,
            told_amps: 0.0,
            half: 0.0,
            off_until: 0,
            stray: 0.0,
            told_stray: false,
            told_short: false,
        }
    }

    /// An open control pin is pulled up inside.
    fn is_high(&self, context: &Context, pin: Option<NodeId>) -> bool {
        pin.is_none_or(|pin| context.volts(pin) - context.volts(self.ground) >= 1.2)
    }

    fn check_outputs(&mut self, context: &mut Context, worst: f64) {
        if self.stray > 0.05 && self.up && !self.told_stray {
            self.told_stray = true;
            context.note(
                Severity::Error,
                "speaker-not-bridged",
                format!(
                    "{:.2} A leave one output and do not return through the other: both speaker wires belong to the amplifier, none to ground; {}",
                    self.stray, self.spec.source
                ),
            );
        }
        if worst > self.spec.num("trip", 2.0) {
            // Tries again after a tenth of a second.
            self.off_until = self.sample + RATE / 10;
            if !self.told_short {
                self.told_short = true;
                context.note(
                    Severity::Error,
                    "amplifier-short",
                    format!(
                        "{worst:.1} A at a speaker output: the amplifier switches off and tries again; {}",
                        self.spec.source
                    ),
                );
            }
        }
    }
}

impl Device for Amplifier {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("PVDD|VDD|VCC|4");
        self.ground = build.pin("GND|PGND|11");
        let (supply, ground) = (self.supply, self.ground);
        build.power(
            supply,
            ground,
            self.spec.num("min", 2.5),
            self.spec.num("max", 5.5),
            self.spec.source.clone(),
        );
        let resistor = |build: &mut Build, a, b, ohms| build.add(ElementDef::Resistor { a, b, ohms });
        if let Some(logic) = build.try_pin("VDD|6").filter(|&node| node != supply) {
            resistor(build, logic, ground, 5e3);
        }
        if let Some(reference) = build.try_pin("VREF|BYPASS") {
            resistor(build, supply, reference, 50e3);
            resistor(build, reference, ground, 50e3);
        }
        self.current = build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: 0.0,
        });
        let behind = |build: &mut Build, pin, ohms| {
            let inside = build.fresh();
            let source = build.add(ElementDef::Voltage {
                plus: inside,
                minus: ground,
                volts: 0.0,
            });
            (source, inside, resistor(build, inside, pin, ohms))
        };
        for (input, plus, minus) in [
            (
                "INL|IN_L|7",
                "+OUT_L|OUTL+|OUT_L+|LOUT+|1",
                "-OUT_L|OUTL-|OUT_L-|LOUT-|3",
            ),
            (
                "INR|IN_R|10",
                "+OUT_R|OUTR+|OUT_R+|ROUT+|16",
                "-OUT_R|OUTR-|OUT_R-|ROUT-|14",
            ),
        ] {
            if !build.has(input) || !build.has(plus) {
                continue;
            }
            let pin = build.pin(input);
            let (input_source, _, input) = behind(build, pin, self.spec.num("rin", 18e3));
            let outputs = [plus, minus].map(|name| {
                let pin = build.pin(name);
                let (source, _, series) = behind(build, pin, OFF_OHMS);
                build.limit(
                    series,
                    "output",
                    Limit {
                        amps: self.spec.num("i", 0.85),
                        source: self.spec.source.clone(),
                        ..Limit::default()
                    },
                );
                (source, series)
            });
            self.channels.push(Channel {
                input_source,
                input,
                input_mean: Mean::default(),
                output_sources: outputs.map(|output| output.0),
                outputs: outputs.map(|output| output.1),
                volts: 0.0,
                before: 0.0,
                set: [0.0; 2],
            });
        }
        self.shutdown = build.try_pin("SHDN|SHND|SD|12");
        self.mute = build.try_pin("MUTE|5");
        for pin in [self.shutdown, self.mute].into_iter().flatten() {
            build.add(ElementDef::Resistor {
                a: pin,
                b: supply,
                ohms: 100e3,
            });
        }
        build.timer(0, sample_time(1));
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        for channel in &mut self.channels {
            channel.input_mean.see(context.t, -context.amps(channel.input));
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let step = stride(self.quiet);
        let seconds = step as f64 / RATE as f64;
        self.sample += step;
        let supply = context.volts(self.supply) - context.volts(self.ground);
        let up = supply >= self.spec.num("min", 2.5)
            && self.sample >= self.off_until
            && self.is_high(context, self.shutdown);
        if up != self.up {
            self.up = up;
            let ohms = if up { self.spec.num("ron", 0.16) } else { OFF_OHMS };
            for output in self.channels.iter().flat_map(|channel| channel.outputs) {
                context.resistance(output, ohms);
            }
        }
        let gain = if self.is_high(context, self.mute) {
            self.spec.num("gain", 15.8)
        } else {
            0.0
        };
        // 50 kohm on both sides of a 1 uF capacitor.
        self.half += (supply.max(0.0) / 2.0 - self.half) * (seconds / 25e-3).min(1.0);
        let (mut watts, mut worst, mut stray, mut busy) = (0.0, 0.0f64, 0.0, false);
        let input_ohms = self.spec.num("rin", 18e3);
        for channel in &mut self.channels {
            // The current into the input resistor is what gets amplified.
            let into = -context.amps(channel.input);
            channel.volts = channel.input_mean.take(context.t, into) * input_ohms;
            busy |= (channel.volts - channel.before).abs() > 2e-4;
            channel.before = channel.volts;
            context.voltage(channel.input_source, if up { self.half } else { 0.0 });
            let out = channel.outputs.map(|output| context.amps(output));
            watts += channel.set[0] * out[0] + channel.set[1] * out[1];
            worst = worst.max(out[0].abs()).max(out[1].abs());
            stray += (out[0] + out[1]).abs();
            let swing = (channel.volts * gain).clamp(-supply.abs(), supply.abs()) / 2.0;
            let wanted = if up {
                [supply / 2.0 + swing, supply / 2.0 - swing]
            } else {
                [0.0; 2]
            };
            for (side, volts) in wanted.into_iter().enumerate() {
                if (volts - channel.set[side]).abs() > 1e-4 || !up {
                    channel.set[side] = volts;
                    context.voltage(channel.output_sources[side], volts);
                }
            }
        }
        self.quiet = if busy { 0 } else { self.quiet.saturating_add(1) };
        let idle = if up {
            self.spec.num("iq", 16e-3) * supply / 5.0
        } else {
            0.0
        };
        let amps = idle + watts.max(0.0) / supply.max(1.0) / self.spec.num("eff", 0.97);
        self.amps = if up { self.amps + (amps - self.amps) * 0.5 } else { 0.0 };
        if (self.amps - self.told_amps).abs() > 1e-4 || !up && self.told_amps != 0.0 {
            self.told_amps = self.amps;
            context.current(self.current, self.amps);
        }
        self.stray += (stray - self.stray) * (seconds / 0.05).min(1.0);
        self.check_outputs(context, worst);
        context.timer(0, sample_time(self.sample + stride(self.quiet)) - context.t);
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "amplifier",
            "on": self.up,
            "input": self.channels.iter().map(|channel| channel.volts).collect::<Vec<_>>(),
            "amps": self.amps,
        })
    }
}

/// Moving-coil speaker. The coil is resistance and inductance; the sound
/// follows its current above the resonance and dies away below it.
struct Speaker {
    spec: Spec,
    pins: [NodeId; 2],
    element: ElId,
    ohms: f64,
    /// Coefficients of the high-pass, and pascal per ampere at 1 m but for the resistance.
    warp: f64,
    damping: f64,
    loudness: f64,
    /// The two integrators of the high-pass.
    memory: [f64; 2],
    mean: Mean,
    samples: VecDeque<f32>,
    /// Number of the first sample kept, and of the next one.
    first: u64,
    sample: u64,
    quiet: u32,
    /// Mean square of the pressure and mean power over the last tenth of a second.
    pressure: f64,
    watts: f64,
    /// Power as the warm coil feels it.
    heat: f64,
    /// Last upward zero crossing and the time to the one before, in samples.
    crossing: Option<f64>,
    period: f64,
    told: bool,
}

/// How slowly a coil warms up. Own choice, so that a thump at power-on is no overload.
const COIL_SECONDS: f64 = 0.5;

/// Samples kept: four seconds.
const KEEP: usize = 4 * RATE as usize;

impl Speaker {
    fn new(spec: &Spec, part: &Part) -> Self {
        // `8R` or `8 ohm` beside the part.
        let named = with_unit(&part.value, 'R').or_else(|| {
            let ohm = part.value.to_lowercase().contains("ohm");
            value(&part.value).filter(|_| ohm).map(|number| number.0)
        });
        Self {
            // Trapezoidal state-variable filter.
            warp: (PI * spec.num("f0", 300.0) / RATE as f64).tan(),
            damping: 1.0 / spec.num("q", 0.9),
            // The sensitivity counts for 1 W; 20 uPa are 0 dB.
            loudness: 20e-6 * 10f64.powf(spec.num("db", 85.0) / 20.0),
            spec: spec.clone(),
            pins: [0; 2],
            element: 0,
            ohms: named.unwrap_or(spec.num("ohm", 8.0)),
            memory: [0.0; 2],
            mean: Mean::default(),
            samples: VecDeque::new(),
            first: 0,
            sample: 0,
            quiet: 0,
            pressure: 0.0,
            watts: 0.0,
            heat: 0.0,
            crossing: None,
            period: 0.0,
            told: false,
        }
    }

    fn hear(&mut self, amps: f64) {
        self.sample += 1;
        let (warp, damping) = (self.warp, self.damping);
        let high = (amps - (warp + damping) * self.memory[0] - self.memory[1]) / (1.0 + warp * (warp + damping));
        let band = warp * high + self.memory[0];
        self.memory[0] = warp * high + band;
        let low = warp * band + self.memory[1];
        self.memory[1] = warp * band + low;
        // Pascal at 1 m.
        let sound = high * self.ohms.sqrt() * self.loudness;
        let before = self.samples.back().copied().unwrap_or(0.0) as f64;
        let now = self.sample as f64;
        if before < 0.0 && sound >= 0.0 {
            let crossing = now - sound / (sound - before);
            self.period = self.crossing.map_or(0.0, |last| crossing - last);
            self.crossing = Some(crossing);
        } else if self.crossing.is_some_and(|last| now - last > RATE as f64 / 10.0) {
            (self.crossing, self.period) = (None, 0.0);
        }
        let share = 10.0 / RATE as f64;
        self.pressure += (sound * sound - self.pressure) * share;
        self.watts += (amps * amps * self.ohms - self.watts) * share;
        self.heat += (self.watts - self.heat) / (COIL_SECONDS * RATE as f64);
        self.samples.push_back(sound as f32);
        if self.samples.len() > KEEP {
            self.samples.pop_front();
            self.first += 1;
        }
    }
}

impl Device for Speaker {
    fn build(&mut self, build: &mut Build) {
        self.pins = [build.pin("+|1|A"), build.pin("-|2|B")];
        let [plus, minus] = self.pins;
        self.element = coil(build, plus, minus, self.spec.num("l", 60e-6), self.ohms);
        build.timer(0, sample_time(1));
    }

    fn input(&mut self, context: &mut Context, _node: NodeId, _volts: f64) {
        self.mean.see(context.t, context.amps(self.element));
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        let amps = self.mean.take(context.t, context.amps(self.element));
        // Below a picoampere is what the solver's rounding leaves of no current at all.
        let amps = if amps.abs() < 1e-12 { 0.0 } else { amps };
        for _ in 0..stride(self.quiet) {
            self.hear(amps);
        }
        self.quiet = if amps.abs() > 2e-6 {
            0
        } else {
            self.quiet.saturating_add(1)
        };
        let most = self.spec.num("w", 1.0);
        if self.heat > 1.02 * most && !self.told {
            self.told = true;
            context.note(
                Severity::Warning,
                "over-power",
                format!(
                    "the speaker takes {:.2} W, rated for {most:.2} W; power rating of the speaker",
                    self.heat
                ),
            );
        }
        context.timer(0, sample_time(self.sample + stride(self.quiet)) - context.t);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let decibel = if self.pressure > 1e-14 {
            10.0 * (self.pressure / 4e-10).log10()
        } else {
            0.0
        };
        // Silence has no pitch: what is left below hearing is rounding.
        let hertz = if self.period > 0.0 && decibel > 0.0 {
            RATE as f64 / self.period
        } else {
            0.0
        };
        json!({ "kind": "speaker", "hz": hertz, "db": decibel.max(0.0), "watts": self.watts })
    }

    fn sound(&self) -> Option<Sound<'_>> {
        Some(Sound {
            rate: RATE as u32,
            first: self.first,
            samples: &self.samples,
        })
    }
}

/// Strength of one frequency in a piece of sound: amplitude of that sine.
pub fn tone(samples: &[f32], rate: f64, hertz: f64) -> f64 {
    let (mut cosine, mut sine) = (0.0, 0.0);
    for (index, &sample) in samples.iter().enumerate() {
        let angle = TAU * hertz * index as f64 / rate;
        cosine += sample as f64 * angle.cos();
        sine += sample as f64 * angle.sin();
    }
    2.0 * f64::hypot(cosine, sine) / samples.len().max(1) as f64
}
