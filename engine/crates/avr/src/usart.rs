//! The serial port USART0 (DS 19), bit by bit.

use std::collections::VecDeque;

const NEVER: u64 = u64::MAX;
pub const RECEIVED: u8 = 0x80;
pub const SENT: u8 = 0x40;
pub const EMPTY: u8 = 0x20;
const FRAMING: u8 = 0x10;
const OVERRUN: u8 = 0x08;
const PARITY: u8 = 0x04;

pub struct Usart {
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub rate: u16,
    sent: bool,
    waiting: Option<u16>,
    /// Bits still to go out, the first at the bottom, and how many.
    shift: (u16, u8),
    pub line: bool,
    send_at: u64,
    /// Bits taken so far, with the start bit.
    taking: Option<(u16, u8)>,
    take_at: u64,
    /// Two characters wait at most: DS 19.10.1.
    heard: VecDeque<(u16, u8)>,
    lost: bool,
}

impl Usart {
    pub fn new() -> Usart {
        Usart {
            a: 0,
            b: 0,
            c: 6,
            rate: 0,
            sent: false,
            waiting: None,
            shift: (0, 0),
            line: true,
            send_at: NEVER,
            taking: None,
            take_at: NEVER,
            heard: VecDeque::new(),
            lost: false,
        }
    }

    pub fn sends(&self) -> bool {
        self.b & 8 != 0
    }

    pub fn hears(&self) -> bool {
        self.b & 0x10 != 0
    }

    /// Cycles of one bit: DS table 19-1.
    fn bit(&self) -> u64 {
        (self.rate as u64 + 1) * if self.a & 2 != 0 { 8 } else { 16 }
    }

    fn data_bits(&self) -> u8 {
        match self.c >> 1 & 3 | self.b & 4 {
            7 => 9,
            size => 5 + (size & 3),
        }
    }

    fn parity(&self, data: u16) -> Option<bool> {
        let odd = data.count_ones() & 1 != 0;
        match self.c >> 4 & 3 {
            2 => Some(odd),
            3 => Some(!odd),
            _ => None,
        }
    }

    pub fn status(&self) -> u8 {
        let (_, wrong) = self.heard.front().copied().unwrap_or((0, 0));
        self.a & 3
            | wrong
            | (!self.heard.is_empty() as u8) << 7
            | (self.sent as u8) << 6
            | (self.waiting.is_none() as u8) << 5
    }

    pub fn write_status(&mut self, value: u8) {
        self.a = value & 3;
        self.sent &= value & SENT == 0;
    }

    pub fn write_control(&mut self, value: u8) {
        self.b = value & 0xfd;
        if !self.hears() {
            self.heard.clear();
            (self.taking, self.take_at) = (None, NEVER);
        }
    }

    pub fn sent_seen(&mut self) {
        self.sent = false;
    }

    pub fn control(&self) -> u8 {
        let ninth = self.heard.front().is_some_and(|(data, _)| data >> 8 != 0);
        self.b | (ninth as u8) << 1
    }

    pub fn read(&mut self) -> u8 {
        self.heard.pop_front().map_or(0, |(data, _)| data as u8)
    }

    pub fn write(&mut self, value: u8, ninth: bool, cycle: u64) {
        if !self.sends() {
            return;
        }
        let data = value as u16 | (ninth as u16) << 8;
        if self.shift.1 == 0 {
            self.begin(data, cycle);
        } else if self.waiting.is_none() {
            self.waiting = Some(data);
        }
    }

    fn begin(&mut self, data: u16, cycle: u64) {
        let size = self.data_bits();
        let data = data & ((1 << size) - 1);
        let (mut bits, mut n) = (data << 1, size + 1);
        if let Some(parity) = self.parity(data) {
            bits |= (parity as u16) << n;
            n += 1;
        }
        let stops = 1 + (self.c >> 3 & 1);
        for _ in 0..stops {
            bits |= 1 << n;
            n += 1;
        }
        self.line = false;
        self.shift = (bits >> 1, n);
        self.send_at = cycle + self.bit();
    }

    /// The input fell or rose.
    pub fn input(&mut self, high: bool, cycle: u64) {
        if !high && self.hears() && self.taking.is_none() {
            self.taking = Some((0, 0));
            self.take_at = cycle + self.bit() / 2;
        }
    }

    pub fn due(&self) -> u64 {
        self.send_at.min(self.take_at)
    }

    /// What is due at this cycle; `input` is the level of the line. Whether the output changed.
    pub fn fire(&mut self, cycle: u64, input: bool) -> bool {
        if self.take_at <= cycle {
            self.take(input);
        }
        if self.send_at > cycle {
            return false;
        }
        let was = self.line;
        let (bits, left) = self.shift;
        if left > 1 {
            self.line = bits & 1 != 0;
            self.shift = (bits >> 1, left - 1);
            self.send_at += self.bit();
        } else {
            (self.shift, self.line) = ((0, 0), true);
            let at = std::mem::replace(&mut self.send_at, NEVER);
            match self.waiting.take() {
                Some(data) => self.begin(data, at),
                None => self.sent = true,
            }
        }
        was != self.line
    }

    fn take(&mut self, input: bool) {
        let Some((mut bits, mut n)) = self.taking else { return };
        if n == 0 && input {
            // Too short for a start bit.
            (self.taking, self.take_at) = (None, NEVER);
            return;
        }
        bits |= (input as u16) << n;
        n += 1;
        let size = self.data_bits();
        let parity = self.c & 0x20 != 0;
        if n < size + 2 + parity as u8 {
            self.taking = Some((bits, n));
            self.take_at += self.bit();
            return;
        }
        (self.taking, self.take_at) = (None, NEVER);
        let data = bits >> 1 & ((1 << size) - 1);
        let mut wrong = if input { 0 } else { FRAMING };
        if self
            .parity(data)
            .is_some_and(|wanted| wanted != (bits >> (size + 1) & 1 != 0))
        {
            wrong |= PARITY;
        }
        if self.heard.len() >= 2 {
            self.lost = true;
            return;
        }
        if std::mem::take(&mut self.lost) {
            wrong |= OVERRUN;
        }
        self.heard.push_back((data, wrong));
    }

    pub fn slept(&mut self, cycles: u64) {
        self.send_at = self.send_at.saturating_add(cycles);
        self.take_at = self.take_at.saturating_add(cycles);
    }
}
