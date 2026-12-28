//! The I2C blocks as slaves (datasheet 4.3.10.1): they follow the edges of a master's clock,
//! and hold SCL low while the program has no byte for a read.

use crate::i2c::{ACTIVITY, GEN_CALL, QUEUE_DEPTH, RD_REQ, RESTART_DET, RX_DONE, RX_OVER, STALE_SLAVE_DATA};
use crate::i2c::{START_DET, STOP_DET};
use crate::registers::i2c0 as i2c;
use crate::soc::Soc;
use silicon::time::NEVER;

// Bits of IC_CON
const TEN_BIT_SLAVE: u32 = 1 << 3;
const SLAVE_DISABLE: u32 = 1 << 6;
const STOP_DET_IF_ADDRESSED: u32 = 1 << 7;

/// Marks the first byte after the address in the receive FIFO.
const FIRST_DATA_BYTE: u16 = 1 << 11;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Byte {
    /// Not following the bus.
    #[default]
    None,
    Address,
    Receive,
    Send,
}

/// What waits for its time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Due {
    /// SDA changes a hold time after the clock fell.
    Sda(bool),
    /// SCL is let go a setup time after SDA of a stretched byte.
    ReleaseClock,
}

#[derive(Clone, Default)]
pub struct Slave {
    byte: Byte,
    /// Rising edges of SCL in this byte.
    bit: u32,
    shift: u8,
    /// Addressed, and whether the master reads.
    target: Option<bool>,
    first: bool,
    /// The master acknowledged the byte sent.
    wanted: bool,
    stretching: bool,
    due: Option<Due>,
}

impl Slave {
    pub(crate) fn addressed(&self) -> bool {
        self.target.is_some()
    }

    pub(crate) fn stretching(&self) -> bool {
        self.stretching
    }
}

impl Soc {
    fn i2c_listens(&self, n: usize) -> bool {
        self.i2c_on(n) && self.i2c_value(n, i2c::IC_CON) & SLAVE_DISABLE == 0
    }

    /// Lets go of the bus and forgets the transfer.
    pub(crate) fn i2c_slave_off(&mut self, n: usize) {
        let block = &mut self.i2c[n];
        block.slave = Slave::default();
        (block.sda_low, block.scl_low, block.timer) = (false, false, NEVER);
    }

    /// The lines changed from `was` to `now`, each as SDA and SCL.
    pub(crate) fn i2c_slave_sees(&mut self, n: usize, was: (bool, bool), now: (bool, bool)) {
        if !self.i2c_listens(n) {
            return;
        }
        match (was.1, now.1) {
            (true, true) if was.0 && !now.0 => self.i2c_slave_start(n),
            (true, true) if !was.0 && now.0 => self.i2c_slave_stop(n),
            (false, true) => self.i2c_slave_samples(n, now.0),
            (true, false) => self.i2c_slave_clock_fell(n),
            _ => {}
        }
    }

    fn i2c_slave_start(&mut self, n: usize) {
        let again = self.i2c[n].slave.addressed();
        self.i2c_slave_off(n);
        self.i2c[n].slave.byte = Byte::Address;
        self.i2c[n].raw |= START_DET | if again { RESTART_DET } else { 0 };
    }

    fn i2c_slave_stop(&mut self, n: usize) {
        let mine = self.i2c[n].slave.addressed();
        self.i2c_slave_off(n);
        if mine || self.i2c_value(n, i2c::IC_CON) & STOP_DET_IF_ADDRESSED == 0 {
            self.i2c[n].raw |= STOP_DET;
        }
        self.i2c[n].raw &= !ACTIVITY;
    }

    fn i2c_slave_samples(&mut self, n: usize, sda: bool) {
        let block = &mut self.i2c[n];
        let slave = &mut block.slave;
        match slave.byte {
            Byte::None => return,
            Byte::Address | Byte::Receive if slave.bit < 8 => slave.shift = slave.shift << 1 | sda as u8,
            Byte::Send if slave.bit == 8 => {
                slave.wanted = !sda;
                if sda {
                    block.raw |= RX_DONE;
                } else if block.tx.is_empty() {
                    block.raw |= RD_REQ;
                }
            }
            _ => {}
        }
        block.slave.bit += 1;
    }

    fn i2c_slave_drive(&mut self, n: usize, low: bool) {
        self.i2c[n].slave.due = Some(Due::Sda(low));
        let hold = self.i2c_hold(n);
        self.i2c[n].timer = self.i2c_after(hold);
    }

    fn i2c_slave_clock_fell(&mut self, n: usize) {
        let slave = &self.i2c[n].slave;
        let (byte, bit, shift) = (slave.byte, slave.bit, slave.shift);
        match (byte, bit) {
            (Byte::Address, 8) => self.i2c_slave_address(n, shift),
            (Byte::Receive, 8) => self.i2c_slave_takes(n, shift),
            (Byte::Address | Byte::Receive, 9) => {
                self.i2c[n].slave.bit = 0;
                if self.i2c[n].slave.target == Some(true) {
                    self.i2c[n].slave.byte = Byte::Send;
                    self.i2c_slave_next_byte(n);
                } else {
                    self.i2c[n].slave.byte = Byte::Receive;
                    self.i2c_slave_drive(n, false);
                }
            }
            (Byte::Send, 1..=7) => self.i2c_slave_drive(n, shift >> (7 - bit) & 1 == 0),
            // The master answers.
            (Byte::Send, 8) => self.i2c_slave_drive(n, false),
            (Byte::Send, 9) => {
                self.i2c[n].slave.bit = 0;
                if self.i2c[n].slave.wanted {
                    self.i2c_slave_next_byte(n);
                } else {
                    self.i2c[n].slave.byte = Byte::None;
                }
            }
            _ => {}
        }
    }

    fn i2c_slave_address(&mut self, n: usize, byte: u8) {
        let control = self.i2c_value(n, i2c::IC_CON);
        let general = byte == 0 && self.i2c_value(n, i2c::IC_ACK_GENERAL_CALL) & 1 != 0;
        let own = (byte >> 1) as u32 == self.i2c_value(n, i2c::IC_SAR) & 0x7F && control & TEN_BIT_SLAVE == 0;
        if !general && !own {
            self.i2c[n].slave.byte = Byte::None;
            return;
        }
        let reads = own && !general && byte & 1 != 0;
        self.i2c[n].raw |= ACTIVITY | if general { GEN_CALL } else { 0 };
        (self.i2c[n].slave.target, self.i2c[n].slave.first) = (Some(reads), true);
        if reads {
            // Data left from an earlier transfer would be stale.
            if !self.i2c[n].tx.is_empty() {
                self.i2c_note_abort(n, STALE_SLAVE_DATA);
            }
            self.i2c[n].raw |= RD_REQ;
        }
        self.i2c_slave_drive(n, true);
    }

    fn i2c_slave_takes(&mut self, n: usize, byte: u8) {
        let refuses = self.i2c_value(n, i2c::IC_SLV_DATA_NACK_ONLY) & 1 != 0;
        let block = &mut self.i2c[n];
        let first = if std::mem::take(&mut block.slave.first) {
            FIRST_DATA_BYTE
        } else {
            0
        };
        if refuses {
            return;
        }
        if block.rx.len() >= QUEUE_DEPTH {
            block.raw |= RX_OVER;
            return;
        }
        block.rx.push_back(byte as u16 | first);
        self.i2c_slave_drive(n, true);
    }

    /// The master wants a byte: the next one of the queue, or SCL stays low until there is one.
    fn i2c_slave_next_byte(&mut self, n: usize) {
        match self.i2c[n].tx.pop_front() {
            Some(word) => {
                self.i2c[n].slave.shift = word as u8;
                self.i2c_slave_drive(n, word & 0x80 == 0);
            }
            None => {
                let block = &mut self.i2c[n];
                block.raw |= RD_REQ;
                (block.slave.stretching, block.scl_low, block.sda_low) = (true, true, false);
                (block.slave.due, block.timer) = (None, NEVER);
            }
        }
    }

    /// A byte arrived for a master that is held.
    pub(crate) fn i2c_slave_answers(&mut self, n: usize) {
        let Some(word) = self.i2c[n].tx.pop_front() else { return };
        let block = &mut self.i2c[n];
        (block.slave.shift, block.slave.stretching) = (word as u8, false);
        block.sda_low = word & 0x80 == 0;
        block.slave.due = Some(Due::ReleaseClock);
        let setup = self.i2c_value(n, i2c::IC_SDA_SETUP) as u64;
        self.i2c[n].timer = self.i2c_after(setup);
    }

    pub(crate) fn i2c_slave_due(&mut self, n: usize) {
        let block = &mut self.i2c[n];
        match block.slave.due.take() {
            Some(Due::Sda(low)) => block.sda_low = low,
            Some(Due::ReleaseClock) => block.scl_low = false,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i2c::{State, STOP_DET};
    use crate::registers::{id, resets, BLOCKS};

    const READ: u32 = 1 << 8;
    const STOP: u32 = 1 << 9;
    const RESTART: u32 = 1 << 10;
    /// Fast mode with restarts, as a master and as a slave.
    const MASTER: u32 = 0x65;
    const SLAVE: u32 = 0x24;

    /// Both blocks of a chip without processors on one bus: GPIO0 and 2 are SDA, 1 and 3 SCL.
    struct Bus {
        soc: Soc,
        /// What the slave answers, given only when it holds the clock for it.
        answers: Vec<u32>,
    }

    impl Bus {
        fn new(target: u32, own: u32, second: u32) -> Bus {
            let mut soc = Soc::new(&[], Some(12_000_000), 0);
            soc.set_value(id::RESETS, resets::RESET, 0);
            let mut bus = Bus {
                soc,
                answers: Vec::new(),
            };
            for pad in 0..4 {
                bus.write(id::IO_BANK0, 8 * pad + 4, 3);
                bus.write(id::PADS_BANK0, 4 + 4 * pad, 1 << 6 | 1 << 3);
            }
            bus.write(id::I2C0, i2c::IC_CON, MASTER);
            bus.write(id::I2C0, i2c::IC_TAR, target);
            bus.write(id::I2C1, i2c::IC_CON, second);
            bus.write(id::I2C1, i2c::IC_SAR, own);
            bus.connect();
            bus.write(id::I2C1, i2c::IC_ENABLE, 1);
            bus.write(id::I2C0, i2c::IC_ENABLE, 1);
            bus
        }

        fn write(&mut self, block: usize, offset: u32, value: u32) {
            self.soc.store(0, BLOCKS[block].base + offset, 4, value).unwrap();
        }

        fn read(&mut self, block: usize, offset: u32) -> u32 {
            self.soc.load(0, BLOCKS[block].base + offset, 4).unwrap().0
        }

        fn send(&mut self, commands: &[u32]) {
            for &command in commands {
                self.write(id::I2C0, i2c::IC_DATA_CMD, command);
            }
        }

        fn connect(&mut self) {
            loop {
                let before = self.lines();
                for (net, high) in [([0, 2], before.0), ([1, 3], before.1)] {
                    for pad in net {
                        self.soc.set_pad_volts(pad, if high { 3.3 } else { 0.0 });
                    }
                }
                if self.lines() == before {
                    return;
                }
            }
        }

        fn lines(&self) -> (bool, bool) {
            let i2c = &self.soc.i2c;
            (!i2c[0].sda_low && !i2c[1].sda_low, !i2c[0].scl_low && !i2c[1].scl_low)
        }

        fn run_until(&mut self, done: impl Fn(&Soc) -> bool) {
            self.connect();
            for _ in 0..20_000 {
                if done(&self.soc) {
                    return;
                }
                if self.soc.deadline() == NEVER {
                    if !self.soc.i2c[1].slave.stretching() || self.answers.is_empty() {
                        return;
                    }
                    assert!(!self.lines().1, "a slave without an answer holds SCL");
                    let answer = self.answers.remove(0);
                    self.write(id::I2C1, i2c::IC_DATA_CMD, answer);
                } else {
                    self.soc.now = self.soc.cycles.next(self.soc.deadline()).max(self.soc.now);
                    self.soc.happen();
                }
                self.connect();
            }
            panic!("the bus never comes to rest");
        }

        fn run(&mut self) {
            self.run_until(|_| false);
        }

        fn received(&mut self, block: usize) -> Vec<u32> {
            let count = self.read(block, i2c::IC_RXFLR);
            (0..count).map(|_| self.read(block, i2c::IC_DATA_CMD)).collect()
        }

        fn abort_source(&mut self, block: usize) -> u32 {
            self.read(block, i2c::IC_TX_ABRT_SOURCE)
        }
    }

    #[test]
    fn a_read_with_stop_does_not_cut_the_transfer_after_it() {
        let mut bus = Bus::new(0x55, 0x55, SLAVE);
        bus.answers = vec![0xA1, 0x5E];
        bus.send(&[0x11, 0x22, READ | RESTART, READ | STOP, 0x33, 0x44 | STOP]);
        bus.run();
        assert_eq!(bus.received(id::I2C0), [0xA1, 0x5E]);
        // Bit 11 marks the first byte of a transfer.
        assert_eq!(bus.received(id::I2C1), [0x811, 0x22, 0x833, 0x44]);
        assert_eq!(bus.abort_source(id::I2C0), 0);
        assert_eq!((bus.soc.i2c[0].state, bus.lines()), (State::Idle, (true, true)));
    }

    #[test]
    fn refused_data_ends_the_transfer() {
        let mut bus = Bus::new(0x55, 0x55, SLAVE);
        bus.write(id::I2C1, i2c::IC_ENABLE, 0);
        bus.write(id::I2C1, i2c::IC_SLV_DATA_NACK_ONLY, 1);
        bus.write(id::I2C1, i2c::IC_ENABLE, 1);
        bus.send(&[1, 2, 3 | STOP]);
        bus.run();
        // Two commands were thrown away.
        assert_eq!(bus.abort_source(id::I2C0), 1 << 3 | 2 << 23);
        assert!(bus.received(id::I2C1).is_empty());
        assert_eq!(bus.lines(), (true, true));
    }

    #[test]
    fn ten_bit_addresses_go_out_in_two_bytes() {
        // To a slave with the reserved address 11110 10 the second byte is data.
        let mut bus = Bus::new(0x255, 0x7A, SLAVE);
        bus.write(id::I2C0, i2c::IC_ENABLE, 0);
        bus.write(id::I2C0, i2c::IC_CON, MASTER | 1 << 4);
        bus.write(id::I2C0, i2c::IC_ENABLE, 1);
        bus.send(&[0x42 | STOP]);
        bus.run();
        assert_eq!(bus.received(id::I2C1), [0x855, 0x42]);
        bus.answers = vec![0x99];
        bus.send(&[READ | STOP]);
        bus.run();
        assert_eq!(bus.received(id::I2C1), [0x855]);
        assert_eq!(bus.received(id::I2C0), [0x99]);
        bus.write(id::I2C1, i2c::IC_ENABLE, 0);
        bus.send(&[0x42 | STOP]);
        bus.run();
        assert_eq!(bus.abort_source(id::I2C0), 1 << 1);
    }

    #[test]
    fn the_lower_address_wins_the_bus_and_the_loser_can_be_switched_off() {
        let mut bus = Bus::new(0x10, 0x55, MASTER);
        bus.write(id::I2C1, i2c::IC_TAR, 0x50);
        bus.write(id::I2C0, i2c::IC_DATA_CMD, 1 | STOP);
        bus.write(id::I2C1, i2c::IC_DATA_CMD, 2 | STOP);
        bus.run();
        assert_eq!(bus.abort_source(id::I2C1), 1 << 12);
        assert_eq!(bus.abort_source(id::I2C0), 1, "the winner went on and found nobody");
        assert_eq!(bus.lines(), (true, true));
        bus.write(id::I2C1, i2c::IC_ENABLE, 0);
        assert_eq!(bus.read(id::I2C1, i2c::IC_ENABLE_STATUS) & 1, 0);
    }

    #[test]
    fn a_slave_switched_off_in_a_transfer_is_off() {
        let mut bus = Bus::new(0x55, 0x55, SLAVE);
        bus.send(&[1, 2 | STOP]);
        bus.run_until(|soc| soc.i2c[1].slave.addressed());
        bus.write(id::I2C1, i2c::IC_ENABLE, 0);
        assert_eq!(bus.read(id::I2C1, i2c::IC_ENABLE_STATUS) & 1, 0);
        bus.run();
        assert_ne!(bus.read(id::I2C0, i2c::IC_RAW_INTR_STAT) & STOP_DET, 0);
        assert_eq!(bus.lines(), (true, true));
    }

    #[test]
    fn switched_on_again_during_the_last_answer_the_bus_goes_on() {
        let mut bus = Bus::new(0x55, 0x55, SLAVE);
        bus.answers = vec![0xA1];
        bus.send(&[READ]);
        bus.run();
        assert_eq!(bus.received(id::I2C0), [0xA1]);
        assert!(!bus.lines().1, "SCL is low until the next command says what to answer");
        bus.write(id::I2C0, i2c::IC_ENABLE, 0);
        bus.write(id::I2C0, i2c::IC_ENABLE, 1);
        bus.run();
        assert_eq!(bus.soc.i2c[0].state, State::Hold);
        bus.send(&[0x43 | STOP]);
        bus.run();
        assert_eq!(bus.received(id::I2C1), [0x843]);
        assert_eq!((bus.soc.i2c[0].state, bus.lines()), (State::Idle, (true, true)));
    }

    #[test]
    fn dma_requests_follow_their_levels() {
        let mut bus = Bus::new(0x55, 0x55, SLAVE);
        bus.write(id::I2C0, i2c::IC_DMA_CR, 3);
        bus.write(id::I2C0, i2c::IC_DMA_TDLR, 0);
        bus.write(id::I2C0, i2c::IC_DMA_RDLR, 1);
        bus.answers = vec![5, 6];
        let asks = |bus: &Bus| [0, 1].map(|which| bus.soc.i2c_requests(which) == 0);
        assert_eq!(asks(&bus), [true, false]);
        // The first command leaves the queue at once.
        bus.send(&[READ, READ, READ | STOP]);
        assert_eq!(asks(&bus), [false, false]);
        bus.run();
        assert_eq!(asks(&bus), [true, true]);
        bus.read(id::I2C0, i2c::IC_DATA_CMD);
        assert_eq!(asks(&bus), [true, false], "one byte is not more than the level");
    }
}
