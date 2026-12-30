//! MAX98357A: a class D amplifier that takes its sound as I2S. It listens to the three wires as
//! the chip does, takes a sample off each half of the word select and puts it on its two outputs,
//! each a voltage behind a transistor, averaged over the switching. A loudspeaker between them
//! hears it.
//!
//! Values and behaviour: MAX98357A/MAX98357B data sheet (19-6779). Not modelled: the B version's
//! left-justified format, the TDM modes, the click-and-pop ramp, limits on the bit clock's rate,
//! and the thermal limit.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, SEC};

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "max98357a" => boxed(Max98357::new(spec)),
        _ => None,
    }
}

/// An output that is switched off.
const OFF_OHMS: f64 = 1e6;
/// Without a bit clock for this long the chip stands by. The data sheet gives no time.
const CLOCK_LOST: Ps = MS;
/// Digital inputs are high from here (VIH).
const HIGH: f64 = 1.3;
/// An open GAIN pin is held at half the supply through this. Own choice, far above the 100 kohm
/// that the data sheet has for the two settings in between.
const GAIN_HOLD: f64 = 2e6;

/// What the amplifier has of the two words of a frame.
#[derive(Default)]
struct Serial {
    clock: bool,
    select: Option<bool>,
    /// The half at work, once the start of a left one has been seen.
    right: Option<bool>,
    bits: u64,
    count: u32,
    left: f64,
    /// When the last left half began, and the time between the last two.
    began: Ps,
    frame: Ps,
}

struct Max98357 {
    spec: Spec,
    supply: NodeId,
    ground: NodeId,
    bit_clock: NodeId,
    word_select: NodeId,
    data: NodeId,
    shutdown: NodeId,
    gain: NodeId,
    current: ElId,
    sources: [ElId; 2],
    outputs: [ElId; 2],
    set: [f64; 2],
    serial: Serial,
    /// The bit clock has not run since this time.
    last_clock: Ps,
    watching: bool,
    up: bool,
    amps: f64,
    bits: u32,
    told_format: bool,
    told_stray: bool,
    stray: f64,
}

impl Max98357 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            supply: 0,
            ground: 0,
            bit_clock: 0,
            word_select: 0,
            data: 0,
            shutdown: 0,
            gain: 0,
            current: 0,
            sources: [0; 2],
            outputs: [0; 2],
            set: [0.0; 2],
            serial: Serial::default(),
            last_clock: 0,
            watching: false,
            up: false,
            amps: 0.0,
            bits: 0,
            told_format: false,
            told_stray: false,
            stray: 0.0,
        }
    }

    fn volts(&self, context: &Context, node: NodeId) -> f64 {
        context.volts(node) - context.volts(self.ground)
    }

    /// Gain in dB by the way GAIN_SLOT is connected: ground 12, 100 kohm to ground 15, open 9,
    /// 100 kohm to the supply 3, supply 6.
    fn decibels(&self, context: &Context) -> f64 {
        let supply = self.volts(context, self.supply).max(0.1);
        match self.volts(context, self.gain) / supply {
            part if part < 0.01 => 12.0,
            part if part < 0.25 => 15.0,
            part if part < 0.75 => 9.0,
            part if part < 0.99 => 3.0,
            _ => 6.0,
        }
    }

    /// What SD_MODE asks for: nothing, the mean of both channels, the right one or the left one.
    fn channel(&self, context: &Context) -> Option<&'static str> {
        match self.volts(context, self.shutdown) {
            volts if volts < 0.16 => None,
            volts if volts < 0.77 => Some("mix"),
            volts if volts < 1.4 => Some("right"),
            _ => Some("left"),
        }
    }

    /// Sets both outputs for a sample from -1 to 1, or switches them off.
    fn play(&mut self, context: &mut Context, sample: Option<f64>) {
        let supply = self.volts(context, self.supply);
        let powered = supply >= self.spec.num("min", 2.5);
        let up = powered && sample.is_some() && self.channel(context).is_some();
        if up != self.up {
            self.up = up;
            let ohms = if up { self.spec.num("ron", 0.31) } else { OFF_OHMS };
            for output in self.outputs {
                context.resistance(output, ohms);
            }
        }
        // At full scale 2.1 dBV plus the gain, as the voltage between the outputs.
        let full = std::f64::consts::SQRT_2 * 10f64.powf((2.1 + self.decibels(context)) / 20.0);
        let swing = (sample.unwrap_or(0.0) * full).clamp(-supply.abs(), supply.abs());
        let wanted = match up {
            true => [(supply + swing) / 2.0, (supply - swing) / 2.0],
            false => [0.0; 2],
        };
        let out = self.outputs.map(|output| context.amps(output));
        let watts = self.set[0] * out[0] + self.set[1] * out[1];
        for (side, volts) in wanted.into_iter().enumerate() {
            if (volts - self.set[side]).abs() > 1e-4 {
                self.set[side] = volts;
                context.voltage(self.sources[side], volts);
            }
        }
        let idle = match (powered, up) {
            (false, _) => 0.0,
            (true, false) => self.spec.num("standby", 340e-6),
            (true, true) => self.spec.num("iq", 2.4e-3),
        };
        let amps = idle + watts.max(0.0) / supply.max(1.0) / self.spec.num("eff", 0.92);
        let amps = self.amps + (amps - self.amps) * if up { 0.05 } else { 1.0 };
        if (amps - self.amps).abs() > 1e-5 {
            self.amps = amps;
            context.current(self.current, amps);
        }
        self.stray += ((out[0] + out[1]).abs() - self.stray) * 0.005;
        if up && self.stray > 0.05 && !self.told_stray {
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
    }

    /// A rising bit clock: one more bit. The word select changes one clock before the first bit of
    /// a word.
    fn bit(&mut self, context: &mut Context, select: bool, data: bool) {
        let serial = &mut self.serial;
        if serial.count < 64 {
            serial.bits = serial.bits << 1 | data as u64;
            serial.count += 1;
        }
        if serial.select.replace(select).is_none_or(|last| last == select) {
            return;
        }
        let (bits, count, half) = (serial.bits, serial.count, serial.right);
        (serial.bits, serial.count) = (0, 0);
        serial.right = (half.is_some() || !select).then_some(select);
        if !select {
            serial.frame = context.t - serial.began;
            serial.began = context.t;
        }
        let Some(right) = half else { return };
        // The sample is the word's first bit on, the sign at the top.
        let value = ((bits << (64 - count)) >> 32) as u32 as i32 as f64 / 2_147_483_648.0;
        if !matches!(count, 16 | 24 | 32) {
            if !self.told_format {
                self.told_format = true;
                context.note(
                    Severity::Warning,
                    "i2s-format",
                    format!(
                        "a half of the word select has {count} bit clocks; the amplifier takes 16, 24 or 32; {}",
                        self.spec.source
                    ),
                );
            }
            return;
        }
        self.bits = count;
        if !right {
            self.serial.left = value;
            return;
        }
        let left = self.serial.left;
        let sample = self.channel(context).map(|channel| match channel {
            "left" => left,
            "right" => value,
            _ => (left + value) / 2.0,
        });
        self.play(context, sample);
    }
}

impl Device for Max98357 {
    fn build(&mut self, build: &mut Build) {
        self.supply = build.pin("VDD|VIN|7|8");
        self.ground = build.pin("GND|3|11|15");
        self.bit_clock = build.pin("BCLK|16");
        self.word_select = build.pin("LRCLK|LRC|WS|14");
        self.data = build.pin("DIN|1");
        self.gain = build.pin("GAIN|GAIN_SLOT|2");
        self.shutdown = build.pin("SD|SD_MODE|4");
        let (supply, ground) = (self.supply, self.ground);
        build.power(
            supply,
            ground,
            self.spec.num("min", 2.5),
            self.spec.num("max", 5.5),
            self.spec.source.clone(),
        );
        let resistor = |build: &mut Build, a, b, ohms| build.add(ElementDef::Resistor { a, b, ohms });
        // SD_MODE is pulled down inside.
        resistor(build, self.shutdown, ground, 100e3);
        // The usual board pulls it up so far that both channels are mixed.
        if let Some(ohms) = self.spec.opt("pullup") {
            resistor(build, self.shutdown, supply, ohms);
        }
        resistor(build, self.gain, ground, 2.0 * GAIN_HOLD);
        resistor(build, self.gain, supply, 2.0 * GAIN_HOLD);
        self.current = build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: 0.0,
        });
        for (side, names) in ["OUT+|OUTP|9", "OUT-|OUTN|10"].into_iter().enumerate() {
            let pin = build.pin(names);
            let inside = build.fresh();
            self.sources[side] = build.add(ElementDef::Voltage {
                plus: inside,
                minus: ground,
                volts: 0.0,
            });
            self.outputs[side] = resistor(build, inside, pin, OFF_OHMS);
            build.limit(
                self.outputs[side],
                "output",
                Limit {
                    amps: self.spec.num("i", 2.8),
                    source: self.spec.source.clone(),
                    ..Limit::default()
                },
            );
        }
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.bit_clock {
            let high = self.volts(context, node) >= HIGH;
            if std::mem::replace(&mut self.serial.clock, high) == high {
                return;
            }
            self.last_clock = context.t;
            if !self.watching {
                self.watching = true;
                context.timer(0, CLOCK_LOST);
            }
            if high {
                let select = self.volts(context, self.word_select) >= HIGH;
                let data = self.volts(context, self.data) >= HIGH;
                self.bit(context, select, data);
            }
        } else if (node == self.shutdown || node == self.supply) && self.channel(context).is_none() {
            self.play(context, None);
        }
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        Some((self.bit_clock, self.data, true))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        self.last_clock = context.t;
        if !self.watching {
            self.watching = true;
            context.timer(0, CLOCK_LOST);
        }
        let select = self.volts(context, self.word_select) >= HIGH;
        for bit in (0..count).rev() {
            self.bit(context, select, bits >> bit & 1 != 0);
        }
    }

    fn timer(&mut self, context: &mut Context, _id: u32) {
        if context.t < self.last_clock + CLOCK_LOST {
            context.timer(0, self.last_clock + CLOCK_LOST - context.t);
            return;
        }
        self.watching = false;
        self.serial = Serial {
            clock: self.serial.clock,
            ..Serial::default()
        };
        self.play(context, None);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let rate = match self.up && self.serial.frame > 0 {
            true => SEC as f64 / self.serial.frame as f64,
            false => 0.0,
        };
        json!({ "kind": "max98357a", "on": self.up, "rate": rate, "bits": self.bits, "out": self.set[0] - self.set[1], "amps": self.amps })
    }
}
