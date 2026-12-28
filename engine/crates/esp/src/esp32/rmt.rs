//! RMT of the first ESP32: eight channels over eight memory blocks of 64 symbols, each of which
//! sends or receives. A symbol is two pulses, each a level and a length in ticks of the channel.

use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::{periods, Source, Sys};
use silicon::chip::Severity;
use silicon::time::Ps;

pub const CHANNELS: usize = 8;
const BLOCK: usize = 64;

// Interrupt bits: end of sending, end of receiving and error for each channel in turn, then the
// thresholds.
const TX_END: u32 = 0;
const RX_END: u32 = 1;
const ERROR: u32 = 2;
const TX_THRESHOLD: u32 = 24;

/// Tick of the reference clock, REF_TICK.
const REFERENCE_HZ: u64 = 1_000_000;

#[derive(Clone, Copy, Default)]
struct Tx {
    on: bool,
    /// Next pulse, counted from the start of the channel's memory.
    pos: usize,
    /// Symbols since the last threshold event.
    count: u32,
    /// When the pulse on the wire began and ends.
    from: Ps,
    until: Ps,
    /// Level of the pulse, and the edges of its carrier so far if it has one.
    level: bool,
    carrier: Option<u64>,
}

#[derive(Clone, Copy, Default)]
struct Rx {
    on: bool,
    pos: usize,
    /// Start and level of the pulse being measured.
    current: Option<(Ps, bool)>,
    /// The one before, in case the current pulse is a glitch.
    previous: Option<(Ps, bool)>,
}

pub struct Rmt {
    r: Regs,
    raw: u32,
    tx: [Tx; CHANNELS],
    rx: [Rx; CHANNELS],
    ram: [u32; CHANNELS * BLOCK],
}

impl Rmt {
    pub fn new(s: &Sys) -> Rmt {
        Rmt {
            r: Regs::new(s.table, "RMT", 0x100),
            raw: 0,
            tx: Default::default(),
            rx: Default::default(),
            ram: [0; CHANNELS * BLOCK],
        }
    }

    /// The memory keeps its contents.
    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = Rmt {
            ram: self.ram,
            ..Rmt::new(s)
        };
        for n in 0..CHANNELS {
            s.cancel(Source::Rmt0.plus(n));
            p.set(s, RMT_SIG_OUT0_IDX + n as u8, false);
        }
        s.set_irq(ETS_RMT_INTR_SOURCE, false);
    }

    /// The input signal of a channel.
    pub fn signal(&self, n: usize) -> u8 {
        RMT_SIG_IN0_IDX + n as u8
    }

    fn conf(&self, n: usize) -> [u32; 2] {
        let at = RMT_CH0CONF0_REG + 8 * n as u32;
        [self.r[at], self.r[at + 4]]
    }

    fn update_interrupt(&self, s: &mut Sys) {
        s.set_irq(ETS_RMT_INTR_SOURCE, self.raw & self.r[RMT_INT_ENA_REG] != 0);
    }

    fn raise(&mut self, s: &mut Sys, bit: u32) {
        self.raw |= 1 << bit;
        self.update_interrupt(s);
    }

    /// `n` periods of the clock before the channel's divider.
    fn clock(&self, s: &Sys, n: usize, count: u64) -> Ps {
        let apb = RMT_REF_ALWAYS_ON_CH0.on(self.conf(n)[1]);
        periods(count, if apb { s.hz.apb } else { REFERENCE_HZ })
    }

    fn tick(&self, s: &Sys, n: usize) -> Ps {
        let divider = match RMT_DIV_CNT_CH0.get(self.conf(n)[0]) {
            0 => 256,
            divider => divider as u64,
        };
        self.clock(s, n, divider)
    }

    /// Half symbols of a channel's memory, which can take in the blocks of the channels after it.
    fn size(&self, n: usize) -> usize {
        let blocks = RMT_MEM_SIZE_CH0.get(self.conf(n)[0]) as usize;
        2 * BLOCK * blocks.clamp(1, CHANNELS - n)
    }

    // Transmitter

    /// Takes the next pulse from the memory and puts it on the wire.
    fn pulse(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        let [c0, c1] = self.conf(n);
        let size = self.size(n);
        // The end marker sends a looping transmitter back to the start.
        let mut wrapped = false;
        let (ticks, level) = loop {
            if self.tx[n].pos >= size {
                if !RMT_MEM_TX_WRAP_EN.on(self.r[RMT_APB_CONF_REG]) {
                    let message =
                        || format!("RMT channel {n} ran past the end of its memory: no end marker and wrapping is off");
                    s.find(Severity::Warning, "rmt-no-end", n as u32, message);
                    self.raise(s, 3 * n as u32 + ERROR);
                    return self.finish(s, p, n, false);
                }
                self.tx[n].pos = 0;
            }
            let at = n * BLOCK + self.tx[n].pos / 2;
            let half = self.ram[at] >> (16 * (self.tx[n].pos & 1));
            if half & 0x7fff != 0 {
                break (half & 0x7fff, half >> 15 & 1 != 0);
            }
            // A second end marker in a row means there is nothing to loop.
            if !RMT_TX_CONTI_MODE_CH0.on(c1) || wrapped {
                return self.finish(s, p, n, !wrapped);
            }
            wrapped = true;
            self.tx[n].pos = 0;
        };
        let carried = RMT_CARRIER_EN_CH0.on(c0) && RMT_CARRIER_OUT_LV_CH0.on(c0) == level;
        let time = self.tick(s, n) * ticks as u64;
        let tx = &mut self.tx[n];
        tx.pos += 1;
        (tx.from, tx.until) = (s.now, s.now + time);
        (tx.level, tx.carrier) = (level, carried.then_some(0));
        p.set(s, RMT_SIG_OUT0_IDX + n as u8, level);
        self.schedule(s, n);
    }

    /// When the carrier has its edge number `edge`, counted from 1. The carrier counts the source
    /// clock, not the divided one, and starts with the time for the level of the pulse.
    fn carrier_edge(&self, s: &Sys, n: usize, edge: u64) -> Ps {
        let duty = self.r[RMT_CH0CARRIER_DUTY_REG + 4 * n as u32];
        let (high, low) = ((duty >> 16) as u64, (duty & 0xffff) as u64);
        let first = if self.tx[n].level { high } else { low };
        let whole = (high + low).max(1);
        let counts = edge / 2 * whole + if edge % 2 == 1 { first } else { 0 };
        self.tx[n].from + self.clock(s, n, counts)
    }

    /// Asks for the next change of the wire: an edge of the carrier or the end of the pulse.
    fn schedule(&self, s: &mut Sys, n: usize) {
        let mut at = self.tx[n].until;
        if let Some(edges) = self.tx[n].carrier {
            at = at.min(self.carrier_edge(s, n, edges + 1));
        }
        s.at(Source::Rmt0.plus(n), at);
    }

    fn rest(&self, s: &mut Sys, p: &mut Pins, n: usize) {
        let c1 = self.conf(n)[1];
        if RMT_IDLE_OUT_EN_CH0.on(c1) {
            p.set(s, RMT_SIG_OUT0_IDX + n as u8, RMT_IDLE_OUT_LV_CH0.on(c1));
        }
    }

    fn finish(&mut self, s: &mut Sys, p: &mut Pins, n: usize, done: bool) {
        self.tx[n].on = false;
        s.cancel(Source::Rmt0.plus(n));
        self.rest(s, p, n);
        if done {
            self.raise(s, 3 * n as u32 + TX_END);
        }
    }

    fn tx_due(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        if let Some(edges) = self.tx[n].carrier.filter(|_| s.now < self.tx[n].until) {
            let level = self.tx[n].level ^ (edges % 2 == 0);
            p.set(s, RMT_SIG_OUT0_IDX + n as u8, level);
            self.tx[n].carrier = Some(edges + 1);
            return self.schedule(s, n);
        }
        // Every second pulse completes a symbol.
        if self.tx[n].pos.is_multiple_of(2) {
            self.tx[n].count += 1;
            let limit = RMT_TX_LIM_CH0.get(self.r[RMT_CH0_TX_LIM_REG + 4 * n as u32]);
            if self.tx[n].count >= limit.max(1) {
                self.tx[n].count = 0;
                self.raise(s, TX_THRESHOLD + n as u32);
            }
        }
        self.pulse(s, p, n);
    }

    /// The deadline of a channel: its transmitter's, else its receiver's.
    pub fn fire(&mut self, s: &mut Sys, p: &mut Pins, n: usize) {
        match self.tx[n].on {
            true => self.tx_due(s, p, n),
            false => self.idle(s, n),
        }
    }

    // Receiver

    fn put(&mut self, s: &mut Sys, n: usize, ticks: u32, level: bool) {
        if self.rx[n].pos >= self.size(n) {
            return self.raise(s, 3 * n as u32 + ERROR);
        }
        let x = &mut self.rx[n];
        let word = &mut self.ram[n * BLOCK + x.pos / 2];
        let shift = 16 * (x.pos & 1);
        *word = *word & !(0xffff << shift) | (ticks.min(0x7fff) | (level as u32) << 15) << shift;
        x.pos += 1;
    }

    /// The input of a channel may have changed.
    pub fn edge(&mut self, s: &mut Sys, n: usize, high: bool) {
        if !self.rx[n].on {
            return;
        }
        let [c0, c1] = self.conf(n);
        let tick = self.tick(s, n);
        let filter = match RMT_RX_FILTER_EN_CH0.on(c1) {
            true => periods(RMT_RX_FILTER_THRES_CH0.get(c1) as u64, s.hz.apb),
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
                x.pos -= x.current.is_some() as usize;
                return;
            }
            let ticks = ((s.now - from + tick / 2) / tick).clamp(1, 0x7fff);
            self.put(s, n, ticks as u32, level);
            self.rx[n].previous = Some((from, level));
        }
        self.rx[n].current = Some((s.now, high));
        s.after(Source::Rmt0.plus(n), tick * RMT_IDLE_THRES_CH0.get(c0) as u64);
    }

    /// No edge for the idle threshold: the frame is over.
    fn idle(&mut self, s: &mut Sys, n: usize) {
        if let Some((_, level)) = self.rx[n].current.take() {
            self.put(s, n, 0, level);
            self.raise(s, 3 * n as u32 + RX_END);
        }
    }

    // Registers

    /// The symbol memory, from 0x800 of the block on.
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
            RMT_CH0STATUS_REG..=RMT_CH7STATUS_REG => {
                let n = (offset - RMT_CH0STATUS_REG) as usize / 4;
                let state = match (self.tx[n].on, self.rx[n].current) {
                    (true, _) => 4,
                    (false, Some(_)) => 3,
                    _ => 0,
                };
                let read = (n * BLOCK + self.tx[n].pos / 2) as u32;
                let written = (n * BLOCK + self.rx[n].pos.div_ceil(2)) as u32;
                RMT_STATE_CH0.put(state) | RMT_MEM_RADDR_EX_CH0.put(read) | RMT_MEM_WADDR_EX_CH0.put(written)
            }
            RMT_INT_RAW_REG => self.raw,
            RMT_INT_ST_REG => self.raw & self.r[RMT_INT_ENA_REG],
            0..0x100 => self.r[offset],
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        match offset {
            // The second configuration register of each channel.
            RMT_CH0CONF0_REG..=RMT_CH7CONF1_REG if offset & 4 != 0 => {
                let n = (offset - RMT_CH0CONF1_REG) as usize / 8;
                self.command(s, p, n, offset, value);
            }
            RMT_INT_CLR_REG => {
                self.raw &= !value;
                self.update_interrupt(s);
            }
            RMT_INT_ENA_REG => {
                self.r.store(offset, value);
                self.update_interrupt(s);
            }
            0..0x100 => {
                self.r.store(offset, value);
            }
            _ => {}
        }
    }

    fn command(&mut self, s: &mut Sys, p: &mut Pins, n: usize, offset: u32, value: u32) {
        self.r.store(offset, value & !RMT_TX_START_CH0.mask());
        if RMT_MEM_RD_RST_CH0.on(value) {
            (self.tx[n].pos, self.tx[n].count) = (0, 0);
        }
        if RMT_MEM_WR_RST_CH0.on(value) {
            self.rx[n].pos = 0;
        }
        let listen = RMT_RX_EN_CH0.on(value);
        if listen != self.rx[n].on {
            let x = &mut self.rx[n];
            (x.on, x.current, x.previous) = (listen, None, None);
            if !self.tx[n].on {
                s.cancel(Source::Rmt0.plus(n));
            }
        }
        if self.tx[n].on {
            return;
        }
        if RMT_TX_START_CH0.on(value) {
            (self.tx[n].on, self.tx[n].count) = (true, 0);
            self.pulse(s, p, n);
        } else {
            self.rest(s, p, n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg::Table;
    use crate::sys::Model;
    use silicon::chip::Event;
    use silicon::time::US;

    const PAD: usize = 4;

    /// The registers of the first ESP32 with APB at 80 MHz, and channel `n` routed to a pad. The
    /// pads are those of the C3 until the ESP32 has its own.
    fn rig(n: usize) -> (Sys, Pins, Rmt) {
        let mut s = Sys::new(Model::C3);
        let mut pins = Pins::new(&s);
        pins.write_mux(&mut s, 4 + 4 * PAD as u32, 1 << 12);
        let select = crate::regs::GPIO_FUNC0_OUT_SEL_CFG_REG + 4 * PAD as u32;
        pins.write(&mut s, select, (RMT_SIG_OUT0_IDX + n as u8) as u32);
        pins.write(&mut s, crate::regs::GPIO_ENABLE_W1TS_REG, 1 << PAD);
        s.table = Table::esp32();
        s.hz.apb = 80_000_000;
        s.events.clear();
        let rmt = Rmt::new(&s);
        (s, pins, rmt)
    }

    fn run(s: &mut Sys, pins: &mut Pins, rmt: &mut Rmt, until: Ps) {
        while let Some((source, at)) = s.due(until) {
            s.now = at;
            let n = (0..CHANNELS).find(|&n| Source::Rmt0.plus(n) == source);
            rmt.fire(s, pins, n.expect("an RMT source"));
        }
        s.now = until;
    }

    /// Times and levels of the changes of the pad.
    fn edges(s: &Sys) -> Vec<(Ps, bool)> {
        let level = |e: &silicon::chip::Stamped| match e.event {
            Event::Pad { pad, .. } => (e.t, pad.drive.is_some_and(|d| d.volts > 1.0)),
        };
        s.events.iter().map(level).collect()
    }

    fn symbol(a: u32, first: bool, b: u32, second: bool) -> u32 {
        a | (first as u32) << 15 | (b | (second as u32) << 15) << 16
    }

    /// `rmt_ll`: configuration, then reset of the read address and start.
    fn start(s: &mut Sys, p: &mut Pins, rmt: &mut Rmt, n: usize, conf0: u32, conf1: u32) {
        let at = RMT_CH0CONF0_REG + 8 * n as u32;
        rmt.write(s, p, at, conf0);
        rmt.write(s, p, at + 4, conf1 | RMT_MEM_RD_RST_CH0.mask());
        rmt.write(s, p, at + 4, conf1 | RMT_TX_START_CH0.mask());
    }

    fn conf0() -> u32 {
        RMT_DIV_CNT_CH0.put(80) | RMT_MEM_SIZE_CH0.put(1) | RMT_IDLE_THRES_CH0.put(100)
    }

    fn conf1() -> u32 {
        RMT_REF_ALWAYS_ON_CH0.mask() | RMT_IDLE_OUT_EN_CH0.mask()
    }

    #[test]
    fn symbols_leave_at_their_times() {
        for n in [0, 7] {
            let (mut s, mut p, mut rmt) = rig(n);
            rmt.ram_write(4 * (n * BLOCK) as u32, symbol(10, true, 20, false));
            rmt.ram_write(4 * (n * BLOCK + 1) as u32, symbol(30, true, 40, false));
            rmt.write(&mut s, &mut p, RMT_INT_ENA_REG, 1 << (3 * n));
            start(&mut s, &mut p, &mut rmt, n, conf0(), conf1());
            run(&mut s, &mut p, &mut rmt, 99 * US);
            assert_eq!(rmt.read(RMT_INT_ST_REG), 0);
            run(&mut s, &mut p, &mut rmt, 200 * US);
            assert_eq!(
                edges(&s),
                [(0, true), (10 * US, false), (30 * US, true), (60 * US, false)]
            );
            assert_eq!(rmt.read(RMT_INT_ST_REG), 1 << (3 * n));
            assert_ne!(s.irq & 1 << ETS_RMT_INTR_SOURCE, 0);
            rmt.write(&mut s, &mut p, RMT_INT_CLR_REG, !0);
            assert_eq!(s.irq, 0);
        }
    }

    #[test]
    fn carrier_counts_the_source_clock() {
        let (mut s, mut p, mut rmt) = rig(2);
        // 38 kHz at half duty from 80 MHz, as `rmt_set_tx_carrier` computes it: 1052 and 1052.
        rmt.write(&mut s, &mut p, RMT_CH0CARRIER_DUTY_REG + 8, 1052 << 16 | 1052);
        rmt.ram_write(4 * 2 * BLOCK as u32, symbol(100, true, 50, false));
        let carried = conf0() | RMT_CARRIER_EN_CH0.mask() | RMT_CARRIER_OUT_LV_CH0.mask();
        start(&mut s, &mut p, &mut rmt, 2, carried, conf1());
        run(&mut s, &mut p, &mut rmt, 200 * US);
        // Half a period is 1052 / 80 MHz = 13.15 us; eight of them would pass the 100 us.
        let half = 13_150_000;
        let expected: Vec<(Ps, bool)> = (0..8).map(|i| (i * half, i % 2 == 0)).collect();
        assert_eq!(edges(&s), expected);
    }

    #[test]
    fn a_loop_repeats_and_the_threshold_asks_for_more() {
        let (mut s, mut p, mut rmt) = rig(1);
        rmt.ram_write(4 * BLOCK as u32, symbol(5, true, 5, false));
        rmt.ram_write(4 * BLOCK as u32 + 4, symbol(5, true, 5, false));
        rmt.write(&mut s, &mut p, RMT_CH0_TX_LIM_REG + 4, 2);
        start(
            &mut s,
            &mut p,
            &mut rmt,
            1,
            conf0(),
            conf1() | RMT_TX_CONTI_MODE_CH0.mask(),
        );
        run(&mut s, &mut p, &mut rmt, 19 * US);
        assert_eq!(rmt.read(RMT_INT_RAW_REG), 0);
        run(&mut s, &mut p, &mut rmt, 52 * US);
        assert_eq!(rmt.read(RMT_INT_RAW_REG), 1 << 25);
        assert_eq!(edges(&s).len(), 11);
        assert_eq!(RMT_STATE_CH0.get(rmt.read(RMT_CH0STATUS_REG + 4)), 4);
    }

    #[test]
    fn a_frame_without_end_marker_is_reported() {
        let (mut s, mut p, mut rmt) = rig(0);
        for i in 0..BLOCK {
            rmt.ram_write(4 * i as u32, symbol(1, true, 1, false));
        }
        start(&mut s, &mut p, &mut rmt, 0, conf0(), conf1());
        run(&mut s, &mut p, &mut rmt, 200 * US);
        assert_eq!(rmt.read(RMT_INT_RAW_REG) & 7, 1 << ERROR);
        assert_eq!(s.findings.len(), 1);
    }

    #[test]
    fn pulses_are_measured_and_glitches_left_out() {
        let (mut s, mut p, mut rmt) = rig(3);
        let at = RMT_CH0CONF0_REG + 8 * 3;
        rmt.write(&mut s, &mut p, at, conf0());
        let listen = RMT_REF_ALWAYS_ON_CH0.mask() | RMT_RX_FILTER_EN_CH0.mask() | RMT_RX_FILTER_THRES_CH0.put(100);
        rmt.write(
            &mut s,
            &mut p,
            at + 4,
            listen | RMT_MEM_WR_RST_CH0.mask() | RMT_RX_EN_CH0.mask(),
        );
        // The filter takes pulses of less than 100 APB periods, 1.25 us.
        let input = [(0, true), (10, false), (30, true), (31, false), (60, true)];
        for (us, high) in input {
            run(&mut s, &mut p, &mut rmt, us * US);
            rmt.edge(&mut s, 3, high);
        }
        run(&mut s, &mut p, &mut rmt, 500 * US);
        assert_eq!(rmt.ram_read(4 * 3 * BLOCK as u32), symbol(10, true, 50, false));
        assert_eq!(
            rmt.ram_read(4 * 3 * BLOCK as u32 + 4) & 0xffff,
            symbol(0, true, 0, false) & 0xffff
        );
        assert_eq!(rmt.read(RMT_INT_RAW_REG), 1 << (3 * 3 + RX_END));
    }
}
