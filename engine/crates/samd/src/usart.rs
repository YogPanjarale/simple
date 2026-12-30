//! SERCOM as USART (DS 26), bit by bit on the pins.

use crate::clocks::Rate;
use crate::sercom::{base, Sercom, DONE, EMPTY, RECEIVED, START};
use crate::soc::{due, Soc};
use silicon::time::Ps;

const PARITY_ERROR: u32 = 1;
const FRAME_ERROR: u32 = 2;

/// A character on its way out and one on its way in.
pub struct Line {
    /// Bits of the frame from the start bit on, how many, and how many are out.
    frame: u32,
    length: u32,
    sent: u32,
    from: Ps,
    rate: Rate,
    high: bool,
    /// The one coming in: what has been read, and which bit is next.
    seen: u32,
    next: Option<u32>,
    since: Ps,
    clock: Rate,
}

impl Default for Line {
    fn default() -> Line {
        Line {
            frame: 0,
            length: 0,
            sent: 0,
            from: 0,
            rate: Rate::default(),
            high: true,
            seen: 0,
            next: None,
            since: 0,
            clock: Rate::default(),
        }
    }
}

impl Line {
    pub fn later(&mut self, gone: Ps) {
        self.from += gone;
        self.since += gone;
    }
}

impl Sercom {
    /// TX is on pad 0 or 2: DS 26.8.1.
    fn tx(&self) -> usize {
        if self.a >> 16 & 3 == 1 {
            2
        } else {
            0
        }
    }

    fn rx(&self) -> usize {
        (self.a >> 20 & 3) as usize
    }

    pub fn usart_output(&self, pad: usize) -> Option<bool> {
        if self.b & 1 << 16 != 0 && pad == self.tx() {
            return Some(self.line.high);
        }
        // RTS says whether there is room.
        (self.a >> 16 & 3 == 2 && pad == 2).then(|| !self.receiver() || self.buffer.len() >= 2)
    }

    fn parity(&self) -> bool {
        self.a >> 24 & 15 == 1
    }

    /// Bits of a frame: start, character, parity, stop.
    fn frame_length(&self) -> u32 {
        2 + self.bits() + self.parity() as u32 + (self.b >> 6 & 1)
    }

    /// Baud rate: DS table 25-2.
    fn bit_rate(&self, clock: Rate) -> Rate {
        let baud = self.baud as u64 & 0xffff;
        let samples = [16, 16, 8, 8, 3, 3, 3, 3][(self.a >> 13 & 7) as usize];
        if matches!(self.a >> 13 & 7, 1 | 3) {
            let eighths = (8 * (baud & 0x1fff) + (baud >> 13)).max(1);
            return Rate {
                hz: clock.hz * 8,
                div: clock.div * samples * eighths,
            };
        }
        Rate {
            hz: clock.hz * (65_536 - baud),
            div: clock.div * samples * 65_536,
        }
    }

    fn odd(value: u32) -> bool {
        !value.count_ones().is_multiple_of(2)
    }
}

impl Soc {
    pub fn usart_load(&mut self, n: usize) {
        let clock = self.serial_rate(n);
        let clear = self.sercom[n].a >> 16 & 3 != 2 || !self.sercom_level(n, 3, false);
        let sercom = &mut self.sercom[n];
        if sercom.a >> 2 & 7 == 0 || sercom.a & 1 << 28 != 0 {
            return self.unmodelled(base(n), "USART with a clock line or a clock from outside");
        }
        if sercom.line.length != 0 || sercom.b & 1 << 16 == 0 || !clock.on() || !clear {
            return;
        }
        let Some(value) = sercom.waiting.take() else { return };
        let bits = sercom.bits();
        let value = sercom.ordered(value & ((1 << bits) - 1), sercom.a & 1 << 30 == 0);
        let mut frame = value << 1;
        let mut stop = 1 + bits;
        if sercom.parity() {
            let odd = sercom.b >> 13 & 1 != 0;
            frame |= ((Sercom::odd(value) != odd) as u32) << stop;
            stop += 1;
        }
        frame |= 3 << stop;
        let rate = sercom.bit_rate(clock);
        let length = sercom.frame_length();
        let line = &mut sercom.line;
        (line.frame, line.sent, line.from, line.rate) = (frame, 0, self.now, rate);
        line.length = length;
        sercom.flags |= EMPTY;
        self.serial_irq(n);
        self.usart_bit(n);
    }

    /// The next bit goes out.
    pub fn usart_bit(&mut self, n: usize) {
        let line = &mut self.sercom[n].line;
        if line.sent == line.length {
            line.length = 0;
            self.usart_load(n);
            let sercom = &mut self.sercom[n];
            if sercom.line.length == 0 {
                sercom.flags |= DONE;
                self.serial_irq(n);
            }
            return;
        }
        line.high = line.frame >> line.sent & 1 != 0;
        line.sent += 1;
        let next = line.from + line.rate.len(line.sent as u64);
        self.arm(due::SERIAL + n, next);
        self.sercom_drive(n);
    }

    pub fn usart_input(&mut self, n: usize, pad: usize, high: bool) {
        let clock = self.serial_rate(n);
        let now = self.now;
        let sercom = &mut self.sercom[n];
        if pad == 3 && sercom.a >> 16 & 3 == 2 {
            sercom.flags |= 0x10;
            self.serial_irq(n);
            return self.usart_load(n);
        }
        if pad != sercom.rx() || high || !sercom.receiver() || sercom.line.next.is_some() || !clock.on() {
            return;
        }
        sercom.flags |= (sercom.b >> 9 & 1) * START;
        let rate = sercom.bit_rate(clock);
        let line = &mut sercom.line;
        (line.seen, line.next, line.since, line.clock) = (0, Some(0), now, rate);
        let half = rate.len(1) / 2;
        self.arm(due::RECEIVE + n, now + half);
        self.serial_irq(n);
    }

    /// The middle of a bit.
    pub fn usart_sample(&mut self, n: usize) {
        let high = self.sercom_level(n, self.sercom[n].rx(), true);
        let sercom = &mut self.sercom[n];
        let Some(i) = sercom.line.next else { return };
        let bits = sercom.bits();
        let last = 1 + bits + sercom.parity() as u32;
        let line = &mut sercom.line;
        line.seen |= (high as u32) << i;
        if i == 0 && high {
            // Too short for a start bit.
            line.next = None;
            return;
        }
        if i < last {
            line.next = Some(i + 1);
            let at = line.since + line.clock.len(2 * i as u64 + 3) / 2;
            return self.arm(due::RECEIVE + n, at);
        }
        line.next = None;
        let seen = line.seen;
        let value = seen >> 1 & ((1 << bits) - 1);
        let mut errors = (!high) as u32 * FRAME_ERROR;
        if sercom.parity() && (Sercom::odd(value) != (seen >> (bits + 1) & 1 != 0)) != (sercom.b >> 13 & 1 != 0) {
            errors |= PARITY_ERROR;
        }
        let value = sercom.ordered(value, sercom.a & 1 << 30 == 0);
        if sercom.receiver() {
            self.serial_received(n, value, errors);
        } else {
            sercom.flags &= !RECEIVED;
        }
    }
}
