//! Everything on the chip except the core: register dispatch, deadlines,
//! interrupt lines, events and findings. The peripherals are `impl Bus` blocks
//! in their own files, because on a microcontroller each of them touches the
//! pins, the DMA and each other.
//!
//! Time. Whatever hangs on the bus clocks is counted in HCLK cycles (`now`),
//! which is also the core's cycle count; bus clocks are whole fractions of it.
//! Oscillators, watchdogs, the RTC and the outside world use picoseconds.

use crate::adc::{Adc, AdcCommon};
use crate::base::{BankId, Clock, Deadlines, Drive, Mem, Pin, ResetCause};
use crate::can::Can;
use crate::dac::Dac;
use crate::data::Data;
use crate::dma::Dma;
use crate::exti::Exti;
use crate::flash::Flash;
use crate::gpio::{Gpio, PINS};
use crate::i2c::I2c;
use crate::misc::{Crc, Dbg, Rng};
use crate::otg::Otg;
use crate::part::{DevInfo, Dom, Kind, Part};
use crate::pwr::{Bkp, Iwdg, Pwr, Wwdg};
use crate::rcc::Rcc;
use crate::regs::*;
use crate::rtc::Rtc;
use crate::spi::Spi;
use crate::tim::Tim;
use crate::usart::Usart;
use crate::usb::Usb;
use silicon::chip::{BitRow, BitWires, Finding, Severity};
use silicon::mem::Fault;
use silicon::time::Ps;
use silicon::time::NEVER;
use silicon::usb_host::Host;
use std::collections::HashSet;

/// Deadlines in HCLK cycles.
pub mod cd {
    pub const TIM: usize = 0;
    pub const UTX: usize = 16;
    pub const SPI: usize = 24;
    pub const I2C: usize = 30;
    pub const ADC: usize = 34;
    pub const DMA: usize = 37;
    pub const WWDG: usize = 39;
    pub const FLASH: usize = 40;
    pub const N: usize = 41;
}
/// Deadlines in picoseconds.
pub mod td {
    pub const CLOCKS: usize = 0;
    pub const URX: usize = 8;
    pub const INPUT: usize = 16;
    pub const IWDG: usize = 17;
    pub const RTC: usize = 18;
    pub const USB: usize = 21;
    pub const RNG: usize = 22;
    pub const CAN: usize = 23;
    pub const N: usize = 25;
}

/// Bank numbers in the order `Bus::memory` creates them.
#[derive(Clone, Copy)]
pub struct Banks {
    pub flash: BankId,
    pub sram: BankId,
    /// The core coupled memory of the parts that have it.
    pub ccm: Option<BankId>,
    pub sys: BankId,
    pub option: BankId,
}

#[derive(Clone, Copy)]
pub struct Slot {
    pub info: DevInfo,
    pub base: u32,
    /// Position among the devices of its kind.
    pub i: usize,
}

/// What the chip has to do that a register write cannot do by itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ask {
    Reset(ResetCause),
    /// Clock security system: non-maskable interrupt.
    Nmi,
    /// Change what is visible at address 0. Done outside the slice, because it
    /// drops decoded code.
    Remap(u32),
}

pub struct Bus {
    pub part: &'static Part,
    pub d: &'static Data,
    pub banks: Banks,

    /// HCLK. Runs at 0 Hz in stop mode.
    pub clk: Clock,
    /// Cycle at which the current access or deadline happens.
    pub now: u64,
    /// Time in stop mode, where cycles stand still.
    pub stopped: Option<Ps>,
    pub cd: Deadlines<{ cd::N }>,
    pub td: Deadlines<{ td::N }>,
    /// `clk.cycles_ceil(td.next())`, remembered together with its argument.
    td_cyc: (Ps, u64),
    /// Where the running slice ends.
    pub limit: u64,
    pub end: bool,

    pub irq: [u32; 3],
    /// Who holds each line; some vectors are shared.
    irq_src: [u32; 96],
    pub irq_changed: bool,
    /// Level of the event output to the core (WFE wake-up without interrupt).
    pub event: bool,
    pub asks: Vec<Ask>,

    /// Pads that changed, and what the program sent over USB.
    pub out: Vec<(Ps, Pin, Drive)>,
    pub stop_pins: u128,
    pub stop_hit: Option<Pin>,
    /// Pairs of pins on which SPI may hand over rows of bits, and the rows since the board last
    /// took them.
    pub passing: Vec<BitWires>,
    pub rows: Vec<BitRow>,

    pub findings: Vec<Finding>,
    seen: HashSet<(&'static str, u32)>,
    /// Where the program is, for findings.
    pub pc: u32,

    pub slots: Vec<Slot>,
    /// Slot index + 1 per 256 bytes of 0x4000_0000..0x4008_0000.
    map: Box<[u8; 2048]>,
    /// Bit per slot: clocked and out of reset.
    pub on: u128,
    /// Bit per kind-of-access that has raised a gate finding already.
    gate_said: [u128; 2],

    pub gpio: Gpio,
    pub exti: Exti,
    pub rcc: Rcc,
    pub flash: Flash,
    pub pwr: Pwr,
    pub bkp: Bkp,
    pub rtc: Rtc,
    pub iwdg: Iwdg,
    pub wwdg: Wwdg,
    pub crc: Crc,
    pub rng: Rng,
    pub dbg: Dbg,
    pub tim: Vec<Tim>,
    pub usart: Vec<Usart>,
    pub spi: Vec<Spi>,
    pub i2c: Vec<I2c>,
    pub can: Vec<Can>,
    pub adc: Vec<Adc>,
    pub adcc: AdcCommon,
    pub dac: Dac,
    pub dma: Vec<Dma>,
    pub usb: Usb,
    pub otg: Otg,
    pub host: Host,

    /// DMA request lines that are high, and those some enabled stream serves.
    pub dreq: u128,
    pub dma_mask: u128,
    /// Supply voltages: VDD, VDDA, VBAT.
    pub volts: [f32; 3],
    /// Voltage on each pin, and the die temperature.
    pub analog: [f32; PINS],
    pub temp: f32,
    /// Time spent with each activity, for `Chip::current`.
    pub power: crate::power::Meter,
}

/// Fields of a register: `fld(v, MASK)` extracts, `put(MASK, x)` places.
#[inline]
pub fn fld(v: u32, mask: u32) -> u32 {
    (v & mask) >> mask.trailing_zeros()
}

impl Bus {
    /// Memory map of a part: flash, RAM, system memory and option bytes.
    pub fn memory(part: &'static Part) -> (Mem, Banks) {
        let mut mem = Mem::default();
        let flash = mem.bank(part.flash);
        mem.fill(flash, 0, part.flash, 0xff);
        let sram = mem.bank(part.sram);
        let ccm = (part.ccm != 0).then(|| mem.bank(part.ccm));
        let (sa, sl) = part.sysmem;
        let sys = mem.bank(sl);
        mem.fill(sys, 0, sl, 0xff);
        mem.map(0x0800_0000, flash, part.flash, false);
        mem.map(0x2000_0000, sram, part.sram, true);
        if let Some(b) = ccm {
            mem.map(0x1000_0000, b, part.ccm, true);
        }
        mem.map(sa, sys, sl, false);
        let option = if part.f4() {
            let ob = mem.bank(0x10);
            mem.fill(ob, 0, 0x10, 0xff);
            mem.map(0x1fff_c000, ob, 0x10, false);
            // One-time programmable area, then factory data: calibration
            // values (3.3 V, 30 and 110 degrees), unique id, flash size.
            let otp = mem.bank(0x400);
            mem.fill(otp, 0, 0x210, 0xff);
            mem.map(0x1fff_7800, otp, 0x400, false);
            let h = |v: u16| v.to_le_bytes();
            mem.poke(otp, 0x22a, &h(1502));
            mem.poke(otp, 0x22c, &h(959));
            mem.poke(otp, 0x22e, &h(1207));
            mem.poke(otp, 0x210, b"\x2a\x00\x3b\x00\x0c\x51FLTLN ");
            mem.poke(otp, 0x222, &h((part.flash / 1024) as u16));
            ob
        } else {
            let ob = mem.bank(0x10);
            // RDP = 0xA5 (unprotected) and the user bytes with their complements.
            mem.fill(ob, 0, 0x10, 0xff);
            mem.poke(ob, 0, &[0xa5, 0x5a]);
            mem.map(0x1fff_f800, ob, 0x10, false);
            // Factory data at the end of system memory (RM0008 section 30).
            let off = 0x1fff_f7e0 - sa;
            mem.poke(sys, off, &((part.flash / 1024) as u16).to_le_bytes());
            mem.poke(sys, off + 8, b"\x31\xff\x6d\x06FLTLN4C3");
            ob
        };
        (
            mem,
            Banks {
                flash,
                sram,
                ccm,
                sys,
                option,
            },
        )
    }

    pub fn new(part: &'static Part, banks: Banks) -> Bus {
        let d = part.data();
        let mut slots: Vec<Slot> = vec![];
        let mut map = Box::new([0u8; 2048]);
        let mut count = std::collections::HashMap::new();
        for info in part.devs {
            let Some(base) = d.base(info.block) else { continue };
            let i = count.entry(format!("{:?}", info.kind)).or_insert(0usize);
            slots.push(Slot {
                info: *info,
                base,
                i: *i,
            });
            *i += 1;
            let len = match info.kind {
                Kind::Adc | Kind::AdcCommon if part.f4() => 0x100,
                _ => 0x400,
            };
            // Blocks on AHB2 (0x5005_0000 up) are found by search.
            if base < 0x4008_0000 {
                for k in 0..len >> 8 {
                    map[((base - 0x4000_0000) >> 8) as usize + k] = slots.len() as u8;
                }
            }
            // Packet memory of the F1's USB belongs to the USB block.
            if info.kind == Kind::Usb {
                slots.push(Slot {
                    info: DevInfo {
                        block: "USB_PMA",
                        kind: Kind::UsbPma,
                        ..*info
                    },
                    base: base + 0x400,
                    i: 0,
                });
                for k in 0..4 {
                    map[((base + 0x400 - 0x4000_0000) >> 8) as usize + k] = slots.len() as u8;
                }
            }
        }
        let of = |k: Kind| slots.iter().filter(move |s| s.info.kind == k).map(|s| s.info.n);
        let mut b = Bus {
            part,
            d,
            banks,
            clk: Clock::new(if part.f4() { 16_000_000 } else { 8_000_000 }),
            now: 0,
            stopped: None,
            cd: Deadlines::default(),
            td: Deadlines::default(),
            td_cyc: (0, 0),
            limit: 0,
            end: false,
            irq: [0; 3],
            irq_src: [0; 96],
            irq_changed: false,
            event: false,
            asks: vec![],
            out: vec![],
            stop_pins: 0,
            stop_hit: None,
            passing: vec![],
            rows: vec![],
            findings: vec![],
            seen: HashSet::new(),
            pc: 0,
            on: 0,
            gate_said: [0; 2],
            gpio: Gpio::new(part),
            exti: Exti::new(d),
            rcc: Rcc::new(part),
            flash: Flash::new(part),
            pwr: Pwr::default(),
            bkp: Bkp::default(),
            rtc: Rtc::new(part),
            iwdg: Iwdg::default(),
            wwdg: Wwdg::default(),
            crc: Crc::default(),
            rng: Rng::default(),
            dbg: Dbg::default(),
            tim: of(Kind::Tim).map(|n| Tim::new(n, part)).collect(),
            usart: of(Kind::Usart).map(|n| Usart::new(n, d)).collect(),
            spi: of(Kind::Spi).map(|n| Spi::new(n, d)).collect(),
            i2c: of(Kind::I2c).map(|n| I2c::new(n, d)).collect(),
            can: of(Kind::Can).map(|n| Can::new(n, part, d)).collect(),
            adc: of(Kind::Adc).map(|n| Adc::new(n, d)).collect(),
            adcc: AdcCommon::default(),
            dac: Dac::new(d),
            dma: of(Kind::Dma).map(|n| Dma::new(n, part)).collect(),
            usb: Usb::new(d),
            otg: Otg::new(d),
            host: Host::default(),
            slots,
            map,
            dreq: 0,
            dma_mask: 0,
            volts: [3.3; 3],
            analog: [0.0; PINS],
            temp: 25.0,
            power: Default::default(),
        };
        b.system_reset(true, true);
        b
    }

    /// Everything a system reset clears. The backup domain, the independent
    /// watchdog's option setting and DBGMCU survive; `power` also resets the
    /// latter, and `backup` the backup domain.
    pub fn system_reset(&mut self, power: bool, backup: bool) {
        let t = self.ps();
        self.stopped = None;
        self.irq = [0; 3];
        self.irq_src = [0; 96];
        self.irq_changed = true;
        self.dreq = 0;
        self.dma_mask = 0;
        self.gate_said = [0; 2];
        for i in 0..self.slots.len() {
            let k = self.slots[i].info.kind;
            if !matches!(k, Kind::Rcc | Kind::Rtc | Kind::Bkp | Kind::Dbg | Kind::Pwr) {
                self.dev_reset(i);
            }
        }
        self.usb_reset_block();
        self.otg_reset_block();
        self.pwr_reset(power);
        self.rcc_reset(power, t);
        if power {
            self.dbg = Dbg::default();
        }
        if backup {
            self.backup_reset();
        }
        self.rtc_clock();
        self.adcc = AdcCommon::default();
        self.gates();
    }

    /// Return one peripheral to its reset state.
    pub fn dev_reset(&mut self, slot: usize) {
        let Slot { info, i, .. } = self.slots[slot];
        match info.kind {
            Kind::Tim => self.tim_reset(i),
            Kind::Usart => self.usart_reset(i),
            Kind::Spi => self.spi_reset(i),
            Kind::I2c => self.i2c_reset(i),
            Kind::Can => self.can_reset(i),
            Kind::Adc => self.adc_reset(i),
            Kind::AdcCommon => self.adcc = AdcCommon::default(),
            Kind::Dac => self.dac_reset(),
            Kind::Dma => self.dma_reset(i),
            Kind::Gpio => self.gpio_reset(info.n as usize),
            Kind::Afio => self.afio_reset(),
            Kind::Syscfg => self.syscfg_reset(),
            Kind::Exti => self.exti_reset(),
            Kind::Flash => self.flash_reset(),
            Kind::Crc => self.crc = Crc::default(),
            Kind::Pwr => self.pwr_reset(false),
            Kind::Iwdg => self.iwdg_reset(),
            Kind::Wwdg => self.wwdg_reset(),
            Kind::Rng => self.rng_reset(),
            Kind::Usb => self.usb_reset_block(),
            Kind::Otg => self.otg_reset_block(),
            Kind::Bkp | Kind::Rtc | Kind::Rcc | Kind::Dbg | Kind::UsbPma | Kind::None => {}
        }
    }

    // ---- time --------------------------------------------------------------

    /// Board time of `now`.
    #[inline]
    pub fn ps(&self) -> Ps {
        self.stopped.unwrap_or_else(|| self.clk.ps(self.now))
    }
    /// Length of `n` cycles.
    #[inline]
    pub fn len(&self, n: u64) -> Ps {
        let hz = self.clk.hz().max(1);
        ((n as u128 * silicon::time::SEC as u128 + hz as u128 / 2) / hz as u128) as u64
    }

    #[inline]
    pub fn arm(&mut self, slot: usize, cyc: u64) {
        let cyc = cyc.max(self.now);
        self.cd.set(slot, cyc);
        if cyc < self.limit {
            self.end = true;
        }
    }
    #[inline]
    pub fn disarm(&mut self, slot: usize) {
        if self.cd.get(slot) != NEVER {
            self.cd.clear(slot);
        }
    }
    pub fn arm_ps(&mut self, slot: usize, t: Ps) {
        self.td.set(slot, t);
        if self.td_cycle() < self.limit {
            self.end = true;
        }
    }
    pub fn disarm_ps(&mut self, slot: usize) {
        self.td.clear(slot);
    }

    /// Cycle by which the next picosecond deadline is due.
    pub fn td_cycle(&mut self) -> u64 {
        let t = self.td.next();
        if t != self.td_cyc.0 {
            self.td_cyc = (t, self.clk.cycles_ceil(t));
        }
        self.td_cyc.1
    }

    /// Change HCLK. Deadlines in cycles stretch with the clock, as the
    /// hardware they stand for does.
    pub fn set_hclk(&mut self, hz: u64) {
        if hz != self.clk.hz() {
            let t = self.ps();
            self.clk.retune(hz, t);
            self.td_cyc.0 = NEVER - 1;
            self.end = true;
        }
    }

    /// Deliver every deadline due at or before cycle `upto`, in time order.
    /// `now` is the exact time of each while it is handled.
    pub fn fire(&mut self, mem: &mut Mem, upto: u64) {
        loop {
            // The board has to see a pad it waits for before anything else happens.
            if self.stop_hit.is_some() {
                return;
            }
            let (c, t) = (self.cd.next(), self.td_cycle());
            if c.min(t) > upto {
                break;
            }
            if c <= t {
                let (i, c) = self.cd.pop(c).unwrap();
                self.now = self.now.max(c);
                self.fire_cycle(mem, i);
            } else {
                let (i, at) = self.td.pop(self.td.next()).unwrap();
                self.now = self.now.max(t);
                self.fire_time(i, at);
            }
            self.dma_poll(mem);
        }
        self.now = self.now.max(upto);
    }

    fn fire_cycle(&mut self, mem: &mut Mem, i: usize) {
        match i {
            cd::TIM..cd::UTX => self.tim_due(i - cd::TIM),
            cd::UTX..cd::SPI => self.usart_tx_due(i - cd::UTX),
            cd::SPI..cd::I2C => self.spi_due(i - cd::SPI),
            cd::I2C..cd::ADC => self.i2c_due(i - cd::I2C),
            cd::ADC..cd::DMA => self.adc_due(i - cd::ADC),
            cd::DMA..cd::WWDG => self.dma_due(mem, i - cd::DMA),
            cd::WWDG => self.wwdg_due(),
            cd::FLASH => self.flash_due(mem),
            _ => {}
        }
    }

    pub fn fire_time(&mut self, i: usize, t: Ps) {
        match i {
            td::CLOCKS..td::URX => self.rcc_ready(i - td::CLOCKS),
            td::URX..td::INPUT => self.usart_rx_due(i - td::URX, t),
            td::INPUT => self.input_due(t),
            td::IWDG => self.iwdg_due(),
            td::RTC..td::USB => self.rtc_due(i - td::RTC, t),
            td::USB => self.usb_host_due(t),
            td::RNG => self.rng_due(t),
            td::CAN..td::N => self.can_due(i - td::CAN, t),
            _ => {}
        }
    }

    // ---- outputs -----------------------------------------------------------

    /// The pad drives something else from now on.
    pub fn emit(&mut self, pin: Pin) {
        if 1u128.checked_shl(pin as u32).unwrap_or(0) & self.stop_pins != 0 {
            self.stop_hit = Some(pin);
            self.end = true;
        }
        self.out.push((self.ps(), pin, self.gpio.pad(pin)));
    }

    /// Start with a clean slate for a new program.
    pub fn forget(&mut self) {
        self.findings.clear();
        self.seen.clear();
        self.out.clear();
        self.rows.clear();
    }

    #[inline]
    pub fn set_irq(&mut self, n: usize, on: bool) {
        self.set_irq_from(n, 0, on);
    }
    /// Drive interrupt `n` on behalf of source `src`; the line is their OR.
    pub fn set_irq_from(&mut self, n: usize, src: u32, on: bool) {
        let s = &mut self.irq_src[n];
        *s = *s & !(1 << src) | (on as u32) << src;
        let on = *s != 0;
        let (w, b) = (n >> 5, 1u32 << (n & 31));
        if (self.irq[w] & b != 0) != on {
            self.irq[w] ^= b;
            self.irq_changed = true;
            self.end = true;
        }
    }

    pub fn ask(&mut self, a: Ask) {
        if !self.asks.contains(&a) {
            self.asks.push(a);
        }
        self.end = true;
    }

    /// Report something once per `key`.
    pub fn find(
        &mut self,
        severity: Severity,
        code: &'static str,
        key: u32,
        rule: &'static str,
        detail: impl FnOnce(&Bus) -> String,
    ) {
        if self.seen.insert((code, key)) {
            let message = format!("{} ({rule})", detail(self));
            let mut finding = Finding::new(self.ps(), severity, code, message);
            finding.pc = Some(self.pc);
            self.findings.push(finding);
        }
    }

    pub fn reg_name(&self, addr: u32) -> String {
        match self.d.regs.get(&addr) {
            Some(r) => format!("{}_{}", r.block, r.name),
            None => format!("{addr:#010x}"),
        }
    }

    pub fn unmodelled(&mut self, addr: u32, write: Option<u32>) {
        self.find(
            Severity::Note,
            "unmodelled-register",
            addr,
            "not modelled",
            |b| match write {
                Some(v) => format!("write of {v:#x} to {} has no effect in this model", b.reg_name(addr)),
                None => format!("read of {}, which this model does not implement", b.reg_name(addr)),
            },
        );
    }

    // ---- register access ---------------------------------------------------

    fn slot(&self, addr: u32) -> Option<usize> {
        match addr {
            0x4000_0000..=0x4007_ffff => (self.map[((addr - 0x4000_0000) >> 8) as usize] as usize).checked_sub(1),
            0x5005_0000..=0x5006_ffff => self.slots.iter().position(|s| addr & !0x3ff == s.base),
            _ => None,
        }
    }

    /// Accesses to a peripheral that is gated or in reset are lost. Vendor
    /// libraries switch such peripherals off once more or clear a bit in them,
    /// which hurts nobody; a value that gets lost does.
    fn gated(&mut self, s: usize, addr: u32, write: Option<u32>) {
        let lost = write.is_some_and(|v| v != 0);
        if self.gate_said[lost as usize] >> s & 1 == 0 {
            self.gate_said[lost as usize] |= 1 << s;
            let what = if lost { "clock-gated-write" } else { "clock-gated-read" };
            let sev = if lost { Severity::Error } else { Severity::Note };
            self.find(
                sev,
                what,
                addr & !0xff,
                "RM0008 7.3.7 / RM0090 7.3.10: registers of an unclocked peripheral are not accessible",
                |b| {
                    let n = b.slots[s].info.block;
                    let act = if write.is_some() { "written" } else { "read" };
                    format!(
                        "{} was {act} while the clock of {n} is off or it is held in reset; the access does nothing",
                        b.reg_name(addr & !3)
                    )
                },
            );
        }
    }

    /// Aligned 32-bit register read. `None`: bus error.
    pub fn reg_read(&mut self, addr: u32) -> Option<u32> {
        let Some(s) = self.slot(addr) else {
            return self.odd_read(addr);
        };
        let Slot { info, base, i } = self.slots[s];
        let off = addr - base;
        if self.on >> s & 1 == 0 {
            self.gated(s, addr, None);
            return Some(0);
        }
        let v = match info.kind {
            Kind::Gpio => self.gpio_read(info.n as usize, off),
            Kind::Tim => self.tim_read(i, off),
            Kind::Usart => self.usart_read(i, off),
            Kind::Spi => self.spi_read(i, off),
            Kind::I2c => self.i2c_read(i, off),
            Kind::Can => self.can_read(i, off),
            Kind::Adc => self.adc_read(i, off),
            Kind::AdcCommon => self.adcc_read(off),
            Kind::Dac => self.dac_read(off),
            Kind::Dma => self.dma_read(i, off),
            Kind::Rcc => self.rcc_read(off),
            Kind::Flash => self.flash_read(off),
            Kind::Afio => self.afio_read(off),
            Kind::Syscfg => self.syscfg_read(off),
            Kind::Exti => self.exti_read(off),
            Kind::Crc => self.crc_read(off),
            Kind::Pwr => self.pwr_read(off),
            Kind::Bkp => self.bkp_read(off),
            Kind::Rtc => self.rtc_read(off),
            Kind::Iwdg => self.iwdg_read(off),
            Kind::Wwdg => self.wwdg_read(off),
            Kind::Rng => self.rng_read(off),
            Kind::Usb => self.usb_read(off),
            Kind::UsbPma => self.pma_read(off),
            Kind::None | Kind::Otg | Kind::Dbg => None,
        };
        Some(v.unwrap_or_else(|| {
            self.unmodelled(addr, None);
            self.d.regs.get(&addr).map_or(0, |r| r.reset)
        }))
    }

    /// Aligned 32-bit register write. `lanes` marks the bytes the access
    /// carried. `false`: bus error.
    pub fn reg_write(&mut self, addr: u32, v: u32, lanes: u32) -> bool {
        let Some(s) = self.slot(addr) else {
            return self.odd_write(addr, v, lanes);
        };
        let Slot { info, base, i } = self.slots[s];
        let off = addr - base;
        if self.on >> s & 1 == 0 {
            self.gated(s, addr, Some(v));
            return true;
        }
        let known = match info.kind {
            Kind::Gpio => self.gpio_write(info.n as usize, off, v, lanes),
            Kind::Tim => self.tim_write(i, off, v),
            Kind::Usart => self.usart_write(i, off, v),
            Kind::Spi => self.spi_write(i, off, v),
            Kind::I2c => self.i2c_write(i, off, v),
            Kind::Can => self.can_write(i, off, v),
            Kind::Adc => self.adc_write(i, off, v),
            Kind::AdcCommon => self.adcc_write(off, v),
            Kind::Dac => self.dac_write(off, v),
            Kind::Dma => self.dma_write(i, off, v, lanes),
            Kind::Rcc => self.rcc_write(off, v, lanes),
            Kind::Flash => self.flash_write(off, v),
            Kind::Afio => self.afio_write(off, v),
            Kind::Syscfg => self.syscfg_write(off, v),
            Kind::Exti => self.exti_write(off, v),
            Kind::Crc => self.crc_write(off, v),
            Kind::Pwr => self.pwr_write(off, v),
            Kind::Bkp => self.bkp_write(off, v),
            Kind::Rtc => self.rtc_write(off, v),
            Kind::Iwdg => self.iwdg_write(off, v),
            Kind::Wwdg => self.wwdg_write(off, v),
            Kind::Rng => self.rng_write(off, v),
            Kind::Usb => self.usb_write(off, v),
            Kind::UsbPma => self.pma_write(off, v),
            Kind::None | Kind::Otg | Kind::Dbg => false,
        };
        if !known {
            self.unmodelled(addr, Some(v));
        }
        true
    }

    /// Addresses outside the 1 KiB peripheral grid.
    fn odd_read(&mut self, addr: u32) -> Option<u32> {
        match addr {
            0x5000_0000..=0x5003_ffff if self.part.f4() => self.otg_read(addr & 0x3_ffff),
            0xe004_2000..=0xe004_2fff => Some(self.dbg_read(addr & 0xfff)),
            0x4002_4000..=0x4002_4fff if self.bkpsram() => {
                let o = (addr & 0xffc) as usize;
                Some(u32::from_le_bytes(self.rtc.ram[o..o + 4].try_into().unwrap()))
            }
            // The APB bridges answer with zero in their holes; the AHB raises
            // a bus error (RM0008 3.4).
            0x4000_0000..=0x4001_7fff => {
                self.unmodelled(addr, None);
                Some(0)
            }
            _ => None,
        }
    }
    /// Backup SRAM is there and clocked.
    fn bkpsram(&self) -> bool {
        self.part.f4() && self.part.max_hclk > 100_000_000 && self.rcc.enr[0] & RCC_AHB1ENR_BKPSRAMEN != 0
    }
    fn odd_write(&mut self, addr: u32, v: u32, lanes: u32) -> bool {
        match addr {
            0x4002_4000..=0x4002_4fff if self.bkpsram() => {
                if self.pwr_backup_open() {
                    let o = (addr & 0xffc) as usize;
                    for k in 0..4 {
                        if lanes >> (8 * k) & 1 != 0 {
                            self.rtc.ram[o + k] = v.to_le_bytes()[k];
                        }
                    }
                }
                true
            }
            0x5000_0000..=0x5003_ffff if self.part.f4() => {
                self.otg_write(addr & 0x3_ffff, v);
                true
            }
            0xe004_2000..=0xe004_2fff => {
                self.dbg_write(addr & 0xfff, v);
                true
            }
            0x4000_0000..=0x4001_7fff => {
                self.unmodelled(addr, Some(v));
                true
            }
            _ => false,
        }
    }

    /// Read of any size, as the core and the DMA see it.
    pub fn io_read(&mut self, addr: u32, size: u32) -> Option<u32> {
        let sh = 8 * (addr & 3);
        let v = self.reg_read(addr & !3)? >> sh;
        Some(match size {
            1 => v & 0xff,
            2 => v & 0xffff,
            _ => v,
        })
    }

    pub fn io_write(&mut self, addr: u32, size: u32, v: u32) -> bool {
        if size == 4 {
            return self.reg_write(addr & !3, v, !0);
        }
        let sh = 8 * (addr & 3);
        let m = if size == 1 { 0xff } else { 0xffff };
        // The bus repeats a narrow value across the word. APB registers have
        // no byte lanes and take all of it; AHB ones honour the lanes.
        let v = if size == 1 {
            (v & 0xff) * 0x0101_0101
        } else {
            (v & 0xffff) * 0x1_0001
        };
        self.reg_write(addr & !3, v, m << sh)
    }
}

impl Bus {
    /// The bus write path for the core and for tests.
    pub fn store(&mut self, mem: &mut Mem, addr: u32, size: u32, v: u32) -> bool {
        if let Some((b, off, _)) = mem.resolve(addr) {
            // Only flash and other read-only memory gets here.
            return self.flash_program(mem, b, off, addr, size, v);
        }
        let ok = self.io_write(addr, size, v);
        self.dma_poll(mem);
        ok
    }
    /// Apply `f` with the clock gates recomputed afterwards.
    pub fn gates(&mut self) {
        let mut on = 0;
        for (i, s) in self.slots.iter().enumerate() {
            let k = match s.info.dom {
                Dom::Ahb1 => 0,
                Dom::Ahb2 => 1,
                Dom::Ahb3 => 2,
                Dom::Apb1 => 3,
                Dom::Apb2 => 4,
            };
            let clocked = s.info.en == 0 || self.rcc.enr[k] & s.info.en != 0;
            let reset = self.rcc.rstr[k] & s.info.rst != 0;
            on |= ((clocked && !reset) as u128) << i;
        }
        self.gate_said = self.gate_said.map(|g| g & !on);
        self.on = on;
    }
    pub fn is_on(&self, kind: Kind, i: usize) -> bool {
        self.slots
            .iter()
            .position(|s| s.info.kind == kind && s.i == i)
            .is_some_and(|s| self.on >> s & 1 != 0)
    }
}

/// What the core sees: memory and registers.
pub struct Port<'a> {
    pub bus: &'a mut Bus,
    pub mem: &'a mut Mem,
}

impl silicon::core::Bus for Port<'_> {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        if let Some(value) = self.mem.read(addr, size) {
            return Ok((value, 0));
        }
        let was = self.bus.dreq;
        let value = self.bus.io_read(addr, size).ok_or(Fault::Unmapped)?;
        // Reading may raise a DMA request too (I2C, by clearing ADDR).
        if self.bus.dreq & !was & self.bus.dma_mask != 0 {
            for i in 0..self.bus.dma.len() {
                self.bus.arm(cd::DMA + i, self.bus.now);
            }
            self.bus.end = true;
        }
        Ok((value, 0))
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if self.mem.write(addr, size, value).is_some() || self.bus.store(self.mem, addr, size, value) {
            Ok(0)
        } else {
            Err(Fault::Unmapped)
        }
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        // Core-coupled memory hangs on the data bus only.
        let ccm = self.bus.part.ccm != 0 && addr >> 16 == 0x1000;
        match self.mem.read(addr, 2) {
            Some(value) if !ccm => Ok((value as u16, 0)),
            _ => Err(Fault::Unmapped),
        }
    }

    fn interrupts(&mut self) -> Option<u128> {
        std::mem::take(&mut self.bus.irq_changed)
            .then(|| (0..3).fold(0, |lines, w| lines | (self.bus.irq[w] as u128) << (32 * w)))
    }
}
