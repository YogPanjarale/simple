//! What surrounds the two cores: address map, resets, clocks, sleep, and the wiring between
//! peripherals and pads.
//!
//! Peripheral accesses of both cores happen in the order of their cycles. One that comes before
//! something the other core or an event still has to do is refused with `Fault::Retry`, and the run
//! loop lets the other side catch up first.

use super::crypto::{Aes, Rsa, Sha};
use super::dport::{self, Dport};
use super::efuse::Efuse;
use super::rmt::Rmt;
use super::rtc::{self, wake, Nap, Rtc, RtcIo};
use super::sens::Sens;
use super::spi::Spi;
use super::timg::Timg;
use super::ROM_END;
use crate::flash::Flash;
use crate::i2c::I2c;
use crate::i2s::I2s;
use crate::ledc::Ledc;
use crate::mcpwm::Mcpwm;
use crate::misc::{Analog, Rng};
use crate::pcnt::Pcnt;
use crate::pins::Pins;
use crate::power::{Level, Mode, RadioState};
use crate::reg::{Field, Regs};
use crate::regs::esp32::*;
use crate::soc::FLASH_AT;
use crate::sys::{Hz, Model, Scope, Source, Sys};
use crate::twai::Twai;
use crate::two_cores::{Fronts, SharedBus, NOWHERE};
use crate::uart::Uart;
use silicon::chip::Severity;
use silicon::core;
use silicon::counter::Counter;
use silicon::mem::{BankId, BankKind, Fault, Mem};
use silicon::time::US;
use std::collections::HashMap;

/// Cycles for which the peripheral bus keeps a core waiting for a read. The bus runs at 80 MHz, a
/// third of the usual core clock. Espressif publishes no figure.
const APB_READ: u32 = 20;
/// The same for a register of DPORT itself.
const DPORT_READ: u32 = 8;

const RTC_SLOW_AT: u32 = 0x5000_0000;
const RTC_FAST_AT: u32 = 0x3ff8_0000;
const RTC_SIZE: u32 = 8 << 10;
const SRAM0_AT: u32 = 0x4007_0000;
const SRAM0_SIZE: u32 = 192 << 10;
/// SRAM2 and SRAM1. Memory maps whole pages of 64 KiB; the first 56 KiB here do not exist.
const SRAM1_BANK_AT: u32 = 0x3ffa_0000;
const SRAM1_AT: u32 = 0x3ffa_e000;
const SRAM1_SIZE: u32 = 0x6_0000;

/// The variables of the mask ROM exist twice, this far apart. The APP CPU reads other pointers to
/// them from the same addresses at the start of the ROM.
const ROM_VARIABLES: std::ops::RangeInclusive<u32> = 0x3ffe_0010..=0x3ffe_3f20;
const APP_VARIABLES: u32 = 0x3f10;

/// IO_MUX register of each pad; 0 for pads that do not exist. ESP32 reference manual, "IO_MUX
/// Register Summary".
const MUX: [u8; 40] = [
    0x44, 0x88, 0x40, 0x84, 0x48, 0x6c, 0x60, 0x64, 0x68, 0x54, 0x58, 0x5c, 0x34, 0x38, 0x30, 0x3c, 0x4c, 0x50, 0x70,
    0x74, 0x78, 0x7c, 0x80, 0x8c, 0, 0x24, 0x28, 0x2c, 0, 0, 0, 0, 0x1c, 0x20, 0x14, 0x18, 0x04, 0x08, 0x0c, 0x10,
];

/// Peripherals by page, with the bit in PERIP_CLK_EN that feeds them.
const GATES: &[(u32, Field)] = &[
    (0x3ff4_0000, DPORT_UART_CLK_EN),
    (0x3ff5_0000, DPORT_UART1_CLK_EN),
    (0x3ff6_e000, DPORT_UART2_CLK_EN),
    (0x3ff5_f000, DPORT_TIMERGROUP_CLK_EN),
    (0x3ff6_0000, DPORT_TIMERGROUP1_CLK_EN),
    (0x3ff4_2000, DPORT_SPI01_CLK_EN),
    (0x3ff4_3000, DPORT_SPI01_CLK_EN),
    (0x3ff5_6000, DPORT_RMT_CLK_EN),
    (0x3ff4_f000, DPORT_I2S0_CLK_EN),
    (0x3ff6_d000, DPORT_I2S1_CLK_EN),
    (0x3ff5_9000, DPORT_LEDC_CLK_EN),
    (0x3ff5_7000, DPORT_PCNT_CLK_EN),
    (0x3ff5_e000, DPORT_PWM0_CLK_EN),
    (0x3ff6_c000, DPORT_PWM1_CLK_EN),
    (0x3ff6_b000, DPORT_TWAI_CLK_EN),
    (0x3ff5_3000, DPORT_I2C_EXT0_CLK_EN),
    (0x3ff6_7000, DPORT_I2C_EXT1_CLK_EN),
];

const UNSHARED: &str = "the address map has no overlaps";

pub struct Bus {
    pub s: Sys,
    pub mem: Mem,
    /// Edges of the CPU clock.
    pub clock: Counter,
    /// The core at work and the clock cycle of its instruction.
    core: usize,
    cycle: u64,
    /// How far each core has got.
    pub fronts: Fronts,
    pub pins: Pins,
    /// PIN_CTRL of the IO_MUX: clock outputs, which are not modelled.
    pin_control: u32,
    pub dport: Dport,
    pub rtc: Rtc,
    rtcio: RtcIo,
    timg: [Timg; 2],
    uart: [Uart; 3],
    pub i2c: [I2c; 2],
    spi: [Spi; 4],
    i2s: [I2s; 2],
    pub flash: Flash,
    ledc: Ledc,
    rmt: Rmt,
    pcnt: Pcnt,
    pwm: [Mcpwm; 2],
    twai: Twai,
    pub sens: Sens,
    efuse: Efuse,
    syscon: Regs,
    sha: Sha,
    aes: Aes,
    rsa: Rsa,
    analog: Analog,
    rng: Rng,
    /// Blocks without a model: what was written reads back.
    other: HashMap<u32, Regs>,
    revision: u8,
    /// The APP CPU is out of its reset.
    pub app_runs: bool,
    /// Cores were switched.
    pub cores: bool,
    rtc_slow: BankId,
    rtc_fast: BankId,
    sram: [BankId; 2],
    pub sleeping: Option<Nap>,
    woke_by: u32,
    /// Volts at the lowest supply pin.
    pub supply: f64,
    clocks_dirty: bool,
}

impl Bus {
    pub fn new(revision: u8, rom: &[u8], flash: u32) -> Bus {
        let mut s = Sys::new(Model::Esp32);
        s.hz = Hz {
            cpu: 40_000_000,
            rc_fast: 8_500_000,
            rc_slow: 150_000,
            slow: 150_000,
            cali: [150_000, 8_500_000 / 256, 0, 0],
            ..s.hz
        };
        let mut mem = Mem::new();
        let mut bank = |kind, at, size| mem.bank(kind, at, size).expect(UNSHARED);
        let rom_bank = bank(BankKind::Flash, 0x4000_0000, rom.len() as u32);
        let rtc_slow = bank(BankKind::Ram, RTC_SLOW_AT, RTC_SIZE);
        let rtc_fast = bank(BankKind::Ram, RTC_FAST_AT, RTC_SIZE);
        let sram = [
            bank(BankKind::Ram, SRAM0_AT, SRAM0_SIZE),
            bank(BankKind::Ram, SRAM1_BANK_AT, SRAM1_SIZE),
        ];
        mem.poke(rom_bank, 0, rom).expect("as large as the bank");
        // The data bus shows the constants of the ROM, and the instruction bus the fast RTC memory.
        mem.map(0x3ff9_0000, rom_bank, 0x6_0000).expect(UNSHARED);
        mem.map(0x400c_0000, rtc_fast, 0).expect(UNSHARED);
        let mut clock = Counter::stopped();
        clock.set(0, 0, s.hz.cpu);
        Bus {
            clock,
            core: 0,
            cycle: 0,
            fronts: Fronts::default(),
            pins: Pins::new(&s),
            pin_control: 0,
            dport: Dport::new(&s),
            rtc: Rtc::new(&s),
            rtcio: RtcIo::new(&s),
            timg: [Timg::new(&s, 0), Timg::new(&s, 1)],
            uart: std::array::from_fn(|n| Uart::new(&s, n)),
            i2c: std::array::from_fn(|n| I2c::new(&s, n)),
            spi: std::array::from_fn(|n| Spi::new(&s, n)),
            i2s: [I2s::new(&s, 0), I2s::new(&s, 1)],
            flash: Flash::new(&mut mem, flash),
            ledc: Ledc::new(&s),
            rmt: Rmt::new(&s),
            pcnt: Pcnt::new(&s),
            pwm: std::array::from_fn(|n| Mcpwm::new(&s, n)),
            twai: Twai::new(&s, 0),
            sens: Sens::new(&s),
            efuse: Efuse::new(&s, revision),
            syscon: Regs::new(s.table, "SYSCON", 0x100),
            sha: Sha::new(),
            aes: Aes::new(),
            rsa: Rsa::new(),
            analog: Analog::new(&s),
            rng: Rng::new(),
            other: HashMap::new(),
            revision,
            app_runs: false,
            cores: true,
            rtc_slow,
            rtc_fast,
            sram,
            sleeping: None,
            woke_by: 0,
            supply: 3.3,
            clocks_dirty: true,
            s,
            mem,
        }
    }

    // Resets and clocks

    /// Puts the chip into the state after a reset of the given extent.
    pub fn reset(&mut self, scope: Scope, reason: u8) {
        self.sleeping = None;
        let s = &mut self.s;
        if scope >= Scope::Core {
            self.pins.hold = self.rtcio.held();
            self.pins.reset(s);
            self.pin_control = 0;
            self.dport.reset();
            self.timg.iter_mut().for_each(|timers| timers.reset(s, true));
            self.uart.iter_mut().for_each(|uart| uart.reset(s, &mut self.pins));
            self.spi.iter_mut().for_each(Spi::reset);
            self.i2s.iter_mut().for_each(|i2s| i2s.reset(s, &mut self.pins));
            self.i2c.iter_mut().for_each(|i2c| i2c.reset(s, &mut self.pins));
            self.ledc.reset(s, &mut self.pins);
            self.rmt.reset(s, &mut self.pins);
            self.pcnt.reset(s);
            self.pwm.iter_mut().for_each(|pwm| pwm.reset(s, &mut self.pins));
            self.twai.reset(s, &mut self.pins);
            self.syscon.reset();
            if self.revision >= 3 {
                // How ESP-IDF tells revision 3 from 2 (`efuse_hal_get_major_chip_version`).
                self.syscon[APB_CTRL_DATE_REG] |= 1 << 31;
            }
            self.sha.reset();
            self.aes.reset();
            self.rsa.reset(s);
            self.efuse.reset(s);
            self.other.clear();
            self.app_runs = false;
        }
        if scope >= Scope::System {
            self.rtcio.reset();
            self.sens.reset(&mut self.s);
            self.convert_out();
        }
        if scope >= Scope::Chip {
            self.analog.reset();
            self.flash.power_up();
            self.scramble();
        }
        self.rtc.reset(&mut self.s, scope, reason);
        self.rtcio.apply(&mut self.s, &mut self.pins);
        if scope >= Scope::System {
            self.latch_straps();
        }
        self.clocks_dirty = true;
        self.cores = true;
        self.reclock();
        self.brownout();
        self.route();
        self.s.irq_dirty = true;
    }

    /// RAM comes up with arbitrary contents. A fixed pattern keeps runs repeatable and does not
    /// look like valid data.
    fn scramble(&mut self) {
        let [sram0, sram1] = self.sram;
        for (bank, size) in [
            (self.rtc_slow, RTC_SIZE),
            (self.rtc_fast, RTC_SIZE),
            (sram0, SRAM0_SIZE),
            (sram1, SRAM1_SIZE),
        ] {
            let mut noise = Rng::new();
            let bytes: Vec<u8> = (0..size / 4).flat_map(|_| noise.next().to_le_bytes()).collect();
            self.mem.poke(bank, 0, &bytes).expect("as large as the bank");
        }
    }

    /// The boot mode pins are sampled when the chip leaves the power-on reset.
    fn latch_straps(&mut self) {
        let level = |(bit, &pad): (usize, &usize)| (self.pins.level(pad) as u32) << bit;
        let straps = [5, 15, 4, 2, 0, 12].iter().enumerate().map(level).sum();
        self.pins.gpio[GPIO_STRAP_REG] = straps;
    }

    /// Clock settings changed: carries every counter over to its new rate.
    fn reclock(&mut self) {
        if !std::mem::take(&mut self.clocks_dirty) {
            return;
        }
        let s = &mut self.s;
        self.timg.iter_mut().for_each(|timers| timers.rebase_all(s));
        self.rtc.timer.rebase(s);
        let period = DPORT_CPUPERIOD_SEL.get(self.dport.r[DPORT_CPU_PER_CONF_REG]);
        self.rtc.clocks(s, &self.syscon, period);
        self.timg.iter_mut().for_each(|timers| timers.retime(s));
        self.uart.iter_mut().for_each(|uart| uart.configure(s));
        self.ledc.retime(s, &mut self.pins);
        self.pwm.iter_mut().for_each(|pwm| pwm.retime(s, &mut self.pins));
        self.rtc.arm_wdt(s);
        s.end = true;
    }

    // Supply

    pub fn brownout(&mut self) {
        self.rtc.bod.volts = self.supply;
        self.rtc.update_bod(&mut self.s);
    }

    /// The brownout detector is about to act: says why.
    fn report_brownout(&mut self) {
        if self.rtc.bod.low() {
            let (volts, limit) = (self.supply, self.rtc.bod_level());
            let message = format!("the supply sank to {volts:.2} V; the brownout detector is set to {limit:.2} V");
            self.s.report(Severity::Error, "brownout", message);
        }
    }

    /// Supply current of the state the chip is in.
    pub fn level(&self) -> Level {
        let mode = match self.sleeping {
            Some(sleep) if sleep.deep => Mode::DeepSleep,
            Some(_) => Mode::LightSleep,
            None => Mode::On {
                hz: self.s.hz.cpu,
                radio: RadioState::Off,
            },
        };
        Level::of(Model::Esp32, mode)
    }

    // Wiring

    /// Passes level changes on to whoever listens.
    pub fn route(&mut self) {
        while !self.pins.edges.is_empty() {
            for (pad, high) in std::mem::take(&mut self.pins.edges) {
                self.pins.edge_interrupt(pad, high);
                for i2c in &mut self.i2c {
                    let inputs = i2c.inputs();
                    if inputs.iter().any(|&signal| self.pins.in_pad(signal) == Ok(pad)) {
                        i2c.changed(&mut self.s, &mut self.pins);
                    }
                }
                self.pcnt.pad_changed(&mut self.s, &self.pins, pad);
                for i2s in &mut self.i2s {
                    // It has no general DMA: the block walks its own lists.
                    i2s.pad_changed(&mut self.s, &self.pins, &mut None, &mut self.mem, pad);
                }
                for pwm in &mut self.pwm {
                    pwm.pad_changed(&mut self.s, &mut self.pins, pad);
                }
                if self.pins.in_pad(self.twai.input()) == Ok(pad) {
                    self.twai.changed(&mut self.s, &mut self.pins);
                }
                for uart in &mut self.uart {
                    let [rx, cts] = uart.inputs();
                    if self.pins.in_pad(rx) == Ok(pad) {
                        uart.rx_changed(&mut self.s, &self.pins);
                    }
                    if self.pins.in_pad(cts) == Ok(pad) {
                        uart.cts_changed(&mut self.s, &mut self.pins);
                    }
                }
                for n in 0..8 {
                    let signal = self.rmt.signal(n);
                    if self.pins.in_pad(signal) == Ok(pad) {
                        self.rmt.edge(&mut self.s, n, self.pins.input(signal));
                    }
                }
            }
        }
        self.gpio_changed();
    }

    /// The interrupt sources as a core sees them: each has GPIO enable bits of its own.
    pub fn active(&self, core: usize) -> u128 {
        let (normal, nmi) = [(2, 3), (0, 1)][core];
        let own = match self.pins.status {
            0 => 0,
            _ => (self.pins.pending(normal) != 0) as u128 | ((self.pins.pending(nmi) != 0) as u128) << 1,
        };
        self.s.irq & !(3 << ETS_GPIO_INTR_SOURCE) | own << ETS_GPIO_INTR_SOURCE
    }

    fn gpio_changed(&mut self) {
        // The interrupt matrix asks `active`.
        self.s.irq_dirty = true;
        self.s.end = true;
    }

    /// The DACs: looks whether they have a new voltage for their pads.
    fn convert_out(&mut self) {
        self.sens.dac(&self.s, &self.rtcio.r, self.supply);
        for (_, pad, volts) in std::mem::take(&mut self.sens.outputs) {
            self.pins.dac[pad] = volts;
            self.pins.update(&mut self.s, pad);
        }
    }

    fn touch_timer(&mut self) {
        let on = RTC_CNTL_TOUCH_SLP_TIMER_EN.on(self.rtc.r[RTC_CNTL_STATE0_REG]);
        self.sens.touch_timer(&mut self.s, on);
    }

    // Sleep

    /// Wake-up sources that are there right now.
    fn wake_now(&mut self) -> u32 {
        let conf = self.rtc.r[RTC_CNTL_EXT_WAKEUP_CONF_REG];
        let selected = RTC_IO_EXT_WAKEUP0_SEL.get(self.rtcio.r[RTC_IO_EXT_WAKEUP0_REG]) as usize;
        let ext0 = rtc::PADS
            .get(selected)
            .is_some_and(|&pad| self.pins.level(pad) == RTC_CNTL_EXT_WAKEUP0_LV.on(conf));
        // A UART can only wake from light sleep: deep sleep takes its power away.
        let light = self.sleeping.is_some_and(|sleep| !sleep.deep);
        [
            (wake::GPIO, self.pins.wakes()),
            (wake::EXT0, ext0),
            (wake::EXT1, self.ext1() != 0),
            (wake::TIMER, self.rtc.alarmed()),
            (wake::UART0, light && self.uart[0].wakes()),
            (wake::UART1, light && self.uart[1].wakes()),
        ]
        .into_iter()
        .filter(|source| source.1)
        .fold(0, |all, source| all | source.0)
    }

    /// Pads that satisfy EXT1: any selected one high, or all of them low.
    fn ext1(&self) -> u32 {
        let selected = RTC_CNTL_EXT_WAKEUP1_SEL.get(self.rtc.r[RTC_CNTL_EXT_WAKEUP1_REG]);
        let high = rtc::PADS
            .iter()
            .enumerate()
            .filter(|&(bit, &pad)| selected >> bit & 1 != 0 && self.pins.level(pad))
            .fold(0, |all, (bit, _)| all | 1 << bit);
        if RTC_CNTL_EXT_WAKEUP1_LV.on(self.rtc.r[RTC_CNTL_EXT_WAKEUP_CONF_REG]) {
            high
        } else if high == 0 {
            selected
        } else {
            0
        }
    }

    fn sleep(&mut self, request: Nap) {
        let hit = self.wake_now() & request.reject;
        let s = &mut self.s;
        if hit != 0 {
            return self.rtc.rejected(s, hit);
        }
        self.sleeping = Some(request);
        self.cores = true;
        s.end = true;
        self.timg.iter_mut().for_each(|timers| timers.sleep(s, true));
        self.uart.iter_mut().for_each(|uart| uart.fall_asleep(s));
        self.rtc.fall_asleep(s);
        if request.deep {
            // Digital pads float; the RTC pads keep their setting.
            self.pins.hold = self.rtcio.held();
            self.pins.power_down(s);
            self.route();
        }
        self.check_wake(0);
    }

    /// Looks whether something ends the sleep. `more`: sources that only show for a moment.
    pub fn check_wake(&mut self, more: u32) {
        let Some(request) = self.sleeping else { return };
        if self.s.armed(Source::Wake) {
            return;
        }
        let hit = (self.wake_now() | more) & request.wake;
        if hit != 0 {
            self.woke_by = hit;
            if hit & wake::EXT1 != 0 {
                self.rtc.r[RTC_CNTL_EXT_WAKEUP1_STATUS_REG] = self.ext1();
            }
            // The regulator, the crystal and the flash have to come up first. Times fitted to the
            // wake-up times that ESP-IDF allows for.
            let time = match request {
                Nap { deep: true, .. } => 250 * US,
                Nap { xtal_off: true, .. } => 300 * US,
                _ => 60 * US,
            };
            self.s.after(Source::Wake, time);
        }
    }

    fn wake(&mut self) {
        let Some(request) = self.sleeping.take() else { return };
        self.cores = true;
        let s = &mut self.s;
        s.end = true;
        self.timg.iter_mut().for_each(|timers| timers.sleep(s, false));
        self.uart.iter_mut().for_each(Uart::wake_up);
        self.rtc.woke(s, self.woke_by);
        if request.deep {
            s.ask_reset(Scope::Core, 5);
        }
    }

    // Events

    pub fn happen(&mut self, source: Source) {
        let s = &mut self.s;
        match source {
            Source::Tg0T0 => self.timg[0].fire(s, 0),
            Source::Tg1T0 => self.timg[1].fire(s, 0),
            Source::Tg0T1 => self.timg[0].fire(s, 1),
            Source::Tg1T1 => self.timg[1].fire(s, 1),
            Source::Tg0Lact => self.timg[0].fire(s, 2),
            Source::Tg1Lact => self.timg[1].fire(s, 2),
            Source::Tg0Wdt => self.timg[0].fire_wdt(s),
            Source::Tg1Wdt => self.timg[1].fire_wdt(s),
            Source::RtcWdt => self.rtc.fire_wdt(s),
            Source::RtcTimer => {
                self.rtc.fire_timer(s);
                self.check_wake(0);
            }
            Source::Uart0Tx => self.uart[0].tx_due(s, &mut self.pins),
            Source::Uart1Tx => self.uart[1].tx_due(s, &mut self.pins),
            Source::Uart2Tx => self.uart[2].tx_due(s, &mut self.pins),
            Source::Uart0Rx => self.uart[0].rx_due(s, &mut self.pins),
            Source::Uart1Rx => self.uart[1].rx_due(s, &mut self.pins),
            Source::Uart2Rx => self.uart[2].rx_due(s, &mut self.pins),
            Source::Uart0Tout => self.uart[0].timeout_due(s),
            Source::Uart1Tout => self.uart[1].timeout_due(s),
            Source::Uart2Tout => self.uart[2].timeout_due(s),
            Source::I2c0 => self.i2c[0].fire(s, &mut self.pins),
            Source::I2c1 => self.i2c[1].fire(s, &mut self.pins),
            Source::Ledc => self.ledc.fire(s, &mut self.pins),
            Source::Pcnt => self.pcnt.fire(s),
            Source::I2s0Tx | Source::I2s1Tx => {
                let n = (source == Source::I2s1Tx) as usize;
                self.i2s[n].fire_tx(s, &mut self.pins, &mut None, &mut self.mem);
            }
            Source::I2s0Rx | Source::I2s1Rx => {
                let n = (source == Source::I2s1Rx) as usize;
                self.i2s[n].fire_rx(s, &mut self.pins, &mut None, &mut self.mem);
            }
            Source::Mcpwm0 => self.pwm[0].fire(s, &mut self.pins),
            Source::Mcpwm1 => self.pwm[1].fire(s, &mut self.pins),
            // This chip has only one.
            Source::Twai0 | Source::Twai1 => self.twai.fire(s, &mut self.pins),
            Source::Brownout => {
                self.report_brownout();
                self.rtc.fire_bod(&mut self.s);
            }
            Source::Wake => self.wake(),
            Source::Rmt0 => self.rmt.fire(s, &mut self.pins, 0),
            Source::Rmt1 => self.rmt.fire(s, &mut self.pins, 1),
            Source::Rmt2 => self.rmt.fire(s, &mut self.pins, 2),
            Source::Rmt3 => self.rmt.fire(s, &mut self.pins, 3),
            Source::Rmt4 => self.rmt.fire(s, &mut self.pins, 4),
            Source::Rmt5 => self.rmt.fire(s, &mut self.pins, 5),
            Source::Rmt6 => self.rmt.fire(s, &mut self.pins, 6),
            Source::Rmt7 => self.rmt.fire(s, &mut self.pins, 7),
            Source::Rsa => self.rsa.fire(s),
            Source::Touch => {
                if self.sens.fire(s, &self.rtcio.r) {
                    self.rtc.touched(s);
                    self.check_wake(wake::TOUCH);
                }
            }
            _ => unreachable!("nothing here asks for it"),
        }
        self.follow_up();
    }

    /// Work that any change can leave behind.
    fn follow_up(&mut self) {
        if !self.pins.edges.is_empty() {
            self.route();
        }
        self.reclock();
    }

    // Registers

    fn store(&mut self, address: u32) -> &mut Regs {
        let (page, table) = (address & !0xfff, self.s.table);
        self.other.entry(page).or_insert_with(|| {
            // Several documented blocks can share a page.
            let mut registers = Regs::new(table, "", 0x1000);
            for (base, block) in table.blocks.values().filter(|(base, _)| base & !0xfff == page) {
                for register in block.iter().filter(|register| base - page + register.off < 0x1000) {
                    registers.define(base - page + register.off, register.reset, register.rw);
                }
            }
            registers
        })
    }

    fn other_read(&mut self, address: u32) -> u32 {
        self.s.unmodelled(address, None);
        self.store(address)[address & 0xffc]
    }

    fn other_write(&mut self, address: u32, value: u32) {
        self.s.unmodelled(address, Some(value));
        self.store(address).store(address & 0xffc, value);
    }

    fn mux_pad(offset: u32) -> Option<u32> {
        MUX.iter()
            .position(|&register| register as u32 == offset)
            .map(|pad| pad as u32)
    }

    fn load(&mut self, address: u32) -> u32 {
        let offset = address & 0xfff;
        let s = &mut self.s;
        match address >> 12 {
            0x3ff00 => self.dport.read([self.active(0), self.active(1)], offset),
            0x3ff01 => self.aes.read(s, offset),
            0x3ff02 => self.rsa.read(offset),
            0x3ff03 => self.sha.read(s, offset),
            0x3ff10 | 0x3ff11 => self.dport.read_table(0, address & 0x1fff),
            0x3ff12 | 0x3ff13 => self.dport.read_table(1, address & 0x1fff),
            0x3ff40 => self.uart[0].read(s, &mut self.pins, offset),
            0x3ff50 => self.uart[1].read(s, &mut self.pins, offset),
            0x3ff6e => self.uart[2].read(s, &mut self.pins, offset),
            0x3ff42 if offset < 0x400 => self.spi[1].read(s, offset),
            0x3ff43 if offset < 0x400 => self.spi[0].read(s, offset),
            0x3ff64 if offset < 0x400 => self.spi[2].read(s, offset),
            0x3ff65 if offset < 0x400 => self.spi[3].read(s, offset),
            0x3ff44 if offset < 0x800 => self.pins.read(offset),
            0x3ff48 if offset < 0x140 => self.rtc.read(s, offset),
            0x3ff48 if (0x400..0x500).contains(&offset) => self.rtcio.read(&self.pins, offset - 0x400),
            0x3ff48 if (0x800..0x900).contains(&offset) => self.sens.read(s, offset - 0x800),
            0x3ff4f if offset < 0x100 => self.i2s[0].read(s, offset),
            0x3ff6d if offset < 0x100 => self.i2s[1].read(s, offset),
            0x3ff53 if offset < 0x200 => self.i2c[0].read(s, offset),
            0x3ff56 if offset < 0x100 => self.rmt.read(offset),
            0x3ff56 if offset >= 0x800 => self.rmt.ram_read(offset - 0x800),
            0x3ff67 if offset < 0x200 => self.i2c[1].read(s, offset),
            0x3ff57 if offset < 0x100 => self.pcnt.read(offset),
            0x3ff5e if offset < 0x200 => self.pwm[0].read(s, offset),
            0x3ff6c if offset < 0x200 => self.pwm[1].read(s, offset),
            0x3ff6b if offset < 0x100 => self.twai.read(s, offset),
            0x3ff59 if offset < 0x200 => self.ledc.read(s, offset),
            0x3ff49 if offset == 0 => self.pin_control,
            0x3ff49 if offset < 0x90 => Bus::mux_pad(offset).map_or(0, |pad| self.pins.read_mux(4 + 4 * pad)),
            0x3ff4e if offset < 0x40 => self.analog.status(offset as usize / 4),
            0x3ff4e if offset < 0x50 => self.store(address)[offset],
            0x3ff5a if offset < 0x200 => self.efuse.read(s, offset),
            0x3ff5f => self.timg[0].read(s, offset & 0xff),
            0x3ff60 => self.timg[1].read(s, offset & 0xff),
            0x3ff66 if offset < 0x100 => self.syscon[offset],
            // WDEV_RND_REG
            0x3ff75 if offset == 0x144 => self.rng.noise(s.now),
            _ => self.other_read(address),
        }
    }

    fn put(&mut self, address: u32, value: u32) {
        let offset = address & 0xfff;
        let gate = GATES.iter().find(|gate| gate.0 == address & !0xfff);
        if let Some(&(_, bit)) = gate.filter(|gate| self.dport.gated(gate.1 .0)) {
            // ESP-IDF holds back all three UARTs before it sleeps, used or not.
            let idle = [DPORT_UART1_CLK_EN, DPORT_UART2_CLK_EN]
                .iter()
                .any(|uart| uart.0 == bit.0);
            // And its start-up code names a clock source for both I2S units, which have none yet
            // (`esp_perip_clk_init`).
            let boot = matches!(address, 0x3ff4_f0ac | 0x3ff6_d0ac);
            if !(boot || idle && offset == UART_FLOW_CONF_REG) {
                self.s.without_clock(address, value);
            }
            return;
        }
        let s = &mut self.s;
        match address >> 12 {
            0x3ff00 => match self.dport.write(s, offset, value) {
                dport::Effect::None => {}
                dport::Effect::Clocks => self.clocks_dirty = true,
                dport::Effect::Reset(bits) => self.reset_blocks(bits),
                dport::Effect::Cores => {
                    self.cores = true;
                    s.end = true;
                }
            },
            0x3ff01 => self.aes.write(s, offset, value),
            0x3ff02 => self.rsa.write(s, offset, value),
            0x3ff03 => self.sha.write(s, offset, value),
            0x3ff10 | 0x3ff11 => self.dport.write_table(0, address & 0x1fff, value),
            0x3ff12 | 0x3ff13 => self.dport.write_table(1, address & 0x1fff, value),
            0x3ff40 => self.uart[0].write(s, &mut self.pins, offset, value),
            0x3ff50 => self.uart[1].write(s, &mut self.pins, offset, value),
            0x3ff6e => self.uart[2].write(s, &mut self.pins, offset, value),
            0x3ff42 if offset < 0x400 => self.spi[1].write(s, &mut self.mem, &mut self.flash, offset, value),
            0x3ff43 if offset < 0x400 => self.spi[0].write(s, &mut self.mem, &mut self.flash, offset, value),
            0x3ff64 if offset < 0x400 => self.spi[2].write(s, &mut self.mem, &mut self.flash, offset, value),
            0x3ff65 if offset < 0x400 => self.spi[3].write(s, &mut self.mem, &mut self.flash, offset, value),
            0x3ff44 if offset < 0x800 => {
                self.pins.write(s, offset, value);
                self.gpio_changed();
            }
            0x3ff48 if offset < 0x140 => match self.rtc.write(s, offset, value) {
                rtc::Effect::None if offset == RTC_CNTL_STATE0_REG => self.touch_timer(),
                rtc::Effect::None => {}
                rtc::Effect::Clocks => self.clocks_dirty = true,
                rtc::Effect::Sleep(request) => {
                    self.touch_timer();
                    self.sleep(request);
                }
                rtc::Effect::Stall => {
                    self.cores = true;
                    s.end = true;
                }
            },
            0x3ff48 if (0x400..0x500).contains(&offset) => {
                self.rtcio.write(s, &mut self.pins, offset - 0x400, value);
                self.convert_out();
            }
            0x3ff48 if (0x800..0x900).contains(&offset) => {
                let pins = &self.pins;
                self.sens.write(s, &|pad| pins.volts(pad), offset - 0x800, value);
                self.touch_timer();
            }
            0x3ff4f if offset < 0x100 => self.i2s[0].write(s, &mut self.pins, &self.mem, offset, value),
            0x3ff6d if offset < 0x100 => self.i2s[1].write(s, &mut self.pins, &self.mem, offset, value),
            0x3ff53 if offset < 0x200 => self.i2c[0].write(s, &mut self.pins, offset, value),
            0x3ff67 if offset < 0x200 => self.i2c[1].write(s, &mut self.pins, offset, value),
            0x3ff56 if offset < 0x100 => self.rmt.write(s, &mut self.pins, offset, value),
            0x3ff56 if offset >= 0x800 => self.rmt.ram_write(offset - 0x800, value),
            0x3ff57 if offset < 0x100 => self.pcnt.write(s, &self.pins, offset, value),
            0x3ff5e if offset < 0x200 => self.pwm[0].write(s, &mut self.pins, offset, value),
            0x3ff6c if offset < 0x200 => self.pwm[1].write(s, &mut self.pins, offset, value),
            0x3ff6b if offset < 0x100 => self.twai.write(s, &mut self.pins, offset, value),
            0x3ff59 if offset < 0x200 => self.ledc.write(s, &mut self.pins, offset, value),
            0x3ff49 if offset == 0 => self.pin_control = value,
            0x3ff49 if offset < 0x90 => {
                if let Some(pad) = Bus::mux_pad(offset) {
                    self.pins.write_mux(s, 4 + 4 * pad, value);
                    self.gpio_changed();
                }
            }
            0x3ff4e if offset < 0x40 => {
                self.analog.command(offset as usize / 4, value);
            }
            // Which analog blocks are connected.
            0x3ff4e if offset < 0x50 => {
                self.store(address).store(offset, value);
            }
            0x3ff5a if offset < 0x200 => self.efuse.write(s, offset, value),
            0x3ff5f => self.timg[0].write(s, offset & 0xff, value),
            0x3ff60 => self.timg[1].write(s, offset & 0xff, value),
            0x3ff66 if offset < 0x100 => {
                self.syscon.store(offset, value);
                self.clocks_dirty |= offset == APB_CTRL_SYSCLK_CONF_REG;
            }
            _ => self.other_write(address, value),
        }
    }

    /// Peripherals whose reset line was raised.
    fn reset_blocks(&mut self, bits: u32) {
        let (s, pins) = (&mut self.s, &mut self.pins);
        for (n, bit) in [DPORT_UART_RST, DPORT_UART1_RST, DPORT_UART2_RST].iter().enumerate() {
            if bit.on(bits) {
                self.uart[n].reset(s, pins);
                self.uart[n].configure(s);
            }
        }
        for (n, bit) in [DPORT_I2C_EXT0_RST, DPORT_I2C_EXT1_RST].iter().enumerate() {
            if bit.on(bits) {
                self.i2c[n].reset(s, pins);
            }
        }
        for (n, bit) in [DPORT_I2S0_RST, DPORT_I2S1_RST].iter().enumerate() {
            if bit.on(bits) {
                self.i2s[n].reset(s, pins);
            }
        }
        if DPORT_LEDC_RST.on(bits) {
            self.ledc.reset(s, pins);
        }
        for (n, bit) in [DPORT_TIMERGROUP_RST, DPORT_TIMERGROUP1_RST].iter().enumerate() {
            if bit.on(bits) {
                self.timg[n].reset(s, false);
            }
        }
        if DPORT_RMT_RST.on(bits) {
            self.rmt.reset(s, pins);
        }
        if DPORT_PCNT_RST.on(bits) {
            self.pcnt.reset(s);
        }
        for (n, bit) in [DPORT_PWM0_RST, DPORT_PWM1_RST].iter().enumerate() {
            if bit.on(bits) {
                self.pwm[n].reset(s, pins);
            }
        }
        if DPORT_TWAI_RST.on(bits) {
            self.twai.reset(s, pins);
        }
        let spi = [DPORT_SPI01_RST, DPORT_SPI01_RST, DPORT_SPI2_RST, DPORT_SPI3_RST];
        for (n, bit) in spi.iter().enumerate() {
            if bit.on(bits) {
                self.spi[n].reset();
            }
        }
    }

    // The address map

    /// Where in `mem` an address leads for a core, if it is memory.
    #[inline]
    fn memory(&self, core: usize, address: u32) -> Option<u32> {
        match address >> 16 {
            0x3ff8..=0x3ff9 | 0x3ffb..=0x3fff | 0x4000..=0x400c | 0x5000 => Some(address),
            0x3ffa => (address >= SRAM1_AT).then_some(address),
            _ => self
                .dport
                .translate(core, address)
                .map(|at| FLASH_AT + self.flash.wrap(at)),
        }
    }

    /// What the memory of a core holds, without the program or the chip noticing. `None` for
    /// peripherals.
    pub fn inspect(&self, core: usize, address: u32, size: u32) -> Option<u32> {
        self.mem.read(self.memory(core, address)?, size).ok()
    }

    /// The address of a register in the range of DPORT: the same blocks appear a second time from
    /// 0x60000000.
    fn peripheral(address: u32) -> Option<u32> {
        match address >> 16 {
            0x3ff0 | 0x3ff1 | 0x3ff4..=0x3ff7 => Some(address),
            0x6000..=0x6003 => Some(address - 0x6000_0000 + 0x3ff4_0000),
            _ => None,
        }
    }

    /// An access from outside waits for nobody.
    pub fn outside(&mut self) {
        (self.core, self.cycle, self.fronts) = (0, 0, Fronts([NOWHERE; 2]));
    }

    /// Whether this access has to wait for something earlier.
    fn early(&mut self) -> bool {
        let now = self.clock.time(self.cycle);
        if self.fronts.is_early(self.core, self.cycle) || now >= self.s.next {
            return true;
        }
        self.s.now = self.s.now.max(now);
        false
    }

    /// Says why an access to the flash failed, and that it did.
    #[cold]
    fn refuse(&mut self, address: u32, writes: bool) -> Fault {
        if !Dport::cached(address) {
            return Fault::Unmapped;
        }
        let (core, pc) = (self.core, self.s.pc);
        self.s.now = self.s.now.max(self.clock.time(self.cycle));
        if !self.dport.cache_on(core) {
            self.s.find(Severity::Error, "cache-disabled-access", pc, || {
                format!(
                    "core {core} used {address:#010x}, which is in flash, while its flash cache was off: a flash \
                     write is in progress"
                )
            });
        } else if writes {
            let message = || format!("write to {address:#010x}, which is flash and read only");
            self.s.find(Severity::Error, "flash-write", pc, message);
        }
        if writes {
            Fault::ReadOnly
        } else {
            Fault::Unmapped
        }
    }
}

impl core::Bus for Bus {
    #[inline]
    fn read(&mut self, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        if let Some(at) = self.memory(self.core, address) {
            let value = self.mem.read(at, size)?;
            if self.core == 1 && address >> 16 == 0x4000 {
                let word = self.mem.read(at & !3, 4)?;
                if ROM_VARIABLES.contains(&word) {
                    let value = (word + APP_VARIABLES) >> (8 * (address & 3));
                    return Ok((value & u32::MAX >> (32 - 8 * size), 0));
                }
            }
            return Ok((value, 0));
        }
        let Some(address) = Bus::peripheral(address) else {
            return Err(self.refuse(address, false));
        };
        if self.early() {
            return Err(Fault::Retry);
        }
        let value = self.load(address & !3) >> (8 * (address & 3));
        self.follow_up();
        let wait = if address >> 16 < 0x3ff4 { DPORT_READ } else { APB_READ };
        Ok((value & u32::MAX >> (32 - 8 * size), wait))
    }

    #[inline]
    fn write(&mut self, address: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if let Some(at) = self.memory(self.core, address).filter(|&at| at < FLASH_AT) {
            return self.mem.write(at, size, value).map(|()| 0);
        }
        let Some(address) = Bus::peripheral(address) else {
            return Err(self.refuse(address, true));
        };
        if self.early() {
            return Err(Fault::Retry);
        }
        let (word, mut value) = (address & !3, value);
        if size < 4 {
            let shift = 8 * (address & 3);
            let mask = (u32::MAX >> (32 - 8 * size)) << shift;
            value = self.load(word) & !mask | value << shift & mask;
        }
        self.put(word, value);
        self.follow_up();
        Ok(0)
    }

    /// The map of the memory changes only from one page of 64 KiB to the next.
    #[inline(always)]
    fn fetch_word(&self, address: u32) -> Option<u32> {
        if address & 0xffff > 0xfffc {
            return None;
        }
        self.mem.word(self.memory(self.core, address)?)
    }

    #[inline]
    fn fetch(&mut self, address: u32) -> Result<(u16, u32), Fault> {
        match self.memory(self.core, address) {
            Some(at) => self.mem.read(at, 2).map(|half| (half as u16, 0)),
            None => Err(self.refuse(address, false)),
        }
    }
}

impl SharedBus for Bus {
    #[inline(always)]
    fn begin(&mut self, core: usize, cycle: u64, pc: u32) {
        (self.core, self.cycle, self.s.pc) = (core, cycle, pc);
    }

    #[inline(always)]
    fn is_disturbed(&self) -> bool {
        self.s.end || self.s.irq_dirty
    }
}

const _: () = assert!(SRAM0_AT == ROM_END);
