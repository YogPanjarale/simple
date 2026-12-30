//! The six serial blocks (SERCOM, DS 25): registers that all modes share. What happens on the
//! pins is in `usart`, `spi` and `i2c`.

use crate::clocks::{channel, Rate};
use crate::i2c::Wire;
use crate::port::signal;
use crate::soc::{due, irq, Lanes, Soc};
use crate::spi::Shift;
use crate::usart::Line;
use std::collections::VecDeque;

pub const SERCOMS: usize = 6;
pub const RESET: u32 = 1;
pub const ENABLE: u32 = 2;

/// Interrupt flags of USART and SPI: DS 26.8.6 and 27.8.6.
pub const EMPTY: u32 = 1;
pub const DONE: u32 = 2;
pub const RECEIVED: u32 = 4;
pub const START: u32 = 8;
pub const SELECTED: u32 = 8;
pub const ERROR: u32 = 0x80;
/// Status: the receive buffer ran over.
pub const OVERRUN: u32 = 4;

/// What a block is set to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Off,
    Usart,
    SpiSlave,
    SpiMaster,
    I2cSlave,
    I2cMaster,
}

#[derive(Default)]
pub struct Sercom {
    pub a: u32,
    pub b: u32,
    pub baud: u32,
    pub inten: u32,
    pub flags: u32,
    pub status: u32,
    pub address: u32,
    debug: u32,
    /// The clock was off when the block had to synchronise.
    stuck: bool,
    /// Written, but not yet in the shift register.
    pub waiting: Option<u32>,
    /// Received and not yet read, with the errors of each.
    pub buffer: VecDeque<(u32, u32)>,
    pub line: Line,
    pub shift: Shift,
    pub wire: Wire,
}

impl Sercom {
    pub fn mode(&self) -> Mode {
        if self.a & ENABLE == 0 {
            return Mode::Off;
        }
        match self.a >> 2 & 7 {
            0 | 1 => Mode::Usart,
            2 => Mode::SpiSlave,
            3 => Mode::SpiMaster,
            4 => Mode::I2cSlave,
            5 => Mode::I2cMaster,
            _ => Mode::Off,
        }
    }

    fn is_i2c(&self) -> bool {
        self.a >> 2 & 7 >= 4
    }

    /// Bits in a character: DS 26.8.2.
    pub fn bits(&self) -> u32 {
        match self.b & 7 {
            1 => 9,
            size @ 5..=7 => size,
            _ => 8,
        }
    }

    /// Turns a character around where the most significant bit goes first.
    pub fn ordered(&self, value: u32, msb_first: bool) -> u32 {
        if msb_first {
            value.reverse_bits() >> (32 - self.bits())
        } else {
            value
        }
    }

    pub fn receiver(&self) -> bool {
        self.b & 1 << 17 != 0
    }
}

pub fn base(n: usize) -> u32 {
    0x4200_0800 + 0x400 * n as u32
}

impl Soc {
    pub fn serial_rate(&self, n: usize) -> Rate {
        self.rate(channel::SERCOM + n)
    }

    pub fn sercom_level(&self, n: usize, pad: usize, idle: bool) -> bool {
        self.port.input(signal::SERCOM + (4 * n + pad) as u8, idle)
    }

    pub fn sercom_drive(&mut self, n: usize) {
        for pad in 0..4 {
            self.drive(signal::SERCOM + (4 * n + pad) as u8);
        }
    }

    pub fn sercom_output(&self, n: usize, pad: usize) -> Option<bool> {
        let sercom = &self.sercom[n];
        match sercom.mode() {
            Mode::Off => None,
            Mode::Usart => sercom.usart_output(pad),
            Mode::SpiMaster | Mode::SpiSlave => sercom.spi_output(pad),
            Mode::I2cMaster | Mode::I2cSlave => sercom.wire_output(pad),
        }
    }

    /// A level on a pad changed.
    pub fn sercom_input(&mut self, n: usize, pad: usize, high: bool) {
        match self.sercom[n].mode() {
            Mode::Usart => self.usart_input(n, pad, high),
            Mode::SpiSlave => self.slave_input(n, pad, high),
            Mode::I2cMaster => self.wire_input(n, pad, high),
            Mode::I2cSlave => self.target_input(n, pad, high),
            _ => {}
        }
    }

    pub fn serial_due(&mut self, n: usize) {
        match self.sercom[n].mode() {
            Mode::Usart => self.usart_bit(n),
            Mode::SpiMaster => self.master_edge(n),
            Mode::I2cMaster => self.wire_step(n),
            _ => {}
        }
    }

    pub fn receive_due(&mut self, n: usize) {
        self.usart_sample(n);
    }

    pub fn serial_irq(&mut self, n: usize) {
        let sercom = &self.sercom[n];
        let on = sercom.flags & sercom.inten != 0;
        self.interrupt(irq::SERCOM + n, on);
        self.dma_poll();
    }

    /// DMA triggers: a character came, or the next one can be written.
    pub fn serial_request(&self, n: usize, transmit: bool) -> bool {
        let sercom = &self.sercom[n];
        match sercom.mode() {
            Mode::Off => false,
            Mode::I2cMaster => sercom.flags & if transmit { 1 } else { 2 } != 0 && sercom.wire.reads() != transmit,
            Mode::I2cSlave => sercom.flags & 4 != 0 && (sercom.status & 8 != 0) == transmit,
            _ => sercom.flags & if transmit { EMPTY } else { RECEIVED } != 0,
        }
    }

    /// A character arrived.
    pub fn serial_received(&mut self, n: usize, value: u32, errors: u32) {
        let sercom = &mut self.sercom[n];
        if sercom.buffer.len() >= 2 {
            sercom.status |= OVERRUN;
            sercom.flags |= ERROR;
        } else {
            sercom.buffer.push_back((value, errors));
            sercom.status |= errors;
            sercom.flags |= RECEIVED;
            if errors != 0 {
                sercom.flags |= ERROR;
            }
        }
        self.serial_irq(n);
    }

    pub fn sercom_read(&mut self, n: usize, o: u32, m: u32) -> u32 {
        let sercom = &mut self.sercom[n];
        match o {
            0x00 => sercom.a,
            0x04 => sercom.b,
            0x0c => sercom.baud,
            0x14 => sercom.inten | sercom.inten << 16,
            0x18 => sercom.flags | self.sercom_status(n) << 16,
            0x1c => {
                if sercom.stuck && !self.serial_rate(n).on() {
                    3
                } else {
                    0
                }
            }
            0x24 => sercom.address,
            0x28 if m & 0xffff == 0 => 0,
            0x28 => match sercom.mode() {
                Mode::I2cMaster => self.wire_data(n),
                Mode::I2cSlave => self.target_data(n),
                _ => {
                    let value = sercom.buffer.pop_front().map_or(0, |(value, _)| value);
                    if sercom.buffer.is_empty() {
                        sercom.flags &= !RECEIVED;
                    }
                    self.serial_irq(n);
                    value
                }
            },
            0x30 => sercom.debug,
            _ => 0,
        }
    }

    fn sercom_status(&self, n: usize) -> u32 {
        let sercom = &self.sercom[n];
        match sercom.mode() {
            Mode::I2cMaster | Mode::I2cSlave => sercom.status | sercom.wire.status(),
            // CTS as it is now.
            Mode::Usart if sercom.a >> 16 & 3 == 2 => sercom.status | (self.sercom_level(n, 3, false) as u32) << 3,
            _ => sercom.status,
        }
    }

    pub fn sercom_write(&mut self, n: usize, o: u32, w: Lanes) {
        let on = self.sercom[n].a & ENABLE != 0;
        let clocked = self.serial_rate(n).on();
        let sercom = &mut self.sercom[n];
        match o {
            0x00 => {
                let v = w.over(sercom.a);
                // A reset or a stop is done without the clock too: Arduino's SPI library relies on it.
                if v & (RESET | ENABLE) == ENABLE && !on {
                    sercom.stuck = !clocked;
                    if !clocked {
                        self.clockless(base(n), channel::SERCOM + n);
                    }
                }
                let sercom = &mut self.sercom[n];
                if v & RESET != 0 {
                    *sercom = Sercom::default();
                    self.serial_stop(n);
                } else if on && v & ENABLE != 0 {
                    if v != sercom.a {
                        self.locked(base(n));
                    }
                } else {
                    sercom.a = v;
                    self.serial_switched(n, v & ENABLE != 0);
                }
                self.sercom_drive(n);
            }
            0x04 => {
                // Receiver, transmitter and the I2C commands work while the block is on.
                let live = if sercom.is_i2c() { 0x0007_0000 } else { 0x0003_0000 };
                let v = w.over(sercom.b);
                if on && (v ^ sercom.b) & !live & !0x0004_0000 != 0 {
                    self.locked(base(n) + 4);
                }
                let sercom = &mut self.sercom[n];
                let old = sercom.b;
                sercom.b = if on { old & !live | v & live } else { v };
                match sercom.mode() {
                    Mode::I2cMaster => self.wire_command(n),
                    Mode::I2cSlave => self.target_command(n),
                    Mode::Usart | Mode::SpiMaster | Mode::SpiSlave => {
                        if !sercom.receiver() {
                            sercom.buffer.clear();
                            sercom.flags &= !RECEIVED;
                        }
                        self.serial_enabled(n, old);
                    }
                    Mode::Off => {}
                }
            }
            0x0c => {
                if on && sercom.a >> 2 & 7 != 1 {
                    self.locked(base(n) + 0x0c);
                } else {
                    sercom.baud = w.over(sercom.baud);
                }
            }
            0x14 => {
                sercom.inten &= !w.byte(0).unwrap_or(0);
                sercom.inten |= w.byte(2).unwrap_or(0);
                self.serial_irq(n);
            }
            0x18 => {
                if let Some(v) = w.byte(0) {
                    // DATA clears these two, not a write here.
                    let kept = if sercom.is_i2c() { 0 } else { EMPTY | RECEIVED };
                    sercom.flags &= !(v & !kept);
                }
                if let Some(v) = w.half(1, 0) {
                    if sercom.mode() == Mode::I2cMaster {
                        self.wire_status(n, v);
                    } else {
                        sercom.status &= !v;
                    }
                }
                self.serial_irq(n);
            }
            0x24 => {
                sercom.address = w.over(sercom.address);
                if sercom.mode() == Mode::I2cMaster {
                    self.wire_address(n);
                }
            }
            0x28 => {
                let value = w.v & 0x1ff;
                match sercom.mode() {
                    Mode::I2cMaster => self.wire_send(n, value),
                    Mode::I2cSlave => {
                        sercom.waiting = Some(value & 0xff);
                        self.target_loaded(n);
                    }
                    Mode::Off => {}
                    _ => {
                        sercom.waiting = Some(value);
                        sercom.flags &= !(EMPTY | DONE);
                        self.serial_loaded(n);
                        self.serial_irq(n);
                    }
                }
            }
            0x30 => sercom.debug = w.v & 1,
            _ => {}
        }
    }

    fn serial_stop(&mut self, n: usize) {
        self.disarm(due::SERIAL + n);
        self.disarm(due::RECEIVE + n);
        self.serial_irq(n);
    }

    /// The block was switched on or off.
    fn serial_switched(&mut self, n: usize, on: bool) {
        let sercom = &mut self.sercom[n];
        sercom.waiting = None;
        sercom.buffer.clear();
        sercom.line = Line::default();
        sercom.shift = Shift::default();
        sercom.wire = Wire::default();
        sercom.flags = 0;
        if !on {
            return self.serial_stop(n);
        }
        match sercom.mode() {
            Mode::Usart if sercom.b & 1 << 16 != 0 => sercom.flags = EMPTY,
            Mode::SpiMaster => {
                sercom.flags = EMPTY;
                sercom.shift.idle(sercom.a);
            }
            Mode::SpiSlave => {
                sercom.flags = EMPTY;
                self.slave_start(n);
            }
            Mode::I2cMaster | Mode::I2cSlave => self.wire_start(n),
            _ => {}
        }
        self.serial_irq(n);
    }

    fn serial_enabled(&mut self, n: usize, old: u32) {
        let sercom = &mut self.sercom[n];
        if sercom.mode() == Mode::Usart {
            let (was, is) = (old >> 16 & 1, sercom.b >> 16 & 1);
            if was != is {
                sercom.flags = sercom.flags & !EMPTY | (is * EMPTY);
                self.sercom_drive(n);
            }
        }
        self.serial_irq(n);
    }

    fn serial_loaded(&mut self, n: usize) {
        match self.sercom[n].mode() {
            Mode::Usart => self.usart_load(n),
            Mode::SpiMaster => self.master_load(n),
            Mode::SpiSlave => self.slave_load(n),
            _ => {}
        }
    }
}
