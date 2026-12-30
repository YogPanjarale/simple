//! General DMA: three receive and three transmit channels (five on the S3) that walk linked lists of descriptors.
//! Peripherals take and give bytes when their own timing says so; the lists are read from memory
//! at that moment.

use crate::reg::{Regs, Table};
use crate::regs::*;
use crate::sys::{periods, Source, Sys};
use silicon::chip::Severity;
use silicon::mem::Mem;
use std::ops::Range;

/// Trigger numbers of `soc/gdma_channel.h`, the same on every chip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Peripheral {
    Spi2 = 0,
    Spi3 = 1,
    I2s0 = 3,
    I2s1 = 4,
    Aes = 6,
    Sha = 7,
    Adc = 8,
}

// Interrupt bits of the receive and the transmit side, numbered as on the C6
const IN_DONE: u32 = 1;
const IN_EOF: u32 = 1 << 1;
const IN_DESCRIPTOR_ERROR: u32 = 1 << 3;
const IN_EMPTY: u32 = 1 << 4;
const OUT_DONE: u32 = 1;
const OUT_EOF: u32 = 1 << 1;
const OUT_DESCRIPTOR_ERROR: u32 = 1 << 2;
const OUT_TOTAL_EOF: u32 = 1 << 3;
/// Where the C3 has them in the one register of a channel pair.
const C3_BITS: [&[u8]; 2] = [&[0, 1, 2, 5, 7, 9, 10], &[3, 4, 6, 8, 11, 12]];

// The first word of a descriptor
const OWNED_BY_DMA: u32 = 1 << 31;
const END_OF_FRAME: u32 = 1 << 30;

/// Pairs of channels at most.
const PAIRS: usize = 5;
/// Registers of one pair of channels, from the first pair's `GDMA_IN_CONF0`.
const FIRST: u32 = GDMA_IN_CONF0_CH0_REG;
const SPAN: u32 = 0xc0;
/// From a receive channel to the transmit channel of the pair.
const SIDE: u32 = 0x60;
/// A list of nothing but empty buffers would go round for ever.
const MOST_EMPTY: u32 = 1024;

const RX: usize = 0;
const TX: usize = 1;

#[derive(Clone, Copy, Default)]
struct Channel {
    on: bool,
    /// Descriptor being worked on, and the position in its buffer.
    descriptor: u32,
    position: u32,
    /// The descriptor before. A restart goes on at its `next`.
    last: u32,
}

struct Descriptor {
    flags: u32,
    buffer: u32,
    next: u32,
}

pub struct Gdma {
    c6: bool,
    s3: bool,
    pairs: usize,
    r: Regs,
    raw: [[u32; PAIRS]; 2],
    enabled: [[u32; PAIRS]; 2],
    channels: [[Channel; PAIRS]; 2],
    /// The peripheral of a transmit list that just started: it may be waiting for it.
    pub kicked: Option<u8>,
}

fn of_pair(register: u32, pair: usize) -> u32 {
    register + SPAN * pair as u32
}

fn moves(source: usize) -> Source {
    Source::Dma0.plus(source)
}

impl Gdma {
    pub fn new(s: &Sys) -> Gdma {
        Gdma {
            c6: s.c6(),
            s3: s.s3(),
            pairs: s.of_s3(3, PAIRS),
            // The S3 has the registers of the C3 in another order: `s3_register`.
            r: match s.s3() {
                true => Regs::new(Table::c3(), "GDMA", of_pair(FIRST, PAIRS)),
                false => Regs::new(s.table, "GDMA", 0x400),
            },
            raw: Default::default(),
            enabled: Default::default(),
            channels: Default::default(),
            kicked: None,
        }
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = Gdma::new(s);
        for pair in 0..self.pairs {
            s.cancel(moves(pair));
            self.irq(s, pair);
        }
    }

    /// The RAM that DMA reaches: `SOC_DMA_LOW` and `SOC_DMA_HIGH` of `soc_caps.h`.
    fn reach(&self) -> Range<u32> {
        match (self.c6, self.s3) {
            (true, _) => 0x4080_0000..0x4088_0000,
            (_, true) => 0x3fc8_8000..0x3fd0_0000,
            _ => 0x3fc8_0000..0x3fce_0000,
        }
    }

    /// A link register holds the lower 20 bits of an address only.
    fn descriptor_at(&self, link: u32) -> u32 {
        self.reach().start & 0xfff0_0000 | link & 0xf_ffff
    }

    fn irq(&self, s: &mut Sys, pair: usize) {
        let on = |side: usize| self.raw[side][pair] & self.enabled[side][pair] != 0;
        if self.c6 {
            s.set_irq(c6::ETS_DMA_IN_CH0_INTR_SOURCE + pair as u8, on(RX));
            s.set_irq(c6::ETS_DMA_OUT_CH0_INTR_SOURCE + pair as u8, on(TX));
        } else if self.s3 {
            s.set_irq(s3::ETS_DMA_IN_CH0_INTR_SOURCE + pair as u8, on(RX));
            s.set_irq(s3::ETS_DMA_OUT_CH0_INTR_SOURCE + pair as u8, on(TX));
        } else {
            s.set_irq(c3::ETS_DMA_CH0_INTR_SOURCE + pair as u8, on(RX) || on(TX));
        }
    }

    fn raise(&mut self, s: &mut Sys, side: usize, pair: usize, bits: u32) {
        self.raw[side][pair] |= bits;
        self.irq(s, pair);
    }

    /// The channel connected to a peripheral, if its list is running.
    fn running(&self, side: usize, peripheral: Peripheral) -> Option<usize> {
        let select = [GDMA_IN_PERI_SEL_CH0_REG, GDMA_OUT_PERI_SEL_CH0_REG][side];
        (0..self.pairs).find(|&pair| {
            self.channels[side][pair].on
                && !self.within_memory(pair)
                && self.r[of_pair(select, pair)] & 0x3f == peripheral as u32
        })
    }

    /// Fetches up to `count` bytes for a peripheral. Fewer come when the list ends.
    pub fn take(
        &mut self,
        s: &mut Sys,
        mem: &mut Mem,
        peripheral: Peripheral,
        count: usize,
        to: &mut Vec<u8>,
    ) -> usize {
        self.running(TX, peripheral)
            .map_or(0, |pair| self.pull(s, mem, pair, count, to))
    }

    /// Stores bytes from a peripheral. `end` closes the descriptor, as at the end of a
    /// transaction. Returns how many found room.
    pub fn give(&mut self, s: &mut Sys, mem: &mut Mem, peripheral: Peripheral, data: &[u8], end: bool) -> usize {
        self.running(RX, peripheral)
            .map_or(0, |pair| self.push(s, mem, pair, data, end))
    }

    fn pull(&mut self, s: &mut Sys, mem: &mut Mem, pair: usize, count: usize, to: &mut Vec<u8>) -> usize {
        let (mut done, mut empty) = (0, 0);
        while self.channels[TX][pair].on && empty < MOST_EMPTY {
            let channel = self.channels[TX][pair];
            let Some(descriptor) = self.descriptor(s, mem, TX, pair) else {
                break;
            };
            let length = descriptor.flags >> 12 & 0xfff;
            let part = (count - done).min(length.saturating_sub(channel.position) as usize);
            let from = descriptor.buffer.wrapping_add(channel.position);
            if part > 0 && !self.reaches(from, part) {
                self.refuse(s, TX, pair, from);
                break;
            }
            to.extend((0..part as u32).map(|index| mem.read(from + index, 1).unwrap_or(0) as u8));
            done += part;
            empty = if part == 0 { empty + 1 } else { 0 };
            self.channels[TX][pair].position += part as u32;
            if self.channels[TX][pair].position < length {
                break;
            }
            const WRITE_BACK: u32 = 1 << 2;
            if self.r[of_pair(GDMA_OUT_CONF0_CH0_REG, pair)] & WRITE_BACK != 0 {
                self.hand_back(mem, channel.descriptor, descriptor.flags & !OWNED_BY_DMA);
            }
            let mut events = OUT_DONE;
            if descriptor.flags & END_OF_FRAME != 0 {
                events |= OUT_EOF;
                self.r[of_pair(GDMA_OUT_EOF_DES_ADDR_CH0_REG, pair)] = channel.descriptor;
            }
            if !self.go_on(TX, pair, descriptor.next) {
                events |= OUT_TOTAL_EOF;
            }
            self.raise(s, TX, pair, events);
            if done == count {
                break;
            }
        }
        done
    }

    fn push(&mut self, s: &mut Sys, mem: &mut Mem, pair: usize, data: &[u8], end: bool) -> usize {
        let (mut done, mut empty) = (0, 0);
        while empty < MOST_EMPTY {
            let channel = self.channels[RX][pair];
            if !channel.on {
                if done < data.len() {
                    self.raise(s, RX, pair, IN_EMPTY);
                }
                break;
            }
            let Some(descriptor) = self.descriptor(s, mem, RX, pair) else {
                break;
            };
            let size = descriptor.flags & 0xfff;
            let part = (data.len() - done).min(size.saturating_sub(channel.position) as usize);
            let to = descriptor.buffer.wrapping_add(channel.position);
            if part > 0 && !self.reaches(to, part) {
                self.refuse(s, RX, pair, to);
                break;
            }
            if part > 0 {
                mem.load(to, &data[done..done + part]).expect("RAM within reach");
            }
            done += part;
            empty = if part == 0 { empty + 1 } else { 0 };
            let position = channel.position + part as u32;
            let last = done == data.len() && end;
            if position < size && !last {
                self.channels[RX][pair].position = position;
                break;
            }
            let flags = size | position << 12 | if last { END_OF_FRAME } else { 0 };
            self.hand_back(mem, channel.descriptor, flags);
            let mut events = IN_DONE;
            if last {
                events |= IN_EOF;
                self.r[of_pair(GDMA_IN_SUC_EOF_DES_ADDR_CH0_REG, pair)] = channel.descriptor;
            }
            self.go_on(RX, pair, descriptor.next);
            self.raise(s, RX, pair, events);
            if done == data.len() {
                break;
            }
        }
        done
    }

    /// Goes to the next descriptor. False at the end of the list.
    fn go_on(&mut self, side: usize, pair: usize, next: u32) -> bool {
        let channel = &mut self.channels[side][pair];
        (channel.position, channel.last) = (0, channel.descriptor);
        if next == 0 {
            channel.on = false;
        } else {
            channel.descriptor = next;
        }
        channel.on
    }

    fn hand_back(&self, mem: &mut Mem, at: u32, flags: u32) {
        mem.write(at, 4, flags).expect("the descriptor was read from there");
    }

    fn reaches(&self, address: u32, bytes: usize) -> bool {
        let range = self.reach();
        range.contains(&address) && bytes as u32 <= range.end - address
    }

    /// The descriptor a channel is at, or a failure of the channel.
    fn descriptor(&mut self, s: &mut Sys, mem: &Mem, side: usize, pair: usize) -> Option<Descriptor> {
        let at = self.channels[side][pair].descriptor;
        if !self.reaches(at, 12) {
            self.refuse(s, side, pair, at);
            return None;
        }
        let word = |offset| mem.read(at + offset, 4).unwrap_or(0);
        let (flags, buffer, next) = (word(0), word(4), word(8));
        const CHECK_OWNER: u32 = 1 << 12;
        let config = [GDMA_IN_CONF1_CH0_REG, GDMA_OUT_CONF1_CH0_REG][side];
        if self.r[of_pair(config, pair)] & CHECK_OWNER != 0 && flags & OWNED_BY_DMA == 0 {
            self.fail(s, side, pair);
            return None;
        }
        Some(Descriptor { flags, buffer, next })
    }

    fn fail(&mut self, s: &mut Sys, side: usize, pair: usize) {
        self.channels[side][pair].on = false;
        self.raise(s, side, pair, [IN_DESCRIPTOR_ERROR, OUT_DESCRIPTOR_ERROR][side]);
    }

    fn refuse(&mut self, s: &mut Sys, side: usize, pair: usize, address: u32) {
        s.find(Severity::Error, "dma-address", address, || {
            format!(
                "DMA channel {pair} was given {address:#010x}, which DMA cannot reach (constants in flash must be \
                 copied to RAM first)"
            )
        });
        self.fail(s, side, pair);
    }

    // Memory to memory

    fn within_memory(&self, pair: usize) -> bool {
        const MEMORY_TO_MEMORY: u32 = 1 << 4;
        self.r[of_pair(GDMA_IN_CONF0_CH0_REG, pair)] & MEMORY_TO_MEMORY != 0
    }

    /// Plans the copy of the next transmit buffer. `extra`: clocks before it.
    fn plan_copy(&mut self, s: &mut Sys, mem: &Mem, pair: usize, extra: u64) {
        let [rx, tx] = [RX, TX].map(|side| self.channels[side][pair]);
        if self.within_memory(pair) && rx.on && tx.on && !s.armed(moves(pair)) {
            // One word read and one written per four bytes, plus the descriptors. A guess: the
            // manuals give no figure.
            let clocks = self.rest(mem, pair).div_ceil(4) as u64 * 2 + 12 + extra;
            s.after(moves(pair), periods(clocks, 80_000_000));
        }
    }

    /// Bytes left in the transmit buffer at work.
    fn rest(&self, mem: &Mem, pair: usize) -> usize {
        let channel = self.channels[TX][pair];
        let flags = mem.read(channel.descriptor, 4).unwrap_or(0);
        (flags >> 12 & 0xfff).saturating_sub(channel.position) as usize
    }

    pub fn copy(&mut self, s: &mut Sys, mem: &mut Mem, pair: usize) {
        if !self.channels[RX][pair].on || !self.channels[TX][pair].on {
            return;
        }
        let mut data = Vec::new();
        let count = self.rest(mem, pair);
        self.pull(s, mem, pair, count, &mut data);
        let end = !self.channels[TX][pair].on;
        self.push(s, mem, pair, &data, end);
        self.plan_copy(s, mem, pair, 0);
    }

    // Registers

    /// Side, pair and register (0 raw, 4 state, 8 enable, 12 clear) of an interrupt register of
    /// the C6.
    fn c6_interrupt(offset: u32) -> Option<(usize, usize, u32)> {
        let side = (offset >= 0x30) as usize;
        (offset < 0x60).then_some((side, (offset % 0x30 / 0x10) as usize, offset & 12))
    }

    /// The same for the S3, where each side of a pair has its own registers.
    fn s3_interrupt(offset: u32) -> Option<(usize, usize, u32)> {
        let (pair, side, register) = Self::s3_split(offset)?;
        (8..0x18).contains(&register).then(|| (side, pair, register - 8))
    }

    /// Pair, side and register of an offset on the S3.
    fn s3_split(offset: u32) -> Option<(usize, usize, u32)> {
        let (pair, rest) = ((offset / SPAN) as usize, offset % SPAN);
        (pair < PAIRS).then_some((pair, (rest >= SIDE) as usize, rest % SIDE))
    }

    /// Where the C3 has a register of the S3.
    fn s3_register(offset: u32) -> Option<u32> {
        let (pair, side, register) = Self::s3_split(offset)?;
        let register = match register {
            0..=7 => register + 0x70,
            0x18..=0x3b => register + 0x60,
            0x44 | 0x48 => register + 0x58,
            _ => return None,
        };
        Some(of_pair(register + SIDE * side as u32, pair))
    }

    fn pack(values: [u32; 2]) -> u32 {
        let bits = |side: usize| C3_BITS[side].iter().enumerate();
        [RX, TX].into_iter().fold(0, |all, side| {
            bits(side).fold(all, |all, (from, to)| all | (values[side] >> from & 1) << to)
        })
    }

    fn unpack(value: u32) -> [u32; 2] {
        C3_BITS.map(|bits| {
            let bits = bits.iter().enumerate();
            bits.fold(0, |all, (to, from)| all | (value >> from & 1) << to)
        })
    }

    fn interrupt_value(&self, side: usize, pair: usize, register: u32) -> u32 {
        let (raw, enabled) = (self.raw[side][pair], self.enabled[side][pair]);
        match register {
            0 => raw,
            4 => raw & enabled,
            8 => enabled,
            _ => 0,
        }
    }

    fn write_interrupt(&mut self, s: &mut Sys, side: usize, pair: usize, register: u32, value: u32) {
        match register {
            8 => self.enabled[side][pair] = value,
            12 => self.raw[side][pair] &= !value,
            _ => {}
        }
        self.irq(s, pair);
    }

    /// The pair a register belongs to, and its offset in the first pair.
    fn pair_register(offset: u32) -> Option<(usize, u32)> {
        let from = offset.checked_sub(FIRST)?;
        let pair = (from / SPAN) as usize;
        (pair < PAIRS).then_some((pair, FIRST + from % SPAN))
    }

    pub fn read(&self, offset: u32) -> u32 {
        if self.s3 {
            if let Some((side, pair, register)) = Self::s3_interrupt(offset) {
                return self.interrupt_value(side, pair, register);
            }
            return Self::s3_register(offset).map_or(0, |offset| self.read_common(offset));
        }
        if self.c6 {
            if let Some((side, pair, register)) = Self::c6_interrupt(offset) {
                return self.interrupt_value(side, pair, register);
            }
        } else if offset < 0x30 {
            let pair = (offset / 0x10) as usize;
            return Self::pack([RX, TX].map(|side| self.interrupt_value(side, pair, offset & 12)));
        }
        self.read_common(offset)
    }

    fn read_common(&self, offset: u32) -> u32 {
        let Some((pair, register)) = Self::pair_register(offset) else {
            return self.r[offset];
        };
        let [rx, tx] = [RX, TX].map(|side| self.channels[side][pair]);
        let state = |channel: Channel| channel.descriptor & 0x3_ffff | (channel.on as u32) << 20;
        const QUEUE_EMPTY: u32 = 1 << 1;
        match register {
            GDMA_INFIFO_STATUS_CH0_REG | GDMA_OUTFIFO_STATUS_CH0_REG => QUEUE_EMPTY,
            // The top bit says that the list is parked.
            GDMA_IN_LINK_CH0_REG => self.r[offset] & 0x1f_ffff | (!rx.on as u32) << 24,
            GDMA_OUT_LINK_CH0_REG => self.r[offset] & 0xf_ffff | (!tx.on as u32) << 23,
            GDMA_IN_STATE_CH0_REG => state(rx),
            GDMA_OUT_STATE_CH0_REG => state(tx),
            GDMA_IN_DSCR_CH0_REG => rx.descriptor,
            GDMA_OUT_DSCR_CH0_REG => tx.descriptor,
            GDMA_IN_DSCR_BF0_CH0_REG => rx.last,
            GDMA_OUT_DSCR_BF0_CH0_REG => tx.last,
            _ => self.r[offset],
        }
    }

    pub fn write(&mut self, s: &mut Sys, mem: &Mem, offset: u32, value: u32) {
        if self.s3 {
            if let Some((side, pair, register)) = Self::s3_interrupt(offset) {
                return self.write_interrupt(s, side, pair, register, value);
            }
            if let Some(offset) = Self::s3_register(offset) {
                self.write_common(s, mem, offset, value);
            }
            return;
        }
        if self.c6 {
            if let Some((side, pair, register)) = Self::c6_interrupt(offset) {
                return self.write_interrupt(s, side, pair, register, value);
            }
        } else if offset < 0x30 {
            let (pair, values) = ((offset / 0x10) as usize, Self::unpack(value));
            return [RX, TX]
                .into_iter()
                .for_each(|side| self.write_interrupt(s, side, pair, offset & 12, values[side]));
        }
        self.write_common(s, mem, offset, value);
    }

    fn write_common(&mut self, s: &mut Sys, mem: &Mem, offset: u32, value: u32) {
        let old = self.r.store(offset, value);
        let Some((pair, register)) = Self::pair_register(offset) else {
            return;
        };
        match register {
            GDMA_IN_CONF0_CH0_REG | GDMA_OUT_CONF0_CH0_REG if value & !old & 1 != 0 => {
                let side = if register == GDMA_IN_CONF0_CH0_REG { RX } else { TX };
                self.channels[side][pair] = Channel::default();
                s.cancel(moves(pair));
            }
            GDMA_IN_LINK_CH0_REG => {
                self.r[offset] = value & 0x1f_ffff;
                self.command(s, mem, RX, pair, value, value >> 21);
            }
            GDMA_OUT_LINK_CH0_REG => {
                self.r[offset] = value & 0xf_ffff;
                self.command(s, mem, TX, pair, value, value >> 20);
                if self.channels[TX][pair].on {
                    self.kicked = Some(self.r[of_pair(GDMA_OUT_PERI_SEL_CH0_REG, pair)] as u8 & 0x3f);
                }
            }
            _ => {}
        }
    }

    /// Bits 0 to 2 of `command` stop, start and restart a list.
    fn command(&mut self, s: &mut Sys, mem: &Mem, side: usize, pair: usize, link: u32, command: u32) {
        let start = self.descriptor_at(link);
        let channel = &mut self.channels[side][pair];
        if command & 1 != 0 {
            channel.on = false;
        }
        if command & 2 != 0 {
            *channel = Channel {
                on: true,
                descriptor: start,
                ..Channel::default()
            };
        }
        if command & 4 != 0 && !channel.on {
            // Looks again at the `next` of the descriptor at which the list ended.
            let next = mem.read(channel.last.wrapping_add(8), 4).unwrap_or(0);
            if next != 0 {
                (channel.descriptor, channel.position, channel.on) = (next, 0, true);
            }
        }
        self.plan_copy(s, mem, pair, 20);
    }
}
