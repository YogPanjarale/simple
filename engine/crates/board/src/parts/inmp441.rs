//! INMP441, a microphone with a 24 bit I2S output (InvenSense DS-INMP441-00, rev 1.1). It hears
//! one sine, whose loudness and pitch a person sets.

use super::{Spec, boxed};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Control, Device, ElId, ElementDef, Levels, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps};
use std::f64::consts::TAU;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "inmp441" => boxed(Inmp441 {
            spec: spec.clone(),
            level: spec.num("spl", 60.0),
            hertz: spec.num("hz", 1000.0),
            ..Inmp441::default()
        }),
        _ => None,
    }
}

/// Clocks of SCK until sound comes: after power-on, after CHIPEN, after standby.
const STARTUP: u32 = 1 << 18;
const ENABLED: u32 = 1 << 17;
const WOKEN: u32 = 1 << 14;
/// Below about 1 kHz at SCK the microphone stands by.
const CLOCK_LOST: Ps = MS;
/// Clocks in each half of WS: the data sheet asks for 64 in a frame.
const HALF: u32 = 32;

const LOST: u32 = 0;
const FIRST_LOOK: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    PowerDown,
    Starting,
    Normal,
    Standby,
}

#[derive(Default)]
struct Inmp441 {
    spec: Spec,
    name: String,
    supply: NodeId,
    ground: NodeId,
    clock: NodeId,
    select: NodeId,
    side: NodeId,
    side_open: bool,
    enable: Option<NodeId>,
    load: ElId,
    high: ElId,
    low: ElId,
    shown: Option<bool>,
    powered: bool,
    enabled: bool,
    clock_high: bool,
    select_high: bool,
    mode: Mode,
    /// Clocks until sound comes.
    remaining: u32,
    /// Rising clocks since WS last changed.
    slot: u32,
    last_clock: Ps,
    watching: bool,
    sample: i32,
    /// Halves of WS in a row with another number of clocks than 32.
    odd: u32,
    told_format: bool,
    told_channel: bool,
    /// Another INMP441 has its SD on the same wire.
    shared: bool,
    level: f64,
    hertz: f64,
    amps: f64,
}

/// What the converter makes of a sine: -26 dBFS at 94 dB SPL, full scale at 120 dB.
fn sample(level: f64, hertz: f64, seconds: f64) -> i32 {
    let peak = 420_426.0 * 10f64.powf((level - 94.0) / 20.0);
    let value = peak * (TAU * hertz * seconds).sin();
    value.round().clamp(-8_388_608.0, 8_388_607.0) as i32
}

/// The bit on the wire after so many clocks: the sign comes one clock after WS has changed.
fn bit(word: i32, slot: u32) -> Option<bool> {
    (1..=24).contains(&slot).then(|| word as u32 >> (24 - slot) & 1 != 0)
}

impl Inmp441 {
    fn supplied(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    fn high(&self, context: &Context, node: NodeId) -> bool {
        context.volts(node) - context.volts(self.ground) >= 0.5 * self.supplied(context)
    }

    fn show(&mut self, context: &mut Context, level: Option<bool>) {
        if level == self.shown {
            return;
        }
        self.shown = level;
        let ohms = |on| {
            if on {
                self.spec.num("rout", 582.0)
            } else {
                f64::INFINITY
            }
        };
        context.resistance(self.high, ohms(level == Some(true)));
        context.resistance(self.low, ohms(level == Some(false)));
    }

    fn restart(&mut self, clocks: u32) {
        self.mode = Mode::Starting;
        self.remaining = clocks;
    }

    fn tick(&mut self) {
        if self.mode == Mode::Starting {
            self.remaining = self.remaining.saturating_sub(1);
            if self.remaining == 0 {
                self.mode = Mode::Normal;
            }
        }
    }

    /// Data sheet: 1.4 mA at 1.8 V and 2.2 mA at 3.3 V, 0.8 mA in standby, 2 and 4.5 uA switched off.
    fn draw(&mut self, context: &mut Context) {
        let volts = self.supplied(context);
        let between = (volts.clamp(1.8, 3.3) - 1.8) / 1.5;
        let amps = match (self.powered, self.mode) {
            (false, _) => 0.0,
            (_, Mode::PowerDown) => 2.0e-6 + 2.5e-6 * between,
            (_, Mode::Standby) => 0.8e-3,
            _ => 1.4e-3 + 0.8e-3 * between,
        };
        if amps != self.amps {
            self.amps = amps;
            context.load(self.load, amps, volts);
        }
    }

    fn look(&mut self, context: &mut Context) {
        // Just below the least supply (own choice).
        let powered = self.supplied(context) >= 0.9 * self.spec.num("min", 1.62);
        let enabled = self.enable.is_none_or(|node| self.high(context, node));
        if (powered, enabled) == (self.powered, self.enabled) {
            return;
        }
        let clocks = if self.powered { ENABLED } else { STARTUP };
        (self.powered, self.enabled) = (powered, enabled);
        self.show(context, None);
        self.slot = 0;
        if powered && enabled {
            self.restart(clocks);
        } else {
            self.mode = Mode::PowerDown;
        }
        self.draw(context);
    }

    fn select_changed(&mut self, context: &mut Context) {
        if self.slot != HALF && self.mode == Mode::Normal {
            self.odd += 1;
            // The first half may have begun before anybody looked.
            if self.odd > 4 && !self.told_format {
                self.told_format = true;
                let message = format!(
                    "a half of WS has {} clocks; {} needs {HALF}, 64 in a frame: set 32 bit slots; {}",
                    self.slot, self.name, self.spec.source
                );
                context.note(Severity::Warning, "i2s-format", message);
            }
        } else {
            self.odd = 0;
        }
        self.slot = 0;
        if !self.select_high {
            self.sample = sample(self.level, self.hertz, context.t as f64 * 1e-12);
        }
        self.show(context, None);
    }

    /// One microphone may sit on either channel, and whether the program keeps that half does not
    /// show on the wires. A WS that stays on the other channel does.
    fn check_channel(&mut self, context: &mut Context) {
        let side = self.high(context, self.side);
        if self.slot > 2 * HALF && !self.shared && !self.told_channel && self.select_high != side {
            self.told_channel = true;
            let (side, select) = if side { ("high", "low") } else { ("low", "high") };
            let message = format!(
                "L/R is {side} but WS stays {select} while SCK runs: the turn of {} never comes and it sends nothing; {}",
                self.name, self.spec.source
            );
            context.note(Severity::Warning, "wrong-channel", message);
        }
    }

    fn clocked(&mut self, context: &mut Context) {
        self.last_clock = context.t;
        if self.mode == Mode::PowerDown {
            return;
        }
        if self.clock_high {
            if self.mode == Mode::Standby {
                self.restart(WOKEN);
                self.draw(context);
            }
            if !self.watching {
                self.watching = true;
                context.timer(LOST, CLOCK_LOST);
            }
            self.tick();
            self.slot = self.slot.saturating_add(1);
            self.check_channel(context);
        } else if self.select_high == self.high(context, self.side) {
            let word = if self.mode == Mode::Normal { self.sample } else { 0 };
            self.show(context, bit(word, self.slot));
        } else {
            self.show(context, None);
        }
    }
}

impl Device for Inmp441 {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VDD|VCC");
        self.ground = build.pin("GND");
        self.clock = build.pin("SCK|BCLK");
        self.select = build.pin("WS|LRCLK");
        self.side = build.pin("L/R|LR|L|R");
        self.side_open = build.design.nodes[self.side].pins <= 1;
        // Boards with six pins have it on VDD.
        self.enable = build.try_pin("CHIPEN|EN");
        let listening = build.inputs.len();
        let data = build.pin("SD|DOUT");
        build.inputs.truncate(listening);
        let (supply, ground) = (self.supply, self.ground);
        let (min, max) = (self.spec.num("min", 1.62), self.spec.num("max", 3.63));
        build.power(supply, ground, min, max, source.clone());
        for (name, node) in [("SCK", self.clock), ("WS", self.select)] {
            build.logic(name, node, supply, ground, Levels::Supply(0.25, 0.7), source.clone());
        }
        let resistor = |build: &mut Build, a, b| {
            build.add(ElementDef::Resistor {
                a,
                b,
                ohms: f64::INFINITY,
            })
        };
        self.load = resistor(build, supply, ground);
        self.high = resistor(build, data, supply);
        self.low = resistor(build, data, ground);
        let own = build.part;
        self.shared = build.design.parts.iter().enumerate().any(|(index, part)| {
            index != own
                && part.value.to_ascii_uppercase().contains("INMP441")
                && part.find("SD|DOUT").iter().any(|&pin| part.pins[pin].node == data)
        });
        build.timer(FIRST_LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, _volts: f64) {
        if node == self.supply || Some(node) == self.enable {
            self.look(context);
        }
        // WS first: it may change together with the falling clock.
        let select = self.high(context, self.select);
        if std::mem::replace(&mut self.select_high, select) != select {
            self.select_changed(context);
        }
        let clock = self.high(context, self.clock);
        if std::mem::replace(&mut self.clock_high, clock) != clock {
            self.clocked(context);
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        if id == FIRST_LOOK {
            if self.side_open {
                let message = format!(
                    "L/R of {} is not connected: tie it to GND or VDD; data sheet",
                    self.name
                );
                context.note(Severity::Warning, "lr-open", message);
            }
            return self.look(context);
        }
        if context.t < self.last_clock + CLOCK_LOST {
            return context.timer(LOST, self.last_clock + CLOCK_LOST - context.t);
        }
        self.watching = false;
        if matches!(self.mode, Mode::Starting | Mode::Normal) {
            self.mode = Mode::Standby;
            self.show(context, None);
            self.draw(context);
        }
    }

    fn command(&mut self, _context: &mut Context, name: &str, value: &Value) -> Result<(), String> {
        match (name, value.as_f64()) {
            ("spl", Some(level)) => self.level = level,
            ("hz", Some(hertz)) if hertz > 0.0 => self.hertz = hertz,
            _ => return Err(format!("understands spl and a positive hz, not {name:?}")),
        }
        Ok(())
    }

    fn controls(&self) -> Vec<Control> {
        vec![
            Control::new("spl", "loudness", (30.0, 120.0), 1.0, "dB", self.level),
            Control {
                powers: true,
                ..Control::new("hz", "pitch", (60.0, 15_000.0), 0.01, "Hz", self.hertz)
            },
        ]
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "inmp441",
            "mode": match self.mode {
                Mode::PowerDown => "off",
                Mode::Starting => "starting",
                Mode::Normal => "normal",
                Mode::Standby => "standby",
            },
            "spl": self.level,
            "hz": self.hertz,
            "sample": self.sample,
            "amps": self.amps,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitivity_and_order_of_the_bits() {
        assert_eq!(sample(94.0, 1000.0, 0.25e-3), 420_426);
        assert_eq!(sample(94.0, 1000.0, 0.75e-3), -420_426);
        assert_eq!(sample(104.0, 1000.0, 0.25e-3), 1_329_504);
        assert_eq!(sample(130.0, 1000.0, 0.25e-3), 8_388_607);
        assert_eq!(bit(-420_426, 0), None);
        assert_eq!(bit(-420_426, 1), Some(true));
        assert_eq!(bit(-420_426, 24), Some(false));
        assert_eq!(bit(-420_426, 25), None);
    }

    #[test]
    fn clocks_until_sound_comes() {
        for (clocks, wanted) in [(STARTUP, 262_144), (ENABLED, 131_072), (WOKEN, 16_384)] {
            assert_eq!(clocks, wanted);
            let mut microphone = Inmp441::default();
            microphone.restart(clocks);
            (1..clocks).for_each(|_| microphone.tick());
            assert_eq!((microphone.mode, microphone.remaining), (Mode::Starting, 1));
            microphone.tick();
            assert_eq!(microphone.mode, Mode::Normal);
        }
    }
}
