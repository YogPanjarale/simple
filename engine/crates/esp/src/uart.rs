//! The UARTs: two, or three on the S3 and the ESP32. Frames leave bit by bit on their signals, and arriving ones are sampled at this
//! receiver's own rate: a wrong baud rate gives the same errors as on a real wire.

use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{ticks, Model, Source, Sys};
use silicon::time::{Ps, NEVER, SEC};
use std::collections::VecDeque;

const DEPTH: usize = 128;

// Interrupt bits, the same on every chip
const RX_FULL: u32 = 1 << 0;
const TX_EMPTY: u32 = 1 << 1;
const PARITY: u32 = 1 << 2;
const FRAME: u32 = 1 << 3;
const RX_OVERFLOW: u32 = 1 << 4;
const CTS_CHANGED: u32 = 1 << 6;
const BREAK: u32 = 1 << 7;
const RX_TIMEOUT: u32 = 1 << 8;
const TX_BREAK_DONE: u32 = 1 << 12;
const TX_BREAK_IDLE: u32 = 1 << 13;
const TX_DONE: u32 = 1 << 14;
const AT_COMMAND: u32 = 1 << 18;

/// Offsets of the registers of the baud rate detector.
struct Detector {
    enable: Field,
    low: u32,
    high: u32,
    edges: u32,
    rising: u32,
    falling: u32,
}

const DETECTOR_C3: Detector = Detector {
    enable: Field(27, 1),
    low: 0x28,
    high: 0x2c,
    edges: 0x30,
    rising: 0x70,
    falling: 0x74,
};
const DETECTOR_C6: Detector = Detector {
    enable: Field(19, 1),
    low: 0x7c,
    high: 0x80,
    edges: 0x84,
    rising: 0x74,
    falling: 0x78,
};

/// What the detector has seen of the receive line since it was switched on.
#[derive(Clone, Copy, Default)]
struct Pulses {
    /// The last falling and rising edge.
    last: [Option<Ps>; 2],
    edges: u32,
}

/// The settings, which are in different places on the chips.
#[derive(Clone, Copy, Default)]
struct Config {
    /// Odd parity, if there is a parity bit.
    parity: Option<bool>,
    bits: u32,
    /// Stop bits in half bits.
    stop: u32,
    breaks: bool,
    break_bits: u32,
    loopback: bool,
    full: u32,
    empty: u32,
    /// Bits of silence before the timeout.
    timeout: Option<u32>,
    tx_inverted: bool,
    rx_inverted: bool,
    tx_flow: bool,
    rx_flow: Option<u32>,
    rts: bool,
    rts_inverted: bool,
}

/// Signals of the GPIO matrix.
#[derive(Clone, Copy)]
struct Signals {
    tx: u8,
    rx: u8,
    cts: u8,
    rts: u8,
}

/// The S3 has other numbers than the C3 and the C6.
const SIGNALS_S3: [Signals; 3] = [
    Signals {
        tx: s3::U0TXD_OUT_IDX,
        rx: s3::U0RXD_IN_IDX,
        cts: s3::U0CTS_IN_IDX,
        rts: s3::U0RTS_OUT_IDX,
    },
    Signals {
        tx: s3::U1TXD_OUT_IDX,
        rx: s3::U1RXD_IN_IDX,
        cts: s3::U1CTS_IN_IDX,
        rts: s3::U1RTS_OUT_IDX,
    },
    Signals {
        tx: s3::U2TXD_OUT_IDX,
        rx: s3::U2RXD_IN_IDX,
        cts: s3::U2CTS_IN_IDX,
        rts: s3::U2RTS_OUT_IDX,
    },
];
const SIGNALS: [Signals; 2] = [
    Signals {
        tx: U0TXD_OUT_IDX,
        rx: U0RXD_IN_IDX,
        cts: U0CTS_IN_IDX,
        rts: U0RTS_OUT_IDX,
    },
    Signals {
        tx: U1TXD_OUT_IDX,
        rx: U1RXD_IN_IDX,
        cts: U1CTS_IN_IDX,
        rts: U1RTS_OUT_IDX,
    },
];

const SIGNALS_ESP32: [Signals; 3] = [
    Signals {
        tx: esp32::U0TXD_OUT_IDX,
        rx: esp32::U0RXD_IN_IDX,
        cts: esp32::U0CTS_IN_IDX,
        rts: esp32::U0RTS_OUT_IDX,
    },
    Signals {
        tx: esp32::U1TXD_OUT_IDX,
        rx: esp32::U1RXD_IN_IDX,
        cts: esp32::U1CTS_IN_IDX,
        rts: esp32::U1RTS_OUT_IDX,
    },
    Signals {
        tx: esp32::U2TXD_OUT_IDX,
        rx: esp32::U2RXD_IN_IDX,
        cts: esp32::U2CTS_IN_IDX,
        rts: esp32::U2RTS_OUT_IDX,
    },
];

/// Bits on their way, start bit first. A frame keeps the bit time it began with.
#[derive(Clone, Copy)]
struct Frame {
    start: Ps,
    bit: Ps,
    bits: u64,
    done: u32,
    end: Ps,
}

pub struct Uart {
    n: usize,
    r: Regs,
    irq: u8,
    signals: Signals,
    raw: u32,
    tx: VecDeque<u8>,
    rx: VecDeque<u8>,
    sending: Option<Frame>,
    /// What is being sent is a break.
    breaking: bool,
    receiving: Option<Frame>,
    /// Level of the transmit line before its inversion.
    line: bool,
    config: Config,
    bit: Ps,
    pulses: Pulses,
    /// Equal characters in a row, for the AT command interrupt.
    repeated: u32,
    /// Rising edges of the receive line since a light sleep began.
    edges_asleep: Option<u32>,
    /// ESP32: place of the first received byte in the memory of the FIFO.
    head: u32,
}

impl Uart {
    pub fn new(s: &Sys, n: usize) -> Uart {
        let (irq, signals) = match s.model {
            Model::C3 => ([c3::ETS_UART0_INTR_SOURCE, c3::ETS_UART1_INTR_SOURCE][n], SIGNALS[n]),
            Model::C6 => ([c6::ETS_UART0_INTR_SOURCE, c6::ETS_UART1_INTR_SOURCE][n], SIGNALS[n]),
            Model::S3 => {
                let sources = [
                    s3::ETS_UART0_INTR_SOURCE,
                    s3::ETS_UART1_INTR_SOURCE,
                    s3::ETS_UART2_INTR_SOURCE,
                ];
                (sources[n], SIGNALS_S3[n])
            }
            Model::Esp32 => {
                let sources = [
                    esp32::ETS_UART0_INTR_SOURCE,
                    esp32::ETS_UART1_INTR_SOURCE,
                    esp32::ETS_UART2_INTR_SOURCE,
                ];
                (sources[n], SIGNALS_ESP32[n])
            }
        };
        let mut uart = Uart {
            n,
            r: Regs::new(s.table, "UART", 0x100),
            irq,
            signals,
            raw: TX_EMPTY,
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            sending: None,
            breaking: false,
            receiving: None,
            line: true,
            config: Config::default(),
            bit: 0,
            pulses: Pulses::default(),
            repeated: 0,
            edges_asleep: None,
            head: 0,
        };
        uart.configure(s);
        uart
    }

    pub fn reset(&mut self, s: &mut Sys, p: &mut Pins) {
        *self = Uart::new(s, self.n);
        for source in [Source::Uart0Tx, Source::Uart0Rx, Source::Uart0Tout] {
            s.cancel(source.plus(self.n));
        }
        s.set_irq(self.irq, false);
        p.set(s, self.signals.tx, true);
    }

    pub fn configure(&mut self, s: &Sys) {
        let r = &self.r;
        let some = |on: bool, value: u32| on.then_some(value);
        self.config = match s.model {
            Model::Esp32 => {
                let (c0, c1) = (r[esp32::UART_CONF0_REG], r[esp32::UART_CONF1_REG]);
                Config {
                    parity: esp32::UART_PARITY_EN.on(c0).then(|| esp32::UART_PARITY.on(c0)),
                    bits: 5 + esp32::UART_BIT_NUM.get(c0),
                    stop: [2, 2, 3, 4][esp32::UART_STOP_BIT_NUM.get(c0) as usize],
                    breaks: esp32::UART_TXD_BRK.on(c0),
                    break_bits: esp32::UART_TX_BRK_NUM.get(r[esp32::UART_IDLE_CONF_REG]),
                    loopback: esp32::UART_LOOPBACK.on(c0),
                    full: esp32::UART_RXFIFO_FULL_THRHD.get(c1),
                    empty: esp32::UART_TXFIFO_EMPTY_THRHD.get(c1),
                    // In units of eight bits.
                    timeout: some(esp32::UART_RX_TOUT_EN.on(c1), 8 * esp32::UART_RX_TOUT_THRHD.get(c1)),
                    tx_inverted: esp32::UART_TXD_INV.on(c0),
                    rx_inverted: esp32::UART_RXD_INV.on(c0),
                    tx_flow: esp32::UART_TX_FLOW_EN.on(c0),
                    rx_flow: some(esp32::UART_RX_FLOW_EN.on(c1), esp32::UART_RX_FLOW_THRHD.get(c1)),
                    rts: esp32::UART_SW_RTS.on(c0),
                    rts_inverted: esp32::UART_RTS_INV.on(c0),
                }
            }
            Model::C6 => {
                let (c0, c1) = (r[c6::UART_CONF0_SYNC_REG], r[UART_CONF1_REG]);
                let (timeout, flow) = (r[c6::UART_TOUT_CONF_SYNC_REG], r[c6::UART_HWFC_CONF_SYNC_REG]);
                Config {
                    parity: c6::UART_PARITY_EN.on(c0).then(|| c6::UART_PARITY.on(c0)),
                    bits: 5 + c6::UART_BIT_NUM.get(c0),
                    stop: [2, 2, 3, 4][c6::UART_STOP_BIT_NUM.get(c0) as usize],
                    breaks: c6::UART_TXD_BRK.on(c0),
                    break_bits: UART_TX_BRK_NUM.get(r[c6::UART_TXBRK_CONF_SYNC_REG]),
                    loopback: c6::UART_LOOPBACK.on(c0),
                    full: c6::UART_RXFIFO_FULL_THRHD.get(c1),
                    empty: c6::UART_TXFIFO_EMPTY_THRHD.get(c1),
                    timeout: some(c6::UART_RX_TOUT_EN.on(timeout), c6::UART_RX_TOUT_THRHD.get(timeout)),
                    tx_inverted: c6::UART_TXD_INV.on(c0),
                    rx_inverted: c6::UART_RXD_INV.on(c0),
                    tx_flow: c6::UART_TX_FLOW_EN.on(c0),
                    rx_flow: some(c6::UART_RX_FLOW_EN.on(flow), c6::UART_RX_FLOW_THRHD.get(flow)),
                    rts: c6::UART_SW_RTS.on(c0),
                    rts_inverted: c6::UART_RTS_INV.on(c1),
                }
            }
            Model::C3 | Model::S3 => {
                let (c0, c1, memory) = (r[c3::UART_CONF0_REG], r[UART_CONF1_REG], r[UART_MEM_CONF_REG]);
                // The S3 has these fields elsewhere.
                let [full, empty, timeout_on, timeout, flow_on, flow] = s.of_s3(
                    [
                        c3::UART_RXFIFO_FULL_THRHD,
                        c3::UART_TXFIFO_EMPTY_THRHD,
                        c3::UART_RX_TOUT_EN,
                        c3::UART_RX_TOUT_THRHD,
                        c3::UART_RX_FLOW_EN,
                        c3::UART_RX_FLOW_THRHD,
                    ],
                    [
                        s3::UART_RXFIFO_FULL_THRHD,
                        s3::UART_TXFIFO_EMPTY_THRHD,
                        s3::UART_RX_TOUT_EN,
                        s3::UART_RX_TOUT_THRHD,
                        s3::UART_RX_FLOW_EN,
                        s3::UART_RX_FLOW_THRHD,
                    ],
                );
                Config {
                    parity: c3::UART_PARITY_EN.on(c0).then(|| c3::UART_PARITY.on(c0)),
                    bits: 5 + c3::UART_BIT_NUM.get(c0),
                    stop: [2, 2, 3, 4][c3::UART_STOP_BIT_NUM.get(c0) as usize],
                    breaks: c3::UART_TXD_BRK.on(c0),
                    break_bits: UART_TX_BRK_NUM.get(r[c3::UART_TXBRK_CONF_REG]),
                    loopback: c3::UART_LOOPBACK.on(c0),
                    full: full.get(c1),
                    empty: empty.get(c1),
                    timeout: some(timeout_on.on(c1), timeout.get(memory)),
                    tx_inverted: c3::UART_TXD_INV.on(c0),
                    rx_inverted: c3::UART_RXD_INV.on(c0),
                    tx_flow: c3::UART_TX_FLOW_EN.on(c0),
                    rx_flow: some(flow_on.on(c1), flow.get(memory)),
                    rts: c3::UART_SW_RTS.on(c0),
                    rts_inverted: c3::UART_RTS_INV.on(c0),
                }
            }
        };
        let divider = r[c3::UART_CLKDIV_REG];
        let whole = match s.model {
            // ESP32 reference manual, UART_CLKDIV_REG.
            Model::Esp32 => Field(0, 20),
            _ => c3::UART_CLKDIV,
        };
        let divider = whole.get(divider) as u64 * 16 + c3::UART_CLKDIV_FRAG.get(divider) as u64;
        self.bit = (divider.max(16) as u128 * SEC as u128 / (16 * self.clock(s).max(1)) as u128) as Ps;
    }

    fn clock(&self, s: &Sys) -> u64 {
        if s.c6() {
            return s.hz.uart[self.n];
        }
        if s.model == Model::Esp32 {
            let always_on = esp32::UART_TICK_REF_ALWAYS_ON.on(self.r[esp32::UART_CONF0_REG]);
            // REF_TICK is 1 MHz whatever the CPU does.
            return if always_on { s.hz.apb } else { 1_000_000 };
        }
        let config = self.r[c3::UART_CLK_CONF_REG];
        let source = match c3::UART_SCLK_SEL.get(config) {
            1 => s.hz.apb,
            2 => s.hz.rc_fast,
            _ => s.hz.xtal,
        };
        let whole = c3::UART_SCLK_DIV_NUM.get(config) as u64 + 1;
        let (a, b) = (
            c3::UART_SCLK_DIV_A.get(config) as u64,
            c3::UART_SCLK_DIV_B.get(config) as u64,
        );
        if a == 0 {
            source / whole
        } else {
            source * a / (whole * a + b)
        }
    }

    /// Light sleep stops the clock: a character that is arriving is lost.
    pub fn fall_asleep(&mut self, s: &mut Sys) {
        self.edges_asleep = Some(0);
        self.receiving = None;
        s.cancel(Source::Uart0Rx.plus(self.n));
    }

    /// Whether enough rising edges have come in to end a light sleep: the threshold and three
    /// more (ESP32-C3 reference manual, "UART wake-up"; `uart_ll_set_wakeup_thrd` takes the same
    /// three off). The C6 has other ways to wake too, which are not modelled.
    pub fn wakes(&self) -> bool {
        let threshold = self.r[UART_SLEEP_CONF_REG] & 0x3ff;
        self.edges_asleep.is_some_and(|edges| edges >= threshold + 3)
    }

    pub fn wake_up(&mut self) {
        self.edges_asleep = None;
    }

    // Sending

    fn set_line(&mut self, s: &mut Sys, p: &mut Pins, high: bool) {
        let fell = self.line && !high;
        self.line = high;
        p.set(s, self.signals.tx, high ^ self.config.tx_inverted);
        if self.config.loopback && fell {
            self.listen(s);
        }
    }

    /// Asks for the next moment at which the line changes, or the frame ends.
    fn arm_tx(&mut self, s: &mut Sys) {
        let next = self.sending.map_or(NEVER, |frame| {
            let rest = frame.bits >> frame.done;
            let equal = if rest & 1 != 0 {
                rest.trailing_ones()
            } else {
                rest.trailing_zeros()
            };
            let change = (frame.done + equal) as u64 * frame.bit;
            frame.end.min(frame.start + change)
        });
        s.at(Source::Uart0Tx.plus(self.n), next);
    }

    /// Starts what is to be sent next, if nothing is under way.
    fn send_next(&mut self, s: &mut Sys, p: &mut Pins) {
        if self.sending.is_some() {
            return;
        }
        let (config, bit, start) = (self.config, self.bit, s.now);
        let frame = if self.tx.is_empty() {
            if !config.breaks {
                return;
            }
            self.breaking = true;
            let length = config.break_bits.clamp(1, 63);
            Frame {
                start,
                bit,
                bits: !0 << length,
                done: 0,
                end: start + bit * (length as u64 + 1),
            }
        } else {
            if config.tx_flow && p.input(self.signals.cts) {
                return;
            }
            let Some(byte) = self.tx.pop_front() else { return };
            let data = byte as u64 & ((1 << config.bits) - 1);
            let (mut bits, mut length) = (data << 1, 1 + config.bits);
            if let Some(odd) = config.parity {
                bits |= (((data.count_ones() & 1 != 0) != odd) as u64) << length;
                length += 1;
            }
            let end = start + bit * length as u64 + bit * config.stop as u64 / 2;
            // The line stays high after the last bit.
            Frame {
                start,
                bit,
                bits: bits | !0 << length,
                done: 0,
                end,
            }
        };
        self.sending = Some(frame);
        self.set_line(s, p, false);
        self.arm_tx(s);
        self.lines(s);
    }

    pub fn tx_due(&mut self, s: &mut Sys, p: &mut Pins) {
        let Some(mut frame) = self.sending else { return };
        if s.now >= frame.end {
            self.sending = None;
            if std::mem::take(&mut self.breaking) {
                self.raw |= TX_BREAK_DONE | TX_BREAK_IDLE;
                // One break each time software sets the bit.
                self.config.breaks = false;
            }
            self.send_next(s, p);
            if self.sending.is_none() {
                self.raw |= TX_DONE;
            }
            self.arm_tx(s);
            return self.lines(s);
        }
        frame.done = ((s.now - frame.start) / frame.bit) as u32;
        self.sending = Some(frame);
        self.set_line(s, p, frame.bits >> frame.done & 1 != 0);
        self.arm_tx(s);
    }

    // Receiving

    fn rx_level(&self, p: &Pins) -> bool {
        match self.config.loopback {
            true => self.line,
            false => p.input(self.signals.rx) ^ self.config.rx_inverted,
        }
    }

    /// A start bit begins.
    fn listen(&mut self, s: &mut Sys) {
        if self.receiving.is_none() {
            // Start bit, data, parity and one stop bit.
            let length = 2 + self.config.bits + self.config.parity.is_some() as u32;
            let (start, bit) = (s.now, self.bit);
            let end = start + bit * length as u64;
            self.receiving = Some(Frame {
                start,
                bit,
                bits: 0,
                done: 0,
                end,
            });
            s.at(Source::Uart0Rx.plus(self.n), start + bit / 2);
        }
    }

    /// That of the ESP32 is not modelled.
    fn detector(s: &Sys) -> Option<&'static Detector> {
        match s.model {
            Model::C3 | Model::S3 => Some(&DETECTOR_C3),
            Model::C6 => Some(&DETECTOR_C6),
            Model::Esp32 => None,
        }
    }

    /// Keeps the shortest of the times between two edges, in clocks less one: that is how the mask
    /// ROM takes them (`uart_baudrate_detect`).
    fn measure(&mut self, s: &Sys, high: bool) {
        let conf0 = self.r[c3::UART_CONF0_REG];
        let Some(registers) = Uart::detector(s).filter(|registers| registers.enable.on(conf0)) else {
            return;
        };
        let level_ended = if high { registers.low } else { registers.high };
        let period = if high { registers.rising } else { registers.falling };
        let seen = [
            (self.pulses.last[!high as usize], level_ended),
            (self.pulses.last[high as usize], period),
        ];
        for (since, register) in seen {
            if let Some(since) = since {
                let clocks = ticks(s.now - since, self.clock(s)).saturating_sub(1).min(0xfff);
                self.r[register] = self.r[register].min(clocks as u32);
            }
        }
        self.pulses.last[high as usize] = Some(s.now);
        self.pulses.edges = (self.pulses.edges + 1).min(0x3ff);
        self.r[registers.edges] = self.pulses.edges;
    }

    fn restart_detector(&mut self, registers: &Detector) {
        self.pulses = Pulses::default();
        self.r[registers.edges] = 0;
        for shortest in [registers.low, registers.high, registers.rising, registers.falling] {
            self.r[shortest] = 0xfff;
        }
    }

    pub fn rx_changed(&mut self, s: &mut Sys, p: &Pins) {
        if let Some(edges) = self.edges_asleep {
            // Without a clock the receiver only counts.
            self.edges_asleep = Some(edges + self.rx_level(p) as u32);
            return;
        }
        self.measure(s, self.rx_level(p));
        if !self.config.loopback && !self.rx_level(p) {
            self.listen(s);
        }
    }

    pub fn rx_due(&mut self, s: &mut Sys, p: &mut Pins) {
        let Some(mut frame) = self.receiving else { return };
        frame.bits |= (self.rx_level(p) as u64) << frame.done;
        frame.done += 1;
        let next = frame.start + frame.bit * frame.done as u64 + frame.bit / 2;
        // A line that is high again in the middle of the start bit had only a glitch.
        self.receiving = (next < frame.end && frame.bits & 1 == 0).then_some(frame);
        s.at(
            Source::Uart0Rx.plus(self.n),
            if self.receiving.is_some() { next } else { NEVER },
        );
        if next >= frame.end {
            self.accept(s, frame);
            self.lines(s);
            self.request(s, p);
        }
    }

    fn accept(&mut self, s: &mut Sys, frame: Frame) {
        let data = frame.bits >> 1 & ((1 << self.config.bits) - 1);
        if let Some(odd) = self.config.parity {
            let parity = frame.bits >> (1 + self.config.bits) & 1 != 0;
            if parity != ((data.count_ones() & 1 != 0) != odd) {
                self.raw |= PARITY;
            }
        }
        if frame.bits >> (frame.done - 1) & 1 == 0 {
            self.raw |= FRAME | if frame.bits == 0 { BREAK } else { 0 };
        }
        if self.rx.len() < DEPTH {
            self.rx.push_back(data as u8);
        } else {
            self.raw |= RX_OVERFLOW;
        }
        let command = match s.model {
            Model::Esp32 => self.r[esp32::UART_AT_CMD_CHAR_REG],
            _ => self.r[c3::UART_AT_CMD_CHAR_REG],
        };
        if data as u32 == c3::UART_AT_CMD_CHAR.get(command) {
            self.repeated += 1;
            if self.repeated == c3::UART_CHAR_NUM.get(command) {
                self.raw |= AT_COMMAND;
                self.repeated = 0;
            }
        } else {
            self.repeated = 0;
        }
        if let Some(bits) = self.config.timeout {
            s.after(Source::Uart0Tout.plus(self.n), self.bit * bits.max(1) as u64);
        }
    }

    pub fn timeout_due(&mut self, s: &mut Sys) {
        if !self.rx.is_empty() {
            self.raw |= RX_TIMEOUT;
            self.lines(s);
        }
    }

    pub fn cts_changed(&mut self, s: &mut Sys, p: &mut Pins) {
        self.raw |= CTS_CHANGED;
        self.send_next(s, p);
        self.lines(s);
    }

    /// RTS is active low: high asks the other side to stop.
    fn request(&mut self, s: &mut Sys, p: &mut Pins) {
        let stop = match self.config.rx_flow {
            Some(level) => self.rx.len() as u32 >= level.max(1),
            None => !self.config.rts,
        };
        p.set(s, self.signals.rts, stop ^ self.config.rts_inverted);
    }

    // Registers

    /// The two level conditions keep their raw bits set while they hold.
    fn lines(&mut self, s: &mut Sys) {
        if self.rx.len() as u32 >= self.config.full.max(1) {
            self.raw |= RX_FULL;
        }
        if (self.tx.len() as u32) < self.config.empty {
            self.raw |= TX_EMPTY;
        }
        s.set_irq(self.irq, self.raw & self.r[UART_INT_ENA_REG] != 0);
    }

    pub fn read(&mut self, s: &mut Sys, p: &mut Pins, offset: u32) -> u32 {
        let (c3, c6, busy) = (s.model == Model::C3, s.c6(), self.sending.is_some());
        match offset {
            UART_FIFO_REG => {
                self.head = (self.head + !self.rx.is_empty() as u32) % DEPTH as u32;
                let byte = self.rx.pop_front().unwrap_or(0);
                if self.rx.is_empty() {
                    s.cancel(Source::Uart0Tout.plus(self.n));
                }
                self.lines(s);
                self.request(s, p);
                byte as u32
            }
            UART_INT_RAW_REG => self.raw,
            UART_INT_ST_REG => self.raw & self.r[UART_INT_ENA_REG],
            UART_STATUS_REG => {
                let (rx, cts) = (p.input(self.signals.rx) as u32, p.input(self.signals.cts) as u32);
                let level = self.line ^ self.config.tx_inverted;
                // The ESP32 shows the state of its transmitter in 27:24, others elsewhere.
                let state = (s.model == Model::Esp32 && busy) as u32;
                self.rx.len() as u32
                    | cts << 14
                    | rx << 15
                    | (self.tx.len() as u32) << 16
                    | state << 24
                    | 3 << 29
                    | (level as u32) << 31
            }
            c6::UART_AFIFO_STATUS_REG if c6 => 0b1010,
            c6::UART_REG_UPDATE_REG if c6 => 0,
            c3::UART_ID_REG if c3 => self.r[offset] & !(1 << 31),
            // Read and write pointers, only compared with each other.
            c3::UART_MEM_RX_STATUS_REG if c3 => (self.rx.len() as u32 & 0x3ff) << 11,
            esp32::UART_MEM_RX_STATUS_REG if s.model == Model::Esp32 => {
                self.head << 2 | ((self.head + self.rx.len() as u32) % DEPTH as u32) << 13
            }
            c3::UART_FSM_STATUS_REG if c3 => (busy as u32) << 4,
            c6::UART_FSM_STATUS_REG if c6 => (busy as u32) << 4,
            _ if offset < self.r.bytes() => self.r[offset],
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &mut Sys, p: &mut Pins, offset: u32, value: u32) {
        match offset {
            UART_FIFO_REG => {
                if self.tx.len() < DEPTH {
                    self.tx.push_back(value as u8);
                }
                self.send_next(s, p);
            }
            UART_INT_CLR_REG => self.raw &= !value,
            UART_INT_ENA_REG => {
                self.r.store(offset, value);
            }
            UART_INT_RAW_REG => {}
            _ if offset < self.r.bytes() => {
                let old = self.r.store(offset, value);
                if offset == c3::UART_CONF0_REG {
                    let started = |detector: &&Detector| detector.enable.on(value) && !detector.enable.on(old);
                    if let Some(detector) = Uart::detector(s).filter(started) {
                        self.restart_detector(detector);
                    }
                    let (tx_reset, rx_reset) = match s.model {
                        Model::C3 | Model::S3 => (c3::UART_TXFIFO_RST, c3::UART_RXFIFO_RST),
                        Model::C6 => (c6::UART_TXFIFO_RST, c6::UART_RXFIFO_RST),
                        Model::Esp32 => (esp32::UART_TXFIFO_RST, esp32::UART_RXFIFO_RST),
                    };
                    if tx_reset.on(value) {
                        self.tx.clear();
                    }
                    if rx_reset.on(value) {
                        self.rx.clear();
                        self.head = 0;
                        s.cancel(Source::Uart0Tout.plus(self.n));
                    }
                }
                self.configure(s);
                self.request(s, p);
                p.set(s, self.signals.tx, self.line ^ self.config.tx_inverted);
                self.send_next(s, p);
            }
            _ => {}
        }
        self.lines(s);
    }

    /// The pads whose changes this UART wants to know: receive line and CTS.
    pub fn inputs(&self) -> [u8; 2] {
        [self.signals.rx, self.signals.cts]
    }
}
