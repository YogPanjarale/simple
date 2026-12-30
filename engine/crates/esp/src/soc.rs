//! Everything around the processor: address map, resets, clocks, sleep, and the wiring between
//! peripherals and pads.

use crate::adc::{DmaSample, SarAdc};
use crate::aes::Aes;
use crate::assist::Assist;
use crate::c3::{Effect, C3};
use crate::c6::C6;
use crate::flash::Flash;
use crate::gdma::{Gdma, Peripheral};
use crate::hmac::Hmac;
use crate::i2c::I2c;
use crate::i2s::I2s;
use crate::intc::Intc;
use crate::ledc::Ledc;
use crate::low::Domain;
use crate::mcpwm::Mcpwm;
use crate::misc::{rtc_crc, Analog, Efuse, Rng, BOD};
use crate::mspi::Mspi;
use crate::pcnt::Pcnt;
use crate::pins::Pins;
use crate::power::{Level, Mode, RadioState};
use crate::radio::Radio;
use crate::reg::Regs;
use crate::regs::*;
use crate::rmt::Rmt;
use crate::rsa::Rsa;
use crate::sha::Sha;
use crate::sleep::{Sleep, Wake};
use crate::spi::Spi;
use crate::sys::{Model, Scope, Source, Sys};
use crate::systimer::SysTimer;
use crate::timg::Timg;
use crate::twai::Twai;
use crate::uart::Uart;
use crate::usb::Usb;
use silicon::chip::Severity;
use silicon::core::Bus;
use silicon::counter::Counter;
use silicon::mem::{BankId, BankKind, Fault, Mem};
use silicon::time::{Ps, US};
use std::collections::HashMap;

/// Where the contents of the flash chip lie. No program can reach them there: it sees the pages
/// that the cache shows it.
pub const FLASH_AT: u32 = 0x8000_0000;
const LOW_RAM_AT: u32 = 0x5000_0000;
/// The first address behind the mask ROM, on both chips.
pub const ROM_END: u32 = 0x4006_0000;

/// A peripheral access crosses to the slower peripheral bus. Espressif publishes no figure.
const PERIPHERAL_WAIT: u32 = 4;

/// The always-on domain and the clock tree of the chip at hand.
pub enum Low {
    C3(Box<C3>),
    C6(Box<C6>),
}

impl Low {
    fn domain(&mut self) -> &mut dyn Domain {
        match self {
            Low::C3(c) => &mut **c,
            Low::C6(c) => &mut **c,
        }
    }
}

pub struct Soc {
    pub s: Sys,
    pub mem: Mem,
    /// Edges of the CPU clock.
    pub clock: Counter,
    /// The clock cycle of the instruction at work.
    pub cycle: u64,
    pub pins: Pins,
    pub intc: Intc,
    pub systimer: SysTimer,
    pub timg: [Timg; 2],
    pub uart: [Uart; 2],
    pub usb: Usb,
    pub i2c: I2c,
    pub i2s: I2s,
    /// The C3 has only the first.
    pub twai: [Twai; 2],
    pub ledc: Ledc,
    pub rmt: Rmt,
    /// The C3 has none.
    pub pcnt: Pcnt,
    /// Only the C6 has it.
    pub pwm: Mcpwm,
    pub adc: SarAdc,
    pub dma: Gdma,
    pub spi: Spi,
    pub sha: Sha,
    pub aes: Aes,
    pub rsa: Rsa,
    pub hmac: Hmac,
    pub mspi: Mspi,
    pub flash: Flash,
    pub assist: Assist,
    pub efuse: Efuse,
    pub analog: Analog,
    pub rng: Rng,
    pub radio: Radio,
    pub low: Low,
    /// Blocks without a model: what was written reads back.
    other: HashMap<u32, Regs>,
    ram: BankId,
    low_ram: BankId,
    pub sleeping: Option<Sleep>,
    /// The CPU may not run until then: a reset or a wake-up is in progress.
    pub hold: Ps,
    woke_by: Wake,
    /// Volts at the lowest supply pin.
    pub supply: f64,
    clocks_dirty: bool,
}

/// The ESP32 has a bus of its own, in `esp32`.
const NOT_HERE: &str = "only chips with one core have this bus";
const UNSHARED: &str = "the address map has no overlaps";

impl Soc {
    pub fn new(model: Model, rom: &[u8], flash: u32) -> Soc {
        let s = Sys::new(model);
        let mut mem = Mem::new();
        let mut bank = |kind, at, size| mem.bank(kind, at, size).expect(UNSHARED);
        let rom_bank = bank(BankKind::Flash, 0x4000_0000, rom.len() as u32);
        let (ram, low_ram) = match model {
            // The lower 48 KiB of the first bank do not exist: see `memory`.
            Model::C3 => {
                bank(BankKind::Ram, 0x4037_0000, 64 << 10);
                (
                    bank(BankKind::Ram, 0x4038_0000, 384 << 10),
                    bank(BankKind::Ram, LOW_RAM_AT, 8 << 10),
                )
            }
            Model::C6 => (
                bank(BankKind::Ram, 0x4080_0000, 512 << 10),
                bank(BankKind::Ram, LOW_RAM_AT, 16 << 10),
            ),
            Model::S3 | Model::Esp32 => unreachable!("{NOT_HERE}"),
        };
        mem.poke(rom_bank, 0, rom).expect("as large as the bank");
        if model == Model::C3 {
            // The data bus shows the RAM and the constants of the ROM at addresses of its own.
            mem.map(0x3fc8_0000, ram, 0).expect(UNSHARED);
            mem.map(0x3ff0_0000, rom_bank, 0x4_0000).expect(UNSHARED);
        }
        let mut clock = Counter::stopped();
        clock.set(0, 0, s.hz.cpu);
        Soc {
            clock,
            cycle: 0,
            pins: Pins::new(&s),
            intc: Intc::new(&s),
            systimer: SysTimer::new(&s),
            timg: [Timg::new(&s, 0), Timg::new(&s, 1)],
            uart: [Uart::new(&s, 0), Uart::new(&s, 1)],
            usb: Usb::new(&s),
            i2c: I2c::new(&s, 0),
            i2s: I2s::new(&s, 0),
            twai: [Twai::new(&s, 0), Twai::new(&s, 1)],
            ledc: Ledc::new(&s),
            rmt: Rmt::new(&s),
            pcnt: Pcnt::new(&s),
            pwm: Mcpwm::new(&s, 0),
            adc: SarAdc::new(&s),
            dma: Gdma::new(&s),
            spi: Spi::new(&s, 0),
            sha: Sha::new(&s),
            aes: Aes::new(&s),
            rsa: Rsa::new(&s),
            hmac: Hmac::default(),
            mspi: Mspi::new(&s),
            flash: Flash::new(&mut mem, flash),
            assist: Assist::new(&s),
            efuse: Efuse::new(&s),
            analog: Analog::new(&s),
            rng: Rng::new(),
            radio: Radio::new(),
            low: match model {
                Model::C3 => Low::C3(Box::new(C3::new(&s))),
                Model::C6 => Low::C6(Box::new(C6::new(&s))),
                Model::S3 | Model::Esp32 => unreachable!("{NOT_HERE}"),
            },
            other: HashMap::new(),
            ram,
            low_ram,
            sleeping: None,
            hold: 0,
            woke_by: Wake::default(),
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
        self.assist.reset(s, if scope == Scope::Chip { 0 } else { s.pc });
        if scope >= Scope::Core {
            self.pins.hold |= self.low.domain().held() as u64;
            self.pins.reset(s);
            self.intc.reset();
            self.systimer.reset(s);
            self.timg
                .iter_mut()
                .for_each(|timers| timers.reset(s, scope >= Scope::System));
            self.uart.iter_mut().for_each(|uart| uart.reset(s, &mut self.pins));
            self.dma.reset(s);
            self.spi.reset(s, &mut self.pins);
            self.sha.reset(s);
            self.i2c.reset(s, &mut self.pins);
            self.i2s.reset(s, &mut self.pins);
            self.twai.iter_mut().for_each(|twai| twai.reset(s, &mut self.pins));
            self.ledc.reset(s, &mut self.pins);
            self.rmt.reset(s, &mut self.pins);
            self.pcnt.reset(s);
            self.pwm.reset(s, &mut self.pins);
            self.adc.reset(s);
            self.aes.reset(s);
            self.rsa.reset(s);
            self.hmac = Hmac::default();
            self.mspi.reset();
            self.efuse.latch();
            self.radio.reset(s);
            self.other.clear();
        }
        if scope >= Scope::System {
            self.analog.reset();
            self.usb.power_up(s);
        }
        if scope >= Scope::Chip {
            self.flash.power_up();
            self.scramble();
        }
        let low = self.low.domain();
        low.set_wdt_delay(self.efuse.wdt_delay());
        low.reset(&mut self.s, scope, reason);
        if scope >= Scope::System {
            self.latch_straps();
        }
        self.clocks_dirty = true;
        self.reclock();
        self.brownout();
        self.route();
        self.s.irq_dirty = true;
    }

    /// RAM comes up with arbitrary contents. A fixed pattern keeps runs repeatable and does not
    /// look like valid data.
    fn scramble(&mut self) {
        let (main, low) = self.s.of((384 << 10, 8 << 10), (512 << 10, 16 << 10));
        for (bank, size) in [(self.ram, main), (self.low_ram, low)] {
            let mut noise = Rng::new();
            let bytes: Vec<u8> = (0..size / 4).flat_map(|_| noise.next().to_le_bytes()).collect();
            self.mem.poke(bank, 0, &bytes).expect("as large as the bank");
        }
    }

    /// The boot mode pins are sampled when the chip leaves the power-on reset.
    fn latch_straps(&mut self) {
        let straps: &[(usize, u32)] = self.s.of(&[(2, 0), (8, 2), (9, 3)], &[(8, 2), (9, 3)]);
        let level = |&(pad, bit): &(usize, u32)| (self.pins.level(pad) as u32) << bit;
        self.pins.gpio[GPIO_STRAP_REG] = straps.iter().map(level).sum();
    }

    /// Clock settings changed: carries every counter over to its new rate.
    fn reclock(&mut self) {
        if !std::mem::take(&mut self.clocks_dirty) {
            return;
        }
        let (s, low) = (&mut self.s, self.low.domain());
        self.timg.iter_mut().for_each(|timers| timers.rebase(s));
        low.timer().rebase(s);
        low.clocks(s);
        self.timg.iter_mut().for_each(|timers| timers.retime(s));
        self.uart.iter_mut().for_each(|uart| uart.configure(s));
        low.arm_wdt(s);
        self.ledc.retime(s, &mut self.pins);
        self.pwm.retime(s, &mut self.pins);
        s.end = true;
    }

    // Supply

    pub fn brownout(&mut self) {
        let low = self.low.domain();
        low.bod().volts = self.supply;
        low.update_bod(&mut self.s, &self.analog);
    }

    /// The brownout detector is about to act: says why.
    fn report_brownout(&mut self) {
        if self.low.domain().bod().low() {
            let (volts, limit) = (self.supply, self.analog.bod_level());
            let mut message = format!("the supply sank to {volts:.2} V; the brownout detector is set to {limit:.2} V");
            let milliamps = self.level().idle;
            match self.radio.state() {
                RadioState::Off => {}
                RadioState::Listening => {
                    message += &format!("; this happened while the radio listens (about {milliamps:.0} mA)");
                }
                RadioState::Sending(_) => {
                    message +=
                        &format!("; this happened while the radio transmits, which takes about {milliamps:.0} mA");
                }
            }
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
                radio: self.radio.state(),
            },
        };
        Level::of(self.s.model, mode)
    }

    // Wiring

    /// Passes level changes on to whoever listens.
    pub fn route(&mut self) {
        while !self.pins.edges.is_empty() {
            for (pad, high) in std::mem::take(&mut self.pins.edges) {
                self.pins.edge_interrupt(pad, high);
                if self
                    .i2c
                    .inputs()
                    .iter()
                    .any(|&signal| self.pins.in_pad(signal) == Ok(pad))
                {
                    self.i2c.changed(&mut self.s, &mut self.pins);
                }
                for twai in &mut self.twai[..self.s.of(1, 2)] {
                    if self.pins.in_pad(twai.input()) == Ok(pad) {
                        twai.changed(&mut self.s, &mut self.pins);
                    }
                }
                for n in 0..self.rmt.channels {
                    let signal = self.rmt.signal(n);
                    if self.pins.in_pad(signal) == Ok(pad) {
                        self.rmt.edge(&mut self.s, n, self.pins.input(signal));
                    }
                }
                self.pcnt.pad_changed(&mut self.s, &self.pins, pad);
                self.i2s
                    .pad_changed(&mut self.s, &self.pins, &mut Some(&mut self.dma), &mut self.mem, pad);
                self.pwm.pad_changed(&mut self.s, &mut self.pins, pad);
                for uart in &mut self.uart {
                    let [rx, cts] = uart.inputs();
                    if self.pins.in_pad(rx) == Ok(pad) {
                        uart.rx_changed(&mut self.s, &self.pins);
                    }
                    if self.pins.in_pad(cts) == Ok(pad) {
                        uart.cts_changed(&mut self.s, &mut self.pins);
                    }
                }
                self.spi
                    .pad_changed(&mut self.s, &mut self.pins, &mut self.dma, &mut self.mem, pad);
            }
        }
        self.gpio_irq();
    }

    pub fn gpio_irq(&mut self) {
        let any = self.pins.status != 0;
        let (normal, nmi) = (any && self.pins.pending(0) != 0, any && self.pins.pending(1) != 0);
        self.s
            .set_irq(self.s.of(c3::ETS_GPIO_INTR_SOURCE, c6::ETS_GPIO_INTR_SOURCE), normal);
        self.s
            .set_irq(self.s.of(c3::ETS_GPIO_NMI_SOURCE, c6::ETS_GPIO_NMI_SOURCE), nmi);
    }

    pub fn write_usb(&mut self, offset: u32, value: u32) {
        let before = self.usb.pads();
        self.usb.write(&mut self.s, offset, value);
        if before != self.usb.pads() {
            self.pins.set_usb(&mut self.s, !before);
        }
    }

    /// A write to one of the masters of the bus inside the chip that leads to the analog blocks.
    pub fn analog_command(&mut self, master: usize, value: u32) {
        const BOD_LEVEL: u8 = 5;
        if self.analog.command(master, value) == Some((BOD, BOD_LEVEL)) {
            self.brownout();
        }
    }

    // Sleep

    /// The wake-up sources that are there right now.
    fn wake_now(&mut self) -> Wake {
        let ext1 = match &self.low {
            Low::C3(_) => 0,
            Low::C6(c) => c.ext1(&|pad| self.pins.level(pad as usize)),
        };
        // A UART can only wake from light sleep: deep sleep takes its power away.
        let light = self.sleeping.is_some_and(|sleep| !sleep.deep);
        let uart = [0, 1].map(|n| light && self.uart[n].wakes());
        let low = self.low.domain();
        Wake {
            uart,
            gpio: self.pins.wakes() || low.rtc_pads(&|pad| self.pins.level(pad as usize)) != 0,
            timer: low.alarmed(),
            brownout: low.bod().low(),
            rtc_gpio: ext1 != 0,
            ..Wake::default()
        }
    }

    fn sleep(&mut self, request: Sleep) {
        let hit = self.wake_now().and(&request.reject);
        let s = &mut self.s;
        if hit.any() {
            return self.low.domain().rejected(s, &hit);
        }
        self.sleeping = Some(request);
        s.end = true;
        self.systimer.sleep(s, true);
        self.timg.iter_mut().for_each(|timers| timers.sleep(s, true));
        self.uart.iter_mut().for_each(|uart| uart.fall_asleep(s));
        self.low.domain().fall_asleep(s);
        if request.deep {
            // Digital pads float unless held; the RTC pads keep their setting.
            self.pins.hold = self.low.domain().held() as u64;
            self.pins.power_down(s);
            self.route();
        }
    }

    /// Looks whether something ends the sleep. `usb`: the computer sent something.
    pub fn check_wake(&mut self, usb: bool) {
        let Some(request) = self.sleeping else { return };
        if self.s.armed(Source::Wake) {
            return;
        }
        let hit = Wake { usb, ..self.wake_now() }.and(&request.wake);
        if hit.any() {
            self.woke_by = hit;
            let low = self.low.domain();
            let pads = low.rtc_pads(&|pad| self.pins.level(pad as usize));
            low.set_wake_pads(pads);
            // The regulator, the crystal and the flash have to come up first. Times fitted to the
            // wake-up times that ESP-IDF allows for.
            let time = match request {
                Sleep { deep: true, .. } => 250 * US,
                Sleep { xtal_off: true, .. } => 300 * US,
                _ => 60 * US,
            };
            self.s.after(Source::Wake, time);
        }
    }

    fn wake(&mut self) {
        let Some(request) = self.sleeping.take() else { return };
        let s = &mut self.s;
        self.systimer.sleep(s, false);
        self.timg.iter_mut().for_each(|timers| timers.sleep(s, false));
        self.uart.iter_mut().for_each(Uart::wake_up);
        self.low.domain().woke(s, &self.woke_by);
        if request.deep {
            s.ask_reset(Scope::Core, 5);
        }
    }

    // Events

    pub fn happen(&mut self, source: Source) {
        let s = &mut self.s;
        match source {
            Source::SysTimer0 => self.systimer.fire(s, 0),
            Source::SysTimer1 => self.systimer.fire(s, 1),
            Source::SysTimer2 => self.systimer.fire(s, 2),
            Source::Tg0T0 => self.timg[0].fire_timer(s, 0),
            Source::Tg1T0 => self.timg[1].fire_timer(s, 0),
            Source::Tg0Wdt => self.timg[0].fire_wdt(s),
            Source::Tg1Wdt => self.timg[1].fire_wdt(s),
            Source::RtcWdt => self.low.domain().fire_wdt(s),
            Source::RtcTimer => {
                self.low.domain().fire_timer(s);
                self.check_wake(false);
            }
            Source::Uart0Tx => self.uart[0].tx_due(s, &mut self.pins),
            Source::Uart1Tx => self.uart[1].tx_due(s, &mut self.pins),
            Source::Uart0Rx => self.uart[0].rx_due(s, &mut self.pins),
            Source::Uart1Rx => self.uart[1].rx_due(s, &mut self.pins),
            Source::Uart0Tout => self.uart[0].timeout_due(s),
            Source::Uart1Tout => self.uart[1].timeout_due(s),
            Source::I2c0 => self.i2c.fire(s, &mut self.pins),
            Source::Twai0 => self.twai[0].fire(s, &mut self.pins),
            Source::Twai1 => self.twai[1].fire(s, &mut self.pins),
            Source::UsbTx => self.usb.fire_tx(s),
            Source::UsbRx => self.usb.fire_rx(s),
            Source::UsbSof => self.usb.fire_sof(s),
            Source::Dma0 | Source::Dma1 | Source::Dma2 => {
                let pair = source as usize - Source::Dma0 as usize;
                self.dma.copy(s, &mut self.mem, pair);
            }
            Source::Spi2 => self.spi.fire(s, &mut self.pins, &mut self.dma, &mut self.mem),
            Source::Sha => self.sha.fire(s),
            Source::Ledc => self.ledc.fire(s, &mut self.pins),
            Source::Rmt0Tx => self.rmt.tx_due(s, &mut self.pins, 0),
            Source::Rmt1Tx => self.rmt.tx_due(s, &mut self.pins, 1),
            Source::Rmt0Rx => self.rmt.idle(s, 0),
            Source::Rmt1Rx => self.rmt.idle(s, 1),
            Source::Pcnt => self.pcnt.fire(s),
            Source::I2s0Tx => self
                .i2s
                .fire_tx(s, &mut self.pins, &mut Some(&mut self.dma), &mut self.mem),
            Source::I2s0Rx => self
                .i2s
                .fire_rx(s, &mut self.pins, &mut Some(&mut self.dma), &mut self.mem),
            Source::Mcpwm0 => self.pwm.fire(s, &mut self.pins),
            Source::Adc => {
                if let Some(sample) = self.adc.fire(s, &self.pins, &self.analog) {
                    self.adc_to_dma(sample);
                }
            }
            Source::Aes => self.aes.fire(s),
            Source::Rsa => self.rsa.fire(s),
            Source::Radio => self.radio.fire(s),
            Source::Brownout => {
                self.report_brownout();
                self.low.domain().fire_bod(&mut self.s, &self.analog);
                self.check_wake(false);
            }
            Source::Wake => self.wake(),
            _ => unreachable!("{NOT_HERE}"),
        }
        if !self.pins.edges.is_empty() {
            self.route();
        }
    }

    /// The digital ADC controller hands a result over, four bytes each.
    fn adc_to_dma(&mut self, sample: DmaSample) {
        let bytes = sample.word.to_le_bytes();
        let end = sample.end_of_frame;
        self.dma.give(&mut self.s, &mut self.mem, Peripheral::Adc, &bytes, end);
    }

    pub fn write_dma(&mut self, offset: u32, value: u32) {
        self.dma.write(&mut self.s, &self.mem, offset, value);
        // An engine that was started before its list waits for it.
        let Some(kicked) = self.dma.kicked.take() else { return };
        if kicked == Peripheral::Sha as u8 {
            self.sha.feed(&mut self.s, &mut self.mem, &mut self.dma);
        } else if kicked == Peripheral::Aes as u8 {
            self.aes.feed(&mut self.s, &mut self.mem, &mut self.dma);
        }
    }

    // Registers

    pub fn store(&mut self, address: u32) -> &mut Regs {
        let (page, table) = (address & !0xfff, self.s.table);
        self.other.entry(page).or_insert_with(|| {
            // Several documented blocks can share a page.
            let mut registers = Regs::new(table, "", 0x1000);
            for (base, block) in table.blocks.values().filter(|(base, _)| base & !0xfff == page) {
                for register in block {
                    registers.define(base - page + register.off, register.reset, register.rw);
                }
            }
            registers
        })
    }

    /// Registers that every start of ESP-IDF or of the ROM touches and whose effect a program
    /// that behaves cannot see: clocks and power switches of the radio front end, and on the C6
    /// the access permission controllers.
    fn quiet(&self, address: u32) -> bool {
        match self.s.model {
            Model::C3 => matches!(address, 0x6000_50f0 | 0x6000_6090 | 0x6001_ccd4 | 0x6001_d054),
            Model::C6 => {
                matches!(address >> 12, 0x60098 | 0x60099 | 0x600a9 | 0x600b3)
                    || matches!(address, 0x600a_f000..=0x600a_f7ff | 0x2000_17fc)
            }
            Model::S3 | Model::Esp32 => unreachable!("{NOT_HERE}"),
        }
    }

    /// MAC, baseband and synthesizer of the radio: Espressif's binary driver is at work itself.
    fn radio_hardware(&mut self, address: u32) -> bool {
        let there = match self.s.model {
            Model::C3 => matches!(
                address >> 12,
                0x60005 | 0x60006 | 0x6001c | 0x6001d | 0x60026 | 0x60033..=0x60035
            ),
            Model::C6 => matches!(address >> 12, 0x600a0..=0x600a8 | 0x600ad),
            Model::S3 | Model::Esp32 => unreachable!("{NOT_HERE}"),
        };
        if there {
            self.s.find(Severity::Warning, "radio-needs-elf", 0, || {
                "the program starts the radio, which works here only at the level of the driver's functions: load the ELF \
                 file, so that they can be found. The driver will now wait for its hardware for ever"
                    .into()
            });
        }
        there
    }

    pub fn other_read(&mut self, address: u32) -> u32 {
        if !self.quiet(address) && !self.radio_hardware(address) {
            self.s.unmodelled(address, None);
        }
        self.store(address)[address & 0xffc]
    }

    pub fn other_write(&mut self, address: u32, value: u32) {
        if !self.quiet(address) && !self.radio_hardware(address) {
            self.s.unmodelled(address, Some(value));
        }
        self.store(address).store(address & 0xffc, value);
    }

    pub fn effect(&mut self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Clocks => {
                self.clocks_dirty = true;
                self.reclock();
            }
            Effect::Sleep(request) => {
                self.sleep(request);
                self.check_wake(false);
            }
            Effect::Crc(at, length) => {
                let bytes: Vec<u8> = (4 * at..4 * (at + length + 1))
                    .map_while(|offset| self.mem.read(LOW_RAM_AT + offset, 1).ok())
                    .map(|byte| byte as u8)
                    .collect();
                if let Low::C3(c) = &mut self.low {
                    c.sys[c3::SYSTEM_RTC_FASTMEM_CRC_REG] = rtc_crc(&bytes);
                    c.sys[c3::SYSTEM_RTC_FASTMEM_CONFIG_REG] |= c3::SYSTEM_RTC_MEM_CRC_FINISH.mask();
                }
            }
            Effect::Reset(register, bits) => self.reset_c3(register, bits),
        }
    }

    // The address map

    /// Where in `mem` an address leads, if it is memory.
    #[inline(always)]
    pub fn memory(&self, address: u32) -> Option<u32> {
        let c3 = self.s.model == Model::C3;
        match address >> 24 {
            0x42 => self.mspi.translate(address).map(|at| FLASH_AT + self.flash.wrap(at)),
            0x3c if c3 && address < 0x3c80_0000 => {
                self.mspi.translate(address).map(|at| FLASH_AT + self.flash.wrap(at))
            }
            0x40 if c3 && (0x4037_0000..0x4037_c000).contains(&address) => None,
            0x3c..=0x5f => Some(address),
            _ => None,
        }
    }

    /// What memory holds, without the program or the chip noticing. `None` for peripherals.
    pub fn inspect(&self, address: u32, size: u32) -> Option<u32> {
        self.mem.read(self.memory(address)?, size).ok()
    }

    fn is_peripheral(&self, address: u32) -> bool {
        (0x6000_0000..0x600d_1000).contains(&address) || self.s.c6() && (0x2000_1000..0x2000_2000).contains(&address)
    }

    fn load(&mut self, address: u32) -> u32 {
        match self.s.model {
            Model::C3 => self.read_c3(address),
            Model::C6 => self.read_c6(address),
            Model::S3 | Model::Esp32 => unreachable!("{NOT_HERE}"),
        }
    }

    /// Says why an access to the flash failed, and that it did.
    #[cold]
    fn refuse(&mut self, address: u32, writes: bool) -> Fault {
        let window = self.s.of(
            address >> 24 == 0x42 || address >> 23 == 0x3c0_0000 >> 19,
            address >> 24 == 0x42,
        );
        let pc = self.s.pc;
        self.s.now = self.clock.time(self.cycle);
        if window && !self.mspi.enabled() {
            self.s.find(Severity::Error, "cache-disabled-access", pc, || {
                format!("{address:#010x} is in flash, but the flash cache is off: a flash write is in progress")
            });
        } else if window && writes {
            let message = || format!("write to {address:#010x}, which is flash and read only");
            self.s.find(Severity::Error, "flash-write", pc, message);
        }
        if window && writes {
            Fault::ReadOnly
        } else {
            Fault::Unmapped
        }
    }
}

impl Bus for Soc {
    #[inline]
    fn read(&mut self, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        if let Some(at) = self.memory(address) {
            return self.mem.read(at, size).map(|value| (value, 0));
        }
        if !self.is_peripheral(address) {
            return Err(self.refuse(address, false));
        }
        self.s.now = self.clock.time(self.cycle);
        let value = self.load(address & !3) >> (8 * (address & 3));
        Ok((value & u32::MAX >> (32 - 8 * size), PERIPHERAL_WAIT))
    }

    #[inline]
    fn write(&mut self, address: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if let Some(at) = self.memory(address).filter(|at| *at < FLASH_AT) {
            return self.mem.write(at, size, value).map(|()| 0);
        }
        if !self.is_peripheral(address) {
            return Err(self.refuse(address, true));
        }
        self.s.now = self.clock.time(self.cycle);
        let (word, mut value) = (address & !3, value);
        if size < 4 {
            let shift = 8 * (address & 3);
            let mask = (u32::MAX >> (32 - 8 * size)) << shift;
            value = self.load(word) & !mask | value << shift & mask;
        }
        match self.s.model {
            Model::C3 => self.write_c3(word, value),
            Model::C6 => self.write_c6(word, value),
            Model::S3 | Model::Esp32 => unreachable!("{NOT_HERE}"),
        }
        if !self.pins.edges.is_empty() {
            self.route();
        }
        Ok(0)
    }

    #[inline(always)]
    fn fetch(&mut self, address: u32) -> Result<(u16, u32), Fault> {
        match self.memory(address) {
            Some(at) => self.mem.read(at, 2).map(|half| (half as u16, 0)),
            None => Err(self.refuse(address, false)),
        }
    }
}
