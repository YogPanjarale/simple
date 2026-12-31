//! CAN 2.0: frames as bits, and a controller that follows a bus bit by bit, its own frames too:
//! resynchronisation, stuffing, CRC, arbitration, acknowledge, error flags, the error counters,
//! error passive, bus-off with its recovery, intermission and suspend of ISO 11898-1. It belongs
//! to no chip: registers, buffers and filters are the owner's.
//!
//! The owner calls `edge` when the receive line changes and `fire` at `deadline`; after every
//! call it applies `take_drive` to the transmit line and works off `take_events`.
//!
//! Not modelled: overload frames.

use crate::time::{Ps, NEVER};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub id: u32,
    /// 29 bits of identifier instead of 11.
    pub extended: bool,
    pub remote: bool,
    pub length: u8,
    pub data: [u8; 8],
}

impl Frame {
    /// `None` when there are more than 8 bytes or the identifier has more than 29 bits.
    pub fn new(id: u32, bytes: &[u8]) -> Option<Self> {
        let mut data = [0; 8];
        data.get_mut(..bytes.len())?.copy_from_slice(bytes);
        (id < 1 << 29).then_some(Self {
            id,
            extended: id > 0x7ff,
            remote: false,
            length: bytes.len() as u8,
            data,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data[..self.length.min(8) as usize]
    }
}

/// CRC-15 of CAN, polynomial 0x4599.
fn checksum(bits: &[bool]) -> u32 {
    bits.iter().fold(0, |sum, &bit| {
        let next = bit as u32 ^ (sum >> 14 & 1);
        (sum << 1 & 0x7fff) ^ if next != 0 { 0x4599 } else { 0 }
    })
}

/// Bits from the start of the frame to the end of the checksum, stuffed. Recessive is `true`.
/// Returns the bits and how many of them belong to arbitration.
pub fn wire_bits(frame: &Frame) -> (Vec<bool>, usize) {
    let mut bits = vec![false];
    let mut put = |value: u32, count: u32| bits.extend((0..count).rev().map(|bit| value >> bit & 1 != 0));
    if frame.extended {
        put(frame.id >> 18, 11);
        put(0b11, 2);
        put(frame.id & 0x3_ffff, 18);
        put(frame.remote as u32, 1);
        put(0, 2);
    } else {
        put(frame.id, 11);
        put(frame.remote as u32, 1);
        put(0, 2);
    }
    let arbitration = if frame.extended { 32 } else { 13 };
    put(frame.length as u32, 4);
    if !frame.remote {
        frame.bytes().iter().for_each(|byte| put(*byte as u32, 8));
    }
    let sum = checksum(&bits);
    bits.extend((0..15).rev().map(|bit| sum >> bit & 1 != 0));

    let mut wire: Vec<bool> = Vec::new();
    let (mut equal, mut arbitration_end) = (0, 0);
    for (index, bit) in bits.into_iter().enumerate() {
        equal = if wire.last() == Some(&bit) { equal + 1 } else { 1 };
        wire.push(bit);
        if index < arbitration {
            arbitration_end = wire.len();
        }
        if equal == 5 {
            wire.push(!bit);
            equal = 1;
        }
    }
    (wire, arbitration_end)
}

/// The frame in unstuffed bits, once they are complete; whether its checksum is right.
pub fn decode(bits: &[bool]) -> Option<(Frame, bool)> {
    let number = |from: usize, count: usize| {
        let bits = bits.get(from..from + count)?;
        Some(bits.iter().fold(0u32, |number, &bit| number << 1 | bit as u32))
    };
    // The bit behind the remote bit tells the two formats apart.
    let extended = *bits.get(13)?;
    let (id, remote, control) = if extended {
        (number(1, 11)? << 18 | number(14, 18)?, *bits.get(32)?, 35)
    } else {
        (number(1, 11)?, *bits.get(12)?, 15)
    };
    let length = number(control, 4)? as u8;
    let count = if remote { 0 } else { length.min(8) as usize };
    let body = control + 4 + 8 * count;
    let sum = number(body, 15)?;
    let mut frame = Frame {
        id,
        extended,
        remote,
        length,
        data: [0; 8],
    };
    for (index, byte) in frame.data.iter_mut().enumerate().take(count) {
        *byte = number(control + 4 + 8 * index, 8)? as u8;
    }
    Some((frame, sum == checksum(&bits[..body])))
}

/// The bit time: from the start of a bit to the sample point, the whole bit, and the jump width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub sample: Ps,
    pub bit: Ps,
    pub jump: Ps,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mode {
    /// Never drives the bus and counts no errors.
    pub listen_only: bool,
    /// A frame without acknowledge is good.
    pub self_test: bool,
    /// The transmit line stays recessive, yet the controller hears what it would have sent.
    pub silent: bool,
    /// The receive line is not heard, only what the controller sends itself.
    pub loop_back: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Another level than the one sent.
    Bit,
    Form,
    Stuff,
    Crc,
    Acknowledge,
}

/// Where a frame on the bus is. The stuffed part comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Body,
    CrcDelimiter,
    Acknowledge,
    AcknowledgeDelimiter,
    /// Bits of the end of frame seen.
    End(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A frame arrived whole; `own` when it is the one just sent (reported after `Sent`).
    Received {
        frame: Frame,
        own: bool,
    },
    Sent,
    /// `position` is the bit without stuffing, 0 being the start bit. `dropped`: the frame
    /// was to be sent once and is given up.
    Lost {
        position: u32,
        dropped: bool,
    },
    /// `sent` is the level on our transmit line at that bit.
    Error {
        fault: Fault,
        place: Place,
        sent: bool,
        transmitting: bool,
        dropped: bool,
    },
    Warning(bool),
    Passive(bool),
    /// The controller has stopped; `start` begins the recovery. `count` is what the transmit
    /// error counter had reached.
    BusOff {
        count: u32,
    },
    Recovered,
}

#[derive(Clone, Default)]
struct Reception {
    /// The bits without stuffing.
    body: Vec<bool>,
    /// The last level and how many times in a row it came.
    run: (bool, u32),
    /// The frame and whether its checksum is right.
    frame: Option<(Frame, bool)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Off,
    /// Waiting for eleven recessive bits before taking part, this many times over.
    Integrating {
        recessive: u32,
        times: u32,
    },
    Idle,
    Frame(Place),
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
    frame: Frame,
    /// Do not try again.
    once: bool,
}

#[derive(Clone)]
pub struct Controller {
    pub mode: Mode,
    /// An error counter from here on is a warning.
    pub warning_limit: u32,
    pub transmit_errors: u32,
    pub receive_errors: u32,
    bus_off: bool,
    passive: bool,
    warned: bool,
    request: Option<Request>,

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
    /// Level we drive, as we hear it ourselves.
    driving: bool,
    /// The missing acknowledge of a passive node counts only if the flag meets a dominant bit.
    acknowledge_pending: bool,
    next: Ps,
    output: Option<bool>,
    events: Vec<Event>,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub fn new() -> Self {
        Self {
            mode: Mode::default(),
            warning_limit: 96,
            transmit_errors: 0,
            receive_errors: 0,
            bus_off: false,
            passive: false,
            warned: false,
            request: None,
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
            next: NEVER,
            output: None,
            events: Vec::new(),
        }
    }

    // What the owner asks

    /// When `fire` is due.
    pub fn deadline(&self) -> Ps {
        self.next
    }

    /// The level to put on the transmit line, when it was set since the last call.
    pub fn take_drive(&mut self) -> Option<bool> {
        self.output.take()
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// Operating: not stopped, though perhaps still waiting for a quiet bus.
    pub fn running(&self) -> bool {
        self.state != State::Off
    }

    /// Started, and still waiting for the bus to be quiet.
    pub fn joining(&self) -> bool {
        matches!(self.state, State::Integrating { .. })
    }

    pub fn bus_off(&self) -> bool {
        self.bus_off
    }

    pub fn passive(&self) -> bool {
        self.passive
    }

    /// A frame waits to be sent or is being sent.
    pub fn pending(&self) -> bool {
        self.request.is_some()
    }

    /// The pending frame is on the bus, and we are its sender.
    pub fn on_bus(&self) -> bool {
        self.sending.is_some()
    }

    /// The frame under way is our own.
    pub fn transmitter(&self) -> bool {
        self.transmitter
    }

    /// Somebody else's frame is on the bus.
    pub fn receiving(&self) -> bool {
        matches!(self.state, State::Frame(_)) && !self.transmitter
    }

    // What the owner does

    /// Joins the bus when it has been quiet for long enough.
    pub fn start(&mut self, now: Ps, timing: Timing) {
        self.timing = timing;
        // Recovery from bus-off takes 128 such pauses; the transmit error counter counts them.
        let times = if self.bus_off { 128 } else { 1 };
        self.state = State::Integrating { recessive: 0, times };
        self.begin(now);
    }

    /// Forgets all errors, bus-off as well. Only while it is off the bus.
    pub fn clear_errors(&mut self) {
        (self.transmit_errors, self.receive_errors) = (0, 0);
        (self.bus_off, self.passive, self.warned) = (false, false, false);
    }

    /// Another bit time, as when the clock behind it changes.
    pub fn retime(&mut self, timing: Timing) {
        self.timing = timing;
    }

    /// Leaves the bus. The pending frame stays.
    pub fn stop(&mut self) {
        self.state = State::Off;
        self.sending = None;
        self.next = NEVER;
        self.drive(true);
    }

    /// A frame to send, in place of the pending one. Not while that one is on the bus.
    pub fn send(&mut self, now: Ps, frame: Frame, once: bool) {
        debug_assert!(!self.on_bus());
        self.request = Some(Request { frame, once });
        if self.state == State::Idle && self.next == NEVER && self.ready() {
            self.open(now);
        }
    }

    /// Takes the pending frame back. `false` when it is on the bus (it is finished, but not
    /// tried again) or when there is none.
    pub fn abort(&mut self) -> bool {
        if let (true, Some(request)) = (self.sending.is_some(), &mut self.request) {
            request.once = true;
            return false;
        }
        self.request.take().is_some()
    }

    /// Forgets the pending frame, whatever it is doing.
    pub fn withdraw(&mut self) {
        self.request = None;
    }

    /// The receive line changed.
    pub fn edge(&mut self, now: Ps, level: bool) {
        if level || self.mode.loop_back || !self.driving || !self.last {
            return;
        }
        match self.state {
            // Hard synchronisation on the start of a frame.
            State::Idle | State::Suspend(_) => self.open(now),
            State::Intermission(2) => self.open(now),
            State::Off => {}
            // Resynchronisation, by no more than the jump width.
            _ if self.before_sample && self.sending.is_none() => {
                self.start += now.saturating_sub(self.start).min(self.timing.jump);
                self.next = self.start + self.timing.sample;
            }
            _ if !self.before_sample => {
                let end = self.start + self.timing.bit;
                if end > now {
                    let early = (end - now).min(self.timing.jump);
                    self.next = end - early;
                }
            }
            _ => {}
        }
    }

    /// A sample point or the start of a bit. `level` is what the receive line shows.
    pub fn fire(&mut self, now: Ps, level: bool) {
        self.next = NEVER;
        if self.before_sample {
            self.before_sample = false;
            let level = if self.mode.loop_back {
                self.driving
            } else {
                level && (!self.mode.silent || self.driving)
            };
            self.last = level;
            self.sample(level);
            match self.state {
                State::Off => {}
                // With nothing to send, the bit clock stops until something happens.
                State::Idle if !self.ready() => {}
                _ => self.next = self.start + self.timing.bit,
            }
        } else if self.state == State::Idle {
            self.open(now);
        } else {
            self.next_bit(now);
        }
    }

    // The bus

    fn drive(&mut self, level: bool) {
        let level = level || self.mode.listen_only;
        self.driving = level;
        self.output = Some(level || self.mode.silent);
    }

    /// A new bit starts at `t`.
    fn begin(&mut self, t: Ps) {
        (self.start, self.before_sample) = (t, true);
        self.next = t + self.timing.sample;
    }

    /// Puts the start bit of a frame on the bus, ours or somebody else's.
    fn open(&mut self, now: Ps) {
        self.state = State::Frame(Place::Body);
        self.reception = Reception {
            run: (true, 0),
            ..Reception::default()
        };
        self.sending = self.request.map(|request| {
            let mut wire = wire_bits(&request.frame).0;
            // CRC delimiter, acknowledge slot and delimiter, end of frame.
            wire.extend([true; 10]);
            (wire, 0)
        });
        self.transmitter = self.sending.is_some();
        self.begin(now);
        if self.transmitter {
            self.drive(false);
        }
    }

    fn next_bit(&mut self, now: Ps) {
        self.begin(now);
        let level = match self.state {
            State::Frame(place) => match &mut self.sending {
                Some((wire, at)) => {
                    *at += 1;
                    wire.get(*at).copied().unwrap_or(true)
                }
                None => !(place == Place::Acknowledge && self.reception.frame.is_some_and(|(_, good)| good)),
            },
            State::ErrorFlag { passive, .. } => passive,
            _ => true,
        };
        self.drive(level);
    }

    fn sample(&mut self, level: bool) {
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
                    self.events.push(Event::Recovered);
                }
                self.rest();
            }
            State::Idle => {}
            State::Frame(place) => self.frame(place, level),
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
                    self.judge();
                }
                if self.state != State::Off {
                    self.state = State::Delimiter {
                        recessive: 0,
                        dominant: 0,
                    };
                }
            }
            State::Delimiter { recessive, dominant } => self.delimiter(level, recessive, dominant),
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
        self.request.is_some() && !self.mode.listen_only
    }

    fn delimiter(&mut self, level: bool, recessive: u32, dominant: u32) {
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
        self.judge();
    }

    fn frame(&mut self, place: Place, level: bool) {
        if let Some((wire, at)) = &self.sending {
            let sent = wire[*at];
            // Identifier and remote request bits decide who keeps the bus.
            let position = self.reception.body.len();
            let extended = self.request.is_some_and(|request| request.frame.extended);
            let arbitrating = place == Place::Body && position <= if extended { 32 } else { 12 };
            let stuffed = self.reception.run.1 == 5;
            if place == Place::Acknowledge {
                if level && !self.mode.self_test {
                    return self.error(place, Fault::Acknowledge);
                }
            } else if sent != level {
                if sent && arbitrating && !stuffed {
                    self.lose(position);
                } else if sent && arbitrating {
                    return self.error(place, Fault::Stuff);
                } else {
                    return self.error(place, Fault::Bit);
                }
            }
        }
        match place {
            Place::Body => self.body(level),
            Place::CrcDelimiter if level => self.state = State::Frame(Place::Acknowledge),
            Place::Acknowledge => self.state = State::Frame(Place::AcknowledgeDelimiter),
            Place::AcknowledgeDelimiter if level => {
                if self.reception.frame.is_some_and(|(_, good)| good) || self.transmitter {
                    self.state = State::Frame(Place::End(0));
                } else {
                    self.error(place, Fault::Crc);
                }
            }
            Place::End(bit) if level => {
                // A frame is valid for a receiver one bit earlier than for its sender.
                if bit == 5 && !self.transmitter {
                    self.delivered();
                }
                if bit == 6 {
                    if self.transmitter {
                        self.sent();
                    }
                    self.state = State::Intermission(0);
                } else {
                    self.state = State::Frame(Place::End(bit + 1));
                }
            }
            // Dominant in the last bit of a frame already received calls for an overload frame.
            Place::End(6) if !self.transmitter => self.state = State::Intermission(0),
            _ => self.error(place, Fault::Form),
        }
    }

    /// A bit of the stuffed part.
    fn body(&mut self, level: bool) {
        let reception = &mut self.reception;
        let (last, run) = reception.run;
        reception.run = (level, if level == last { run + 1 } else { 1 });
        if run == 5 {
            if level == last {
                return self.error(Place::Body, Fault::Stuff);
            }
        } else {
            reception.body.push(level);
        }
        // Five equal bits at the end of the CRC are still followed by a stuff bit.
        if let Some(frame) = decode(&reception.body) {
            if reception.run.1 < 5 {
                reception.frame = Some(frame);
                self.state = State::Frame(Place::CrcDelimiter);
            }
        }
    }

    fn lose(&mut self, position: usize) {
        self.sending = None;
        self.transmitter = false;
        let dropped = self.request.is_some_and(|request| request.once);
        if dropped {
            self.request = None;
        }
        self.events.push(Event::Lost {
            position: position as u32,
            dropped,
        });
    }

    /// Our frame went out.
    fn sent(&mut self) {
        let Some(request) = self.request.take() else { return };
        self.sending = None;
        self.transmit_errors = self.transmit_errors.saturating_sub(1);
        self.events.push(Event::Sent);
        self.events.push(Event::Received {
            frame: request.frame,
            own: true,
        });
        self.judge();
    }

    /// A frame of another node arrived whole.
    fn delivered(&mut self) {
        if !self.mode.listen_only {
            self.receive_errors = match self.receive_errors {
                errors @ 0..=127 => errors.saturating_sub(1),
                _ => 120,
            };
            self.judge();
        }
        if let Some((frame, _)) = self.reception.frame {
            self.events.push(Event::Received { frame, own: false });
        }
    }

    /// Signals an error with a flag, and counts it.
    fn error(&mut self, place: Place, fault: Fault) {
        let transmitting = self.transmitter;
        let passive = self.passive;
        let sent = self.driving;
        self.sending = None;
        if !self.mode.listen_only {
            match (transmitting, fault) {
                // A lone node, passive already, must not leave the bus for want of others.
                (true, Fault::Acknowledge) if passive => self.acknowledge_pending = true,
                // A stuff error in the arbitration is the bus's fault.
                (true, Fault::Stuff) => {}
                (true, _) => self.transmit_errors += 8,
                (false, _) => self.receive_errors = (self.receive_errors + 1).min(255),
            }
        }
        self.state = State::ErrorFlag {
            bits: 0,
            passive,
            dominant: false,
        };
        let dropped = transmitting && self.request.is_some_and(|request| request.once);
        if dropped {
            self.request = None;
        }
        self.events.push(Event::Error {
            fault,
            place,
            sent,
            transmitting,
            dropped,
        });
        self.judge();
    }

    /// The error counters moved: reports crossings of the limits, and leaves the bus.
    fn judge(&mut self) {
        if self.transmit_errors > 255 && !self.bus_off {
            self.bus_off = true;
            let count = self.transmit_errors;
            (self.transmit_errors, self.receive_errors) = (127, 0);
            self.stop();
            self.warned = true;
            self.events.push(Event::BusOff { count });
            return;
        }
        let limit = self.warning_limit;
        let warned = self.transmit_errors >= limit || self.receive_errors >= limit;
        if warned != self.warned && !self.bus_off {
            self.warned = warned;
            self.events.push(Event::Warning(warned));
        }
        let passive = self.transmit_errors > 127 || self.receive_errors > 127;
        if passive != self.passive && !self.bus_off {
            self.passive = passive;
            self.events.push(Event::Passive(passive));
        }
    }
}
