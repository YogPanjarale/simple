//! What every peripheral shares: time, deadlines, interrupt sources, outgoing events, findings.

use crate::reg::Table;
use silicon::chip::{BitRow, BitWires, Event, Finding, I2cRow, I2cWires, Severity, Stamped};
use silicon::time::{Ps, NEVER, SEC};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    C3,
    C6,
    S3,
    /// The first ESP32, with two Xtensa cores.
    Esp32,
}

/// Things that happen by themselves at a time known in advance.
macro_rules! sources {
    ($($source:ident)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Source { $($source),* }
        const SOURCES: &[Source] = &[$(Source::$source),*];
        const COUNT: usize = [$(stringify!($source)),*].len();
    };
}
sources! {
    SysTimer0 SysTimer1 SysTimer2
    Tg0T0 Tg0T1 Tg1T0 Tg1T1
    Tg0Lact Tg1Lact
    Tg0Wdt Tg1Wdt
    RtcWdt RtcTimer
    Uart0Tx Uart1Tx Uart2Tx
    Uart0Rx Uart1Rx Uart2Rx
    Uart0Tout Uart1Tout Uart2Tout
    I2c0 I2c1
    // The first ESP32: a source per RMT channel, and the touch sensor
    Rmt0 Rmt1 Rmt2 Rmt3 Rmt4 Rmt5 Rmt6 Rmt7
    Touch
    Twai0 Twai1
    UsbTx UsbRx UsbSof
    Ledc
    Pcnt
    Mcpwm0 Mcpwm1
    Rmt0Tx Rmt1Tx Rmt2Tx Rmt3Tx
    Rmt0Rx Rmt1Rx Rmt2Rx Rmt3Rx
    Adc
    Dma0 Dma1 Dma2 Dma3 Dma4
    Spi2 Spi3
    I2s0Tx I2s0Rx I2s1Tx I2s1Rx
    Sha Aes Rsa
    Radio
    Brownout
    Wake
}

impl Source {
    /// The source `n` places after this one, for blocks with several channels.
    pub fn plus(self, n: usize) -> Source {
        SOURCES[self as usize + n]
    }
}

/// Clock frequencies in Hz as set by the program.
#[derive(Clone, Copy, Debug)]
pub struct Hz {
    pub cpu: u64,
    pub apb: u64,
    pub xtal: u64,
    /// Bus clock of the crypto engines.
    pub crypto: u64,
    pub rc_fast: u64,
    pub rc_slow: u64,
    /// The selected slow clock of the always-on domain.
    pub slow: u64,
    pub pll: bool,
    /// Timer group counters and their watchdogs.
    pub timer: [u64; 2],
    pub wdt: [u64; 2],
    /// The C6 divides the clocks of the serial ports in PCR, the others in the block itself.
    pub uart: [u64; 2],
    /// The C6 divides the I2C clock in PCR; 0 on the C3, whose block does it itself.
    pub i2c: u64,
    /// Clock of TWAI; 0: the APB clock.
    pub twai: u64,
    /// Function clocks that the C6 selects and divides in PCR. On the C3 the blocks do that
    /// themselves.
    pub ledc: u64,
    pub rmt: u64,
    pub adc: u64,
    /// SPI2 of the C6. The C3 chooses in the block itself.
    pub spi: u64,
    /// MCPWM of the C6; the others have PLL_160M in front of the block.
    pub pwm: u64,
    /// Clocks the calibration counter can measure. 0: not running.
    pub cali: [u64; 4],
}

/// How much of the chip a reset covers.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Scope {
    Cpu,
    /// Digital core; the always-on domain keeps its state.
    Core,
    /// Digital core and always-on domain.
    System,
    /// Everything, as after power-on.
    Chip,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reset {
    pub scope: Scope,
    /// The number the ROM reads back as the reason.
    pub reason: u8,
}

pub struct Sys {
    pub model: Model,
    pub table: &'static Table,
    /// Time of the access or event being handled.
    pub now: Ps,
    /// The instruction at work.
    pub pc: u32,
    deadlines: [Ps; COUNT],
    /// The first of them.
    pub next: Ps,
    /// Level of every interrupt source.
    pub irq: u128,
    /// Interrupt sources or settings of the controller changed.
    pub irq_dirty: bool,
    /// The run loop has to look around after this instruction.
    pub end: bool,
    /// Pads whose change ends a run, and the one that did.
    pub stop_on: u64,
    pub stopped: Option<u8>,
    pub hz: Hz,
    pub reset: Option<Reset>,
    /// Reset of the second processor alone, with its reason.
    pub reset_second: Option<u8>,
    /// Frequency of the 32 kHz crystal, 0 without one.
    pub xtal32k: u64,
    pub events: Vec<Stamped>,
    /// Pads that may be given rows of bits, and the rows.
    pub passing: Vec<BitWires>,
    pub rows: Vec<BitRow>,
    /// The same for whole bytes on I2C, and whether the board has to answer before time goes on.
    pub passing_i2c: Vec<I2cWires>,
    pub i2c_rows: Vec<I2cRow>,
    pub asked: bool,
    pub findings: Vec<Finding>,
    noted: HashSet<(&'static str, u32)>,
}

/// The blocks of the first ESP32 are of an older make and hardly ever ask for this.
const NOT_ALIKE: &str = "the first ESP32 has neither";

impl Sys {
    pub fn new(model: Model) -> Sys {
        Sys {
            model,
            table: match model {
                Model::C3 => Table::c3(),
                Model::C6 => Table::c6(),
                Model::S3 => Table::s3(),
                Model::Esp32 => Table::esp32(),
            },
            now: 0,
            pc: 0,
            deadlines: [NEVER; COUNT],
            next: NEVER,
            irq: 0,
            irq_dirty: true,
            end: false,
            stop_on: 0,
            stopped: None,
            hz: Hz {
                cpu: 20_000_000,
                apb: 40_000_000,
                xtal: 40_000_000,
                crypto: 80_000_000,
                rc_fast: 17_500_000,
                rc_slow: 136_000,
                slow: 136_000,
                pll: false,
                timer: [40_000_000; 2],
                wdt: [40_000_000; 2],
                uart: [40_000_000; 2],
                i2c: 0,
                twai: 0,
                ledc: 0,
                rmt: 0,
                adc: 0,
                spi: 40_000_000,
                pwm: 0,
                cali: [136_000, 17_500_000 / 256, 0, 0],
            },
            reset: None,
            reset_second: None,
            xtal32k: 0,
            events: Vec::new(),
            passing: Vec::new(),
            rows: Vec::new(),
            passing_i2c: Vec::new(),
            i2c_rows: Vec::new(),
            asked: false,
            findings: Vec::new(),
            noted: HashSet::new(),
        }
    }

    pub fn c6(&self) -> bool {
        self.model == Model::C6
    }

    pub fn s3(&self) -> bool {
        self.model == Model::S3
    }

    /// What the C3 and the C6 call something, for blocks where the S3 is like the C3.
    pub fn of<T>(&self, c3: T, c6: T) -> T {
        match self.model {
            Model::C3 | Model::S3 => c3,
            Model::C6 => c6,
            Model::Esp32 => unreachable!("{NOT_ALIKE}"),
        }
    }

    /// The same where each of the three has its own.
    pub fn each<T>(&self, c3: T, c6: T, s3: T) -> T {
        match self.model {
            Model::C3 => c3,
            Model::C6 => c6,
            Model::S3 => s3,
            Model::Esp32 => unreachable!("{NOT_ALIKE}"),
        }
    }

    /// The same for a place where the C6 is out of the question.
    pub fn of_s3<T>(&self, c3: T, s3: T) -> T {
        if self.s3() {
            s3
        } else {
            c3
        }
    }

    #[inline]
    pub fn set_irq(&mut self, source: u8, high: bool) {
        let bit = 1u128 << source;
        if (self.irq & bit != 0) != high {
            self.irq ^= bit;
            self.irq_dirty = true;
        }
    }

    // Deadlines

    /// Asks for an event at a time, in place of an earlier request.
    pub fn at(&mut self, source: Source, t: Ps) {
        if self.deadlines[source as usize] != t {
            self.deadlines[source as usize] = t;
            self.next = self.deadlines.into_iter().min().unwrap_or(NEVER);
            self.end = true;
        }
    }

    pub fn after(&mut self, source: Source, time: Ps) {
        self.at(source, self.now.saturating_add(time));
    }

    pub fn cancel(&mut self, source: Source) {
        self.at(source, NEVER);
    }

    pub fn armed(&self, source: Source) -> bool {
        self.deadlines[source as usize] != NEVER
    }

    /// Takes the earliest event if it is due at `t`.
    pub fn due(&mut self, t: Ps) -> Option<(Source, Ps)> {
        let at = self.next;
        if at > t || at == NEVER {
            return None;
        }
        let first = self.deadlines.iter().position(|deadline| *deadline == at)?;
        self.cancel(SOURCES[first]);
        Some((SOURCES[first], at))
    }

    pub fn emit(&mut self, event: Event) {
        self.events.push(Stamped { t: self.now, event });
    }

    /// Hands over a row of bits, whose last one is taken now. The board looks at it at once, as at
    /// an edge.
    pub fn give(&mut self, wires: BitWires, bits: u32, count: u8) {
        self.rows.push(BitRow {
            t: self.now,
            wires,
            bits,
            count,
        });
        if self.stop_on >> wires.clock & 1 != 0 {
            (self.stopped, self.end) = (Some(wires.clock), true);
        }
    }

    /// Hands over bytes for an I2C bus and ends the run: how they fare is for the board to say.
    pub fn ask(&mut self, row: I2cRow) {
        self.i2c_rows.push(row);
        (self.asked, self.end) = (true, true);
    }

    /// Asks for a reset; the widest one wins if several arrive together.
    pub fn ask_reset(&mut self, scope: Scope, reason: u8) {
        if self.reset.is_none_or(|reset| reset.scope < scope) {
            self.reset = Some(Reset { scope, reason });
        }
        self.end = true;
    }

    // Reports

    /// Reports something once for each `key`.
    pub fn find(&mut self, severity: Severity, code: &'static str, key: u32, message: impl FnOnce() -> String) {
        if self.noted.insert((code, key)) {
            self.report(severity, code, message());
        }
    }

    pub fn report(&mut self, severity: Severity, code: &'static str, message: String) {
        let mut finding = Finding::new(self.now, severity, code, message);
        finding.pc = Some(self.pc);
        self.findings.push(finding);
    }

    /// The program is in the mask ROM.
    fn in_rom(&self) -> bool {
        let end = match self.model {
            Model::Esp32 => crate::esp32::ROM_END,
            _ => crate::soc::ROM_END,
        };
        (0x4000_0000..end).contains(&self.pc)
    }

    /// A write to a peripheral that cannot take it.
    pub fn without_clock(&mut self, address: u32, value: u32) {
        // The mask ROM touches both serial ports after every reset, with or without their clocks.
        // That is no news to the author of the program.
        if self.in_rom() {
            return;
        }
        // The headers name each block once, for the first timer group or UART.
        let first = address
            - match address >> 12 {
                0x60010 | 0x3ff50 => 0x1_0000,
                0x3ff67 => 0x1_4000,
                0x3ff6e => 0x2_e000,
                _ => 0x1000,
            };
        let table = self.table;
        self.find(Severity::Warning, "clock-gated-write", address & !0xfff, || {
            let name = table.name(address).or_else(|| table.name(first)).unwrap_or("a register");
            format!("{name} ({address:#010x}) written with {value:#x} while its peripheral has no clock or is held in reset: ignored")
        });
    }

    pub fn unmodelled(&mut self, address: u32, write: Option<u32>) {
        let table = self.table;
        self.find(Severity::Note, "unmodelled-register", address, || {
            let name = table.name(address).unwrap_or("undocumented register");
            match write {
                Some(value) => {
                    format!("{name} ({address:#010x}) written with {value:#x}: stored, but has no effect here")
                }
                None => format!("{name} ({address:#010x}) read: gives the reset value or the last one written"),
            }
        });
    }
}

/// Length of `n` periods of a clock, rounded to the nearest picosecond.
pub fn periods(n: u64, hz: u64) -> Ps {
    if hz == 0 {
        return NEVER / 4;
    }
    ((n as u128 * SEC as u128 + hz as u128 / 2) / hz as u128) as u64
}

/// Whole periods of a clock in `time`.
pub fn ticks(time: Ps, hz: u64) -> u64 {
    (time as u128 * hz as u128 / SEC as u128) as u64
}

/// The first whole picosecond at which `n` periods are over.
pub fn when(n: u64, hz: u64) -> Ps {
    if hz == 0 {
        return NEVER / 4;
    }
    (n as u128 * SEC as u128).div_ceil(hz as u128).min(NEVER as u128 / 4) as u64
}
