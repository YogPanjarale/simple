//! TWAI, a CAN 2.0B controller in the style of the SJA1000: one on the C3, the S3 and the ESP32,
//! two on the C6. It follows the bus bit by bit, its own frames too: stuffing, CRC, acknowledge, arbitration,
//! error frames, the error counters and bus-off are those of ISO 11898-1. The bus itself, with
//! its transceivers, is on the board.
//!
//! Not modelled: overload frames; the receive FIFO is not visible as a memory; the errata of the
//! first ESP32 (a frame or the FIFO left corrupted after some errors); CLKOUT and BUS_OFF pins.

use crate::pins::Pins;
use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, Model, Source, Sys};
use silicon::time::Ps;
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
const CRC_BITS: usize = 15;

/// Where an error is reported, as the error code capture register numbers the parts of a frame.
mod segment {
    pub const STUFFED: u32 = 0x0a;
    pub const CRC: u32 = 0x08;
    pub const ACKNOWLEDGE: u32 = 0x19;
    pub const FIXED_FORM: u32 = 0x1a;
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    Bit,
    Form,
    Stuff,
    Crc,
    Acknowledge,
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

fn number(bits: &[bool]) -> u32 {
    bits.iter().fold(0, |value, &bit| value << 1 | bit as u32)
}

fn push(bits: &mut Vec<bool>, value: u32, count: u32) {
    bits.extend((0..count).rev().map(|bit| value >> bit & 1 != 0));
}

/// CRC-15 of CAN, polynomial 0x4599.
fn crc(bits: &[bool]) -> u32 {
    bits.iter().fold(0, |crc, &bit| {
        let feedback = bit != (crc >> 14 & 1 != 0);
        (crc << 1 & 0x7fff) ^ if feedback { 0x4599 } else { 0 }
    })
}

/// Length in bits, without stuffing, of the part that is stuffed: start of frame to CRC.
/// Known once the data length code is there.
fn length(body: &[bool]) -> Option<usize> {
    let extended = *body.get(13)?;
    let (header, remote) = if extended { (39, 32) } else { (19, 12) };
    if body.len() < header {
        return None;
    }
    let data = if body[remote] {
        0
    } else {
        number(&body[header - 4..header]).min(8) as usize
    };
    Some(header + 8 * data + CRC_BITS)
}

/// The bits of a data or remote frame on the bus, from the start bit to the end of frame, with
/// stuff bits; the acknowledge slot is left recessive.
fn encode(message: &Message) -> Vec<bool> {
    let (extended, remote, code) = (message[0] & 0x80 != 0, message[0] & 0x40 != 0, message[0] & 15);
    let mut body = vec![false];
    if extended {
        let id = u32::from_be_bytes([message[1], message[2], message[3], message[4]]) >> 3;
        push(&mut body, id >> 18, 11);
        // The substitute remote request and the extension bit are recessive.
        push(&mut body, 3, 2);
        push(&mut body, id & 0x3_ffff, 18);
        push(&mut body, (remote as u32) << 2, 3);
    } else {
        let id = u16::from_be_bytes([message[1], message[2]]) >> 5;
        push(&mut body, id as u32, 11);
        push(&mut body, (remote as u32) << 2, 3);
    }
    push(&mut body, code as u32, 4);
    let first = if extended { 5 } else { 3 };
    let data = if remote { 0 } else { code.min(8) as usize };
    for byte in &message[first..first + data] {
        push(&mut body, *byte as u32, 8);
    }
    let sum = crc(&body);
    push(&mut body, sum, CRC_BITS as u32);

    let mut wire = Vec::new();
    let mut run = (true, 0);
    for bit in body {
        wire.push(bit);
        run = (bit, if bit == run.0 { run.1 + 1 } else { 1 });
        if run.1 == 5 {
            wire.push(!bit);
            run = (!bit, 1);
        }
    }
    // CRC delimiter, acknowledge slot and delimiter, end of frame.
    wire.extend([true; 10]);
    wire
}

/// Where a frame on the bus is. The stuffed part comes first.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Body,
    CrcDelimiter,
    Acknowledge,
    AcknowledgeDelimiter,
    /// Bits of the end of frame seen.
    End(u32),
}

#[derive(Default)]
struct Reception {
    /// The bits without stuffing.
    body: Vec<bool>,
    /// The last level and how many times in a row it came.
    run: (bool, u32),
    crc_ok: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    /// In reset mode.
    Off,
    /// Waiting for eleven recessive bits before taking part, this many times over.
    Integrating {
        recessive: u32,
        times: u32,
    },
    Idle,
    Frame(Part),
    /// Six bits of an error flag; `dominant` notes one among a passive flag's.
    ErrorFlag {
        bits: u32,
        passive: bool,
        dominant: bool,
    },
    /// The error delimiter: recessive bits seen of eight, and dominant ones before them.
    Delimiter {
        recessive: u32,
        dominant: u32,
    },
    Intermission(u32),
    /// An error passive transmitter waits before it sends again.
    Suspend(u32),
}

#[derive(Clone, Copy)]
struct Request {
    message: Message,
    /// Receive it too.
    receive: bool,
    /// Do not try again.
    once: bool,
}

#[derive(Clone, Copy, Default)]
struct Timing {
    /// From the start of a bit to the sample point, the whole bit, and the jump width.
    sample: Ps,
    bit: Ps,
    jump: Ps,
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
    request: Option<Request>,
    complete: bool,
    received: VecDeque<Message>,
    overrun: bool,
    transmit_errors: u32,
    receive_errors: u32,
    bus_off: bool,
    passive: bool,
    warned: bool,
    /// Capture registers hold their value until read.
    lost_at: u32,
    lost_held: bool,
    error_code: Option<u32>,

    state: State,
    timing: Timing,
    /// Start of the bit under way, and whether its sample point is still to come.
    start: Ps,
    before_sample: bool,
    /// The level at the last sample point.
    last: bool,
    reception: Reception,
    /// Bits of our frame and the number of the one on the bus, while we are transmitter.
    sending: Option<(Vec<bool>, usize)>,
    /// The frame under way was sent by us, for the choice of the error counter.
    transmitter: bool,
    /// Level we drive.
    driving: bool,
    /// The missing acknowledge of a passive node counts only if the flag meets a dominant bit.
    acknowledge_pending: bool,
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
            transmit_errors: 0,
            receive_errors: 0,
            bus_off: false,
            passive: false,
            warned: false,
            lost_at: 0,
            lost_held: false,
            error_code: None,
            state: State::Off,
            timing: Timing::default(),
            start: 0,
            before_sample: true,
            last: true,
            reception: Reception::default(),
            sending: None,
            transmitter: false,
            driving: true,
            acknowledge_pending: false,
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
    fn configure(&mut self, s: &Sys) {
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
        self.timing = Timing {
            sample: (1 + segment1) * quantum,
            bit: (1 + segment1 + segment2) * quantum,
            jump: (jump as u64 + 1) * quantum,
        };
    }

    // Registers that report

    fn status(&self) -> u32 {
        let limit = self.registers[TWAI_ERR_WARNING_LIMIT_REG];
        let in_frame = matches!(self.state, State::Frame(_));
        TWAI_STATUS_RECEIVE_BUFFER.put(!self.received.is_empty() as u32)
            | TWAI_STATUS_OVERRUN.put(self.overrun as u32)
            | TWAI_STATUS_TRANSMIT_BUFFER.put(self.request.is_none() as u32)
            | TWAI_STATUS_TRANSMISSION_COMPLETE.put(self.complete as u32)
            | TWAI_STATUS_RECEIVE.put((in_frame && !self.transmitter) as u32)
            | TWAI_STATUS_TRANSMIT.put(self.request.is_some() as u32)
            | TWAI_STATUS_ERR.put((self.transmit_errors >= limit || self.receive_errors >= limit) as u32)
            | TWAI_STATUS_NODE_BUS_OFF.put(self.bus_off as u32)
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

    /// The error counters moved: reports crossings of the limits, and leaves the bus.
    fn judge(&mut self, s: &mut Sys, p: &mut Pins) {
        let limit = self.registers[TWAI_ERR_WARNING_LIMIT_REG];
        if self.transmit_errors > 255 && !self.bus_off {
            // Off the bus: the controller falls back into reset mode.
            self.bus_off = true;
            (self.transmit_errors, self.receive_errors) = (127, 0);
            self.request = None;
            self.registers.set(TWAI_MODE_REG, TWAI_RESET_MODE, 1);
            self.halt(s, p);
            self.raise(ERROR_WARNING);
            self.warned = true;
            return;
        }
        let warned = self.transmit_errors >= limit || self.receive_errors >= limit;
        if warned != self.warned && !self.bus_off {
            self.warned = warned;
            self.raise(ERROR_WARNING);
        }
        let passive = self.transmit_errors > 127 || self.receive_errors > 127;
        if passive != self.passive && !self.bus_off {
            self.passive = passive;
            self.raise(ERROR_PASSIVE);
        }
    }

    // The bus

    fn drive(&mut self, s: &mut Sys, p: &mut Pins, level: bool) {
        let level = level || self.listens_only();
        self.driving = level;
        p.set(s, self.tx, level);
    }

    /// Leaves the bus.
    fn halt(&mut self, s: &mut Sys, p: &mut Pins) {
        self.state = State::Off;
        self.sending = None;
        s.cancel(self.deadline());
        self.drive(s, p, true);
    }

    /// Joins the bus when it has been quiet for long enough.
    fn join(&mut self, s: &mut Sys) {
        self.configure(s);
        // Recovery from bus-off takes 128 such pauses; the transmit error counter counts them.
        let times = if self.bus_off { 128 } else { 1 };
        self.state = State::Integrating { recessive: 0, times };
        self.begin(s, s.now);
    }

    /// A new bit starts at `t`.
    fn begin(&mut self, s: &mut Sys, t: Ps) {
        (self.start, self.before_sample) = (t, true);
        s.at(self.deadline(), t + self.timing.sample);
    }

    /// Puts the start bit of a frame on the bus, ours or somebody else's.
    fn open(&mut self, s: &mut Sys, p: &mut Pins) {
        self.state = State::Frame(Part::Body);
        self.reception = Reception {
            run: (true, 0),
            ..Reception::default()
        };
        self.sending = self.request.map(|request| (encode(&request.message), 0));
        self.transmitter = self.sending.is_some();
        self.begin(s, s.now);
        if self.transmitter {
            self.drive(s, p, false);
        }
    }

    /// The receive line changed.
    pub fn changed(&mut self, s: &mut Sys, p: &mut Pins) {
        let level = p.input(self.rx);
        if level || !self.driving || !self.last {
            return;
        }
        match self.state {
            // Hard synchronisation on the start of a frame.
            State::Idle | State::Suspend(_) => self.open(s, p),
            State::Intermission(2) => self.open(s, p),
            State::Off => {}
            // Resynchronisation, by no more than the jump width.
            _ if self.before_sample && self.sending.is_none() => {
                self.start += (s.now - self.start).min(self.timing.jump);
                s.at(self.deadline(), self.start + self.timing.sample);
            }
            _ if !self.before_sample => {
                let end = self.start + self.timing.bit;
                if end > s.now {
                    let early = (end - s.now).min(self.timing.jump);
                    s.at(self.deadline(), end - early);
                }
            }
            _ => {}
        }
    }

    /// A sample point or the start of a bit.
    pub fn fire(&mut self, s: &mut Sys, p: &mut Pins) {
        if self.before_sample {
            self.before_sample = false;
            let level = p.input(self.rx);
            self.last = level;
            self.sample(s, p, level);
            match self.state {
                State::Off => {}
                // With nothing to send, the bit clock stops until something happens.
                State::Idle if !self.ready() => s.cancel(self.deadline()),
                _ => s.at(self.deadline(), self.start + self.timing.bit),
            }
        } else if self.state == State::Idle {
            self.open(s, p);
        } else {
            self.next_bit(s, p);
        }
        self.interrupt(s);
    }

    fn next_bit(&mut self, s: &mut Sys, p: &mut Pins) {
        self.begin(s, s.now);
        let level = match self.state {
            State::Frame(part) => match &mut self.sending {
                Some((wire, at)) => {
                    *at += 1;
                    wire.get(*at).copied().unwrap_or(true)
                }
                None => !(part == Part::Acknowledge && self.reception.crc_ok),
            },
            State::ErrorFlag { passive, .. } => passive,
            _ => true,
        };
        self.drive(s, p, level);
    }

    fn sample(&mut self, s: &mut Sys, p: &mut Pins, level: bool) {
        match self.state {
            State::Off => {}
            State::Integrating { recessive, times } => {
                let recessive = if level { recessive + 1 } else { 0 };
                if recessive < 11 {
                    self.state = State::Integrating { recessive, times };
                    return;
                }
                if times > 1 {
                    self.transmit_errors = times - 2;
                    self.state = State::Integrating {
                        recessive: 0,
                        times: times - 1,
                    };
                    return;
                }
                if self.bus_off {
                    (self.bus_off, self.transmit_errors, self.warned) = (false, 0, false);
                    self.passive = false;
                    self.raise(ERROR_WARNING);
                }
                self.rest();
            }
            State::Idle => {}
            State::Frame(part) => self.frame(s, p, part, level),
            State::ErrorFlag {
                bits,
                passive,
                dominant,
            } => {
                let dominant = dominant || !level;
                if bits < 5 {
                    self.state = State::ErrorFlag {
                        bits: bits + 1,
                        passive,
                        dominant,
                    };
                    return;
                }
                if std::mem::take(&mut self.acknowledge_pending) && dominant {
                    self.transmit_errors += 8;
                    self.judge(s, p);
                }
                if self.state != State::Off {
                    self.state = State::Delimiter {
                        recessive: 0,
                        dominant: 0,
                    };
                }
            }
            State::Delimiter { recessive, dominant } => self.delimiter(s, p, level, recessive, dominant),
            State::Intermission(bit) => {
                if bit < 2 {
                    self.state = State::Intermission(bit + 1);
                } else if self.passive && self.transmitter {
                    self.state = State::Suspend(0);
                } else {
                    self.rest();
                }
            }
            State::Suspend(bit) => {
                if bit < 7 {
                    self.state = State::Suspend(bit + 1);
                } else {
                    self.rest();
                }
            }
        }
    }

    /// The bus is free.
    fn rest(&mut self) {
        self.state = State::Idle;
        self.transmitter = false;
    }

    /// Something waits to be sent.
    fn ready(&self) -> bool {
        self.request.is_some() && !self.listens_only()
    }

    fn delimiter(&mut self, s: &mut Sys, p: &mut Pins, level: bool, recessive: u32, dominant: u32) {
        if level {
            self.state = match recessive {
                7 => State::Intermission(0),
                _ => State::Delimiter {
                    recessive: recessive + 1,
                    dominant,
                },
            };
            return;
        }
        // Others are still sending flags. A receiver that was first to see the error, and
        // anybody who meets eight dominant bits more, counts eight.
        let first = dominant == 0 && !self.transmitter;
        if first {
            self.receive_errors += 8;
        }
        if dominant % 8 == 7 {
            match self.transmitter {
                true => self.transmit_errors += 8,
                false => self.receive_errors += 8,
            }
        }
        self.state = State::Delimiter {
            recessive: 0,
            dominant: dominant + 1,
        };
        self.judge(s, p);
    }

    fn frame(&mut self, s: &mut Sys, p: &mut Pins, part: Part, level: bool) {
        if let Some((wire, at)) = &self.sending {
            let sent = wire[*at];
            // Identifier and remote request bits decide who keeps the bus.
            let position = self.reception.body.len();
            let extended = self.request.is_some_and(|request| request.message[0] & 0x80 != 0);
            let arbitrating = part == Part::Body && position <= if extended { 32 } else { 12 };
            let stuffed = self.reception.run.1 == 5;
            if part == Part::Acknowledge {
                if level && !TWAI_SELF_TEST_MODE.on(self.mode()) {
                    return self.error(s, p, Fault::Acknowledge);
                }
            } else if sent != level {
                if sent && arbitrating && !stuffed {
                    self.lose(position);
                } else if sent && arbitrating {
                    return self.error(s, p, Fault::Stuff);
                } else {
                    return self.error(s, p, Fault::Bit);
                }
            }
        }
        match part {
            Part::Body => self.body(s, p, level),
            Part::CrcDelimiter if level => self.state = State::Frame(Part::Acknowledge),
            Part::Acknowledge => self.state = State::Frame(Part::AcknowledgeDelimiter),
            Part::AcknowledgeDelimiter if level => {
                if self.reception.crc_ok || self.transmitter {
                    self.state = State::Frame(Part::End(0));
                } else {
                    self.error(s, p, Fault::Crc);
                }
            }
            Part::End(bit) if level => {
                // A frame is valid for a receiver one bit earlier than for its sender.
                if bit == 5 && !self.transmitter {
                    self.delivered(s, p);
                }
                if bit == 6 {
                    if self.transmitter {
                        self.sent(s, p);
                    }
                    self.state = State::Intermission(0);
                } else {
                    self.state = State::Frame(Part::End(bit + 1));
                }
            }
            // Dominant in the last bit of a frame already received calls for an overload frame.
            Part::End(6) if !self.transmitter => self.state = State::Intermission(0),
            _ => self.error(s, p, Fault::Form),
        }
    }

    /// A bit of the stuffed part.
    fn body(&mut self, s: &mut Sys, p: &mut Pins, level: bool) {
        let reception = &mut self.reception;
        let (last, run) = reception.run;
        let total = length(&reception.body);
        reception.run = (level, if level == last { run + 1 } else { 1 });
        if run == 5 {
            if level == last {
                return self.error(s, p, Fault::Stuff);
            }
        } else {
            reception.body.push(level);
        }
        let done = total.or_else(|| length(&reception.body)) == Some(reception.body.len());
        // Five equal bits at the end of the CRC are still followed by a stuff bit.
        if done && reception.run.1 < 5 {
            let split = reception.body.len() - CRC_BITS;
            reception.crc_ok = crc(&reception.body[..split]) == number(&reception.body[split..]);
            self.state = State::Frame(Part::CrcDelimiter);
        }
    }

    fn lose(&mut self, position: usize) {
        self.sending = None;
        self.transmitter = false;
        if !self.lost_held {
            // Numbered from the first identifier bit.
            (self.lost_at, self.lost_held) = (position as u32 - 1, true);
            self.raise(ARBITRATION_LOST);
        }
        if self.request.is_some_and(|request| request.once) {
            self.request = None;
            self.raise(TRANSMIT);
        }
    }

    /// Our frame went out.
    fn sent(&mut self, s: &mut Sys, p: &mut Pins) {
        let Some(request) = self.request.take() else { return };
        self.sending = None;
        self.transmit_errors = self.transmit_errors.saturating_sub(1);
        self.complete = true;
        self.raise(TRANSMIT);
        if request.receive {
            self.accept(request.message);
        }
        self.judge(s, p);
    }

    /// A frame of another node arrived whole.
    fn delivered(&mut self, s: &mut Sys, p: &mut Pins) {
        if !self.listens_only() {
            self.receive_errors = match self.receive_errors {
                errors @ 0..=127 => errors.saturating_sub(1),
                _ => 120,
            };
            self.judge(s, p);
        }
        let body = &self.reception.body;
        let extended = body[13];
        let mut message = [0; 13];
        let header = if extended { 39 } else { 19 };
        let remote = body[if extended { 32 } else { 12 }];
        let code = number(&body[header - 4..header]) as u8;
        message[0] = (extended as u8) << 7 | (remote as u8) << 6 | code;
        let first = if extended {
            let id = number(&body[1..12]) << 18 | number(&body[14..32]);
            message[1..5].copy_from_slice(&(id << 3).to_be_bytes());
            5
        } else {
            message[1..3].copy_from_slice(&((number(&body[1..12]) << 5) as u16).to_be_bytes());
            3
        };
        let data = body[header..body.len() - CRC_BITS].chunks(8);
        for (index, byte) in data.enumerate() {
            message[first + index] = number(byte) as u8;
        }
        self.accept(message);
    }

    /// Signals an error with a flag, and counts it.
    fn error(&mut self, s: &mut Sys, p: &mut Pins, fault: Fault) {
        let transmitter = self.transmitter;
        let passive = self.passive;
        self.sending = None;
        if !self.listens_only() {
            match (transmitter, fault) {
                // A lone node, passive already, must not leave the bus for want of others.
                (true, Fault::Acknowledge) if passive => self.acknowledge_pending = true,
                // A stuff error in the arbitration is the bus's fault.
                (true, Fault::Stuff) => {}
                (true, _) => self.transmit_errors += 8,
                (false, _) => self.receive_errors = (self.receive_errors + 1).min(255),
            }
        }
        if self.error_code.is_none() {
            // Kind in 7:6, direction in 5 (1: receiving), part of the frame in 4:0.
            let (kind, part) = match fault {
                Fault::Bit => (0, segment::STUFFED),
                Fault::Form => (1, segment::FIXED_FORM),
                Fault::Stuff => (2, segment::STUFFED),
                Fault::Acknowledge => (3, segment::ACKNOWLEDGE),
                Fault::Crc => (3, segment::CRC),
            };
            self.error_code = Some(kind << 6 | (!transmitter as u32) << 5 | part);
            self.raise(BUS_ERROR);
        }
        self.state = State::ErrorFlag {
            bits: 0,
            passive,
            dominant: false,
        };
        if transmitter && self.request.is_some_and(|request| request.once) {
            self.request = None;
            self.raise(TRANSMIT);
        }
        self.judge(s, p);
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
            TWAI_RX_ERR_CNT_REG => self.receive_errors,
            TWAI_TX_ERR_CNT_REG => self.transmit_errors.min(255),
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
                if was && !self.stopped() {
                    self.join(s);
                }
                if !was && self.stopped() {
                    self.request = None;
                    self.received.clear();
                    self.overrun = false;
                    self.halt(s, p);
                }
            }
            TWAI_CMD_REG => self.order(s, p, value),
            TWAI_RX_ERR_CNT_REG if self.stopped() => self.receive_errors = value & 0xff,
            TWAI_TX_ERR_CNT_REG if self.stopped() => self.transmit_errors = value & 0xff,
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
        self.interrupt(s);
    }

    /// The command register: 1 transmit, 2 abort (with 1: single shot), 4 release the receive
    /// buffer, 8 clear the overrun, 0x10 transmit and receive it too.
    fn order(&mut self, s: &mut Sys, p: &mut Pins, value: u32) {
        if value & 0x11 != 0 && !self.stopped() && self.request.is_none() && !self.listens_only() {
            self.request = Some(Request {
                message: self.window,
                receive: value & 0x10 != 0,
                once: value & 2 != 0,
            });
            self.complete = false;
            if self.state == State::Idle && !s.armed(self.deadline()) {
                self.open(s, p);
            }
        } else if value & 2 != 0 {
            // A frame that is on the bus is finished, but not tried again.
            if let (true, Some(request)) = (self.sending.is_some(), &mut self.request) {
                request.once = true;
            } else if self.request.take().is_some() {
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
