//! RMT: two transmitters and two receivers over four memory blocks of 48 symbols. A symbol is
//! two pulses, each a level and a length in ticks of the channel.

use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::chip::Severity;
use silicon::time::Ps;

pub const CHANNELS: usize = 2;
const BLOCK: usize = 48;

// Registers that both chips have at the same place
const TX_CONF: u32 = 0x10;
const RX_CONF: u32 = 0x18;
const STATUS: u32 = 0x28;
const RX_STATUS: u32 = 0x30;
const INT_RAW: u32 = 0x38;
const INT_ST: u32 = 0x3c;
const INT_ENA: u32 = 0x40;
const INT_CLR: u32 = 0x44;
const CARRIER_DUTY: u32 = 0x48;
const TX_LIM: u32 = 0x58;
const RX_LIM: u32 = 0x60;
const SYS_CONF: u32 = 0x68;
const TX_SIM: u32 = 0x6c;

// Interrupt bits of channel 0; channel 1 has the next one up
const TX_END: u32 = 0;
const RX_END: u32 = 2;
const TX_ERROR: u32 = 4;
const RX_ERROR: u32 = 6;
const TX_THRESHOLD: u32 = 8;
const RX_THRESHOLD: u32 = 10;
const TX_LOOP: u32 = 12;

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
    tx: [Tx; CHANNELS],
    rx: [Rx; CHANNELS],
    ram: [u32; 2 * CHANNELS * BLOCK],
}

impl Rmt {
    pub fn new(s: &Sys) -> Rmt {
        let (interrupt, output, input) = match s.model {
            Model::C3 => (c3::ETS_RMT_INTR_SOURCE, c3::RMT_SIG_OUT0_IDX, c3::RMT_SIG_IN0_IDX),
            Model::C6 => (c6::ETS_RMT_INTR_SOURCE, c6::RMT_SIG_OUT0_IDX, c6::RMT_SIG_IN0_IDX),
        };
        Rmt {
            r: Regs::new(s.table, "RMT", 0x100),
            raw: 0,
            interrupt,
            output,
            input,
            tx: Default::default(),
            rx: Default::default(),
            ram: [0; 2 * CHANNELS * BLOCK],
        }
    }

    /// The memory keeps its contents.
    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = Rmt {
            ram: self.ram,
            ..Rmt::new(s)
        };
        for n in 0..CHANNELS {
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

    fn conf(&self, n: usize) -> u32 {
        self.r[TX_CONF + 4 * n as u32]
    }

    fn rx_conf(&self, n: usize) -> [u32; 2] {
        let at = RX_CONF + 8 * n as u32;
        [self.r[at], self.r[at + 4]]
    }

    fn tx_limit(&self, n: usize) -> u32 {
        self.r[TX_LIM + 4 * n as u32]
    }

    fn update_interrupt(&self, s: &mut Sys) {
        s.set_irq(self.interrupt, self.raw & self.r[INT_ENA] != 0);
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
        let c = self.r[SYS_CONF];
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
        let sim = self.r[TX_SIM];
        let all = (1 << CHANNELS) - 1;
        let group = match sim >> CHANNELS & 1 != 0 && sim >> n & 1 != 0 {
            true => sim & all,
            false => 1 << n,
        };
        if (0..CHANNELS).any(|i| group >> i & 1 != 0 && !self.tx[i].armed) {
            return;
        }
        for i in (0..CHANNELS).filter(|i| group >> i & 1 != 0) {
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
        let blocks = RMT_MEM_SIZE_CH0.get(conf) as usize;
        let size = 2 * BLOCK * blocks.clamp(1, 2 * CHANNELS - n);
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
                    if s.c6() && c6::RMT_LOOP_STOP_EN_CH0.on(limit) {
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
        let duty = self.r[CARRIER_DUTY + 4 * n as u32];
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
        let size = 2 * BLOCK * (RMT_MEM_SIZE_CH2.get(c0) as usize).clamp(1, CHANNELS - n);
        let limit = RMT_RX_LIM_CH2.get(self.r[RX_LIM + 4 * n as u32]).max(1);
        if self.rx[n].pos >= size {
            if !RMT_MEM_RX_WRAP_EN_CH2.on(c1) {
                return self.raise(s, RX_ERROR, n);
            }
            self.rx[n].pos = 0;
        }
        let x = &mut self.rx[n];
        let word = &mut self.ram[(CHANNELS + n) * BLOCK + x.pos / 2];
        let shift = 16 * (x.pos & 1);
        *word = *word & !(0xffff << shift) | (ticks.min(0x7fff) | (level as u32) << 15) << shift;
        x.pos += 1;
        if x.pos & 1 == 0 {
            x.count += 1;
            if x.count >= limit {
                x.count = 0;
                self.raise(s, RX_THRESHOLD, n);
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
            self.raise(s, RX_END, n);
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
        match offset {
            INT_RAW => self.raw,
            INT_ST => self.raw & self.r[INT_ENA],
            STATUS..RX_STATUS => {
                let n = (offset - STATUS) as usize / 4;
                let at = (n * BLOCK + self.tx[n].pos / 2) as u32;
                RMT_STATE_CH0.put(self.tx[n].on as u32) | RMT_MEM_RADDR_EX_CH0.put(at)
            }
            RX_STATUS..INT_RAW => {
                let n = (offset - RX_STATUS) as usize / 4;
                let x = &self.rx[n];
                let at = ((CHANNELS + n) * BLOCK + x.pos.div_ceil(2)) as u32;
                RMT_STATE_CH2.put(x.current.is_some() as u32) | RMT_MEM_WADDR_EX_CH2.put(at)
            }
            _ => self.r[offset & 0xfc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        match offset {
            TX_CONF..RX_CONF => {
                let n = (offset - TX_CONF) as usize / 4;
                self.r
                    .store(offset, value & !(RMT_TX_START_CH0.mask() | RMT_CONF_UPDATE_CH0.mask()));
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
            // The second register of each receiver.
            0x1c | 0x24 => {
                let n = (offset - RX_CONF) as usize / 8;
                self.r.store(offset, value & !RMT_CONF_UPDATE_CH2.mask());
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
            INT_CLR => {
                self.raw &= !value;
                self.update_interrupt(s);
            }
            INT_ENA => {
                self.r.store(offset, value);
                self.update_interrupt(s);
            }
            _ => {
                self.r.store(offset & 0xfc, value);
            }
        }
    }
}
