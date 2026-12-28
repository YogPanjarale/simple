//! Timer groups of the ESP32: two general timers, the LACT timer behind
//! `esp_timer`, the main watchdog, and the counter that measures the slow
//! clocks against the crystal.

use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::{periods, ticks, when, Scope, Source, Sys};
use crate::timg::WKEY;
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER};

/// Register offsets of one counter; all three have the same bits.
struct Map {
    config: u32,
    lo: u32,
    update: u32,
    alarm: u32,
    load: u32,
    go: u32,
}
const T0: Map = Map {
    config: TIMG_T0CONFIG_REG,
    lo: TIMG_T0LO_REG,
    update: TIMG_T0UPDATE_REG,
    alarm: TIMG_T0ALARMLO_REG,
    load: TIMG_T0LOADLO_REG,
    go: TIMG_T0LOAD_REG,
};
const T1: Map = Map {
    config: TIMG_T1CONFIG_REG,
    lo: TIMG_T1LO_REG,
    update: TIMG_T1UPDATE_REG,
    alarm: TIMG_T1ALARMLO_REG,
    load: TIMG_T1LOADLO_REG,
    go: TIMG_T1LOAD_REG,
};
const LACT: Map = Map {
    config: TIMG_LACTCONFIG_REG,
    lo: TIMG_LACTLO_REG,
    update: TIMG_LACTUPDATE_REG,
    alarm: TIMG_LACTALARMLO_REG,
    load: TIMG_LACTLOADLO_REG,
    go: TIMG_LACTLOAD_REG,
};
const MAPS: [Map; 3] = [T0, T1, LACT];
/// Bits of the interrupt registers.
const RAW: [u32; 3] = [1, 2, 8];
const RAW_WDT: u32 = 4;

#[derive(Clone, Copy, Default)]
struct Count {
    base: u64,
    at: Ps,
    latched: u64,
}

pub struct Timg {
    n: usize,
    r: Regs,
    c: [Count; 3],
    stage: usize,
    fed: Ps,
    locked: bool,
    cal_at: Ps,
    cal_value: u32,
    /// Time of the last reset.
    since: Ps,
    asleep: bool,
}

impl Timg {
    pub fn new(s: &Sys, n: usize) -> Timg {
        Timg {
            n,
            r: Regs::new(s.table, "TIMERGROUP0", 0x100),
            c: [Count {
                at: s.now,
                ..Count::default()
            }; 3],
            stage: 0,
            fed: s.now,
            locked: false,
            cal_at: NEVER,
            cal_value: 0,
            since: s.now,
            asleep: false,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, flash_boot: bool) {
        *self = Timg::new(s, self.n);
        for i in 0..3 {
            s.cancel(self.slot(i));
        }
        if !(flash_boot && self.n == 0) {
            self.r.set(TIMG_WDTCONFIG0_REG, TIMG_WDT_FLASHBOOT_MOD_EN, 0);
        }
        self.arm_wdt(s);
        self.lines(s);
    }

    fn slot(&self, i: usize) -> Source {
        match i {
            2 => Source::Tg0Lact.plus(self.n),
            _ => Source::Tg0T0.plus(2 * self.n + i),
        }
    }

    // Counters

    fn hz(&self, s: &Sys, i: usize) -> u64 {
        // Dividers 0 and 1 mean 65536 and 2.
        let d = match TIMG_T0_DIVIDER.get(self.r[MAPS[i].config]) {
            0 => 65536,
            1 => 2,
            d => d as u64,
        };
        s.hz.apb / d
    }

    fn count(&self, s: &Sys, i: usize) -> u64 {
        let (c, k) = (self.r[MAPS[i].config], &self.c[i]);
        if !TIMG_T0_EN.on(c) || self.asleep {
            return k.base;
        }
        let n = ticks(s.now.saturating_sub(k.at), self.hz(s, i));
        if TIMG_T0_INCREASE.on(c) {
            k.base.wrapping_add(n)
        } else {
            k.base.wrapping_sub(n)
        }
    }

    fn rebase(&mut self, s: &Sys, i: usize) {
        (self.c[i].base, self.c[i].at) = (self.count(s, i), s.now);
    }
    /// Fold elapsed time in before the clock changes.
    pub fn rebase_all(&mut self, s: &Sys) {
        (0..3).for_each(|i| self.rebase(s, i));
    }
    pub fn retime(&mut self, s: &mut Sys) {
        (0..3).for_each(|i| self.arm(s, i));
        self.arm_wdt(s);
    }
    pub fn sleep(&mut self, s: &mut Sys, on: bool) {
        self.rebase_all(s);
        self.asleep = on;
        self.fed = s.now;
        self.retime(s);
    }

    fn pair(&self, off: u32) -> u64 {
        (self.r[off + 4] as u64) << 32 | self.r[off] as u64
    }

    fn arm(&mut self, s: &mut Sys, i: usize) {
        let c = self.r[MAPS[i].config];
        if !TIMG_T0_EN.on(c) || !TIMG_T0_ALARM_EN.on(c) || self.asleep {
            return s.cancel(self.slot(i));
        }
        let (now, goal) = (self.c[i].base, self.pair(MAPS[i].alarm));
        let n = if TIMG_T0_INCREASE.on(c) {
            goal.saturating_sub(now)
        } else {
            now.saturating_sub(goal)
        };
        let t = self.c[i].at.saturating_add(when(n, self.hz(s, i)));
        s.at(self.slot(i), t.max(s.now));
    }

    pub fn fire(&mut self, s: &mut Sys, i: usize) {
        let c = self.r[MAPS[i].config];
        self.rebase(s, i);
        if TIMG_T0_AUTORELOAD.on(c) {
            self.c[i].base = self.pair(MAPS[i].load);
        }
        // The alarm disarms itself; software enables it again.
        self.r.set(MAPS[i].config, TIMG_T0_ALARM_EN, 0);
        if TIMG_T0_LEVEL_INT_EN.on(c) {
            self.r[TIMG_INT_RAW_TIMERS_REG] |= RAW[i];
        }
        if TIMG_T0_EDGE_INT_EN.on(c) {
            s.find(Severity::Note, "edge-interrupt", i as u32, || {
                "edge type timer interrupts are not modelled: use the level type".into()
            });
        }
        self.lines(s);
        self.arm(s, i);
    }

    fn lines(&mut self, s: &mut Sys) {
        let st = self.r[TIMG_INT_RAW_TIMERS_REG] & self.r[TIMG_INT_ENA_TIMERS_REG];
        let first = if self.n == 0 {
            ETS_TG0_T0_LEVEL_INTR_SOURCE
        } else {
            ETS_TG1_T0_LEVEL_INTR_SOURCE
        };
        for i in 0..4 {
            // T0, T1, watchdog, LACT: the order of the interrupt matrix.
            s.set_irq(first + i, st >> i & 1 != 0);
        }
    }

    // Watchdog

    fn arm_wdt(&mut self, s: &mut Sys) {
        let c = self.r[TIMG_WDTCONFIG0_REG];
        let d = Source::Tg0Wdt.plus(self.n);
        if !(TIMG_WDT_EN.on(c) || TIMG_WDT_FLASHBOOT_MOD_EN.on(c)) || self.asleep {
            return s.cancel(d);
        }
        let hold = self.r[TIMG_WDTCONFIG2_REG + 4 * self.stage as u32];
        let pre = TIMG_WDT_CLK_PRESCALE.get(self.r[TIMG_WDTCONFIG1_REG]).max(1);
        let t = self.fed.saturating_add(periods(hold as u64 * pre as u64, s.hz.apb));
        s.at(d, t.max(s.now));
    }

    pub fn fire_wdt(&mut self, s: &mut Sys) {
        let c = self.r[TIMG_WDTCONFIG0_REG];
        // In flash boot protection the first stage resets the digital core.
        let action = if TIMG_WDT_EN.on(c) {
            [TIMG_WDT_STG0, TIMG_WDT_STG1, TIMG_WDT_STG2, TIMG_WDT_STG3][self.stage].get(c)
        } else {
            3
        };
        self.fed = s.now;
        self.stage = (self.stage + 1) % 4;
        match action {
            1 if TIMG_WDT_LEVEL_INT_EN.on(c) => {
                self.r[TIMG_INT_RAW_TIMERS_REG] |= RAW_WDT;
                self.lines(s);
            }
            // Group 0 looks after the PRO CPU, group 1 after the APP CPU.
            2 if self.n == 0 => return s.ask_reset(Scope::Cpu, 11),
            2 => {
                s.reset_second = Some(11);
                s.end = true;
            }
            3 => return s.ask_reset(Scope::Core, 7 + self.n as u8),
            _ => {}
        }
        self.arm_wdt(s);
    }

    // Calibration

    fn calibrate(&mut self, s: &Sys) {
        let Some(xtal) = self.measure(s) else {
            // No such clock: the counter waits for ever.
            self.cal_at = NEVER;
            return;
        };
        self.cal_value = xtal as u32;
        self.cal_at = s.now + periods(xtal.max(1), s.hz.xtal);
    }

    /// Crystal cycles in RTC_CALI_MAX cycles of the selected slow clock.
    fn measure(&self, s: &Sys) -> Option<u64> {
        let c = self.r[TIMG_RTCCALICFG_REG];
        let hz = s.hz.cali[TIMG_RTC_CALI_CLK_SEL.get(c) as usize];
        (hz != 0).then(|| TIMG_RTC_CALI_MAX.get(c) as u64 * s.hz.xtal / hz)
    }

    /// The result, once there is one. After a reset the counter measures again and again without
    /// being told to; the mask ROM tells from that which crystal is fitted.
    fn calibrated(&self, s: &Sys) -> Option<u32> {
        if s.now >= self.cal_at {
            return Some(self.cal_value);
        }
        let cycling = TIMG_RTC_CALI_START_CYCLING.on(self.r[TIMG_RTCCALICFG_REG]) && self.cal_at == NEVER;
        let value = self.measure(s).filter(|_| cycling)?;
        (s.now >= self.since + periods(value.max(1), s.hz.xtal)).then_some(value as u32)
    }

    // Registers

    pub fn read(&mut self, s: &mut Sys, off: u32) -> u32 {
        let done = s.now >= self.cal_at;
        for (m, c) in MAPS.iter().zip(&self.c) {
            if off == m.lo {
                return c.latched as u32;
            }
            if off == m.lo + 4 {
                return (c.latched >> 32) as u32;
            }
        }
        match off {
            TIMG_INT_ST_TIMERS_REG => self.r[TIMG_INT_RAW_TIMERS_REG] & self.r[TIMG_INT_ENA_TIMERS_REG],
            TIMG_RTCCALICFG_REG => {
                self.r[off] & !TIMG_RTC_CALI_RDY.mask()
                    | TIMG_RTC_CALI_RDY.put((done || TIMG_RTC_CALI_START_CYCLING.on(self.r[off])) as u32)
            }
            TIMG_RTCCALICFG1_REG => self.calibrated(s).map_or(0, |value| TIMG_RTC_CALI_VALUE.put(value) | 1),
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        for i in 0..3 {
            let m = &MAPS[i];
            if off == m.config || off == m.alarm || off == m.alarm + 4 {
                self.rebase(s, i);
                self.r.store(off, v);
                return self.arm(s, i);
            }
            if off == m.update {
                self.c[i].latched = self.count(s, i);
                return;
            }
            if off == m.go {
                (self.c[i].base, self.c[i].at) = (self.pair(m.load), s.now);
                return self.arm(s, i);
            }
        }
        match off {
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
                // The counter stands at zero while the watchdog is off.
                if TIMG_WDT_EN.on(v) && !TIMG_WDT_EN.on(old)
                    || TIMG_WDT_FLASHBOOT_MOD_EN.on(v)
                        && old & (TIMG_WDT_EN.mask() | TIMG_WDT_FLASHBOOT_MOD_EN.mask()) == 0
                {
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
