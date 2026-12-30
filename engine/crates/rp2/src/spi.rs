//! The two SPI blocks, ARM PL022, datasheet 4.4. A master puts every clock edge on the pads at
//! its time and samples its input there; a slave follows the edges of the pads it is given.

use crate::registers::{id, irq, spi0 as spi};
use crate::soc::{Soc, Source};
use silicon::chip::{BitRow, BitWires, Severity};
use silicon::time::{Ps, NEVER, SEC};
use std::collections::VecDeque;

// Interrupt bits
const OVERRUN: u32 = 1;
const RX_TIMEOUT: u32 = 1 << 1;
const RX: u32 = 1 << 2;
const TX: u32 = 1 << 3;

// Bits of SSPCR1
const LOOPBACK: u32 = 1;
const ENABLE: u32 = 1 << 1;
const SLAVE: u32 = 1 << 2;
const SLAVE_SILENT: u32 = 1 << 3;

// Bits of SSPCR0
const FORMAT: u32 = 3 << 4;
const POLARITY: u32 = 1 << 6;
const PHASE: u32 = 1 << 7;

/// Both queues, datasheet 4.4.2.
const DEPTH: usize = 8;
/// The queues ask for attention when half full or half empty.
const HALF: usize = DEPTH / 2;
/// Bit periods without a new word after which waiting ones are reported, datasheet 4.4.4.
const TIMEOUT_BITS: u64 = 32;

const SOURCES: [Source; 2] = [Source::Spi0, Source::Spi1];

/// What a pad with the SPI function carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Rx,
    Select,
    Clock,
    Tx,
}

/// The SPI and signal of a pad, datasheet table 278.
pub fn signal(pad: usize) -> (usize, Signal) {
    let signals = [Signal::Rx, Signal::Select, Signal::Clock, Signal::Tx];
    (pad / 8 % 2, signals[pad % 4])
}

/// A word a master is shifting. It goes in half bit periods: an odd step is the leading edge
/// of the clock, an even one the trailing edge.
#[derive(Clone, Copy)]
struct Frame {
    start: Ps,
    step: u32,
    bits: u32,
    /// Data changes on the leading edge and is sampled on the trailing one (SPH).
    late: bool,
    sent: u32,
    received: u32,
    /// Cycles of clk_peri in a bit, and its frequency.
    divisor: u64,
    hz: u64,
    /// The byte that begins goes out as one row of bits on these pads.
    row: Option<BitWires>,
}

impl Frame {
    fn time(&self, step: u32) -> Ps {
        self.start + (step as u128 * self.divisor as u128 * SEC as u128 / (2 * self.hz as u128)) as Ps
    }

    /// The step that comes next: a row ends with the last edge that samples it.
    fn target(&self) -> u32 {
        self.step + if self.row.is_some() { 15 + self.late as u32 } else { 1 }
    }
}

/// Where a slave is in the word on the wire.
#[derive(Clone, Copy, Default)]
struct Shift {
    received: u32,
    count: u32,
    sending: u32,
    left: u32,
    /// The word going out is still the first of the queue.
    queued: bool,
}

pub struct Spi {
    tx: VecDeque<u16>,
    rx: VecDeque<u16>,
    frame: Option<Frame>,
    shift: Shift,
    /// What a master drives: select (active low on the pad) and clock away from its rest.
    selected: bool,
    clock: bool,
    line: bool,
    /// When the words in the receive queue are reported as waiting.
    timeout: Ps,
}

impl Spi {
    pub fn new() -> Spi {
        Spi {
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            frame: None,
            shift: Shift::default(),
            selected: false,
            clock: false,
            line: false,
            timeout: NEVER,
        }
    }
}

impl Soc {
    fn spi_value(&self, n: usize, offset: u32) -> u32 {
        self.value(id::SPI0 + n, offset)
    }

    fn spi_has(&self, n: usize, bits: u32) -> bool {
        self.spi_value(n, spi::SSPCR1) & bits == bits
    }

    pub fn reset_spi(&mut self, n: usize) {
        self.spi[n] = Spi::new();
        self.spi_settled(n);
    }

    fn spi_bits(&self, n: usize) -> u32 {
        (self.spi_value(n, spi::SSPCR0) & 15) + 1
    }

    /// Clock polarity and phase; they are for the Motorola format only.
    fn spi_mode(&self, n: usize) -> (bool, bool) {
        let control = self.spi_value(n, spi::SSPCR0);
        let motorola = control & FORMAT == 0;
        (motorola && control & POLARITY != 0, motorola && control & PHASE != 0)
    }

    /// Cycles of clk_peri in a bit, datasheet 4.4.3.4, and its frequency.
    fn spi_rate(&self, n: usize) -> Option<(u64, u64)> {
        let prescale = self.spi_value(n, spi::SSPCPSR) as u64;
        let divisor = prescale * (1 + (self.spi_value(n, spi::SSPCR0) >> 8 & 0xFF) as u64);
        let hz = self.clocks.peri;
        (hz != 0 && divisor != 0).then_some((divisor, hz))
    }

    fn spi_bit_time(&self, n: usize) -> Option<Ps> {
        self.spi_rate(n)
            .map(|(divisor, hz)| (divisor as u128 * SEC as u128 / hz as u128) as Ps)
    }

    /// Sets bits of the raw interrupt register or takes them back.
    fn spi_raw(&mut self, n: usize, bits: u32, on: bool) {
        let raw = self.spi_value(n, spi::SSPRIS);
        self.set_value(id::SPI0 + n, spi::SSPRIS, if on { raw | bits } else { raw & !bits });
    }

    /// Brings interrupt, pads and deadline in line with the state.
    fn spi_settled(&mut self, n: usize) {
        self.spi_raw(n, RX, self.spi[n].rx.len() >= HALF);
        self.spi_raw(n, TX, self.spi[n].tx.len() <= HALF);
        let raw = self.spi_value(n, spi::SSPRIS);
        let status = raw & self.spi_value(n, spi::SSPIMSC);
        self.set_line(irq::SPI0_IRQ + n as u32, status != 0);
        self.refresh_spi_pads(n);

        let edge = self.spi[n].frame.map_or(NEVER, |frame| frame.time(frame.target()));
        let timeout = match self.spi[n].rx.is_empty() || raw & RX_TIMEOUT != 0 {
            true => NEVER,
            false => self.spi[n].timeout,
        };
        self.arm(SOURCES[n], edge.min(timeout));
    }

    /// Level and output enable of a pad of an SPI.
    pub fn spi_output(&self, n: usize, signal: Signal) -> (bool, bool) {
        let slave = self.spi_has(n, SLAVE);
        match signal {
            Signal::Rx => (false, false),
            Signal::Select => (!self.spi[n].selected, !slave),
            Signal::Clock => (self.spi_mode(n).0 != self.spi[n].clock, !slave),
            // A slave lets its output go unless it is selected.
            Signal::Tx => {
                let silent = slave && (self.spi_has(n, SLAVE_SILENT) || self.spi_input(n, Signal::Select));
                (self.spi[n].line, !silent)
            }
        }
    }

    fn spi_receives(&self, n: usize) -> u32 {
        if self.spi_has(n, LOOPBACK) {
            self.spi[n].line as u32
        } else {
            self.spi_input(n, Signal::Rx) as u32
        }
    }

    /// A master takes the next word, if it can.
    fn spi_start(&mut self, n: usize) {
        // With late data the select stays low for a while, and a new word goes on from there.
        let free = self.spi[n]
            .frame
            .is_none_or(|frame| frame.late && frame.step >= 2 * frame.bits);
        if !free || !self.spi_has(n, ENABLE) || self.spi_has(n, SLAVE) || self.spi[n].tx.is_empty() {
            return;
        }
        let Some((divisor, hz)) = self.spi_rate(n) else {
            self.note(Severity::Warning, "spi-no-clock", n as u32, || {
                format!("SPI{n} has data to send but no clock: clk_peri or SSPCPSR is 0")
            });
            return;
        };
        let Some(word) = self.spi[n].tx.pop_front() else {
            return;
        };
        if self.spi_value(n, spi::SSPCR0) & FORMAT != 0 {
            self.note(Severity::Note, "unmodelled-mode", (id::SPI0 + n) as u32, || {
                format!("SPI{n}: only the Motorola frame format is simulated; the pads show that one")
            });
        }
        let (bits, late) = (self.spi_bits(n), self.spi_mode(n).1);
        let sent = word as u32 & ((1 << bits) - 1);
        let row = self.spi_passing(n);
        self.spi[n].frame = Some(Frame {
            start: self.time(),
            step: 0,
            bits,
            late,
            sent,
            received: 0,
            divisor,
            hz,
            row,
        });
        self.spi[n].selected = true;
        if !late && row.is_none() {
            self.spi[n].line = sent >> (bits - 1) != 0;
        }
    }

    /// The clock and data pads of a master, if a byte may go out as one row of bits: the word has
    /// whole bytes, each signal is on one pad as it is, nothing inside the chip listens there, and
    /// nothing is read from a pad.
    fn spi_passing(&self, n: usize) -> Option<BitWires> {
        // Nearly always there is nothing to look at.
        if self.passing.is_empty() {
            return None;
        }
        // A state machine may read any pad.
        let watched = self.pio.iter().any(|pio| pio.running());
        if watched || self.spi_has(n, LOOPBACK) || !self.spi_bits(n).is_multiple_of(8) {
            return None;
        }
        if self.spi_pads_of(n, Signal::Rx).next().is_some() {
            return None;
        }
        let only = |wanted| {
            let mut pads = self.spi_pads_of(n, wanted);
            let (pad, None) = (pads.next()?, pads.next()) else {
                return None;
            };
            self.pad_is_plain(pad).then_some(pad as u8)
        };
        let (polarity, late) = self.spi_mode(n);
        let wires = BitWires {
            clock: only(Signal::Clock)?,
            data: only(Signal::Tx)?,
            rising: polarity == late,
        };
        self.passing.contains(&wires).then_some(wires)
    }

    /// Hands over eight bits of a word, at the moment of the last one.
    fn spi_row(&mut self, n: usize, frame: &mut Frame, wires: BitWires) {
        let first = (frame.step - 15 - frame.late as u32) / 2;
        let bits = frame.sent >> (frame.bits - first - 8) & 0xff;
        // No pad is read: the input rests low.
        frame.received <<= 8;
        if first + 8 == frame.bits {
            self.spi[n].line = bits & 1 != 0;
        }
        self.rows.push(BitRow {
            t: self.time(),
            wires,
            bits,
            count: 8,
        });
        if self.pins.stop_on >> wires.clock & 1 != 0 {
            self.pins.stopped = Some(wires.clock);
            self.attention = true;
        }
    }

    pub fn spi_due(&mut self, n: usize) {
        let now = self.time();
        if self.spi[n].frame.is_some_and(|frame| frame.time(frame.target()) <= now) {
            self.spi_step(n);
        }
        if !self.spi[n].rx.is_empty() && self.spi[n].timeout <= now {
            self.spi[n].timeout = NEVER;
            self.spi_raw(n, RX_TIMEOUT, true);
        }
        self.spi_settled(n);
    }

    /// The next half bit of a master. Datasheet 4.4.3.9 to 4.4.3.14.
    fn spi_step(&mut self, n: usize) {
        let Some(mut frame) = self.spi[n].frame else { return };
        frame.step = frame.target();
        let (step, last) = (frame.step, 2 * frame.bits);
        let row = frame.row.take();
        // A byte is done: the next one may be a row.
        let next = (step.is_multiple_of(16) && step < last)
            .then(|| self.spi_passing(n))
            .flatten();
        if let Some(wires) = row {
            self.spi_row(n, &mut frame, wires);
        } else if step <= last {
            let leading = step % 2 == 1;
            self.spi[n].clock = leading;
            if leading != frame.late {
                frame.received = frame.received << 1 | self.spi_receives(n);
            } else if step < last && next.is_none() {
                let bit = frame.bits - 1 - step / 2;
                self.spi[n].line = frame.sent >> bit & 1 != 0;
            }
        }
        // After the trailing edge of a byte that went bit by bit, or right after a row of late data.
        frame.row = next;
        self.spi[n].frame = Some(frame);
        if step == last {
            self.spi_accept(n, frame.received);
            if frame.late {
                // The last edge is on the pads before the next word begins.
                self.refresh_spi_pads(n);
                self.spi_start(n);
            }
        } else if step == last + 1 && !frame.late {
            // Between words the select is high for a while.
            self.spi[n].selected = false;
        } else if step == last + 2 {
            self.spi[n].selected = false;
            self.spi[n].frame = None;
            self.spi_start(n);
        }
    }

    fn spi_accept(&mut self, n: usize, word: u32) {
        if self.spi[n].rx.len() >= DEPTH {
            self.spi_raw(n, OVERRUN, true);
            self.note(Severity::Note, "spi-overrun", n as u32, || {
                format!("SPI{n} received a word while its queue was full: the word is lost")
            });
        } else {
            self.spi[n].rx.push_back(word as u16);
        }
        self.spi[n].timeout = self
            .spi_bit_time(n)
            .map_or(NEVER, |bit| self.time() + TIMEOUT_BITS * bit);
    }

    /// A slave puts its next bit on the pad.
    fn spi_put(&mut self, n: usize) {
        if self.spi[n].shift.left == 0 {
            // It leaves the queue with its first clock: the select may still take it back.
            let word = self.spi[n].tx.front().copied();
            let bits = self.spi_bits(n);
            let shift = &mut self.spi[n].shift;
            (shift.sending, shift.left, shift.queued) = (word.unwrap_or(0) as u32, bits, word.is_some());
        }
        let shift = &mut self.spi[n].shift;
        shift.left -= 1;
        self.spi[n].line = shift.sending >> shift.left & 1 != 0;
    }

    fn spi_sample(&mut self, n: usize) {
        if std::mem::take(&mut self.spi[n].shift.queued) {
            self.spi[n].tx.pop_front();
        }
        let (bit, bits) = (self.spi_receives(n), self.spi_bits(n));
        let shift = &mut self.spi[n].shift;
        shift.received = shift.received << 1 | bit;
        shift.count += 1;
        if shift.count >= bits {
            let word = std::mem::take(&mut shift.received) & ((1 << bits) - 1);
            shift.count = 0;
            self.spi_accept(n, word);
        }
    }

    /// The level of an input pad has changed. Only a slave does something at once.
    pub fn spi_input_changed(&mut self, n: usize, signal: Signal) {
        if !self.spi_has(n, SLAVE | ENABLE) || !matches!(signal, Signal::Select | Signal::Clock) {
            return;
        }
        let selected = !self.spi_input(n, Signal::Select);
        let (polarity, late) = self.spi_mode(n);
        if signal == Signal::Select {
            self.spi[n].shift = Shift::default();
            if selected && !late {
                self.spi_put(n);
            }
        } else if selected {
            let leading = self.spi_input(n, Signal::Clock) != polarity;
            if leading != late {
                self.spi_sample(n);
            } else {
                self.spi_put(n);
            }
        }
        self.spi_settled(n);
        // This comes from outside, so the DMA has to be told here.
        if self.dma.active() {
            self.plan_dma();
        }
    }

    /// The cycle in which a request to the DMA is there: transmitter and receiver of both SPIs.
    pub fn spi_requests(&self, which: u32) -> u64 {
        let (n, receives) = (which as usize / 2, !which.is_multiple_of(2));
        let enabled = self.spi_value(n, spi::SSPDMACR) >> (!receives as u32) & 1 != 0 && self.spi_has(n, ENABLE);
        let there = match receives {
            true => !self.spi[n].rx.is_empty(),
            false => self.spi[n].tx.len() < DEPTH,
        };
        if enabled && there {
            0
        } else {
            u64::MAX
        }
    }

    pub fn read_spi(&mut self, block: usize, offset: u32) -> Option<u32> {
        let n = block - id::SPI0;
        Some(match offset {
            spi::SSPDR => {
                let word = self.spi[n].rx.pop_front().unwrap_or(0);
                if self.spi[n].rx.is_empty() {
                    self.spi_raw(n, RX_TIMEOUT, false);
                    self.spi[n].timeout = NEVER;
                }
                self.spi_settled(n);
                word as u32
            }
            spi::SSPSR => {
                let state = &self.spi[n];
                let shifting = state.frame.is_some_and(|frame| frame.step < 2 * frame.bits) || state.shift.count != 0;
                let busy = shifting || !state.tx.is_empty() && self.spi_has(n, ENABLE);
                (state.tx.is_empty() as u32)
                    | ((state.tx.len() < DEPTH) as u32) << 1
                    | (!state.rx.is_empty() as u32) << 2
                    | ((state.rx.len() >= DEPTH) as u32) << 3
                    | (busy as u32) << 4
            }
            spi::SSPMIS => self.spi_value(n, spi::SSPRIS) & self.spi_value(n, spi::SSPIMSC),
            _ => return None,
        })
    }

    pub fn write_spi(&mut self, block: usize, offset: u32, value: u32) {
        let n = block - id::SPI0;
        match offset {
            spi::SSPDR => {
                if self.spi[n].tx.len() < DEPTH {
                    self.spi[n].tx.push_back(value as u16);
                }
            }
            // The lowest bit of the prescaler always reads as zero, datasheet 4.4.4.
            spi::SSPCPSR => self.set_value(block, offset, value & 0xFE),
            spi::SSPICR => self.spi_raw(n, value & (OVERRUN | RX_TIMEOUT), false),
            _ => {}
        }
        self.spi_start(n);
        self.spi_settled(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::{clocks, io_bank0, resets};
    use silicon::chip::Event;

    const RESETS: u32 = 0x4000_C000;
    const CLOCKS: u32 = 0x4000_8000;
    const IO: u32 = 0x4001_4000;
    const SPI0: u32 = 0x4003_C000;
    const SPI1: u32 = 0x4004_0000;

    fn put(soc: &mut Soc, address: u32, value: u32) {
        soc.store(0, address, 4, value).unwrap();
    }

    fn get(soc: &mut Soc, address: u32) -> u32 {
        soc.load(0, address, 4).unwrap().0
    }

    /// A chip with clk_peri running and the given pads handed to the SPIs.
    fn chip(pads: &[u32]) -> Soc {
        let mut soc = Soc::new(&[], Some(12_000_000), 0);
        put(&mut soc, RESETS + resets::RESET, 0);
        put(&mut soc, CLOCKS + clocks::CLK_PERI_CTRL, 1 << 11);
        for &pad in pads {
            put(&mut soc, IO + io_bank0::GPIO0_CTRL + 8 * pad, 1);
        }
        soc.events.clear();
        soc
    }

    fn next(soc: &mut Soc) -> bool {
        if soc.next == u64::MAX {
            return false;
        }
        soc.now = soc.now.max(soc.next);
        soc.happen();
        true
    }

    /// Changes of the level driven on a pad.
    fn edges(soc: &Soc, wanted: u8, mut level: bool) -> Vec<(Ps, bool)> {
        let mut edges = Vec::new();
        for stamped in &soc.events {
            let Event::Pad { pin, pad } = stamped.event;
            let Some(drive) = pad.drive.filter(|_| pin == wanted) else {
                continue;
            };
            if (drive.volts > 1.0) != level {
                level = drive.volts > 1.0;
                edges.push((stamped.t, level));
            }
        }
        edges
    }

    #[test]
    fn clock_data_and_select_come_at_their_times() {
        // CSn, SCK and TX of SPI0.
        let mut soc = chip(&[1, 2, 3]);
        // 8 bits, SPO and SPH 0, a bit of 4 * (1 + 2) cycles.
        put(&mut soc, SPI0 + spi::SSPCR0, 7 | 2 << 8);
        put(&mut soc, SPI0 + spi::SSPCPSR, 4);
        put(&mut soc, SPI0 + spi::SSPCR1, ENABLE);
        soc.events.clear();
        let start = soc.time();
        put(&mut soc, SPI0 + spi::SSPDR, 0xA5);
        put(&mut soc, SPI0 + spi::SSPDR, 0x80);
        while next(&mut soc) && get(&mut soc, SPI0 + spi::SSPSR) & 0x10 != 0 {}
        while next(&mut soc) {}

        let bit = (12 * SEC as u128 / soc.clocks.peri as u128) as Ps;
        // Nobody took the two words: 32 bit times after the last one that is reported.
        assert_eq!(get(&mut soc, SPI0 + spi::SSPRIS) & RX_TIMEOUT, RX_TIMEOUT);
        assert!(soc.time().abs_diff(start + (9 + 8 + 32) * bit) < bit);
        // Nine bit times from word to word, one of them with the select high.
        let near = |at: Ps, halves: u64| {
            let wanted = start + halves * bit / 2;
            assert!(at.abs_diff(wanted) <= 10, "{at} instead of {wanted}");
        };
        let select = edges(&soc, 1, true);
        assert_eq!(select.len(), 4, "{select:?}");
        for (edge, halves) in select.iter().zip([0, 17, 18, 35]) {
            near(edge.0, halves);
        }
        let clock = edges(&soc, 2, false);
        assert_eq!(clock.len(), 32);
        for (i, edge) in clock.iter().enumerate() {
            near(edge.0, (i % 16) as u64 + 1 + 18 * (i / 16) as u64);
        }
        let data = edges(&soc, 3, false);
        let sampled: Vec<u32> = clock
            .iter()
            .step_by(2)
            .map(|edge| data.iter().rfind(|data| data.0 <= edge.0).is_some_and(|data| data.1) as u32)
            .collect();
        let words: Vec<u32> = sampled.chunks(8).map(|w| w.iter().fold(0, |a, b| a << 1 | b)).collect();
        assert_eq!(words, [0xA5, 0x80]);
    }

    /// Runs SPI0 as master and SPI1 as slave with their pads wired together.
    fn exchange(mode: u32) {
        // RX, CSn, SCK and TX of both.
        let mut soc = chip(&[0, 1, 2, 3, 8, 9, 10, 11]);
        let wires = [(1, 9), (2, 10), (3, 8), (11, 0)];
        let connect = |soc: &mut Soc| {
            for (from, to) in wires {
                let pad = soc.pins.pad(from);
                soc.set_pad_volts(to, pad.drive.map_or(0.0, |drive| drive.volts));
            }
        };
        for (base, role) in [(SPI1, SLAVE), (SPI0, 0)] {
            put(&mut soc, base + spi::SSPCR0, 15 | mode);
            put(&mut soc, base + spi::SSPCPSR, 12);
            put(&mut soc, base + spi::SSPCR1, role);
            connect(&mut soc);
            put(&mut soc, base + spi::SSPCR1, role | ENABLE);
        }
        connect(&mut soc);
        put(&mut soc, SPI0 + spi::SSPIMSC, RX_TIMEOUT);
        for i in 0..3 {
            put(&mut soc, SPI1 + spi::SSPDR, 0xC300 + i);
        }
        for i in 0..3 {
            put(&mut soc, SPI0 + spi::SSPDR, 0x1201 * (i + 1));
        }
        connect(&mut soc);
        while next(&mut soc) {
            connect(&mut soc);
        }
        for i in 0..3 {
            assert_eq!(get(&mut soc, SPI0 + spi::SSPMIS), RX_TIMEOUT);
            assert_eq!(get(&mut soc, SPI0 + spi::SSPDR), 0xC300 + i, "mode {mode:#x}");
            assert_eq!(get(&mut soc, SPI1 + spi::SSPDR), 0x1201 * (i + 1), "mode {mode:#x}");
        }
        assert_eq!(get(&mut soc, SPI0 + spi::SSPMIS), 0);
        assert_eq!(get(&mut soc, SPI1 + spi::SSPSR), 3, "mode {mode:#x}");
    }

    #[test]
    fn a_master_and_a_slave_exchange_words_in_all_four_modes() {
        for mode in [0, POLARITY, PHASE, POLARITY | PHASE] {
            exchange(mode);
        }
    }
}
