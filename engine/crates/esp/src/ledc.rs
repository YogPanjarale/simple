//! LEDC: four timers, six PWM channels and hardware fading: one ramp per channel on the C3, up
//! to sixteen in the gamma RAM of the C6. The ESP32 has two groups of four timers and eight
//! channels; those of the first, the high-speed group, take new settings at once.

use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{Model, Source, Sys};
use silicon::time::{Ps, NEVER, SEC};

/// Channels with gamma RAM on the C6.
const GAMMAS: usize = 6;
/// Timers of a group.
const TIMERS: usize = 4;

/// Where the chips keep the same things.
struct Layout {
    channels: usize,
    /// Channels of a group.
    group: usize,
    /// Offset of the first timer.
    timers: u32,
    /// Offset of INT_RAW; ST, ENA and CLR follow.
    interrupts: u32,
    /// First interrupt bit of the finished ramps; the overflows of the timers begin at bit 0.
    ramp_done: u32,
    resolution: Field,
    divider: Field,
    pause: Field,
    reset: Field,
    update: Field,
    /// First interrupt bit of the overflow counters.
    counted: u32,
    interrupt: u8,
    signal: u8,
}

const C3: Layout = Layout {
    channels: 6,
    group: 6,
    timers: 0xa0,
    interrupts: LEDC_INT_RAW_REG,
    ramp_done: 4,
    resolution: Field(0, 4),
    divider: Field(4, 18),
    pause: Field(22, 1),
    reset: Field(23, 1),
    update: Field(25, 1),
    counted: 10,
    interrupt: c3::ETS_LEDC_INTR_SOURCE,
    signal: c3::LEDC_LS_SIG_OUT0_IDX,
};
/// `ledc_reg.h` of the S3: the registers of the C3, with two more channels.
const S3: Layout = Layout {
    counted: 12,
    interrupt: s3::ETS_LEDC_INTR_SOURCE,
    signal: s3::LEDC_LS_SIG_OUT0_IDX,
    channels: 8,
    group: 8,
    ..C3
};
const C6: Layout = Layout {
    resolution: Field(0, 5),
    divider: Field(5, 18),
    pause: Field(23, 1),
    reset: Field(24, 1),
    update: Field(26, 1),
    counted: 12,
    interrupt: c6::ETS_LEDC_INTR_SOURCE,
    signal: c6::LEDC_LS_SIG_OUT0_IDX,
    ..C3
};
const ESP32: Layout = Layout {
    channels: 16,
    group: 8,
    timers: 0x140,
    interrupts: esp32::LEDC_INT_RAW_REG,
    ramp_done: 8,
    // It counts no overflows: the program cannot switch that on.
    counted: 24,
    interrupt: esp32::ETS_LEDC_INTR_SOURCE,
    signal: esp32::LEDC_HS_SIG_OUT0_IDX,
    ..C6
};
/// ESP32: the timer counts APB_CLK, or RC_FAST in the second group, instead of REF_TICK. Reference
/// manual, LEDC_HSTIMERx_CONF_REG.
const TICK_SELECT: Field = Field(25, 1);

// CHn_CONF0 and CHn_CONF1, the same on all chips.
const TIMER: Field = Field(0, 2);
const SIGNAL_ENABLE: Field = Field(2, 1);
const IDLE_LEVEL: Field = Field(3, 1);
const UPDATE: Field = Field(4, 1);
const OVERFLOW_NUMBER: Field = Field(5, 10);
const OVERFLOW_ENABLE: Field = Field(15, 1);
const OVERFLOW_RESET: Field = Field(16, 1);
const START: Field = Field(31, 1);

#[derive(Clone, Copy, Default)]
struct Timer {
    start: Ps,
    /// 0 while stopped.
    period: Ps,
    resolution: u32,
    /// Overflows before this time have been acknowledged.
    seen: Ps,
}

impl Timer {
    /// First overflow after `t`.
    fn next(&self, t: Ps) -> Ps {
        if self.period == 0 {
            return NEVER;
        }
        self.start + ((t.max(self.start) - self.start) / self.period + 1) * self.period
    }
}

#[derive(Clone, Copy, Default)]
struct Ramp {
    up: bool,
    steps: u32,
    /// Periods per step.
    cycle: u32,
    scale: u32,
}

/// A periodic signal: high for `high` from `from` on, and so in every period.
#[derive(Clone, Copy)]
struct Wave {
    from: Ps,
    period: Ps,
    high: Ps,
}

impl Wave {
    fn phase(&self, t: Ps) -> Ps {
        (t as i128 - self.from as i128).rem_euclid(self.period as i128) as Ps
    }

    fn level(&self, t: Ps) -> bool {
        self.phase(t) < self.high
    }

    fn next_edge(&self, t: Ps) -> Ps {
        let phase = self.phase(t);
        let end = if phase < self.high { self.high } else { self.period };
        t + (end - phase)
    }
}

#[derive(Clone, Default)]
struct Channel {
    conf0: u32,
    hpoint: u32,
    /// Current duty with four fraction bits.
    duty: u32,
    /// Time at which new settings take hold; `NEVER` if there are none.
    latch: Ps,
    start: bool,
    /// Ramps still to run, the current one last.
    ramps: Vec<Ramp>,
    step: Ps,
    /// Overflow counter interrupt.
    count: Ps,
    wave: Option<Wave>,
    edge: Ps,
}

pub struct Ledc {
    r: Regs,
    layout: &'static Layout,
    raw: u32,
    timers: Vec<Timer>,
    channels: Vec<Channel>,
    gamma: [[u32; 16]; GAMMAS],
    /// The first group acts without an update bit.
    at_once: bool,
}

impl Ledc {
    pub fn new(s: &Sys) -> Ledc {
        let channel = Channel {
            latch: NEVER,
            step: NEVER,
            count: NEVER,
            edge: NEVER,
            ..Channel::default()
        };
        let layout = match s.model {
            Model::C3 => &C3,
            Model::C6 => &C6,
            Model::S3 => &S3,
            Model::Esp32 => &ESP32,
        };
        Ledc {
            r: Regs::new(s.table, "LEDC", 0x200),
            layout,
            raw: 0,
            timers: vec![Timer::default(); TIMERS * (layout.channels / layout.group)],
            channels: vec![channel; layout.channels],
            gamma: [[0; 16]; GAMMAS],
            at_once: s.model == Model::Esp32,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = Ledc::new(s);
        s.cancel(Source::Ledc);
        s.set_irq(self.layout.interrupt, false);
        for n in 0..self.layout.channels {
            p.set(s, self.layout.signal + n as u8, false);
        }
    }

    fn timer_of(&self, n: usize) -> usize {
        n / self.layout.group * TIMERS + TIMER.get(self.channels[n].conf0) as usize
    }

    fn timers_end(&self) -> u32 {
        self.layout.timers + 8 * self.timers.len() as u32
    }

    fn enabled(&self) -> u32 {
        self.r[self.layout.interrupts + 8]
    }

    fn update_interrupt(&mut self, s: &mut Sys) {
        s.set_irq(self.layout.interrupt, self.raw & self.enabled() != 0);
    }

    /// The clock of a timer: PCR selects it on the C6.
    fn clock(&self, s: &Sys, timer: usize) -> u64 {
        if s.c6() {
            return s.hz.ledc;
        }
        if s.model == Model::Esp32 {
            let fast = timer < TIMERS || esp32::LEDC_APB_CLK_SEL.on(self.r[esp32::LEDC_CONF_REG]);
            return match TICK_SELECT.on(self.r[self.layout.timers + 8 * timer as u32]) {
                // REF_TICK
                false => 1_000_000,
                true if fast => s.hz.apb,
                true => s.hz.rc_fast,
            };
        }
        match LEDC_APB_CLK_SEL.get(self.r[c3::LEDC_CONF_REG]) {
            1 => s.hz.apb,
            2 => s.hz.rc_fast,
            3 => s.hz.xtal,
            _ => 0,
        }
    }

    fn timer_setup(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        let (layout, config) = (self.layout, self.r[self.layout.timers + 8 * n as u32]);
        let hz = self.clock(s, n);
        // Divider with eight fraction bits.
        let divider = layout.divider.get(config) as u128;
        let resolution = layout.resolution.get(config);
        let stopped = hz == 0 || divider < 256 || layout.reset.on(config) || layout.pause.on(config);
        let period = match stopped {
            true => 0,
            false => ((divider << resolution) * SEC as u128 / (hz as u128 * 256)) as Ps,
        };
        let timer = &mut self.timers[n];
        if timer.period != period || timer.resolution != resolution {
            *timer = Timer {
                start: s.now,
                period,
                resolution,
                seen: s.now,
            };
            for channel in 0..layout.channels {
                if self.timer_of(channel) == n {
                    self.show(s, p, channel);
                }
            }
        }
    }

    /// Brings the output of a channel up to date.
    fn show(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        let timer = self.timers[self.timer_of(n)];
        let signal = self.layout.signal + n as u8;
        let channel = &mut self.channels[n];
        (channel.wave, channel.edge) = (None, NEVER);
        if !SIGNAL_ENABLE.on(channel.conf0) {
            return p.set(s, signal, IDLE_LEVEL.on(channel.conf0));
        }
        // A stopped counter leaves the output as it is.
        if timer.period == 0 {
            return;
        }
        let part = |value: u32, of: u128| (timer.period as u128 * value as u128 / of) as Ps;
        let high = part(channel.duty, 16 << timer.resolution).min(timer.period);
        if high == 0 || high == timer.period {
            return p.set(s, signal, high != 0);
        }
        // The high point shifts the pulse within the period.
        let shift = part(channel.hpoint, 1 << timer.resolution) % timer.period;
        let wave = Wave {
            from: timer.start + shift,
            period: timer.period,
            high,
        };
        (channel.wave, channel.edge) = (Some(wave), wave.next_edge(s.now));
        p.set(s, signal, wave.level(s.now));
    }

    fn arm(&mut self, s: &mut Sys) {
        let of_channel = |c: &Channel| c.latch.min(c.step).min(c.count).min(c.edge);
        let mut at = self.channels.iter().map(of_channel).min().unwrap_or(NEVER);
        for (n, timer) in self.timers.iter().enumerate() {
            if self.enabled() & !self.raw & 1 << n != 0 {
                at = at.min(timer.next(timer.seen));
            }
        }
        if at == NEVER {
            s.cancel(Source::Ledc);
        } else {
            s.at(Source::Ledc, at.max(s.now));
        }
    }

    /// Overflows that nobody waits for are only noticed when somebody looks.
    fn overflows(&mut self, now: Ps) {
        for (n, timer) in self.timers.iter_mut().enumerate() {
            if timer.next(timer.seen) <= now {
                self.raw |= 1 << n;
                timer.seen = now;
            }
        }
    }

    pub fn fire(&mut self, s: &mut Sys, p: &mut Pins) {
        let now = s.now;
        self.overflows(now);
        for n in 0..self.layout.channels {
            if self.channels[n].latch <= now {
                self.latch(s, p, n);
            }
            if self.channels[n].step <= now {
                self.step(s, p, n);
            }
            if self.channels[n].count <= now {
                self.raw |= 1 << (self.layout.counted + n as u32);
                self.channels[n].count = NEVER;
            }
            let channel = &mut self.channels[n];
            if let Some(wave) = channel.wave.filter(|_| channel.edge <= now) {
                channel.edge = wave.next_edge(now);
                p.set(s, self.layout.signal + n as u8, wave.level(now));
            }
        }
        self.update_interrupt(s);
        self.arm(s);
    }

    /// New settings of a channel take hold.
    fn latch(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        let base = 0x14 * n as u32;
        let ramps: Vec<Ramp> = if s.c6() {
            let count = self.r[c6::LEDC_CH0_GAMMA_CONF_REG + 4 * n as u32] & 0x1f;
            let entries = &self.gamma[n][..count.min(16) as usize];
            let ramp = |entry: &u32| Ramp {
                up: entry & 1 != 0,
                cycle: entry >> 1 & 0x3ff,
                scale: entry >> 11 & 0x3ff,
                steps: entry >> 21 & 0x3ff,
            };
            entries.iter().map(ramp).collect()
        } else {
            let entry = self.r[base + 0xc];
            vec![Ramp {
                up: entry >> 30 & 1 != 0,
                steps: entry >> 20 & 0x3ff,
                cycle: entry >> 10 & 0x3ff,
                scale: entry & 0x3ff,
            }]
        };
        let duty = self.r[base + 8];
        let channel = &mut self.channels[n];
        channel.latch = NEVER;
        if std::mem::take(&mut channel.start) {
            channel.duty = duty;
            channel.ramps = ramps;
            channel.ramps.reverse();
            self.pace(s.now, n);
        }
        self.show(s, p, n);
    }

    /// Schedules the next step of a ramp, or announces the end.
    fn pace(&mut self, now: Ps, n: usize) {
        let period = self.timers[self.timer_of(n)].period;
        let channel = &mut self.channels[n];
        while channel.ramps.last().is_some_and(|ramp| ramp.steps == 0) {
            channel.ramps.pop();
        }
        match channel.ramps.last() {
            Some(ramp) if period != 0 => channel.step = now + period * ramp.cycle.max(1) as u64,
            Some(_) => channel.step = NEVER,
            None => {
                channel.step = NEVER;
                self.raw |= 1 << (self.layout.ramp_done + n as u32);
            }
        }
    }

    fn step(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        let channel = &mut self.channels[n];
        if let Some(ramp) = channel.ramps.last_mut() {
            let by = ramp.scale << 4;
            let duty = match ramp.up {
                true => channel.duty.wrapping_add(by),
                false => channel.duty.wrapping_sub(by),
            };
            channel.duty = duty & 0x1ff_ffff;
            ramp.steps -= 1;
        }
        self.show(s, p, n);
        self.pace(s.now, n);
    }

    pub fn read(&mut self, s: &Sys, offset: u32) -> u32 {
        self.overflows(s.now);
        match offset {
            _ if offset < 0x14 * self.layout.channels as u32 && offset % 0x14 == 0x10 => {
                self.channels[offset as usize / 0x14].duty
            }
            _ if (self.layout.timers..self.timers_end()).contains(&offset) && offset & 4 != 0 => {
                let timer = &self.timers[(offset - self.layout.timers) as usize / 8];
                match timer.period {
                    0 => 0,
                    period => {
                        let into = (s.now - timer.start) % period;
                        (into as u128 * (1 << timer.resolution) / period as u128) as u32
                    }
                }
            }
            _ if offset == self.layout.interrupts => self.raw,
            _ if offset == self.layout.interrupts + 4 => self.raw & self.enabled(),
            0x100..=0x15f if s.c6() && offset & 0xf == 0xc => {
                self.gamma[(offset as usize - 0x100) / 16][self.r[offset - 4] as usize & 15]
            }
            _ => self.r[offset & 0x1fc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        self.overflows(s.now);
        match offset {
            _ if offset < 0x14 * self.layout.channels as u32 => self.write_channel(s, p, offset, value),
            _ if (self.layout.timers..self.timers_end()).contains(&offset) => {
                if offset & 4 != 0 {
                    return;
                }
                let layout = self.layout;
                let n = (offset - layout.timers) as usize / 8;
                let old = self.r.store(offset, value & !layout.update.mask());
                // Reset and pause act at once, divider and resolution when the update bit is
                // written.
                let switched = (old ^ value) & (layout.reset.mask() | layout.pause.mask()) != 0;
                if layout.update.on(value) || switched || self.at_once && n < TIMERS {
                    self.timer_setup(s, p, n);
                }
            }
            _ if offset == self.layout.interrupts + 12 => {
                self.raw &= !value;
                for (n, timer) in self.timers.iter_mut().enumerate() {
                    if value >> n & 1 != 0 {
                        timer.seen = s.now;
                    }
                }
            }
            0x100..=0x15f if s.c6() => {
                self.r.store(offset, value);
                if offset & 0xf == 0 {
                    self.gamma[(offset as usize - 0x100) / 16][self.r[offset + 4] as usize & 15] = value;
                }
            }
            _ => {
                self.r.store(offset & 0x1fc, value);
                self.retime(s, p);
            }
        }
        self.update_interrupt(s);
        self.arm(s);
    }

    fn write_channel(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        let n = offset as usize / 0x14;
        let at_once = self.at_once && n < self.layout.group;
        match offset % 0x14 {
            0 => {
                self.r.store(offset, value & !(UPDATE.mask() | OVERFLOW_RESET.mask()));
                if OVERFLOW_RESET.on(value) {
                    self.channels[n].count = NEVER;
                }
                if at_once {
                    self.channels[n].conf0 = value;
                    self.channels[n].hpoint = self.r[offset + 4];
                    self.show(s, p, n);
                } else if UPDATE.on(value) {
                    self.channels[n].conf0 = value;
                    self.channels[n].hpoint = self.r[offset + 4];
                    let timer = self.timers[self.timer_of(n)];
                    // New settings wait for the end of the period; a stopped timer has none to
                    // wait for.
                    let shift = ((timer.period as u128 * self.channels[n].hpoint as u128) >> timer.resolution) as Ps;
                    self.channels[n].latch = match timer.period {
                        0 => s.now,
                        period => timer.next(s.now) + shift % period,
                    };
                    if OVERFLOW_ENABLE.on(value) && timer.period != 0 {
                        self.channels[n].count = timer.next(s.now) + OVERFLOW_NUMBER.get(value) as u64 * timer.period;
                    }
                }
            }
            0xc => {
                self.r.store(offset, value & !START.mask());
                self.channels[n].start |= START.on(value);
                if START.on(value) && at_once {
                    let timer = self.timers[self.timer_of(n)];
                    self.channels[n].hpoint = self.r[offset - 8];
                    self.channels[n].latch = if timer.period == 0 { s.now } else { timer.next(s.now) };
                }
            }
            // The current duty is read only.
            0x10 => {}
            _ => {
                self.r.store(offset, value);
            }
        }
    }

    /// The clock behind the timers changed.
    pub fn retime(&mut self, s: &mut Sys, p: &mut Pins) {
        for n in 0..self.timers.len() {
            if self.timers[n].period != 0 {
                self.timer_setup(s, p, n);
            }
        }
        self.arm(s);
    }
}
