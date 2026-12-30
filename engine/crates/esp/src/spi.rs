//! SPI2 (and SPI3 of the S3), the general SPI controller, as master and as slave. A master puts every clock edge on
//! its signals at its time and samples its input there: command, address, dummy and data phases
//! on one, two or four lines, from the 64-byte buffer or by DMA. A slave follows the edges of the
//! pads it is given.

use crate::gdma::{Gdma, Peripheral};
use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{Model, Source, Sys};
use silicon::chip::{BitWires, Severity};
use silicon::mem::Mem;
use silicon::time::{Ps, NEVER, SEC};

const DONE: u32 = SPI_TRANS_DONE_INT_RAW.mask();
const TX_EMPTY: u32 = SPI_DMA_OUTFIFO_EMPTY_ERR_INT_RAW.mask();
const RX_FULL: u32 = SPI_DMA_INFIFO_FULL_ERR_INT_RAW.mask();
const INTERRUPTS: u32 = 0x1f_ffff;

/// Signals of the GPIO matrix, with the same numbers as inputs and as outputs.
struct Signals {
    clock: u8,
    /// The data lines in the order of their weight: D, Q, WP and HD.
    lines: [u8; 4],
    selects: &'static [u8],
}

// Only the chip selects after the first differ between the C3 and the C6.
const LINES: [u8; 4] = [
    c3::FSPID_OUT_IDX,
    c3::FSPIQ_OUT_IDX,
    c3::FSPIWP_OUT_IDX,
    c3::FSPIHD_OUT_IDX,
];
const D: usize = 0;
const Q: usize = 1;
const C3: Signals = Signals {
    clock: c3::FSPICLK_OUT_IDX,
    lines: LINES,
    selects: &[
        c3::FSPICS0_OUT_IDX,
        c3::FSPICS1_OUT_IDX,
        c3::FSPICS2_OUT_IDX,
        c3::FSPICS3_OUT_IDX,
        c3::FSPICS4_OUT_IDX,
        c3::FSPICS5_OUT_IDX,
    ],
};
const C6: Signals = Signals {
    clock: c6::FSPICLK_OUT_IDX,
    lines: LINES,
    selects: &[
        c6::FSPICS0_OUT_IDX,
        c6::FSPICS1_OUT_IDX,
        c6::FSPICS2_OUT_IDX,
        c6::FSPICS3_OUT_IDX,
        c6::FSPICS4_OUT_IDX,
        c6::FSPICS5_OUT_IDX,
    ],
};
/// SPI2 and SPI3 of the S3. FSPICS0 to 5 follow each other, SPI3_HD and SPI3_WP are 69 and 70
/// (`soc/gpio_sig_map.h`).
const S3: [Signals; 2] = [
    Signals {
        clock: s3::FSPICLK_OUT_IDX,
        lines: [
            s3::FSPID_OUT_IDX,
            s3::FSPIQ_OUT_IDX,
            s3::FSPIWP_OUT_IDX,
            s3::FSPIHD_OUT_IDX,
        ],
        selects: &[
            s3::FSPICS0_OUT_IDX,
            s3::FSPICS0_OUT_IDX + 1,
            s3::FSPICS0_OUT_IDX + 2,
            s3::FSPICS0_OUT_IDX + 3,
            s3::FSPICS0_OUT_IDX + 4,
            s3::FSPICS0_OUT_IDX + 5,
        ],
    },
    Signals {
        clock: s3::SPI3_CLK_OUT_IDX,
        lines: [s3::SPI3_D_OUT_IDX, s3::SPI3_Q_IN_IDX, 70, 69],
        selects: &[s3::SPI3_CS0_OUT_IDX, s3::SPI3_CS1_OUT_IDX, s3::SPI3_CS2_OUT_IDX],
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    Command,
    Address,
    Dummy,
    /// Data out, and in at the same time if the transfer goes both ways at once.
    Write,
    Read,
    /// The clock has stopped, the chip select is still active.
    Hold,
}

/// The clock of a transfer. It goes in half periods: an odd step is the middle of a clock period.
#[derive(Clone, Copy, Default)]
struct Clock {
    start: Ps,
    step: u64,
    divisor: u64,
    hz: u64,
}

impl Clock {
    fn time(&self, step: u64) -> Ps {
        if self.hz == 0 {
            return NEVER;
        }
        self.start + (step as u128 * self.divisor as u128 * SEC as u128 / (2 * self.hz as u128)) as Ps
    }
}

/// Up to 32 bits of a phase on their way.
#[derive(Clone, Copy, Default)]
struct Word {
    bits: u32,
    done: u32,
    lanes: u32,
    sent: u32,
    received: u32,
}

/// What a slave has seen since it was selected.
#[derive(Default)]
struct Slave {
    selected: bool,
    /// Bits sampled, and bits put on the line.
    received: u32,
    sent: u32,
    sending: u8,
    /// Nothing was there to send.
    short: bool,
    receiving: u8,
    /// Bytes for DMA, held back until it is known whether they are the last.
    arrived: Vec<u8>,
}

pub struct Spi {
    /// 0 for SPI2, 1 for SPI3.
    n: usize,
    source: Source,
    peripheral: Peripheral,
    signals: &'static Signals,
    r: Regs,
    irq: u8,
    raw: u32,
    /// Order of the bits when sending and when receiving.
    order: [Field; 2],
    phase: Phase,
    /// Bits of the current phase in the words before this one.
    position: u32,
    word: Option<Word>,
    clock: Clock,
    slave: Slave,
    /// Where this transfer may hand over rows of bits, the bits of the row under way, and the last
    /// one handed over, which the data line has at the end.
    wires: Option<BitWires>,
    row: u8,
    last: Option<bool>,
}

impl Spi {
    pub fn new(s: &Sys, n: usize) -> Spi {
        let (source, peripheral) = [(Source::Spi2, Peripheral::Spi2), (Source::Spi3, Peripheral::Spi3)][n];
        Spi {
            n,
            source,
            peripheral,
            signals: s.each(&C3, &C6, &S3[n]),
            r: Regs::new(s.table, "SPI2", 0x100),
            irq: s.each(
                c3::ETS_SPI2_INTR_SOURCE,
                c6::ETS_GSPI2_INTR_SOURCE,
                [s3::ETS_SPI2_INTR_SOURCE, s3::ETS_SPI3_INTR_SOURCE][n],
            ),
            raw: 0,
            order: s.each(
                [c3::SPI_WR_BIT_ORDER, c3::SPI_RD_BIT_ORDER],
                [c6::SPI_WR_BIT_ORDER, c6::SPI_RD_BIT_ORDER],
                [s3::SPI_WR_BIT_ORDER, s3::SPI_RD_BIT_ORDER],
            ),
            phase: Phase::Idle,
            position: 0,
            word: None,
            clock: Clock::default(),
            slave: Slave::default(),
            wires: None,
            row: 0,
            last: None,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, pins: &mut Pins) {
        *self = Spi::new(s, self.n);
        s.cancel(self.source);
        self.irq(s);
        self.rest(s, pins);
    }

    fn on(&self, register: u32, field: Field) -> bool {
        self.r.on(register, field)
    }

    fn get(&self, register: u32, field: Field) -> u32 {
        field.get(self.r[register])
    }

    fn irq(&self, s: &mut Sys) {
        s.set_irq(self.irq, self.raw & self.r[SPI_DMA_INT_ENA_REG] != 0);
    }

    fn is_slave(&self) -> bool {
        self.on(SPI_SLAVE_REG, SPI_SLAVE_MODE)
    }

    /// Both directions at the same time.
    fn is_duplex(&self) -> bool {
        self.on(SPI_USER_REG, SPI_DOUTDIN)
    }

    fn lsb_first(&self, received: bool) -> bool {
        self.on(SPI_CTRL_REG, self.order[received as usize])
    }

    /// The source clock, and the cycles of it in one period of the SPI clock.
    fn rate(&self, s: &Sys) -> (u64, u64) {
        let hz = match s.model {
            Model::C3 | Model::S3 if self.on(SPI_CLK_GATE_REG, SPI_MST_CLK_SEL) => 80_000_000,
            Model::C3 | Model::S3 => s.hz.xtal,
            Model::C6 => s.hz.spi,
            Model::Esp32 => unreachable!("it has a block of another make"),
        };
        let value = self.r[SPI_CLOCK_REG];
        let divisor = match SPI_CLK_EQU_SYSCLK.on(value) {
            true => 1,
            false => (SPI_CLKDIV_PRE.get(value) as u64 + 1) * (SPI_CLKCNT_N.get(value) as u64 + 1),
        };
        (hz, divisor)
    }

    // Pads

    /// Clock, chip selects and the direction of the data lines between two words.
    fn rest(&self, s: &mut Sys, pins: &mut Pins) {
        let (slave, misc) = (self.is_slave(), self.r[SPI_MISC_REG]);
        pins.release(s, self.signals.clock, slave);
        self.signals
            .selects
            .iter()
            .for_each(|select| pins.release(s, *select, slave));
        if slave {
            return self.drive(s, pins, if self.answers() { 1 << Q } else { 0 });
        }
        pins.set(s, self.signals.clock, SPI_CK_IDLE_EDGE.on(misc));
        let busy = self.phase != Phase::Idle || SPI_CS_KEEP_ACTIVE.on(misc);
        for (index, select) in self.signals.selects.iter().enumerate() {
            let active = busy && misc >> index & 1 == 0;
            let active_high = SPI_MASTER_CS_POL.get(misc) >> index & 1 != 0;
            pins.set(s, *select, active == active_high);
        }
        self.drive(s, pins, self.driven());
    }

    /// Turns the output stages of the data lines on or off.
    fn drive(&self, s: &mut Sys, pins: &mut Pins, lines: u32) {
        for (index, line) in self.signals.lines.iter().enumerate() {
            pins.release(s, *line, lines >> index & 1 == 0);
        }
    }

    /// The data lines that a master drives in the current phase. With one line in use, WP and HD
    /// have the levels that a memory wants to see there.
    fn driven(&self) -> u32 {
        const ALL_BUT_Q: u32 = 0b1101;
        // The other side may begin to drive in the dummy phase already.
        let phase = match self.phase {
            Phase::Dummy if !self.on(SPI_USER_REG, SPI_USR_MOSI) => Phase::Read,
            phase => phase,
        };
        match (phase, self.shape(phase).1) {
            (Phase::Read, 1) if self.on(SPI_USER_REG, SPI_SIO) => ALL_BUT_Q & !(1 << D),
            (Phase::Read, 2) => 0b1100,
            (Phase::Read, 4) => 0,
            (_, 2 | 4) => 0b1111,
            _ => ALL_BUT_Q,
        }
    }

    fn put_clock(&self, s: &mut Sys, pins: &mut Pins, away: bool) {
        let misc = self.r[SPI_MISC_REG];
        if !SPI_CK_DIS.on(misc) {
            pins.set(s, self.signals.clock, SPI_CK_IDLE_EDGE.on(misc) != away);
        }
    }

    // Master

    fn start(&mut self, s: &mut Sys, pins: &mut Pins) {
        if self.on(SPI_SLAVE_REG, SPI_USR_CONF) {
            s.find(Severity::Error, "unmodelled-mode", SPI_SLAVE_REG, || {
                "SPI2: transfers that load their settings by DMA are not simulated: this one does not run".into()
            });
            return;
        }
        self.r.set(SPI_CMD_REG, SPI_USR, 1);
        (self.phase, self.position, self.word) = (Phase::Command, 0, None);
        let (hz, divisor) = self.rate(s);
        if hz == 0 {
            s.find(Severity::Warning, "spi-no-clock", 0, || {
                "SPI2 was started, but the clock chosen for it is off: the transfer does not end".into()
            });
        }
        let setup = match self.on(SPI_USER_REG, SPI_CS_SETUP) {
            true => self.get(SPI_USER1_REG, SPI_CS_SETUP_TIME) as u64 + 1,
            false => 0,
        };
        self.clock = Clock {
            start: s.now,
            step: 2 * setup,
            divisor,
            hz,
        };
        self.rest(s, pins);
        let idle_high = self.on(SPI_MISC_REG, SPI_CK_IDLE_EDGE);
        self.wires = match self.on(SPI_MISC_REG, SPI_CK_DIS) {
            true => None,
            false => pins.passing(s, self.signals.clock, self.signals.lines[D], idle_high == self.late()),
        };
        (self.row, self.last) = (0, None);
        self.arm(s);
    }

    /// Data change on the first edge of the clock and are sampled on the second.
    fn late(&self) -> bool {
        self.on(SPI_USER_REG, SPI_CK_OUT_EDGE) != self.on(SPI_MISC_REG, SPI_CK_IDLE_EDGE)
    }

    /// The bits up to the end of the byte, if they may go out in one row.
    fn next_row(&self, pins: &Pins) -> u8 {
        let deaf = !self.listens() || pins.in_pad(self.signals.lines[Q]).is_err();
        match &self.word {
            Some(word) if self.wires.is_some() && word.lanes == 1 && deaf && self.phase != Phase::Read => {
                (8 - word.done % 8).min(word.bits - word.done) as u8
            }
            _ => 0,
        }
    }

    /// Hands over the row under way.
    fn give_row(&mut self, s: &mut Sys, pins: &Pins, count: u8) {
        let (Some(word), Some(wires)) = (self.word, self.wires) else {
            return;
        };
        let mut bits = 0;
        for _ in 0..count {
            let (shift, _) = Self::window(self.word.as_ref().unwrap_or(&word), self.lsb_first(false));
            bits = bits << 1 | word.sent >> shift & 1;
            self.sample(pins);
        }
        self.last = Some(bits & 1 != 0);
        s.give(wires, bits, count);
    }

    fn arm(&self, s: &mut Sys) {
        s.at(self.source, self.clock.time(self.clock.step));
    }

    /// Bits and lines of a phase; no bits when it is switched off.
    fn shape(&self, phase: Phase) -> (u32, u32) {
        let [user, control] = [SPI_USER_REG, SPI_CTRL_REG].map(|register| self.r[register]);
        let lanes = |value: u32, dual: Field, quad: Field| match (dual.on(value), quad.on(value)) {
            (_, true) => 4,
            (true, _) => 2,
            _ => 1,
        };
        let data = self.get(SPI_MS_DLEN_REG, SPI_MS_DATA_BITLEN) + 1;
        let (writes, reads) = (SPI_USR_MOSI.on(user), SPI_USR_MISO.on(user));
        match phase {
            Phase::Command if SPI_USR_COMMAND.on(user) => (
                self.get(SPI_USER2_REG, SPI_USR_COMMAND_BITLEN) + 1,
                lanes(control, SPI_FCMD_DUAL, SPI_FCMD_QUAD),
            ),
            Phase::Address if SPI_USR_ADDR.on(user) => (
                self.get(SPI_USER1_REG, SPI_USR_ADDR_BITLEN) + 1,
                lanes(control, SPI_FADDR_DUAL, SPI_FADDR_QUAD),
            ),
            Phase::Dummy if SPI_USR_DUMMY.on(user) => (self.get(SPI_USER1_REG, SPI_USR_DUMMY_CYCLELEN) + 1, 1),
            Phase::Write if writes => (data, lanes(user, SPI_FWRITE_DUAL, SPI_FWRITE_QUAD)),
            Phase::Read if reads && !(writes && self.is_duplex()) => {
                (data, lanes(control, SPI_FREAD_DUAL, SPI_FREAD_QUAD))
            }
            _ => (0, 1),
        }
    }

    fn listens(&self) -> bool {
        self.phase == Phase::Read
            || self.phase == Phase::Write && self.is_duplex() && self.on(SPI_USER_REG, SPI_USR_MISO)
    }

    pub fn fire(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Gdma, mem: &mut Mem) {
        if self.phase == Phase::Hold {
            self.phase = Phase::Idle;
            self.r.set(SPI_CMD_REG, SPI_USR, 0);
            self.rest(s, pins);
            self.raw |= DONE;
            return self.irq(s);
        }
        let late = self.late();
        if self.row > 0 {
            let count = std::mem::take(&mut self.row);
            self.give_row(s, pins, count);
        } else if self.clock.step % 2 == 1 {
            self.put_clock(s, pins, !late);
            self.sample(pins);
        } else {
            self.put_clock(s, pins, false);
            if !self.next_word(s, pins, dma, mem) {
                return;
            }
            self.row = self.next_row(pins);
            if self.row > 0 {
                self.put_others(s, pins, 1);
                self.clock.step += 2 * self.row as u64 - 1;
                return self.arm(s);
            }
            self.last = None;
            self.put_bits(s, pins);
            self.put_clock(s, pins, late);
        }
        self.clock.step += 1;
        self.arm(s);
    }

    /// Makes sure that there are bits to send. False when the transfer has none left.
    fn next_word(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Gdma, mem: &mut Mem) -> bool {
        if let Some(word) = self.word {
            if word.done < word.bits {
                return true;
            }
            if self.listens() {
                self.store(s, dma, mem, word);
            }
            self.position += word.bits;
            self.word = None;
        }
        loop {
            let (length, lanes) = self.shape(self.phase);
            if self.position < length {
                let bits = (length - self.position).min(32);
                let sent = self.output(s, dma, mem, bits);
                self.word = Some(Word {
                    bits,
                    lanes,
                    sent,
                    ..Word::default()
                });
                self.drive(s, pins, self.driven());
                return true;
            }
            self.position = 0;
            self.phase = match self.phase {
                Phase::Command => Phase::Address,
                Phase::Address => Phase::Dummy,
                Phase::Dummy => Phase::Write,
                Phase::Write => Phase::Read,
                _ => Phase::Hold,
            };
            if self.phase == Phase::Hold {
                if let Some(high) = self.last.take() {
                    pins.set(s, self.signals.lines[D], high);
                }
                if self.on(SPI_USER_REG, SPI_CS_HOLD) {
                    self.clock.step += 2 * self.get(SPI_USER1_REG, SPI_CS_HOLD_TIME) as u64;
                }
                self.arm(s);
                return false;
            }
        }
    }

    /// Where the next bits of a word are in it, and how many.
    fn window(word: &Word, lsb_first: bool) -> (u32, u32) {
        let count = word.lanes.min(word.bits - word.done);
        let shift = match lsb_first {
            true => word.done,
            false => word.bits - word.done - count,
        };
        (shift, count)
    }

    fn put_bits(&self, s: &mut Sys, pins: &mut Pins) {
        let Some(word) = &self.word else { return };
        let (shift, _) = Self::window(word, self.lsb_first(false));
        for (index, line) in self.signals.lines.iter().enumerate().take(word.lanes as usize) {
            pins.set(s, *line, word.sent >> shift >> index & 1 != 0);
        }
        self.put_others(s, pins, word.lanes);
    }

    /// WP and HD while they carry no data.
    fn put_others(&self, s: &mut Sys, pins: &mut Pins, lanes: u32) {
        for (index, level) in [(2, SPI_WP_POL), (3, SPI_HOLD_POL)] {
            if index as u32 >= lanes {
                pins.set(s, self.signals.lines[index], self.on(SPI_CTRL_REG, level));
            }
        }
    }

    fn sample(&mut self, pins: &Pins) {
        let (lsb_first, shared) = (self.lsb_first(true), self.on(SPI_USER_REG, SPI_SIO));
        let Some(word) = &mut self.word else { return };
        let first = if word.lanes == 1 && !shared { Q } else { D };
        let (shift, count) = Self::window(word, lsb_first);
        for index in 0..count {
            let high = pins.input(self.signals.lines[first + index as usize]);
            word.received |= (high as u32) << (shift + index);
        }
        word.done += count;
    }

    /// The next bits to send, the first one at the top or, with the lowest bit first, at the
    /// bottom.
    fn output(&mut self, s: &mut Sys, dma: &mut Gdma, mem: &mut Mem, bits: u32) -> u32 {
        let mut bytes = [0; 4];
        match self.phase {
            // Bytes go out in the order of the memory.
            Phase::Command => bytes = self.get(SPI_USER2_REG, SPI_USR_COMMAND_VALUE).to_le_bytes(),
            Phase::Address => bytes = self.r[SPI_ADDR_REG].to_be_bytes(),
            Phase::Write => {
                let bytes = &mut bytes[..bits.div_ceil(8) as usize];
                if !self.fetch(s, dma, mem, self.position / 8, bytes) {
                    self.ran_empty(s);
                }
            }
            _ => {}
        }
        match self.lsb_first(false) {
            true => u32::from_le_bytes(bytes) & u32::MAX >> (32 - bits),
            false => u32::from_be_bytes(bytes) >> (32 - bits),
        }
    }

    fn store(&mut self, s: &mut Sys, dma: &mut Gdma, mem: &mut Mem, word: Word) {
        let bytes = match self.lsb_first(true) {
            true => word.received.to_le_bytes(),
            false => (word.received << (32 - word.bits)).to_be_bytes(),
        };
        let end = self.position + word.bits > self.get(SPI_MS_DLEN_REG, SPI_MS_DATA_BITLEN);
        let count = word.bits.div_ceil(8) as usize;
        self.keep(s, dma, mem, self.position / 8, &bytes[..count], end);
    }

    // Data of both roles. "MISO" and "MOSI" in the names of the settings are the lines.

    fn buffer(offset: u32, upper: bool) -> (u32, u32) {
        let at = (offset + if upper { 32 } else { 0 }) & 63;
        (SPI_W0_REG + (at & !3), 8 * (at & 3))
    }

    /// Gets data to send. False if DMA has too few.
    fn fetch(&mut self, s: &mut Sys, dma: &mut Gdma, mem: &mut Mem, offset: u32, to: &mut [u8]) -> bool {
        if self.on(SPI_DMA_CONF_REG, SPI_DMA_TX_ENA) {
            let mut bytes = Vec::with_capacity(to.len());
            let count = dma.take(s, mem, self.peripheral, to.len(), &mut bytes);
            to[..count].copy_from_slice(&bytes);
            return count == to.len();
        }
        let upper = match self.is_slave() {
            true => SPI_USR_MISO_HIGHPART,
            false => SPI_USR_MOSI_HIGHPART,
        };
        for (index, byte) in to.iter_mut().enumerate() {
            let (register, shift) = Self::buffer(offset + index as u32, self.on(SPI_USER_REG, upper));
            *byte = (self.r[register] >> shift) as u8;
        }
        true
    }

    /// Puts received data where they belong.
    fn keep(&mut self, s: &mut Sys, dma: &mut Gdma, mem: &mut Mem, offset: u32, bytes: &[u8], end: bool) {
        if self.on(SPI_DMA_CONF_REG, SPI_DMA_RX_ENA) {
            if dma.give(s, mem, self.peripheral, bytes, end) < bytes.len() {
                self.raw |= RX_FULL;
                self.irq(s);
                s.find(Severity::Warning, "spi-dma-overrun", 0, || {
                    "SPI2 received more than the DMA list has room for: the rest is lost".into()
                });
            }
            return;
        }
        let upper = match self.is_slave() {
            true => SPI_USR_MOSI_HIGHPART,
            false => SPI_USR_MISO_HIGHPART,
        };
        for (index, byte) in bytes.iter().enumerate() {
            let (register, shift) = Self::buffer(offset + index as u32, self.on(SPI_USER_REG, upper));
            self.r[register] = self.r[register] & !(0xff << shift) | (*byte as u32) << shift;
        }
    }

    fn ran_empty(&mut self, s: &mut Sys) {
        self.raw |= TX_EMPTY;
        self.irq(s);
        s.find(Severity::Warning, "spi-dma-underrun", 0, || {
            "SPI2 ran out of data to send: the DMA list is shorter than the transfer or was not started".into()
        });
    }

    // Slave

    /// A selected slave drives its output line. When the hardware lets go of it is not published;
    /// here it does as other slaves do.
    fn answers(&self) -> bool {
        self.slave.selected && self.on(SPI_USER_REG, SPI_USR_MISO)
    }

    /// The level of a pad has changed.
    pub fn pad_changed(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Gdma, mem: &mut Mem, pad: usize) {
        if !self.is_slave() {
            return;
        }
        if pins.in_pad(self.signals.selects[0]) == Ok(pad) {
            let selected = pins.input(self.signals.selects[0]) == self.on(SPI_MISC_REG, SPI_SLAVE_CS_POL);
            if selected && !self.slave.selected {
                self.select(s, pins, dma, mem);
            } else if !selected && self.slave.selected {
                self.deselect(s, pins, dma, mem);
            }
        }
        if self.slave.selected && pins.in_pad(self.signals.clock) == Ok(pad) {
            let high = pins.input(self.signals.clock);
            if high != self.on(SPI_USER_REG, SPI_RSCK_I_EDGE) {
                self.slave_samples(s, pins, dma, mem);
            }
            if high == self.on(SPI_USER_REG, SPI_TSCK_I_EDGE) {
                self.slave_sends(s, pins, dma, mem);
            }
        }
    }

    fn select(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Gdma, mem: &mut Mem) {
        if !self.is_duplex() {
            s.find(Severity::Error, "unmodelled-mode", SPI_USER_REG, || {
                "SPI2: a half-duplex slave with its set of commands is not simulated: it does not answer".into()
            });
            return;
        }
        self.slave = Slave {
            selected: true,
            ..Slave::default()
        };
        // In modes 1 and 3 the first bit waits for the first edge.
        if !self.on(SPI_SLAVE_REG, SPI_CLK_MODE_13) {
            self.slave_sends(s, pins, dma, mem);
        }
        self.rest(s, pins);
    }

    fn slave_sends(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Gdma, mem: &mut Mem) {
        if !self.on(SPI_USER_REG, SPI_USR_MISO) {
            return;
        }
        let bit = self.slave.sent % 8;
        if bit == 0 {
            let mut byte = [0];
            self.slave.short = !self.fetch(s, dma, mem, self.slave.sent / 8, &mut byte);
            self.slave.sending = byte[0];
        }
        let shift = if self.lsb_first(false) { bit } else { 7 - bit };
        pins.set(s, self.signals.lines[Q], self.slave.sending >> shift & 1 != 0);
        self.slave.sent += 1;
    }

    fn slave_samples(&mut self, s: &mut Sys, pins: &Pins, dma: &mut Gdma, mem: &mut Mem) {
        // After the last bit the next byte is fetched as well, but nobody may want it.
        if std::mem::take(&mut self.slave.short) {
            self.ran_empty(s);
        }
        let bit = self.slave.received % 8;
        let shift = if self.lsb_first(true) { bit } else { 7 - bit };
        self.slave.receiving |= (pins.input(self.signals.lines[D]) as u8) << shift;
        self.slave.received += 1;
        if bit == 7 {
            self.slave_keeps(s, dma, mem);
        }
    }

    /// Puts a byte away, or the bits there are of it.
    fn slave_keeps(&mut self, s: &mut Sys, dma: &mut Gdma, mem: &mut Mem) {
        let byte = std::mem::take(&mut self.slave.receiving);
        if !self.on(SPI_USER_REG, SPI_USR_MOSI) {
            return;
        }
        if !self.on(SPI_DMA_CONF_REG, SPI_DMA_RX_ENA) {
            return self.keep(s, dma, mem, (self.slave.received - 1) / 8, &[byte], false);
        }
        if self.slave.arrived.len() == 4 {
            let bytes = std::mem::take(&mut self.slave.arrived);
            self.keep(s, dma, mem, 0, &bytes, false);
        }
        self.slave.arrived.push(byte);
    }

    fn deselect(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Gdma, mem: &mut Mem) {
        if !self.slave.received.is_multiple_of(8) {
            self.slave_keeps(s, dma, mem);
        }
        let bytes = std::mem::take(&mut self.slave.arrived);
        if !bytes.is_empty() {
            self.keep(s, dma, mem, 0, &bytes, true);
        }
        self.r.set(SPI_SLAVE1_REG, SPI_SLV_DATA_BITLEN, self.slave.received);
        self.slave.selected = false;
        self.rest(s, pins);
        self.raw |= DONE;
        self.irq(s);
    }

    // Registers

    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            SPI_DMA_INT_RAW_REG => self.raw,
            SPI_DMA_INT_ST_REG => self.raw & self.r[SPI_DMA_INT_ENA_REG],
            _ => self.r[offset & 0xfc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, pins: &mut Pins, offset: u32, value: u32) {
        match offset {
            SPI_CMD_REG => {
                // Settings take effect at once, so there is nothing left to do for SPI_UPDATE.
                let running = SPI_USR.put(self.on(SPI_CMD_REG, SPI_USR) as u32);
                self.r
                    .store(offset, value & !(SPI_USR.mask() | SPI_UPDATE.mask()) | running);
                // A slave waits for its chip select, whether it has been started or not.
                if SPI_USR.on(value) && self.phase == Phase::Idle && !self.is_slave() {
                    self.start(s, pins);
                }
            }
            // The driver of ESP-IDF sets and clears flags here, although the manual has the
            // register as read only.
            SPI_DMA_INT_RAW_REG => {
                self.raw = value & INTERRUPTS;
                self.irq(s);
            }
            SPI_DMA_INT_CLR_REG => {
                self.raw &= !value;
                self.irq(s);
            }
            SPI_DMA_INT_SET_REG => {
                self.raw |= value & INTERRUPTS;
                self.irq(s);
            }
            SPI_DMA_INT_ENA_REG => {
                self.r.store(offset, value);
                self.irq(s);
            }
            _ => {
                self.r.store(offset & 0xfc, value);
                if matches!(offset, SPI_MISC_REG | SPI_SLAVE_REG | SPI_USER_REG) && self.phase == Phase::Idle {
                    self.rest(s, pins);
                }
            }
        }
    }
}
