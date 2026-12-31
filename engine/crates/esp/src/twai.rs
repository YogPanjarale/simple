//! TWAI, a CAN 2.0B controller in the style of the SJA1000: one on the C3, the S3 and the ESP32,
//! two on the C6. The bus is followed bit by bit by `silicon::can::Controller`; here are the
//! registers, the receive FIFO, the filters and the interrupts. The bus itself, with its
//! transceivers, is on the board.
//!
//! Not modelled: overload frames; the receive FIFO is not visible as a memory; the errata of the
//! first ESP32 (a frame or the FIFO left corrupted after some errors); CLKOUT and BUS_OFF pins.

use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::can::{Controller, Event, Fault, Frame, Mode, Timing};
use std::collections::VecDeque;

// Interrupt bits
const RECEIVE: u32 = 1 << 0;
const TRANSMIT: u32 = 1 << 1;
const ERROR_WARNING: u32 = 1 << 2;
const OVERRUN: u32 = 1 << 3;
const ERROR_PASSIVE: u32 = 1 << 5;
const ARBITRATION_LOST: u32 = 1 << 6;
const BUS_ERROR: u32 = 1 << 7;

/// The receive FIFO in bytes.
const FIFO: usize = 64;

/// Where an error is reported, as the error code capture register numbers the parts of a frame.
mod segment {
    pub const STUFFED: u32 = 0x0a;
    pub const CRC: u32 = 0x08;
    pub const ACKNOWLEDGE: u32 = 0x19;
    pub const FIXED_FORM: u32 = 0x1a;
}

/// A frame as the registers hold it: the frame information byte, identifier and data.
type Message = [u8; 13];

/// Bytes a frame takes in the receive FIFO.
fn size(message: &Message) -> usize {
    let info = message[0];
    let data = if info & 0x40 != 0 {
        0
    } else {
        (info & 15).min(8) as usize
    };
    data + if info & 0x80 != 0 { 5 } else { 3 }
}

/// The frame of the registers, as it goes on the bus.
fn frame(message: &Message) -> Frame {
    let (extended, remote, code) = (message[0] & 0x80 != 0, message[0] & 0x40 != 0, message[0] & 15);
    let id = if extended {
        u32::from_be_bytes([message[1], message[2], message[3], message[4]]) >> 3
    } else {
        (u16::from_be_bytes([message[1], message[2]]) >> 5) as u32
    };
    let first = if extended { 5 } else { 3 };
    let count = if remote { 0 } else { code.min(8) as usize };
    let mut data = [0; 8];
    data[..count].copy_from_slice(&message[first..first + count]);
    Frame {
        id,
        extended,
        remote,
        length: code,
        data,
    }
}

/// A frame of the bus, as the registers show it.
fn message(frame: &Frame) -> Message {
    let mut message = [0; 13];
    message[0] = (frame.extended as u8) << 7 | (frame.remote as u8) << 6 | frame.length;
    let first = if frame.extended {
        message[1..5].copy_from_slice(&(frame.id << 3).to_be_bytes());
        5
    } else {
        message[1..3].copy_from_slice(&((frame.id << 5) as u16).to_be_bytes());
        3
    };
    let count = if frame.remote { 0 } else { frame.bytes().len() };
    message[first..first + count].copy_from_slice(&frame.data[..count]);
    message
}

pub struct Twai {
    n: usize,
    registers: Regs,
    source: u8,
    tx: u8,
    rx: u8,
    interrupts: u32,
    /// What the program writes to send, in operating mode.
    window: Message,
    /// The frame the controller has to send, and whether to receive it too.
    request: Option<(Message, bool)>,
    complete: bool,
    received: VecDeque<Message>,
    overrun: bool,
    /// Capture registers hold their value until read.
    lost_at: u32,
    lost_held: bool,
    error_code: Option<u32>,
    bus: Controller,
}

impl Twai {
    pub fn new(s: &Sys, n: usize) -> Twai {
        let (source, tx, rx, block) = match (s.model, n) {
            (Model::C3, _) => (c3::ETS_TWAI_INTR_SOURCE, c3::TWAI_TX_IDX, c3::TWAI_RX_IDX, ""),
            (Model::S3, _) => (s3::ETS_TWAI_INTR_SOURCE, s3::TWAI_TX_IDX, s3::TWAI_RX_IDX, ""),
            (Model::C6, 0) => (c6::ETS_TWAI0_INTR_SOURCE, c6::TWAI0_TX_IDX, c6::TWAI0_RX_IDX, "TWAI0"),
            (Model::C6, _) => (c6::ETS_TWAI1_INTR_SOURCE, c6::TWAI1_TX_IDX, c6::TWAI1_RX_IDX, "TWAI0"),
            (Model::Esp32, _) => (esp32::ETS_TWAI_INTR_SOURCE, esp32::TWAI_TX_IDX, esp32::TWAI_RX_IDX, ""),
        };
        let mut registers = Regs::new(s.table, block, 0x100);
        // The headers of the C3 have no register list: reset values as on the C6.
        for (offset, reset, writable) in [
            (TWAI_MODE_REG, 1, 0xf),
            (TWAI_INTERRUPT_ENABLE_REG, 0, 0x1ff),
            (TWAI_BUS_TIMING_0_REG, 0, 0xffff),
            (TWAI_BUS_TIMING_1_REG, 0, 0xff),
            (TWAI_ERR_WARNING_LIMIT_REG, 96, 0xff),
            (0x7c, 0, 0x1ff),
        ] {
            registers.define(offset, reset, writable);
        }
        Twai {
            n,
            registers,
            source,
            tx,
            rx,
            interrupts: 0,
            window: [0; 13],
            request: None,
            complete: true,
            received: VecDeque::new(),
            overrun: false,
            lost_at: 0,
            lost_held: false,
            error_code: None,
            bus: Controller::new(),
        }
    }

    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = Twai::new(s, self.n);
        s.cancel(self.deadline());
        s.set_irq(self.source, false);
        p.set(s, self.tx, true);
    }

    /// The signal whose changes this block has to see.
    pub fn input(&self) -> u8 {
        self.rx
    }

    fn deadline(&self) -> Source {
        Source::Twai0.plus(self.n)
    }

    fn mode(&self) -> u32 {
        self.registers[TWAI_MODE_REG]
    }
    fn stopped(&self) -> bool {
        TWAI_RESET_MODE.on(self.mode())
    }
    fn listens_only(&self) -> bool {
        TWAI_LISTEN_ONLY_MODE.on(self.mode())
    }

    /// The bit time from the timing registers: a quantum is two clocks times the prescaler.
    fn timing(&self, s: &Sys) -> Timing {
        let (first, second) = (
            self.registers[TWAI_BUS_TIMING_0_REG],
            self.registers[TWAI_BUS_TIMING_1_REG],
        );
        let clock = if s.hz.twai != 0 { s.hz.twai } else { s.hz.apb };
        // The ESP32 has a prescaler of six bits and the jump width right above it, and from chip
        // revision 2 bit 4 of the interrupt enables doubles the quantum (`hal/twai_ll.h`,
        // `brp_div`). The later chips have 14 bits.
        let (prescaler, jump) = match s.model {
            Model::Esp32 => {
                let doubled = self.registers[TWAI_INTERRUPT_ENABLE_REG] >> 4 & 1;
                (((first & 0x3f) + 1) << doubled, first >> 6 & 3)
            }
            _ => ((first & 0x3fff) + 1, first >> 14 & 3),
        };
        let quantum = periods(2 * prescaler as u64, clock);
        let (segment1, segment2) = ((second & 15) as u64 + 1, (second >> 4 & 7) as u64 + 1);
        Timing {
            sample: (1 + segment1) * quantum,
            bit: (1 + segment1 + segment2) * quantum,
            jump: (jump as u64 + 1) * quantum,
        }
    }

    // Registers that report

    fn status(&self) -> u32 {
        let limit = self.registers[TWAI_ERR_WARNING_LIMIT_REG];
        let (transmit, receive) = (self.bus.transmit_errors, self.bus.receive_errors);
        TWAI_STATUS_RECEIVE_BUFFER.put(!self.received.is_empty() as u32)
            | TWAI_STATUS_OVERRUN.put(self.overrun as u32)
            | TWAI_STATUS_TRANSMIT_BUFFER.put(self.request.is_none() as u32)
            | TWAI_STATUS_TRANSMISSION_COMPLETE.put(self.complete as u32)
            | TWAI_STATUS_RECEIVE.put(self.bus.receiving() as u32)
            | TWAI_STATUS_TRANSMIT.put(self.request.is_some() as u32)
            | TWAI_STATUS_ERR.put((transmit >= limit || receive >= limit) as u32)
            | TWAI_STATUS_NODE_BUS_OFF.put(self.bus.bus_off() as u32)
    }

    fn raise(&mut self, bit: u32) {
        self.interrupts |= bit & self.registers[TWAI_INTERRUPT_ENABLE_REG];
    }

    fn interrupt(&mut self, s: &mut Sys) {
        // Receive stays pending as long as there is something to read.
        self.interrupts &= !RECEIVE;
        if !self.received.is_empty() {
            self.raise(RECEIVE);
        }
        s.set_irq(self.source, self.interrupts != 0);
    }

    // The bus

    /// Puts on the pins and the deadline what the controller wants, and takes its news.
    fn follow(&mut self, s: &mut Sys, p: &mut Pins) {
        if let Some(level) = self.bus.take_drive() {
            p.set(s, self.tx, level);
        }
        s.at(self.deadline(), self.bus.deadline());
        for event in self.bus.take_events() {
            self.take(event);
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Received { frame, own: false } => self.accept(message(&frame)),
            // Ours is received when asked for, as the program wrote it.
            Event::Received { own: true, .. } => {}
            Event::Sent => {
                let Some((message, receive)) = self.request.take() else {
                    return;
                };
                self.complete = true;
                self.raise(TRANSMIT);
                if receive {
                    self.accept(message);
                }
            }
            Event::Lost { position, dropped } => {
                if !self.lost_held {
                    // Numbered from the first identifier bit.
                    (self.lost_at, self.lost_held) = (position - 1, true);
                    self.raise(ARBITRATION_LOST);
                }
                self.drop_if(dropped);
            }
            Event::Error {
                fault,
                transmitting,
                dropped,
                ..
            } => {
                if self.error_code.is_none() {
                    // Kind in 7:6, direction in 5 (1: receiving), part of the frame in 4:0.
                    let (kind, part) = match fault {
                        Fault::Bit => (0, segment::STUFFED),
                        Fault::Form => (1, segment::FIXED_FORM),
                        Fault::Stuff => (2, segment::STUFFED),
                        Fault::Acknowledge => (3, segment::ACKNOWLEDGE),
                        Fault::Crc => (3, segment::CRC),
                    };
                    self.error_code = Some(kind << 6 | (!transmitting as u32) << 5 | part);
                    self.raise(BUS_ERROR);
                }
                self.drop_if(dropped);
            }
            Event::Warning(_) | Event::Recovered => self.raise(ERROR_WARNING),
            Event::Passive(_) => self.raise(ERROR_PASSIVE),
            // Off the bus: the controller falls back into reset mode.
            Event::BusOff { .. } => {
                self.request = None;
                self.bus.withdraw();
                self.registers.set(TWAI_MODE_REG, TWAI_RESET_MODE, 1);
                self.raise(ERROR_WARNING);
            }
        }
    }

    /// A frame to be sent once is given up.
    fn drop_if(&mut self, dropped: bool) {
        if dropped {
            self.request = None;
            self.raise(TRANSMIT);
        }
    }

    /// The receive line changed.
    pub fn changed(&mut self, s: &mut Sys, p: &mut Pins) {
        let level = p.input(self.rx);
        self.bus.edge(s.now, level);
        self.follow(s, p);
    }

    /// A sample point or the start of a bit.
    pub fn fire(&mut self, s: &mut Sys, p: &mut Pins) {
        let level = p.input(self.rx);
        self.bus.fire(s.now, level);
        self.follow(s, p);
        self.interrupt(s);
    }

    // Acceptance

    fn accept(&mut self, message: Message) {
        if !self.wanted(&message) {
            return;
        }
        if self.received.iter().map(size).sum::<usize>() + size(&message) > FIFO {
            self.overrun = true;
            return self.raise(OVERRUN);
        }
        self.received.push_back(message);
    }

    /// The acceptance filter. A set mask bit means "do not care".
    fn wanted(&self, message: &Message) -> bool {
        let register = |first: u32, index: usize| self.registers[first + 4 * index as u32] as u8;
        let code: [u8; 4] = std::array::from_fn(|index| register(TWAI_DATA_0_REG, index));
        let mask: [u8; 4] = std::array::from_fn(|index| register(TWAI_DATA_4_REG, index));
        let hit = |bytes: &[u8], care: &[u8], at: usize| {
            (bytes.iter().zip(care).enumerate())
                .all(|(index, (byte, care))| (byte ^ code[at + index]) & !mask[at + index] & care == 0)
        };
        let (extended, remote) = (message[0] & 0x80 != 0, (message[0] & 0x40) >> 2);
        let info = message[0] & 0x4f;
        let [_, b1, b2, b3, b4, ..] = *message;
        // Data bytes take part only if the frame has them.
        let has = |count: u8| {
            if info & 0x40 == 0 && info & 15 >= count {
                0xff
            } else {
                0
            }
        };
        if TWAI_ACCEPTANCE_FILTER_MODE.on(self.mode()) {
            // One long filter.
            if extended {
                hit(&[b1, b2, b3, b4 | remote >> 2], &[0xff, 0xff, 0xff, 0xfc], 0)
            } else {
                hit(&[b1, b2 | remote, b3, b4], &[0xff, 0xf0, has(1), has(2)], 0)
            }
        } else if extended {
            hit(&[b1, b2], &[0xff, 0xff], 0) || hit(&[b1, b2], &[0xff, 0xff], 2)
        } else {
            let id = [b1, b2 | remote];
            // Filter 1 also covers the first data byte, split over two codes.
            let data = |index: usize, shift: u8| (b3 >> shift ^ code[index]) & !mask[index] & 0x0f & has(1) == 0;
            hit(&id, &[0xff, 0xf0], 0) && data(1, 4) && data(3, 0) || hit(&id, &[0xff, 0xf0], 2)
        }
    }

    // Registers

    pub fn read(&mut self, s: &mut Sys, offset: u32) -> u32 {
        match offset {
            TWAI_STATUS_REG => self.status(),
            TWAI_INTERRUPT_REG => {
                let value = self.interrupts;
                self.interrupts = 0;
                self.interrupt(s);
                value
            }
            TWAI_ARB_LOST_CAP_REG => {
                self.lost_held = false;
                self.lost_at
            }
            TWAI_ERR_CODE_CAP_REG => self.error_code.take().unwrap_or(0),
            TWAI_RX_ERR_CNT_REG => self.bus.receive_errors,
            TWAI_TX_ERR_CNT_REG => self.bus.transmit_errors.min(255),
            TWAI_DATA_0_REG..=TWAI_DATA_12_REG if !self.stopped() => {
                let index = (offset - TWAI_DATA_0_REG) as usize / 4;
                self.received.front().map_or(0, |message| message[index] as u32)
            }
            TWAI_RX_MESSAGE_COUNTER_REG => self.received.len() as u32,
            _ => self.registers[offset & 0xfc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        match offset {
            TWAI_MODE_REG => {
                let was = self.stopped();
                self.registers.store(offset, value);
                self.bus.mode = Mode {
                    listen_only: self.listens_only(),
                    self_test: TWAI_SELF_TEST_MODE.on(self.mode()),
                    ..Mode::default()
                };
                if was && !self.stopped() {
                    let timing = self.timing(s);
                    self.bus.start(s.now, timing);
                }
                if !was && self.stopped() {
                    self.request = None;
                    self.received.clear();
                    self.overrun = false;
                    self.bus.withdraw();
                    self.bus.stop();
                }
            }
            TWAI_CMD_REG => self.order(s, value),
            TWAI_RX_ERR_CNT_REG if self.stopped() => self.bus.receive_errors = value & 0xff,
            TWAI_TX_ERR_CNT_REG if self.stopped() => self.bus.transmit_errors = value & 0xff,
            TWAI_DATA_0_REG..=TWAI_DATA_12_REG => {
                if self.stopped() {
                    // The acceptance filter lies here in reset mode.
                    self.registers[offset & 0xfc] = value & 0xff;
                } else {
                    self.window[(offset - TWAI_DATA_0_REG) as usize / 4] = value as u8;
                }
            }
            TWAI_INTERRUPT_ENABLE_REG => {
                self.registers.store(offset, value);
                self.interrupts &= self.registers[offset];
            }
            _ => {
                self.registers.store(offset & 0xfc, value);
            }
        }
        self.bus.warning_limit = self.registers[TWAI_ERR_WARNING_LIMIT_REG];
        self.follow(s, p);
        self.interrupt(s);
    }

    /// The command register: 1 transmit, 2 abort (with 1: single shot), 4 release the receive
    /// buffer, 8 clear the overrun, 0x10 transmit and receive it too.
    fn order(&mut self, s: &mut Sys, value: u32) {
        if value & 0x11 != 0 && !self.stopped() && self.request.is_none() && !self.listens_only() {
            self.request = Some((self.window, value & 0x10 != 0));
            self.complete = false;
            self.bus.send(s.now, frame(&self.window), value & 2 != 0);
        } else if value & 2 != 0 {
            // A frame that is on the bus is finished, but not tried again.
            if self.bus.abort() {
                self.request = None;
                self.raise(TRANSMIT);
            }
        }
        if value & 4 != 0 {
            self.received.pop_front();
        }
        if value & 8 != 0 {
            self.overrun = false;
        }
    }
}
