//! ESP32-C3: clocks and resets (SYSTEM), and the always-on domain (RTC_CNTL)
//! with its counter, watchdog, brownout detector and sleep sequencer, and the register map.

use crate::hmac::Hmac;
use crate::low::{Bod, BodCfg, Domain, Rwdt, SlowTimer, WdtCfg};
use crate::misc::Analog;
use crate::reg::{Field, Regs};
use crate::regs::c3::*;
use crate::sleep::{Sleep, Wake};
use crate::soc::{Low, Soc};
use crate::sys::{Scope, Source, Sys};
use crate::timg::WKEY;

const SWD_KEY: u32 = 0x8f1d_312a;

pub struct C3 {
    /// RTC_CNTL.
    pub r: Regs,
    /// SYSTEM: clock gates, resets, CPU clock.
    pub sys: Regs,
    pub syscon: Regs,
    pub sensitive: Regs,
    pub timer: SlowTimer,
    pub wdt: Rwdt,
    pub bod: Bod,
    latch: [u64; 2],
    locked: bool,
    swd_locked: bool,
    pub wdt_delay: u32,
    pub asleep: bool,
    /// Pads that ended the last sleep.
    pub wake_pads: u32,
}

/// Reset lines that changed: register 0 or 1 and the bits now asserted.
pub enum Effect {
    None,
    Reset(usize, u32),
    Clocks,
    Sleep(Sleep),
    /// Checksum over RTC memory: word offset and length.
    Crc(u32, u32),
}

impl C3 {
    pub fn new(s: &Sys) -> C3 {
        C3 {
            r: Regs::new(s.table, "RTCCNTL", 0x200),
            sys: Regs::new(s.table, "SYSTEM", 0x1000),
            syscon: Regs::new(s.table, "SYSCON", 0x400),
            sensitive: Regs::new(s.table, "SENSITIVE", 0x1000),
            timer: SlowTimer::default(),
            wdt: Rwdt::default(),
            bod: Bod::default(),
            latch: [0; 2],
            locked: false,
            swd_locked: false,
            wdt_delay: 0,
            asleep: false,
            wake_pads: 0,
        }
    }

    fn wdt_cfg(&self) -> WdtCfg {
        let c = self.r[RTC_CNTL_WDTCONFIG0_REG];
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
            hold: std::array::from_fn(|i| self.r[RTC_CNTL_WDTCONFIG1_REG + 4 * i as u32]),
        }
    }

    pub fn bod_cfg(&self, a: &Analog) -> BodCfg {
        let c = self.r[RTC_CNTL_BROWN_OUT_REG];
        BodCfg {
            en: RTC_CNTL_BROWN_OUT_ENA.on(c),
            level: a.bod_level(),
            int_wait: RTC_CNTL_BROWN_OUT_INT_WAIT.get(c),
            rst_wait: RTC_CNTL_BROWN_OUT_RST_WAIT.get(c),
            rst_en: RTC_CNTL_BROWN_OUT_RST_ENA.on(c),
            chip: RTC_CNTL_BROWN_OUT_RST_SEL.on(c),
            ana: RTC_CNTL_BROWN_OUT_ANA_RST_EN.on(c),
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

    fn alarm(&self) -> u64 {
        (RTC_CNTL_SLP_VAL_HI.get(self.r[RTC_CNTL_SLP_TIMER1_REG]) as u64) << 32 | self.r[RTC_CNTL_SLP_TIMER0_REG] as u64
    }
    pub fn arm_timer(&mut self, s: &mut Sys, on: bool) {
        if on {
            let t = self.timer.when(s, self.alarm());
            s.at(Source::RtcTimer, t);
        } else {
            s.cancel(Source::RtcTimer);
        }
    }

    // Sleep

    fn sleep_request(&self) -> Sleep {
        let pwc = self.r[RTC_CNTL_DIG_PWC_REG];
        let clk = self.r[RTC_CNTL_CLK_CONF_REG];
        let deep = RTC_CNTL_DG_WRAP_PD_EN.on(pwc);
        let mask = RTC_CNTL_WAKEUP_ENA.get(self.r[RTC_CNTL_WAKEUP_STATE_REG]);
        let rej = self.r[RTC_CNTL_SLP_REJECT_CONF_REG];
        let rej_on = if deep {
            RTC_CNTL_DEEP_SLP_REJECT_EN.on(rej)
        } else {
            RTC_CNTL_LIGHT_SLP_REJECT_EN.on(rej)
        };
        Sleep {
            deep,
            wake: Self::sources(mask),
            reject: if rej_on {
                Self::sources(RTC_CNTL_SLEEP_REJECT_ENA.get(rej))
            } else {
                Wake::default()
            },
            xtal_off: !RTC_CNTL_XTL_FORCE_PU.on(self.r[RTC_CNTL_OPTIONS0_REG]),
            cpu_off: RTC_CNTL_CPU_TOP_PD_EN.on(pwc),
            // Hardware saves and restores the C3's CPU registers.
            cpu_restarts: false,
            rc_fast_on: RTC_CNTL_CK8M_FORCE_PU.on(clk),
        }
    }

    fn sources(m: u32) -> Wake {
        Wake {
            gpio: m & 1 << 2 != 0,
            timer: m & 1 << 3 != 0,
            wifi: m & 1 << 5 != 0,
            uart: [m & 1 << 6 != 0, m & 1 << 7 != 0],
            bt: m & 1 << 10 != 0,
            usb: m & 1 << 14 != 0,
            brownout: m & 1 << 16 != 0,
            rtc_gpio: false,
        }
    }
    fn mask(w: &Wake) -> u32 {
        (w.gpio as u32) << 2
            | (w.timer as u32) << 3
            | (w.wifi as u32) << 5
            | (w.uart[0] as u32) << 6
            | (w.uart[1] as u32) << 7
            | (w.bt as u32) << 10
            | (w.usb as u32) << 14
            | (w.brownout as u32) << 16
    }

    // Registers

    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            RTC_CNTL_INT_ST_REG => self.r[RTC_CNTL_INT_RAW_REG] & self.r[RTC_CNTL_INT_ENA_REG],
            RTC_CNTL_TIME_LOW0_REG => self.latch[0] as u32,
            RTC_CNTL_TIME_HIGH0_REG => (self.latch[0] >> 32) as u32,
            RTC_CNTL_TIME_LOW1_REG => self.latch[1] as u32,
            RTC_CNTL_TIME_HIGH1_REG => (self.latch[1] >> 32) as u32,
            RTC_CNTL_WDTWPROTECT_REG => self.r[off],
            RTC_CNTL_BROWN_OUT_REG => self.r[off] & 0x7fff_ffff | (self.bod.low() as u32) << 31,
            // Everything is powered and awake while somebody can read this.
            RTC_CNTL_LOW_POWER_ST_REG => RTC_CNTL_MAIN_STATE_IN_IDLE.mask() | RTC_CNTL_RDY_FOR_WAKEUP.mask(),
            RTC_CNTL_GPIO_WAKEUP_REG => self.r[off] & !0x3f | self.wake_pads,
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, a: &Analog, off: u32, v: u32) -> Effect {
        if self.locked && (RTC_CNTL_WDTCONFIG0_REG..=RTC_CNTL_WDTFEED_REG).contains(&off) {
            return Effect::None;
        }
        if self.swd_locked && off == RTC_CNTL_SWD_CONF_REG {
            return Effect::None;
        }
        match off {
            RTC_CNTL_OPTIONS0_REG => {
                self.r.store(off, v);
                if RTC_CNTL_SW_SYS_RST.on(v) {
                    s.ask_reset(Scope::Core, 0x03);
                } else if RTC_CNTL_SW_PROCPU_RST.on(v) {
                    s.ask_reset(Scope::Cpu, 0x0c);
                }
            }
            RTC_CNTL_SLP_TIMER1_REG => {
                self.r.store(off, v);
                if RTC_CNTL_MAIN_TIMER_ALARM_EN.on(v) {
                    self.arm_timer(s, true);
                }
            }
            RTC_CNTL_TIME_UPDATE_REG => {
                self.r.store(off, v);
                if RTC_CNTL_TIME_UPDATE.on(v) {
                    self.latch = [self.timer.count(s), self.latch[0]];
                }
            }
            RTC_CNTL_STATE0_REG => {
                self.r.store(off, v & !3);
                if RTC_CNTL_SW_CPU_INT.on(v) {
                    s.irq_dirty = true;
                }
                if RTC_CNTL_SLP_REJECT_CAUSE_CLR.on(v) {
                    self.r[RTC_CNTL_SLP_REJECT_CAUSE_REG] = 0;
                }
                if RTC_CNTL_SLEEP_EN.on(v) {
                    return Effect::Sleep(self.sleep_request());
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
            RTC_CNTL_INT_ENA_W1TS_REG => {
                self.r[RTC_CNTL_INT_ENA_REG] |= v;
                self.irq(s);
            }
            RTC_CNTL_INT_ENA_W1TC_REG => {
                self.r[RTC_CNTL_INT_ENA_REG] &= !v;
                self.irq(s);
            }
            RTC_CNTL_WDTCONFIG0_REG..=RTC_CNTL_WDTCONFIG4_REG => {
                let old = self.r.store(off, v);
                let on = |v| RTC_CNTL_WDT_EN.on(v) || RTC_CNTL_WDT_FLASHBOOT_MOD_EN.on(v);
                // The counter stands at zero while the watchdog is off.
                if off == RTC_CNTL_WDTCONFIG0_REG
                    && on(v)
                    && (!on(old) || !RTC_CNTL_WDT_EN.on(old) && RTC_CNTL_WDT_EN.on(v))
                {
                    let c = self.wdt_cfg();
                    self.wdt.feed(s, &c, self.wdt_delay);
                }
                self.arm_wdt(s);
            }
            RTC_CNTL_WDTFEED_REG => {
                if RTC_CNTL_WDT_FEED.on(v) {
                    let c = self.wdt_cfg();
                    self.wdt.feed(s, &c, self.wdt_delay);
                }
            }
            RTC_CNTL_WDTWPROTECT_REG => {
                self.r[off] = v;
                self.locked = v != WKEY;
            }
            RTC_CNTL_SWD_WPROTECT_REG => {
                self.r[off] = v;
                self.swd_locked = v != SWD_KEY;
            }
            RTC_CNTL_BROWN_OUT_REG => {
                self.r.store(off, v);
                self.update_bod(s, a);
            }
            RTC_CNTL_DIG_ISO_REG => {
                self.r.store(off, v);
                if RTC_CNTL_CLR_DG_PAD_AUTOHOLD.on(v) {
                    self.r.set(off, RTC_CNTL_DG_PAD_AUTOHOLD, 0);
                }
            }
            RTC_CNTL_GPIO_WAKEUP_REG => {
                self.r.store(off, v);
                if RTC_CNTL_GPIO_WAKEUP_STATUS_CLR.on(v) {
                    self.wake_pads = 0;
                }
            }
            RTC_CNTL_CLK_CONF_REG | RTC_CNTL_EXT_XTL_CONF_REG => {
                self.r.store(off, v);
                return Effect::Clocks;
            }
            _ => {
                self.r.store(off, v);
            }
        }
        Effect::None
    }

    pub fn sys_write(&mut self, off: u32, v: u32) -> Effect {
        let old = self.sys.store(off, v);
        match off {
            SYSTEM_PERIP_RST_EN0_REG => Effect::Reset(0, v & !old),
            SYSTEM_PERIP_RST_EN1_REG => Effect::Reset(1, v & !old),
            SYSTEM_SYSCLK_CONF_REG | SYSTEM_CPU_PER_CONF_REG => Effect::Clocks,
            SYSTEM_RTC_FASTMEM_CONFIG_REG => {
                if SYSTEM_RTC_MEM_CRC_START.on(v) && !SYSTEM_RTC_MEM_CRC_START.on(old) {
                    return Effect::Crc(SYSTEM_RTC_MEM_CRC_ADDR.get(v), SYSTEM_RTC_MEM_CRC_LEN.get(v));
                }
                Effect::None
            }
            _ => Effect::None,
        }
    }

    /// Is the clock of this peripheral on? Bits as in PERIP_CLK_EN0/1.
    pub fn gated(&self, reg: u32, bit: u8) -> bool {
        let clk = self.sys[SYSTEM_PERIP_CLK_EN0_REG + 4 * reg] >> bit & 1;
        let rst = self.sys[SYSTEM_PERIP_RST_EN0_REG + 4 * reg] >> bit & 1;
        clk == 0 || rst == 1
    }
}

impl Domain for C3 {
    fn reset(&mut self, s: &mut Sys, scope: Scope, reason: u8) {
        if scope >= Scope::Core {
            self.sys.reset();
            self.syscon.reset();
        }
        // Permission settings and their locks fall with the CPU.
        self.sensitive.reset();
        if scope >= Scope::System {
            self.r.reset();
            self.timer.zero(s);
            self.locked = false;
            self.swd_locked = false;
            self.bod.clear();
        }
        self.asleep = false;
        self.r
            .set(RTC_CNTL_RESET_STATE_REG, RTC_CNTL_RESET_CAUSE_PROCPU, reason as u32);
        self.wdt.feed(s, &self.wdt_cfg(), self.wdt_delay);
        self.irq(s);
    }

    fn clocks(&self, s: &mut Sys) {
        let c = self.sys[SYSTEM_SYSCLK_CONF_REG];
        let div = SYSTEM_PRE_DIV_CNT.get(c) as u64 + 1;
        let h = &mut s.hz;
        h.pll = false;
        (h.cpu, h.apb) = match SYSTEM_SOC_CLK_SEL.get(c) {
            1 => {
                h.pll = true;
                (
                    if SYSTEM_CPUPERIOD_SEL.get(self.sys[SYSTEM_CPU_PER_CONF_REG]) == 0 {
                        80_000_000
                    } else {
                        160_000_000
                    },
                    80_000_000,
                )
            }
            2 => (h.rc_fast / div, h.rc_fast / div),
            _ => (h.xtal / div, h.xtal / div),
        };
        h.crypto = h.apb;
        h.timer = [h.apb; 2];
        h.wdt = [h.xtal; 2];
        h.uart = [h.apb; 2];
        let k = self.r[RTC_CNTL_CLK_CONF_REG];
        let d256 = h.rc_fast / 256;
        let ext = if RTC_CNTL_XPD_XTAL_32K.on(self.r[RTC_CNTL_EXT_XTL_CONF_REG]) {
            s.xtal32k
        } else {
            0
        };
        h.cali = [h.rc_slow, d256, ext, 0];
        h.slow = match RTC_CNTL_ANA_CLK_RTC_SEL.get(k) {
            1 => ext,
            2 => d256,
            _ => h.rc_slow,
        };
    }

    fn arm_wdt(&mut self, s: &mut Sys) {
        let c = self.wdt_cfg();
        self.wdt.arm(s, &c, self.wdt_delay, self.asleep);
    }

    fn fire_wdt(&mut self, s: &mut Sys) {
        let c = self.wdt_cfg();
        if self.wdt.fire(s, &c, self.wdt_delay) {
            self.raise(s, RTC_CNTL_WDT_INT_RAW.mask());
        }
    }

    fn update_bod(&mut self, s: &mut Sys, a: &Analog) {
        let c = self.bod_cfg(a);
        self.bod.update(s, &c);
    }

    fn fire_bod(&mut self, s: &mut Sys, a: &Analog) {
        let c = self.bod_cfg(a);
        if self.bod.fire(s, &c) {
            self.raise(s, RTC_CNTL_BROWN_OUT_INT_RAW.mask());
        }
    }

    fn fire_timer(&mut self, s: &mut Sys) {
        self.raise(s, RTC_CNTL_MAIN_TIMER_INT_RAW.mask());
    }

    /// Pads frozen by RTC hold (0..=5) or digital hold.
    fn held(&self) -> u32 {
        let dig = self.r[RTC_CNTL_DIG_ISO_REG];
        let all = RTC_CNTL_DG_PAD_FORCE_HOLD.on(dig) || RTC_CNTL_DG_PAD_AUTOHOLD.on(dig);
        self.r[RTC_CNTL_PAD_HOLD_REG] & 0x3f
            | self.r[RTC_CNTL_DIG_PAD_HOLD_REG] & 0x3f_ffc0
            | if all { 0x3f_ffc0 } else { 0 }
    }

    /// GPIO0..5 that ask for a wake-up through RTC_CNTL_GPIO_WAKEUP.
    fn rtc_pads(&self, level: &dyn Fn(u8) -> bool) -> u32 {
        let c = self.r[RTC_CNTL_GPIO_WAKEUP_REG];
        (0..6u8)
            .filter(|&p| {
                c >> (31 - p) & 1 != 0 && level(p) == (c >> (23 - 3 * p) & 7 == 5) && c >> (23 - 3 * p) & 7 >= 4
            })
            .fold(0, |a, p| a | 1 << p)
    }

    fn rejected(&mut self, s: &mut Sys, w: &Wake) {
        self.r[RTC_CNTL_SLP_REJECT_CAUSE_REG] = Self::mask(w);
        self.r.set(RTC_CNTL_STATE0_REG, RTC_CNTL_SLEEP_EN, 0);
        self.raise(s, RTC_CNTL_SLP_REJECT_INT_RAW.mask());
    }

    fn woke(&mut self, s: &mut Sys, w: &Wake) {
        self.r[RTC_CNTL_SLP_WAKEUP_CAUSE_REG] = Self::mask(w);
        self.r.set(RTC_CNTL_STATE0_REG, RTC_CNTL_SLEEP_EN, 0);
        self.asleep = false;
        self.raise(s, RTC_CNTL_SLP_WAKEUP_INT_RAW.mask());
        self.arm_wdt(s);
    }

    fn timer(&mut self) -> &mut SlowTimer {
        &mut self.timer
    }
    fn alarmed(&self) -> bool {
        RTC_CNTL_MAIN_TIMER_INT_RAW.on(self.r[RTC_CNTL_INT_RAW_REG])
    }
    fn set_wdt_delay(&mut self, sel: u32) {
        self.wdt_delay = sel;
    }
    fn bod(&mut self) -> &mut Bod {
        &mut self.bod
    }
    fn set_wake_pads(&mut self, pads: u32) {
        self.wake_pads = pads;
    }
    fn fall_asleep(&mut self, s: &mut Sys) {
        self.asleep = true;
        self.arm_wdt(s);
    }
}

/// Peripheral pages with the clock gate that feeds them: register 0 or 1, and the bit.
const GATES: &[(u32, u32, Field)] = &[
    (0x60000, 0, SYSTEM_UART_CLK_EN),
    (0x60010, 0, SYSTEM_UART1_CLK_EN),
    (0x60013, 0, SYSTEM_I2C_EXT0_CLK_EN),
    (0x60016, 0, SYSTEM_RMT_CLK_EN),
    (0x60019, 0, SYSTEM_LEDC_CLK_EN),
    (0x6001f, 0, SYSTEM_TIMERGROUP_CLK_EN),
    (0x60020, 0, SYSTEM_TIMERGROUP1_CLK_EN),
    (0x60023, 0, SYSTEM_SYSTIMER_CLK_EN),
    (0x60024, 0, SYSTEM_SPI2_CLK_EN),
    (0x6002b, 0, SYSTEM_TWAI_CLK_EN),
    // The only unit hangs on what the register calls the second one (`i2s_ll_enable_bus_clock`).
    (0x6002d, 0, SYSTEM_I2S1_CLK_EN),
    (0x6003a, 1, SYSTEM_CRYPTO_AES_CLK_EN),
    (0x6003b, 1, SYSTEM_CRYPTO_SHA_CLK_EN),
    (0x6003c, 1, SYSTEM_CRYPTO_RSA_CLK_EN),
    (0x6003e, 1, SYSTEM_CRYPTO_HMAC_CLK_EN),
    (0x6003f, 1, SYSTEM_DMA_CLK_EN),
    (0x60040, 0, SYSTEM_APB_SARADC_CLK_EN),
];

impl Soc {
    pub fn read_c3(&mut self, a: u32) -> u32 {
        let off = a & 0xfff;
        let s = &mut self.s;
        let Low::C3(c) = &mut self.low else {
            unreachable!("asked by the C3 only")
        };
        match a >> 12 {
            0x60000 => self.uart[0].read(s, &mut self.pins, off),
            0x60010 => self.uart[1].read(s, &mut self.pins, off),
            0x60013 if off < 0x200 => self.i2c.read(s, off),
            0x6002b if off < 0x100 => self.twai[0].read(s, off),
            0x60002 if off < 0x400 => self.mspi.read(s, 1, off),
            0x60003 if off < 0x400 => self.mspi.read(s, 0, off),
            0x60004 if off < 0x800 => self.pins.read(off),
            0x60008 if off < 0x200 => c.read(off),
            0x60016 if off < 0x100 => self.rmt.read(off),
            0x60016 if (0x400..0x700).contains(&off) => self.rmt.ram_read(off - 0x400),
            0x60019 if off < 0x200 => self.ledc.read(s, off),
            0x60040 if off < 0x400 => self.adc.read(&self.analog, off),
            0x60008 if (0x800..0xa00).contains(&off) => self.efuse.read(off - 0x800),
            0x60009 => self.pins.read_mux(off),
            0x6000e if off < 8 => self.analog.status(off as usize / 4),
            // The PLL has always finished its calibration.
            0x6000e if off == 0x40 => self.store(a)[off] | 1 << 24,
            0x6000e if off < 0x100 => self.store(a)[off],
            0x6001f => self.timg[0].read(s, off),
            0x60020 => self.timg[1].read(s, off),
            0x60023 => self.systimer.read(s, off),
            0x60026 if off == 0xb0 => self.rng.noise(s.now),
            0x60026 if off < 0x400 => c.syscon[off],
            0x60024 if off < 0x100 => self.spi.read(off),
            0x6002d if off < 0x100 => self.i2s.read(s, off),
            0x6003a => self.aes.read(s, off),
            0x6003b => self.sha.read(s, off),
            0x6003c => self.rsa.read(s, off),
            0x6003e => self.hmac.read(off),
            0x6003f if off < 0x400 => self.dma.read(off),
            0x60043 if off < 0x100 => self.usb.read(s, off),
            0x600c0 if off == SYSTEM_SYSCLK_CONF_REG => {
                c.sys[off] | SYSTEM_CLK_XTAL_FREQ.put((s.hz.xtal / 1_000_000) as u32)
            }
            0x600c0 => c.sys[off],
            0x600c1 => c.sensitive[off],
            0x600c2 => self.intc.read(s, off),
            0x600c4 if off < 0x400 => self.mspi.cache_read(off),
            0x600c5 if off < 0x200 => self.mspi.mmu_read(off / 4),
            0x600ce if off < 0x100 => self.assist.read(off),
            _ => self.other_read(a),
        }
    }

    pub fn write_c3(&mut self, a: u32, v: u32) {
        let (page, off) = (a >> 12, a & 0xfff);
        let s = &mut self.s;
        let Low::C3(c) = &mut self.low else {
            unreachable!("asked by the C3 only")
        };
        // Drivers set the core reset bit of a UART just before they release the peripheral
        // (`uart_ll_reset_register`), so that one gets through.
        let uart_reset = matches!(page, 0x60000 | 0x60010) && off == UART_CLK_CONF_REG;
        if !uart_reset && GATES.iter().any(|gate| gate.0 == page && c.gated(gate.1, gate.2 .0)) {
            return s.without_clock(a, v);
        }
        match page {
            0x60000 => self.uart[0].write(s, &mut self.pins, off, v),
            0x60010 => self.uart[1].write(s, &mut self.pins, off, v),
            0x60013 if off < 0x200 => self.i2c.write(s, &mut self.pins, off, v),
            0x6002b if off < 0x100 => self.twai[0].write(s, &mut self.pins, off, v),
            0x60002 if off < 0x400 => self.mspi.write(s, &mut self.mem, &mut self.flash, 1, off, v),
            0x60003 if off < 0x400 => self.mspi.write(s, &mut self.mem, &mut self.flash, 0, off, v),
            0x60004 if off < 0x800 => {
                self.pins.write(s, off, v);
                self.gpio_irq();
            }
            0x60008 if off < 0x200 => {
                let effect = c.write(s, &self.analog, off, v);
                let held = c.held() as u64;
                if held != self.pins.hold {
                    self.pins.set_hold(s, held);
                }
                self.effect(effect);
            }
            0x60008 if (0x800..0xa00).contains(&off) => self.efuse.write(s, off - 0x800, v),
            0x60009 => {
                self.pins.write_mux(s, off, v);
                self.gpio_irq();
            }
            0x6000e if off < 8 => self.analog_command(off as usize / 4, v),
            0x6000e if off < 0x100 => {
                self.store(a).store(off, v);
            }
            0x60016 if off < 0x100 => self.rmt.write(s, &mut self.pins, off, v),
            0x60016 if (0x400..0x700).contains(&off) => self.rmt.ram_write(off - 0x400, v),
            0x60019 if off < 0x200 => self.ledc.write(s, &mut self.pins, off, v),
            0x60040 if off < 0x400 => self.adc.write(s, off, v),
            0x6001f => self.timg[0].write(s, off, v),
            0x60020 => self.timg[1].write(s, off, v),
            0x60023 => self.systimer.write(s, off, v),
            0x60026 if off < 0x400 => {
                c.syscon.store(off, v);
            }
            0x60024 if off < 0x100 => self.spi.write(s, &mut self.pins, off, v),
            0x6002d if off < 0x100 => self.i2s.write(s, &mut self.pins, &self.mem, off, v),
            0x6003a => self.aes.write(s, &mut self.mem, &mut self.dma, off, v),
            0x6003b => self.sha.write(s, &mut self.mem, &mut self.dma, off, v),
            0x6003c => self.rsa.write(s, off, v),
            0x6003e => self.hmac.write(&self.efuse, off, v),
            0x6003f if off < 0x400 => self.write_dma(off, v),
            0x60043 if off < 0x100 => self.write_usb(off, v),
            0x600c0 => {
                let effect = c.sys_write(off, v);
                if (SYSTEM_CPU_INTR_FROM_CPU_0_REG..=SYSTEM_CPU_INTR_FROM_CPU_3_REG).contains(&off) {
                    let n = (off - SYSTEM_CPU_INTR_FROM_CPU_0_REG) / 4;
                    s.set_irq(ETS_FROM_CPU_INTR0_SOURCE + n as u8, v & 1 != 0);
                }
                self.effect(effect);
            }
            0x600c1 => {
                c.sensitive.store(off, v);
            }
            0x600c2 => self.intc.write(s, off, v),
            0x600c4 if off < 0x400 => self.mspi.cache_write(s, off, v),
            0x600c5 if off < 0x200 => self.mspi.mmu_write(s, off / 4, v),
            0x600ce if off < 0x100 => self.assist.write(s, off, v),
            _ => self.other_write(a, v),
        }
    }

    /// Reset lines of single peripherals went up: register 0 or 1, and the bits.
    pub fn reset_c3(&mut self, register: usize, bits: u32) {
        let s = &mut self.s;
        let on = |r: usize, line: Field| register == r && line.on(bits);
        for (n, line) in [SYSTEM_UART_RST, SYSTEM_UART1_RST].into_iter().enumerate() {
            if on(0, line) {
                self.uart[n].reset(s, &mut self.pins);
            }
        }
        for (n, line) in [SYSTEM_TIMERGROUP_RST, SYSTEM_TIMERGROUP1_RST].into_iter().enumerate() {
            if on(0, line) {
                self.timg[n].reset(s, false);
            }
        }
        if on(0, SYSTEM_I2C_EXT0_RST) {
            self.i2c.reset(s, &mut self.pins);
        }
        if on(0, SYSTEM_TWAI_RST) {
            self.twai[0].reset(s, &mut self.pins);
        }
        if on(0, SYSTEM_RMT_RST) {
            self.rmt.reset(s, &mut self.pins);
        }
        if on(0, SYSTEM_LEDC_RST) {
            self.ledc.reset(s, &mut self.pins);
        }
        if on(0, SYSTEM_APB_SARADC_RST) {
            self.adc.reset(s);
        }
        if on(0, SYSTEM_SYSTIMER_RST) {
            self.systimer.reset(s);
        }
        if on(0, SYSTEM_I2S1_RST) {
            self.i2s.reset(s, &mut self.pins);
        }
        if on(0, SYSTEM_SPI2_RST) {
            self.spi.reset(s, &mut self.pins);
        }
        if on(1, SYSTEM_DMA_RST) {
            self.dma.reset(s);
        }
        if on(1, SYSTEM_CRYPTO_SHA_RST) {
            self.sha.reset(s);
        }
        if on(1, SYSTEM_CRYPTO_AES_RST) {
            self.aes.reset(s);
        }
        if on(1, SYSTEM_CRYPTO_RSA_RST) {
            self.rsa.reset(s);
        }
        if on(1, SYSTEM_CRYPTO_HMAC_RST) {
            self.hmac = Hmac::default();
        }
    }
}
