//! A node that reads and drives a bus bit by bit: arbitration,
//! stuffing, checksum, acknowledge and error flags of ISO 11898-1. Its transceiver is a part
//! on the board.
//!
//! Not modelled: overload frames, and the error counters: a node never goes off the bus.

pub(crate) use silicon::can::decode;
pub use silicon::can::{Frame, wire_bits};
use silicon::time::{NEVER, Ps};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Stuff,
    Form,
    Ack,
    /// A recessive bit was sent and a dominant one seen.
    BitRecessive,
    BitDominant,
    Crc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Received(Frame),
    Sent,
    LostArbitration,
    Failed { error: Error, transmitting: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// Start of the frame to the end of the checksum.
    Body,
    /// Bits after the checksum: delimiter, acknowledge, delimiter, seven of the end.
    Tail(usize),
    /// Six dominant bits that tell everybody.
    Flag(usize),
    /// Until the bus has been recessive for eight bits.
    Delimiter(usize),
    /// Three bits between frames.
    Pause(usize),
}

pub struct Node {
    bit: Ps,
    /// From the start of a bit to where it is read, and the longest correction of the clock.
    sample: Ps,
    jump: Ps,
    queue: VecDeque<Frame>,
    state: State,
    start: Ps,
    sampled: bool,
    level: bool,
    last: bool,
    /// The frame on its way out: its bits, and the end of the arbitration.
    sending: Option<(Vec<bool>, usize)>,
    /// Bits seen so far with the stuffed ones, and equal ones in a row.
    seen: usize,
    equal: usize,
    bits: Vec<bool>,
    received: Option<(Frame, bool)>,
    driving: bool,
    events: Vec<Event>,
}

impl Node {
    /// 16 quanta a bit, read after 14, corrected by one at most: the usual setting.
    pub fn new(bit: Ps) -> Self {
        Self {
            bit,
            sample: bit * 14 / 16,
            jump: bit / 16,
            queue: VecDeque::new(),
            state: State::Idle,
            start: 0,
            sampled: true,
            level: true,
            last: true,
            sending: None,
            seen: 0,
            equal: 0,
            bits: Vec::new(),
            received: None,
            driving: true,
            events: Vec::new(),
        }
    }

    pub fn send(&mut self, now: Ps, frame: Frame) {
        self.queue.push_back(frame);
        if self.state == State::Idle {
            self.start = now;
        }
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The level the node puts on its transmit line; recessive is high.
    pub fn output(&self) -> bool {
        self.driving
    }

    /// When the node wants to be polled.
    pub fn due(&self) -> Ps {
        match self.state {
            State::Idle if self.queue.is_empty() => NEVER,
            State::Idle => self.start,
            _ if self.sampled => self.start + self.bit,
            _ => self.start + self.sample,
        }
    }

    fn open(&mut self, now: Ps) {
        self.state = State::Body;
        (self.start, self.sampled) = (now, false);
        self.sending = self.queue.front().map(wire_bits);
        (self.seen, self.equal, self.last) = (0, 0, true);
        self.bits.clear();
        self.received = None;
        self.driving = self.sending.is_none();
    }

    /// The receive line changed.
    pub fn edge(&mut self, now: Ps, level: bool) {
        self.level = level;
        if level || !self.last {
            return;
        }
        match self.state {
            State::Idle | State::Pause(2) => self.open(now),
            // The clock follows the falling edges of the others.
            _ if !self.driving => {}
            _ if !self.sampled => {
                if self.sending.is_none() {
                    self.start += now.saturating_sub(self.start).min(self.jump);
                }
            }
            _ => {
                let early = (self.start + self.bit).saturating_sub(now);
                self.start -= early.min(self.jump);
            }
        }
    }

    pub fn poll(&mut self, now: Ps) {
        if self.due() > now {
            return;
        }
        if self.state == State::Idle {
            self.open(now);
        } else if self.sampled {
            self.start += self.bit;
            self.sampled = false;
            self.driving = self.next_level();
        } else {
            self.sampled = true;
            self.read(self.level);
            self.last = self.level;
        }
    }

    fn next_level(&self) -> bool {
        match (self.state, &self.sending, self.received) {
            (State::Body, Some((wire, _)), _) => wire[self.seen],
            (State::Tail(1), None, Some((_, true))) => false,
            (State::Flag(_), ..) => false,
            _ => true,
        }
    }

    fn fail(&mut self, error: Error) {
        let transmitting = self.sending.take().is_some();
        self.events.push(Event::Failed { error, transmitting });
        self.state = State::Flag(0);
    }

    fn read(&mut self, level: bool) {
        match self.state {
            State::Idle => {}
            State::Body => self.read_body(level),
            State::Tail(place) => self.read_tail(place, level),
            State::Flag(count) => {
                self.state = if count == 5 {
                    State::Delimiter(0)
                } else {
                    State::Flag(count + 1)
                };
            }
            State::Delimiter(count) => {
                self.state = match (level, count) {
                    (false, _) => State::Delimiter(0),
                    (true, 7) => State::Pause(0),
                    _ => State::Delimiter(count + 1),
                }
            }
            State::Pause(2) => {
                self.state = State::Idle;
                self.start += self.bit;
            }
            State::Pause(count) => self.state = State::Pause(count + 1),
        }
    }

    fn read_body(&mut self, level: bool) {
        if self.seen == 0 && level && self.sending.is_none() {
            // The line was low for a moment only: no start bit.
            self.state = State::Idle;
            return;
        }
        if let Some((wire, arbitration)) = &self.sending {
            let sent = wire[self.seen];
            if sent && !level && self.seen < *arbitration {
                self.sending = None;
                self.events.push(Event::LostArbitration);
            } else if sent != level {
                return self.fail(if sent { Error::BitRecessive } else { Error::BitDominant });
            }
        }
        let stuffed = self.equal == 5;
        self.equal = if self.seen > 0 && level == self.last {
            self.equal + 1
        } else {
            1
        };
        self.seen += 1;
        if stuffed {
            if self.equal == 6 {
                return self.fail(Error::Stuff);
            }
        } else {
            self.bits.push(level);
        }
        if self.received.is_none() {
            self.received = decode(&self.bits);
        }
        // A stuffed bit may follow the last one of the checksum.
        if self.received.is_some() && self.equal < 5 {
            self.state = State::Tail(0);
        }
    }

    fn read_tail(&mut self, place: usize, level: bool) {
        let good = self.received.is_some_and(|(_, good)| good);
        match (place, level) {
            (1, true) if self.sending.is_some() => return self.fail(Error::Ack),
            (1, _) | (_, true) => {}
            (_, false) => return self.fail(Error::Form),
        }
        if place == 2 && !good {
            return self.fail(Error::Crc);
        }
        if place < 9 {
            self.state = State::Tail(place + 1);
            return;
        }
        if self.sending.take().is_some() {
            self.queue.pop_front();
            self.events.push(Event::Sent);
        } else if let Some((frame, _)) = self.received {
            self.events.push(Event::Received(frame));
        }
        self.state = State::Pause(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_and_length() {
        // ISO 11898-1: 44 + 8 n bits without stuffing, at most (34 + 8 n - 1) / 4 stuffed ones.
        for count in 0..=8 {
            for fill in [0x00, 0xff, 0x55, 0x3c] {
                let frame = Frame::new(0x123, &vec![fill; count]).unwrap();
                // Delimiter, acknowledge with its delimiter, and seven bits of the end.
                let bits = wire_bits(&frame).0.len() + 1 + 2 + 7;
                assert!(bits >= 44 + 8 * count && bits <= 44 + 8 * count + (33 + 8 * count) / 4);
            }
        }
        // Id 0x14 with one byte 0x01 (Wikipedia, "CAN bus").
        let (bits, _) = wire_bits(&Frame::new(0x14, &[1]).unwrap());
        let mixed = |bits: &[bool]| bits.iter().any(|bit| *bit != bits[0]);
        assert!(bits.windows(6).all(mixed), "six equal bits on the wire");
        assert!(Frame::new(0x123, &[0; 9]).is_none());
    }

    /// Two nodes on one wire. Returns what each of them saw.
    fn talk(rates: [Ps; 2], frames: [Option<Frame>; 2]) -> [Vec<Event>; 2] {
        let mut nodes = rates.map(Node::new);
        for (node, frame) in nodes.iter_mut().zip(frames) {
            frame.into_iter().for_each(|frame| node.send(0, frame));
        }
        let mut bus = true;
        loop {
            let now = nodes.iter().map(Node::due).min().unwrap();
            if now > 1_000_000_000 {
                return nodes.map(|mut node| node.take_events());
            }
            nodes.iter_mut().for_each(|node| node.poll(now));
            // A start bit pulls the other node in at once.
            for _ in 0..2 {
                let level = nodes.iter().all(Node::output);
                if level != bus {
                    bus = level;
                    nodes.iter_mut().for_each(|node| node.edge(now, level));
                }
            }
        }
    }

    #[test]
    fn timing_mismatch() {
        let frame = Frame::new(0x123, &[0, 0xff, 0, 0xff, 0x55, 0, 0, 0]).unwrap();
        let heard = |bit| talk([2_000_000, bit], [Some(frame), None]);
        // 0.4 % off is within what the clock follows, 5 % and double are not.
        for bit in [2_000_000, 2_008_000] {
            assert_eq!(heard(bit), [vec![Event::Sent], vec![Event::Received(frame)]]);
        }
        for bit in [2_100_000, 4_000_000] {
            let [sender, receiver] = heard(bit);
            assert!(!sender.contains(&Event::Sent) && !sender.is_empty());
            assert!(!receiver.contains(&Event::Received(frame)));
        }
    }

    #[test]
    fn formats_and_arbitration() {
        let long = Frame::new(0x1234_5678, &[1, 2, 3]).unwrap();
        let short = Frame::new(0x48d, &[0xff; 8]).unwrap();
        // The first eleven bits are equal; then the short format wins.
        assert_eq!(long.id >> 18, short.id);
        let [first, second] = talk([2_000_000; 2], [Some(long), Some(short)]);
        assert_eq!(first, [Event::LostArbitration, Event::Received(short), Event::Sent]);
        assert_eq!(second, [Event::Sent, Event::Received(long)]);
    }

    #[test]
    fn a_short_pulse_is_no_frame() {
        let mut node = Node::new(2_000_000);
        node.edge(1_000_000, false);
        node.edge(1_100_000, true);
        while node.due() < NEVER {
            let now = node.due();
            node.poll(now);
        }
        assert!(node.take_events().is_empty());
    }

    #[test]
    fn nobody_answers() {
        let mut node = Node::new(2_000_000);
        node.send(0, Frame::new(1, &[]).unwrap());
        while node.take_events().is_empty() {
            let now = node.due();
            node.poll(now);
            let level = node.output();
            if level != node.level {
                node.edge(now, level);
            }
            assert!(now < 1_000_000_000);
        }
        assert_eq!(node.state, State::Flag(0));
    }
}
