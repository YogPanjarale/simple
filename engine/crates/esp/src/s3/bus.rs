//! Everything around the two cores: address map, clocks, resets, sleep, and the wiring between
//! peripherals and pads.

use super::rtc::{self, wake, Nap, Rtc, RtcIo};
use super::sar::Sar;
use crate::aes::Aes;
use crate::flash::Flash;
use crate::gdma::{Gdma, Peripheral};
use crate::hmac::Hmac;
use crate::i2c::I2c;
use crate::i2s::I2s;
use crate::ledc::Ledc;
use crate::mcpwm::Mcpwm;
use crate::misc::{rtc_crc, Analog, Efuse, Rng, BOD};
use crate::mspi::{Cache, Mspi};
use crate::pcnt::Pcnt;
use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::s3::*;
use crate::rmt::Rmt;
use crate::rsa::Rsa;
use crate::sha::Sha;
use crate::soc::FLASH_AT;
use crate::spi::Spi;
use crate::sys::{Model, Scope, Source, Sys};
use crate::systimer::SysTimer;
use crate::timg::Timg;
use crate::twai::Twai;
use crate::two_cores::{Fronts, SharedBus};
use crate::uart::Uart;
use crate::usb::Usb;
use silicon::chip::Severity;
use silicon::core;
use silicon::counter::Counter;
use silicon::mem::{BankId, BankKind, Fault, Mem};
use silicon::time::US;
use std::collections::HashMap;
use std::ops::Range;

// Memory: reference manual, "Internal Memory Address Mapping". Three memories lie behind one
// another: 32 KB for instructions only, 416 KB that both buses see, and 64 KB for data only.
const SRAM: u32 = 512 << 10;
const SRAM_AT: u32 = 0x4037_0000;
const SRAM_CODE: Range<u32> = SRAM_AT..0x403e_0000;
/// The place of the first memory on the data bus, where it cannot be reached.
const SRAM_DATA_AT: u32 = 0x3fc8_0000;
const SRAM_DATA: Range<u32> = 0x3fc8_8000..0x3fd0_0000;
const RTC_SLOW: Range<u32> = 0x5000_0000..0x5000_2000;
const RTC_FAST: Range<u32> = 0x600f_e000..0x6010_0000;
/// Banks begin at whole 64 KB: programs see this one further on.
const RTC_FAST_AT: u32 = 0x600f_0000;
/// The windows of the two caches, 32 MB each.
const CODE_WINDOW: Range<u32> = 0x4200_0000..0x4400_0000;
const DATA_WINDOW: Range<u32> = 0x3c00_0000..0x3e00_0000;
const PERIPHERALS: Range<u32> = 0x6000_0000..0x600d_1000;

/// Cycles a core waits for a read across the 80 MHz peripheral bus, and for one from the blocks
/// next to the cores, which begin at `NEAR`. No document gives these numbers.
const FAR_WAIT: u32 = 20;
const NEAR_WAIT: u32 = 4;
const NEAR: u32 = 0x600c_0000;

/// Peripheral pages with the clock gate that feeds them: register 0 or 1, and the bit.
/// APB_SARADC is left out: the bootloader of ESP-IDF turns its clock off and then sets it up
/// (`bootloader_random_esp32s3.c`), so its registers have to take that.
const GATES: &[(u32, u32, Field)] = &[
    (0x60000, 0, SYSTEM_UART_CLK_EN),
    (0x60010, 0, SYSTEM_UART1_CLK_EN),
    (0x6000f, 0, SYSTEM_I2S0_CLK_EN),
    (0x6002d, 0, SYSTEM_I2S1_CLK_EN),
    (0x6002e, 1, SYSTEM_UART2_CLK_EN),
    (0x60013, 0, SYSTEM_I2C_EXT0_CLK_EN),
    (0x60027, 0, SYSTEM_I2C_EXT1_CLK_EN),
    (0x60016, 0, SYSTEM_RMT_CLK_EN),
    (0x60017, 0, SYSTEM_PCNT_CLK_EN),
    (0x6001e, 0, SYSTEM_PWM0_CLK_EN),
    (0x6002c, 0, SYSTEM_PWM1_CLK_EN),
    (0x60019, 0, SYSTEM_LEDC_CLK_EN),
    (0x6001f, 0, SYSTEM_TIMERGROUP_CLK_EN),
    (0x60020, 0, SYSTEM_TIMERGROUP1_CLK_EN),
    (0x60023, 0, SYSTEM_SYSTIMER_CLK_EN),
    (0x60024, 0, SYSTEM_SPI2_CLK_EN),
    (0x60025, 0, SYSTEM_SPI3_CLK_EN),
    (0x6002b, 0, SYSTEM_TWAI_CLK_EN),
    (0x6003a, 1, SYSTEM_CRYPTO_AES_CLK_EN),
    (0x6003b, 1, SYSTEM_CRYPTO_SHA_CLK_EN),
    (0x6003c, 1, SYSTEM_CRYPTO_RSA_CLK_EN),
    (0x6003f, 1, SYSTEM_DMA_CLK_EN),
];

/// Interrupt sources that the matrix knows.
const SOURCES: usize = 99;
/// The registers of the second core's matrix lie this much further on.
const SECOND_CORE: u32 = 0x800;
/// First of the registers with the levels of all sources.
const SOURCE_LEVELS: u32 = 0x18c;
/// Every source starts at this input, a timer of the core that takes no part.
const UNUSED_INPUT: u8 = 16;

const UNSHARED: &str = "the address map has no overlaps";

pub struct Bus {
    pub s: Sys,
    pub mem: Mem,
    /// Edges of the clock of the cores.
    pub clock: Counter,
    /// How far each core has got.
    pub fronts: Fronts,
    /// The core at work and the clock cycle of its instruction.
    core: usize,
    cycle: u64,
    pub pins: Pins,
    pub system: Regs,
    syscon: Regs,
    sensitive: Regs,
    pub rtc: Rtc,
    rtcio: RtcIo,
    systimer: SysTimer,
    timg: [Timg; 2],
    uart: [Uart; 3],
    pub usb: Usb,
    dma: Gdma,
    spi: [Spi; 2],
    pub i2c: [I2c; 2],
    i2s: [I2s; 2],
    ledc: Ledc,
    rmt: Rmt,
    pcnt: Pcnt,
    pwm: [Mcpwm; 2],
    sar: Sar,
    twai: Twai,
    sha: Sha,
    aes: Aes,
    rsa: Rsa,
    hmac: Hmac,
    pub mspi: Mspi,
    pub flash: Flash,
    efuse: Efuse,
    analog: Analog,
    rng: Rng,
    /// The input of each core that each interrupt source goes to.
    matrix: [[u8; SOURCES]; 2],
    /// Blocks without a model: what was written reads back.
    other: HashMap<u32, Regs>,
    /// A core was stopped or let go.
    pub cores_changed: bool,
    sram: BankId,
    rtc_slow: BankId,
    rtc_fast: BankId,
    pub sleeping: Option<Nap>,
    woke_by: u32,
    /// Volts at the lowest supply pin.
    pub supply: f64,
    clocks_dirty: bool,
}

impl Bus {
    pub fn new(rom: &[u8], flash: u32) -> Bus {
        let s = Sys::new(Model::S3);
        let mut mem = Mem::new();
        let mut bank = |kind, at, size| mem.bank(kind, at, size).expect(UNSHARED);
        let rom_bank = bank(BankKind::Flash, 0x4000_0000, rom.len() as u32);
        let sram = bank(BankKind::Ram, SRAM_AT, SRAM);
        let rtc_slow = bank(BankKind::Ram, RTC_SLOW.start, 8 << 10);
        let rtc_fast = bank(BankKind::Ram, RTC_FAST_AT, 8 << 10);
        mem.poke(rom_bank, 0, rom).expect("as large as the bank");
        mem.map(SRAM_DATA_AT, sram, 0).expect(UNSHARED);
        // The data bus shows the constants of the ROM.
        mem.map(0x3ff0_0000, rom_bank, 0x4_0000).expect(UNSHARED);
        let mut clock = Counter::stopped();
        clock.set(0, 0, s.hz.cpu);
        Bus {
            clock,
            fronts: Fronts::default(),
            core: 0,
            cycle: 0,
            pins: Pins::new(&s),
            system: Regs::new(s.table, "SYSTEM", 0x1000),
            syscon: Regs::new(s.table, "SYSCON", 0x400),
            sensitive: Regs::new(s.table, "SENSITIVE", 0x1000),
            rtc: Rtc::new(&s),
            rtcio: RtcIo::new(&s),
            systimer: SysTimer::new(&s),
            timg: [Timg::new(&s, 0), Timg::new(&s, 1)],
            uart: [0, 1, 2].map(|n| Uart::new(&s, n)),
            usb: Usb::new(&s),
            dma: Gdma::new(&s),
            spi: [Spi::new(&s, 0), Spi::new(&s, 1)],
            i2s: [I2s::new(&s, 0), I2s::new(&s, 1)],
            i2c: [I2c::new(&s, 0), I2c::new(&s, 1)],
            ledc: Ledc::new(&s),
            rmt: Rmt::new(&s),
            pcnt: Pcnt::new(&s),
            pwm: std::array::from_fn(|n| Mcpwm::new(&s, n)),
            sar: Sar::new(&s),
            twai: Twai::new(&s, 0),
            sha: Sha::new(&s),
            aes: Aes::new(&s),
            rsa: Rsa::new(&s),
            hmac: Hmac::default(),
            mspi: Mspi::new(&s),
            flash: Flash::new(&mut mem, flash),
            efuse: Efuse::new(&s),
            analog: Analog::new(&s),
            rng: Rng::new(),
            matrix: [[UNUSED_INPUT; SOURCES]; 2],
            other: HashMap::new(),
            cores_changed: true,
            sram,
            rtc_slow,
            rtc_fast,
            sleeping: None,
            woke_by: 0,
            supply: 3.3,
            clocks_dirty: true,
            s,
            mem,
        }
    }

    // Resets and clocks

    /// Puts everything around the cores into the state after a reset of the given extent.
    pub fn reset(&mut self, scope: Scope, reason: u8) {
        self.sleeping = None;
        let s = &mut self.s;
        if scope >= Scope::Core {
            self.pins.hold = self.rtc.held();
            self.pins.reset(s);
            self.system.reset();
            self.syscon.reset();
            self.matrix = [[UNUSED_INPUT; SOURCES]; 2];
            self.systimer.reset(s);
            self.timg
                .iter_mut()
                .for_each(|timers| timers.reset(s, scope >= Scope::System));
            self.uart.iter_mut().for_each(|uart| uart.reset(s, &mut self.pins));
            self.dma.reset(s);
            self.spi.iter_mut().for_each(|spi| spi.reset(s, &mut self.pins));
            self.i2s.iter_mut().for_each(|i2s| i2s.reset(s, &mut self.pins));
            self.i2c.iter_mut().for_each(|i2c| i2c.reset(s, &mut self.pins));
            self.ledc.reset(s, &mut self.pins);
            self.rmt.reset(s, &mut self.pins);
            self.pcnt.reset(s);
            self.sar.reset(s);
            self.twai.reset(s, &mut self.pins);
            self.sha.reset(s);
            self.aes.reset(s);
            self.rsa.reset(s);
            self.hmac = Hmac::default();
            self.mspi.reset();
            self.efuse.latch();
            self.other.clear();
        }
        self.sensitive.reset();
        if scope >= Scope::System {
            self.rtcio.reset();
            self.analog.reset();
            self.usb.power_up(s);
        }
        if scope >= Scope::Chip {
            self.flash.power_up();
            self.scramble();
        }
        self.rtc.wdt_delay = self.efuse.wdt_delay();
        self.rtc.reset(&mut self.s, scope, reason);
        self.rtcio.apply(&mut self.s, &mut self.pins);
        if scope >= Scope::System {
            self.latch_straps();
        }
        self.clocks_dirty = true;
        self.cores_changed = true;
        self.reclock();
        self.brownout();
        self.route();
        self.s.irq_dirty = true;
    }

    /// RAM comes up with arbitrary contents. A fixed pattern keeps runs repeatable and does not
    /// look like valid data.
    fn scramble(&mut self) {
        for (bank, size) in [(self.sram, SRAM), (self.rtc_slow, 8 << 10), (self.rtc_fast, 8 << 10)] {
            let mut noise = Rng::new();
            let bytes: Vec<u8> = (0..size / 4).flat_map(|_| noise.next().to_le_bytes()).collect();
            self.mem.poke(bank, 0, &bytes).expect("as large as the bank");
        }
    }

    /// The boot mode pins are sampled when the chip leaves the power-on reset. GPIO46 is bit 2 and
    /// GPIO0 bit 3: `soc/boot_mode.h` of ESP-IDF and table 3-3 of the data sheet. No source was
    /// found for GPIO45 and GPIO3 in bits 4 and 5.
    fn latch_straps(&mut self) {
        let level = |(pad, bit): (usize, u32)| (self.pins.level(pad) as u32) << bit;
        self.pins.gpio[GPIO_STRAP_REG] = [(46, 2), (0, 3), (45, 4), (3, 5)].into_iter().map(level).sum();
    }

    /// Clock settings changed: carries every counter over to its new rate.
    fn reclock(&mut self) {
        if !std::mem::take(&mut self.clocks_dirty) {
            return;
        }
        let s = &mut self.s;
        self.timg.iter_mut().for_each(|timers| timers.rebase(s));
        self.rtc.timer.rebase(s);
        self.rtc.clocks(s, &self.system);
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
        self.rtc.update_bod(&mut self.s, &self.analog);
    }

    /// The brownout detector is about to act: says why.
    fn report_brownout(&mut self) {
        if self.rtc.bod.low() {
            let (volts, limit) = (self.supply, self.analog.bod_level());
            let message = format!("the supply sank to {volts:.2} V; the brownout detector is set to {limit:.2} V");
            self.s.report(Severity::Error, "brownout", message);
        }
    }

    // Interrupts

    /// The interrupt inputs of a core, from the sources that are active.
    pub fn lines(&self, core: usize) -> u32 {
        let active = |source: &usize| self.s.irq >> source & 1 != 0;
        (0..SOURCES)
            .filter(active)
            .fold(0, |lines, source| lines | 1 << self.matrix[core][source])
    }

    fn matrix_read(&self, offset: u32) -> u32 {
        let (core, register) = ((offset / SECOND_CORE) as usize, offset % SECOND_CORE);
        match register {
            _ if register < SOURCE_LEVELS => self.matrix[core][register as usize / 4] as u32,
            _ if register < SOURCE_LEVELS + 16 => (self.s.irq >> (8 * (register - SOURCE_LEVELS))) as u32,
            _ => 0,
        }
    }

    fn matrix_write(&mut self, offset: u32, value: u32) {
        let (core, register) = ((offset / SECOND_CORE) as usize, offset % SECOND_CORE);
        if register < SOURCE_LEVELS {
            self.matrix[core][register as usize / 4] = value as u8 & 31;
            self.s.irq_dirty = true;
        }
    }

    // Wiring

    /// Passes level changes on to whoever listens.
    pub fn route(&mut self) {
        while !self.pins.edges.is_empty() {
            for (pad, high) in std::mem::take(&mut self.pins.edges) {
                self.pins.edge_interrupt(pad, high);
                let (s, pins) = (&mut self.s, &mut self.pins);
                for i2c in &mut self.i2c {
                    if i2c.inputs().iter().any(|&signal| pins.in_pad(signal) == Ok(pad)) {
                        i2c.changed(s, pins);
                    }
                }
                if pins.in_pad(self.twai.input()) == Ok(pad) {
                    self.twai.changed(s, pins);
                }
                for n in 0..self.rmt.channels {
                    let signal = self.rmt.signal(n);
                    if pins.in_pad(signal) == Ok(pad) {
                        self.rmt.edge(s, n, pins.input(signal));
                    }
                }
                self.pcnt.pad_changed(s, pins, pad);
                for i2s in &mut self.i2s {
                    i2s.pad_changed(s, pins, &mut Some(&mut self.dma), &mut self.mem, pad);
                }
                for pwm in &mut self.pwm {
                    pwm.pad_changed(s, pins, pad);
                }
                for uart in &mut self.uart {
                    let [rx, cts] = uart.inputs();
                    if pins.in_pad(rx) == Ok(pad) {
                        uart.rx_changed(s, pins);
                    }
                    if pins.in_pad(cts) == Ok(pad) {
                        uart.cts_changed(s, pins);
                    }
                }
                for spi in &mut self.spi {
                    spi.pad_changed(s, pins, &mut self.dma, &mut self.mem, pad);
                }
            }
        }
        self.gpio_irq();
    }

    /// Both cores share one line for all pads.
    fn gpio_irq(&mut self) {
        let any = self.pins.status != 0;
        let [normal, nmi] = [0, 1].map(|output| any && self.pins.pending(output) != 0);
        self.s.set_irq(ETS_GPIO_INTR_SOURCE, normal);
        self.s.set_irq(ETS_GPIO_NMI_SOURCE, nmi);
    }

    // Sleep

    /// The wake-up sources that are there right now.
    fn wake_now(&self) -> u32 {
        let level = |pad: usize| self.pins.level(pad);
        let selected = RTC_IO_EXT_WAKEUP0_SEL.get(self.rtcio.r[RTC_IO_EXT_WAKEUP0_REG]) as usize;
        let wanted = RTC_CNTL_EXT_WAKEUP0_LV.on(self.rtc.r[RTC_CNTL_EXT_WAKEUP_CONF_REG]);
        // A UART can only wake from light sleep: deep sleep takes its power away.
        let light = self.sleeping.is_some_and(|nap| !nap.deep);
        [
            (wake::GPIO, self.pins.wakes() || self.rtcio.wakes(&self.pins)),
            (wake::EXT0, selected < rtc::PADS && level(selected) == wanted),
            (wake::EXT1, self.ext1() != 0),
            (wake::TIMER, self.rtc.alarmed()),
            (wake::UART0, light && self.uart[0].wakes()),
            (wake::UART1, light && self.uart[1].wakes()),
        ]
        .into_iter()
        .filter(|source| source.1)
        .fold(0, |sources, source| sources | source.0)
    }

    /// Pads that satisfy EXT1: any selected one high, or any of them low.
    fn ext1(&self) -> u32 {
        let selected = RTC_CNTL_EXT_WAKEUP1_SEL.get(self.rtc.r[RTC_CNTL_EXT_WAKEUP1_REG]);
        let wanted = RTC_CNTL_EXT_WAKEUP1_LV.on(self.rtc.r[RTC_CNTL_EXT_WAKEUP_CONF_REG]);
        (0..rtc::PADS)
            .filter(|&pad| selected >> pad & 1 != 0 && self.pins.level(pad) == wanted)
            .fold(0, |pads, pad| pads | 1 << pad)
    }

    fn sleep(&mut self, request: Nap) {
        let hit = self.wake_now() & request.reject;
        if hit != 0 {
            return self.rtc.rejected(&mut self.s, hit);
        }
        self.sleeping = Some(request);
        self.cores_changed = true;
        let s = &mut self.s;
        s.end = true;
        self.systimer.sleep(s, true);
        self.timg.iter_mut().for_each(|timers| timers.sleep(s, true));
        self.uart.iter_mut().for_each(|uart| uart.fall_asleep(s));
        self.rtc.fall_asleep(s);
        if request.deep {
            // Digital pads float unless held; the RTC pads keep their setting.
            self.pins.hold = self.rtc.held();
            self.pins.power_down(s);
            self.route();
        }
        self.check_wake();
    }

    /// Looks whether something ends the sleep.
    pub fn check_wake(&mut self) {
        let Some(request) = self.sleeping else { return };
        if self.s.armed(Source::Wake) {
            return;
        }
        let hit = self.wake_now() & request.wake;
        if hit != 0 {
            self.woke_by = hit;
            if hit & wake::EXT1 != 0 {
                self.rtc.r[RTC_CNTL_EXT_WAKEUP1_STATUS_REG] = self.ext1();
            }
            // The regulator, the crystal and the flash have to come up first. Times as on the C3.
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
        self.cores_changed = true;
        let s = &mut self.s;
        self.systimer.sleep(s, false);
        self.timg.iter_mut().for_each(|timers| timers.sleep(s, false));
        self.uart.iter_mut().for_each(Uart::wake_up);
        self.rtc.woke(s, self.woke_by);
        if request.deep {
            s.ask_reset(Scope::Core, 5);
        }
    }

    // Events

    pub fn happen(&mut self, source: Source) {
        let (s, pins) = (&mut self.s, &mut self.pins);
        let from = |first: Source| source as usize - first as usize;
        match source {
            Source::SysTimer0 | Source::SysTimer1 | Source::SysTimer2 => {
                self.systimer.fire(s, from(Source::SysTimer0));
            }
            Source::Tg0T0 | Source::Tg0T1 => self.timg[0].fire_timer(s, from(Source::Tg0T0)),
            Source::Tg1T0 | Source::Tg1T1 => self.timg[1].fire_timer(s, from(Source::Tg1T0)),
            Source::Tg0Wdt | Source::Tg1Wdt => self.timg[from(Source::Tg0Wdt)].fire_wdt(s),
            Source::RtcWdt => self.rtc.fire_wdt(s),
            Source::RtcTimer => {
                self.rtc.fire_timer(s);
                self.check_wake();
            }
            Source::Uart0Tx | Source::Uart1Tx | Source::Uart2Tx => self.uart[from(Source::Uart0Tx)].tx_due(s, pins),
            Source::Uart0Rx | Source::Uart1Rx | Source::Uart2Rx => self.uart[from(Source::Uart0Rx)].rx_due(s, pins),
            Source::Uart0Tout | Source::Uart1Tout | Source::Uart2Tout => {
                self.uart[from(Source::Uart0Tout)].timeout_due(s);
            }
            Source::I2c0 | Source::I2c1 => self.i2c[from(Source::I2c0)].fire(s, pins),
            // This chip has only one.
            Source::Twai0 | Source::Twai1 => self.twai.fire(s, pins),
            Source::UsbTx => self.usb.fire_tx(s),
            Source::UsbRx => self.usb.fire_rx(s),
            Source::UsbSof => self.usb.fire_sof(s),
            Source::Ledc => self.ledc.fire(s, pins),
            Source::Pcnt => self.pcnt.fire(s),
            Source::I2s0Tx | Source::I2s1Tx => {
                let n = (source == Source::I2s1Tx) as usize;
                self.i2s[n].fire_tx(s, pins, &mut Some(&mut self.dma), &mut self.mem);
            }
            Source::I2s0Rx | Source::I2s1Rx => {
                let n = (source == Source::I2s1Rx) as usize;
                self.i2s[n].fire_rx(s, pins, &mut Some(&mut self.dma), &mut self.mem);
            }
            Source::Mcpwm0 => self.pwm[0].fire(s, &mut self.pins),
            Source::Mcpwm1 => self.pwm[1].fire(s, &mut self.pins),
            Source::Rmt0Tx | Source::Rmt1Tx | Source::Rmt2Tx | Source::Rmt3Tx => {
                self.rmt.tx_due(s, pins, from(Source::Rmt0Tx));
            }
            Source::Rmt0Rx | Source::Rmt1Rx | Source::Rmt2Rx | Source::Rmt3Rx => {
                self.rmt.idle(s, from(Source::Rmt0Rx));
            }
            Source::Adc => self.sar.fire(s, &mut self.mem, &mut self.dma, pins, &self.analog),
            Source::Dma0 | Source::Dma1 | Source::Dma2 | Source::Dma3 | Source::Dma4 => {
                self.dma.copy(s, &mut self.mem, from(Source::Dma0));
            }
            Source::Spi2 | Source::Spi3 => {
                self.spi[from(Source::Spi2)].fire(s, pins, &mut self.dma, &mut self.mem);
            }
            Source::Sha => self.sha.fire(s),
            Source::Aes => self.aes.fire(s),
            Source::Rsa => self.rsa.fire(s),
            Source::Brownout => {
                self.report_brownout();
                self.rtc.fire_bod(&mut self.s, &self.analog);
            }
            Source::Wake => self.wake(),
            _ => unreachable!("a block that this chip does not have"),
        }
        if !self.pins.edges.is_empty() {
            self.route();
        }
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

    fn load(&mut self, a: u32) -> u32 {
        let off = a & 0xfff;
        let (s, pins) = (&mut self.s, &mut self.pins);
        match a >> 12 {
            0x60000 => self.uart[0].read(s, pins, off),
            0x60010 => self.uart[1].read(s, pins, off),
            0x6002e => self.uart[2].read(s, pins, off),
            0x60002 if off < 0x400 => self.mspi.read(s, 1, off),
            0x60003 if off < 0x400 => self.mspi.read(s, 0, off),
            0x60004 if off < 0x800 => pins.read(off),
            0x60007 if off < 0x200 => self.efuse.read(off),
            0x60008 if off < 0x200 => self.rtc.read(off),
            0x60008 if (0x400..0x600).contains(&off) => self.rtcio.read(pins, off - 0x400),
            0x60008 if off >= 0x800 && Sar::owns(off - 0x800) => self.sar.sens_read(off - 0x800),
            0x60009 => pins.read_mux(off),
            0x6000e if off < 8 => self.analog.status(off as usize / 4),
            // The PLL has always finished its calibration.
            0x6000e if off == 0x40 => self.store(a)[off] | 1 << 24,
            0x6000e if off < 0x100 => self.store(a)[off],
            0x6000f if off < 0x100 => self.i2s[0].read(s, off),
            0x6002d if off < 0x100 => self.i2s[1].read(s, off),
            0x60013 if off < 0x200 => self.i2c[0].read(s, off),
            0x60027 if off < 0x200 => self.i2c[1].read(s, off),
            0x60016 if off < 0x100 => self.rmt.read(off),
            0x60016 if (0x800..0xe00).contains(&off) => self.rmt.ram_read(off - 0x800),
            0x60017 if off < 0x100 => self.pcnt.read(off),
            0x6001e if off < 0x200 => self.pwm[0].read(&mut self.s, off),
            0x6002c if off < 0x200 => self.pwm[1].read(&mut self.s, off),
            0x60019 if off < 0x200 => self.ledc.read(s, off),
            0x6001f => self.timg[0].read(s, off),
            0x60020 => self.timg[1].read(s, off),
            0x60023 => self.systimer.read(s, off),
            0x60024 if off < 0x100 => self.spi[0].read(off),
            0x60025 if off < 0x100 => self.spi[1].read(off),
            0x60026 if off < 0x400 => self.syscon[off],
            0x6002b if off < 0x100 => self.twai.read(s, off),
            0x60035 if off == 0x7c => self.rng.noise(s.now),
            0x60038 if off < 0x100 => self.usb.read(s, off),
            0x6003a => self.aes.read(s, off),
            0x6003b => self.sha.read(s, off),
            0x6003c => self.rsa.read(s, off),
            0x6003e => self.hmac.read(off),
            0x6003f if off < 0x440 => self.dma.read(off),
            0x60040 if off < 0x400 => self.sar.read(off),
            0x600c0 if off == SYSTEM_SYSCLK_CONF_REG => {
                self.system[off] | SYSTEM_CLK_XTAL_FREQ.put((s.hz.xtal / 1_000_000) as u32)
            }
            0x600c0 => self.system[off],
            0x600c1 => self.sensitive[off],
            0x600c2 => self.matrix_read(off),
            0x600c4 if off < 0x400 => self.mspi.cache_read(off),
            0x600c5 if off < 0x800 => self.mspi.mmu_read(off / 4),
            _ => self.other_read(a),
        }
    }

    fn is_gated(&self, register: u32, bit: Field) -> bool {
        !bit.on(self.system[SYSTEM_PERIP_CLK_EN0_REG + 4 * register])
            || bit.on(self.system[SYSTEM_PERIP_RST_EN0_REG + 4 * register])
    }

    fn put(&mut self, a: u32, v: u32) {
        let (page, off) = (a >> 12, a & 0xfff);
        // Drivers set the core reset bit of a UART just before they release the peripheral
        // (`uart_ll_reset_register`), so that one gets through.
        let uart_reset = matches!(page, 0x60000 | 0x60010 | 0x6002e) && off == UART_CLK_CONF_REG;
        if !uart_reset && GATES.iter().any(|gate| gate.0 == page && self.is_gated(gate.1, gate.2)) {
            return self.s.without_clock(a, v);
        }
        let (s, pins, mem) = (&mut self.s, &mut self.pins, &mut self.mem);
        match page {
            0x60000 => self.uart[0].write(s, pins, off, v),
            0x60010 => self.uart[1].write(s, pins, off, v),
            0x6002e => self.uart[2].write(s, pins, off, v),
            0x60002 if off < 0x400 => self.mspi.write(s, mem, &mut self.flash, 1, off, v),
            0x60003 if off < 0x400 => self.mspi.write(s, mem, &mut self.flash, 0, off, v),
            0x60004 if off < 0x800 => {
                pins.write(s, off, v);
                self.gpio_irq();
            }
            0x60007 if off < 0x200 => self.efuse.write(s, off, v),
            0x60008 if off < 0x200 => {
                let effect = self.rtc.write(s, &self.analog, off, v);
                self.effect(effect);
            }
            0x60008 if (0x400..0x600).contains(&off) => self.rtcio.write(s, pins, off - 0x400, v),
            0x60008 if off >= 0x800 && Sar::owns(off - 0x800) => self.sar.sens_write(s, off - 0x800, v),
            0x60009 => {
                pins.write_mux(s, off, v);
                self.gpio_irq();
            }
            0x6000e if off < 8 => {
                const BOD_LEVEL: u8 = 5;
                if self.analog.command(off as usize / 4, v) == Some((BOD, BOD_LEVEL)) {
                    self.brownout();
                }
            }
            0x6000e if off < 0x100 => {
                self.store(a).store(off, v);
            }
            0x6000f if off < 0x100 => self.i2s[0].write(s, pins, mem, off, v),
            0x6002d if off < 0x100 => self.i2s[1].write(s, pins, mem, off, v),
            0x60013 if off < 0x200 => self.i2c[0].write(s, pins, off, v),
            0x60027 if off < 0x200 => self.i2c[1].write(s, pins, off, v),
            0x60016 if off < 0x100 => self.rmt.write(s, pins, off, v),
            0x60016 if (0x800..0xe00).contains(&off) => self.rmt.ram_write(off - 0x800, v),
            0x60017 if off < 0x100 => self.pcnt.write(s, pins, off, v),
            0x6001e if off < 0x200 => self.pwm[0].write(s, pins, off, v),
            0x6002c if off < 0x200 => self.pwm[1].write(s, pins, off, v),
            0x60019 if off < 0x200 => self.ledc.write(s, pins, off, v),
            0x6001f => self.timg[0].write(s, off, v),
            0x60020 => self.timg[1].write(s, off, v),
            0x60023 => self.systimer.write(s, off, v),
            0x60024 if off < 0x100 => self.spi[0].write(s, pins, off, v),
            0x60025 if off < 0x100 => self.spi[1].write(s, pins, off, v),
            0x60026 if off < 0x400 => {
                self.syscon.store(off, v);
            }
            0x6002b if off < 0x100 => self.twai.write(s, pins, off, v),
            0x60038 if off < 0x100 => {
                let before = self.usb.pads();
                self.usb.write(s, off, v);
                if before != self.usb.pads() {
                    pins.set_usb(s, !before);
                }
            }
            0x6003a => self.aes.write(s, mem, &mut self.dma, off, v),
            0x6003b => self.sha.write(s, mem, &mut self.dma, off, v),
            0x6003c => self.rsa.write(s, off, v),
            0x6003e => self.hmac.write(&self.efuse, off, v),
            0x6003f if off < 0x440 => self.write_dma(off, v),
            0x60040 if off < 0x400 => self.sar.write(s, off, v),
            0x600c0 => self.system_write(off, v),
            0x600c1 => {
                self.sensitive.store(off, v);
            }
            0x600c2 => self.matrix_write(off, v),
            0x600c4 if off < 0x400 => self.mspi.cache_write(s, off, v),
            0x600c5 if off < 0x800 => self.mspi.mmu_write(s, off / 4, v),
            _ => self.other_write(a, v),
        }
    }

    fn write_dma(&mut self, offset: u32, value: u32) {
        self.dma.write(&mut self.s, &self.mem, offset, value);
        // An engine that was started before its list waits for it.
        let Some(kicked) = self.dma.kicked.take() else { return };
        if kicked == Peripheral::Sha as u8 {
            self.sha.feed(&mut self.s, &mut self.mem, &mut self.dma);
        } else if kicked == Peripheral::Aes as u8 {
            self.aes.feed(&mut self.s, &mut self.mem, &mut self.dma);
        }
    }

    fn effect(&mut self, effect: rtc::Effect) {
        match effect {
            rtc::Effect::None => {}
            rtc::Effect::Clocks => self.clocks_dirty = true,
            rtc::Effect::Sleep(request) => self.sleep(request),
            rtc::Effect::Stall => {
                self.cores_changed = true;
                self.s.end = true;
            }
            rtc::Effect::Hold => {
                let held = self.rtc.held();
                if held != self.pins.hold {
                    self.pins.set_hold(&mut self.s, held);
                }
            }
        }
    }

    fn system_write(&mut self, off: u32, v: u32) {
        let old = self.system.store(off, v);
        match off {
            SYSTEM_CORE_1_CONTROL_0_REG => {
                self.cores_changed = true;
                self.s.end = true;
            }
            SYSTEM_PERIP_RST_EN0_REG => self.reset_blocks(0, v & !old),
            SYSTEM_PERIP_RST_EN1_REG => self.reset_blocks(1, v & !old),
            SYSTEM_SYSCLK_CONF_REG | SYSTEM_CPU_PER_CONF_REG => self.clocks_dirty = true,
            SYSTEM_CPU_INTR_FROM_CPU_0_REG..=SYSTEM_CPU_INTR_FROM_CPU_3_REG => {
                let n = (off - SYSTEM_CPU_INTR_FROM_CPU_0_REG) / 4;
                self.s.set_irq(ETS_FROM_CPU_INTR0_SOURCE + n as u8, v & 1 != 0);
            }
            SYSTEM_RTC_FASTMEM_CONFIG_REG if SYSTEM_RTC_MEM_CRC_START.on(v) && !SYSTEM_RTC_MEM_CRC_START.on(old) => {
                let from = 4 * SYSTEM_RTC_MEM_CRC_ADDR.get(v);
                let length = 4 * (SYSTEM_RTC_MEM_CRC_LEN.get(v) + 1);
                let bytes: Vec<u8> = (from..from + length)
                    .map_while(|offset| self.mem.read(RTC_FAST_AT + offset, 1).ok())
                    .map(|byte| byte as u8)
                    .collect();
                self.system[SYSTEM_RTC_FASTMEM_CRC_REG] = rtc_crc(&bytes);
                self.system[off] |= SYSTEM_RTC_MEM_CRC_FINISH.mask();
            }
            _ => {}
        }
    }

    /// Reset lines of single peripherals went up: register 0 or 1, and the bits.
    fn reset_blocks(&mut self, register: usize, bits: u32) {
        let (s, pins) = (&mut self.s, &mut self.pins);
        let on = |r: usize, line: Field| register == r && line.on(bits);
        for (n, (r, line)) in [(0, SYSTEM_UART_RST), (0, SYSTEM_UART1_RST), (1, SYSTEM_UART2_RST)]
            .into_iter()
            .enumerate()
        {
            if on(r, line) {
                self.uart[n].reset(s, pins);
            }
        }
        for (n, line) in [SYSTEM_TIMERGROUP_RST, SYSTEM_TIMERGROUP1_RST].into_iter().enumerate() {
            if on(0, line) {
                self.timg[n].reset(s, false);
            }
        }
        for (n, line) in [SYSTEM_SPI2_RST, SYSTEM_SPI3_RST].into_iter().enumerate() {
            if on(0, line) {
                self.spi[n].reset(s, pins);
            }
        }
        for (n, line) in [SYSTEM_I2C_EXT0_RST, SYSTEM_I2C_EXT1_RST].into_iter().enumerate() {
            if on(0, line) {
                self.i2c[n].reset(s, pins);
            }
        }
        if on(0, SYSTEM_SYSTIMER_RST) {
            self.systimer.reset(s);
        }
        for (n, line) in [SYSTEM_I2S0_RST, SYSTEM_I2S1_RST].into_iter().enumerate() {
            if on(0, line) {
                self.i2s[n].reset(s, pins);
            }
        }
        if on(0, SYSTEM_LEDC_RST) {
            self.ledc.reset(s, pins);
        }
        if on(0, SYSTEM_RMT_RST) {
            self.rmt.reset(s, pins);
        }
        if on(0, SYSTEM_PCNT_RST) {
            self.pcnt.reset(s);
        }
        for (n, line) in [SYSTEM_PWM0_RST, SYSTEM_PWM1_RST].into_iter().enumerate() {
            if on(0, line) {
                self.pwm[n].reset(s, pins);
            }
        }
        if on(0, SYSTEM_APB_SARADC_RST) {
            self.sar.reset_digital(s);
        }
        if on(0, SYSTEM_TWAI_RST) {
            self.twai.reset(s, pins);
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

    // The address map

    /// Where in `mem` an address leads for a core, if it is memory.
    #[inline(always)]
    fn memory(&self, core: usize, address: u32) -> Option<u32> {
        let flash = |cache, window: Range<u32>| {
            let at = self.mspi.translate_s3(core, cache, address - window.start)?;
            Some(FLASH_AT + self.flash.wrap(at))
        };
        match address >> 24 {
            0x42 | 0x43 => flash(Cache::Instruction, CODE_WINDOW),
            0x3c | 0x3d => flash(Cache::Data, DATA_WINDOW),
            0x3f => (SRAM_DATA.contains(&address) || address >= 0x3ff0_0000).then_some(address),
            0x40 => (address < SRAM_AT || SRAM_CODE.contains(&address)).then_some(address),
            0x50 => Some(address),
            0x60 if RTC_FAST.contains(&address) => Some(address - RTC_FAST.start + RTC_FAST_AT),
            _ => None,
        }
    }

    /// What memory holds, without the program or the chip noticing. `None` for peripherals.
    pub fn inspect(&self, core: usize, address: u32, size: u32) -> Option<u32> {
        self.mem.read(self.memory(core, address)?, size).ok()
    }

    /// Lets time go on to an access to a peripheral, if it is the turn of this core.
    fn take_turn(&mut self) -> Result<(), Fault> {
        let now = self.clock.time(self.cycle);
        if self.fronts.is_early(self.core, self.cycle) || now >= self.s.next {
            return Err(Fault::Retry);
        }
        self.s.now = self.s.now.max(now);
        Ok(())
    }

    /// Says why an access to the flash failed, and that it did.
    #[cold]
    fn refuse(&mut self, address: u32, writes: bool) -> Fault {
        let cache = match address {
            _ if CODE_WINDOW.contains(&address) => Cache::Instruction,
            _ if DATA_WINDOW.contains(&address) => Cache::Data,
            _ => return Fault::Unmapped,
        };
        let (core, pc) = (self.core, self.s.pc);
        self.s.now = self.s.now.max(self.clock.time(self.cycle));
        if !self.mspi.is_open(core, cache) {
            let name = ["instruction", "data"][cache as usize];
            self.s.find(Severity::Error, "cache-disabled-access", pc, || {
                format!(
                    "core {core} used {address:#010x}, which is in flash, but its {name} cache is off: a flash \
                     write is in progress"
                )
            });
        } else if writes {
            let message = || format!("write to {address:#010x}, which is flash and read only");
            self.s.find(Severity::Error, "flash-write", pc, message);
            return Fault::ReadOnly;
        }
        Fault::Unmapped
    }

    /// Reads and writes from outside happen at the present, whichever core would be next.
    pub fn outside(&mut self) {
        (self.core, self.cycle) = (0, self.clock.next(self.s.now));
        self.fronts = Fronts([u64::MAX; 2]);
    }
}

impl core::Bus for Bus {
    #[inline]
    fn read(&mut self, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        if let Some(at) = self.memory(self.core, address) {
            return self.mem.read(at, size).map(|value| (value, 0));
        }
        if !PERIPHERALS.contains(&address) {
            return Err(self.refuse(address, false));
        }
        self.take_turn()?;
        let value = self.load(address & !3) >> (8 * (address & 3));
        self.reclock();
        let wait = if address < NEAR { FAR_WAIT } else { NEAR_WAIT };
        Ok((value & u32::MAX >> (32 - 8 * size), wait))
    }

    #[inline]
    fn write(&mut self, address: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if let Some(at) = self.memory(self.core, address).filter(|at| *at < FLASH_AT) {
            return self.mem.write(at, size, value).map(|()| 0);
        }
        if !PERIPHERALS.contains(&address) {
            return Err(self.refuse(address, true));
        }
        self.take_turn()?;
        let (word, mut value) = (address & !3, value);
        if size < 4 {
            let shift = 8 * (address & 3);
            let mask = (u32::MAX >> (32 - 8 * size)) << shift;
            value = self.load(word) & !mask | value << shift & mask;
        }
        self.put(word, value);
        if !self.pins.edges.is_empty() {
            self.route();
        }
        self.reclock();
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

    #[inline(always)]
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
