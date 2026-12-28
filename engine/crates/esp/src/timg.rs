//! Timer groups: one general timer (two on the S3), the main watchdog and, in group 0, the
//! counter that measures the slow clocks against the crystal.

use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, ticks, when, Model, Scope, Source, Sys};
use silicon::time::{Ps, NEVER};

pub const WKEY: u32 = 0x50d8_3aa1;

/// Distance of the registers of the two timers.
const STEP: u32 = 0x24;

#[derive(Clone, Copy)]
struct Timer {
    base: u64,
    at: Ps,
    latched: u64,
}

pub struct Timg {
    n: usize,
    r: Regs,
    /// Interrupt sources of the timers, then of the watchdog.
    irq: Vec<u8>,
    t: Vec<Timer>,
    // Watchdog.
    stage: usize,
    fed: Ps,
    locked: bool,
    // Calibration.
    cal_at: Ps,
    cal_value: u32,
    cal_dead: bool,
    asleep: bool,
}

impl Timg {
    pub fn new(s: &Sys, n: usize) -> Self {
        let irq = match (s.model, n) {
            (Model::C6, 0) => vec![c6::ETS_TG0_T0_LEVEL_INTR_SOURCE, c6::ETS_TG0_WDT_LEVEL_INTR_SOURCE],
            (Model::C6, _) => vec![c6::ETS_TG1_T0_LEVEL_INTR_SOURCE, c6::ETS_TG1_WDT_LEVEL_INTR_SOURCE],
            (Model::S3, 0) => vec![
                s3::ETS_TG0_T0_LEVEL_INTR_SOURCE,
                s3::ETS_TG0_T1_LEVEL_INTR_SOURCE,
                s3::ETS_TG0_WDT_LEVEL_INTR_SOURCE,
            ],
            (Model::S3, _) => vec![
                s3::ETS_TG1_T0_LEVEL_INTR_SOURCE,
                s3::ETS_TG1_T1_LEVEL_INTR_SOURCE,
                s3::ETS_TG1_WDT_LEVEL_INTR_SOURCE,
            ],
            (Model::C3, 0) => vec![c3::ETS_TG0_T0_LEVEL_INTR_SOURCE, c3::ETS_TG0_WDT_LEVEL_INTR_SOURCE],
            (Model::C3, _) => vec![c3::ETS_TG1_T0_LEVEL_INTR_SOURCE, c3::ETS_TG1_WDT_LEVEL_INTR_SOURCE],
            (Model::Esp32, _) => unreachable!("it has timers of its own"),
        };
        let t = vec![
            Timer {
                base: 0,
                at: s.now,
                latched: 0
            };
            irq.len() - 1
        ];
        Timg {
            n,
            r: Regs::new(s.table, "TIMERGROUP0", 0x100),
            irq,
            t,
            stage: 0,
            fed: s.now,
            locked: false,
            cal_at: NEVER,
            cal_value: 0,
            cal_dead: false,
            asleep: false,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, flash_boot: bool) {
        *self = Timg::new(s, self.n);
        for i in 0..self.t.len() {
            s.cancel(self.slot(i));
        }
        // The main watchdog of group 0 guards flash boot until the bootloader
        // turns that off.
        if !(flash_boot && self.n == 0) {
            self.r.set(TIMG_WDTCONFIG0_REG, TIMG_WDT_FLASHBOOT_MOD_EN, 0);
        }
        self.arm_wdt(s);
        for i in &self.irq {
            s.set_irq(*i, false);
        }
    }

    // Timer

    /// Deadline of a timer.
    fn slot(&self, i: usize) -> Source {
        [Source::Tg0T0, Source::Tg1T0][self.n].plus(i)
    }
    fn conf(&self, i: usize) -> u32 {
        self.r[TIMG_T0CONFIG_REG + STEP * i as u32]
    }
    /// A 54-bit value from the pair of registers that starts at `off`.
    fn pair(&self, i: usize, off: u32) -> u64 {
        let off = off + STEP * i as u32;
        (self.r[off + 4] as u64) << 32 | self.r[off] as u64
    }

    fn timer_hz(&self, s: &Sys, i: usize) -> u64 {
        let c = self.conf(i);
        let src = if !s.c6() && TIMG_T0_USE_XTAL.on(c) {
            s.hz.xtal
        } else {
            s.hz.timer[self.n]
        };
        // Dividers 0 and 1 mean 65536 and 2.
        let d = match TIMG_T0_DIVIDER.get(c) {
            0 => 65536,
            1 => 2,
            d => d as u64,
        };
        src / d
    }

    fn count(&self, s: &Sys, i: usize) -> u64 {
        let (c, t) = (self.conf(i), &self.t[i]);
        if !TIMG_T0_EN.on(c) || self.asleep {
            return t.base;
        }
        let n = ticks(s.now.saturating_sub(t.at), self.timer_hz(s, i));
        (if TIMG_T0_INCREASE.on(c) {
            t.base.wrapping_add(n)
        } else {
            t.base.wrapping_sub(n)
        }) & ((1 << 54) - 1)
    }

    fn rebase_one(&mut self, s: &Sys, i: usize) {
        self.t[i].base = self.count(s, i);
        self.t[i].at = s.now;
    }
    /// Fold elapsed time into `base` before anything it depends on changes.
    pub fn rebase(&mut self, s: &Sys) {
        (0..self.t.len()).for_each(|i| self.rebase_one(s, i));
    }

    pub fn retime(&mut self, s: &mut Sys) {
        (0..self.t.len()).for_each(|i| self.arm_timer(s, i));
        self.arm_wdt(s);
    }

    pub fn sleep(&mut self, s: &mut Sys, on: bool) {
        self.rebase(s);
        self.asleep = on;
        self.fed = s.now;
        self.retime(s);
    }

    fn arm_timer(&mut self, s: &mut Sys, i: usize) {
        let c = self.conf(i);
        let d = self.slot(i);
        if !TIMG_T0_EN.on(c) || !TIMG_T0_ALARM_EN.on(c) || self.asleep {
            return s.cancel(d);
        }
        let (now, goal) = (self.t[i].base, self.pair(i, TIMG_T0ALARMLO_REG));
        let n = if TIMG_T0_INCREASE.on(c) {
            goal.saturating_sub(now)
        } else {
            now.saturating_sub(goal)
        };
        let t = self.t[i].at + when(n, self.timer_hz(s, i));
        s.at(d, t.max(s.now));
    }

    pub fn fire_timer(&mut self, s: &mut Sys, i: usize) {
        self.rebase_one(s, i);
        if TIMG_T0_AUTORELOAD.on(self.conf(i)) {
            self.t[i].base = self.pair(i, TIMG_T0LOADLO_REG);
        }
        // The alarm disarms itself; software (or auto reload code) re-enables.
        self.r.set(TIMG_T0CONFIG_REG + STEP * i as u32, TIMG_T0_ALARM_EN, 0);
        self.r[TIMG_INT_RAW_TIMERS_REG] |= 1 << i;
        self.lines(s);
        self.arm_timer(s, i);
    }

    fn lines(&mut self, s: &mut Sys) {
        let st = self.r[TIMG_INT_RAW_TIMERS_REG] & self.r[TIMG_INT_ENA_TIMERS_REG];
        for (i, q) in self.irq.iter().enumerate() {
            s.set_irq(*q, st >> i & 1 != 0);
        }
    }

    // Watchdog

    fn stage_action(&self) -> u32 {
        let c = self.r[TIMG_WDTCONFIG0_REG];
        [TIMG_WDT_STG0, TIMG_WDT_STG1, TIMG_WDT_STG2, TIMG_WDT_STG3][self.stage].get(c)
    }

    fn arm_wdt(&mut self, s: &mut Sys) {
        let c = self.r[TIMG_WDTCONFIG0_REG];
        let d = Source::Tg0Wdt.plus(self.n);
        let boot = TIMG_WDT_FLASHBOOT_MOD_EN.on(c);
        if !(TIMG_WDT_EN.on(c) || boot) || self.asleep {
            return s.cancel(d);
        }
        let hold = self.r[TIMG_WDTCONFIG2_REG + 4 * self.stage as u32];
        let pre = TIMG_WDT_CLK_PRESCALE.get(self.r[TIMG_WDTCONFIG1_REG]).max(1);
        let src = if !s.c6() && TIMG_WDT_USE_XTAL.on(c) {
            s.hz.xtal
        } else {
            s.hz.wdt[self.n]
        };
        let t = self.fed.saturating_add(periods(hold as u64 * pre as u64, src));
        s.at(d, t.max(s.now));
    }

    pub fn fire_wdt(&mut self, s: &mut Sys) {
        let boot = !TIMG_WDT_EN.on(self.r[TIMG_WDTCONFIG0_REG]);
        // In flash boot protection the first stage resets the core.
        let action = if boot { 3 } else { self.stage_action() };
        self.fed = s.now;
        self.stage = (self.stage + 1) % 4;
        let n = self.n as u8;
        match action {
            1 => {
                self.r[TIMG_INT_RAW_TIMERS_REG] |= 1 << self.t.len();
                self.lines(s);
            }
            2 => return s.ask_reset(Scope::Cpu, if n == 0 { 0x0b } else { 0x11 }),
            3 => return s.ask_reset(Scope::Core, 7 + n),
            _ => {}
        }
        self.arm_wdt(s);
    }

    // Calibration

    fn calibrate(&mut self, s: &Sys) {
        let c = self.r[TIMG_RTCCALICFG_REG];
        let n = TIMG_RTC_CALI_MAX.get(c) as u64;
        let hz = s.hz.cali[TIMG_RTC_CALI_CLK_SEL.get(c) as usize];
        self.cal_dead = hz == 0;
        let limit = TIMG_RTC_CALI_TIMEOUT_THRES.get(self.r[TIMG_RTCCALICFG2_REG]) as u64;
        let xtal = (n * s.hz.xtal).checked_div(hz).unwrap_or(limit);
        self.cal_value = xtal as u32;
        self.cal_at = s.now + periods(xtal.max(1), s.hz.xtal);
    }

    /// The timer a register belongs to, and its offset as for timer 0.
    fn split(&self, off: u32) -> (usize, u32) {
        if self.t.len() > 1 && (STEP..2 * STEP).contains(&off) {
            (1, off - STEP)
        } else {
            (0, off)
        }
    }

    pub fn read(&mut self, s: &mut Sys, off: u32) -> u32 {
        let done = s.now >= self.cal_at;
        let (i, reg) = self.split(off);
        match reg {
            TIMG_T0LO_REG => self.t[i].latched as u32,
            TIMG_T0HI_REG => (self.t[i].latched >> 32) as u32,
            TIMG_INT_ST_TIMERS_REG => self.r[TIMG_INT_RAW_TIMERS_REG] & self.r[TIMG_INT_ENA_TIMERS_REG],
            TIMG_RTCCALICFG_REG => {
                let cycling = TIMG_RTC_CALI_START_CYCLING.on(self.r[off]);
                self.r[off] | TIMG_RTC_CALI_RDY.put((done && !self.cal_dead || cycling) as u32)
            }
            TIMG_RTCCALICFG1_REG => {
                TIMG_RTC_CALI_VALUE.put(if done && !self.cal_dead { self.cal_value } else { 0 })
                    | (done && !self.cal_dead) as u32
            }
            TIMG_RTCCALICFG2_REG => self.r[off] | (done && self.cal_dead) as u32,
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        let (i, reg) = self.split(off);
        match reg {
            TIMG_T0UPDATE_REG => self.t[i].latched = self.count(s, i),
            TIMG_T0CONFIG_REG | TIMG_T0ALARMLO_REG | TIMG_T0ALARMHI_REG => {
                self.rebase_one(s, i);
                self.r.store(off, v);
                self.arm_timer(s, i);
            }
            TIMG_T0LOAD_REG => {
                (self.t[i].base, self.t[i].at) = (self.pair(i, TIMG_T0LOADLO_REG), s.now);
                self.arm_timer(s, i);
            }
            TIMG_INT_ENA_TIMERS_REG => {
                self.r.store(off, v);
                self.lines(s);
            }
            TIMG_INT_CLR_TIMERS_REG => {
                self.r[TIMG_INT_RAW_TIMERS_REG] &= !v;
                self.lines(s);
            }
            TIMG_INT_RAW_TIMERS_REG => {}
            TIMG_WDTWPROTECT_REG => {
                self.r[off] = v;
                self.locked = v != WKEY;
            }
            TIMG_WDTCONFIG0_REG..=TIMG_WDTFEED_REG if self.locked => {}
            TIMG_WDTFEED_REG => {
                (self.stage, self.fed) = (0, s.now);
                self.arm_wdt(s);
            }
            TIMG_WDTCONFIG0_REG => {
                let old = self.r.store(off, v);
                let on = |v| TIMG_WDT_EN.on(v) || TIMG_WDT_FLASHBOOT_MOD_EN.on(v);
                // The counter stands at zero while the watchdog is off.
                if on(v) && (!on(old) || !TIMG_WDT_EN.on(old) && TIMG_WDT_EN.on(v)) {
                    (self.stage, self.fed) = (0, s.now);
                }
                self.arm_wdt(s);
            }
            TIMG_WDTCONFIG1_REG..=TIMG_WDTCONFIG5_REG => {
                self.r.store(off, v);
                self.arm_wdt(s);
            }
            TIMG_RTCCALICFG_REG => {
                let old = self.r.store(off, v);
                if TIMG_RTC_CALI_START.on(v) && !TIMG_RTC_CALI_START.on(old) {
                    self.calibrate(s);
                } else if !TIMG_RTC_CALI_START.on(v) {
                    self.cal_at = NEVER;
                }
            }
            _ if off < self.r.bytes() => {
                self.r.store(off, v);
            }
            _ => {}
        }
    }
}
