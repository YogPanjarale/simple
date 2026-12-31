//! Everything but the core: the address map, deadlines, interrupt lines, findings.

use crate::adc::{Adc, Dac};
use crate::bod::Bod;
use crate::clocks::{Clocks, Rate};
use crate::dma::Dma;
use crate::eic::Eic;
use crate::events::Events;
use crate::flash::Nvm;
use crate::port::Port;
use crate::rtc::Rtc;
use crate::sercom::{Sercom, SERCOMS};
use crate::timer::{Timer, TIMERS};
use crate::usb::Usb;
use crate::watchdog::Watchdog;
use silicon::chip::{BitRow, BitWires, Event, Finding, Severity, Stamped};
use silicon::counter::Counter;
use silicon::mem::{BankId, BankKind, Fault, Mem};
use silicon::time::{Ps, NEVER};
use std::collections::HashSet;

pub const FLASH_SIZE: u32 = 256 * 1024;
pub const RAM: u32 = 0x2000_0000;
pub const RAM_SIZE: u32 = 32 * 1024;
/// The auxiliary space of the flash: user row, calibration, serial number.
pub const AUX: u32 = 0x0080_0000;
const AUX_SIZE: u32 = 0x1_0000;

/// Interrupt numbers, DS table 11-3.
pub mod irq {
    pub const SYSCTRL: usize = 1;
    pub const WDT: usize = 2;
    pub const RTC: usize = 3;
    pub const EIC: usize = 4;
    pub const NVMCTRL: usize = 5;
    pub const DMAC: usize = 6;
    pub const USB: usize = 7;
    pub const EVSYS: usize = 8;
    pub const SERCOM: usize = 9;
    pub const TIMER: usize = 15;
    pub const ADC: usize = 23;
    pub const DAC: usize = 25;
}

/// One deadline for each source of events.
pub mod due {
    pub const SERIAL: usize = 0;
    pub const RECEIVE: usize = 6;
    pub const TIMER: usize = 12;
    pub const ADC: usize = 18;
    pub const RTC: usize = 19;
    pub const WATCHDOG: usize = 20;
    pub const FLASH: usize = 21;
    pub const DMA: usize = 22;
    pub const USB: usize = 23;
    pub const N: usize = 24;
}

/// Why the chip was reset, as RCAUSE shows it: DS 16.8.14.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cause {
    Power = 0x01,
    Brownout = 0x04,
    Pin = 0x10,
    Watchdog = 0x20,
    Software = 0x40,
}

/// What an access does to the four bytes of a word: value and mask, in their place.
#[derive(Clone, Copy)]
pub struct Lanes {
    pub v: u32,
    pub m: u32,
}

impl Lanes {
    /// The byte, if it is written.
    pub fn byte(self, i: u32) -> Option<u32> {
        (self.m >> (8 * i) & 0xff != 0).then_some(self.v >> (8 * i) & 0xff)
    }
    /// The halfword after the write, if any of it is written.
    pub fn half(self, i: u32, old: u32) -> Option<u32> {
        let m = self.m >> (16 * i) & 0xffff;
        (m != 0).then_some(old & !m & 0xffff | self.v >> (16 * i) & m)
    }
    pub fn over(self, old: u32) -> u32 {
        old & !self.m | self.v
    }
}

pub struct Soc {
    pub mem: Mem,
    pub flash: BankId,
    pub ram: BankId,
    pub aux: BankId,
    /// Cycles of the core's clock.
    pub cycles: Counter,
    /// The cycle in which the core's instruction began; `now` follows when a register is used.
    pub cycle: u64,
    pub now: Ps,
    /// The core has to look up before it goes on.
    pub end: bool,
    due: [Ps; due::N],
    pub next: Ps,
    /// The end of the slice under way.
    pub limit: Ps,
    pub pc: u32,
    irq: u32,
    pub irq_changed: bool,
    pub reset: Option<Cause>,
    pub cause: Cause,
    pub volts: f64,
    pub bod: Bod,
    /// The brown-out detector asks for a reset: it lasts until the supply is above this.
    pub brownout: Option<f64>,
    /// Kept for blocks that only remember what is written.
    pub kept: Vec<u32>,
    pub sleep: u32,
    pub selects: u32,
    pub ahb: u32,
    pub apb: [u32; 3],
    pub clocks: Clocks,
    pub port: Port,
    pub eic: Eic,
    pub events: Events,
    pub nvm: Nvm,
    pub rtc: Rtc,
    pub watchdog: Watchdog,
    pub sercom: [Sercom; SERCOMS],
    pub timer: [Timer; TIMERS],
    pub adc: Adc,
    pub dac: Dac,
    pub dma: Dma,
    pub usb: Usb,
    pub out: Vec<Stamped>,
    pub findings: Vec<Finding>,
    seen: HashSet<(&'static str, u32)>,
    pub stop_pins: u64,
    pub stop_hit: Option<u8>,
    /// Pairs of pins on which SPI may hand over rows of bits, and the rows since the board last
    /// took them.
    pub passing: Vec<BitWires>,
    pub rows: Vec<BitRow>,
}

/// The names of the blocks, by bridge and place. DS figure 9-1 and table 11-1.
fn block(address: u32) -> &'static str {
    const A: [&str; 7] = ["PAC0", "PM", "SYSCTRL", "GCLK", "WDT", "RTC", "EIC"];
    const C: [&str; 21] = [
        "PAC2", "EVSYS", "SERCOM0", "SERCOM1", "SERCOM2", "SERCOM3", "SERCOM4", "SERCOM5", "TCC0", "TCC1", "TCC2",
        "TC3", "TC4", "TC5", "TC6", "TC7", "ADC", "AC", "DAC", "PTC", "I2S",
    ];
    let place = (address >> 10 & 0x3f) as usize;
    let name = match (address >> 24, place) {
        (0x40, _) => A.get(place),
        (0x42, _) => C.get(place),
        (0x41, 0) => Some(&"PAC1"),
        (0x41, 8..=15) => Some(&"DSU"),
        (0x41, 16) => Some(&"NVMCTRL"),
        (0x41, 17) => Some(&"PORT"),
        (0x41, 18) => Some(&"DMAC"),
        (0x41, 20) => Some(&"USB"),
        (0x41, 24) => Some(&"MTB"),
        _ => None,
    };
    name.copied().unwrap_or("nothing")
}

/// Bridge and bit of the block's bus clock in PM.APBxMASK. DS 16.8.8 to 16.8.10.
fn gate(address: u32) -> Option<(usize, u32)> {
    let place = address >> 10 & 0x3f;
    match (address >> 24, place) {
        (0x40, 0..=6) => Some((0, place)),
        (0x41, 0) => Some((1, 0)),
        (0x41, 8..=15) => Some((1, 1)),
        (0x41, 16..=18) => Some((1, place - 14)),
        (0x41, 20) => Some((1, 5)),
        (0x42, 0..=20) => Some((2, place)),
        _ => None,
    }
}

impl Soc {
    pub fn new() -> Soc {
        let mut mem = Mem::new();
        let flash = mem.bank(BankKind::Flash, 0, FLASH_SIZE).expect("the map is free");
        let ram = mem.bank(BankKind::Ram, RAM, RAM_SIZE).expect("the map is free");
        let aux = mem.bank(BankKind::Flash, AUX, AUX_SIZE).expect("the map is free");
        let mut soc = Soc {
            mem,
            flash,
            ram,
            aux,
            cycles: Counter::stopped(),
            cycle: 0,
            now: 0,
            end: false,
            due: [NEVER; due::N],
            next: NEVER,
            limit: 0,
            pc: 0,
            irq: 0,
            irq_changed: true,
            reset: None,
            cause: Cause::Power,
            volts: 3.3,
            bod: Bod::default(),
            brownout: None,
            kept: vec![],
            sleep: 0,
            selects: 0,
            ahb: 0,
            apb: [0; 3],
            clocks: Clocks::default(),
            port: Port::new(),
            eic: Eic::default(),
            events: Events::default(),
            nvm: Nvm::default(),
            rtc: Rtc::default(),
            watchdog: Watchdog::default(),
            sercom: Default::default(),
            timer: Timer::all(),
            adc: Adc::default(),
            dac: Dac::default(),
            dma: Dma::default(),
            usb: Usb::default(),
            out: vec![],
            findings: vec![],
            seen: HashSet::new(),
            stop_pins: 0,
            stop_hit: None,
            passing: vec![],
            rows: vec![],
        };
        for bank in [flash, aux] {
            soc.erase(bank, 0, soc.mem_size(bank));
        }
        soc.calibration();
        soc.restart(Cause::Power);
        soc
    }

    fn mem_size(&self, bank: BankId) -> u32 {
        if bank == self.flash {
            FLASH_SIZE
        } else {
            AUX_SIZE
        }
    }

    pub fn erase(&mut self, bank: BankId, offset: u32, len: u32) {
        let _ = self.mem.poke(bank, offset, &vec![0xff; len as usize]);
    }

    /// Everything a system reset clears. The clocks and the RTC keep going unless the power was
    /// away: DS table 16-1.
    pub fn restart(&mut self, cause: Cause) {
        self.cause = cause;
        self.reset = None;
        self.due = [NEVER; due::N];
        self.next = NEVER;
        self.irq = 0;
        self.irq_changed = true;
        self.kept = vec![0; 3 * 64 * 256];
        self.sleep = 0;
        self.selects = 0;
        self.ahb = 0x7f;
        self.apb = [0x7f, 0x7f, 0x1_0000];
        self.sercom = Default::default();
        self.timer = Timer::all();
        self.adc = Adc::default();
        self.dac = Dac::default();
        self.dma = Dma::default();
        self.eic = Eic::default();
        self.events = Events::default();
        self.nvm = Nvm::default();
        // A brown-out is a reset of the power supply, as far as the clocks see it: DS table 16-1.
        let power = matches!(cause, Cause::Power | Cause::Brownout);
        self.brownout = None;
        self.bod_reset();
        self.clocks_reset(power);
        if power {
            self.rtc = Rtc::default();
        }
        self.port_reset();
        self.usb_reset();
        self.rtc_arm();
        self.watchdog_reset();
    }

    // ---- time --------------------------------------------------------------

    pub fn arm(&mut self, slot: usize, t: Ps) {
        let old = std::mem::replace(&mut self.due[slot], t);
        if t <= self.next {
            self.next = t;
        } else if old == self.next {
            self.next = self.due.iter().copied().min().unwrap_or(NEVER);
        }
        self.end |= t < self.limit;
    }

    pub fn disarm(&mut self, slot: usize) {
        self.arm(slot, NEVER);
    }

    pub fn armed(&self, slot: usize) -> bool {
        self.due[slot] != NEVER
    }

    /// Handles everything due by `t`, each thing at its own time.
    pub fn fire(&mut self, t: Ps) {
        while self.next <= t && self.stop_hit.is_none() {
            let at = self.next;
            let slot = self.due.iter().position(|due| *due == at).unwrap_or(0);
            self.disarm(slot);
            self.now = self.now.max(at);
            match slot {
                0..due::RECEIVE => self.serial_due(slot),
                due::RECEIVE..due::TIMER => self.receive_due(slot - due::RECEIVE),
                due::TIMER..due::ADC => self.timer_due(slot - due::TIMER),
                due::ADC => self.adc_due(),
                due::RTC => self.rtc_due(),
                due::WATCHDOG => self.watchdog_due(),
                due::FLASH => self.flash_due(),
                due::DMA => self.dma_due(),
                _ => self.usb_due(),
            }
        }
        if self.stop_hit.is_none() {
            self.now = self.now.max(t);
        }
    }

    /// The next thing that happens in standby, where only the RTC and the watchdog run.
    pub fn next_asleep(&self) -> Ps {
        self.due[due::RTC].min(self.due[due::WATCHDOG])
    }

    pub fn fire_asleep(&mut self, t: Ps) {
        self.now = self.now.max(t);
        if self.due[due::RTC] == t {
            self.disarm(due::RTC);
            self.rtc_due();
        } else {
            self.disarm(due::WATCHDOG);
            self.watchdog_due();
        }
    }

    /// The other clocks go on after a standby of length `gone`.
    pub fn thaw(&mut self, gone: Ps) {
        for slot in (0..due::N).filter(|slot| !matches!(*slot, due::RTC | due::WATCHDOG)) {
            if self.due[slot] != NEVER {
                self.due[slot] += gone;
            }
        }
        self.next = self.due.iter().copied().min().unwrap_or(NEVER);
        for sercom in &mut self.sercom {
            sercom.line.later(gone);
            sercom.shift.later(gone);
        }
        for timer in &mut self.timer {
            timer.later(gone);
        }
    }

    // ---- what the blocks tell -----------------------------------------------

    pub fn interrupt(&mut self, number: usize, on: bool) {
        let lines = self.irq & !(1 << number) | (on as u32) << number;
        if lines != self.irq {
            self.irq = lines;
            self.irq_changed = true;
            self.end = true;
        }
    }

    pub fn emit(&mut self, pin: u8) {
        if self.stop_pins >> pin & 1 != 0 {
            self.stop_hit = Some(pin);
            self.end = true;
        }
        let pad = self.pad(pin);
        self.out.push(Stamped {
            t: self.now,
            event: Event::Pad { pin, pad },
        });
    }

    /// Reports something once per `key`.
    pub fn find(&mut self, severity: Severity, code: &'static str, key: u32, message: impl FnOnce(&Soc) -> String) {
        if self.seen.insert((code, key)) {
            let mut finding = Finding::new(self.now, severity, code, message(self));
            finding.pc = Some(self.pc);
            self.findings.push(finding);
        }
    }

    pub fn forget(&mut self) {
        self.findings.clear();
        self.seen.clear();
        self.out.clear();
        self.rows.clear();
    }

    pub fn unmodelled(&mut self, address: u32, what: &str) {
        self.find(Severity::Note, "unmodelled-register", address & !3, |_| {
            format!("{} {address:#010x}: {what} (not modelled)", block(address))
        });
    }

    /// A register that is locked while its block is enabled was written.
    pub fn locked(&mut self, address: u32) {
        self.find(Severity::Warning, "enable-protected", address & !3, |_| {
            format!(
                "{} {address:#010x} was written while the block is enabled; the write does nothing (DS 14.3.3)",
                block(address)
            )
        });
    }

    /// The clock a block needs is off, so it never finishes synchronising.
    pub fn clockless(&mut self, address: u32, channel: usize) {
        self.find(Severity::Error, "no-generic-clock", channel as u32, |_| {
            format!(
                "{} is used while its generic clock (GCLK channel {channel}) is off; its SYNCBUSY bit stays set (DS 15.6.3)",
                block(address)
            )
        });
    }

    pub fn rate(&self, channel: usize) -> Rate {
        self.clocks.channel(channel)
    }

    // ---- register access ---------------------------------------------------

    fn gated(&mut self, address: u32, write: bool) -> bool {
        let Some((bridge, bit)) = gate(address) else {
            return false;
        };
        if self.apb[bridge] >> bit & 1 != 0 {
            return false;
        }
        let key = address & !0x3ff | write as u32;
        self.find(Severity::Error, "clock-gated", key, |_| {
            format!(
                "{} is {} while its bus clock is off in PM.APB{}MASK; the access does nothing (DS 16.6.2.6)",
                block(address),
                if write { "written" } else { "read" },
                ["A", "B", "C"][bridge]
            )
        });
        true
    }

    fn keep(&mut self, address: u32) -> &mut u32 {
        let place = ((address >> 24 & 3) << 14 | address >> 2 & 0x3fff) as usize;
        &mut self.kept[place]
    }

    fn word(&mut self, address: u32, m: u32) -> u32 {
        let o = address & 0x3fc;
        let place = address >> 10 & 0x3f;
        match (address >> 24, place) {
            (0x40, 1) => self.pm_read(o),
            (0x40, 2) => self.sysctrl_read(o),
            (0x40, 3) => self.gclk_read(o),
            (0x40, 4) => self.watchdog_read(o),
            (0x40, 5) => self.rtc_read(o),
            (0x40, 6) => self.eic_read(o),
            (0x41, 16) => self.nvm_read(o),
            (0x41, 17) => self.port_read(o),
            (0x41, 18) => self.dma_read(o),
            (0x41, 20) => self.usb_read(o),
            (0x42, 1) => self.events_read(o),
            (0x42, 2..=7) => self.sercom_read(place as usize - 2, o, m),
            (0x42, 8..=13) => self.timer_read(place as usize - 8, o),
            (0x42, 16) => self.adc_read(o, m),
            (0x42, 18) => self.dac_read(o),
            // The device's number: DS 13.13.9, SAMD21G18A, die revision D.
            (0x41, 8..=15) if address & 0x1fff == 0x18 => 0x1001_0305,
            _ => {
                self.unmodelled(address, "read");
                *self.keep(address)
            }
        }
    }

    fn write_word(&mut self, address: u32, w: Lanes) {
        let o = address & 0x3fc;
        let place = address >> 10 & 0x3f;
        match (address >> 24, place) {
            (0x40, 1) => self.pm_write(o, w),
            (0x40, 2) => self.sysctrl_write(o, w),
            (0x40, 3) => self.gclk_write(o, w),
            (0x40, 4) => self.watchdog_write(o, w),
            (0x40, 5) => self.rtc_write(o, w),
            (0x40, 6) => self.eic_write(o, w),
            (0x41, 16) => self.nvm_write(o, w),
            (0x41, 17) => self.port_write(o, w),
            (0x41, 18) => self.dma_write(o, w),
            (0x41, 20) => self.usb_write(o, w),
            (0x42, 1) => self.events_write(o, w),
            (0x42, 2..=7) => self.sercom_write(place as usize - 2, o, w),
            (0x42, 8..=13) => self.timer_write(place as usize - 8, o, w),
            (0x42, 16) => self.adc_write(o, w),
            (0x42, 18) => self.dac_write(o, w),
            _ => {
                self.unmodelled(address, "written");
                let kept = self.keep(address);
                *kept = w.over(*kept);
            }
        }
    }

    fn registers(address: u32) -> bool {
        (0x40..0x43).contains(&(address >> 24)) && address & 0xff_ffff < 0x1_0000
    }

    pub fn io_read(&mut self, address: u32, size: u32) -> Option<u32> {
        // The processor's own port to the pins: DS 23.5.10.
        let address = if address >> 9 == 0x6000_0000 >> 9 {
            address & 0x1ff | 0x4100_4400
        } else {
            address
        };
        if !Self::registers(address) || address % size != 0 {
            return None;
        }
        if self.gated(address, false) {
            return Some(0);
        }
        let shift = 8 * (address & 3);
        let m = (!0 >> (32 - 8 * size)) << shift;
        Some((self.word(address & !3, m) & m) >> shift)
    }

    pub fn io_write(&mut self, address: u32, size: u32, value: u32) -> bool {
        let address = if address >> 9 == 0x6000_0000 >> 9 {
            address & 0x1ff | 0x4100_4400
        } else {
            address
        };
        if address < FLASH_SIZE || address >> 16 == AUX >> 16 {
            return self.flash_store(address, size, value);
        }
        if !Self::registers(address) || address % size != 0 {
            return false;
        }
        if !self.gated(address, true) {
            let shift = 8 * (address & 3);
            let m = (!0 >> (32 - 8 * size)) << shift;
            self.write_word(
                address & !3,
                Lanes {
                    v: value << shift & m,
                    m,
                },
            );
        }
        true
    }

    fn meet(&mut self) {
        self.now = self.now.max(self.cycles.time(self.cycle));
    }

    // ---- power manager -------------------------------------------------------

    fn pm_read(&self, o: u32) -> u32 {
        match o {
            0x00 => self.sleep << 8,
            0x08 => self.selects,
            0x14 => self.ahb,
            0x18..=0x20 => self.apb[(o as usize - 0x18) / 4],
            // The clocks are always ready.
            0x34 => 1 << 16,
            0x38 => self.cause as u32,
            _ => 0,
        }
    }

    fn pm_write(&mut self, o: u32, w: Lanes) {
        match o {
            0x00 => self.sleep = w.byte(1).map_or(self.sleep, |v| v & 3),
            0x08 => {
                self.selects = w.over(self.selects) & 0x0707_0707;
                self.clocks_changed();
            }
            0x14 => self.ahb = w.over(self.ahb) & 0x7f,
            0x18..=0x20 => {
                let mask = [0x7f, 0x7f, 0x1f_ffff][(o as usize - 0x18) / 4];
                let apb = &mut self.apb[(o as usize - 0x18) / 4];
                *apb = w.over(*apb) & mask;
            }
            _ => {}
        }
    }
}

impl silicon::core::Bus for Soc {
    fn read(&mut self, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        match self.mem.read(address, size) {
            Ok(value) => {
                let wait = if address < FLASH_SIZE {
                    self.flash_wait(address)
                } else {
                    0
                };
                Ok((value, wait))
            }
            Err(Fault::Unmapped) => {
                self.meet();
                // One cycle for the bridge, none for the processor's own port.
                let wait = (address >> 28 != 6) as u32;
                self.io_read(address, size).map(|v| (v, wait)).ok_or(Fault::Unmapped)
            }
            Err(fault) => Err(fault),
        }
    }

    fn write(&mut self, address: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if self.mem.write(address, size, value).is_ok() {
            return Ok(0);
        }
        self.meet();
        if self.io_write(address, size, value) {
            Ok((address >> 28 != 6) as u32)
        } else {
            Err(Fault::Unmapped)
        }
    }

    fn fetch(&mut self, address: u32) -> Result<(u16, u32), Fault> {
        let value = self.mem.read(address, 2)? as u16;
        let wait = if address < FLASH_SIZE {
            self.flash_wait(address)
        } else {
            0
        };
        Ok((value, wait))
    }

    fn interrupts(&mut self) -> Option<u128> {
        std::mem::take(&mut self.irq_changed).then_some(self.irq as u128)
    }
}
