//! PCNT, the pulse counter: four units (eight on the ESP32) with a signed 16-bit counter and two
//! channels each. A channel counts the edges of its signal input, and the level of its control
//! input says whether it counts them forwards, backwards or not at all. The inputs come from pads
//! through the GPIO matrix, each through a glitch filter.
//!
//! Sources: `soc/pcnt_reg.h` of the three chips, `hal/pcnt_ll.h`, `hal/pcnt_types.h`, and what
//! `driver/test_apps/pulse_cnt` of ESP-IDF 5.2.3 expects of the real part.

use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::time::{Ps, NEVER};

// PCNT_Un_CONF0
const GLITCH_WIDTH: Field = Field(0, 10);
const GLITCH_ON: Field = Field(10, 1);
const ZERO_EN: Field = Field(11, 1);
const H_LIM_EN: Field = Field(12, 1);
const L_LIM_EN: Field = Field(13, 1);
const THRES0_EN: Field = Field(14, 1);
const THRES1_EN: Field = Field(15, 1);
/// The four modes of a channel: negative edge, positive edge, control high, control low. Those of
/// channel 1 follow eight bits higher.
const MODES: u32 = 16;

// PCNT_Un_STATUS: how zero was last reached or crossed (`pcnt_unit_zero_cross_mode_t`), then the
// events in the order of `pcnt_ll_watch_event_id_t`.
const ZERO_MODE: u32 = 3;
const AT_THRES1: u32 = 1 << 2;
const AT_THRES0: u32 = 1 << 3;
const AT_L_LIM: u32 = 1 << 4;
const AT_H_LIM: u32 = 1 << 5;
const AT_ZERO: u32 = 1 << 6;

/// An input of a unit, behind the filter.
#[derive(Clone, Copy, Default)]
struct Input {
    level: bool,
    /// A new level that has not lasted long enough yet, and when it will have.
    pending: Option<(bool, Ps)>,
}

#[derive(Clone, Copy, Default)]
struct Unit {
    count: i16,
    status: u32,
    /// The two thresholds and the limits, high and low, that are in force.
    threshold: [i16; 2],
    limit: [i16; 2],
    /// Signal of channel 0 and 1, then their control, as the matrix numbers them.
    inputs: [Input; 4],
}

pub struct Pcnt {
    r: Regs,
    units: Vec<Unit>,
    raw: u32,
    interrupt: u8,
    /// The first matrix signal of unit 0, and of unit 5 where the numbers jump.
    signals: [u8; 2],
    /// The C6 takes new limits and thresholds at once, the others only while the counter is cleared
    /// (`SOC_PCNT_SUPPORT_RUNTIME_THRES_UPDATE`).
    live: bool,
}

impl Pcnt {
    pub fn new(s: &Sys) -> Pcnt {
        let (interrupt, units, signals) = match s.model {
            Model::Esp32 => (
                esp32::ETS_PCNT_INTR_SOURCE,
                8,
                [esp32::PCNT_SIG_CH0_IN0_IDX, esp32::PCNT_SIG_CH0_IN5_IDX],
            ),
            Model::S3 => (s3::ETS_PCNT_INTR_SOURCE, 4, [s3::PCNT_SIG_CH0_IN0_IDX, 0]),
            // The C3 has no counter: the block is never reached there.
            Model::C6 | Model::C3 => (c6::ETS_PCNT_INTR_SOURCE, 4, [c6::PCNT_SIG_CH0_IN0_IDX, 0]),
        };
        Pcnt {
            r: match s.model {
                Model::C3 => Regs::new(s.table, "", 0x100),
                _ => Regs::new(s.table, "PCNT", 0x100),
            },
            units: vec![Unit::default(); if s.model == Model::C3 { 0 } else { units }],
            raw: 0,
            interrupt,
            signals,
            live: s.model == Model::C6,
        }
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = Pcnt::new(s);
        s.cancel(Source::Pcnt);
        if s.model != Model::C3 {
            s.set_irq(self.interrupt, false);
        }
    }

    fn signal(&self, unit: usize, input: usize) -> u8 {
        let (first, unit) = match unit {
            0..=4 => (self.signals[0], unit),
            _ => (self.signals[1], unit - 5),
        };
        first + (4 * unit + input) as u8
    }

    // Offsets of the registers, which follow from the number of units.

    fn conf0(unit: usize) -> u32 {
        12 * unit as u32
    }

    /// The counters follow the three words of each unit.
    fn counts(&self) -> u32 {
        12 * self.units.len() as u32
    }

    fn interrupts(&self) -> u32 {
        16 * self.units.len() as u32
    }

    fn control(&self) -> u32 {
        20 * self.units.len() as u32 + 16
    }

    /// PCNT_CTRL: a bit to clear and a bit to pause each unit.
    fn cleared(&self, unit: usize) -> bool {
        self.r[self.control()] >> (2 * unit) & 1 != 0
    }

    fn paused(&self, unit: usize) -> bool {
        self.r[self.control()] >> (2 * unit + 1) & 1 != 0
    }

    /// Takes over the values of CONF1 and CONF2.
    fn load(&mut self, unit: usize) {
        let [thresholds, limits] = [4, 8].map(|offset| self.r[Pcnt::conf0(unit) + offset]);
        let halves = |word: u32| [word as i16, (word >> 16) as i16];
        (self.units[unit].threshold, self.units[unit].limit) = (halves(thresholds), halves(limits));
    }

    // Inputs

    /// The level of a pad changed: shows it to the inputs that listen there.
    pub fn pad_changed(&mut self, s: &mut Sys, pins: &Pins, pad: usize) {
        let mut waits = false;
        for n in 0..self.units.len() {
            let conf = self.r[Pcnt::conf0(n)];
            // A unit that counts nothing need not look; a write to its settings does.
            if conf >> MODES == 0 {
                continue;
            }
            let width = match GLITCH_ON.on(conf) {
                true => GLITCH_WIDTH.get(conf),
                false => 0,
            };
            let mut changed = [false; 4];
            for (input, changed) in changed.iter_mut().enumerate() {
                let signal = self.signal(n, input);
                if pins.in_pad(signal) != Ok(pad) {
                    continue;
                }
                let level = pins.input(signal);
                let state = &mut self.units[n].inputs[input];
                if level == state.level {
                    // Back before the filter let it through.
                    state.pending = None;
                } else if width == 0 {
                    (state.level, state.pending, *changed) = (level, None, true);
                } else if state.pending.is_none() {
                    // The filter counts APB_CLK.
                    state.pending = Some((level, s.now + periods(width as u64, s.hz.apb)));
                    waits = true;
                }
            }
            self.count(n, changed);
        }
        if waits {
            self.wait(s);
        }
        self.report(s);
    }

    fn wait(&self, s: &mut Sys) {
        let pending = |unit: &Unit| unit.inputs.iter().filter_map(|input| input.pending).map(|p| p.1).min();
        let next = self.units.iter().filter_map(pending).min();
        s.at(Source::Pcnt, next.unwrap_or(NEVER));
    }

    /// A level has passed its filter.
    pub fn fire(&mut self, s: &mut Sys) {
        for n in 0..self.units.len() {
            let mut changed = [false; 4];
            for (state, changed) in self.units[n].inputs.iter_mut().zip(&mut changed) {
                if let Some((level, due)) = state.pending {
                    if due <= s.now {
                        (state.level, state.pending, *changed) = (level, None, true);
                    }
                }
            }
            self.count(n, changed);
        }
        self.wait(s);
        self.report(s);
    }

    /// What the edges of one moment add up to: both channels of a unit count them together.
    fn count(&mut self, n: usize, changed: [bool; 4]) {
        let conf = self.r[Pcnt::conf0(n)];
        let inputs = self.units[n].inputs;
        let mut step = 0;
        for channel in 0..2 {
            if !changed[channel] {
                continue;
            }
            let mode = |which: u32| conf >> (MODES + 8 * channel as u32 + 2 * which) & 3;
            // 1: forwards, 2: backwards.
            let edge = match mode(inputs[channel].level as u32) {
                1 => 1,
                2 => -1,
                _ => 0,
            };
            // Control high or low: 0 keeps the direction, 1 turns it, else nothing is counted.
            step += edge
                * match mode(if inputs[2 + channel].level { 2 } else { 3 }) {
                    0 => 1,
                    1 => -1,
                    _ => 0,
                };
        }
        if step != 0 && !self.cleared(n) && !self.paused(n) {
            self.step(n, step);
        }
    }

    fn step(&mut self, n: usize, step: i16) {
        let conf = self.r[Pcnt::conf0(n)];
        let unit = &mut self.units[n];
        let old = unit.count;
        let reached = old.wrapping_add(step);
        let [high, low] = unit.limit;
        let mut events = 0;
        let mut when = |hit: bool, enable: Field, event: u32| {
            if hit && enable.on(conf) {
                events |= event;
            }
        };
        let (at_high, at_low) = (high > 0 && reached >= high, low < 0 && reached <= low);
        // The counter starts again at zero from either limit, watched or not.
        unit.count = if at_high || at_low { 0 } else { reached };
        when(at_high, H_LIM_EN, AT_H_LIM);
        when(at_low, L_LIM_EN, AT_L_LIM);
        when(reached == unit.threshold[0], THRES0_EN, AT_THRES0);
        when(reached == unit.threshold[1], THRES1_EN, AT_THRES1);
        // Arriving at zero, also from a limit, or jumping over it.
        let new = unit.count;
        let zero = old != 0 && (new == 0 || (old > 0) != (new > 0));
        when(zero, ZERO_EN, AT_ZERO);
        if zero {
            let mode = match (old > 0, new) {
                (true, 0) => 0,
                (false, 0) => 1,
                (false, _) => 2,
                (true, _) => 3,
            };
            unit.status = unit.status & !ZERO_MODE | mode;
        }
        if events != 0 {
            unit.status = unit.status & ZERO_MODE | events;
            self.raw |= 1 << n;
        }
    }

    fn report(&mut self, s: &mut Sys) {
        if !self.units.is_empty() {
            let enabled = self.r[self.interrupts() + 8];
            s.set_irq(self.interrupt, self.raw & enabled != 0);
        }
    }

    /// Looks at the inputs as the matrix has them now, without counting: the program may have
    /// connected them elsewhere.
    fn look(&mut self, pins: &Pins) {
        for n in 0..self.units.len() {
            for input in 0..4 {
                let level = pins.input(self.signal(n, input));
                let state = &mut self.units[n].inputs[input];
                if state.pending.is_none() {
                    state.level = level;
                }
            }
        }
    }

    // Registers

    pub fn read(&self, offset: u32) -> u32 {
        let units = self.units.len() as u32;
        let (counts, interrupts) = (self.counts(), self.interrupts());
        let statuses = interrupts + 16;
        let unit = |first: u32| (offset.wrapping_sub(first) / 4) as usize;
        if (counts..counts + 4 * units).contains(&offset) {
            self.units[unit(counts)].count as u16 as u32
        } else if (statuses..statuses + 4 * units).contains(&offset) {
            self.units[unit(statuses)].status
        } else if offset == interrupts {
            self.raw
        } else if offset == interrupts + 4 {
            self.raw & self.r[interrupts + 8]
        } else if offset == interrupts + 12 {
            0
        } else {
            self.r[offset]
        }
    }

    pub fn write(&mut self, s: &mut Sys, pins: &Pins, offset: u32, value: u32) {
        self.look(pins);
        let interrupts = self.interrupts();
        if offset == interrupts + 12 {
            self.raw &= !value;
        } else {
            self.r.store(offset, value);
        }
        for n in 0..self.units.len() {
            let own = offset == Pcnt::conf0(n) + 4 || offset == Pcnt::conf0(n) + 8;
            if self.cleared(n) {
                self.units[n].count = 0;
                self.load(n);
            } else if self.live && own {
                self.load(n);
            }
        }
        self.report(s);
    }
}
