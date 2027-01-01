//! The I2C controller, the same on the C3 and the C6 except for the clock divider, which the C6
//! keeps in PCR. The ESP32 has two of an older make: sixteen commands with other codes, no divider,
//! no clock stretching as target. A list of commands drives the bus as master; as target it answers to its address.
//! Both sides work on the two lines bit by bit: a device that holds SCL low stretches the clock,
//! and a second master wins the bus where it pulls a released SDA low.
//!
//! Not modelled: the input filter, 10-bit target addresses, the low-power I2C of the C6.

use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::chip::{I2cAnswer, I2cRow, I2cWires, Severity};
use silicon::time::Ps;
use std::collections::VecDeque;

const DEPTH: usize = 32;

// Interrupt bits
const RX_WATERMARK: u32 = I2C_RXFIFO_WM_INT_RAW.mask();
const TX_WATERMARK: u32 = I2C_TXFIFO_WM_INT_RAW.mask();
const RX_OVERFLOW: u32 = I2C_RXFIFO_OVF_INT_RAW.mask();
const END: u32 = I2C_END_DETECT_INT_RAW.mask();
const BYTE: u32 = I2C_BYTE_TRANS_DONE_INT_RAW.mask();
const LOST: u32 = I2C_ARBITRATION_LOST_INT_RAW.mask();
const DONE: u32 = I2C_TRANS_COMPLETE_INT_RAW.mask();
const TIMEOUT: u32 = I2C_TIME_OUT_INT_RAW.mask();
const STARTED: u32 = I2C_TRANS_START_INT_RAW.mask();
const NACK: u32 = I2C_NACK_INT_RAW.mask();
const TX_OVERFLOW: u32 = I2C_TXFIFO_OVF_INT_RAW.mask();
const RX_UNDERFLOW: u32 = I2C_RXFIFO_UDF_INT_RAW.mask();
const DETECTED_START: u32 = I2C_DET_START_INT_RAW.mask();
const STRETCHED: u32 = I2C_SLAVE_STRETCH_INT_RAW.mask();

/// What the master puts on the bus, one clock pulse at a time.
#[derive(Clone, Copy, PartialEq, Debug)]
enum What {
    Start,
    /// A byte and the number of the pulse; the ninth is the acknowledge.
    Write(u8, u32),
    Read(u8, u32),
    /// Forced by a missing acknowledge if true, else a command.
    Stop(bool),
    /// Pulses that free a target that holds SDA.
    Recover(u32),
}

/// Where the master is within a pulse. The deadline ends the phase.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Idle,
    /// Between two command lists, SCL held low.
    Held,
    /// A WRITE command found the FIFO empty, SCL held low.
    Starved,
    /// SCL has just fallen; SDA keeps its level for the hold time.
    Fallen,
    Low,
    /// SCL is released and not yet high: somebody stretches the clock.
    Rising,
    High,
    StartSetup,
    StartHold,
    StopSetup,
    StopHold,
    /// Whole bytes wait since this moment for the board to say how they fare, and then go over
    /// the wires. SCL is low.
    Asked(Ps),
    Row(I2cAnswer),
}

/// The target side: what has gone by since the last start condition.
#[derive(Clone, Copy, Default)]
struct Target {
    /// Between start and stop.
    listening: bool,
    /// Rising edges of the byte under way.
    pulses: u32,
    shift: u8,
    /// The byte under way is the address.
    first: bool,
    /// Addressed, and whether the master reads.
    selected: Option<bool>,
    /// The byte under way is sent by us.
    sending: bool,
    /// The master did not acknowledge the last byte.
    refused: bool,
    /// We hold SCL low until the program lets go.
    stretching: Option<u32>,
}

pub struct I2c {
    /// Number of the controller; the S3 and the ESP32 have two.
    n: usize,
    deadline: Source,
    /// The older make of the ESP32.
    old: bool,
    /// Entries of the command list.
    commands: u32,
    registers: Regs,
    source: u8,
    scl: u8,
    sda: u8,
    raw: u32,
    tx: VecDeque<u8>,
    rx: VecDeque<u8>,
    phase: Phase,
    what: What,
    /// Command being executed and bytes left in it.
    at: u32,
    left: u32,
    last_ack: bool,
    /// When SCL fell last after a data pulse, and what the last two clocks lasted.
    fell_at: Ps,
    clock: [Ps; 2],
    /// Bytes handed over, as they were in the FIFO.
    row: Vec<u8>,
    /// Levels of SCL and SDA when last looked at.
    lines: [bool; 2],
    /// A start was seen on the lines and no stop yet.
    busy: bool,
    target: Target,
}

impl I2c {
    pub fn new(s: &Sys, n: usize) -> I2c {
        // The matrix numbers a signal the same way in both directions.
        let (source, scl, sda) = match s.model {
            Model::C3 => (
                c3::ETS_I2C_EXT0_INTR_SOURCE,
                c3::I2CEXT0_SCL_OUT_IDX,
                c3::I2CEXT0_SDA_OUT_IDX,
            ),
            Model::C6 => (
                c6::ETS_I2C_EXT0_INTR_SOURCE,
                c6::I2CEXT0_SCL_OUT_IDX,
                c6::I2CEXT0_SDA_OUT_IDX,
            ),
            Model::S3 => [
                (
                    s3::ETS_I2C_EXT0_INTR_SOURCE,
                    s3::I2CEXT0_SCL_OUT_IDX,
                    s3::I2CEXT0_SDA_OUT_IDX,
                ),
                (
                    s3::ETS_I2C_EXT1_INTR_SOURCE,
                    s3::I2CEXT1_SCL_OUT_IDX,
                    s3::I2CEXT1_SDA_OUT_IDX,
                ),
            ][n],
            Model::Esp32 => [
                (
                    esp32::ETS_I2C_EXT0_INTR_SOURCE,
                    esp32::I2CEXT0_SCL_OUT_IDX,
                    esp32::I2CEXT0_SDA_OUT_IDX,
                ),
                (
                    esp32::ETS_I2C_EXT1_INTR_SOURCE,
                    esp32::I2CEXT1_SCL_OUT_IDX,
                    esp32::I2CEXT1_SDA_OUT_IDX,
                ),
            ][n],
        };
        let old = s.model == Model::Esp32;
        I2c {
            n,
            deadline: Source::I2c0.plus(n),
            old,
            commands: if old { 16 } else { 8 },
            registers: Regs::new(s.table, s.of_s3("I2C_EXT", "I2C"), 0x200),
            source,
            scl,
            sda,
            raw: 0,
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            phase: Phase::Idle,
            what: What::Start,
            at: 0,
            left: 0,
            last_ack: false,
            fell_at: 0,
            clock: [0; 2],
            row: Vec::new(),
            lines: [true; 2],
            busy: false,
            target: Target::default(),
        }
    }

    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = I2c::new(s, self.n);
        s.cancel(self.deadline);
        s.set_irq(self.source, false);
        self.release(s, p);
    }

    /// The signals whose changes this block has to see.
    pub fn inputs(&self) -> [u8; 2] {
        [self.scl, self.sda]
    }

    /// Both lines released.
    fn release(&self, s: &mut Sys, p: &mut Pins) {
        p.set(s, self.scl, true);
        p.set(s, self.sda, true);
    }

    fn raw(&self) -> u32 {
        let fifo = self.registers[I2C_FIFO_CONF_REG];
        let mut raw = self.raw;
        if self.tx.len() < I2C_TXFIFO_WM_THRHD.get(fifo) as usize {
            raw |= TX_WATERMARK;
        }
        if self.rx.len() > I2C_RXFIFO_WM_THRHD.get(fifo) as usize {
            raw |= RX_WATERMARK;
        }
        // The older make has the first thirteen only.
        raw & if self.old { 0x1fff } else { !0 }
    }

    fn interrupt(&self, s: &mut Sys) {
        s.set_irq(self.source, self.raw() & self.registers[I2C_INT_ENA_REG] != 0);
    }

    // Timing

    fn clocks(&self, s: &Sys, count: u64) -> Ps {
        if self.old {
            return periods(count, s.hz.apb);
        }
        if s.hz.i2c != 0 {
            return periods(count, s.hz.i2c);
        }
        let config = self.registers[I2C_CLK_CONF_REG];
        let source = if I2C_SCLK_SEL.on(config) {
            s.hz.rc_fast
        } else {
            s.hz.xtal
        };
        let whole = I2C_SCLK_DIV_NUM.get(config) as u64 + 1;
        let (a, b) = (I2C_SCLK_DIV_A.get(config) as u64, I2C_SCLK_DIV_B.get(config) as u64);
        // Fractional divider: whole + a / b.
        match b {
            0 => periods(count * whole, source),
            _ => periods(count * (whole * b + a), source * b),
        }
    }

    /// Clocks of a time register, which counts one less than it lasts.
    fn time(&self, s: &Sys, register: u32, field: Field) -> Ps {
        // The older make has wider fields, alone in their registers.
        let field = if self.old { Field(0, 14) } else { field };
        self.clocks(s, field.get(self.registers[register]) as u64 + 1)
    }

    fn low(&self, s: &Sys) -> Ps {
        self.time(s, I2C_SCL_LOW_PERIOD_REG, I2C_SCL_LOW_PERIOD)
    }

    fn high(&self, s: &Sys) -> Ps {
        let high = self.registers[I2C_SCL_HIGH_PERIOD_REG];
        if self.old {
            // Clocks that the block adds by itself, as `i2c_ll_set_bus_timing` has them.
            let filter = self.registers[esp32::I2C_SCL_FILTER_CFG_REG];
            let more = if filter & 8 == 0 { 7 } else { 8.max((filter & 7) + 6) };
            return self.clocks(s, (high + more) as u64);
        }
        let count = I2C_SCL_HIGH_PERIOD.get(high) + I2C_SCL_WAIT_HIGH_PERIOD.get(high);
        self.clocks(s, count.max(1) as u64)
    }

    /// SDA changes this long after SCL fell, and well before it rises.
    fn hold(&self, s: &Sys) -> Ps {
        let hold = self.clocks(s, I2C_SDA_HOLD_TIME.get(self.registers[I2C_SDA_HOLD_REG]) as u64);
        hold.min(self.low(s) / 2)
    }

    fn wait(&mut self, s: &mut Sys, phase: Phase, time: Ps) {
        self.phase = phase;
        s.after(self.deadline, time);
    }

    // Master

    /// Starts the next clock pulse. SCL is low.
    fn pulse(&mut self, s: &mut Sys, what: What) {
        self.what = what;
        let hold = self.hold(s);
        self.wait(s, Phase::Fallen, hold);
    }

    /// Executes the command at `self.at`.
    fn command(&mut self, s: &mut Sys, p: &mut Pins, from_idle: bool) {
        if self.at >= self.commands {
            self.phase = Phase::Held;
            return;
        }
        let command = self.registers[I2C_COMD0_REG + 4 * self.at];
        // `i2c_ll_hw_cmd_t`: byte count in 7:0, check of the acknowledge in 8, level expected
        // there in 9, level to answer with in 10, operation in 13:11.
        let operation = command >> 11 & 7;
        // The older make counts start, write, read, stop and end from 0.
        let operation = match self.old {
            true => [6, 1, 3, 2, 4, 5, 5, 5][operation as usize],
            false => operation,
        };
        match operation {
            // With the bus at rest only the start condition itself is left to do.
            6 if from_idle => {
                self.what = What::Start;
                let setup = self.time(s, I2C_SCL_RSTART_SETUP_REG, I2C_SCL_RSTART_SETUP_TIME);
                self.wait(s, Phase::StartSetup, setup);
            }
            6 => self.pulse(s, What::Start),
            1 => {
                self.left = command & 0xff;
                self.write_byte(s, p);
            }
            3 => {
                self.left = command & 0xff;
                if self.left == 0 {
                    self.finish(s, p);
                } else {
                    self.pulse(s, What::Read(0, 0));
                }
            }
            2 => self.pulse(s, What::Stop(false)),
            4 => {
                self.mark_done();
                self.raw |= END;
                self.phase = Phase::Held;
            }
            _ => self.finish(s, p),
        }
    }

    fn mark_done(&mut self) {
        self.registers[I2C_COMD0_REG + 4 * self.at] |= I2C_COMMAND0_DONE.mask();
    }

    fn finish(&mut self, s: &mut Sys, p: &mut Pins) {
        self.mark_done();
        self.at += 1;
        self.command(s, p, false);
    }

    fn write_byte(&mut self, s: &mut Sys, p: &mut Pins) {
        if self.left == 0 {
            return self.finish(s, p);
        }
        if self.hand_over(s, p) {
            return;
        }
        let Some(byte) = self.tx.pop_front() else {
            self.phase = Phase::Starved;
            return;
        };
        let byte = self.on_wire(byte);
        self.pulse(s, What::Write(byte, 0));
    }

    fn on_wire(&self, byte: u8) -> u8 {
        let reversed = self.registers.on(I2C_CTR_REG, I2C_TX_LSB_FIRST);
        if reversed {
            byte.reverse_bits()
        } else {
            byte
        }
    }

    /// Hands the bytes that are ready to the board, all at once, if nobody could tell. The byte
    /// before them went over the wires edge by edge and was acknowledged: so a target is there,
    /// the levels are good, and it is known what a clock lasts with the slopes of this bus.
    fn hand_over(&mut self, s: &mut Sys, p: &mut Pins) -> bool {
        let command = self.registers[I2C_COMD0_REG + 4 * self.at];
        let check = command >> 8 & 1 != 0;
        let [before, last] = self.clock;
        // The same twice: nobody stretches it.
        let steady = last > 0 && before.abs_diff(last) <= last / 50;
        let refusal_wanted = check && command >> 9 & 1 != 0;
        if !steady || !self.last_ack || s.now != self.fell_at || refusal_wanted || self.tx.is_empty() {
            return false;
        }
        let Some(wires) = p.passing_i2c(s, self.scl, self.sda) else {
            return false;
        };
        let count = self.tx.len().min(self.left as usize);
        self.row = self.tx.drain(..count).collect();
        let bytes = self.row.iter().map(|&byte| self.on_wire(byte)).collect();
        self.phase = Phase::Asked(s.now);
        s.ask(I2cRow {
            t: s.now,
            wires,
            bytes,
            clock: last,
            check,
        });
        true
    }

    /// The board says how the row fares.
    pub fn answer(&mut self, s: &mut Sys, p: &mut Pins, wires: I2cWires, answer: Option<I2cAnswer>) {
        let Phase::Asked(since) = self.phase else { return };
        if p.passing_i2c(s, self.scl, self.sda).is_some_and(|own| own != wires) {
            return;
        }
        let taken = answer.map_or(0, |answer| answer.taken);
        for byte in self.row.drain(..).skip(taken).rev() {
            self.tx.push_front(byte);
        }
        match answer {
            Some(answer) if taken > 0 => {
                self.phase = Phase::Row(answer);
                s.at(self.deadline, since + 9 * taken as Ps * self.clock[1]);
            }
            _ => {
                let byte = self.tx.pop_front().expect("a row has bytes");
                let byte = self.on_wire(byte);
                self.pulse(s, What::Write(byte, 0));
            }
        }
    }

    /// The last clock of a row is over: all is as after the same bytes edge by edge.
    fn row_over(&mut self, s: &mut Sys, p: &mut Pins, answer: I2cAnswer) {
        self.fell_at = s.now;
        self.last_ack = answer.acknowledged;
        self.raw |= BYTE;
        let check = self.registers[I2C_COMD0_REG + 4 * self.at] >> 8 & 1 != 0;
        self.left -= answer.taken as u32;
        if check && !answer.acknowledged {
            // The command stands at the byte that was refused.
            self.left += 1;
            self.raw |= NACK;
            return self.pulse(s, What::Stop(true));
        }
        self.write_byte(s, p);
    }

    /// The level the master gives SDA during the pulse.
    fn wanted(&self) -> bool {
        match self.what {
            What::Write(byte, bit) if bit < 8 => byte >> (7 - bit) & 1 != 0,
            What::Read(_, 8) => {
                // A full FIFO answers differently.
                if self.rx.len() >= DEPTH && self.left > 1 {
                    self.registers.on(I2C_CTR_REG, I2C_RX_FULL_ACK_LEVEL)
                } else {
                    self.registers[I2C_COMD0_REG + 4 * self.at] >> 10 & 1 != 0
                }
            }
            What::Stop(_) => false,
            _ => true,
        }
    }

    /// SCL has become high: the data is valid now.
    fn rose(&mut self, s: &mut Sys, p: &mut Pins) {
        let sda = p.input(self.sda);
        match self.what {
            What::Start => {
                let setup = self.time(s, I2C_SCL_RSTART_SETUP_REG, I2C_SCL_RSTART_SETUP_TIME);
                return self.wait(s, Phase::StartSetup, setup);
            }
            What::Stop(_) => {
                let setup = self.time(s, I2C_SCL_STOP_SETUP_REG, I2C_SCL_STOP_SETUP_TIME);
                return self.wait(s, Phase::StopSetup, setup);
            }
            // Another master pulls down what we release: it has the bus.
            What::Write(_, bit) if bit < 8 && self.wanted() && !sda => return self.lose(s, p),
            What::Read(_, 8) if self.wanted() && !sda => return self.lose(s, p),
            What::Write(_, 8) => self.last_ack = !sda,
            What::Read(byte, bit) if bit < 8 => self.what = What::Read(byte << 1 | sda as u8, bit),
            _ => {}
        }
        let high = self.high(s);
        self.wait(s, Phase::High, high);
    }

    fn lose(&mut self, s: &mut Sys, p: &mut Pins) {
        self.raw |= LOST;
        self.phase = Phase::Idle;
        s.cancel(self.deadline);
        self.release(s, p);
    }

    /// The high time of a data pulse is over.
    fn fell(&mut self, s: &mut Sys, p: &mut Pins) {
        p.set(s, self.scl, false);
        self.clock = [self.clock[1], s.now - self.fell_at];
        self.fell_at = s.now;
        match self.what {
            What::Write(byte, bit) if bit < 8 => self.pulse(s, What::Write(byte, bit + 1)),
            What::Write(..) => {
                self.raw |= BYTE;
                let command = self.registers[I2C_COMD0_REG + 4 * self.at];
                if command >> 8 & 1 != 0 && self.last_ack == (command >> 9 & 1 != 0) {
                    self.raw |= NACK;
                    return self.pulse(s, What::Stop(true));
                }
                self.left -= 1;
                self.write_byte(s, p);
            }
            What::Read(byte, bit) if bit < 7 => self.pulse(s, What::Read(byte, bit + 1)),
            What::Read(byte, 7) => {
                let reversed = self.registers.on(I2C_CTR_REG, I2C_RX_LSB_FIRST);
                self.receive(if reversed { byte.reverse_bits() } else { byte });
                self.raw |= BYTE;
                self.pulse(s, What::Read(byte, 8));
            }
            What::Read(..) => {
                self.left -= 1;
                if self.left > 0 {
                    self.pulse(s, What::Read(0, 0));
                } else {
                    self.finish(s, p);
                }
            }
            What::Recover(left) if left > 1 => self.pulse(s, What::Recover(left - 1)),
            What::Recover(_) => self.pulse(s, What::Stop(true)),
            What::Start | What::Stop(_) => unreachable!("these end with their own phases"),
        }
    }

    pub fn fire(&mut self, s: &mut Sys, p: &mut Pins) {
        match self.phase {
            Phase::Fallen => {
                p.set(s, self.sda, self.wanted());
                let rest = self.low(s) - self.hold(s);
                self.wait(s, Phase::Low, rest);
            }
            Phase::Low => {
                self.phase = Phase::Rising;
                p.set(s, self.scl, true);
                if p.input(self.scl) {
                    self.rose(s, p);
                } else if self.old {
                    let limit = self.clocks(s, self.registers[I2C_TO_REG] as u64);
                    s.after(self.deadline, limit);
                } else if self.registers.on(I2C_TO_REG, I2C_TIME_OUT_EN) {
                    // The limit is 2 to the power of the field, in clocks of the block.
                    let limit = self.clocks(s, 1 << (self.registers[I2C_TO_REG] & 0x1f).min(22));
                    s.after(self.deadline, limit);
                }
            }
            Phase::Rising => {
                self.raw |= TIMEOUT;
                self.phase = Phase::Idle;
                self.release(s, p);
            }
            Phase::High => self.fell(s, p),
            Phase::StartSetup => {
                if !(p.input(self.scl) && p.input(self.sda)) {
                    self.lose(s, p);
                } else {
                    p.set(s, self.sda, false);
                    let hold = self.time(s, I2C_SCL_START_HOLD_REG, I2C_SCL_START_HOLD_TIME);
                    self.wait(s, Phase::StartHold, hold);
                }
            }
            Phase::StartHold => {
                p.set(s, self.scl, false);
                self.raw |= STARTED;
                self.finish(s, p);
            }
            Phase::StopSetup => {
                p.set(s, self.sda, true);
                let hold = self.time(s, I2C_SCL_STOP_HOLD_REG, I2C_SCL_STOP_HOLD_TIME);
                self.wait(s, Phase::StopHold, hold);
            }
            Phase::StopHold => {
                if !p.input(self.sda) {
                    self.lose(s, p);
                } else {
                    if self.what == What::Stop(false) {
                        self.mark_done();
                        self.raw |= DONE;
                    }
                    self.phase = Phase::Idle;
                }
            }
            Phase::Row(answer) => self.row_over(s, p, answer),
            Phase::Idle | Phase::Held | Phase::Starved | Phase::Asked(_) => {}
        }
        self.interrupt(s);
    }

    /// One of the two lines changed.
    pub fn changed(&mut self, s: &mut Sys, p: &mut Pins) {
        let now = [p.input(self.scl), p.input(self.sda)];
        let [scl, sda] = std::mem::replace(&mut self.lines, now);
        let start = scl && now[0] && sda && !now[1];
        let stop = scl && now[0] && !sda && now[1];
        self.busy = (self.busy || start) && !stop;
        if !self.registers.on(I2C_CTR_REG, I2C_MS_MODE) {
            if start {
                self.raw |= DETECTED_START;
                self.target = Target {
                    listening: true,
                    first: true,
                    ..Target::default()
                };
                p.set(s, self.sda, true);
            } else if stop {
                if self.target.selected.is_some() {
                    self.raw |= DONE;
                }
                self.target = Target::default();
                p.set(s, self.sda, true);
            } else if !scl && now[0] {
                self.target_rose(now[1]);
            } else if scl && !now[0] {
                self.target_fell(s, p);
            }
        } else if self.phase == Phase::Rising && now[0] {
            s.cancel(self.deadline);
            self.rose(s, p);
        } else if self.phase == Phase::High && !now[0] {
            // Clock synchronisation: another master ended the high time first.
            s.cancel(self.deadline);
            self.fell(s, p);
        }
        self.interrupt(s);
    }

    fn receive(&mut self, byte: u8) {
        if self.rx.len() < DEPTH {
            self.rx.push_back(byte);
        } else {
            self.raw |= RX_OVERFLOW;
        }
    }

    // Target

    fn target_rose(&mut self, sda: bool) {
        let target = &mut self.target;
        if !target.listening {
            return;
        }
        if target.pulses < 8 {
            if !target.sending {
                target.shift = target.shift << 1 | sda as u8;
            }
        } else if target.sending {
            target.refused = sda;
        }
        target.pulses += 1;
    }

    fn target_fell(&mut self, s: &mut Sys, p: &mut Pins) {
        if !self.target.listening {
            return;
        }
        match self.target.pulses {
            8 => {
                let acknowledge = !self.target.sending && self.target_byte(s);
                p.set(s, self.sda, !acknowledge);
            }
            9 => {
                p.set(s, self.sda, true);
                self.target.pulses = 0;
                let was_sending = self.target.sending;
                if was_sending {
                    self.raw |= BYTE;
                }
                self.target.sending = self.target.selected == Some(true) && !(was_sending && self.target.refused);
                if self.target.sending {
                    let stretch = !self.old && self.registers.on(I2C_SCL_STRETCH_CONF_REG, I2C_SLAVE_SCL_STRETCH_EN);
                    // Causes: 0 addressed for reading, 1 nothing to send.
                    match () {
                        () if stretch && !was_sending => self.stretch(s, p, 0),
                        () if stretch && self.tx.is_empty() => self.stretch(s, p, 1),
                        () => self.send(s, p),
                    }
                }
            }
            pulses if self.target.sending => p.set(s, self.sda, self.target.shift >> (7 - pulses) & 1 != 0),
            _ => {}
        }
    }

    /// A whole byte has arrived: says whether to acknowledge it.
    fn target_byte(&mut self, s: &mut Sys) -> bool {
        let byte = self.target.shift;
        if std::mem::take(&mut self.target.first) {
            let address = self.registers[I2C_SLAVE_ADDR_REG];
            if I2C_ADDR_10BIT_EN.on(address) {
                s.find(Severity::Error, "unsupported-mode", I2C_SLAVE_ADDR_REG, || {
                    "I2C target with a 10-bit address is not modelled: it never answers".into()
                });
            } else if (byte >> 1) as u32 == I2C_SLAVE_ADDR.get(address) & 0x7f {
                self.target.selected = Some(byte & 1 != 0);
                return true;
            }
        } else if self.target.selected == Some(false) {
            let room = self.rx.len() < DEPTH;
            self.receive(byte);
            self.raw |= BYTE;
            return room;
        }
        false
    }

    /// Takes the next byte to send and puts its first bit on SDA.
    fn send(&mut self, s: &mut Sys, p: &mut Pins) {
        self.target.shift = self.tx.pop_front().unwrap_or_else(|| {
            self.raw |= STRETCHED;
            0xff
        });
        p.set(s, self.sda, self.target.shift >> 7 != 0);
    }

    fn stretch(&mut self, s: &mut Sys, p: &mut Pins, cause: u32) {
        self.target.stretching = Some(cause);
        self.raw |= STRETCHED;
        p.set(s, self.scl, false);
    }

    // Registers

    pub fn read(&mut self, s: &mut Sys, offset: u32) -> u32 {
        match offset {
            I2C_SR_REG => {
                let selected = self.target.selected;
                let busy = self.busy || !matches!(self.phase, Phase::Idle) || selected.is_some();
                I2C_RESP_REC.put(!self.last_ack as u32)
                    | I2C_BUS_BUSY.put(busy as u32)
                    | I2C_SLAVE_ADDRESSED.put(selected.is_some() as u32)
                    | I2C_SLAVE_RW.put((selected == Some(true)) as u32)
                    | I2C_RXFIFO_CNT.put(self.rx.len() as u32)
                    | I2C_TXFIFO_CNT.put(self.tx.len() as u32)
                    | I2C_STRETCH_CAUSE.put(self.target.stretching.unwrap_or(0))
            }
            I2C_DATA_REG => {
                let byte = self.rx.pop_front();
                if byte.is_none() {
                    self.raw |= RX_UNDERFLOW;
                }
                self.interrupt(s);
                byte.unwrap_or(0) as u32
            }
            I2C_INT_RAW_REG => self.raw(),
            I2C_INT_STATUS_REG => self.raw() & self.registers[I2C_INT_ENA_REG],
            _ => self.registers[offset & 0x1fc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        match offset {
            I2C_CTR_REG => {
                self.registers.store(offset, value);
                if I2C_FSM_RST.on(value) {
                    self.phase = Phase::Idle;
                    self.target = Target::default();
                    s.cancel(self.deadline);
                    self.release(s, p);
                }
                let idle = self.phase == Phase::Idle;
                let may_start = idle || self.phase == Phase::Held;
                if I2C_TRANS_START.on(value) && I2C_MS_MODE.on(value) && may_start {
                    for index in 0..self.commands {
                        self.registers[I2C_COMD0_REG + 4 * index] &= !I2C_COMMAND0_DONE.mask();
                    }
                    self.at = 0;
                    self.command(s, p, idle);
                }
            }
            I2C_DATA_REG => {
                if self.tx.len() < DEPTH {
                    self.tx.push_back(value as u8);
                } else {
                    self.raw |= TX_OVERFLOW;
                }
                if self.phase == Phase::Starved {
                    self.write_byte(s, p);
                }
            }
            I2C_FIFO_CONF_REG => {
                self.registers.store(offset, value);
                if I2C_TX_FIFO_RST.on(value) {
                    self.tx.clear();
                }
                if I2C_RX_FIFO_RST.on(value) {
                    self.rx.clear();
                }
            }
            I2C_INT_CLR_REG => self.raw &= !value,
            I2C_SCL_STRETCH_CONF_REG if !self.old => {
                self.registers.store(offset, value);
                if I2C_SLAVE_SCL_STRETCH_CLR.on(value) && self.target.stretching.take().is_some() {
                    self.send(s, p);
                    p.set(s, self.scl, true);
                }
            }
            I2C_SCL_SP_CONF_REG if !self.old => {
                // The enable bit starts the pulses and clears itself.
                self.registers.store(offset, value & !I2C_SCL_RST_SLV_EN.mask());
                let pulses = I2C_SCL_RST_SLV_NUM.get(value);
                if I2C_SCL_RST_SLV_EN.on(value) && pulses > 0 && self.phase == Phase::Idle {
                    p.set(s, self.scl, false);
                    self.pulse(s, What::Recover(pulses));
                }
            }
            _ => {
                self.registers.store(offset & 0x1fc, value);
            }
        }
        self.interrupt(s);
    }
}
