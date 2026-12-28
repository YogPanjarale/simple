//! SYSTIMER: two 52-bit counters at 16 MHz and three alarms. ESP-IDF uses one
//! counter for `esp_timer` and the other for the FreeRTOS tick.

use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{ticks, when, Source, Sys};
use silicon::time::Ps;

const HZ: u64 = 16_000_000;
const MASK: u64 = (1 << 52) - 1;

#[derive(Clone, Copy, Default)]
struct Unit {
    /// Counter value at `at`.
    base: u64,
    at: Ps,
    run: bool,
    latched: u64,
}

#[derive(Clone, Copy, Default)]
struct Alarm {
    target: u64,
    period: u64,
    /// Fired already for the loaded target.
    done: bool,
}

pub struct SysTimer {
    r: Regs,
    unit: [Unit; 2],
    alarm: [Alarm; 3],
    raw: u32,
    irq: [u8; 3],
    asleep: bool,
}

impl SysTimer {
    pub fn new(s: &Sys) -> Self {
        let first = s.each(
            c3::ETS_SYSTIMER_TARGET0_INTR_SOURCE,
            c6::ETS_SYSTIMER_TARGET0_INTR_SOURCE,
            s3::ETS_SYSTIMER_TARGET0_INTR_SOURCE,
        );
        let irq = [first, first + 1, first + 2];
        let mut t = SysTimer {
            r: Regs::new(s.table, "SYSTIMER", 0x100),
            unit: [Unit::default(); 2],
            alarm: [Alarm::default(); 3],
            raw: 0,
            irq,
            asleep: false,
        };
        t.unit[0].run = true;
        t
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = SysTimer::new(s);
        for u in &mut self.unit {
            u.at = s.now;
        }
        for (i, irq) in self.irq.iter().enumerate() {
            s.cancel(Source::SysTimer0.plus(i));
            s.set_irq(*irq, false);
        }
    }

    fn count(&self, u: usize, now: Ps) -> u64 {
        let u = &self.unit[u];
        (u.base + if u.run { ticks(now - u.at, HZ) } else { 0 }) & MASK
    }

    /// Restart a unit's arithmetic from the present value.
    fn rebase(&mut self, u: usize, now: Ps, run: bool) {
        let c = self.count(u, now);
        let u = &mut self.unit[u];
        // Keep the phase of the running 16 MHz clock.
        if !(u.run && run) {
            (u.base, u.at) = (c, now);
        }
        u.run = run;
    }

    fn unit_enables(&mut self, now: Ps) {
        let c = self.r[SYSTIMER_CONF_REG];
        for (u, f) in [SYSTIMER_TIMER_UNIT0_WORK_EN, SYSTIMER_TIMER_UNIT1_WORK_EN]
            .into_iter()
            .enumerate()
        {
            self.rebase(u, now, f.on(c) && !self.asleep);
        }
    }

    /// The 16 MHz clock stops in light sleep.
    pub fn sleep(&mut self, s: &mut Sys, on: bool) {
        self.asleep = on;
        self.unit_enables(s.now);
        self.arm(s);
    }

    fn conf(&self, i: usize) -> (usize, bool, bool) {
        let c = self.r[SYSTIMER_TARGET0_CONF_REG + 4 * i as u32];
        let on = Field(SYSTIMER_TARGET0_WORK_EN.0 - i as u8, 1).on(self.r[SYSTIMER_CONF_REG]);
        (
            SYSTIMER_TARGET0_TIMER_UNIT_SEL.get(c) as usize,
            SYSTIMER_TARGET0_PERIOD_MODE.on(c),
            on,
        )
    }

    fn arm(&mut self, s: &mut Sys) {
        for i in 0..3 {
            let (u, period, on) = self.conf(i);
            let a = self.alarm[i];
            let d = Source::SysTimer0.plus(i);
            if !on || !self.unit[u].run || (!period && a.done) || (period && a.period == 0) {
                s.cancel(d);
                continue;
            }
            let unit = &self.unit[u];
            // Alarms already passed fire at once.
            let t = unit.at + when(a.target.saturating_sub(unit.base), HZ);
            s.at(d, t.max(s.now));
        }
    }

    pub fn fire(&mut self, s: &mut Sys, i: usize) {
        let (_, period, _) = self.conf(i);
        self.raw |= 1 << i;
        if period {
            self.alarm[i].target += self.alarm[i].period;
        } else {
            self.alarm[i].done = true;
        }
        self.lines(s);
        self.arm(s);
    }

    fn lines(&mut self, s: &mut Sys) {
        let st = self.raw & self.r[SYSTIMER_INT_ENA_REG];
        for (i, irq) in self.irq.iter().enumerate() {
            s.set_irq(*irq, st >> i & 1 != 0);
        }
    }

    pub fn read(&mut self, s: &mut Sys, off: u32) -> u32 {
        match off {
            // Snapshots are ready by the time software can look.
            SYSTIMER_UNIT0_OP_REG | SYSTIMER_UNIT1_OP_REG => SYSTIMER_TIMER_UNIT0_VALUE_VALID.mask(),
            SYSTIMER_UNIT0_VALUE_HI_REG => (self.unit[0].latched >> 32) as u32,
            SYSTIMER_UNIT0_VALUE_LO_REG => self.unit[0].latched as u32,
            SYSTIMER_UNIT1_VALUE_HI_REG => (self.unit[1].latched >> 32) as u32,
            SYSTIMER_UNIT1_VALUE_LO_REG => self.unit[1].latched as u32,
            SYSTIMER_INT_RAW_REG => self.raw,
            SYSTIMER_INT_ST_REG => self.raw & self.r[SYSTIMER_INT_ENA_REG],
            _ if off < self.r.bytes() => self.r[off],
            _ => {
                let _ = s;
                0
            }
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        match off {
            SYSTIMER_CONF_REG => {
                self.r.store(off, v);
                self.unit_enables(s.now);
                self.arm(s);
            }
            SYSTIMER_UNIT0_OP_REG | SYSTIMER_UNIT1_OP_REG => {
                let u = (off - SYSTIMER_UNIT0_OP_REG) as usize / 4;
                if SYSTIMER_TIMER_UNIT0_UPDATE.on(v) {
                    self.unit[u].latched = self.count(u, s.now);
                }
            }
            SYSTIMER_UNIT0_LOAD_REG | SYSTIMER_UNIT1_LOAD_REG => {
                let u = (off - SYSTIMER_UNIT0_LOAD_REG) as usize / 4;
                let o = 8 * u as u32;
                let base = (self.r[SYSTIMER_UNIT0_LOAD_HI_REG + o] as u64) << 32
                    | self.r[SYSTIMER_UNIT0_LOAD_LO_REG + o] as u64;
                (self.unit[u].base, self.unit[u].at) = (base, s.now);
                self.arm(s);
            }
            SYSTIMER_COMP0_LOAD_REG | SYSTIMER_COMP1_LOAD_REG | SYSTIMER_COMP2_LOAD_REG => {
                let i = (off - SYSTIMER_COMP0_LOAD_REG) as usize / 4;
                self.load(s, i);
            }
            SYSTIMER_TARGET0_CONF_REG | SYSTIMER_TARGET1_CONF_REG | SYSTIMER_TARGET2_CONF_REG => {
                let i = (off - SYSTIMER_TARGET0_CONF_REG) as usize / 4;
                let old = self.r.store(off, v);
                if (old ^ v) & SYSTIMER_TARGET0_PERIOD_MODE.mask() != 0 && self.conf(i).1 {
                    self.alarm[i].target = self.count(self.conf(i).0, s.now) + self.alarm[i].period;
                }
                self.arm(s);
            }
            SYSTIMER_INT_ENA_REG => {
                self.r.store(off, v);
                self.lines(s);
            }
            SYSTIMER_INT_CLR_REG => {
                self.raw &= !v;
                self.lines(s);
            }
            _ if off < self.r.bytes() => {
                self.r.store(off, v);
            }
            _ => {}
        }
    }

    fn load(&mut self, s: &mut Sys, i: usize) {
        let (u, period, _) = self.conf(i);
        let o = 8 * i as u32;
        self.alarm[i].period = SYSTIMER_TARGET0_PERIOD.get(self.r[SYSTIMER_TARGET0_CONF_REG + 4 * i as u32]) as u64;
        self.alarm[i].target = if period {
            self.count(u, s.now) + self.alarm[i].period
        } else {
            (self.r[SYSTIMER_TARGET0_HI_REG + o] as u64) << 32 | self.r[SYSTIMER_TARGET0_LO_REG + o] as u64
        };
        self.alarm[i].done = false;
        self.arm(s);
    }
}
