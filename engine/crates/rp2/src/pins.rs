//! The pads: which block drives one, what the pad makes of it, what everybody reads back, and
//! the interrupts of the pads. GPIO0 to 29 are pads 0 to 29, the six pads of the flash 32 to 37.

use crate::pwm;
use crate::registers::{id, io_bank0, io_qspi, irq, pads_bank0, pads_qspi};
use crate::soc::Soc;
use crate::spi;
use crate::uart::{self, Signal};
use silicon::chip::{Event, Pad, Source};
use silicon::time::{Ps, NEVER, SEC};

pub const GPIOS: usize = 30;
/// The first pad of the flash: SCLK, then SS and the four data pads.
pub const HIGH_PADS: usize = 32;
const SELECT: usize = HIGH_PADS + 1;
const PADS: usize = HIGH_PADS + 6;

// Values of FUNCSEL
const XIP: u32 = 0;
const SPI: u32 = 1;
const UART: u32 = 2;
const I2C: u32 = 3;
const PWM: u32 = 4;
const SIO: u32 = 5;
const PIO0: u32 = 6;
const PIO1: u32 = 7;
const CLOCK: u32 = 8;

/// The pads of clock outputs 0 to 3, datasheet table 278. GPIO20 and 22 take clocks in with the
/// same function, which is not simulated: no clock comes from outside.
const CLOCK_PADS: [usize; 4] = [21, 23, 24, 25];
const USB: u32 = 9;

// Bits of the PADS registers
const PULL_DOWN: u32 = 1 << 2;
const PULL_UP: u32 = 1 << 3;
const INPUT_ENABLE: u32 = 1 << 6;
const OUTPUT_DISABLE: u32 = 1 << 7;

/// Middle of the 50 to 80 kOhm of the datasheet, table 625.
const PULL_OHMS: f64 = 65_000.0;
/// The datasheet promises at most 0.5 V across the driver at its rated current, table 625.
const DRIVER_VOLTS: f64 = 0.5;
const DRIVER_AMPS: [f64; 4] = [0.002, 0.004, 0.008, 0.012];

const HISTORY: usize = 8;
/// Cycles of the two synchronising flip-flops in front of GPIO_IN.
const SYNCHRONISER: u64 = 2;

pub struct Pins {
    pub sio_out: u64,
    pub sio_enable: u64,
    /// Pads that show a PWM channel.
    pub with_pwm: u64,
    /// Pads that show each PIO block.
    pub with_pio: [u64; 2],
    /// Pads of each I2C block.
    with_i2c: [u64; 2],
    /// Pads whose interrupt is there exactly when nothing asks for it (INTR_OVER).
    contrary: u64,
    /// Voltage of the pads' supply.
    pub supply: f64,
    /// What reaches the pads.
    out: u64,
    enable: u64,
    shown: [Pad; PADS],
    /// Pads that show a voltage above zero, which is that of the supply.
    lifted: u64,
    /// Pads the board has given a level, and the level.
    wired: u64,
    outside: u64,
    level: u64,
    /// The voltage the board has last put on each pad.
    volts: [f64; GPIOS],
    /// The level behind the input buffer, with the latest changes and their cycles.
    input: u64,
    history: [(u64, u64); HISTORY],
    latest: usize,
    /// Pads whose change ends a run, and the one that did.
    pub stop_on: u64,
    pub stopped: Option<u8>,
}

impl Pins {
    pub fn new() -> Pins {
        Pins {
            sio_out: 0,
            sio_enable: 0,
            with_pwm: 0,
            with_pio: [0; 2],
            with_i2c: [0; 2],
            contrary: 0,
            supply: 3.3,
            out: 0,
            enable: 0,
            shown: [Pad::default(); PADS],
            lifted: 0,
            wired: 0,
            outside: 0,
            level: 0,
            volts: [0.0; GPIOS],
            input: 0,
            history: [(0, 0); HISTORY],
            latest: 0,
            stop_on: 0,
            stopped: None,
        }
    }

    /// The input as the processors see it, two cycles late but for the pads in `bypass`.
    pub fn synchronised(&self, now: u64, bypass: u64) -> u64 {
        let seen_at = now.saturating_sub(SYNCHRONISER);
        let late = (0..HISTORY)
            .map(|back| self.history[(self.latest + HISTORY - back) % HISTORY])
            .find(|change| change.0 <= seen_at)
            .map_or(self.history[(self.latest + 1) % HISTORY].1, |change| change.1);
        late & !bypass | self.input & bypass
    }

    /// The processors see the present input, and will until it changes.
    pub fn settled(&self, now: u64) -> bool {
        self.last_change() + SYNCHRONISER <= now
    }

    /// The cycle in which an input last changed.
    pub fn last_change(&self) -> u64 {
        self.history[self.latest].0
    }

    pub fn pad(&self, pad: usize) -> Pad {
        self.shown.get(pad).copied().unwrap_or_default()
    }

    /// What the ADC finds on a pad.
    pub fn volts(&self, pad: usize) -> f64 {
        self.volts[pad]
    }

    /// The board's pads keep nothing without power.
    pub fn all_released(&mut self) {
        (self.out, self.enable) = (0, 0);
        self.shown = [Pad::default(); PADS];
        self.lifted = 0;
    }

    pub fn flash_connected(&self) -> bool {
        self.enable >> HIGH_PADS & 3 == 3
    }
}

/// Where the registers of a pad are: the block of its CTRL and the offset of STATUS, then the
/// block and offset of its electrical settings, which come in another order for the flash.
fn places(pad: usize) -> ((usize, u32), (usize, u32)) {
    if pad < HIGH_PADS {
        let pad = pad as u32;
        return ((id::IO_BANK0, 8 * pad), (id::PADS_BANK0, pads_bank0::GPIO0 + 4 * pad));
    }
    let settings = [
        pads_qspi::GPIO_QSPI_SCLK,
        pads_qspi::GPIO_QSPI_SS,
        pads_qspi::GPIO_QSPI_SD0,
        pads_qspi::GPIO_QSPI_SD1,
        pads_qspi::GPIO_QSPI_SD2,
        pads_qspi::GPIO_QSPI_SD3,
    ];
    let pad = pad - HIGH_PADS;
    ((id::IO_QSPI, 8 * pad as u32), (id::PADS_QSPI, settings[pad]))
}

fn all_pads() -> impl Iterator<Item = usize> {
    (0..GPIOS).chain(HIGH_PADS..PADS)
}

/// Pads with an even number.
const SDA_PADS: u64 = 0x5555_5555_5555_5555;

/// The I2C block of a pad and whether it is its SCL, datasheet table 278.
fn i2c_signal(pad: usize) -> (usize, bool) {
    (pad / 2 % 2, pad % 2 == 1)
}

/// Overrides of a signal: as it is, inverted, low, high.
fn overridden(value: bool, how: u32) -> bool {
    [value, !value, false, true][how as usize & 3]
}

impl Soc {
    fn control(&self, pad: usize) -> u32 {
        let (block, status) = places(pad).0;
        self.value(block, status + 4)
    }

    fn settings(&self, pad: usize) -> u32 {
        let (block, offset) = places(pad).1;
        self.value(block, offset)
    }

    /// The input buffer or the driver of a pad is on, which an analogue input does not want.
    pub fn pad_is_digital(&self, pad: usize) -> bool {
        self.settings(pad) & INPUT_ENABLE != 0 || self.pins.enable >> pad & 1 != 0
    }

    /// Output and output enable that the selected block asks for.
    fn wanted(&self, pad: usize) -> (bool, bool) {
        let bit = |mask: u64| mask >> pad & 1 != 0;
        match self.control(pad) & 31 {
            SIO => (bit(self.pins.sio_out), bit(self.pins.sio_enable)),
            SPI if pad < GPIOS => {
                let (n, signal) = spi::signal(pad);
                self.spi_output(n, signal)
            }
            UART if pad < GPIOS => {
                let (n, signal) = uart::signal(pad);
                self.uart_output(n, signal)
            }
            PWM if pad < GPIOS => self.pwm_output(pad),
            // Open drain: the output stays low and the block switches it on to pull.
            I2C if pad < GPIOS => {
                let (n, clock) = i2c_signal(pad);
                let block = &self.i2c[n];
                (false, if clock { block.scl_low } else { block.sda_low })
            }
            select @ PIO0..=PIO1 if pad < GPIOS => {
                let pio = &self.pio[(select - PIO0) as usize];
                (bit(pio.out as u64), bit(pio.enable as u64))
            }
            CLOCK => match CLOCK_PADS.iter().position(|&output| output == pad) {
                Some(output) => (self.clock_level(output), true),
                None => (false, false),
            },
            // The controller drives clock and select; the flash is modelled behind it.
            XIP if pad >= HIGH_PADS => (pad == SELECT, pad <= SELECT),
            _ => (false, false),
        }
    }

    /// The clock pads whose edges are asked for: only they cost events. A clock output that
    /// nobody waits for stays low.
    fn watched_clocks(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        CLOCK_PADS
            .into_iter()
            .enumerate()
            .filter(|&(_, pad)| self.pins.stop_on >> pad & 1 != 0 && self.control(pad) & 31 == CLOCK)
    }

    /// Half periods of a clock output gone by now.
    fn clock_halves(&self, output: usize) -> u128 {
        let (hz, from) = self.clock_output(output);
        self.time().saturating_sub(from) as u128 * 2 * hz as u128 / SEC as u128
    }

    fn clock_level(&self, output: usize) -> bool {
        let watched = self.watched_clocks().any(|(watched, _)| watched == output);
        watched && self.clock_halves(output) % 2 == 1
    }

    /// Brings the watched clock pads up to date and asks for their next edge.
    pub fn clock_outputs_due(&mut self) {
        let (mut pads, mut next) = (0, NEVER);
        for (output, pad) in self.watched_clocks() {
            pads |= 1 << pad;
            let (hz, from) = self.clock_output(output);
            if hz != 0 {
                let edge = (self.clock_halves(output) + 1) * SEC as u128;
                next = next.min(from + edge.div_ceil(2 * hz as u128) as Ps);
            }
        }
        self.arm(crate::soc::Source::ClockOutput, next);
        self.refresh_pads(pads);
    }

    /// Takes over new outputs of SIO.
    pub fn set_outputs(&mut self, out: u64, enable: u64) {
        let changed = self.pins.sio_out ^ out | self.pins.sio_enable ^ enable;
        (self.pins.sio_out, self.pins.sio_enable) = (out, enable);
        self.refresh_pads(changed);
    }

    /// Level of a UART's input: high if any of its pads is, `idle` if it has none.
    pub fn uart_input(&self, n: usize, signal: Signal, idle: bool) -> bool {
        let mut pads = self
            .uart_pads(n)
            .filter(|&pad| uart::signal(pad).1 == signal)
            .peekable();
        match pads.peek() {
            None => idle,
            Some(_) => pads.any(|pad| self.pins.input >> pad & 1 != 0),
        }
    }

    /// Level of an SPI's input: high if any of its pads is.
    pub fn spi_input(&self, n: usize, wanted: spi::Signal) -> bool {
        self.spi_pads(n)
            .any(|pad| spi::signal(pad).1 == wanted && self.pins.input >> pad & 1 != 0)
    }

    /// The pads that carry one signal of an SPI.
    pub fn spi_pads_of(&self, n: usize, wanted: spi::Signal) -> impl Iterator<Item = usize> + '_ {
        self.spi_pads(n).filter(move |&pad| spi::signal(pad).1 == wanted)
    }

    /// A pad that shows what its block asks for, and that no pin interrupt watches.
    pub fn pad_is_plain(&self, pad: usize) -> bool {
        let shift = Self::interrupt_place(pad).2;
        let listened = (0..3).any(|listener| {
            let (enable, force) = self.interrupt_choice(listener, pad);
            (enable | force) >> shift & 0xF != 0
        });
        // No override of output, output enable or input, datasheet 2.19.6.1.
        let overrides = self.control(pad) & (3 << 8 | 3 << 12 | 3 << 16);
        !listened && overrides == 0 && self.settings(pad) & OUTPUT_DISABLE == 0
    }

    fn spi_pads(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        (0..GPIOS).filter(move |&pad| spi::signal(pad).0 == n && self.control(pad) & 31 == SPI)
    }

    pub fn refresh_spi_pads(&mut self, n: usize) {
        let pads = self.spi_pads(n).fold(0, |pads, pad| pads | 1 << pad);
        self.refresh_pads(pads);
    }

    /// SDA and SCL of an I2C block: high if any of its pads is, low without one.
    pub fn i2c_lines(&self, n: usize) -> (bool, bool) {
        let high = self.pins.input & self.pins.with_i2c[n];
        (high & SDA_PADS != 0, high & !SDA_PADS != 0)
    }

    pub fn refresh_i2c_pads(&mut self, n: usize) {
        self.refresh_pads(self.pins.with_i2c[n]);
    }

    /// A pad that detects VBUS (GPIO1 and every third one after it, datasheet table 278) is high.
    pub fn usb_vbus_pad(&self) -> bool {
        let mut pads = (1..GPIOS).step_by(3).filter(|&pad| self.control(pad) & 31 == USB);
        pads.any(|pad| self.pins.input >> pad & 1 != 0)
    }

    /// Level of input B of a PWM slice.
    pub fn pwm_input(&self, slice: usize) -> bool {
        let mut pads = (0..GPIOS).filter(|&pad| self.pins.with_pwm >> pad & 1 != 0);
        pads.any(|pad| pwm::channel(pad) == (slice, 1) && self.pins.input >> pad & 1 != 0)
    }

    fn uart_pads(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        (0..GPIOS).filter(move |&pad| uart::signal(pad).0 == n && self.control(pad) & 31 == UART)
    }

    pub fn refresh_uart_pads(&mut self, n: usize) {
        let pads = self.uart_pads(n).fold(0, |pads, pad| pads | 1 << pad);
        self.refresh_pads(pads);
    }

    /// Works out pads again after something behind them changed.
    pub fn refresh_pads(&mut self, mut pads: u64) {
        while pads != 0 {
            let pad = pads.trailing_zeros() as usize;
            pads &= pads - 1;
            if !(GPIOS..HIGH_PADS).contains(&pad) {
                self.refresh_pad(pad);
            }
        }
    }

    fn refresh_pad(&mut self, pad: usize) {
        let (control, settings, bit) = (self.control(pad), self.settings(pad), 1u64 << pad);
        let (out, enable) = self.wanted(pad);
        let out = overridden(out, control >> 8);
        let enable = overridden(enable, control >> 12) && settings & OUTPUT_DISABLE == 0;
        let supply = self.pins.supply;
        let to = |high: bool| if high { supply } else { 0.0 };
        let pull = match settings & (PULL_UP | PULL_DOWN) {
            PULL_UP => Some(true),
            PULL_DOWN => Some(false),
            // With both the pad keeps its level.
            0 => None,
            _ => Some(self.pins.level & bit != 0),
        };
        let shown = Pad {
            drive: enable.then(|| Source {
                volts: to(out),
                ohms: DRIVER_VOLTS / DRIVER_AMPS[(settings >> 4 & 3) as usize],
            }),
            pull: pull.map(|high| Source {
                volts: to(high),
                ohms: PULL_OHMS,
            }),
        };
        self.pins.out = self.pins.out & !bit | (out as u64) << pad;
        self.pins.enable = self.pins.enable & !bit | (enable as u64) << pad;
        let before = std::mem::replace(&mut self.pins.shown[pad], shown);
        let lifted = [shown.drive, shown.pull]
            .into_iter()
            .flatten()
            .any(|source| source.volts != 0.0);
        self.pins.lifted = self.pins.lifted & !bit | (lifted as u64) << pad;
        if before != shown {
            self.pad_shows(pad, shown);
        }
        // Until the board says otherwise, a driven pad has the level it is driven to.
        let level = match pull {
            _ if enable && before.drive != shown.drive => out,
            _ if enable => self.pins.level & bit != 0,
            _ if self.pins.wired & bit != 0 => self.pins.outside & bit != 0,
            Some(high) => high,
            None => self.pins.level & bit != 0,
        };
        self.set_level(pad, level);
    }

    /// The voltage on a pad, from the board. Datasheet table 624: low up to 0.8 V, high from
    /// 2.0 V with a 3.3 V supply; in between the input keeps its level.
    pub fn set_pad_volts(&mut self, pad: usize, volts: f64) {
        let supply = self.pins.supply;
        let level = self.pins.level >> pad & 1 != 0;
        let high = volts >= supply * (2.0 / 3.3) || volts > supply * (0.8 / 3.3) && level;
        if let Some(kept) = self.pins.volts.get_mut(pad) {
            *kept = volts;
        }
        self.pins.wired |= 1 << pad;
        self.pins.outside = self.pins.outside & !(1 << pad) | (high as u64) << pad;
        self.set_level(pad, high);
    }

    fn set_level(&mut self, pad: usize, high: bool) {
        let bit = 1u64 << pad;
        self.pins.level = self.pins.level & !bit | (high as u64) << pad;
        let buffered = high && self.settings(pad) & INPUT_ENABLE != 0;
        let input = overridden(buffered, self.control(pad) >> 16);
        let inputs = self.pins.input & !bit | (input as u64) << pad;
        if inputs == self.pins.input {
            return;
        }
        self.pins.input = inputs;
        if self.pins.history[self.pins.latest].0 != self.now {
            self.pins.latest = (self.pins.latest + 1) % HISTORY;
        }
        self.pins.history[self.pins.latest] = (self.now, inputs);
        // Edges stay in the raw interrupt register until the program clears them.
        let (block, word, shift) = Self::interrupt_place(pad);
        let edges = self.value(block, word) | (if input { 8 } else { 4 }) << shift;
        self.set_value(block, word, edges);
        // The input counts only for who enabled one of the four bits.
        let enabled = (0..3).any(|listener| self.interrupt_choice(listener, pad).0 >> shift & 0xF != 0);
        if enabled || self.is_dormant() {
            self.pad_interrupts();
        }
        if pad < GPIOS {
            self.pio_input_changed(pad, input);
        }
        if self.pins.with_pwm & bit != 0 && pad % 2 == 1 {
            self.pwm_input_changed(pwm::channel(pad).0);
        }
        if pad < GPIOS && self.control(pad) & 31 == SPI {
            let (n, signal) = spi::signal(pad);
            self.spi_input_changed(n, signal);
        }
        if pad < GPIOS && self.control(pad) & 31 == I2C {
            self.i2c_input_changed(i2c_signal(pad).0);
        }
        if pad < GPIOS && self.control(pad) & 31 == UART {
            let (n, signal) = uart::signal(pad);
            if matches!(signal, Signal::Rx | Signal::Cts) {
                self.uart_input_changed(n);
            }
        }
    }

    /// The raw interrupt register with the four bits of a pad, and where in it.
    fn interrupt_place(pad: usize) -> (usize, u32, u32) {
        if pad < HIGH_PADS {
            (
                id::IO_BANK0,
                io_bank0::INTR0 + 4 * (pad as u32 / 8),
                4 * (pad as u32 % 8),
            )
        } else {
            (id::IO_QSPI, io_qspi::INTR, 4 * (pad - HIGH_PADS) as u32)
        }
    }

    /// What asks for attention at a pad: low, high, falling and rising edge.
    fn raw_interrupts(&self, pad: usize) -> u32 {
        let (block, word, shift) = Self::interrupt_place(pad);
        let edges = self.value(block, word) >> shift & 0xC;
        let level = if self.pins.input >> pad & 1 != 0 { 2 } else { 1 };
        edges | level
    }

    /// The same for one of three listeners: both processors and the wake-up from dormant mode.
    fn wanted_interrupts(&self, listener: u32, pad: usize) -> u32 {
        let (enable, force) = self.interrupt_choice(listener, pad);
        let shift = Self::interrupt_place(pad).2;
        self.raw_interrupts(pad) & (enable >> shift & 0xF) | force >> shift & 0xF
    }

    /// The registers of a listener that enable and force the interrupts of a pad and its up to
    /// seven neighbours.
    fn interrupt_choice(&self, listener: u32, pad: usize) -> (u32, u32) {
        let (block, word, _) = Self::interrupt_place(pad);
        let (enable, force) = match block {
            id::IO_BANK0 => {
                let first = io_bank0::PROC0_INTE0 + 0x30 * listener + (word - io_bank0::INTR0);
                (first, first + 0x10)
            }
            _ => {
                let first = io_qspi::PROC0_INTE + 0xC * listener;
                (first, first + 4)
            }
        };
        (self.value(block, enable), self.value(block, force))
    }

    /// Whether any of up to eight pads that share a register asks a processor for attention.
    fn pads_ask(&self, core: u32, mut pads: std::ops::Range<usize>) -> bool {
        if self.interrupt_choice(core, pads.start) == (0, 0) {
            return self.pins.contrary & ((1 << pads.end) - (1 << pads.start)) != 0;
        }
        pads.any(|pad| {
            let asks = self.wanted_interrupts(core, pad) != 0;
            overridden(asks, self.control(pad) >> 28)
        })
    }

    fn pad_interrupts(&mut self) {
        for (line, first, end) in [(irq::IO_IRQ_BANK0, 0, GPIOS), (irq::IO_IRQ_QSPI, HIGH_PADS, PADS)] {
            for core in 0..2 {
                let mut groups = (first..end).step_by(8);
                let high = groups.any(|pad| self.pads_ask(core as u32, pad..end.min(pad + 8)));
                self.set_line_of(core, line, high);
            }
        }
        if self.is_dormant() && all_pads().any(|pad| self.wanted_interrupts(2, pad) != 0) {
            self.wake_oscillators();
        }
    }

    pub fn reset_pins(&mut self) {
        (self.pins.with_pwm, self.pins.with_pio) = (0, [0; 2]);
        for pad in all_pads() {
            self.control_changed(pad);
        }
        for pad in all_pads() {
            self.refresh_pad(pad);
        }
        self.pad_interrupts();
        self.window_changed();
    }

    pub fn read_io(&mut self, block: usize, offset: u32) -> Option<u32> {
        let (first, count, raw, words) = match block {
            id::IO_BANK0 => (0, GPIOS, io_bank0::INTR0, 4),
            _ => (HIGH_PADS, PADS - HIGH_PADS, io_qspi::INTR, 1),
        };
        let word = offset as usize / 4;
        if word < 2 * count {
            return (word.is_multiple_of(2)).then(|| self.pad_status(first + word / 2));
        }
        if offset < raw {
            return None;
        }
        // After the raw registers each of the three listeners has enable, force and status.
        let register = (offset - raw) / 4;
        let (group, word) = (register / words, (register % words) as usize);
        let collect = |bits: &dyn Fn(usize) -> u32| {
            (0..8).fold(0, |all, i| {
                let pad = 8 * word + i;
                all | if pad < count { bits(first + pad) << (4 * i) } else { 0 }
            })
        };
        match group {
            0 => Some(collect(&|pad| self.raw_interrupts(pad))),
            3 | 6 | 9 => Some(collect(&|pad| self.wanted_interrupts(group / 3 - 1, pad))),
            _ => None,
        }
    }

    fn pad_status(&self, pad: usize) -> u32 {
        let (out, enable) = self.wanted(pad);
        let bit = |mask: u64| (mask >> pad & 1) as u32;
        let buffered = bit(self.pins.level) & (self.settings(pad) & INPUT_ENABLE != 0) as u32;
        let asks = self.wanted_interrupts(0, pad) | self.wanted_interrupts(1, pad) != 0;
        (out as u32) << 8
            | bit(self.pins.out) << 9
            | (enable as u32) << 12
            | bit(self.pins.enable) << 13
            | buffered << 17
            | bit(self.pins.input) << 19
            | (asks as u32) << 24
            | (overridden(asks, self.control(pad) >> 28) as u32) << 26
    }

    /// Keeps the masks that follow from the CTRL register of a pad.
    fn control_changed(&mut self, pad: usize) {
        let (control, bit) = (self.control(pad), 1u64 << pad);
        for (n, pads) in self.pins.with_i2c.iter_mut().enumerate() {
            let shows = pad < GPIOS && control & 31 == I2C && i2c_signal(pad).0 == n;
            *pads = *pads & !bit | (shows as u64) << pad;
        }
        // Inverted, or always high.
        self.pins.contrary = self.pins.contrary & !bit | (control as u64 >> 28 & 1) << pad;
    }

    pub fn write_io(&mut self, block: usize, offset: u32) {
        let (first, count) = match block {
            id::IO_BANK0 => (0, GPIOS),
            _ => (HIGH_PADS, PADS - HIGH_PADS),
        };
        let pad = first + offset as usize / 8;
        if pad < first + count {
            let shows = |select: u32| ((pad < GPIOS && self.control(pad) & 31 == select) as u64) << pad;
            let (pwm, pio) = (shows(PWM), [shows(PIO0), shows(PIO1)]);
            let others = !(1 << pad);
            self.pins.with_pwm = self.pins.with_pwm & others | pwm;
            self.pins.with_pio = [0, 1].map(|n| self.pins.with_pio[n] & others | pio[n]);
            self.control_changed(pad);
            self.refresh_pad(pad);
            self.plan_pwm();
            self.clock_outputs_due();
            if pad == SELECT {
                self.select_moved();
            } else if pad > SELECT {
                self.window_changed();
            }
        }
        self.pad_interrupts();
    }

    pub fn write_pads(&mut self, block: usize, offset: u32) {
        if let Some(pad) = all_pads().find(|&pad| places(pad).1 == (block, offset)) {
            self.refresh_pad(pad);
        }
    }

    /// The supply of the pads is no longer `before`. Boards change it a little all the time, so
    /// only the pads that show it are worked out again.
    pub fn supply_changed(&mut self, before: f64) {
        if before == self.pins.supply {
            return;
        }
        // Without supply no pad shows a voltage.
        if before == 0.0 || self.pins.supply == 0.0 {
            return self.refresh_pads(!0 >> (64 - PADS));
        }
        let mut pads = self.pins.lifted;
        while pads != 0 {
            let pad = pads.trailing_zeros() as usize;
            pads &= pads - 1;
            self.lift_pad(pad);
        }
    }

    /// What `refresh_pad` does if nothing but the supply changed.
    fn lift_pad(&mut self, pad: usize) {
        let mut shown = self.pins.shown[pad];
        for source in [&mut shown.drive, &mut shown.pull].into_iter().flatten() {
            if source.volts != 0.0 {
                source.volts = self.pins.supply;
            }
        }
        let driven = shown.drive != self.pins.shown[pad].drive;
        self.pins.shown[pad] = shown;
        self.pad_shows(pad, shown);
        if driven {
            self.set_level(pad, true);
        }
    }

    /// Tells the board what a pad shows now.
    fn pad_shows(&mut self, pad: usize, shown: Pad) {
        if pad >= GPIOS {
            return;
        }
        self.emit(Event::Pad {
            pin: pad as u8,
            pad: shown,
        });
        if self.pins.stop_on >> pad & 1 != 0 {
            self.pins.stopped = Some(pad as u8);
            self.attention = true;
        }
    }
}
