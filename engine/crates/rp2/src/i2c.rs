//! The two I2C blocks, DW_apb_i2c (datasheet 4.3): registers, FIFOs, interrupts and the master.
//! Both lines are open drain: a block only ever pulls a pad low or lets it go, one bit after the
//! other, and reads back what the wire does. The slave is in `i2c_slave.rs`.

use crate::registers::{i2c0 as i2c, id, irq};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER};
use std::collections::VecDeque;

// Interrupt bits, datasheet 4.3.17, IC_RAW_INTR_STAT
const RX_UNDER: u32 = 1;
pub(crate) const RX_OVER: u32 = 1 << 1;
const RX_FULL: u32 = 1 << 2;
const TX_OVER: u32 = 1 << 3;
const TX_EMPTY: u32 = 1 << 4;
pub(crate) const RD_REQ: u32 = 1 << 5;
const TX_ABRT: u32 = 1 << 6;
pub(crate) const RX_DONE: u32 = 1 << 7;
pub(crate) const ACTIVITY: u32 = 1 << 8;
pub(crate) const STOP_DET: u32 = 1 << 9;
pub(crate) const START_DET: u32 = 1 << 10;
pub(crate) const GEN_CALL: u32 = 1 << 11;
pub(crate) const RESTART_DET: u32 = 1 << 12;

// Bits of IC_CON
const MASTER_MODE: u32 = 1;
const TEN_BIT_MASTER: u32 = 1 << 4;
const RESTART_ENABLE: u32 = 1 << 5;
const TX_EMPTY_WHEN_SENT: u32 = 1 << 8;

// Bits of IC_DATA_CMD
const READ: u16 = 1 << 8;
const STOP: u16 = 1 << 9;
const RESTART: u16 = 1 << 10;

// Bits of IC_ENABLE
const ENABLE: u32 = 1;
const ABORT: u32 = 1 << 1;
const TX_BLOCK: u32 = 1 << 2;

// Bits of IC_TX_ABRT_SOURCE
const ADDRESS_NOT_ACKNOWLEDGED: u32 = 0;
const FIRST_OF_TEN_NOT_ACKNOWLEDGED: u32 = 1;
const SECOND_OF_TEN_NOT_ACKNOWLEDGED: u32 = 2;
const DATA_NOT_ACKNOWLEDGED: u32 = 3;
const GENERAL_CALL_NOT_ACKNOWLEDGED: u32 = 4;
const ARBITRATION_LOST: u32 = 12;
pub(crate) const STALE_SLAVE_DATA: u32 = 13;
const ABORTED_BY_PROGRAM: u32 = 16;

pub(crate) const QUEUE_DEPTH: usize = 16;

const SOURCES: [Source; 2] = [Source::I2c0, Source::I2c1];

/// What the master is doing on the wires.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum State {
    #[default]
    Idle,
    /// SDA is low while SCL is still high.
    Start,
    Restart,
    /// An address byte; `true` for the second byte of a 10-bit address.
    Address(bool),
    Write,
    Read,
    /// SCL is held low between two commands.
    Hold,
    Stop,
}

/// Where in the current bit the master is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Phase {
    /// SCL is low and SDA has still to change.
    #[default]
    Change,
    /// The rest of the low time.
    Low,
    /// SCL is let go; a slave may still hold it (clock stretching).
    Rising,
    High,
    /// The hold time of a START.
    Started,
    /// The bus free time after a STOP.
    Free,
}

#[derive(Clone, Default)]
pub struct I2c {
    pub(crate) tx: VecDeque<u16>,
    pub(crate) rx: VecDeque<u16>,
    /// Interrupt bits that stay until they are cleared; the two levels are worked out.
    pub(crate) raw: u32,
    abort_source: u32,
    /// Commands are thrown away until the abort is acknowledged.
    flushing: bool,
    /// The program asked for an abort, which waits for the byte under way.
    aborting: bool,
    /// Disabled, but a transfer without STOP keeps the block active.
    disabling: bool,
    pub(crate) state: State,
    phase: Phase,
    /// The command under way.
    command: Option<u16>,
    /// Direction of the last address, and whether a 10-bit read has had its second start.
    reading: bool,
    ten_bit_read: bool,
    /// The nine bits to send, first one highest; a one lets SDA go.
    out: u16,
    received: u16,
    bit: u32,
    pub(crate) slave: crate::i2c_slave::Slave,
    /// The pads this block pulls low.
    pub(crate) sda_low: bool,
    pub(crate) scl_low: bool,
    /// SDA and SCL as last seen.
    pub(crate) seen: (bool, bool),
    pub(crate) timer: Ps,
    /// When a START that finds the bus busy is reported.
    idle_wait: Ps,
}

impl I2c {
    pub fn new() -> I2c {
        I2c {
            timer: NEVER,
            idle_wait: NEVER,
            ..I2c::default()
        }
    }
}

impl Soc {
    pub(crate) fn i2c_value(&self, n: usize, offset: u32) -> u32 {
        self.value(id::I2C0 + n, offset)
    }

    pub(crate) fn i2c_on(&self, n: usize) -> bool {
        self.i2c_value(n, i2c::IC_ENABLE) & ENABLE != 0
    }

    pub fn reset_i2c(&mut self, n: usize) {
        self.i2c[n] = I2c::new();
        self.i2c[n].seen = self.i2c_lines(n);
        self.i2c_settled(n);
    }

    /// High and low time of SCL in cycles of clk_sys, datasheet 4.3.14.
    fn i2c_counts(&self, n: usize) -> (u64, u64) {
        let standard = self.i2c_value(n, i2c::IC_CON) >> 1 & 3 == 1;
        let (high, low) = match standard {
            true => (i2c::IC_SS_SCL_HCNT, i2c::IC_SS_SCL_LCNT),
            false => (i2c::IC_FS_SCL_HCNT, i2c::IC_FS_SCL_LCNT),
        };
        let spikes = self.i2c_value(n, i2c::IC_FS_SPKLEN);
        (
            (self.i2c_value(n, high) + spikes + 7) as u64,
            (self.i2c_value(n, low) + 1) as u64,
        )
    }

    /// Cycles from the falling edge of SCL to the change of SDA (IC_SDA_HOLD).
    pub(crate) fn i2c_hold(&self, n: usize) -> u64 {
        let hold = (self.i2c_value(n, i2c::IC_SDA_HOLD) & 0xFFFF) as u64;
        hold.clamp(1, (self.i2c_counts(n).1 - 1).max(1))
    }

    /// The time a number of cycles from now.
    pub(crate) fn i2c_after(&self, cycles: u64) -> Ps {
        self.cycles.time(self.now + cycles)
    }

    fn i2c_raw(&self, n: usize) -> u32 {
        let (state, on) = (&self.i2c[n], self.i2c_on(n));
        let mut raw = state.raw;
        if on && state.rx.len() as u32 > self.i2c_value(n, i2c::IC_RX_TL) {
            raw |= RX_FULL;
        }
        // With TX_EMPTY_CTRL the last command must also have left the shifter.
        let sending = self.i2c_value(n, i2c::IC_CON) & TX_EMPTY_WHEN_SENT != 0 && state.command.is_some();
        if on && state.tx.len() as u32 <= self.i2c_value(n, i2c::IC_TX_TL) && !sending {
            raw |= TX_EMPTY;
        }
        raw
    }

    /// Brings pads, interrupt, DMA request and deadline in line with the state.
    pub(crate) fn i2c_settled(&mut self, n: usize) {
        self.refresh_i2c_pads(n);
        // A clock that was just let go may be high already.
        self.i2c_sees_clock(n);
        let status = self.i2c_raw(n) & self.i2c_value(n, i2c::IC_INTR_MASK);
        self.set_line(irq::I2C0_IRQ + n as u32, status != 0);
        let at = self.i2c[n].timer.min(self.i2c[n].idle_wait);
        self.arm(SOURCES[n], at);
        if self.dma.active() {
            self.plan_dma();
        }
    }

    /// A pad of the block changed its level.
    pub fn i2c_input_changed(&mut self, n: usize) {
        let now = self.i2c_lines(n);
        let was = std::mem::replace(&mut self.i2c[n].seen, now);
        if was == now {
            return;
        }
        if self.i2c[n].state == State::Idle {
            self.i2c_slave_sees(n, was, now);
            // A command may be waiting for a free bus.
            if self.i2c[n].command.is_some() {
                self.i2c_step(n);
            }
        } else if self.i2c[n].phase == Phase::High && !now.1 && !self.i2c[n].scl_low {
            // Another master ended the high time first: the clocks synchronise, 4.3.8.
            self.i2c_master_due(n);
        }
        self.i2c_settled(n);
    }

    pub fn i2c_due(&mut self, n: usize) {
        let now = self.time();
        if self.i2c[n].idle_wait <= now {
            self.i2c[n].idle_wait = NEVER;
            let (sda, scl) = self.i2c_lines(n);
            if self.i2c[n].state == State::Idle && self.i2c[n].command.is_some() && !(sda && scl) {
                let which = if !scl { "SCL" } else { "SDA" };
                self.note(Severity::Warning, "i2c-bus-not-idle", n as u32, || {
                    format!("I2C{n} wants to send a START but {which} is low: pull-up resistors or pads missing?")
                });
            }
        }
        if self.i2c[n].timer <= now {
            self.i2c[n].timer = NEVER;
            if self.i2c[n].state == State::Idle {
                self.i2c_slave_due(n);
            } else {
                self.i2c_master_due(n);
            }
        }
        self.i2c_settled(n);
    }

    fn i2c_wait(&mut self, n: usize, phase: Phase, cycles: u64) {
        self.i2c[n].phase = phase;
        self.i2c[n].timer = self.i2c_after(cycles);
    }

    fn i2c_sees_clock(&mut self, n: usize) {
        let state = &self.i2c[n];
        if state.state == State::Idle || state.phase != Phase::Rising || !self.i2c_lines(n).1 {
            return;
        }
        let sda = self.i2c_lines(n).0;
        let state = &mut self.i2c[n];
        state.received = state.received << 1 | sda as u16;
        let sends = matches!(state.state, State::Address(_) | State::Write) && state.bit < 8;
        if sends && !sda && state.out >> (8 - state.bit) & 1 != 0 {
            self.i2c_abort(n, ARBITRATION_LOST);
            return self.i2c_settled(n);
        }
        let high = self.i2c_counts(n).0;
        self.i2c_wait(n, Phase::High, high);
    }

    fn i2c_master_due(&mut self, n: usize) {
        let (high, low) = self.i2c_counts(n);
        let hold = self.i2c_hold(n);
        match self.i2c[n].phase {
            Phase::Change => {
                let state = self.i2c[n].state;
                let release = match state {
                    State::Stop => false,
                    State::Restart => true,
                    State::Read if self.i2c[n].bit == 8 => match self.i2c_read_answer(n) {
                        Some(acknowledge) => !acknowledge,
                        // SCL stays low until the next command says what to answer.
                        None => return,
                    },
                    _ => self.i2c[n].out >> (8 - self.i2c[n].bit) & 1 != 0,
                };
                self.i2c[n].sda_low = !release;
                self.i2c_wait(n, Phase::Low, low - hold);
            }
            Phase::Low => {
                self.i2c[n].scl_low = false;
                self.i2c[n].phase = Phase::Rising;
            }
            Phase::Rising => {}
            Phase::High => match self.i2c[n].state {
                State::Restart => {
                    self.i2c[n].sda_low = true;
                    self.i2c[n].state = State::Start;
                    self.i2c_wait(n, Phase::Started, high);
                }
                State::Stop => {
                    self.i2c[n].sda_low = false;
                    self.i2c[n].disabling = false;
                    self.i2c[n].raw = self.i2c[n].raw & !ACTIVITY | STOP_DET;
                    self.i2c_wait(n, Phase::Free, low);
                }
                _ => {
                    self.i2c[n].scl_low = true;
                    self.i2c[n].timer = NEVER;
                    self.i2c[n].bit += 1;
                    if self.i2c[n].state == State::Read && self.i2c[n].bit == 8 {
                        self.i2c_received(n);
                    }
                    if self.i2c[n].bit == 9 {
                        self.i2c_byte_done(n);
                    } else {
                        self.i2c_wait(n, Phase::Change, hold);
                    }
                }
            },
            Phase::Started => {
                self.i2c[n].scl_low = true;
                self.i2c_address(n);
            }
            Phase::Free => {
                self.i2c[n].state = State::Idle;
                if !self.i2c_on(n) {
                    self.i2c[n].tx.clear();
                    self.i2c[n].command = None;
                }
                self.i2c_step(n);
            }
        }
    }

    /// Starts on a byte, with SCL just pulled low.
    fn i2c_byte(&mut self, n: usize, state: State, out: u16) {
        let master = &mut self.i2c[n];
        (master.state, master.out, master.bit, master.received) = (state, out, 0, 0);
        let hold = self.i2c_hold(n);
        self.i2c_wait(n, Phase::Change, hold);
    }

    /// Sends a byte and lets SDA go for the acknowledge.
    fn i2c_send(&mut self, n: usize, state: State, byte: u32) {
        self.i2c_byte(n, state, (byte as u16 & 0xFF) << 1 | 1);
    }

    fn i2c_begin_start(&mut self, n: usize) {
        let master = &mut self.i2c[n];
        master.raw |= START_DET | ACTIVITY;
        (master.state, master.sda_low) = (State::Start, true);
        let high = self.i2c_counts(n).0;
        self.i2c_wait(n, Phase::Started, high);
    }

    fn i2c_begin_restart(&mut self, n: usize) {
        self.i2c[n].raw |= START_DET | ACTIVITY | RESTART_DET;
        self.i2c[n].state = State::Restart;
        let hold = self.i2c_hold(n);
        self.i2c_wait(n, Phase::Change, hold);
    }

    fn i2c_begin_stop(&mut self, n: usize) {
        self.i2c[n].state = State::Stop;
        let hold = self.i2c_hold(n);
        self.i2c_wait(n, Phase::Change, hold);
    }

    fn i2c_address(&mut self, n: usize) {
        let command = self.i2c[n].command.unwrap_or(0);
        self.i2c[n].reading = command & READ != 0;
        let target = self.i2c_value(n, i2c::IC_TAR);
        let byte = if self.i2c_value(n, i2c::IC_CON) & TEN_BIT_MASTER != 0 {
            // A 10-bit read sends the whole address for writing first, 4.3.4.
            0xF0 | target >> 7 & 6 | self.i2c[n].ten_bit_read as u32
        } else if target >> 11 & 1 != 0 {
            // General call or START byte.
            target >> 10 & 1
        } else {
            target << 1 | self.i2c[n].reading as u32
        };
        self.i2c_send(n, State::Address(false), byte);
    }

    /// Goes on with the next command, if there is one.
    fn i2c_step(&mut self, n: usize) {
        let state = &self.i2c[n];
        if !matches!(state.state, State::Idle | State::Hold) || state.slave.addressed() {
            return;
        }
        let enable = self.i2c_value(n, i2c::IC_ENABLE);
        let control = self.i2c_value(n, i2c::IC_CON);
        if enable & ENABLE == 0 || enable & TX_BLOCK != 0 || control & MASTER_MODE == 0 {
            return;
        }
        if self.i2c[n].command.is_none() {
            self.i2c[n].command = self.i2c[n].tx.pop_front();
        }
        let Some(command) = self.i2c[n].command else { return };
        if self.i2c[n].state == State::Idle {
            if self.i2c_lines(n) != (true, true) {
                if self.i2c[n].idle_wait == NEVER {
                    // Lines that need longer than a bit to rise are too slow for this bus.
                    let (high, low) = self.i2c_counts(n);
                    self.i2c[n].idle_wait = self.i2c_after(high + low);
                }
                return;
            }
            (self.i2c[n].idle_wait, self.i2c[n].ten_bit_read) = (NEVER, false);
            self.i2c_begin_start(n);
        } else if command & RESTART != 0 || (command & READ != 0) != self.i2c[n].reading {
            if control & RESTART_ENABLE == 0 && command & RESTART == 0 {
                // Without restart support: STOP, then a new START.
                return self.i2c_begin_stop(n);
            }
            self.i2c[n].ten_bit_read = command & READ != 0 && control & TEN_BIT_MASTER != 0;
            self.i2c_begin_restart(n);
        } else {
            self.i2c_data(n);
        }
    }

    fn i2c_data(&mut self, n: usize) {
        let command = self.i2c[n].command.unwrap_or(0);
        if command & READ != 0 {
            self.i2c_byte(n, State::Read, 0x1FF);
        } else {
            self.i2c_send(n, State::Write, command as u32);
        }
    }

    /// Whether to acknowledge a byte just read; `None` while that is not known.
    fn i2c_read_answer(&self, n: usize) -> Option<bool> {
        let master = &self.i2c[n];
        if master.command.unwrap_or(0) & STOP != 0 || master.disabling || master.aborting {
            return Some(false);
        }
        master.tx.front().map(|next| next & READ != 0 && next & RESTART == 0)
    }

    fn i2c_received(&mut self, n: usize) {
        let on = self.i2c_on(n);
        let data = self.i2c[n].received & 0xFF;
        // Switched off, the block keeps both FIFOs empty.
        if !on {
            return;
        }
        if self.i2c[n].rx.len() >= QUEUE_DEPTH {
            self.i2c[n].raw |= RX_OVER;
        } else {
            self.i2c[n].rx.push_back(data);
        }
    }

    /// The ninth clock of a byte is over.
    fn i2c_byte_done(&mut self, n: usize) {
        if std::mem::take(&mut self.i2c[n].aborting) {
            return self.i2c_abort(n, ABORTED_BY_PROGRAM);
        }
        let acknowledged = self.i2c[n].received & 1 == 0;
        match self.i2c[n].state {
            State::Address(second) => {
                let target = self.i2c_value(n, i2c::IC_TAR);
                let ten = self.i2c_value(n, i2c::IC_CON) & TEN_BIT_MASTER != 0;
                let special = target >> 10 & 3;
                // Nobody acknowledges a START byte.
                if !acknowledged && special != 3 {
                    let why = match (special, ten, second) {
                        (2, ..) => GENERAL_CALL_NOT_ACKNOWLEDGED,
                        (_, _, true) => SECOND_OF_TEN_NOT_ACKNOWLEDGED,
                        (_, true, false) => FIRST_OF_TEN_NOT_ACKNOWLEDGED,
                        _ => ADDRESS_NOT_ACKNOWLEDGED,
                    };
                    return self.i2c_abort(n, why);
                }
                let master = &self.i2c[n];
                if ten && !second && !master.ten_bit_read {
                    self.i2c_send(n, State::Address(true), target);
                } else if ten && master.reading && !master.ten_bit_read {
                    self.i2c[n].ten_bit_read = true;
                    self.i2c_begin_restart(n);
                } else {
                    self.i2c_data(n);
                }
            }
            State::Write if !acknowledged => self.i2c_abort(n, DATA_NOT_ACKNOWLEDGED),
            _ => {
                let command = self.i2c[n].command.take().unwrap_or(0);
                self.i2c[n].state = State::Hold;
                if command & STOP != 0 {
                    self.i2c_begin_stop(n);
                } else {
                    self.i2c_step(n);
                }
            }
        }
    }

    pub(crate) fn i2c_note_abort(&mut self, n: usize, why: u32) {
        let block = &mut self.i2c[n];
        // The top bits count the commands thrown away.
        block.abort_source |= 1 << why | (block.tx.len() as u32) << 23;
        block.tx.clear();
        block.raw |= TX_ABRT;
    }

    fn i2c_abort(&mut self, n: usize, why: u32) {
        self.i2c_note_abort(n, why);
        let enable = self.i2c_value(n, i2c::IC_ENABLE);
        self.set_value(id::I2C0 + n, i2c::IC_ENABLE, enable & !ABORT);
        let block = &mut self.i2c[n];
        (block.command, block.flushing, block.aborting) = (None, true, false);
        if why == ARBITRATION_LOST {
            // The bus belongs to the winner.
            (block.sda_low, block.scl_low, block.disabling) = (false, false, false);
            (block.state, block.timer) = (State::Idle, NEVER);
        } else {
            self.i2c_begin_stop(n);
        }
    }

    /// The cycle in which a request to the DMA is there: transmitter and receiver of both blocks.
    pub fn i2c_requests(&self, which: u32) -> u64 {
        let (n, receives) = (which as usize / 2, !which.is_multiple_of(2));
        let enabled = self.i2c_value(n, i2c::IC_DMA_CR) >> (!receives as u32) & 1 != 0 && self.i2c_on(n);
        let there = match receives {
            true => self.i2c[n].rx.len() as u32 > self.i2c_value(n, i2c::IC_DMA_RDLR),
            false => self.i2c[n].tx.len() as u32 <= self.i2c_value(n, i2c::IC_DMA_TDLR),
        };
        if enabled && there {
            0
        } else {
            u64::MAX
        }
    }

    /// Reading a clear register: whether one of the bits was set, which are then gone.
    fn i2c_clear(&mut self, n: usize, bits: u32) -> u32 {
        let set = self.i2c[n].raw & bits != 0;
        self.i2c[n].raw &= !bits;
        set as u32
    }

    fn i2c_acknowledge_abort(&mut self, n: usize) {
        (self.i2c[n].flushing, self.i2c[n].abort_source) = (false, 0);
    }

    pub fn read_i2c(&mut self, block: usize, offset: u32) -> Option<u32> {
        let n = block - id::I2C0;
        let value = match offset {
            i2c::IC_DATA_CMD => match self.i2c[n].rx.pop_front() {
                Some(word) => word as u32,
                None => {
                    self.i2c[n].raw |= RX_UNDER;
                    0
                }
            },
            i2c::IC_INTR_STAT => return Some(self.i2c_raw(n) & self.i2c_value(n, i2c::IC_INTR_MASK)),
            i2c::IC_RAW_INTR_STAT => return Some(self.i2c_raw(n)),
            i2c::IC_CLR_INTR => {
                self.i2c_acknowledge_abort(n);
                let all = RX_UNDER | RX_OVER | TX_OVER | RD_REQ | TX_ABRT | RX_DONE;
                self.i2c_clear(n, all | ACTIVITY | STOP_DET | START_DET | GEN_CALL | RESTART_DET)
            }
            i2c::IC_CLR_RX_UNDER => self.i2c_clear(n, RX_UNDER),
            i2c::IC_CLR_RX_OVER => self.i2c_clear(n, RX_OVER),
            i2c::IC_CLR_TX_OVER => self.i2c_clear(n, TX_OVER),
            i2c::IC_CLR_RD_REQ => self.i2c_clear(n, RD_REQ),
            i2c::IC_CLR_TX_ABRT => {
                self.i2c_acknowledge_abort(n);
                self.i2c_clear(n, TX_ABRT)
            }
            i2c::IC_CLR_RX_DONE => self.i2c_clear(n, RX_DONE),
            i2c::IC_CLR_ACTIVITY => return Some((self.i2c[n].raw & ACTIVITY != 0) as u32),
            i2c::IC_CLR_STOP_DET => self.i2c_clear(n, STOP_DET),
            i2c::IC_CLR_START_DET => self.i2c_clear(n, START_DET),
            i2c::IC_CLR_GEN_CALL => self.i2c_clear(n, GEN_CALL),
            i2c::IC_CLR_RESTART_DET => self.i2c_clear(n, RESTART_DET),
            i2c::IC_STATUS => {
                let state = &self.i2c[n];
                let (master, slave) = (state.state != State::Idle, state.slave.addressed());
                return Some(
                    (master || slave) as u32
                        | ((state.tx.len() < QUEUE_DEPTH) as u32) << 1
                        | (state.tx.is_empty() as u32) << 2
                        | (!state.rx.is_empty() as u32) << 3
                        | ((state.rx.len() >= QUEUE_DEPTH) as u32) << 4
                        | (master as u32) << 5
                        | (slave as u32) << 6,
                );
            }
            i2c::IC_TXFLR => return Some(self.i2c[n].tx.len() as u32),
            i2c::IC_RXFLR => return Some(self.i2c[n].rx.len() as u32),
            i2c::IC_TX_ABRT_SOURCE => return Some(self.i2c[n].abort_source),
            i2c::IC_ENABLE_STATUS => {
                let state = &self.i2c[n];
                let active = !matches!(state.state, State::Idle | State::Hold);
                return Some((self.i2c_on(n) || state.disabling || active) as u32);
            }
            _ => return None,
        };
        self.i2c_settled(n);
        Some(value)
    }

    /// `value` is stored already; `old` is what the register held before.
    pub fn write_i2c(&mut self, block: usize, offset: u32, value: u32, old: u32) {
        let n = block - id::I2C0;
        match offset {
            // Settings can only change while the block is disabled, 4.3.17.
            i2c::IC_CON
            | i2c::IC_SAR
            | i2c::IC_SS_SCL_HCNT
            | i2c::IC_SS_SCL_LCNT
            | i2c::IC_FS_SCL_HCNT
            | i2c::IC_FS_SCL_LCNT
            | i2c::IC_SDA_HOLD
            | i2c::IC_FS_SPKLEN
                if self.i2c_on(n) =>
            {
                self.set_value(block, offset, old);
                self.note(Severity::Warning, "i2c-write-while-enabled", offset, || {
                    format!("I2C{n} register {offset:#04x} is written while IC_ENABLE is set; the write is ignored")
                });
            }
            i2c::IC_FS_SPKLEN if self.i2c_value(n, offset) == 0 => self.set_value(block, offset, 1),
            i2c::IC_RX_TL | i2c::IC_TX_TL => {
                let level = self.i2c_value(n, offset).min(QUEUE_DEPTH as u32 - 1);
                self.set_value(block, offset, level);
            }
            i2c::IC_DATA_CMD => self.i2c_command(n, value as u16 & 0x7FF),
            i2c::IC_ENABLE => self.i2c_enable(n, old & ENABLE != 0, value),
            _ => {}
        }
        self.i2c_settled(n);
    }

    fn i2c_command(&mut self, n: usize, command: u16) {
        if !self.i2c_on(n) || self.i2c[n].flushing {
            return;
        }
        if self.i2c[n].tx.len() >= QUEUE_DEPTH {
            self.i2c[n].raw |= TX_OVER;
        } else {
            self.i2c[n].tx.push_back(command);
        }
        if self.i2c[n].slave.stretching() {
            self.i2c_slave_answers(n);
        } else if self.i2c[n].state == State::Read && self.i2c_waits_for_command(n) {
            self.i2c[n].timer = self.i2c_after(0);
        } else {
            self.i2c_step(n);
        }
    }

    fn i2c_waits_for_command(&self, n: usize) -> bool {
        let master = &self.i2c[n];
        master.bit == 8 && master.phase == Phase::Change && master.timer == NEVER
    }

    fn i2c_enable(&mut self, n: usize, was_on: bool, value: u32) {
        if value & ENABLE != 0 {
            self.i2c[n].disabling = false;
            if !was_on {
                self.i2c[n].seen = self.i2c_lines(n);
            }
        } else if was_on {
            let waiting = self.i2c[n].state == State::Read && self.i2c_waits_for_command(n);
            if self.i2c[n].state == State::Idle {
                self.i2c_slave_off(n);
            }
            let block = &mut self.i2c[n];
            block.rx.clear();
            block.tx.clear();
            block.raw = 0;
            (block.idle_wait, block.flushing, block.aborting) = (NEVER, false, false);
            block.disabling = block.state != State::Idle;
            if matches!(block.state, State::Idle | State::Hold | State::Stop) {
                block.command = None;
            }
            if waiting {
                // The byte is refused now, even if the block is on again a moment later.
                self.i2c_master_due(n);
            }
        }
        // ABORT counts only when the block was already on, and clears itself when it is done.
        if value & ABORT != 0 {
            match self.i2c[n].state {
                State::Hold if was_on => return self.i2c_abort(n, ABORTED_BY_PROGRAM),
                State::Idle | State::Hold | State::Stop => {
                    self.set_value(id::I2C0 + n, i2c::IC_ENABLE, value & !ABORT & 7);
                }
                _ if was_on => {
                    self.i2c[n].aborting = true;
                    // A read that waits for its next command is answered now.
                    if self.i2c[n].state == State::Read && self.i2c_waits_for_command(n) {
                        self.i2c[n].timer = self.i2c_after(0);
                    }
                }
                _ => {}
            }
        }
        self.i2c_step(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::resets;

    /// A chip without processors: I2C0 out of reset, its two pads pulled up.
    fn chip() -> Soc {
        let mut soc = Soc::new(&[], Some(12_000_000), 0);
        soc.set_value(id::RESETS, resets::RESET, 0);
        for pad in 0..2 {
            // FUNCSEL 3, then input enable and pull-up.
            write(&mut soc, id::IO_BANK0, 8 * pad + 4, 3);
            write(&mut soc, id::PADS_BANK0, 4 + 4 * pad, 1 << 6 | 1 << 3);
        }
        soc
    }

    fn write(soc: &mut Soc, block: usize, offset: u32, value: u32) {
        let address = crate::registers::BLOCKS[block].base + offset;
        soc.store(0, address, 4, value).unwrap();
    }

    fn set(soc: &mut Soc, offset: u32, value: u32) {
        write(soc, id::I2C0, offset, value);
    }

    fn get(soc: &mut Soc, offset: u32) -> u32 {
        soc.load(0, crate::registers::BLOCKS[id::I2C0].base + offset, 4)
            .unwrap()
            .0
    }

    fn run(soc: &mut Soc) {
        for _ in 0..1000 {
            if soc.deadline() == NEVER {
                return;
            }
            soc.now = soc.cycles.next(soc.deadline()).max(soc.now);
            soc.happen();
        }
        panic!("the bus never comes to rest");
    }

    #[test]
    fn an_address_nobody_answers_aborts_the_transfer_with_a_stop() {
        let mut soc = chip();
        set(&mut soc, i2c::IC_ENABLE, 1);
        set(&mut soc, i2c::IC_DATA_CMD, 0x42 | STOP as u32);
        run(&mut soc);
        assert_eq!(get(&mut soc, i2c::IC_TX_ABRT_SOURCE), 1);
        assert_eq!(
            get(&mut soc, i2c::IC_RAW_INTR_STAT) & (TX_ABRT | STOP_DET),
            TX_ABRT | STOP_DET
        );
        assert_eq!(get(&mut soc, i2c::IC_ENABLE_STATUS), 1);
        assert_eq!(soc.i2c[0].state, State::Idle);
        assert_eq!(soc.i2c_lines(0), (true, true));
        get(&mut soc, i2c::IC_CLR_TX_ABRT);
        assert_eq!(get(&mut soc, i2c::IC_TX_ABRT_SOURCE), 0);
    }

    #[test]
    fn a_bus_that_stays_low_is_reported_once() {
        let mut soc = chip();
        for pad in 0..2 {
            write(&mut soc, id::PADS_BANK0, 4 + 4 * pad, 1 << 6 | 1 << 2);
        }
        set(&mut soc, i2c::IC_ENABLE, 1);
        set(&mut soc, i2c::IC_DATA_CMD, 0x42 | STOP as u32);
        run(&mut soc);
        let codes = soc.findings.iter().filter(|finding| finding.code == "i2c-bus-not-idle");
        assert_eq!(codes.count(), 1);
        assert_eq!(soc.i2c[0].command, Some(0x42 | STOP), "the command waits for the bus");
    }

    #[test]
    fn switched_off_in_a_read_the_master_refuses_the_byte_and_holds_scl() {
        let mut soc = chip();
        set(&mut soc, i2c::IC_ENABLE, 1);
        // In the middle of a read: the address is behind, no STOP asked for.
        soc.i2c[0].command = Some(READ);
        soc.i2c[0].reading = true;
        soc.i2c_byte(0, State::Read, 0x1FF);
        soc.i2c[0].scl_low = true;
        soc.i2c_settled(0);
        set(&mut soc, i2c::IC_ENABLE, 0);
        run(&mut soc);
        assert_eq!(soc.i2c[0].state, State::Hold, "no STOP is made up");
        assert_eq!(soc.i2c_lines(0), (true, false), "SCL stays low");
        assert_eq!(get(&mut soc, i2c::IC_ENABLE_STATUS), 1);
        assert_eq!(get(&mut soc, i2c::IC_RXFLR), 0);

        set(&mut soc, i2c::IC_ENABLE, 1);
        set(&mut soc, i2c::IC_DATA_CMD, (READ | STOP) as u32);
        run(&mut soc);
        assert_eq!(soc.i2c[0].state, State::Idle);
        assert_eq!(get(&mut soc, i2c::IC_RXFLR), 1);
    }
}
