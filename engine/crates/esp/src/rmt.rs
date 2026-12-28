//! RMT: two transmitters and two receivers (four of each on the S3), with a memory block of 48
//! symbols each. A symbol is two pulses, each a level and a length in ticks of the channel.
//!
//! The registers come in the same order on every chip, so each offset follows from the number of
//! channels: some words for every channel, then a fixed distance.

use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::chip::Severity;
use silicon::time::Ps;

const BLOCK: usize = 48;

/// First word of a group of registers: words for each channel, and words after them.
type Place = (usize, usize);
const TX_CONF: Place = (2, 0);
/// Two for each receiver.
const RX_CONF: Place = (3, 0);
const STATUS: Place = (5, 0);
const RX_STATUS: Place = (6, 0);
const INT_RAW: Place = (7, 0);
const INT_ST: Place = (7, 1);
const INT_ENA: Place = (7, 2);
const INT_CLR: Place = (7, 3);
const CARRIER_DUTY: Place = (7, 4);
const TX_LIM: Place = (9, 4);
const RX_LIM: Place = (10, 4);
const SYS_CONF: Place = (11, 4);
const TX_SIM: Place = (11, 5);

// Interrupt bits of the first transmitter; the next one has the next bit
const TX_END: u32 = 0;
const TX_ERROR: u32 = 4;
const TX_THRESHOLD: u32 = 8;
const TX_LOOP: u32 = 12;

/// Interrupt bits of the first receiver.
#[derive(Clone, Copy)]
struct RxBits {
    end: u32,
    error: u32,
    threshold: u32,
}

/// `dma_access_en` of channels 3 and 7 of the S3 (`rmt_struct.h`): word and bit.
const S3_DMA: [(usize, u32, usize); 2] = [(11, 25, 3), (18, 23, 7)];

#[derive(Default)]
struct Tx {
    on: bool,
    /// Started, but waiting for its partner in a synchronous group.
    armed: bool,
    /// Next pulse, counted from the start of the channel's memory.
    pos: usize,
    /// Symbols since the last threshold event.
    count: u32,
    loops: u32,
    /// When the pulse on the wire began and ends.
    from: Ps,
    until: Ps,
    /// Level of the pulse, and the carrier periods of it that are over.
    level: bool,
    carrier: Option<u64>,
}

#[derive(Default)]
struct Rx {
    on: bool,
    pos: usize,
    count: u32,
    /// Start and level of the pulse being measured.
    current: Option<(Ps, bool)>,
    /// The one before, in case the current pulse is a glitch.
    previous: Option<(Ps, bool)>,
}

pub struct Rmt {
    r: Regs,
    raw: u32,
    interrupt: u8,
    output: u8,
    input: u8,
    /// Channels in each direction.
    pub channels: usize,
    rx_bits: RxBits,
    tx: Vec<Tx>,
    rx: Vec<Rx>,
    ram: Vec<u32>,
}

impl Rmt {
    pub fn new(s: &Sys) -> Rmt {
        let (interrupt, output, input) = match s.model {
            Model::C3 => (c3::ETS_RMT_INTR_SOURCE, c3::RMT_SIG_OUT0_IDX, c3::RMT_SIG_IN0_IDX),
            Model::C6 => (c6::ETS_RMT_INTR_SOURCE, c6::RMT_SIG_OUT0_IDX, c6::RMT_SIG_IN0_IDX),
            Model::S3 => (s3::ETS_RMT_INTR_SOURCE, s3::RMT_SIG_OUT0_IDX, s3::RMT_SIG_IN0_IDX),
            Model::Esp32 => unreachable!("it has a block of another make"),
        };
        let channels = if s.s3() { 4 } else { 2 };
        let [end, error, threshold] = if s.s3() { [16, 20, 24] } else { [2, 6, 10] };
        Rmt {
            r: Regs::new(s.table, "RMT", 0x100),
            raw: 0,
            interrupt,
            output,
            input,
            channels,
            rx_bits: RxBits { end, error, threshold },
            tx: (0..channels).map(|_| Tx::default()).collect(),
            rx: (0..channels).map(|_| Rx::default()).collect(),
            ram: vec![0; 2 * channels * BLOCK],
        }
    }

    /// The memory keeps its contents.
    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = Rmt {
            ram: std::mem::take(&mut self.ram),
            ..Rmt::new(s)
        };
        for n in 0..self.channels {
            s.cancel(Source::Rmt0Tx.plus(n));
            s.cancel(Source::Rmt0Rx.plus(n));
            p.set(s, self.output + n as u8, false);
        }
        s.set_irq(self.interrupt, false);
    }

    /// The input signal of a receiver.
    pub fn signal(&self, n: usize) -> u8 {
        self.input + n as u8
    }

    /// Offset of register `n` of a group.
    fn at(&self, (each, after): Place, n: usize) -> u32 {
        4 * (each * self.channels + after + n) as u32
    }

    fn conf(&self, n: usize) -> u32 {
        self.r[self.at(TX_CONF, n)]
    }

    fn rx_conf(&self, n: usize) -> [u32; 2] {
        let at = self.at(RX_CONF, 2 * n);
        [self.r[at], self.r[at + 4]]
    }

    fn tx_limit(&self, n: usize) -> u32 {
        self.r[self.at(TX_LIM, n)]
    }

    fn enabled(&self) -> u32 {
        self.r[self.at(INT_ENA, 0)]
    }

    fn update_interrupt(&self, s: &mut Sys) {
        s.set_irq(self.interrupt, self.raw & self.enabled() != 0);
    }

    fn raise(&mut self, s: &mut Sys, bit: u32, n: usize) {
        self.raw |= 1 << (bit + n as u32);
        self.update_interrupt(s);
    }

    /// `n` periods of the group clock: PCR divides it on the C6.
    fn group(&self, s: &Sys, n: u64) -> Ps {
        if s.c6() {
            return periods(n, s.hz.rmt);
        }
        let c = self.r[self.at(SYS_CONF, 0)];
        let hz = match RMT_SCLK_SEL.get(c) {
            1 => s.hz.apb,
            2 => s.hz.rc_fast,
            _ => s.hz.xtal,
        };
        let whole = RMT_SCLK_DIV_NUM.get(c) as u64 + 1;
        let (a, b) = (RMT_SCLK_DIV_A.get(c) as u64, RMT_SCLK_DIV_B.get(c) as u64);
        // Fractional divider: whole + b / a.
        match a {
            0 => periods(n * whole, hz),
            _ => periods(n * (whole * a + b), hz * a),
        }
    }

    // Transmitter

    fn begin(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        self.tx[n].armed = true;
        let sim = self.r[self.at(TX_SIM, 0)];
        let (channels, all) = (self.channels, (1 << self.channels) - 1);
        let group = match sim >> channels & 1 != 0 && sim >> n & 1 != 0 {
            true => sim & all,
            false => 1 << n,
        };
        if (0..channels).any(|i| group >> i & 1 != 0 && !self.tx[i].armed) {
            return;
        }
        for i in (0..channels).filter(|i| group >> i & 1 != 0) {
            self.tx[i] = Tx {
                on: true,
                pos: self.tx[i].pos,
                ..Tx::default()
            };
            self.pulse(s, p, i);
        }
    }

    /// Takes the next pulse from the memory and puts it on the wire.
    fn pulse(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        let conf = self.conf(n);
        let blocks = s.of_s3(RMT_MEM_SIZE_CH0, s3::RMT_MEM_SIZE_CH0).get(conf) as usize;
        let size = 2 * BLOCK * blocks.clamp(1, 2 * self.channels - n);
        let limit = self.tx_limit(n);
        // The end marker sends a looping transmitter back to the start.
        let mut wrapped = false;
        let (ticks, level) = loop {
            if self.tx[n].pos >= size {
                if !RMT_MEM_TX_WRAP_EN_CH0.on(conf) {
                    let message =
                        || format!("RMT channel {n} ran past the end of its memory: no end marker and wrapping is off");
                    s.find(Severity::Warning, "rmt-no-end", n as u32, message);
                    self.raise(s, TX_ERROR, n);
                    return self.finish(s, p, n, false);
                }
                self.tx[n].pos = 0;
            }
            let at = (n * BLOCK + self.tx[n].pos / 2) % self.ram.len();
            let half = self.ram[at] >> (16 * (self.tx[n].pos & 1));
            if half & 0x7fff != 0 {
                break (half & 0x7fff, half >> 15 & 1 != 0);
            }
            // A second end marker in a row means there is nothing to loop.
            if !RMT_TX_CONTI_MODE_CH0.on(conf) || wrapped {
                return self.finish(s, p, n, !wrapped);
            }
            wrapped = true;
            self.tx[n].pos = 0;
            if RMT_TX_LOOP_CNT_EN_CH0.on(limit) {
                self.tx[n].loops += 1;
                if self.tx[n].loops >= RMT_TX_LOOP_NUM_CH0.get(limit) {
                    self.tx[n].loops = 0;
                    self.raise(s, TX_LOOP, n);
                    let stops =
                        s.c6() && c6::RMT_LOOP_STOP_EN_CH0.on(limit) || s.s3() && s3::RMT_LOOP_STOP_EN_CH0.on(limit);
                    if stops {
                        return self.finish(s, p, n, false);
                    }
                }
            }
        };
        let divider = match RMT_DIV_CNT_CH0.get(conf) {
            0 => 256,
            divider => divider as u64,
        };
        let carried = RMT_CARRIER_EN_CH0.on(conf) && RMT_CARRIER_OUT_LV_CH0.on(conf) == level;
        let time = self.group(s, divider * ticks as u64);
        let tx = &mut self.tx[n];
        tx.pos += 1;
        (tx.from, tx.until) = (s.now, s.now + time);
        (tx.level, tx.carrier) = (level, carried.then_some(0));
        p.set(s, self.output + n as u8, level);
        self.schedule(s, n);
    }

    /// The times in one period of the carrier in group clocks: at the level, and in all.
    fn carrier(&self, n: usize) -> (u64, u64) {
        let duty = self.r[self.at(CARRIER_DUTY, n)];
        let (high, low) = ((duty >> 16) as u64 + 1, (duty & 0xffff) as u64 + 1);
        (high, high + low)
    }

    /// Asks for the next change of the wire: an edge of the carrier or the end of the pulse.
    fn schedule(&self, s: &mut Sys, n: usize) {
        let tx = &self.tx[n];
        let mut at = tx.until;
        if let Some(period) = tx.carrier {
            let (high, whole) = self.carrier(n);
            let fall = tx.from + self.group(s, period * whole + high);
            let rise = tx.from + self.group(s, (period + 1) * whole);
            at = at.min(if fall > s.now { fall } else { rise });
        }
        s.at(Source::Rmt0Tx.plus(n), at);
    }

    fn finish(&mut self, s: &mut Sys, p: &mut Pins, n: usize, done: bool) {
        let conf = self.conf(n);
        (self.tx[n].on, self.tx[n].armed) = (false, false);
        s.cancel(Source::Rmt0Tx.plus(n));
        if RMT_IDLE_OUT_EN_CH0.on(conf) {
            p.set(s, self.output + n as u8, RMT_IDLE_OUT_LV_CH0.on(conf));
        }
        if done {
            self.raise(s, TX_END, n);
        }
    }

    pub fn tx_due(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        if let Some(period) = self.tx[n].carrier.filter(|_| s.now < self.tx[n].until) {
            let (_, whole) = self.carrier(n);
            let rise = self.tx[n].from + self.group(s, (period + 1) * whole);
            let (level, next) = match s.now >= rise {
                true => (self.tx[n].level, period + 1),
                false => (!self.tx[n].level, period),
            };
            p.set(s, self.output + n as u8, level);
            self.tx[n].carrier = Some(next);
            return self.schedule(s, n);
        }
        // Every second pulse completes a symbol.
        if self.tx[n].pos.is_multiple_of(2) {
            self.tx[n].count += 1;
            if self.tx[n].count >= RMT_TX_LIM_CH0.get(self.tx_limit(n)).max(1) {
                self.tx[n].count = 0;
                self.raise(s, TX_THRESHOLD, n);
            }
        }
        self.pulse(s, p, n);
    }

    // Receiver

    fn put(&mut self, s: &mut Sys, n: usize, ticks: u32, level: bool) {
        let [c0, c1] = self.rx_conf(n);
        let channels = self.channels;
        let blocks = s.of_s3(RMT_MEM_SIZE_CH2, s3::RMT_MEM_SIZE_CH4).get(c0);
        let size = 2 * BLOCK * (blocks as usize).clamp(1, channels - n);
        let limit = RMT_RX_LIM_CH2.get(self.r[self.at(RX_LIM, n)]).max(1);
        if self.rx[n].pos >= size {
            if !RMT_MEM_RX_WRAP_EN_CH2.on(c1) {
                return self.raise(s, self.rx_bits.error, n);
            }
            self.rx[n].pos = 0;
        }
        let x = &mut self.rx[n];
        let word = &mut self.ram[(channels + n) * BLOCK + x.pos / 2];
        let shift = 16 * (x.pos & 1);
        *word = *word & !(0xffff << shift) | (ticks.min(0x7fff) | (level as u32) << 15) << shift;
        x.pos += 1;
        if x.pos & 1 == 0 {
            x.count += 1;
            if x.count >= limit {
                x.count = 0;
                self.raise(s, self.rx_bits.threshold, n);
            }
        }
    }

    /// The input of a receiver may have changed.
    pub fn edge(&mut self, s: &mut Sys, n: usize, high: bool) {
        if !self.rx[n].on {
            return;
        }
        let [c0, c1] = self.rx_conf(n);
        let divider = match RMT_DIV_CNT_CH2.get(c0) {
            0 => 256,
            divider => divider as u64,
        };
        let tick = self.group(s, divider);
        let filter = match RMT_RX_FILTER_EN_CH2.on(c1) {
            true => self.group(s, RMT_RX_FILTER_THRES_CH2.get(c1) as u64),
            false => 0,
        };
        if let Some((from, level)) = self.rx[n].current {
            if level == high {
                return;
            }
            if s.now - from < filter {
                // A glitch: the pulse before it goes on.
                let x = &mut self.rx[n];
                x.current = x.previous.take();
                if x.current.is_some() {
                    x.pos -= 1;
                    if x.pos & 1 != 0 {
                        x.count = x.count.saturating_sub(1);
                    }
                }
                return;
            }
            let ticks = ((s.now - from + tick / 2) / tick).clamp(1, 0x7fff);
            self.put(s, n, ticks as u32, level);
            self.rx[n].previous = Some((from, level));
        }
        self.rx[n].current = Some((s.now, high));
        let idle = RMT_IDLE_THRES_CH2.get(c0) as u64;
        s.after(Source::Rmt0Rx.plus(n), tick * idle);
    }

    /// No edge for the idle threshold: the frame is over.
    pub fn idle(&mut self, s: &mut Sys, n: usize) {
        if let Some((_, level)) = self.rx[n].current.take() {
            self.put(s, n, 0, level);
            self.rx[n].on = false;
            self.raise(s, self.rx_bits.end, n);
        }
    }

    // Registers

    pub fn ram_read(&self, offset: u32) -> u32 {
        self.ram.get(offset as usize / 4).copied().unwrap_or(0)
    }

    pub fn ram_write(&mut self, offset: u32, value: u32) {
        if let Some(word) = self.ram.get_mut(offset as usize / 4) {
            *word = value;
        }
    }

    pub fn read(&self, offset: u32) -> u32 {
        let from = |place| offset.wrapping_sub(self.at(place, 0)) as usize / 4;
        let channels = self.channels;
        if offset == self.at(INT_RAW, 0) {
            self.raw
        } else if offset == self.at(INT_ST, 0) {
            self.raw & self.enabled()
        } else if from(STATUS) < channels {
            let n = from(STATUS);
            let at = (n * BLOCK + self.tx[n].pos / 2) as u32;
            let state = if channels == 4 {
                s3::RMT_STATE_CH0
            } else {
                RMT_STATE_CH0
            };
            // The address has one more bit on the S3, where the others have none.
            state.put(self.tx[n].on as u32) | s3::RMT_MEM_RADDR_EX_CH0.put(at)
        } else if from(RX_STATUS) < channels {
            let n = from(RX_STATUS);
            let x = &self.rx[n];
            let at = ((channels + n) * BLOCK + x.pos.div_ceil(2)) as u32;
            RMT_STATE_CH2.put(x.current.is_some() as u32) | s3::RMT_MEM_WADDR_EX_CH4.put(at)
        } else {
            self.r[offset & 0xfc]
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        let from = |place| offset.wrapping_sub(self.at(place, 0)) as usize / 4;
        let (transmitter, receiver) = (from(TX_CONF), from(RX_CONF));
        if s.s3() {
            for (word, bit, channel) in S3_DMA {
                if offset as usize / 4 == word && value >> bit & 1 != 0 {
                    s.find(Severity::Error, "unsupported-mode", offset, || {
                        format!(
                            "RMT channel {channel} with DMA is not modelled: it uses its own memory, which the \
                             program does not fill"
                        )
                    });
                }
            }
        }
        if transmitter < self.channels {
            self.write_tx(s, p, transmitter, value);
        } else if receiver < 2 * self.channels && receiver % 2 == 1 {
            // The second register of each receiver.
            self.write_rx(s, receiver / 2, value);
        } else if offset == self.at(INT_CLR, 0) {
            self.raw &= !value;
            self.update_interrupt(s);
        } else {
            self.r.store(offset & 0xfc, value);
            self.update_interrupt(s);
        }
    }

    fn write_tx(&mut self, s: &mut Sys, p: &mut Pins, n: usize, value: u32) {
        let commands = RMT_TX_START_CH0.mask() | RMT_CONF_UPDATE_CH0.mask();
        self.r.store(self.at(TX_CONF, n), value & !commands);
        if RMT_MEM_RD_RST_CH0.on(value) {
            self.tx[n].pos = 0;
        }
        if RMT_TX_STOP_CH0.on(value) && self.tx[n].on {
            self.finish(s, p, n, false);
        }
        if !self.tx[n].on && RMT_IDLE_OUT_EN_CH0.on(value) {
            p.set(s, self.output + n as u8, RMT_IDLE_OUT_LV_CH0.on(value));
        }
        if RMT_TX_START_CH0.on(value) && !self.tx[n].on {
            self.begin(s, p, n);
        }
    }

    fn write_rx(&mut self, s: &mut Sys, n: usize, value: u32) {
        self.r
            .store(self.at(RX_CONF, 2 * n + 1), value & !RMT_CONF_UPDATE_CH2.mask());
        if RMT_MEM_WR_RST_CH2.on(value) {
            (self.rx[n].pos, self.rx[n].count) = (0, 0);
        }
        let on = RMT_RX_EN_CH2.on(value);
        if on != self.rx[n].on {
            let x = &mut self.rx[n];
            (x.on, x.current, x.previous) = (on, None, None);
            s.cancel(Source::Rmt0Rx.plus(n));
        }
    }
}
