//! The two UARTs, PL011. Frames leave bit by bit on the pads, and arriving ones are sampled at
//! this receiver's own rate: a wrong baud rate gives the same errors as on a real wire.

use crate::registers::{id, irq, uart0 as uart};
use crate::soc::{Soc, Source};
use silicon::chip::Severity;
use silicon::time::{Ps, NEVER, SEC};
use std::collections::VecDeque;

// Interrupt bits; the errors of a received byte have theirs from 7 on
const RX: u32 = 1 << 4;
const TX: u32 = 1 << 5;
const RX_TIMEOUT: u32 = 1 << 6;
const OVERRUN: u32 = 1 << 10;

// Bits of the control register
const ENABLE: u32 = 1;
const LOOPBACK: u32 = 1 << 7;
const TX_ENABLE: u32 = 1 << 8;
const RX_ENABLE: u32 = 1 << 9;
const RTS: u32 = 1 << 11;
const RTS_AUTO: u32 = 1 << 14;
const CTS_AUTO: u32 = 1 << 15;

// Bits of the line control register
const BREAK: u32 = 1;
const PARITY: u32 = 1 << 1;
const EVEN: u32 = 1 << 2;
const TWO_STOPS: u32 = 1 << 3;
const QUEUES: u32 = 1 << 4;
const FIXED_PARITY: u32 = 1 << 7;

// Errors next to a received byte
const FRAMING: u32 = 1 << 8;
const WRONG_PARITY: u32 = 1 << 9;
const WAS_BREAK: u32 = 1 << 10;
const LOST_BEFORE: u32 = 1 << 11;

const QUEUE_DEPTH: usize = 32;
/// Bits of silence after which received bytes below the interrupt level are reported.
const TIMEOUT_BITS: u64 = 32;

const SENDERS: [Source; 2] = [Source::Uart0Tx, Source::Uart1Tx];
const RECEIVERS: [Source; 2] = [Source::Uart0Rx, Source::Uart1Rx];

/// What a pad with the UART function carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Tx,
    Rx,
    Cts,
    Rts,
}

/// The UART and signal of a pad, datasheet table 278.
pub fn signal(pad: usize) -> (usize, Signal) {
    let signals = [Signal::Tx, Signal::Rx, Signal::Cts, Signal::Rts];
    ((pad + 4) / 8 % 2, signals[pad % 4])
}

/// Bits on their way: start bit first, with the time the frame began.
#[derive(Clone, Copy)]
struct Frame {
    start: Ps,
    bits: u32,
    /// How many are in it, and how many are done.
    length: u32,
    done: u32,
}

#[derive(Clone)]
pub struct Uart {
    tx: VecDeque<u8>,
    rx: VecDeque<u32>,
    sending: Option<Frame>,
    receiving: Option<Frame>,
    /// Rate divider in 1/64, taken over when the line control register is written.
    divider: u64,
    /// Level of the transmit line.
    line: bool,
    lost: bool,
    timeout: Ps,
}

impl Uart {
    pub fn new() -> Uart {
        Uart {
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            sending: None,
            receiving: None,
            divider: 0,
            line: true,
            lost: false,
            timeout: NEVER,
        }
    }
}

/// Bytes in a queue at which its interrupt comes, by the setting in the level register.
fn level(setting: u32) -> usize {
    [4, 8, 16, 24, 28][(setting & 7).min(4) as usize]
}

impl Soc {
    fn uart_value(&self, n: usize, offset: u32) -> u32 {
        self.value(id::UART0 + n, offset)
    }

    fn uart_on(&self, n: usize, direction: u32) -> bool {
        let wanted = ENABLE | direction;
        self.uart_value(n, uart::UARTCR) & wanted == wanted
    }

    pub fn reset_uart(&mut self, n: usize) {
        self.uart[n] = Uart::new();
        self.uart_settled(n);
    }

    /// The length of a bit, if there is a clock and a divider.
    fn bit_time(&self, n: usize) -> Option<Ps> {
        let (hz, divider) = (self.clocks.peri as u128, self.uart[n].divider as u128);
        (hz != 0 && divider >= 64).then(|| (divider * SEC as u128 / (4 * hz)) as Ps)
    }

    fn uart_depth(&self, n: usize) -> usize {
        if self.uart_value(n, uart::UARTLCR_H) & QUEUES != 0 {
            QUEUE_DEPTH
        } else {
            1
        }
    }

    fn tx_level(&self, n: usize) -> usize {
        match self.uart_depth(n) {
            1 => 0,
            _ => level(self.uart_value(n, uart::UARTIFLS)),
        }
    }

    fn rx_level(&self, n: usize) -> usize {
        match self.uart_depth(n) {
            1 => 1,
            _ => level(self.uart_value(n, uart::UARTIFLS) >> 3),
        }
    }

    fn data_bits(&self, n: usize) -> u32 {
        5 + (self.uart_value(n, uart::UARTLCR_H) >> 5 & 3)
    }

    /// The parity bit for some data, if the line has one.
    fn parity(&self, n: usize, data: u32) -> Option<u32> {
        let line = self.uart_value(n, uart::UARTLCR_H);
        let even = (line & EVEN != 0) as u32;
        (line & PARITY != 0).then(|| match line & FIXED_PARITY {
            0 => data.count_ones() & 1 ^ even ^ 1,
            _ => even ^ 1,
        })
    }

    /// Sets the request bits of the raw interrupt register or takes them back.
    fn uart_raw(&mut self, n: usize, bits: u32, on: bool) {
        let raw = self.uart_value(n, uart::UARTRIS);
        self.set_value(id::UART0 + n, uart::UARTRIS, if on { raw | bits } else { raw & !bits });
    }

    /// Brings interrupt, pads and deadlines in line with the state.
    fn uart_settled(&mut self, n: usize) {
        let status = self.uart_value(n, uart::UARTRIS) & self.uart_value(n, uart::UARTIMSC);
        self.set_line(irq::UART0_IRQ + n as u32, status != 0);

        let breaks = self.uart_on(n, 0) && self.uart_value(n, uart::UARTLCR_H) & BREAK != 0;
        let level = match self.uart[n].sending {
            _ if breaks => false,
            Some(frame) => frame.bits >> frame.done & 1 != 0,
            None => true,
        };
        self.uart[n].line = level;
        self.refresh_uart_pads(n);

        let bit = self.bit_time(n).unwrap_or(NEVER);
        // The next moment at which the line may change; equal bits in between need no attention.
        let send = self.uart[n].sending.map_or(NEVER, |frame| {
            let rest = frame.bits >> frame.done;
            let equal = if rest & 1 != 0 {
                (!rest).trailing_zeros()
            } else {
                rest.trailing_zeros()
            };
            let until = (frame.done + equal).min(frame.length) as u64;
            frame.start.saturating_add(bit.saturating_mul(until))
        });
        self.arm(SENDERS[n], send);

        let sample = self.uart[n].receiving.map_or(NEVER, |frame| {
            frame
                .start
                .saturating_add(bit.saturating_mul(frame.done as u64))
                .saturating_add(bit / 2)
        });
        let raw = self.uart_value(n, uart::UARTRIS);
        let timeout = match self.uart[n].rx.is_empty() || raw & RX_TIMEOUT != 0 {
            true => NEVER,
            false => self.uart[n].timeout,
        };
        self.arm(RECEIVERS[n], sample.min(timeout));
    }

    /// What the pads of a UART are driven to.
    pub fn uart_output(&self, n: usize, signal: Signal) -> (bool, bool) {
        let control = self.uart_value(n, uart::UARTCR);
        match signal {
            Signal::Tx => (self.uart[n].line || control & LOOPBACK != 0, true),
            Signal::Rts if control & RTS_AUTO != 0 => (self.uart[n].rx.len() >= self.rx_level(n), true),
            Signal::Rts => (control & RTS == 0, true),
            Signal::Rx | Signal::Cts => (false, false),
        }
    }

    fn uart_receives(&self, n: usize) -> bool {
        if self.uart_value(n, uart::UARTCR) & LOOPBACK != 0 {
            return self.uart[n].line;
        }
        self.uart_input(n, Signal::Rx, true)
    }

    /// Whether the other side holds this one back.
    fn held_back(&self, n: usize) -> bool {
        self.uart_value(n, uart::UARTCR) & CTS_AUTO != 0 && self.uart_input(n, Signal::Cts, false)
    }

    fn send_next(&mut self, n: usize) {
        let line = self.uart_value(n, uart::UARTLCR_H);
        let ready = self.uart_on(n, TX_ENABLE) && line & BREAK == 0 && !self.held_back(n);
        if self.uart[n].sending.is_some() || !ready || self.uart[n].tx.is_empty() {
            return;
        }
        if self.bit_time(n).is_none() {
            self.note(Severity::Warning, "uart-no-clock", n as u32, || {
                format!("UART{n} has data to send but no clock: clk_peri or its divider is 0")
            });
            return;
        }
        let Some(byte) = self.uart[n].tx.pop_front() else {
            return;
        };
        let (left, level) = (self.uart[n].tx.len(), self.tx_level(n));
        if left == level || self.uart_depth(n) == 1 {
            self.uart_raw(n, TX, true);
        }
        let data_bits = self.data_bits(n);
        let data = byte as u32 & ((1 << data_bits) - 1);
        let (mut bits, mut length) = (data << 1, 1 + data_bits);
        if let Some(parity) = self.parity(n, data) {
            bits |= parity << length;
            length += 1;
        }
        let stops = if line & TWO_STOPS != 0 { 2 } else { 1 };
        // The line stays high after the last stop bit.
        bits |= !0 << length;
        self.uart[n].sending = Some(Frame {
            start: self.time(),
            bits,
            length: length + stops,
            done: 0,
        });
    }

    pub fn uart_send_due(&mut self, n: usize) {
        let (now, bit) = (self.time(), self.bit_time(n).unwrap_or(NEVER));
        if let Some(frame) = &mut self.uart[n].sending {
            frame.done = ((now - frame.start) / bit) as u32;
            if frame.done >= frame.length {
                self.uart[n].sending = None;
                self.send_next(n);
            }
        }
        self.uart_settled(n);
        self.uart_loops_back(n);
    }

    fn uart_loops_back(&mut self, n: usize) {
        if self.uart_value(n, uart::UARTCR) & LOOPBACK != 0 {
            self.uart_input_changed(n);
        }
    }

    /// The level of an input pad may have changed.
    pub fn uart_input_changed(&mut self, n: usize) {
        let idle = self.uart[n].receiving.is_none();
        if idle && self.uart_on(n, RX_ENABLE) && !self.uart_receives(n) {
            // Start, data, parity and one stop bit.
            let length = 2 + self.data_bits(n) + self.parity(n, 0).is_some() as u32;
            self.uart[n].receiving = Some(Frame {
                start: self.time(),
                bits: 0,
                length,
                done: 0,
            });
        }
        self.send_next(n);
        self.uart_settled(n);
    }

    pub fn uart_receive_due(&mut self, n: usize) {
        let (now, bit, level) = (self.time(), self.bit_time(n).unwrap_or(NEVER), self.uart_receives(n));
        if let Some(mut frame) = self.uart[n].receiving {
            if now
                >= frame.start
                    + bit
                        .saturating_mul(frame.done as u64)
                        .saturating_add(bit / 2)
                        .min(NEVER - frame.start)
            {
                frame.bits |= (level as u32) << frame.done;
                frame.done += 1;
                self.uart[n].receiving = Some(frame);
                // A line that is high again in the middle of the start bit had only a glitch.
                if frame.bits & 1 != 0 || frame.done == frame.length {
                    self.uart[n].receiving = None;
                }
                if frame.done == frame.length {
                    self.accept(n, frame);
                }
            }
        }
        if !self.uart[n].rx.is_empty() && self.uart[n].timeout <= now {
            self.uart[n].timeout = NEVER;
            self.uart_raw(n, RX_TIMEOUT, true);
        }
        self.uart_settled(n);
    }

    fn accept(&mut self, n: usize, frame: Frame) {
        let data = frame.bits >> 1 & ((1 << self.data_bits(n)) - 1);
        let mut word = data;
        if frame.bits >> (frame.length - 1) & 1 == 0 {
            word |= FRAMING | if frame.bits == 0 { WAS_BREAK } else { 0 };
        }
        let parity = frame.bits >> (1 + self.data_bits(n)) & 1;
        if self.parity(n, data).is_some_and(|right| right != parity) {
            word |= WRONG_PARITY;
        }
        if self.uart[n].rx.len() >= self.uart_depth(n) {
            self.uart[n].lost = true;
            self.uart_raw(n, OVERRUN, true);
            self.note(Severity::Warning, "uart-overrun", n as u32, || {
                format!("UART{n} received a byte while its queue was full: the byte is lost")
            });
        } else {
            self.uart[n].rx.push_back(word);
        }
        self.uart_raw(n, word >> 8 << 7, true);
        if self.uart[n].rx.len() >= self.rx_level(n) {
            self.uart_raw(n, RX, true);
        }
        self.restart_timeout(n);
    }

    /// The cycle in which a request to the DMA is there: transmitter and receiver of both UARTs.
    pub fn uart_requests(&self, which: u32) -> u64 {
        let (n, receives) = (which as usize / 2, !which.is_multiple_of(2));
        let enabled = self.uart_value(n, uart::UARTDMACR) >> (!receives as u32) & 1 != 0 && self.uart_on(n, 0);
        let there = match receives {
            true => !self.uart[n].rx.is_empty(),
            false => self.uart[n].tx.len() < self.uart_depth(n),
        };
        if enabled && there {
            0
        } else {
            u64::MAX
        }
    }

    fn restart_timeout(&mut self, n: usize) {
        self.uart[n].timeout = self.bit_time(n).map_or(NEVER, |bit| self.time() + TIMEOUT_BITS * bit);
    }

    pub fn read_uart(&mut self, block: usize, offset: u32) -> Option<u32> {
        let n = block - id::UART0;
        Some(match offset {
            uart::UARTDR => {
                let mut word = self.uart[n].rx.pop_front().unwrap_or(0);
                if std::mem::take(&mut self.uart[n].lost) {
                    word |= LOST_BEFORE;
                }
                self.set_value(block, uart::UARTRSR, word >> 8);
                let left = self.uart[n].rx.len();
                self.uart_raw(n, RX, left >= self.rx_level(n));
                if left == 0 {
                    self.uart_raw(n, RX_TIMEOUT, false);
                }
                self.restart_timeout(n);
                self.uart_settled(n);
                word
            }
            uart::UARTFR => {
                let (state, depth) = (&self.uart[n], self.uart_depth(n));
                let busy = state.sending.is_some() || !state.tx.is_empty() && self.uart_on(n, 0);
                (!self.uart_input(n, Signal::Cts, false)) as u32
                    | (busy as u32) << 3
                    | (state.rx.is_empty() as u32) << 4
                    | ((state.tx.len() >= depth) as u32) << 5
                    | ((state.rx.len() >= depth) as u32) << 6
                    | (state.tx.is_empty() as u32) << 7
            }
            uart::UARTMIS => self.uart_value(n, uart::UARTRIS) & self.uart_value(n, uart::UARTIMSC),
            _ => return None,
        })
    }

    pub fn write_uart(&mut self, block: usize, offset: u32, value: u32) {
        let n = block - id::UART0;
        match offset {
            uart::UARTDR => {
                if self.uart[n].tx.len() >= self.uart_depth(n) {
                    self.note(Severity::Warning, "uart-overflow", n as u32, || {
                        format!("UART{n} was given a byte while its queue was full: the byte is lost")
                    });
                } else {
                    self.uart[n].tx.push_back(value as u8);
                }
                if self.uart[n].tx.len() > self.tx_level(n) {
                    self.uart_raw(n, TX, false);
                }
            }
            uart::UARTRSR => self.uart[n].lost = false,
            uart::UARTLCR_H => {
                let (whole, part) = (self.uart_value(n, uart::UARTIBRD), self.uart_value(n, uart::UARTFBRD));
                self.uart[n].divider = (whole as u64) << 6 | part as u64;
                self.uart[n].tx.truncate(self.uart_depth(n));
                self.uart[n].rx.truncate(self.uart_depth(n));
            }
            uart::UARTCR => {
                if !self.uart_on(n, RX_ENABLE) {
                    self.uart[n].receiving = None;
                }
                if value & 2 != 0 {
                    self.note(Severity::Note, "unmodelled-mode", block as u32, || {
                        "the infrared mode of the UART is not simulated".into()
                    });
                }
            }
            uart::UARTICR => {
                self.uart_raw(n, value, false);
                if value & OVERRUN != 0 {
                    self.uart[n].lost = false;
                }
            }
            _ => {}
        }
        self.send_next(n);
        self.uart_settled(n);
        self.uart_loops_back(n);
    }
}
