//! ESP32-C6: clock tree and resets (PCR), power management (PMU) and the
//! low-power domain with its counter, watchdog and brownout detector.

use crate::c3::Effect;
use crate::hmac::Hmac;
use crate::low::{Bod, BodCfg, Domain, Rwdt, SlowTimer, WdtCfg};
use crate::misc::Analog;
use crate::reg::Regs;
use crate::regs::c6::*;
use crate::sleep::{Sleep, Wake};
use crate::soc::{Low, Soc};
use crate::sys::{Scope, Source, Sys};
use crate::timg::WKEY;

const HIGH: u32 = 1 << 31;

/// Peripheral page and its register in PCR: bit 0 clock, bit 1 reset.
const GATES: [(u32, u32); 24] = [
    (0x60000, PCR_UART0_CONF_REG),
    (0x60001, PCR_UART1_CONF_REG),
    (0x60004, PCR_I2C_CONF_REG),
    (0x60005, PCR_UHCI_CONF_REG),
    (0x60006, PCR_RMT_CONF_REG),
    (0x60007, PCR_LEDC_CONF_REG),
    (0x60008, PCR_TIMERGROUP0_CONF_REG),
    (0x60009, PCR_TIMERGROUP1_CONF_REG),
    (0x6000a, PCR_SYSTIMER_CONF_REG),
    (0x6000b, PCR_TWAI0_CONF_REG),
    (0x6000c, PCR_I2S_CONF_REG),
    (0x6000d, PCR_TWAI1_CONF_REG),
    (0x6000e, PCR_SARADC_CONF_REG),
    (0x6000f, PCR_USB_DEVICE_CONF_REG),
    (0x60010, PCR_INTMTX_CONF_REG),
    (0x60012, PCR_PCNT_CONF_REG),
    (0x60014, PCR_PWM_CONF_REG),
    (0x60015, PCR_PARL_IO_CONF_REG),
    (0x60080, PCR_GDMA_CONF_REG),
    (0x60081, PCR_SPI2_CONF_REG),
    (0x60088, PCR_AES_CONF_REG),
    (0x60089, PCR_SHA_CONF_REG),
    (0x6008a, PCR_RSA_CONF_REG),
    (0x6008d, PCR_HMAC_CONF_REG),
];

pub struct C6 {
    pub pcr: Regs,
    pub pmu: Regs,
    /// LP_CLKRST, LP_TIMER, LP_AON, LP_WDT, LP_ANA, LP_IO.
    pub clk: Regs,
    pub tim: Regs,
    pub aon: Regs,
    pub dog: Regs,
    pub ana: Regs,
    pub io: Regs,
    timer: SlowTimer,
    wdt: Rwdt,
    bod: Bod,
    latch: [u64; 2],
    wdt_delay: u32,
    asleep: bool,
    wake_pads: u32,
}

impl C6 {
    pub fn new(s: &Sys) -> C6 {
        let r = |n, len| Regs::new(s.table, n, len);
        C6 {
            pcr: r("PCR", 0x1000),
            pmu: r("PMU", 0x400),
            clk: r("LP_CLKRST", 0x400),
            tim: r("LP_TIMER", 0x400),
            aon: r("LP_AON", 0x400),
            dog: r("LP_WDT", 0x400),
            ana: r("LP_ANALOG_PERI", 0x400),
            io: r("LP_IO", 0x400),
            timer: SlowTimer::default(),
            wdt: Rwdt::default(),
            bod: Bod::default(),
            latch: [0; 2],
            wdt_delay: 0,
            asleep: false,
            wake_pads: 0,
        }
    }

    fn gated(&self, page: u32) -> bool {
        GATES
            .iter()
            .find(|g| g.0 == page)
            .is_some_and(|g| self.pcr[g.1] & 3 != 1)
    }

    fn wdt_cfg(&self) -> WdtCfg {
        let c = self.dog[LP_WDT_CONFIG0_REG];
        WdtCfg {
            en: LP_WDT_WDT_EN.on(c),
            flashboot: LP_WDT_WDT_FLASHBOOT_MOD_EN.on(c),
            pause_in_sleep: LP_WDT_WDT_PAUSE_IN_SLP.on(c),
            cpu_reset: LP_WDT_WDT_PROCPU_RESET_EN.on(c),
            action: [
                LP_WDT_WDT_STG0.get(c),
                LP_WDT_WDT_STG1.get(c),
                LP_WDT_WDT_STG2.get(c),
                LP_WDT_WDT_STG3.get(c),
            ],
            hold: std::array::from_fn(|i| self.dog[LP_WDT_CONFIG1_REG + 4 * i as u32]),
        }
    }

    fn bod_cfg(&self, a: &Analog) -> BodCfg {
        // LP_ANA_BOD_MODE0_CNTL: interrupt wait 17:8, reset wait 27:18,
        // detector on 29, whole chip 30, reset on 31. Mode 1 is the analog path.
        let c = self.ana[0];
        BodCfg {
            en: c >> 29 & 5 != 0,
            level: a.bod_level(),
            int_wait: c >> 8 & 0x3ff,
            rst_wait: c >> 18 & 0x3ff,
            rst_en: c >> 31 != 0,
            chip: c >> 30 & 1 != 0,
            ana: self.ana[4] >> 31 != 0,
        }
    }

    fn irq(&self, s: &mut Sys) {
        // The brownout detector shares the timer's line (`brownout.c`).
        s.set_irq(
            ETS_LP_RTC_TIMER_INTR_SOURCE,
            self.tim[LP_TIMER_INT_RAW_REG] & self.tim[LP_TIMER_INT_ENA_REG] | self.ana[0x10] & self.ana[0x18] != 0,
        );
        s.set_irq(
            ETS_LP_WDT_INTR_SOURCE,
            self.dog[LP_WDT_INT_RAW_REG] & self.dog[LP_WDT_INT_ENA_REG] != 0,
        );
        s.set_irq(
            ETS_PMU_INTR_SOURCE,
            self.pmu[PMU_INT_RAW_REG] & self.pmu[PMU_HP_INT_ENA_REG] != 0,
        );
    }

    /// Bit 31 of the high word is a trigger: writing one takes over the target,
    /// and it reads back as zero.
    fn arm_timer(&mut self, s: &mut Sys) {
        let hi = self.tim[LP_TIMER_TAR0_HIGH_REG] & 0xffff;
        let t = self
            .timer
            .when(s, (hi as u64) << 32 | self.tim[LP_TIMER_TAR0_LOW_REG] as u64);
        s.at(Source::RtcTimer, t);
    }

    // Sleep

    fn sources(m: u32) -> Wake {
        let b = |n: u32| m >> n & 1 != 0;
        Wake {
            rtc_gpio: b(1),
            gpio: b(2),
            timer: b(4),
            wifi: b(5),
            uart: [b(6), b(7)],
            bt: b(10),
            usb: b(14),
            brownout: false,
        }
    }
    fn mask(w: &Wake) -> u32 {
        (w.rtc_gpio as u32) << 1
            | (w.gpio as u32) << 2
            | (w.timer as u32) << 4
            | (w.wifi as u32) << 5
            | (w.uart[0] as u32) << 6
            | (w.uart[1] as u32) << 7
            | (w.bt as u32) << 10
            | (w.usb as u32) << 14
    }

    fn sleep_request(&self) -> Sleep {
        let p = self.pmu[PMU_HP_SLEEP_DIG_POWER_REG];
        let rej = self.pmu[PMU_SLP_WAKEUP_CNTL1_REG];
        Sleep {
            deep: PMU_HP_SLEEP_PD_TOP_PD_EN.on(p),
            wake: Self::sources(self.pmu[PMU_SLP_WAKEUP_CNTL2_REG]),
            reject: if rej & HIGH != 0 {
                Self::sources(rej)
            } else {
                Wake::default()
            },
            xtal_off: self.pmu[PMU_HP_SLEEP_XTAL_REG] & HIGH == 0,
            cpu_off: PMU_HP_SLEEP_PD_HP_CPU_PD_EN.on(p),
            cpu_restarts: PMU_HP_SLEEP_PD_HP_CPU_PD_EN.on(p),
            rc_fast_on: PMU_LP_SLEEP_XPD_FOSC_CLK.on(self.pmu[PMU_LP_SLEEP_LP_CK_POWER_REG]),
        }
    }

    /// EXT1: any selected LP pad at its wake-up level.
    pub fn ext1(&self, level: &dyn Fn(u8) -> bool) -> u32 {
        let c = self.aon[LP_AON_EXT_WAKEUP_CNTL_REG];
        let (sel, lv) = (LP_AON_EXT_WAKEUP_SEL.get(c), LP_AON_EXT_WAKEUP_LV.get(c));
        (0..8u8)
            .filter(|&p| sel >> p & 1 != 0 && level(p) == (lv >> p & 1 != 0))
            .fold(0, |a, p| a | 1 << p)
    }

    // Registers

    fn read(&mut self, a: u32) -> u32 {
        let off = a & 0x3ff;
        match a & !0x3ff {
            0x600b_0000 => match off {
                PMU_HP_INT_ST_REG => self.pmu[PMU_INT_RAW_REG] & self.pmu[PMU_HP_INT_ENA_REG],
                _ => self.pmu[off],
            },
            0x600b_0400 => self.clk[off],
            0x600b_0c00 => match off {
                LP_TIMER_MAIN_BUF0_LOW_REG => self.latch[0] as u32,
                LP_TIMER_MAIN_BUF0_HIGH_REG => (self.latch[0] >> 32) as u32,
                LP_TIMER_MAIN_BUF1_LOW_REG => self.latch[1] as u32,
                LP_TIMER_MAIN_BUF1_HIGH_REG => (self.latch[1] >> 32) as u32,
                LP_TIMER_INT_ST_REG => self.tim[LP_TIMER_INT_RAW_REG] & self.tim[LP_TIMER_INT_ENA_REG],
                _ => self.tim[off],
            },
            0x600b_1000 => match off {
                LP_AON_EXT_WAKEUP_CNTL_REG => self.aon[off] & !0xff | self.wake_pads,
                _ => self.aon[off],
            },
            0x600b_1c00 => match off {
                LP_WDT_INT_ST_REG => self.dog[LP_WDT_INT_RAW_REG] & self.dog[LP_WDT_INT_ENA_REG],
                _ => self.dog[off],
            },
            0x600b_2000 => self.io[off],
            _ => match off {
                0x14 => self.ana[0x10] & self.ana[0x18],
                0x24 => self.ana[0x20] & self.ana[0x28],
                _ => self.ana[off],
            },
        }
    }

    fn write(&mut self, s: &mut Sys, an: &Analog, a: u32, v: u32) -> Effect {
        let off = a & 0x3ff;
        match a & !0x3ff {
            0x600b_0000 => return self.write_pmu(s, off, v),
            0x600b_0400 => {
                self.clk.store(off, v);
                match off {
                    LP_CLKRST_LP_CLK_CONF_REG | LP_CLKRST_LP_CLK_EN_REG => return Effect::Clocks,
                    LP_CLKRST_RESET_CAUSE_REG => {
                        // Bits 30 and 31 set and clear the flag, 29 the cause.
                        let r = &mut self.clk[off];
                        *r &= 0x3f;
                        if v >> 30 & 1 != 0 {
                            *r |= 0x20;
                        }
                        if v >> 31 != 0 {
                            *r &= !0x20;
                        }
                    }
                    _ => {}
                }
            }
            0x600b_0c00 => match off {
                LP_TIMER_TAR0_HIGH_REG => {
                    self.tim.store(off, v);
                    if v & HIGH != 0 {
                        self.arm_timer(s);
                    }
                }
                LP_TIMER_UPDATE_REG => {
                    if v >> 28 & 1 != 0 {
                        self.latch = [self.timer.count(s), self.latch[0]];
                    }
                    self.tim.store(off, v & !(1 << 28));
                }
                LP_TIMER_INT_CLR_REG => self.tim[LP_TIMER_INT_RAW_REG] &= !v,
                LP_TIMER_LP_INT_CLR_REG => self.tim[LP_TIMER_LP_INT_RAW_REG] &= !v,
                _ => {
                    self.tim.store(off, v);
                }
            },
            0x600b_1000 => {
                self.aon.store(off, v);
                match off {
                    LP_AON_SYS_CFG_REG if v & HIGH != 0 => {
                        self.aon[off] &= !HIGH;
                        s.ask_reset(Scope::Core, 0x03);
                    }
                    LP_AON_CPUCORE0_CFG_REG if v >> 28 & 1 != 0 => {
                        self.aon[off] &= !(1 << 28);
                        s.ask_reset(Scope::Cpu, 0x0c);
                    }
                    LP_AON_EXT_WAKEUP_CNTL_REG if v >> 14 & 1 != 0 => {
                        self.aon[off] &= !(1 << 14);
                        self.wake_pads = 0;
                    }
                    _ => {}
                }
            }
            0x600b_1c00 => self.write_wdt(s, off, v),
            0x600b_2000 => match off {
                0x04 => self.io[0x00] |= v & 0xff,
                0x08 => self.io[0x00] &= !v,
                0x10 => self.io[0x0c] |= v & 0xff,
                0x14 => self.io[0x0c] &= !v,
                0x20 => self.io[0x18] &= !v,
                _ => {
                    self.io.store(off, v);
                }
            },
            _ => {
                match off {
                    0x1c => self.ana[0x10] &= !v,
                    0x2c => self.ana[0x20] &= !v,
                    _ => {
                        self.ana.store(off, v & if off == 0 { !(1 << 28) } else { !0 });
                    }
                }
                self.update_bod(s, an);
            }
        }
        self.irq(s);
        Effect::None
    }

    fn write_pmu(&mut self, s: &mut Sys, off: u32, v: u32) -> Effect {
        match off {
            PMU_HP_INT_CLR_REG => self.pmu[PMU_INT_RAW_REG] &= !v,
            PMU_SLP_WAKEUP_CNTL4_REG if v & HIGH != 0 => self.pmu[PMU_SLP_WAKEUP_STATUS1_REG] = 0,
            PMU_SLP_WAKEUP_CNTL0_REG if v & HIGH != 0 => return Effect::Sleep(self.sleep_request()),
            _ => {
                self.pmu.store(off, v);
            }
        }
        self.irq(s);
        Effect::None
    }

    fn write_wdt(&mut self, s: &mut Sys, off: u32, v: u32) {
        let locked = self.dog[LP_WDT_WPROTECT_REG] != WKEY;
        match off {
            LP_WDT_CONFIG0_REG..=LP_WDT_FEED_REG if locked => {}
            LP_WDT_CONFIG0_REG..=LP_WDT_CONFIG4_REG => {
                let old = self.dog.store(off, v);
                let on = |v| LP_WDT_WDT_EN.on(v) || LP_WDT_WDT_FLASHBOOT_MOD_EN.on(v);
                // The counter stands at zero while the watchdog is off.
                if off == LP_WDT_CONFIG0_REG && on(v) && (!on(old) || !LP_WDT_WDT_EN.on(old) && LP_WDT_WDT_EN.on(v)) {
                    self.wdt.feed(s, &self.wdt_cfg(), self.wdt_delay);
                }
                self.arm_wdt(s);
            }
            LP_WDT_FEED_REG => {
                if v & HIGH != 0 {
                    self.wdt.feed(s, &self.wdt_cfg(), self.wdt_delay);
                }
            }
            LP_WDT_INT_CLR_REG => self.dog[LP_WDT_INT_RAW_REG] &= !v,
            LP_WDT_WPROTECT_REG | LP_WDT_SWD_WPROTECT_REG => self.dog[off] = v,
            LP_WDT_SWD_CONFIG_REG => {
                // Super watchdog: the ROM hands feeding over to the hardware
                // before anything else, so its time limit is not modelled.
                self.dog.store(off, v & !(HIGH | 1 << 19));
            }
            _ => {
                self.dog.store(off, v);
            }
        }
    }
}

impl Domain for C6 {
    fn reset(&mut self, s: &mut Sys, scope: Scope, reason: u8) {
        if scope >= Scope::Core {
            self.pcr.reset();
        }
        // The power unit belongs to the low-power system: a program finds the
        // cause of its wake-up there after the reset that ends deep sleep.
        if scope >= Scope::System {
            for r in [
                &mut self.pmu,
                &mut self.clk,
                &mut self.tim,
                &mut self.aon,
                &mut self.dog,
                &mut self.ana,
                &mut self.io,
            ] {
                r.reset();
            }
            // Protection is on until the key is written.
            self.dog[LP_WDT_WPROTECT_REG] = WKEY;
            self.timer.zero(s);
            self.bod.clear();
        } else {
            self.dog.reset();
            self.dog[LP_WDT_WPROTECT_REG] = WKEY;
        }
        self.asleep = false;
        self.clk[LP_CLKRST_RESET_CAUSE_REG] = 0x20 | reason as u32;
        self.wdt.feed(s, &self.wdt_cfg(), self.wdt_delay);
        self.irq(s);
    }

    fn clocks(&self, s: &mut Sys) {
        let p = &self.pcr;
        let h = &mut s.hz;
        let c = p[PCR_SYSCLK_CONF_REG];
        h.pll = PCR_SOC_CLK_SEL.get(c) == 1;
        // Root clock, then one set of dividers for the PLL and one for the
        // slow sources.
        let slow = if PCR_SOC_CLK_SEL.get(c) == 2 { h.rc_fast } else { h.xtal } / (PCR_LS_DIV_NUM.get(c) as u64 + 1);
        let hs = 480_000_000 / (PCR_HS_DIV_NUM.get(c) as u64 + 1);
        let (f, b) = (p[PCR_CPU_FREQ_CONF_REG], p[PCR_AHB_FREQ_CONF_REG]);
        let ahb;
        (h.cpu, ahb) = if h.pll {
            let cpu = if PCR_CPU_HS_120M_FORCE.on(f) {
                120_000_000
            } else {
                hs / (PCR_CPU_HS_DIV_NUM.get(f) as u64 + 1)
            };
            (cpu, hs / (PCR_AHB_HS_DIV_NUM.get(b) as u64 + 1))
        } else {
            (
                slow / (PCR_CPU_LS_DIV_NUM.get(f) as u64 + 1),
                slow / (PCR_AHB_LS_DIV_NUM.get(b) as u64 + 1),
            )
        };
        h.apb = ahb / (PCR_APB_DIV_NUM.get(p[PCR_APB_FREQ_CONF_REG]) as u64 + 1);
        h.crypto = if h.pll { hs } else { slow };
        let f80 = if h.pll { 80_000_000 } else { 0 };
        let (xtal, fast) = (h.xtal, h.rc_fast);
        // Selectors with two spellings: crystal first or crystal last.
        let first = |r: u32| [xtal, f80, fast, 0][(p[r] >> 20 & 3) as usize];
        let last = |r: u32| [0, f80, fast, xtal][(p[r] >> 20 & 3) as usize];
        // Fractional divider: numerator A in 5:0, denominator B in 11:6.
        let div = |r: u32, hz: u64| {
            let (a, b, n) = (
                (p[r] & 63) as u64,
                (p[r] >> 6 & 63) as u64,
                (p[r] >> 12 & 0xff) as u64 + 1,
            );
            if b == 0 {
                hz / n
            } else {
                hz * b / (n * b + a)
            }
        };
        h.timer = [
            first(PCR_TIMERGROUP0_TIMER_CLK_CONF_REG),
            first(PCR_TIMERGROUP1_TIMER_CLK_CONF_REG),
        ];
        h.wdt = [
            first(PCR_TIMERGROUP0_WDT_CLK_CONF_REG),
            first(PCR_TIMERGROUP1_WDT_CLK_CONF_REG),
        ];
        h.spi = first(PCR_SPI2_CLKM_CONF_REG);
        h.uart = [PCR_UART0_SCLK_CONF_REG, PCR_UART1_SCLK_CONF_REG].map(|r| div(r, last(r)));
        // The I2C divider has the same layout, with the crystal or the fast RC clock as source.
        let i2c = PCR_I2C_SCLK_CONF_REG;
        h.i2c = div(i2c, if p[i2c] >> 20 & 1 != 0 { fast } else { xtal });
        // Only the crystal is what ESP-IDF selects for TWAI.
        h.twai = xtal;
        h.rmt = div(PCR_RMT_SCLK_CONF_REG, last(PCR_RMT_SCLK_CONF_REG));
        h.adc = div(PCR_SARADC_CLKM_CONF_REG, first(PCR_SARADC_CLKM_CONF_REG));
        h.ledc = last(PCR_LEDC_SCLK_CONF_REG);
        // MCPWM: 1 is PLL_160M, 2 the crystal, 3 the fast RC clock; an integer divider.
        let pwm = p[PCR_PWM_CLK_CONF_REG];
        let f160 = if h.pll { 160_000_000 } else { 0 };
        let source = [0, f160, xtal, fast][PCR_PWM_CLKM_SEL.get(pwm) as usize];
        h.pwm = source / (PCR_PWM_DIV_NUM.get(pwm) as u64 + 1) * PCR_PWM_CLKM_EN.get(pwm) as u64;
        let ext = if PMU_LP_SLEEP_XPD_XTAL32K.on(self.pmu[PMU_HP_SLEEP_LP_CK_POWER_REG]) {
            s.xtal32k
        } else {
            0
        };
        let k32 = [32_768, ext, 0, 0][(p[PCR_CTRL_32K_CONF_REG] & 3) as usize];
        // `rtc_time.c`: this ECO divides the fast RC clock by 32 before it
        // reaches the calibration counter.
        h.cali = [h.rc_slow, h.rc_fast / 32, k32, 0];
        h.slow = match self.clk[LP_CLKRST_LP_CLK_CONF_REG] & 3 {
            1 => ext,
            2 => 32_768,
            _ => h.rc_slow,
        };
    }

    fn timer(&mut self) -> &mut SlowTimer {
        &mut self.timer
    }
    fn alarmed(&self) -> bool {
        self.tim[LP_TIMER_INT_RAW_REG] & HIGH != 0
    }
    fn fire_timer(&mut self, s: &mut Sys) {
        self.tim[LP_TIMER_INT_RAW_REG] |= HIGH;
        self.irq(s);
    }
    fn arm_wdt(&mut self, s: &mut Sys) {
        self.wdt.arm(s, &self.wdt_cfg(), self.wdt_delay, self.asleep);
    }
    fn fire_wdt(&mut self, s: &mut Sys) {
        if self.wdt.fire(s, &self.wdt_cfg(), self.wdt_delay) {
            self.dog[LP_WDT_INT_RAW_REG] |= HIGH;
            self.irq(s);
        }
    }
    fn set_wdt_delay(&mut self, sel: u32) {
        self.wdt_delay = sel;
    }

    fn bod(&mut self) -> &mut Bod {
        &mut self.bod
    }
    fn update_bod(&mut self, s: &mut Sys, a: &Analog) {
        self.bod.update(s, &self.bod_cfg(a));
    }
    fn fire_bod(&mut self, s: &mut Sys, a: &Analog) {
        if self.bod.fire(s, &self.bod_cfg(a)) {
            self.ana[0x10] |= HIGH;
            self.ana[0x20] |= HIGH;
            self.irq(s);
        }
    }

    fn held(&self) -> u32 {
        // PMU_IMM_PAD_HOLD_ALL holds every digital pad at once.
        self.aon[LP_AON_GPIO_HOLD0_REG]
            | if self.pmu[PMU_IMM_PAD_HOLD_ALL_REG] >> 30 & 1 != 0 {
                !0
            } else {
                0
            }
    }

    fn rtc_pads(&self, level: &dyn Fn(u8) -> bool) -> u32 {
        // LP_IO_PINn: interrupt type 9:7, wake-up enable 10.
        (0..8u8)
            .filter(|&p| {
                let c = self.io[LP_IO_PIN0_REG + 4 * p as u32];
                c >> 10 & 1 != 0 && matches!((c >> 7 & 7, level(p)), (4, false) | (5, true))
            })
            .fold(0, |a, p| a | 1 << p)
    }
    fn set_wake_pads(&mut self, pads: u32) {
        self.io[0x18] |= pads;
    }
    fn fall_asleep(&mut self, s: &mut Sys) {
        self.asleep = true;
        self.arm_wdt(s);
    }
    fn rejected(&mut self, s: &mut Sys, w: &Wake) {
        self.pmu[PMU_SLP_WAKEUP_STATUS1_REG] = Self::mask(w);
        self.pmu[PMU_INT_RAW_REG] |= 1 << 30;
        self.irq(s);
    }
    fn woke(&mut self, s: &mut Sys, w: &Wake) {
        self.pmu[PMU_SLP_WAKEUP_STATUS0_REG] = Self::mask(w);
        self.pmu[PMU_INT_RAW_REG] |= HIGH;
        self.asleep = false;
        self.irq(s);
        self.arm_wdt(s);
    }
}

impl Soc {
    pub fn read_c6(&mut self, a: u32) -> u32 {
        let off = a & 0xfff;
        let s = &mut self.s;
        let Low::C6(c) = &mut self.low else {
            unreachable!("asked by the C6 only")
        };
        match a >> 12 {
            0x20001 => match off & 0xc00 {
                0x000 => self.intc.plic_read(off),
                _ => self.other_read(a),
            },
            0x60000 => self.uart[0].read(s, &mut self.pins, off),
            0x60001 => self.uart[1].read(s, &mut self.pins, off),
            0x60002 if off < 0x400 => self.mspi.read(s, 0, off),
            0x60003 if off < 0x400 => self.mspi.read(s, 1, off),
            0x60006 if off < 0x100 => self.rmt.read(off),
            0x60006 if (0x400..0x700).contains(&off) => self.rmt.ram_read(off - 0x400),
            0x60007 if off < 0x200 => self.ledc.read(s, off),
            0x60008 => self.timg[0].read(s, off),
            0x60009 => self.timg[1].read(s, off),
            0x60004 if off < 0x200 => self.i2c.read(s, off),
            0x6000a => self.systimer.read(s, off),
            0x6000b if off < 0x100 => self.twai[0].read(s, off),
            0x6000c if off < 0x100 => self.i2s.read(s, off),
            0x6000d if off < 0x100 => self.twai[1].read(s, off),
            0x6000e if off < 0x400 => self.adc.read(&self.analog, off),
            0x6000f if off < 0x100 => self.usb.read(s, off),
            0x60010 => self.intc.read(s, off),
            0x60012 if off < 0x100 => self.pcnt.read(off),
            0x60014 if off < 0x200 => self.pwm.read(s, off),
            0x60080 if off < 0x400 => self.dma.read(off),
            0x60081 if off < 0x100 => self.spi.read(off),
            0x60088 => self.aes.read(s, off),
            0x60089 => self.sha.read(s, off),
            0x6008a => self.rsa.read(s, off),
            0x6008d => self.hmac.read(off),
            0x60090 => self.pins.read_mux(off),
            0x60091 if off < 0x800 => self.pins.read(off),
            0x60096 => c.pcr[off],
            0x600af if off >= 0x800 => match off - 0x800 {
                n @ (0 | 4) => self.analog.status(n as usize / 4),
                // ANA_CONF0 bit 24: PLL calibration done.
                0x18 => self.store(a)[off] | 1 << 24,
                _ => self.store(a)[off],
            },
            0x600b0 if (0x800..0xc00).contains(&off) => self.efuse.read(off - 0x800),
            0x600b0 => c.read(a),
            0x600b1 if !(0x400..0xc00).contains(&off) => c.read(a),
            0x600b2 => match off {
                0..=0x3ff => c.io[off],
                0x400 => self.analog.status(2),
                0x408 => self.analog.status(2) >> 16 & 0xff,
                0x808 => self.rng.noise(s.now),
                0xc00.. => c.read(a),
                _ => self.other_read(a),
            },
            0x600c2 if off < 0x100 => self.assist.read(off),
            0x60095 if off == HP_SYSTEM_SEC_DPA_CONF_REG => self.store(a)[off],
            0x600c5 if (INTPRI_CPU_INTR_FROM_CPU_0_REG..=INTPRI_CPU_INTR_FROM_CPU_3_REG).contains(&off) => {
                self.store(a)[off]
            }
            0x600c5 => self.other_read(a),
            0x600c8 if off < 0x400 => self.mspi.cache_read(off),
            _ => self.other_read(a),
        }
    }

    pub fn write_c6(&mut self, a: u32, v: u32) {
        let (page, off) = (a >> 12, a & 0xfff);
        let s = &mut self.s;
        let Low::C6(c) = &mut self.low else {
            unreachable!("asked by the C6 only")
        };
        if c.gated(page) {
            return s.without_clock(a, v);
        }
        match page {
            0x20001 => match off & 0xc00 {
                0x000 => self.intc.plic_write(s, off, v),
                _ => self.other_write(a, v),
            },
            0x60000 => self.uart[0].write(s, &mut self.pins, off, v),
            0x60001 => self.uart[1].write(s, &mut self.pins, off, v),
            0x60002 if off < 0x400 => self.mspi.write(s, &mut self.mem, &mut self.flash, 0, off, v),
            0x60003 if off < 0x400 => self.mspi.write(s, &mut self.mem, &mut self.flash, 1, off, v),
            0x60006 if off < 0x100 => self.rmt.write(s, &mut self.pins, off, v),
            0x60006 if (0x400..0x700).contains(&off) => self.rmt.ram_write(off - 0x400, v),
            0x60007 if off < 0x200 => self.ledc.write(s, &mut self.pins, off, v),
            0x60008 => self.timg[0].write(s, off, v),
            0x60009 => self.timg[1].write(s, off, v),
            0x60004 if off < 0x200 => self.i2c.write(s, &mut self.pins, off, v),
            0x6000a => self.systimer.write(s, off, v),
            0x6000b if off < 0x100 => self.twai[0].write(s, &mut self.pins, off, v),
            0x6000c if off < 0x100 => self.i2s.write(s, &mut self.pins, &self.mem, off, v),
            0x6000d if off < 0x100 => self.twai[1].write(s, &mut self.pins, off, v),
            0x6000e if off < 0x400 => self.adc.write(s, off, v),
            0x6000f if off < 0x100 => {
                self.write_usb(off, v);
            }
            0x60010 => self.intc.write(s, off, v),
            0x60012 if off < 0x100 => self.pcnt.write(s, &self.pins, off, v),
            0x60014 if off < 0x200 => self.pwm.write(s, &mut self.pins, off, v),
            0x60080 if off < 0x400 => self.write_dma(off, v),
            0x60081 if off < 0x100 => self.spi.write(s, &mut self.pins, off, v),
            0x60088 => self.aes.write(s, &mut self.mem, &mut self.dma, off, v),
            0x60089 => self.sha.write(s, &mut self.mem, &mut self.dma, off, v),
            0x6008a => self.rsa.write(s, off, v),
            0x6008d => self.hmac.write(&self.efuse, off, v),
            0x60090 => {
                self.pins.write_mux(s, off, v);
                self.gpio_irq();
            }
            0x60091 if off < 0x800 => {
                self.pins.write(s, off, v);
                self.gpio_irq();
            }
            0x60096 => {
                let old = c.pcr.store(off, v);
                if (PCR_I2S_TX_CLKM_CONF_REG..=PCR_I2S_RX_CLKM_DIV_CONF_REG).contains(&off) {
                    let register = (off - PCR_I2S_TX_CLKM_CONF_REG) / 4;
                    self.i2s.set_pcr(register as usize, c.pcr[off]);
                }
                if off < 0x108 && v & !old & 2 != 0 {
                    self.reset_c6(off);
                }
                if old != v {
                    self.effect(Effect::Clocks);
                }
            }
            0x600af if off >= 0x800 => {
                if off < 0x808 {
                    self.analog_command((off as usize - 0x800) / 4, v);
                } else {
                    self.store(a).store(off, v);
                }
            }
            0x600b0 if (0x800..0xc00).contains(&off) => self.efuse.write(s, off - 0x800, v),
            0x600b2 if off == 0x400 => {
                self.analog_command(2, v);
            }
            0x600b2 if (0x404..0xc00).contains(&off) => self.other_write(a, v),
            0x600b1 if (0x400..0xc00).contains(&off) => self.other_write(a, v),
            0x600b0..=0x600b2 => {
                let e = c.write(s, &self.analog, a, v);
                let held = c.held() as u64;
                if held != self.pins.hold {
                    self.pins.set_hold(s, held);
                }
                self.effect(e);
            }
            0x600c2 if off < 0x100 => self.assist.write(s, off, v),
            0x600c5 => {
                if (INTPRI_CPU_INTR_FROM_CPU_0_REG..=INTPRI_CPU_INTR_FROM_CPU_3_REG).contains(&off) {
                    s.set_irq(
                        ETS_FROM_CPU_INTR0_SOURCE + ((off - INTPRI_CPU_INTR_FROM_CPU_0_REG) / 4) as u8,
                        v & 1 != 0,
                    );
                    self.store(a).store(off, v);
                } else {
                    self.other_write(a, v);
                }
            }
            0x600c8 if off < 0x400 => self.mspi.cache_write(s, off, v),
            _ => self.other_write(a, v),
        }
    }

    /// The reset bit of one PCR register went up.
    fn reset_c6(&mut self, reg: u32) {
        let s = &mut self.s;
        match reg {
            PCR_UART0_CONF_REG => self.uart[0].reset(s, &mut self.pins),
            PCR_UART1_CONF_REG => self.uart[1].reset(s, &mut self.pins),
            PCR_TIMERGROUP0_CONF_REG => self.timg[0].reset(s, false),
            PCR_TIMERGROUP1_CONF_REG => self.timg[1].reset(s, false),
            PCR_SYSTIMER_CONF_REG => self.systimer.reset(s),
            PCR_GDMA_CONF_REG => self.dma.reset(s),
            PCR_SPI2_CONF_REG => self.spi.reset(s, &mut self.pins),
            PCR_I2S_CONF_REG => self.i2s.reset(s, &mut self.pins),
            PCR_AES_CONF_REG => self.aes.reset(s),
            PCR_SHA_CONF_REG => self.sha.reset(s),
            PCR_I2C_CONF_REG => self.i2c.reset(s, &mut self.pins),
            PCR_TWAI0_CONF_REG => self.twai[0].reset(s, &mut self.pins),
            PCR_TWAI1_CONF_REG => self.twai[1].reset(s, &mut self.pins),
            PCR_RMT_CONF_REG => self.rmt.reset(s, &mut self.pins),
            PCR_LEDC_CONF_REG => self.ledc.reset(s, &mut self.pins),
            PCR_PCNT_CONF_REG => self.pcnt.reset(s),
            PCR_PWM_CONF_REG => self.pwm.reset(s, &mut self.pins),
            PCR_SARADC_CONF_REG => self.adc.reset(s),
            PCR_RSA_CONF_REG => self.rsa.reset(s),
            PCR_HMAC_CONF_REG => self.hmac = Hmac::default(),
            _ => {}
        }
    }
}
