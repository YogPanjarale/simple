//! RTC_CNTL of the ESP32: resets, clock selection, the slow counter, the RTC
//! watchdog, the brownout detector and the sleep sequencer. RTC_IO, the pads
//! that stay alive in deep sleep, is here as well.

use crate::low::{Bod, BodCfg, Rwdt, SlowTimer, WdtCfg};
use crate::pins::{Pins, RtcPad};
use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::{Scope, Source, Sys};
use crate::timg::WKEY;
use silicon::time::Ps;

/// Wake-up sources, as numbered in RTC_CNTL_WAKEUP_ENA.
pub mod wake {
    pub const EXT0: u32 = 1 << 0;
    pub const EXT1: u32 = 1 << 1;
    pub const GPIO: u32 = 1 << 2;
    pub const TIMER: u32 = 1 << 3;
    pub const UART0: u32 = 1 << 6;
    pub const UART1: u32 = 1 << 7;
    pub const TOUCH: u32 = 1 << 8;
}

/// A sleep request.
#[derive(Clone, Copy, Debug)]
pub struct Nap {
    pub deep: bool,
    pub wake: u32,
    pub reject: u32,
    pub xtal_off: bool,
}

pub enum Effect {
    None,
    Clocks,
    Sleep(Nap),
    /// A core was stalled or released.
    Stall,
}

pub struct Rtc {
    pub r: Regs,
    pub timer: SlowTimer,
    wdt: Rwdt,
    pub bod: Bod,
    latch: u64,
    /// When TIME_VALID comes up.
    ready: Ps,
    locked: bool,
    pub asleep: bool,
}

impl Rtc {
    pub fn new(s: &Sys) -> Rtc {
        Rtc {
            r: Regs::new(s.table, "RTCCNTL", 0x140),
            timer: SlowTimer::default(),
            wdt: Rwdt::default(),
            bod: Bod::default(),
            latch: 0,
            ready: 0,
            locked: false,
            asleep: false,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, scope: Scope, reason: u8) {
        if scope >= Scope::System {
            self.r.reset();
            // WDT_WKEY comes up open.
            self.r[RTC_CNTL_WDTWPROTECT_REG] = WKEY;
            self.timer.zero(s);
            self.locked = false;
            self.bod.clear();
        }
        self.asleep = false;
        self.r
            .set(RTC_CNTL_RESET_STATE_REG, RTC_CNTL_RESET_CAUSE_PROCPU, reason as u32);
        if scope >= Scope::Core {
            // The APP CPU went down together with everything else.
            self.r
                .set(RTC_CNTL_RESET_STATE_REG, RTC_CNTL_RESET_CAUSE_APPCPU, reason as u32);
            // Flash boot protection is on again after each of these.
            self.r.set(RTC_CNTL_WDTCONFIG0_REG, RTC_CNTL_WDT_FLASHBOOT_MOD_EN, 1);
        }
        let c = self.wdt_cfg();
        self.wdt.feed(s, &c, 0);
        self.irq(s);
    }

    pub fn app_reason(&mut self, reason: u8) {
        self.r
            .set(RTC_CNTL_RESET_STATE_REG, RTC_CNTL_RESET_CAUSE_APPCPU, reason as u32);
    }

    /// Core held by the two-part stall code 0x86.
    pub fn stalled(&self, core: usize) -> bool {
        let (a, b) = (self.r[RTC_CNTL_OPTIONS0_REG], self.r[RTC_CNTL_SW_CPU_STALL_REG]);
        let (c0, c1) = if core == 0 {
            (RTC_CNTL_SW_STALL_PROCPU_C0.get(a), RTC_CNTL_SW_STALL_PROCPU_C1.get(b))
        } else {
            (RTC_CNTL_SW_STALL_APPCPU_C0.get(a), RTC_CNTL_SW_STALL_APPCPU_C1.get(b))
        };
        c1 << 2 | c0 == 0x86
    }

    // Clocks

    pub fn clocks(&self, s: &mut Sys, syscon: &Regs, period: u32) {
        let h = &mut s.hz;
        let k = self.r[RTC_CNTL_CLK_CONF_REG];
        let div = APB_CTRL_PRE_DIV_CNT.get(syscon[APB_CTRL_SYSCLK_CONF_REG]) as u64 + 1;
        h.pll = RTC_CNTL_SOC_CLK_SEL.get(k) == 1;
        (h.cpu, h.apb) = match RTC_CNTL_SOC_CLK_SEL.get(k) {
            1 => (
                [80_000_000, 160_000_000, 240_000_000, 240_000_000][period as usize & 3],
                80_000_000,
            ),
            2 => (h.rc_fast / div, h.rc_fast / div),
            _ => (h.xtal / div, h.xtal / div),
        };
        h.crypto = h.apb;
        h.timer = [h.apb; 2];
        h.wdt = [h.apb; 2];
        h.uart = [h.apb; 2];
        // The 8 MHz oscillator feeds the RTC through a fixed divider of 256.
        let d256 = h.rc_fast / 256;
        let x32 = s.xtal32k;
        h.slow = match RTC_CNTL_ANA_CLK_RTC_SEL.get(k) {
            1 => x32,
            2 => d256,
            _ => h.rc_slow,
        };
        h.cali = [h.slow, d256, x32, 0];
    }

    // Watchdog, brownout, alarm

    fn wdt_cfg(&self) -> WdtCfg {
        let c = self.r[RTC_CNTL_WDTCONFIG0_REG];
        let mut hold: [u32; 4] = std::array::from_fn(|i| self.r[RTC_CNTL_WDTCONFIG1_REG + 4 * i as u32]);
        // The watchdog of the later chips doubles its first stage, this one does not
        // (`rwdt_hal_config_stage` of ESP-IDF).
        hold[0] /= 2;
        WdtCfg {
            en: RTC_CNTL_WDT_EN.on(c),
            flashboot: RTC_CNTL_WDT_FLASHBOOT_MOD_EN.on(c),
            pause_in_sleep: RTC_CNTL_WDT_PAUSE_IN_SLP.on(c),
            cpu_reset: RTC_CNTL_WDT_PROCPU_RESET_EN.on(c),
            action: [
                RTC_CNTL_WDT_STG0.get(c),
                RTC_CNTL_WDT_STG1.get(c),
                RTC_CNTL_WDT_STG2.get(c),
                RTC_CNTL_WDT_STG3.get(c),
            ],
            hold,
        }
    }
    pub fn arm_wdt(&mut self, s: &mut Sys) {
        let c = self.wdt_cfg();
        self.wdt.arm(s, &c, 0, self.asleep);
    }
    pub fn fire_wdt(&mut self, s: &mut Sys) {
        let c = self.wdt_cfg();
        if self.wdt.fire(s, &c, 0) {
            self.raise(s, RTC_CNTL_WDT_INT_RAW.mask());
        }
    }

    pub fn bod_level(&self) -> f64 {
        // `CONFIG_ESP_BROWNOUT_DET_LVL_SEL_n` texts in the IDF Kconfig file.
        [2.43, 2.48, 2.58, 2.62, 2.67, 2.70, 2.77, 2.80]
            [RTC_CNTL_DBROWN_OUT_THRES.get(self.r[RTC_CNTL_BROWN_OUT_REG]) as usize]
    }
    fn bod_cfg(&self) -> BodCfg {
        let c = self.r[RTC_CNTL_BROWN_OUT_REG];
        BodCfg {
            en: RTC_CNTL_BROWN_OUT_ENA.on(c),
            level: self.bod_level(),
            int_wait: 0,
            rst_wait: RTC_CNTL_BROWN_OUT_RST_WAIT.get(c),
            rst_en: RTC_CNTL_BROWN_OUT_RST_ENA.on(c),
            chip: false,
            ana: false,
        }
    }
    pub fn update_bod(&mut self, s: &mut Sys) {
        let c = self.bod_cfg();
        self.bod.update(s, &c);
    }
    pub fn fire_bod(&mut self, s: &mut Sys) {
        let c = self.bod_cfg();
        if self.bod.fire(s, &c) {
            self.raise(s, RTC_CNTL_BROWN_OUT_INT_RAW.mask());
        }
    }

    pub fn raise(&mut self, s: &mut Sys, bits: u32) {
        self.r[RTC_CNTL_INT_RAW_REG] |= bits;
        self.irq(s);
    }
    fn irq(&self, s: &mut Sys) {
        s.set_irq(
            ETS_RTC_CORE_INTR_SOURCE,
            self.r[RTC_CNTL_INT_RAW_REG] & self.r[RTC_CNTL_INT_ENA_REG] != 0,
        );
    }
    fn arm_alarm(&mut self, s: &mut Sys) {
        let goal = (RTC_CNTL_SLP_VAL_HI.get(self.r[RTC_CNTL_SLP_TIMER1_REG]) as u64) << 32
            | self.r[RTC_CNTL_SLP_TIMER0_REG] as u64;
        let t = self.timer.when(s, goal);
        s.at(Source::RtcTimer, t);
    }
    pub fn fire_timer(&mut self, s: &mut Sys) {
        self.raise(s, RTC_CNTL_MAIN_TIMER_INT_RAW.mask());
    }
    pub fn touched(&mut self, s: &mut Sys) {
        self.raise(s, RTC_CNTL_TOUCH_INT_RAW.mask());
    }
    pub fn alarmed(&self) -> bool {
        RTC_CNTL_MAIN_TIMER_INT_RAW.on(self.r[RTC_CNTL_INT_RAW_REG])
    }

    // Sleep

    fn nap(&self) -> Nap {
        let deep = RTC_CNTL_DG_WRAP_PD_EN.on(self.r[RTC_CNTL_DIG_PWC_REG]);
        let rej = self.r[RTC_CNTL_SLP_REJECT_CONF_REG];
        let on = if deep {
            RTC_CNTL_DEEP_SLP_REJECT_EN.on(rej)
        } else {
            RTC_CNTL_LIGHT_SLP_REJECT_EN.on(rej)
        };
        Nap {
            deep,
            wake: RTC_CNTL_WAKEUP_ENA.get(self.r[RTC_CNTL_WAKEUP_STATE_REG]),
            reject: if on && RTC_CNTL_GPIO_REJECT_EN.on(rej) {
                wake::GPIO | wake::EXT0 | wake::EXT1
            } else {
                0
            },
            xtal_off: !RTC_CNTL_XTL_FORCE_PU.on(self.r[RTC_CNTL_OPTIONS0_REG]),
        }
    }
    pub fn rejected(&mut self, s: &mut Sys, by: u32) {
        self.r.set(RTC_CNTL_SLP_REJECT_CONF_REG, RTC_CNTL_REJECT_CAUSE, by & 15);
        self.raise(s, RTC_CNTL_SLP_REJECT_INT_RAW.mask());
    }
    pub fn woke(&mut self, s: &mut Sys, by: u32) {
        self.r.set(RTC_CNTL_WAKEUP_STATE_REG, RTC_CNTL_WAKEUP_CAUSE, by);
        self.asleep = false;
        self.raise(s, RTC_CNTL_SLP_WAKEUP_INT_RAW.mask());
        self.arm_wdt(s);
    }
    pub fn fall_asleep(&mut self, s: &mut Sys) {
        self.asleep = true;
        self.arm_wdt(s);
    }

    // Registers

    pub fn read(&mut self, s: &Sys, off: u32) -> u32 {
        match off {
            RTC_CNTL_INT_ST_REG => self.r[RTC_CNTL_INT_RAW_REG] & self.r[RTC_CNTL_INT_ENA_REG],
            // The copy is ready at the next edge of the slow clock; software
            // spins until then.
            RTC_CNTL_TIME_UPDATE_REG => self.r[off] | RTC_CNTL_TIME_VALID.put((s.now >= self.ready) as u32),
            RTC_CNTL_TIME0_REG => self.latch as u32,
            RTC_CNTL_TIME1_REG => (self.latch >> 32) as u32,
            RTC_CNTL_BROWN_OUT_REG => self.r[off] & 0x7fff_ffff | (self.bod.low() as u32) << 31,
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) -> Effect {
        if self.locked && (RTC_CNTL_WDTCONFIG0_REG..=RTC_CNTL_WDTFEED_REG).contains(&off) {
            return Effect::None;
        }
        match off {
            RTC_CNTL_OPTIONS0_REG => {
                self.r.store(off, v);
                if RTC_CNTL_SW_SYS_RST.on(v) {
                    s.ask_reset(Scope::Core, 3);
                } else {
                    if RTC_CNTL_SW_APPCPU_RST.on(v) {
                        s.reset_second = Some(12);
                        s.end = true;
                    }
                    if RTC_CNTL_SW_PROCPU_RST.on(v) {
                        s.ask_reset(Scope::Cpu, 12);
                    }
                }
                return Effect::Stall;
            }
            RTC_CNTL_SW_CPU_STALL_REG => {
                self.r.store(off, v);
                return Effect::Stall;
            }
            RTC_CNTL_SLP_TIMER1_REG => {
                self.r.store(off, v);
                // ESP-IDF leaves MAIN_TIMER_ALARM_EN alone and still wakes up.
                self.arm_alarm(s);
            }
            RTC_CNTL_TIME_UPDATE_REG => {
                if RTC_CNTL_TIME_UPDATE.on(v) {
                    self.latch = self.timer.count(s);
                    self.ready = self.timer.when(s, self.latch + 1);
                }
            }
            RTC_CNTL_STATE0_REG => {
                self.r.store(off, v & !RTC_CNTL_SLEEP_EN.mask());
                if RTC_CNTL_SLEEP_EN.on(v) {
                    return Effect::Sleep(self.nap());
                }
            }
            RTC_CNTL_INT_ENA_REG => {
                self.r.store(off, v);
                self.irq(s);
            }
            RTC_CNTL_INT_CLR_REG => {
                self.r[RTC_CNTL_INT_RAW_REG] &= !v;
                self.irq(s);
            }
            RTC_CNTL_WDTCONFIG0_REG..=RTC_CNTL_WDTCONFIG4_REG => {
                let old = self.r.store(off, v);
                let (en, boot) = (RTC_CNTL_WDT_EN, RTC_CNTL_WDT_FLASHBOOT_MOD_EN);
                // The counter stands at zero while the watchdog is off.
                if off == RTC_CNTL_WDTCONFIG0_REG
                    && (en.on(v) && !en.on(old) || boot.on(v) && old & (en.mask() | boot.mask()) == 0)
                {
                    let c = self.wdt_cfg();
                    self.wdt.feed(s, &c, 0);
                }
                self.arm_wdt(s);
            }
            RTC_CNTL_WDTFEED_REG => {
                if RTC_CNTL_WDT_FEED.on(v) {
                    let c = self.wdt_cfg();
                    self.wdt.feed(s, &c, 0);
                }
            }
            RTC_CNTL_WDTWPROTECT_REG => {
                self.r[off] = v;
                self.locked = v != WKEY;
            }
            RTC_CNTL_BROWN_OUT_REG => {
                self.r.store(off, v);
                self.update_bod(s);
            }
            RTC_CNTL_DIG_ISO_REG => {
                self.r.store(off, v);
                if RTC_CNTL_CLR_DG_PAD_AUTOHOLD.on(v) {
                    self.r.set(off, RTC_CNTL_DG_PAD_AUTOHOLD, 0);
                }
            }
            RTC_CNTL_EXT_WAKEUP1_REG => {
                self.r.store(off, v);
                if RTC_CNTL_EXT_WAKEUP1_STATUS_CLR.on(v) {
                    self.r[RTC_CNTL_EXT_WAKEUP1_STATUS_REG] = 0;
                }
            }
            RTC_CNTL_CLK_CONF_REG => {
                self.r.store(off, v);
                return Effect::Clocks;
            }
            _ => {
                self.r.store(off, v);
            }
        }
        Effect::None
    }
}

// RTC_IO

/// GPIO number of each RTC pad.
pub const PADS: [usize; 18] = [36, 37, 38, 39, 34, 35, 25, 26, 33, 32, 4, 0, 2, 15, 13, 12, 14, 27];

/// Where an RTC pad has its settings: register, the bit that hands it to the
/// RTC domain, pull-up, pull-down, hold.
const SETUP: [(u32, u8, u8, u8, u8); 18] = [
    (RTC_IO_SENSOR_PADS_REG, 27, 32, 32, 31),
    (RTC_IO_SENSOR_PADS_REG, 26, 32, 32, 30),
    (RTC_IO_SENSOR_PADS_REG, 25, 32, 32, 29),
    (RTC_IO_SENSOR_PADS_REG, 24, 32, 32, 28),
    (RTC_IO_ADC_PAD_REG, 29, 32, 32, 31),
    (RTC_IO_ADC_PAD_REG, 28, 32, 32, 30),
    (RTC_IO_PAD_DAC1_REG, 17, 27, 28, 29),
    (RTC_IO_PAD_DAC2_REG, 17, 27, 28, 29),
    (RTC_IO_XTAL_32K_PAD_REG, 18, 27, 28, 29),
    (RTC_IO_XTAL_32K_PAD_REG, 17, 22, 23, 24),
    (RTC_IO_TOUCH_PAD0_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD1_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD2_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD3_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD4_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD5_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD6_REG, 19, 27, 28, 31),
    (RTC_IO_TOUCH_PAD7_REG, 19, 27, 28, 31),
];

pub struct RtcIo {
    pub r: Regs,
}

impl RtcIo {
    pub fn new(s: &Sys) -> RtcIo {
        RtcIo {
            r: Regs::new(s.table, "RTCIO", 0x100),
        }
    }
    pub fn reset(&mut self) {
        self.r.reset();
    }

    /// Tell the pads what this domain does with them.
    pub fn apply(&self, s: &mut Sys, p: &mut Pins) {
        for (i, gpio) in PADS.iter().enumerate() {
            let (reg, mux, up, down, _) = SETUP[i];
            let v = self.r[reg] as u64;
            let bit = |b: u8| v >> b & 1 != 0;
            let out = bit(mux).then(|| {
                (self.r[RTC_GPIO_ENABLE_REG] >> (14 + i) & 1 != 0)
                    .then(|| self.r[RTC_GPIO_OUT_REG] >> (14 + i) & 1 != 0)
            });
            let wanted = Some(RtcPad {
                taken: out,
                pulls: (bit(up), bit(down)),
            });
            if p.rtc[*gpio] != wanted {
                p.rtc[*gpio] = wanted;
                p.update(s, *gpio);
            }
        }
    }

    /// GPIOs frozen by an RTC hold bit.
    pub fn held(&self) -> u64 {
        SETUP
            .iter()
            .zip(PADS)
            .filter(|(c, _)| self.r[c.0] >> c.4 & 1 != 0)
            .fold(0, |a, (_, g)| a | 1 << g)
    }

    pub fn read(&self, p: &Pins, off: u32) -> u32 {
        match off {
            RTC_GPIO_IN_REG => PADS
                .iter()
                .enumerate()
                .fold(0, |a, (i, g)| a | (p.level(*g) as u32) << (14 + i)),
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, off: u32, v: u32) {
        let group = [RTC_GPIO_OUT_REG, RTC_GPIO_ENABLE_REG, RTC_GPIO_STATUS_REG]
            .into_iter()
            .find(|b| (b + 4..b + 12).contains(&off));
        match group {
            Some(b) if off == b + 4 => self.r[b] |= v & 0xffff_c000,
            Some(b) => self.r[b] &= !v,
            None => {
                self.r.store(off, v);
            }
        }
        self.apply(s, p);
    }
}
