//! RTC_CNTL of the ESP32-S3: the registers of the C3 in another order, with the
//! switches for a second core and the wake-up pads of the first ESP32. RTC_IO,
//! the pads that stay alive in deep sleep, is here as well.

use crate::low::{Bod, BodCfg, Rwdt, SlowTimer, WdtCfg};
use crate::misc::Analog;
use crate::pins::{Pins, RtcPad};
use crate::reg::Regs;
use crate::regs::s3::*;
use crate::sys::{Scope, Source, Sys};
use crate::timg::WKEY;

const SWD_KEY: u32 = 0x8f1d_312a;

/// Wake-up sources, as numbered in RTC_CNTL_WAKEUP_ENA (`soc/rtc.h`).
pub mod wake {
    pub const EXT0: u32 = 1 << 0;
    pub const EXT1: u32 = 1 << 1;
    pub const GPIO: u32 = 1 << 2;
    pub const TIMER: u32 = 1 << 3;
    pub const UART0: u32 = 1 << 6;
    pub const UART1: u32 = 1 << 7;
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
    /// Pads were frozen or let go.
    Hold,
}

pub struct Rtc {
    pub r: Regs,
    pub timer: SlowTimer,
    wdt: Rwdt,
    pub bod: Bod,
    latch: [u64; 2],
    locked: bool,
    swd_locked: bool,
    pub wdt_delay: u32,
    pub asleep: bool,
}

impl Rtc {
    pub fn new(s: &Sys) -> Rtc {
        Rtc {
            r: Regs::new(s.table, "RTCCNTL", 0x200),
            timer: SlowTimer::default(),
            wdt: Rwdt::default(),
            bod: Bod::default(),
            latch: [0; 2],
            locked: false,
            swd_locked: false,
            wdt_delay: 0,
            asleep: false,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, scope: Scope, reason: u8) {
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
        if scope >= Scope::Core {
            // The second core went down together with everything else.
            self.app_reason(reason);
        }
        let config = self.wdt_cfg();
        self.wdt.feed(s, &config, self.wdt_delay);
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

    pub fn clocks(&self, s: &mut Sys, system: &Regs) {
        let config = system[SYSTEM_SYSCLK_CONF_REG];
        let divider = SYSTEM_PRE_DIV_CNT.get(config) as u64 + 1;
        let hz = &mut s.hz;
        hz.pll = SYSTEM_SOC_CLK_SEL.get(config) == 1;
        (hz.cpu, hz.apb) = match SYSTEM_SOC_CLK_SEL.get(config) {
            1 => (
                [80_000_000, 160_000_000, 240_000_000, 240_000_000]
                    [SYSTEM_CPUPERIOD_SEL.get(system[SYSTEM_CPU_PER_CONF_REG]) as usize & 3],
                80_000_000,
            ),
            2 => (hz.rc_fast / divider, hz.rc_fast / divider),
            _ => (hz.xtal / divider, hz.xtal / divider),
        };
        hz.crypto = hz.apb;
        hz.timer = [hz.apb; 2];
        // Unlike the C3, whose watchdogs count the crystal (`mwdt_ll.h`).
        hz.wdt = [hz.apb; 2];
        let clocks = self.r[RTC_CNTL_CLK_CONF_REG];
        let d256 = hz.rc_fast / 256;
        let crystal = if RTC_CNTL_XPD_XTAL_32K.on(self.r[RTC_CNTL_EXT_XTL_CONF_REG]) {
            s.xtal32k
        } else {
            0
        };
        hz.cali = [hz.rc_slow, d256, crystal, 0];
        hz.slow = match RTC_CNTL_ANA_CLK_RTC_SEL.get(clocks) {
            1 => crystal,
            2 => d256,
            _ => hz.rc_slow,
        };
    }

    // Watchdog, brownout, alarm

    fn wdt_cfg(&self) -> WdtCfg {
        let config = self.r[RTC_CNTL_WDTCONFIG0_REG];
        WdtCfg {
            en: RTC_CNTL_WDT_EN.on(config),
            flashboot: RTC_CNTL_WDT_FLASHBOOT_MOD_EN.on(config),
            pause_in_sleep: RTC_CNTL_WDT_PAUSE_IN_SLP.on(config),
            cpu_reset: RTC_CNTL_WDT_PROCPU_RESET_EN.on(config),
            action: [
                RTC_CNTL_WDT_STG0.get(config),
                RTC_CNTL_WDT_STG1.get(config),
                RTC_CNTL_WDT_STG2.get(config),
                RTC_CNTL_WDT_STG3.get(config),
            ],
            hold: std::array::from_fn(|i| self.r[RTC_CNTL_WDTCONFIG1_REG + 4 * i as u32]),
        }
    }
    pub fn arm_wdt(&mut self, s: &mut Sys) {
        let config = self.wdt_cfg();
        self.wdt.arm(s, &config, self.wdt_delay, self.asleep);
    }
    pub fn fire_wdt(&mut self, s: &mut Sys) {
        let config = self.wdt_cfg();
        if self.wdt.fire(s, &config, self.wdt_delay) {
            self.raise(s, RTC_CNTL_WDT_INT_RAW.mask());
        }
    }

    fn bod_cfg(&self, analog: &Analog) -> BodCfg {
        let config = self.r[RTC_CNTL_BROWN_OUT_REG];
        BodCfg {
            en: RTC_CNTL_BROWN_OUT_ENA.on(config),
            level: analog.bod_level(),
            int_wait: RTC_CNTL_BROWN_OUT_INT_WAIT.get(config),
            rst_wait: RTC_CNTL_BROWN_OUT_RST_WAIT.get(config),
            rst_en: RTC_CNTL_BROWN_OUT_RST_ENA.on(config),
            chip: RTC_CNTL_BROWN_OUT_RST_SEL.on(config),
            ana: RTC_CNTL_BROWN_OUT_ANA_RST_EN.on(config),
        }
    }
    pub fn update_bod(&mut self, s: &mut Sys, analog: &Analog) {
        let config = self.bod_cfg(analog);
        self.bod.update(s, &config);
    }
    pub fn fire_bod(&mut self, s: &mut Sys, analog: &Analog) {
        let config = self.bod_cfg(analog);
        if self.bod.fire(s, &config) {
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
    pub fn fire_timer(&mut self, s: &mut Sys) {
        self.raise(s, RTC_CNTL_MAIN_TIMER_INT_RAW.mask());
    }
    pub fn alarmed(&self) -> bool {
        RTC_CNTL_MAIN_TIMER_INT_RAW.on(self.r[RTC_CNTL_INT_RAW_REG])
    }

    // Sleep

    fn nap(&self) -> Nap {
        let deep = RTC_CNTL_DG_WRAP_PD_EN.on(self.r[RTC_CNTL_DIG_PWC_REG]);
        let reject = self.r[RTC_CNTL_SLP_REJECT_CONF_REG];
        let on = if deep {
            RTC_CNTL_DEEP_SLP_REJECT_EN.on(reject)
        } else {
            RTC_CNTL_LIGHT_SLP_REJECT_EN.on(reject)
        };
        Nap {
            deep,
            wake: RTC_CNTL_WAKEUP_ENA.get(self.r[RTC_CNTL_WAKEUP_STATE_REG]),
            reject: if on { RTC_CNTL_SLEEP_REJECT_ENA.get(reject) } else { 0 },
            xtal_off: !RTC_CNTL_XTL_FORCE_PU.on(self.r[RTC_CNTL_OPTIONS0_REG]),
        }
    }
    pub fn rejected(&mut self, s: &mut Sys, by: u32) {
        self.r[RTC_CNTL_SLP_REJECT_CAUSE_REG] = by;
        self.raise(s, RTC_CNTL_SLP_REJECT_INT_RAW.mask());
    }
    pub fn fall_asleep(&mut self, s: &mut Sys) {
        self.asleep = true;
        self.arm_wdt(s);
    }
    pub fn woke(&mut self, s: &mut Sys, by: u32) {
        self.r[RTC_CNTL_SLP_WAKEUP_CAUSE_REG] = by;
        self.asleep = false;
        self.raise(s, RTC_CNTL_SLP_WAKEUP_INT_RAW.mask());
        self.arm_wdt(s);
    }

    /// Pads frozen by their hold bit: GPIO0 to 21 in the RTC domain, the others
    /// from bit 1 of DIG_PAD_HOLD (`gpio_periph.c`), or all of those at once.
    pub fn held(&self) -> u64 {
        const DIGITAL: u64 = ((1 << 49) - 1) & !((1 << 22) - 1);
        let isolation = self.r[RTC_CNTL_DIG_ISO_REG];
        let all = RTC_CNTL_DG_PAD_FORCE_HOLD.on(isolation) || RTC_CNTL_DG_PAD_AUTOHOLD.on(isolation);
        self.r[RTC_CNTL_PAD_HOLD_REG] as u64 & 0x3f_ffff
            | (self.r[RTC_CNTL_DIG_PAD_HOLD_REG] as u64) << 21 & DIGITAL
            | if all { DIGITAL } else { 0 }
    }

    // Registers

    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            RTC_CNTL_INT_ST_REG => self.r[RTC_CNTL_INT_RAW_REG] & self.r[RTC_CNTL_INT_ENA_REG],
            RTC_CNTL_TIME_LOW0_REG => self.latch[0] as u32,
            RTC_CNTL_TIME_HIGH0_REG => (self.latch[0] >> 32) as u32,
            RTC_CNTL_TIME_LOW1_REG => self.latch[1] as u32,
            RTC_CNTL_TIME_HIGH1_REG => (self.latch[1] >> 32) as u32,
            RTC_CNTL_BROWN_OUT_REG => self.r[offset] & 0x7fff_ffff | (self.bod.low() as u32) << 31,
            // Everything is powered and awake while somebody can read this.
            RTC_CNTL_LOW_POWER_ST_REG => RTC_CNTL_MAIN_STATE_IN_IDLE.mask() | RTC_CNTL_RDY_FOR_WAKEUP.mask(),
            _ => self.r[offset],
        }
    }

    pub fn write(&mut self, s: &mut Sys, analog: &Analog, offset: u32, value: u32) -> Effect {
        if self.locked && (RTC_CNTL_WDTCONFIG0_REG..=RTC_CNTL_WDTFEED_REG).contains(&offset) {
            return Effect::None;
        }
        if self.swd_locked && offset == RTC_CNTL_SWD_CONF_REG {
            return Effect::None;
        }
        match offset {
            RTC_CNTL_OPTIONS0_REG => {
                self.r.store(offset, value);
                if RTC_CNTL_SW_SYS_RST.on(value) {
                    s.ask_reset(Scope::Core, 3);
                } else {
                    if RTC_CNTL_SW_APPCPU_RST.on(value) {
                        s.reset_second = Some(12);
                        s.end = true;
                    }
                    if RTC_CNTL_SW_PROCPU_RST.on(value) {
                        s.ask_reset(Scope::Cpu, 12);
                    }
                }
                return Effect::Stall;
            }
            RTC_CNTL_SW_CPU_STALL_REG => {
                self.r.store(offset, value);
                return Effect::Stall;
            }
            RTC_CNTL_SLP_TIMER1_REG => {
                self.r.store(offset, value);
                if RTC_CNTL_MAIN_TIMER_ALARM_EN.on(value) {
                    let goal = (RTC_CNTL_SLP_VAL_HI.get(value) as u64) << 32 | self.r[RTC_CNTL_SLP_TIMER0_REG] as u64;
                    let t = self.timer.when(s, goal);
                    s.at(Source::RtcTimer, t);
                }
            }
            RTC_CNTL_TIME_UPDATE_REG => {
                self.r.store(offset, value);
                if RTC_CNTL_TIME_UPDATE.on(value) {
                    self.latch = [self.timer.count(s), self.latch[0]];
                }
            }
            RTC_CNTL_STATE0_REG => {
                self.r.store(
                    offset,
                    value & !(RTC_CNTL_SLEEP_EN.mask() | RTC_CNTL_SLP_REJECT_CAUSE_CLR.mask()),
                );
                if RTC_CNTL_SLP_REJECT_CAUSE_CLR.on(value) {
                    self.r[RTC_CNTL_SLP_REJECT_CAUSE_REG] = 0;
                }
                if RTC_CNTL_SLEEP_EN.on(value) {
                    return Effect::Sleep(self.nap());
                }
            }
            RTC_CNTL_INT_ENA_REG => {
                self.r.store(offset, value);
                self.irq(s);
            }
            RTC_CNTL_INT_CLR_REG => {
                self.r[RTC_CNTL_INT_RAW_REG] &= !value;
                self.irq(s);
            }
            RTC_CNTL_INT_ENA_W1TS_REG => {
                self.r[RTC_CNTL_INT_ENA_REG] |= value;
                self.irq(s);
            }
            RTC_CNTL_INT_ENA_W1TC_REG => {
                self.r[RTC_CNTL_INT_ENA_REG] &= !value;
                self.irq(s);
            }
            RTC_CNTL_WDTCONFIG0_REG..=RTC_CNTL_WDTCONFIG4_REG => {
                let old = self.r.store(offset, value);
                let on = |value| RTC_CNTL_WDT_EN.on(value) || RTC_CNTL_WDT_FLASHBOOT_MOD_EN.on(value);
                // The counter stands at zero while the watchdog is off.
                if offset == RTC_CNTL_WDTCONFIG0_REG
                    && on(value)
                    && (!on(old) || !RTC_CNTL_WDT_EN.on(old) && RTC_CNTL_WDT_EN.on(value))
                {
                    let config = self.wdt_cfg();
                    self.wdt.feed(s, &config, self.wdt_delay);
                }
                self.arm_wdt(s);
            }
            RTC_CNTL_WDTFEED_REG => {
                if RTC_CNTL_WDT_FEED.on(value) {
                    let config = self.wdt_cfg();
                    self.wdt.feed(s, &config, self.wdt_delay);
                }
            }
            RTC_CNTL_WDTWPROTECT_REG => {
                self.r[offset] = value;
                self.locked = value != WKEY;
            }
            RTC_CNTL_SWD_WPROTECT_REG => {
                self.r[offset] = value;
                self.swd_locked = value != SWD_KEY;
            }
            RTC_CNTL_BROWN_OUT_REG => {
                self.r.store(offset, value);
                self.update_bod(s, analog);
            }
            RTC_CNTL_DIG_ISO_REG => {
                self.r.store(offset, value);
                if RTC_CNTL_CLR_DG_PAD_AUTOHOLD.on(value) {
                    self.r.set(offset, RTC_CNTL_DG_PAD_AUTOHOLD, 0);
                }
                return Effect::Hold;
            }
            RTC_CNTL_PAD_HOLD_REG | RTC_CNTL_DIG_PAD_HOLD_REG => {
                self.r.store(offset, value);
                return Effect::Hold;
            }
            RTC_CNTL_EXT_WAKEUP1_REG => {
                self.r.store(offset, value);
                if RTC_CNTL_EXT_WAKEUP1_STATUS_CLR.on(value) {
                    self.r[RTC_CNTL_EXT_WAKEUP1_STATUS_REG] = 0;
                }
            }
            RTC_CNTL_CLK_CONF_REG | RTC_CNTL_EXT_XTL_CONF_REG => {
                self.r.store(offset, value);
                return Effect::Clocks;
            }
            _ => {
                self.r.store(offset, value);
            }
        }
        Effect::None
    }
}

// RTC_IO

/// GPIO0 to 21 are RTC pads of the same number, all with the same registers.
pub const PADS: usize = 22;
const PAD0: u32 = RTC_IO_TOUCH_PAD0_REG;

pub struct RtcIo {
    pub r: Regs,
}

impl RtcIo {
    pub fn new(s: &Sys) -> RtcIo {
        RtcIo {
            r: Regs::new(s.table, "RTCIO", 0x200),
        }
    }
    pub fn reset(&mut self) {
        self.r.reset();
    }

    /// Tell the pads what this domain does with them. While a pad belongs to
    /// the IO_MUX, its settings here have no say.
    pub fn apply(&self, s: &mut Sys, pins: &mut Pins) {
        for pad in 0..PADS {
            let value = self.r[PAD0 + 4 * pad as u32];
            let mine = RTC_IO_TOUCH_PAD0_MUX_SEL.on(value);
            let bit = |register| self.r[register] >> (10 + pad) & 1 != 0;
            let wanted = mine.then(|| RtcPad {
                taken: Some(bit(RTC_GPIO_ENABLE_REG).then(|| bit(RTC_GPIO_OUT_REG))),
                pulls: (RTC_IO_TOUCH_PAD0_RUE.on(value), RTC_IO_TOUCH_PAD0_RDE.on(value)),
            });
            if pins.rtc[pad] != wanted {
                pins.rtc[pad] = wanted;
                pins.update(s, pad);
            }
        }
    }

    /// Whether a pad with a wake-up level of its own is at that level.
    pub fn wakes(&self, pins: &Pins) -> bool {
        (0..PADS).any(|pad| {
            let config = self.r[RTC_GPIO_PIN0_REG + 4 * pad as u32];
            RTC_GPIO_PIN0_WAKEUP_ENABLE.on(config)
                && matches!(
                    (RTC_GPIO_PIN0_INT_TYPE.get(config), pins.level(pad)),
                    (4, false) | (5, true)
                )
        })
    }

    pub fn read(&self, pins: &Pins, offset: u32) -> u32 {
        match offset {
            RTC_GPIO_IN_REG => (0..PADS).fold(0, |levels, pad| levels | (pins.level(pad) as u32) << (10 + pad)),
            _ => self.r[offset],
        }
    }

    pub fn write(&mut self, s: &mut Sys, pins: &mut Pins, offset: u32, value: u32) {
        let group = [RTC_GPIO_OUT_REG, RTC_GPIO_ENABLE_REG, RTC_GPIO_STATUS_REG]
            .into_iter()
            .find(|b| (b + 4..b + 12).contains(&offset));
        match group {
            Some(b) if offset == b + 4 => self.r[b] |= value & 0xffff_fc00,
            Some(b) => self.r[b] &= !value,
            None => {
                self.r.store(offset, value);
            }
        }
        self.apply(s, pins);
    }
}
