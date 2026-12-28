//! The DMA controller: twelve channels that move data on their own, one transfer in a cycle.

use crate::registers::{dma, id, irq};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::time::NEVER;

const CHANNELS: usize = 12;
const ALL: u32 = (1 << CHANNELS) - 1;
/// Bytes of registers for each channel.
const SPACING: u32 = 0x40;
/// Cycles from a trigger to the first transfer.
const START: u64 = 3;

/// What a channel can wait for, datasheet table 120.
pub mod request {
    pub const SPI0_TX: u32 = 16;
    pub const SPI1_RX: u32 = 19;
    pub const UART0_TX: u32 = 20;
    pub const UART1_RX: u32 = 23;
    pub const PWM_WRAP0: u32 = 24;
    pub const PWM_WRAP7: u32 = 31;
    pub const I2C0_TX: u32 = 32;
    pub const I2C1_RX: u32 = 35;
    pub const ADC: u32 = 36;
    pub const XIP_STREAM: u32 = 37;
    pub const SSI_TX: u32 = 38;
    pub const SSI_RX: u32 = 39;
    pub const TIMER0: u32 = 0x3B;
    pub const TIMER3: u32 = 0x3E;
    pub const NONE: u32 = 0x3F;
}

// Bits of CTRL
const ENABLE: u32 = 1;
const HIGH_PRIORITY: u32 = 1 << 1;
const RING_WRITES: u32 = 1 << 10;
const QUIET: u32 = 1 << 21;
const SWAP: u32 = 1 << 22;
const SNIFFED: u32 = 1 << 23;
const BUSY: u32 = 1 << 24;
const WRITE_ERROR: u32 = 1 << 29;
const READ_ERROR: u32 = 1 << 30;
const ERRORS: u32 = WRITE_ERROR | READ_ERROR;

#[derive(Clone, Copy, Default)]
struct Channel {
    read: u32,
    write: u32,
    /// Transfers left, and how many a trigger starts.
    left: u32,
    reload: u32,
    control: u32,
    busy: bool,
    /// Requests of a source that gives pulses, not yet served.
    credit: u32,
    /// Nothing before this cycle.
    ready_at: u64,
}

/// The four registers of a channel. Each of the four groups has them in another order, so that
/// any of them can be the last one, which starts the channel.
#[derive(Clone, Copy)]
enum Field {
    Read,
    Write,
    Count,
    Control,
}

const ORDER: [Field; 16] = {
    use Field::*;
    [
        Read, Write, Count, Control, //
        Control, Read, Write, Count, //
        Control, Count, Read, Write, //
        Control, Write, Count, Read,
    ]
};

impl Channel {
    fn size(&self) -> u32 {
        1 << (self.control >> 2 & 3).min(2)
    }

    fn request(&self) -> u32 {
        self.control >> 15 & 63
    }

    fn runs(&self) -> bool {
        self.busy && self.control & ENABLE != 0
    }

    /// The address after a transfer.
    fn advanced(&self, address: u32, writes: bool) -> u32 {
        if self.control >> (4 + writes as u32) & 1 == 0 {
            return address;
        }
        let next = address.wrapping_add(self.size());
        let ring = self.control >> 6 & 15;
        if ring == 0 || (self.control & RING_WRITES != 0) != writes {
            return next;
        }
        let inside = (1 << ring) - 1;
        address & !inside | next & inside
    }
}

pub struct Dma {
    channels: [Channel; CHANNELS],
    /// The channel served last; the next one is first in line.
    last: usize,
    /// When each pacing timer was set.
    timers_from: [u64; 4],
}

impl Dma {
    pub fn new() -> Dma {
        Dma {
            channels: [Channel::default(); CHANNELS],
            last: 0,
            timers_from: [0; 4],
        }
    }

    pub fn active(&self) -> bool {
        self.channels.iter().any(Channel::runs)
    }
}

/// The first cycle at or after `now` in which a timer of X/Y pulses for each cycle gives one.
fn pulse(ratio: u32, from: u64, now: u64) -> u64 {
    let (x, y) = ((ratio >> 16) as u64, (ratio & 0xFFFF) as u64);
    if x == 0 || y == 0 {
        return u64::MAX;
    }
    let gone = now.saturating_sub(from);
    // Pulse n comes n * y / x cycles after the start, rounded up.
    let mut n = (gone.saturating_sub(1) * x / y).max(1);
    while (n * y).div_ceil(x) < gone {
        n += 1;
    }
    from + (n * y).div_ceil(x)
}

/// Swaps the bytes of one transfer.
fn swapped(value: u32, size: u32) -> u32 {
    match size {
        1 => value,
        2 => (value as u16).swap_bytes() as u32,
        _ => value.swap_bytes(),
    }
}

/// One step of the sniffer: CRC-32, CRC-16-CCITT, parity or sum.
fn checksum(kind: u32, sum: u32, value: u32, size: u32) -> u32 {
    let bytes = value.to_le_bytes();
    let crc = |width: u32, polynomial: u32| {
        bytes[..size as usize].iter().fold(sum, |sum, &byte| {
            let byte = if kind & 1 != 0 { byte.reverse_bits() } else { byte };
            (0..8).fold(sum ^ (byte as u32) << (width - 8), |sum, _| {
                let carry = sum >> (width - 1) & 1;
                ((sum << 1) ^ (carry * polynomial)) & (!0 >> (32 - width))
            })
        })
    };
    match kind {
        0 | 1 => crc(32, 0x04C1_1DB7),
        2 | 3 => crc(16, 0x1021),
        14 => sum ^ value.count_ones() & 1,
        15 => sum.wrapping_add(value),
        _ => sum,
    }
}

impl Soc {
    pub fn reset_dma(&mut self) {
        self.dma = Dma::new();
        self.dma_interrupts();
        self.plan_dma();
    }

    fn dma_interrupts(&mut self) {
        let read = |offset| self.value(id::DMA, offset);
        let raw = read(dma::INTR);
        let first = raw & read(dma::INTE0) | read(dma::INTF0);
        let second = raw & read(dma::INTE1) | read(dma::INTF1);
        self.set_line(irq::DMA_IRQ_0, first != 0);
        self.set_line(irq::DMA_IRQ_1, second != 0);
    }

    /// A source that gives pulses gave one.
    pub fn dma_pulse(&mut self, source: u32) {
        for channel in &mut self.dma.channels {
            if channel.runs() && channel.request() == source {
                channel.credit += 1;
            }
        }
    }

    pub fn dma_waits_for(&self, source: u32) -> bool {
        let mut channels = self.dma.channels.iter();
        channels.any(|channel| channel.runs() && channel.request() == source)
    }

    /// The cycle in which a channel can move something, as far as that is known now.
    fn channel_ready(&self, channel: &Channel) -> u64 {
        let request = match channel.request() {
            source @ 0..=15 => self.pio_requests(source),
            request::NONE | request::TIMER0..=request::TIMER3 => 0,
            request::PWM_WRAP0..=request::PWM_WRAP7 if channel.credit != 0 => 0,
            source @ request::SPI0_TX..=request::SPI1_RX => self.spi_requests(source - request::SPI0_TX),
            source @ request::UART0_TX..=request::UART1_RX => self.uart_requests(source - request::UART0_TX),
            source @ request::I2C0_TX..=request::I2C1_RX => self.i2c_requests(source - request::I2C0_TX),
            request::ADC => self.adc_requests(),
            source @ request::XIP_STREAM..=request::SSI_RX => self.flash_requests(source),
            _ => u64::MAX,
        };
        request.max(channel.ready_at).max(self.now)
    }

    /// Asks for the moment of the next transfer.
    pub fn plan_dma(&mut self) {
        let channels = self.dma.channels.iter().filter(|channel| channel.runs());
        let next = channels
            .map(|channel| self.channel_ready(channel))
            .min()
            .unwrap_or(u64::MAX);
        // At most one transfer in a cycle.
        let next = next.max(self.dma_free_at);
        self.arm(
            Source::Dma,
            if next == u64::MAX {
                NEVER
            } else {
                self.cycles.time(next)
            },
        );
    }

    pub fn dma_due(&mut self) {
        let now = self.now;
        let ready = |soc: &Soc, i: usize, high: bool| {
            let channel = &soc.dma.channels[i];
            channel.runs() && (channel.control & HIGH_PRIORITY != 0) == high && soc.channel_ready(channel) <= now
        };
        // In turn, those with high priority first.
        let turn = (1..=CHANNELS).map(|step| (self.dma.last + step) % CHANNELS);
        let pick = [true, false]
            .into_iter()
            .find_map(|high| turn.clone().find(|&i| ready(self, i, high)));
        if let Some(i) = pick {
            self.dma.last = i;
            self.dma_free_at = now + 1;
            if self.dma.channels[i].left == 0 {
                self.channel_done(i);
            } else {
                self.transfer(i);
            }
        }
        self.plan_dma();
    }

    fn transfer(&mut self, i: usize) {
        let channel = self.dma.channels[i];
        let size = channel.size();
        let (from, to) = (channel.read & !(size - 1), channel.write & !(size - 1));
        let result = self.load(0, from, size).map_err(|_| READ_ERROR).and_then(|(value, _)| {
            let value = if channel.control & SWAP != 0 {
                swapped(value, size)
            } else {
                value
            };
            self.sniff(i, value, size);
            self.store(0, to, size, value).map_err(|_| WRITE_ERROR)
        });
        let timer = channel.request().wrapping_sub(request::TIMER0);
        let next_pulse = if timer < 4 {
            self.timer_pulse(timer, self.now + 1)
        } else {
            0
        };
        let state = &mut self.dma.channels[i];
        state.credit = state.credit.saturating_sub(1);
        state.ready_at = state.ready_at.max(next_pulse);
        if let Err(error) = result {
            // The channel stops and says so with its interrupt.
            state.control |= error;
            state.busy = false;
            self.raise_channels(1 << i);
            self.note(Severity::Error, "dma-bus-error", i as u32, || {
                format!("DMA channel {i} hit a bus error copying from {from:#010x} to {to:#010x}")
            });
            return;
        }
        state.read = channel.advanced(channel.read, false);
        state.write = channel.advanced(channel.write, true);
        state.left -= 1;
        if state.left == 0 {
            self.channel_done(i);
        }
    }

    fn sniff(&mut self, i: usize, value: u32, size: u32) {
        let control = self.value(id::DMA, dma::SNIFF_CTRL);
        let listens = control & 1 != 0 && (control >> 1 & 15) as usize == i;
        if !listens || self.dma.channels[i].control & SNIFFED == 0 {
            return;
        }
        let value = if control >> 9 & 1 != 0 {
            swapped(value, size)
        } else {
            value
        };
        let sum = checksum(control >> 5 & 15, self.value(id::DMA, dma::SNIFF_DATA), value, size);
        self.set_value(id::DMA, dma::SNIFF_DATA, sum);
    }

    fn channel_done(&mut self, i: usize) {
        self.dma.channels[i].busy = false;
        let control = self.dma.channels[i].control;
        if control & QUIET == 0 {
            self.raise_channels(1 << i);
        }
        let next = (control >> 11 & 15) as usize;
        if next != i && next < CHANNELS {
            self.trigger(next);
        }
    }

    fn raise_channels(&mut self, channels: u32) {
        let raw = self.value(id::DMA, dma::INTR) | channels;
        self.set_value(id::DMA, dma::INTR, raw);
        self.dma_interrupts();
    }

    fn timer_pulse(&self, timer: u32, now: u64) -> u64 {
        let ratio = self.value(id::DMA, dma::TIMER0 + 4 * timer);
        pulse(ratio, self.dma.timers_from[timer as usize], now)
    }

    /// Starts a channel. One that is already running takes no notice.
    fn trigger(&mut self, i: usize) {
        let channel = self.dma.channels[i];
        if channel.busy || channel.control & ENABLE == 0 {
            return;
        }
        let start = self.now + START;
        let timer = channel.request().wrapping_sub(request::TIMER0);
        self.dma.channels[i] = Channel {
            busy: true,
            left: channel.reload,
            credit: 0,
            ready_at: if timer < 4 {
                self.timer_pulse(timer, start)
            } else {
                start
            },
            ..channel
        };
    }

    pub fn read_dma(&mut self, offset: u32) -> Option<u32> {
        let i = (offset / SPACING) as usize;
        if i < CHANNELS {
            let channel = &self.dma.channels[i];
            return Some(match ORDER[(offset % SPACING / 4) as usize] {
                Field::Read => channel.read,
                Field::Write => channel.write,
                Field::Count => channel.left,
                Field::Control => {
                    let failed = channel.control & ERRORS != 0;
                    channel.control | if channel.busy { BUSY } else { 0 } | (failed as u32) << 31
                }
            });
        }
        let read = |offset| self.value(id::DMA, offset);
        Some(match offset {
            dma::INTS0 => read(dma::INTR) & read(dma::INTE0) | read(dma::INTF0),
            dma::INTS1 => read(dma::INTR) & read(dma::INTE1) | read(dma::INTF1),
            dma::SNIFF_DATA => {
                let (control, sum) = (read(dma::SNIFF_CTRL), read(offset));
                let sum = if control >> 10 & 1 != 0 {
                    sum.reverse_bits()
                } else {
                    sum
                };
                if control >> 11 & 1 != 0 {
                    !sum
                } else {
                    sum
                }
            }
            dma::N_CHANNELS => CHANNELS as u32,
            _ => {
                let i = (offset.wrapping_sub(dma::CH0_DBG_CTDREQ) / SPACING) as usize;
                let channel = self.dma.channels.get(i)?;
                match offset % SPACING {
                    0 => channel.credit,
                    4 => channel.reload,
                    _ => return None,
                }
            }
        })
    }

    /// `kind`: a plain write, or one that flips, sets or clears bits.
    pub fn write_dma(&mut self, kind: u32, offset: u32, value: u32) {
        let old = match offset {
            dma::SNIFF_DATA => self.value(id::DMA, offset),
            _ => self.read_dma(offset).unwrap_or_else(|| self.value(id::DMA, offset)),
        };
        let combined = crate::block::combine(kind, old, value);
        let i = (offset / SPACING) as usize;
        if i < CHANNELS {
            self.write_channel(i, offset % SPACING, combined, value);
        } else {
            match offset {
                dma::INTR | dma::INTS0 | dma::INTS1 => {
                    let raw = self.value(id::DMA, dma::INTR) & !value;
                    self.set_value(id::DMA, dma::INTR, raw);
                }
                dma::INTE0 | dma::INTF0 | dma::INTE1 | dma::INTF1 => {
                    self.set_value(id::DMA, offset, combined & ALL);
                }
                dma::TIMER0 | dma::TIMER1 | dma::TIMER2 | dma::TIMER3 => {
                    self.set_value(id::DMA, offset, combined);
                    self.restart_pacing((offset - dma::TIMER0) / 4);
                }
                dma::MULTI_CHAN_TRIGGER => {
                    (0..CHANNELS)
                        .filter(|i| value >> i & 1 != 0)
                        .for_each(|i| self.trigger(i));
                }
                dma::SNIFF_CTRL | dma::SNIFF_DATA => self.set_value(id::DMA, offset, combined),
                dma::CHAN_ABORT => {
                    for (i, channel) in self.dma.channels.iter_mut().enumerate() {
                        if value >> i & 1 != 0 {
                            (channel.busy, channel.left) = (false, 0);
                        }
                    }
                }
                _ => {}
            }
        }
        self.dma_interrupts();
        self.plan_pwm();
    }

    fn restart_pacing(&mut self, timer: u32) {
        self.dma.timers_from[timer as usize] = self.now;
        let next = self.timer_pulse(timer, self.now);
        for channel in &mut self.dma.channels {
            if channel.busy && channel.request() == request::TIMER0 + timer {
                channel.ready_at = next;
            }
        }
    }

    /// `cleared`: the word as written, for the error bits, which a one clears.
    fn write_channel(&mut self, i: usize, offset: u32, value: u32, cleared: u32) {
        let channel = &mut self.dma.channels[i];
        match ORDER[(offset / 4) as usize] {
            Field::Read => channel.read = value,
            Field::Write => channel.write = value,
            Field::Count => channel.reload = value,
            Field::Control => {
                let errors = channel.control & ERRORS & !cleared;
                channel.control = value & (BUSY - 1) | errors;
            }
        }
        // The last register of each group starts the channel, unless it is given a zero.
        if offset % 16 != 12 {
            return;
        }
        if value != 0 {
            self.trigger(i);
        } else if channel.control & QUIET != 0 {
            self.raise_channels(1 << i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::ssi;

    const DMA: u32 = 0x5000_0000;
    const RESETS: u32 = 0x4000_C000;
    const SSI: u32 = 0x1800_0000;
    const FROM: u32 = 0x2000_0000;
    const TO: u32 = 0x2000_1000;
    const WORDS: u32 = 2 << 2;
    const READS_ADVANCE: u32 = 1 << 4;
    const WRITES_ADVANCE: u32 = 1 << 5;

    /// A chip without a program, all its blocks out of reset.
    fn chip() -> Soc {
        let mut soc = Soc::new(&[], None, 0);
        write(&mut soc, RESETS, 0);
        soc
    }

    fn write(soc: &mut Soc, address: u32, value: u32) {
        soc.store(0, address, 4, value).unwrap();
    }

    fn read(soc: &mut Soc, address: u32) -> u32 {
        soc.load(0, address, 4).unwrap().0
    }

    fn pass(soc: &mut Soc, cycles: u64) {
        let end = soc.now + cycles;
        while soc.next <= end {
            soc.now = soc.now.max(soc.next);
            soc.happen();
        }
        soc.now = end;
    }

    /// Starts channel 0.
    fn start(soc: &mut Soc, to: u32, count: u32, source: u32, control: u32) {
        write(soc, DMA + dma::CH0_READ_ADDR, FROM);
        write(soc, DMA + dma::CH0_WRITE_ADDR, to);
        write(soc, DMA + dma::CH0_TRANS_COUNT, count);
        let control = control | ENABLE | WORDS | READS_ADVANCE | source << 15;
        write(soc, DMA + dma::CH0_CTRL_TRIG, control);
    }

    fn left(soc: &mut Soc) -> u32 {
        read(soc, DMA + dma::CH0_TRANS_COUNT)
    }

    #[test]
    fn copies_one_word_in_each_cycle() {
        let mut soc = chip();
        write(&mut soc, FROM + 4 * 99, 0x1234_5678);
        start(&mut soc, TO, 100, request::NONE, WRITES_ADVANCE);
        pass(&mut soc, START - 1);
        assert_eq!(left(&mut soc), 100);
        for done in 1..=100 {
            pass(&mut soc, 1);
            assert_eq!(left(&mut soc), 100 - done);
        }
        assert_eq!(read(&mut soc, TO + 4 * 99), 0x1234_5678);
        assert_eq!(read(&mut soc, DMA + dma::CH0_CTRL_TRIG) & BUSY, 0);
    }

    #[test]
    fn a_timer_paces_from_the_first_transfer_on() {
        let mut soc = chip();
        write(&mut soc, DMA + dma::TIMER0, 1 << 16 | 50);
        start(&mut soc, TO, 100, request::TIMER0, WRITES_ADVANCE);
        pass(&mut soc, 49);
        assert_eq!(left(&mut soc), 100);
        for done in 1..=10 {
            pass(&mut soc, 1);
            assert_eq!(left(&mut soc), 100 - done);
            pass(&mut soc, 49);
            assert_eq!(left(&mut soc), 100 - done);
        }
    }

    #[test]
    fn status_bits_cannot_be_written() {
        let mut soc = chip();
        write(&mut soc, DMA + dma::CH0_AL1_CTRL, !ENABLE);
        assert_eq!(read(&mut soc, DMA + dma::CH0_AL1_CTRL), (BUSY - 1) & !ENABLE);
    }

    #[test]
    fn the_flash_controller_is_never_given_too_much() {
        let mut soc = chip();
        const TRANSMIT_ONLY: u32 = 1 << 8;
        const TX_OVERFLOW: u32 = 1 << 1;
        write(&mut soc, SSI + ssi::SSIENR, 0);
        write(&mut soc, SSI + ssi::CTRLR0, 7 << 16 | TRANSMIT_ONLY);
        write(&mut soc, SSI + ssi::BAUDR, 4);
        write(&mut soc, SSI + ssi::DMATDLR, 4);
        write(&mut soc, SSI + ssi::DMACR, 2);
        write(&mut soc, SSI + ssi::SER, 1);
        write(&mut soc, SSI + ssi::SSIENR, 1);
        start(&mut soc, SSI + ssi::DR0, 100, request::SSI_TX, 0);
        // 100 bytes of 8 bits of 4 cycles
        pass(&mut soc, 1600);
        assert!((40..60).contains(&left(&mut soc)), "{} left", left(&mut soc));
        pass(&mut soc, 1700);
        assert_eq!(left(&mut soc), 0);
        assert_eq!(read(&mut soc, SSI + ssi::RISR) & TX_OVERFLOW, 0);
    }

    #[test]
    fn sniffer_gives_the_published_check_values() {
        let run = |kind, start| {
            b"123456789"
                .iter()
                .fold(start, |sum, &byte| checksum(kind, sum, byte as u32, 1))
        };
        // CRC-32/BZIP2 before its last inversion, CRC-32, CRC-16/CCITT-FALSE.
        assert_eq!(!run(0, !0), 0xFC89_1918);
        assert_eq!(!run(1, !0).reverse_bits(), 0xCBF4_3926);
        assert_eq!(run(2, 0xFFFF), 0x29B1);
        let bytes = b"1234".iter().fold(!0, |sum, &byte| checksum(1, sum, byte as u32, 1));
        assert_eq!(checksum(1, !0, 0x3433_3231, 4), bytes);
    }

    #[test]
    fn a_ring_wraps_only_the_chosen_side() {
        let words_both_move = 2 << 2 | 1 << 4 | 1 << 5;
        let channel = Channel {
            control: words_both_move | 4 << 6 | RING_WRITES,
            ..Channel::default()
        };
        assert_eq!(channel.advanced(0x2000_000C, true), 0x2000_0000);
        assert_eq!(channel.advanced(0x2000_000C, false), 0x2000_0010);
    }

    #[test]
    fn pacing_timers_keep_their_ratio() {
        let (mut cycle, mut pulses) = (100, 0);
        while cycle < 7100 {
            cycle = pulse(3 << 16 | 7, 100, cycle + 1);
            pulses += 1;
        }
        assert_eq!((pulses, cycle), (3000, 7100));
    }
}
