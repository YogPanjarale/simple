//! PCM5102A, a stereo DAC with ground-centred outputs that takes I2S or left-justified data (TI
//! SLAS764B). It needs no master clock: with SCK low it makes one from BCK.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, SEC, US};
use std::collections::VecDeque;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "pcm5102" => boxed(Pcm5102::new(spec)),
        _ => None,
    }
}

/// 2.1 V RMS at full scale.
const FULL_SCALE: f64 = 2.1 * std::f64::consts::SQRT_2;
/// Output that is switched off, and on (own choice: the data sheet has no number).
const OFF_OHMS: f64 = 1e6;
const ON_OHMS: f64 = 0.1;
/// From power-on to the first sound.
const RESET: Ps = 4 * MS;
/// Frames until the clock made from BCK is locked.
const LOCK: u32 = 16;

const CLOCKS: u32 = 0;
const FIRST_LOOK: u32 = 1;

/// Finds I2S data in left-justified mode. The offset by one bit puts the lowest bit of the word
/// before where the sign belongs, so a quiet signal jumps between nothing and full scale. A
/// constant level proves nothing: 2, -1 in I2S are the same bits as -32767, 32767
/// left-justified. Only a run of such jumps does.
struct Offset {
    /// Per channel: the last half frame if its bits after the first are alike.
    last: [Option<u32>; 2],
    jumps: [u32; 2],
    /// Near full scale the values differ, so this is no digital square wave.
    varied: bool,
    /// No sign bit yet. I2S data in longer slots end in zeros, so the bit before each word is
    /// always zero.
    positive: bool,
    swings: u32,
}

impl Offset {
    fn new() -> Self {
        Self {
            last: [None; 2],
            jumps: [0; 2],
            varied: false,
            positive: true,
            swings: 0,
        }
    }

    /// One left-justified half frame. True once the offset is certain.
    fn see(&mut self, channel: usize, word: u32, bits: u32) -> bool {
        let first = word >> (bits - 1) & 1;
        let next = word >> (bits - 6) & 0x1f;
        self.positive &= first == 0;
        if next != 0 && next != 0x1f {
            self.last[channel] = None;
            return false;
        }
        let far = |word: u32| (word >> (bits - 1) ^ word >> (bits - 2)) & 1 != 0;
        if let Some(last) = self.last[channel] {
            self.varied |= far(last) && far(word) && last != word && last >> (bits - 1) == first;
            if far(last) != far(word) {
                self.jumps[channel] += 2;
                self.swings += 1;
            } else {
                self.jumps[channel] = self.jumps[channel].saturating_sub(1);
            }
        }
        self.last[channel] = Some(word);
        self.jumps.iter().all(|&jumps| jumps >= 32) || self.positive && self.varied && self.swings >= 16
    }
}

/// The inputs, by their place in `Pcm5102::pins`.
#[derive(Clone, Copy)]
enum Pin {
    Bck,
    Din,
    Lrck,
    Sck,
    Fmt,
    Xsmt,
    Flt,
    Demp,
}

const PINS: [&str; 8] = [
    "BCK|BCLK",
    "DIN|DATA",
    "LRCK|LCK|LRC|WS",
    "SCK|SCKI|MCLK",
    "FMT",
    "XSMT|XMT",
    "FLT",
    "DEMP|DMP",
];

/// What the data and the clocks have shown so far; power-on begins anew.
struct Stream {
    word: u32,
    captured: u32,
    channel: usize,
    /// Rising BCK since LRCK last changed, and how many the last half had.
    clocks: u32,
    slots: u32,
    last_select: Option<Ps>,
    frame: Ps,
    /// Rising SCK in this frame.
    masters: u32,
    external: bool,
    locked: u32,
    wrong: u32,
    clocked: bool,
    told_clock: bool,
    told_format: bool,
    offset: Offset,
    raw: [f64; 2],
    analog: [f64; 2],
    /// Samples on their way through the filter, with the time at which they come out.
    delayed: VecDeque<(Ps, [f64; 2])>,
    /// Attenuation of the soft mute in dB.
    soft: u32,
    muted_frames: u32,
    muted_since: Ps,
    mute: bool,
    zeros: u32,
    /// Last input and output of the de-emphasis, per channel.
    emphasis: [[f64; 2]; 2],
}

impl Stream {
    fn new() -> Self {
        Self {
            word: 0,
            captured: 0,
            channel: 0,
            clocks: 0,
            slots: 0,
            last_select: None,
            frame: SEC / 48_000,
            masters: 0,
            external: false,
            locked: 0,
            wrong: 0,
            clocked: false,
            told_clock: false,
            told_format: false,
            offset: Offset::new(),
            raw: [0.0; 2],
            analog: [0.0; 2],
            delayed: VecDeque::new(),
            soft: 0,
            muted_frames: 0,
            muted_since: 0,
            mute: false,
            zeros: 0,
            emphasis: [[0.0; 2]; 2],
        }
    }

    fn rate(&self) -> f64 {
        SEC as f64 / self.frame as f64
    }
}

struct Pcm5102 {
    spec: Spec,
    name: String,
    supply: NodeId,
    ground: NodeId,
    pins: [Option<NodeId>; 8],
    levels: [bool; 8],
    open: Vec<&'static str>,
    current: ElId,
    sources: [ElId; 2],
    outputs: [ElId; 2],
    shown: [f64; 2],
    amps: f64,
    powered: bool,
    ready: Ps,
    last_edge: Ps,
    watching: bool,
    stream: Stream,
}

impl Pcm5102 {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            name: String::new(),
            supply: 0,
            ground: 0,
            pins: [None; 8],
            levels: [false; 8],
            open: Vec::new(),
            current: 0,
            sources: [0; 2],
            outputs: [0; 2],
            shown: [0.0; 2],
            amps: 0.0,
            powered: false,
            ready: 0,
            last_edge: 0,
            watching: false,
            stream: Stream::new(),
        }
    }

    fn level(&self, pin: Pin) -> bool {
        self.levels[pin as usize]
    }

    fn supplied(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn on(&self, context: &Context) -> bool {
        self.powered && context.t >= self.ready && self.stream.clocked && !self.stream.mute
    }

    /// Brings out the samples that are through the filter.
    fn show(&mut self, context: &mut Context) {
        while self.stream.delayed.front().is_some_and(|&(at, _)| at <= context.t) {
            self.stream.analog = self.stream.delayed.pop_front().unwrap().1;
        }
        let on = self.on(context);
        let gain = 10f64.powf(-f64::from(self.stream.soft) / 20.0);
        let mut watts = 0.0;
        for side in 0..2 {
            let volts = if on {
                self.stream.analog[side] * gain * FULL_SCALE
            } else {
                0.0
            };
            watts += (self.shown[side] * context.amps(self.outputs[side])).abs();
            if (volts - self.shown[side]).abs() > 1e-6 || volts == 0.0 && self.shown[side] != 0.0 {
                self.shown[side] = volts;
                context.voltage(self.sources[side], volts);
            }
        }
        let idle = match (self.powered, on) {
            (false, _) => 0.0,
            (true, true) => self.spec.num("iq", 15e-3),
            (true, false) => self.spec.num("standby", 0.5e-3),
        };
        let amps = idle + watts / self.supplied(context).max(1.0);
        // The capacitors at the supply even out the sound.
        let amps = self.amps + (amps - self.amps) * if on { 0.05 } else { 1.0 };
        if (amps - self.amps).abs() > 1e-5 {
            self.amps = amps;
            context.current(self.current, amps);
        }
    }

    fn clock_fault(&mut self, context: &mut Context, what: String) {
        self.stream.clocked = false;
        self.stream.locked = 0;
        if !std::mem::replace(&mut self.stream.told_clock, true) {
            let message = format!("{what}: {} is silent; {}, page 12", self.name, self.spec.source);
            context.note(Severity::Error, "dac-clock", message);
        }
        self.show(context);
    }

    fn complete_word(&mut self, context: &mut Context) {
        let stream = &mut self.stream;
        let bits = stream.slots;
        if !matches!(bits, 16 | 24 | 32) || stream.captured != bits {
            return;
        }
        // The sign to the top.
        let word = (stream.word << (32 - bits)) as i32;
        stream.raw[stream.channel] = f64::from(word) / 2_147_483_648.0;
        if stream.channel == 1 {
            self.complete_frame(context);
        }
    }

    fn complete_frame(&mut self, context: &mut Context) {
        let (audible, slow) = (self.level(Pin::Xsmt), !self.level(Pin::Flt));
        let demp = self.level(Pin::Demp);
        let stream = &mut self.stream;
        // Silence for 1024 frames switches the outputs to ground.
        let silent = stream.raw == [0.0; 2];
        stream.zeros = if silent { stream.zeros.saturating_add(1) } else { 0 };
        if audible {
            stream.soft = stream.soft.saturating_sub(1);
            (stream.muted_frames, stream.mute) = (0, false);
        } else {
            if stream.muted_frames == 0 {
                stream.muted_since = context.t;
            }
            stream.muted_frames = stream.muted_frames.saturating_add(1);
            // 1 dB in each frame, down to 104 dB.
            stream.soft = (stream.soft + 1).min(104);
            stream.mute |= stream.muted_frames >= 150 && context.t >= stream.muted_since + 200 * US;
        }
        let mut frame = stream.raw;
        let rate = stream.rate();
        if demp && (rate - 44_100.0).abs() < 0.04 * rate {
            // The curve of IEC 60908, 50 us and 15 us, by the bilinear transform.
            let k = 2.0 * rate;
            let (pole, zero) = (50e-6, 15e-6);
            let scale = 1.0 + k * pole;
            for (sample, [input, output]) in frame.iter_mut().zip(&mut stream.emphasis) {
                let new = ((1.0 + k * zero) * *sample + (1.0 - k * zero) * *input - (1.0 - k * pole) * *output) / scale;
                (*input, *output) = (*sample, new);
                *sample = new;
            }
        }
        // Group delay of the filters, in frames.
        let latency = if slow { 22.0 } else { 3.5 };
        let at = context.t + (latency * stream.frame as f64) as Ps;
        stream.delayed.push_back((at, frame));
        self.show(context);
    }

    fn select_changed(&mut self, context: &mut Context) {
        let left_justified = self.level(Pin::Fmt);
        let left = self.level(Pin::Lrck) == left_justified;
        let stream = &mut self.stream;
        if let Some(last) = stream.last_select
            && context.t > last
        {
            stream.frame = 2 * (context.t - last);
        }
        stream.slots = stream.clocks;
        // A left-justified word ends with its half frame; one of I2S still lacks its last bit.
        if left_justified {
            let whole = stream.captured == stream.slots && matches!(stream.slots, 16 | 24 | 32);
            if whole && stream.offset.see(stream.channel, stream.word, stream.slots) && !stream.told_format {
                stream.told_format = true;
                let message = format!(
                    "FMT of {} is high, for left-justified data, but the data come as I2S, one bit later: this is loud noise. Tie FMT to ground; {}, page 13",
                    self.name, self.spec.source
                );
                context.note(Severity::Error, "format-mismatch", message);
            }
            self.complete_word(context);
            let stream = &mut self.stream;
            stream.channel = usize::from(!left);
            (stream.word, stream.captured) = (0, 0);
        }
        self.stream.clocks = 0;
        if left && self.stream.last_select.is_some() {
            self.check_clocks(context);
        }
        self.stream.last_select = Some(context.t);
    }

    /// Once in a frame: do the clocks fit each other? Page 12.
    fn check_clocks(&mut self, context: &mut Context) {
        let master = self.level(Pin::Sck);
        let stream = &mut self.stream;
        let masters = std::mem::take(&mut stream.masters);
        // 8 to 384 kHz.
        let rate = (0.96 * 8e3..1.04 * 384e3).contains(&stream.rate());
        let mut fits = rate && matches!(stream.slots, 16 | 24 | 32);
        if stream.external {
            fits &= matches!(
                masters,
                64 | 128 | 192 | 256 | 384 | 512 | 768 | 1024 | 1152 | 1536 | 2048 | 3072
            );
            stream.clocked |= fits;
        } else {
            // Without SCK only 32 or 64 BCK in a frame will do.
            fits &= stream.slots != 24 && !master;
            stream.locked = if fits { stream.locked.saturating_add(1) } else { 0 };
            stream.clocked |= stream.locked >= LOCK;
        }
        if fits {
            stream.wrong = 0;
            return;
        }
        stream.wrong += 1;
        if stream.wrong > 4 {
            let (slots, kilohertz) = (stream.slots, stream.rate() / 1e3);
            let what = if stream.external {
                format!("{slots} BCK in a half of LRCK at {kilohertz:.1} kHz with {masters} SCK in a frame do not fit")
            } else if master {
                "SCK is high and does not run: tie it to ground".into()
            } else {
                format!("{slots} BCK in a half of LRCK at {kilohertz:.1} kHz do not work without SCK")
            };
            self.clock_fault(context, what);
        }
    }

    fn bit_clocked(&mut self, context: &mut Context) {
        let (data, left_justified) = (self.level(Pin::Din), self.level(Pin::Fmt));
        let right = self.level(Pin::Lrck) != left_justified;
        let stream = &mut self.stream;
        if stream.captured < 32 {
            stream.word = stream.word << 1 | data as u32;
            stream.captured += 1;
        }
        if !left_justified && stream.clocks == 0 {
            // In I2S the first clock after LRCK completes the word before.
            self.complete_word(context);
            let stream = &mut self.stream;
            stream.channel = usize::from(right);
            (stream.word, stream.captured) = (0, 0);
        }
        self.stream.clocks += 1;
        // Four frames of 64 clocks without a change.
        if self.stream.clocks > 256 {
            self.stream.clocks = 1;
            self.stream.last_select = None;
            self.clock_fault(context, "BCK runs but LRCK does not change".into());
        }
    }

    fn look(&mut self, context: &mut Context) {
        let powered = self.supplied(context) >= 0.9 * self.spec.num("min", 3.0);
        if powered == self.powered {
            return;
        }
        self.powered = powered;
        self.stream = Stream::new();
        self.ready = context.t + RESET;
        for output in self.outputs {
            context.resistance(output, if powered { ON_OHMS } else { OFF_OHMS });
        }
        self.show(context);
    }
}

impl Device for Pcm5102 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("AVDD|VIN|VCC");
        self.ground = build.pin("AGND|GND");
        let (supply, ground) = (self.supply, self.ground);
        let (min, max) = (self.spec.num("min", 3.0), self.spec.num("max", 3.6));
        build.power(supply, ground, min, max, source.clone());
        if self.spec.num("module", 0.0) == 0.0 {
            for name in ["CPVDD", "DVDD"] {
                let node = build.pin(name);
                build.power(node, ground, min, max, source.clone());
            }
        }
        let resistor = |build: &mut Build, a, b, ohms| build.add(ElementDef::Resistor { a, b, ohms });
        for (index, names) in PINS.into_iter().enumerate() {
            let name = names.split('|').next().unwrap();
            let node = build.try_pin(names);
            self.pins[index] = node;
            let Some(node) = node else {
                // A board without the pin has it wired: I2S, and not muted.
                self.levels[index] = index == Pin::Xsmt as usize;
                continue;
            };
            if build.design.nodes[node].pins <= 1 {
                self.open.push(name);
            }
            // The boards have a regulator for 3.3 V, whatever they are fed with.
            let levels = match self.spec.opt("module") {
                Some(_) => Levels::Volts(0.3 * 3.3, 0.7 * 3.3),
                None => Levels::Supply(0.3, 0.7),
            };
            build.logic(name, node, supply, ground, levels, source.clone());
        }
        self.current = build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: 0.0,
        });
        // What comes out is no news to the chip.
        let listening = build.inputs.len();
        for (side, names) in ["OUTL|LOUT", "OUTR|ROUT"].into_iter().enumerate() {
            let pin = build.pin(names);
            let inside = build.fresh();
            self.sources[side] = build.add(ElementDef::Voltage {
                plus: inside,
                minus: ground,
                volts: 0.0,
            });
            self.outputs[side] = resistor(build, inside, pin, OFF_OHMS);
        }
        build.inputs.truncate(listening);
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.supply {
            self.look(context);
        }
        let supply = match self.spec.opt("module") {
            Some(_) => 3.3,
            None => self.supplied(context),
        };
        let mut changed = [false; 8];
        for (index, pin) in self.pins.iter().enumerate() {
            if let Some(pin) = *pin {
                let level = context.volts(pin) - context.volts(self.ground) >= 0.5 * supply;
                changed[index] = std::mem::replace(&mut self.levels[index], level) != level;
            }
        }
        if !self.powered {
            return;
        }
        let changed = |pin: Pin| changed[pin as usize];
        if changed(Pin::Bck) || changed(Pin::Lrck) {
            self.last_edge = context.t;
            if !self.watching {
                self.watching = true;
                context.timer(CLOCKS, MS);
            }
        }
        if changed(Pin::Fmt) {
            self.stream.offset = Offset::new();
            self.stream.told_format = false;
            (self.stream.word, self.stream.captured, self.stream.clocks) = (0, 0, 0);
        }
        if changed(Pin::Sck) && self.level(Pin::Sck) {
            // A clock that comes and goes is one; a wire that is tied high is not.
            self.stream.masters = self.stream.masters.saturating_add(1);
            if self.stream.masters > 2 && !self.stream.external {
                self.stream.external = true;
                self.stream.clocked = false;
            }
        }
        // LRCK first: it may change together with the falling BCK.
        if changed(Pin::Lrck) {
            self.select_changed(context);
        }
        if changed(Pin::Bck) && self.level(Pin::Bck) {
            self.bit_clocked(context);
        }
    }

    fn bit_wires(&self) -> Option<(NodeId, NodeId, bool)> {
        Some((self.pins[Pin::Bck as usize]?, self.pins[Pin::Din as usize]?, true))
    }

    fn bits(&mut self, context: &mut Context, bits: u32, count: u8) {
        if !self.powered {
            return;
        }
        self.last_edge = context.t;
        if !self.watching {
            self.watching = true;
            context.timer(CLOCKS, MS);
        }
        for bit in (0..count).rev() {
            self.levels[Pin::Din as usize] = bits >> bit & 1 != 0;
            self.bit_clocked(context);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            for name in std::mem::take(&mut self.open) {
                let message = format!(
                    "{name} of {} is not connected; every input needs a level; {}",
                    self.name, self.spec.source
                );
                context.note(Severity::Warning, "input-open", message);
            }
            return self.look(context);
        }
        // Four frames without a clock, and no less than 100 us: the chip stands by and starts
        // again with the clocks. A program may well begin late or stop between sounds.
        let patience = (4 * self.stream.frame).max(100 * US);
        if context.t < self.last_edge + patience {
            return context.timer(CLOCKS, self.last_edge + patience - context.t);
        }
        self.watching = false;
        let stream = &mut self.stream;
        stream.clocked = false;
        (stream.locked, stream.wrong, stream.masters, stream.clocks) = (0, 0, 0, 0);
        stream.last_select = None;
        self.show(context);
    }

    fn state(&self, _seen: &Seen) -> Value {
        let stream = &self.stream;
        json!({
            "kind": "pcm5102",
            "on": self.powered && stream.clocked && !stream.mute,
            "rate": if stream.clocked { stream.rate() } else { 0.0 },
            "bits": stream.slots,
            "format": if self.level(Pin::Fmt) { "left-justified" } else { "I2S" },
            "soft_mute": stream.soft,
            "mute": stream.mute || stream.zeros >= 1024,
            "out": self.shown,
            "amps": self.amps,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the detector speaks up for these samples, alternately left and right.
    fn seen(samples: &[i32], bits: u32, slot: u32, i2s: bool) -> bool {
        let mask = ((1u64 << slot) - 1) as u32;
        let (mut offset, mut before, mut told) = (Offset::new(), 0u32, false);
        for (index, &sample) in samples.iter().enumerate() {
            let word = (sample as u32) << (slot - bits) & mask;
            let wire = if i2s {
                (before & 1) << (slot - 1) | word >> 1
            } else {
                word
            };
            told |= offset.see(index % 2, wire, slot);
            before = word;
        }
        told
    }

    #[test]
    fn only_i2s_data_look_offset() {
        let tone = |peak: f64| -> Vec<i32> {
            let sine = |index: i32| (std::f64::consts::TAU * f64::from(index / 2) / 48.0).sin();
            (0..4800).map(|index| (peak * sine(index)).round() as i32).collect()
        };
        for slot in [16, 32] {
            assert!(seen(&tone(1000.0), 16, slot, true), "{slot}");
            for peak in [3.0, 1000.0, 20_000.0, 32_767.0] {
                assert!(!seen(&tone(peak), 16, slot, false), "{slot}: {peak}");
            }
            let square: Vec<i32> = (0..4800).map(|index| (1 - index / 48 % 2) * 32_767).collect();
            assert!(!seen(&square, 16, slot, false), "{slot}: a square wave from zero");
        }
    }
}
