//! Everything in the chip but the processors: memory, the address map, what the blocks share.

use crate::adc::Adc;
use crate::block::{combine, Values, SPAN};
use crate::clocks::Clocks;
use crate::dma::Dma;
use crate::flash::Flash;
use crate::i2c::I2c;
use crate::pins::Pins;
use crate::pio::Pio;
use crate::pwm::{Slice, SLICES};
use crate::registers::{i2c0, id, sio, uart0, vreg_and_chip_reset, BLOCKS};
use crate::rtc::Rtc;
use crate::sio::Sio;
use crate::spi::Spi;
use crate::ssi::Ssi;
use crate::timer::Timer;
use crate::uart::Uart;
use crate::usb::Usb;
use crate::waiting::Read;
use crate::watchdog::Watchdog;
use silicon::chip::{BitRow, BitWires, Event, Finding, Severity, Stamped};
use silicon::core::Bus;
use silicon::counter::Counter;
use silicon::mem::{BankKind, Fault, Mem};
use silicon::time::{Ps, NEVER};
use std::collections::HashSet;

pub const ROM_SIZE: u32 = 16 * 1024;
pub const RAM: u32 = 0x2000_0000;
pub const RAM_SIZE: u32 = 264 * 1024;
pub const FLASH: u32 = 0x1000_0000;
/// The flash is there four times, with different ways to use the cache.
const FLASH_VIEWS: u32 = 4;
const FLASH_VIEW: u32 = 1 << 24;
const CACHE_RAM: u32 = 0x1500_0000;
const CACHE_SIZE: u32 = 16 * 1024;
pub(crate) const USB_RAM: u32 = 0x5010_0000;
const USB_RAM_SIZE: u32 = 4 * 1024;
const SIO: u32 = 0xD000_0000;

/// Room for the events of a moment, so that the list need not grow each time: as many as there
/// are pads with a pull-up on most boards. Own choice.
const EVENTS: usize = 8;

/// Things that happen by themselves at a time known in advance.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Clocks,
    Alarm0,
    Alarm1,
    Alarm2,
    Alarm3,
    Watchdog,
    Flash,
    Uart0Tx,
    Uart1Tx,
    Uart0Rx,
    Uart1Rx,
    Pwm,
    Dma,
    Pio0,
    Pio1,
    Spi0,
    Spi1,
    I2c0,
    I2c1,
    Adc,
    Rtc,
    ClockOutput,
    Usb,
}

pub const SOURCES: [Source; 23] = [
    Source::Clocks,
    Source::Alarm0,
    Source::Alarm1,
    Source::Alarm2,
    Source::Alarm3,
    Source::Watchdog,
    Source::Flash,
    Source::Uart0Tx,
    Source::Uart1Tx,
    Source::Uart0Rx,
    Source::Uart1Rx,
    Source::Pwm,
    Source::Dma,
    Source::Pio0,
    Source::Pio1,
    Source::Spi0,
    Source::Spi1,
    Source::I2c0,
    Source::I2c1,
    Source::Adc,
    Source::Rtc,
    Source::ClockOutput,
    Source::Usb,
];

pub struct Soc {
    pub mem: Mem,
    /// Cycles of clk_sys.
    pub cycles: Counter,
    /// The cycle of the access or event under way.
    pub now: u64,
    /// Time while clk_sys stands still.
    pub frozen: Ps,
    values: Vec<Values>,
    pub clocks: Clocks,
    pub pins: Pins,
    pub sio: Sio,
    pub timer: Timer,
    pub watchdog: Watchdog,
    pub flash: Flash,
    pub ssi: Ssi,
    pub uart: [Uart; 2],
    pub spi: [Spi; 2],
    pub pwm: [Slice; SLICES],
    pub dma: Dma,
    pub pio: [Pio; 2],
    pub i2c: [I2c; 2],
    pub adc: Adc,
    pub rtc: Rtc,
    pub usb: Usb,
    /// The first cycle in which the DMA can move something again.
    pub dma_free_at: u64,
    deadlines: [Ps; SOURCES.len()],
    /// The first of them.
    first: Ps,
    /// The cycle of the first deadline.
    pub next: u64,
    /// Interrupt lines of each processor, and as it last saw them.
    pub lines: [u32; 2],
    seen: [Option<u32>; 2],
    /// Something happened that the run loop has to look at.
    pub attention: bool,
    /// A core did something since this was last cleared that could come out differently if done
    /// again at once: any write, or a read that has an effect or depends on the time.
    pub disturbed: bool,
    /// Each core writes down what it reads now, with the answers.
    pub writes_down: bool,
    pub reads: [Vec<Read>; 2],
    /// Both processors are in deep sleep, so SLEEP_EN decides which clocks run.
    pub deep_sleep: bool,
    /// Reset of the stages in PSM.WDSEL, by the watchdog.
    pub bitten: bool,
    /// The boot ROM is at work: what it does is nobody's mistake.
    pub silent: bool,
    pub events: Vec<Stamped>,
    pub findings: Vec<Finding>,
    noted: HashSet<(&'static str, u32)>,
    /// Pairs of pads on which SPI may hand over rows of bits, and the rows since the board last
    /// took them.
    pub passing: Vec<BitWires>,
    pub rows: Vec<BitRow>,
}

impl Soc {
    /// `flash`: size of the flash chip in bytes, a power of two, or 0 for none.
    pub fn new(rom: &[(u32, Vec<u8>)], crystal: Option<u32>, flash: u32) -> Soc {
        let mut mem = Mem::new();
        let rom_bank = mem
            .bank(BankKind::Flash, 0, ROM_SIZE)
            .expect("the address space is empty");
        for (address, bytes) in rom {
            mem.poke(rom_bank, *address, bytes).expect("the boot ROM fits");
        }
        mem.bank(BankKind::Ram, RAM, RAM_SIZE).expect("nothing else is here");
        mem.bank(BankKind::Ram, CACHE_RAM, CACHE_SIZE)
            .expect("nothing else is here");
        mem.bank(BankKind::Ram, USB_RAM, USB_RAM_SIZE)
            .expect("nothing else is here");
        let mut chip = Flash::none();
        if flash != 0 {
            let bank = mem.bank(BankKind::Flash, FLASH, flash).expect("nothing else is here");
            // A smaller chip ignores the upper address bits.
            for copy in 1..FLASH_VIEWS * FLASH_VIEW / flash {
                mem.map(FLASH + copy * flash, bank, 0).expect("nothing else is here");
            }
            chip = Flash::new(bank, flash);
            chip.erase(&mut mem, 0, flash);
        }
        let mut soc = Soc {
            mem,
            cycles: Counter::stopped(),
            now: 0,
            frozen: 0,
            values: BLOCKS.iter().map(Values::new).collect(),
            clocks: Clocks::new(crystal),
            pins: Pins::new(),
            sio: Sio::new(),
            timer: Timer::new(),
            watchdog: Watchdog::new(),
            flash: chip,
            ssi: Ssi::new(),
            uart: [Uart::new(), Uart::new()],
            spi: [Spi::new(), Spi::new()],
            pwm: [Slice::new(0); SLICES],
            dma: Dma::new(),
            pio: [Pio::new(0), Pio::new(0)],
            i2c: [I2c::new(), I2c::new()],
            adc: Adc::new(),
            rtc: Rtc::default(),
            usb: Usb::default(),
            dma_free_at: 0,
            deadlines: [NEVER; SOURCES.len()],
            first: NEVER,
            next: u64::MAX,
            lines: [0; 2],
            seen: [None; 2],
            attention: true,
            disturbed: true,
            writes_down: false,
            reads: Default::default(),
            deep_sleep: false,
            bitten: false,
            silent: false,
            events: Vec::with_capacity(EVENTS),
            findings: Vec::new(),
            noted: HashSet::new(),
            passing: Vec::new(),
            rows: Vec::new(),
        };
        soc.power_on();
        soc
    }

    /// Everything but the flash starts over.
    pub fn power_on(&mut self) {
        for values in &mut self.values {
            values.reset();
        }
        self.set_value(id::VREG_AND_CHIP_RESET, vreg_and_chip_reset::CHIP_RESET, 1 << 8);
        self.flash.power_on();
        self.watchdog = Watchdog::new();
        self.ssi = Ssi::new();
        self.sio = Sio::new();
        self.lines = [0; 2];
        self.forget_lines(0);
        self.forget_lines(1);
        self.deadlines = [NEVER; SOURCES.len()];
        self.first = NEVER;
        self.next = u64::MAX;
        self.clocks.power_on();
        self.settle_clocks();
        self.reset_blocks(!0);
        self.window_changed();
    }

    // Time

    /// The time of the access or event under way.
    pub fn time(&self) -> Ps {
        if self.cycles.hz() == 0 {
            self.frozen
        } else {
            self.cycles.time(self.now)
        }
    }

    /// Asks for `happen` at a time; `NEVER` takes the request back.
    pub fn arm(&mut self, source: Source, at: Ps) {
        let before = std::mem::replace(&mut self.deadlines[source as usize], at);
        if before == at {
            return;
        }
        if at <= self.first {
            self.first = at;
        } else if before == self.first {
            self.first = self.deadlines.into_iter().min().unwrap_or(NEVER);
        }
        self.deadlines_moved();
    }

    pub fn deadlines_moved(&mut self) {
        self.next = self.cycles.next(self.deadline());
        self.attention = true;
    }

    /// A request the DMA waits for may have come or gone.
    fn requests_moved(&mut self) {
        if self.dma.active() {
            self.plan_dma();
        }
    }

    pub fn deadline(&self) -> Ps {
        self.first
    }

    /// Lets everything happen that is due now.
    pub fn happen(&mut self) {
        let now = self.time();
        for source in SOURCES {
            if self.deadlines[source as usize] > now {
                continue;
            }
            self.deadlines[source as usize] = NEVER;
            match source {
                Source::Clocks => self.clocks_due(),
                Source::Alarm0 => self.alarm_due(0),
                Source::Alarm1 => self.alarm_due(1),
                Source::Alarm2 => self.alarm_due(2),
                Source::Alarm3 => self.alarm_due(3),
                Source::Watchdog => self.watchdog_due(),
                Source::Flash => self.window_changed(),
                Source::Uart0Tx => self.uart_send_due(0),
                Source::Uart1Tx => self.uart_send_due(1),
                Source::Uart0Rx => self.uart_receive_due(0),
                Source::Uart1Rx => self.uart_receive_due(1),
                Source::Pwm => self.pwm_due(),
                Source::Dma => self.dma_due(),
                Source::Pio0 => self.pio_due(0),
                Source::Pio1 => self.pio_due(1),
                Source::Spi0 => self.spi_due(0),
                Source::Spi1 => self.spi_due(1),
                Source::I2c0 => self.i2c_due(0),
                Source::I2c1 => self.i2c_due(1),
                Source::Adc => self.adc_due(),
                Source::Rtc => self.rtc_due(),
                Source::ClockOutput => self.clock_outputs_due(),
                Source::Usb => self.usb_due(),
            }
        }
        self.requests_moved();
        self.first = self.deadlines.into_iter().min().unwrap_or(NEVER);
        self.deadlines_moved();
    }

    // Reports

    /// Reports something once for each `key`.
    pub fn note(&mut self, severity: Severity, code: &'static str, key: u32, message: impl FnOnce() -> String) {
        if !self.silent && self.noted.insert((code, key)) {
            self.findings.push(Finding::new(self.time(), severity, code, message()));
        }
    }

    pub fn emit(&mut self, event: Event) {
        self.events.push(Stamped { t: self.time(), event });
    }

    pub fn take_events(&mut self) -> Vec<Stamped> {
        if self.events.is_empty() {
            return Vec::new();
        }
        std::mem::replace(&mut self.events, Vec::with_capacity(EVENTS))
    }

    pub fn noted(&self, code: &'static str, key: u32) -> bool {
        self.noted.contains(&(code, key))
    }

    /// Counts as reported without a report.
    pub fn set_noted(&mut self, code: &'static str, key: u32) {
        self.noted.insert((code, key));
    }

    // Interrupts

    pub fn set_line(&mut self, line: u32, high: bool) {
        self.set_line_of(0, line, high);
        self.set_line_of(1, line, high);
    }

    pub fn set_line_of(&mut self, core: usize, line: u32, high: bool) {
        let lines = self.lines[core] & !(1 << line) | (high as u32) << line;
        if lines != self.lines[core] {
            self.lines[core] = lines;
            self.attention = true;
        }
    }

    /// After a reset a processor knows of no line.
    pub fn forget_lines(&mut self, core: usize) {
        self.seen[core] = None;
    }

    // Registers

    pub fn value(&self, block: usize, offset: u32) -> u32 {
        self.values[block].get(offset)
    }

    pub fn set_value(&mut self, block: usize, offset: u32, value: u32) {
        self.values[block].set(offset, value);
    }

    pub fn reset_values(&mut self, block: usize) {
        self.values[block].reset();
    }

    /// Block and offset of an address, with the kind of access in bits 12 and 13.
    fn find(address: u32) -> Option<(usize, u32)> {
        let base = address & !(4 * SPAN - 1);
        let block = BLOCKS.binary_search_by_key(&base, |block| block.base).ok()?;
        Some((block, address & (4 * SPAN - 1) & !3))
    }

    /// A block in reset does not answer. A real chip says nothing about it, so this does.
    fn held(&mut self, block: usize, address: u32) -> bool {
        let Some(bit) = BLOCKS[block].reset else {
            return false;
        };
        if !self.in_reset(bit) {
            return false;
        }
        self.note(Severity::Error, "peripheral-in-reset", bit, || {
            let name = BLOCKS[block].name;
            format!("{address:#010x} belongs to {name}, which is still in reset (RESETS.RESET bit {bit}): no effect")
        });
        true
    }

    fn unknown(&mut self, block: usize, offset: u32) {
        let address = BLOCKS[block].base + offset;
        self.note(Severity::Note, "unmodelled-register", address, || {
            let name = self_name(block, offset);
            format!("{name} at {address:#010x} is not simulated; it only keeps what is written")
        });
    }

    fn read_register(&mut self, address: u32) -> Result<u32, Fault> {
        let (block, offset) = Self::find(address).ok_or(Fault::Unmapped)?;
        let offset = offset % SPAN;
        if self.held(block, address) {
            return Ok(0);
        }
        let answer = match block {
            id::CLOCKS => self.read_clocks(offset),
            id::XOSC => self.read_xosc(offset),
            id::ROSC => self.read_rosc(offset),
            id::PLL_SYS | id::PLL_USB => self.read_pll(block, offset),
            id::RESETS | id::PSM | id::SYSINFO | id::TBMAN | id::BUSCTRL | id::VREG_AND_CHIP_RESET => {
                self.read_system(block, offset)
            }
            id::IO_BANK0 | id::IO_QSPI => self.read_io(block, offset),
            id::PIO0 | id::PIO1 => self.read_pio(block - id::PIO0, offset),
            id::PWM => self.read_pwm(offset),
            id::DMA => self.read_dma(offset),
            id::TIMER => self.read_timer(offset),
            id::WATCHDOG => self.read_watchdog(offset),
            id::SSI => self.read_ssi(offset),
            id::UART0 | id::UART1 => self.read_uart(block, offset),
            id::SPI0 | id::SPI1 => self.read_spi(block, offset),
            id::XIP_CTRL => self.read_cache(offset),
            id::I2C0 | id::I2C1 => self.read_i2c(block, offset),
            id::ADC => self.read_adc(offset),
            id::RTC => self.read_rtc(offset),
            id::USB => self.read_usb(offset),
            _ => None,
        };
        if let Some(value) = answer {
            return Ok(value);
        }
        let register = self.values[block].register(offset);
        if register.is_none() {
            self.unknown(block, offset);
        }
        Ok(register.map_or(0, |register| self.value(block, offset) & register.read))
    }

    fn write_register(&mut self, address: u32, value: u32) -> Result<(), Fault> {
        let (block, offset) = Self::find(address).ok_or(Fault::Unmapped)?;
        let (kind, offset) = (offset / SPAN, offset % SPAN);
        if self.held(block, address) {
            return Ok(());
        }
        let Some(register) = self.values[block].register(offset) else {
            if block == id::SSI {
                self.write_ssi(offset, value);
            } else {
                self.unknown(block, offset);
            }
            return Ok(());
        };
        if let id::PIO0 | id::PIO1 = block {
            self.write_pio(block - id::PIO0, kind, offset, value);
            return Ok(());
        }
        if block == id::DMA {
            self.write_dma(kind, offset, value);
            return Ok(());
        }
        if block == id::RTC {
            // What has passed was counted with the old settings.
            self.settle_rtc();
        }
        let old = self.value(block, offset);
        let combined = combine(kind, old, value);
        // Bits that a one clears have no old value to combine with.
        let value = combined & !register.clear | value & register.clear;
        self.values[block].store(register, value);
        match block {
            id::CLOCKS => self.write_clocks(offset, value, old),
            id::XOSC => self.write_xosc(offset, value),
            id::ROSC => self.write_rosc(offset, value, old),
            id::PLL_SYS | id::PLL_USB => self.settle_clocks(),
            id::RESETS | id::PSM => self.write_resets(block, offset, old),
            id::IO_BANK0 | id::IO_QSPI => self.write_io(block, offset),
            id::PADS_BANK0 | id::PADS_QSPI => self.write_pads(block, offset),
            id::PWM => self.write_pwm(offset, value),
            id::TIMER => self.write_timer(offset, value),
            id::WATCHDOG => self.write_watchdog(offset, value),
            id::SSI => self.write_ssi(offset, value),
            id::UART0 | id::UART1 => self.write_uart(block, offset, value),
            id::SPI0 | id::SPI1 => self.write_spi(block, offset, value),
            id::XIP_CTRL => self.write_cache(offset),
            id::I2C0 | id::I2C1 => self.write_i2c(block, offset, value, old),
            id::ADC => self.write_adc(offset, value, old),
            id::RTC => self.write_rtc(offset, value, old),
            id::USB => self.write_usb(offset, value),
            _ => {}
        }
        Ok(())
    }

    // The address map

    /// The RAM once more, without spreading words over its four banks.
    fn unstriped(address: u32) -> u32 {
        if address & 0xFFFC_0000 != 0x2100_0000 {
            return address;
        }
        RAM | (address & 0xFFFC) << 2 | (address >> 16 & 3) << 2 | address & 3
    }

    fn cache_is_ram(&self) -> bool {
        self.value(id::XIP_CTRL, crate::registers::xip_ctrl::CTRL) & 1 == 0
    }

    pub fn load(&mut self, core: usize, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        let answer = self.look_up(core, address, size);
        if let (true, Ok((value, _))) = (self.writes_down, answer) {
            self.reads[core].push((address, size, false, value));
        }
        answer
    }

    fn look_up(&mut self, core: usize, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        let plain = |memory: &Mem, address| memory.read(address, size).map(|value| (value, 0));
        self.disturbed |= !self.repeatable(address);
        let word = match address >> 24 {
            0x20 | 0x21 => return plain(&self.mem, Self::unstriped(address)),
            0x00 => return plain(&self.mem, address),
            0x10..=0x13 => {
                self.flash_visible(address)?;
                return plain(&self.mem, address);
            }
            0x15 if self.cache_is_ram() => return plain(&self.mem, address),
            0x50 if address >> 12 == USB_RAM >> 12 => {
                if self.held(id::USB, address) {
                    return Ok((0, 0));
                }
                return plain(&self.mem, address);
            }
            0xD0 => self.read_sio(core, address - SIO),
            0x50 if address >> 20 == 0x504 => self.read_cache(crate::registers::xip_ctrl::STREAM_FIFO).unwrap_or(0),
            0x14 | 0x18 | 0x40 | 0x50 => self.read_register(address)?,
            _ => return Err(Fault::Unmapped),
        };
        self.requests_moved();
        let value = word >> (8 * (address & 3));
        let value = if size == 4 {
            value
        } else {
            value & ((1 << (8 * size)) - 1)
        };
        Ok((value, bridge(address, 2)))
    }

    /// Whether a read has no effect and gives the same again until an event of the chip, a change
    /// from outside or a write. Only what programs wait for in loops is listed.
    pub fn repeatable(&self, address: u32) -> bool {
        if address >> 28 < 4 {
            // Memory, but for the registers of flash cache and controller.
            return !matches!(address >> 24, 0x14 | 0x18);
        }
        if address >> 24 == 0xD0 {
            return match (address - SIO) & !3 {
                sio::CPUID | sio::FIFO_ST => true,
                sio::GPIO_IN | sio::GPIO_HI_IN => self.pins.settled(self.now),
                _ => false,
            };
        }
        // After each read of a register the DMA looks for requests.
        if self.dma.active() {
            return false;
        }
        let Some((block, offset)) = Self::find(address) else {
            return false;
        };
        match block {
            id::I2C0 | id::I2C1 => matches!(
                offset % SPAN,
                i2c0::IC_INTR_STAT
                    | i2c0::IC_RAW_INTR_STAT
                    | i2c0::IC_STATUS
                    | i2c0::IC_TXFLR
                    | i2c0::IC_RXFLR
                    | i2c0::IC_TX_ABRT_SOURCE
                    | i2c0::IC_ENABLE_STATUS
            ),
            id::UART0 | id::UART1 => {
                matches!(offset % SPAN, uart0::UARTFR | uart0::UARTRIS | uart0::UARTMIS)
            }
            _ => false,
        }
    }

    pub fn store(&mut self, core: usize, address: u32, size: u32, value: u32) -> Result<u32, Fault> {
        self.disturbed = true;
        match address >> 24 {
            0x20 | 0x21 => return self.mem.write(Self::unstriped(address), size, value).map(|()| 0),
            0x00 if address < ROM_SIZE => {
                if self.usb_null_write(address, size, value) {
                    return Ok(0);
                }
                self.note(Severity::Warning, "write-to-rom", address >> 8, || {
                    format!("write to {address:#010x} in the boot ROM, probably through a null pointer: ignored")
                });
                return Ok(0);
            }
            0x10..=0x13 => {
                self.note(Severity::Warning, "write-to-flash", 0, || {
                    format!("write to {address:#010x}: the flash cannot be written like memory; ignored")
                });
                return Ok(0);
            }
            0x15 if self.cache_is_ram() => return self.mem.write(address, size, value).map(|()| 0),
            0x50 if address >> 12 == USB_RAM >> 12 => {
                if !self.held(id::USB, address) {
                    self.mem.write(address, size, value)?;
                    self.usb_ram_written(address - USB_RAM);
                }
                return Ok(0);
            }
            _ => {}
        }
        // The processor puts a byte on all lanes, and registers take the whole word.
        let value = match size {
            1 => (value & 0xFF) * 0x0101_0101,
            2 => (value & 0xFFFF) * 0x0001_0001,
            _ => value,
        };
        match address >> 24 {
            0xD0 => self.write_sio(core, address - SIO, value),
            0x14 | 0x18 | 0x40 | 0x50 => self.write_register(address, value)?,
            _ => return Err(Fault::Unmapped),
        }
        self.requests_moved();
        Ok(bridge(address, 3))
    }

    pub fn has_new_lines(&self, core: usize) -> bool {
        self.seen[core] != Some(self.lines[core])
    }

    /// The interrupt lines, if a processor has not seen them yet.
    pub fn new_lines(&mut self, core: usize) -> Option<u128> {
        let lines = self.lines[core];
        if self.seen[core] == Some(lines) {
            return None;
        }
        self.seen[core] = Some(lines);
        Some(lines as u128)
    }
}

fn self_name(block: usize, offset: u32) -> String {
    let block = &BLOCKS[block];
    match block.registers.iter().find(|register| register.offset == offset) {
        Some(register) => format!("{}.{}", block.name, register.name),
        None => format!("a register of {} that does not exist", block.name),
    }
}

/// Extra cycles of the slower bus behind the bridge at 0x40000000.
fn bridge(address: u32, cycles: u32) -> u32 {
    if address >> 28 == 4 {
        cycles
    } else {
        0
    }
}

/// The chip as one of its processors sees it.
pub struct Port<'a> {
    pub soc: &'a mut Soc,
    pub core: usize,
}

impl Bus for Port<'_> {
    fn read(&mut self, address: u32, size: u32) -> Result<(u32, u32), Fault> {
        self.soc.load(self.core, address, size)
    }

    fn write(&mut self, address: u32, size: u32, value: u32) -> Result<u32, Fault> {
        self.soc.store(self.core, address, size, value)
    }

    fn fetch(&mut self, address: u32) -> Result<(u16, u32), Fault> {
        let answer = self.look_up_code(address);
        if let (true, Ok((half, _))) = (self.soc.writes_down, answer) {
            self.soc.reads[self.core].push((address, 2, true, half as u32));
        }
        answer
    }

    fn interrupts(&mut self) -> Option<u128> {
        self.soc.new_lines(self.core)
    }
}

impl Port<'_> {
    fn look_up_code(&mut self, address: u32) -> Result<(u16, u32), Fault> {
        match address >> 24 {
            0x00 | 0x20 => self.soc.mem.read(address, 2).map(|value| (value as u16, 0)),
            // Reading the flash is never more than reading memory.
            0x10 if self.soc.ssi.blocked.is_none() => self.soc.mem.read(address, 2).map(|value| (value as u16, 0)),
            _ => self
                .soc
                .look_up(self.core, address, 2)
                .map(|(value, cycles)| (value as u16, cycles)),
        }
    }
}
