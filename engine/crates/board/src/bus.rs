//! Bit-level receivers and electrical output stages used by wired protocols.

use crate::design::NodeId;
use crate::device::{Build, Context, ElId, ElementDef};
use silicon::time::{Ps, SEC, US};

/// The shortest reset of 1-Wire. The DS18B20 data sheet asks the master for 480 us; programs
/// count them with a clock of 1 us and so may end a little sooner, which real sensors accept.
pub const ONE_WIRE_RESET: Ps = 475 * US;

#[derive(Clone, Debug)]
pub struct UartRx {
    bit: Ps,
    pub bytes: Vec<u8>,
    pub errors: u32,
    edges: Vec<(Ps, bool)>,
    due: Option<Ps>,
}

impl UartRx {
    pub fn at(baud: u32) -> Self {
        Self {
            bit: if baud == 0 { SEC / 115_200 } else { SEC / baud as Ps },
            bytes: Vec::new(),
            errors: 0,
            edges: Vec::new(),
            due: None,
        }
    }

    fn frame(&mut self, at: impl Fn(u64) -> bool) {
        if at(0) {
            return;
        }
        let byte = (0..8).fold(0u8, |byte, bit| byte | (at(bit + 1) as u8) << bit);
        if at(9) {
            self.bytes.push(byte);
        } else if byte != 0 {
            // A line that stays low is no byte: that is how a chip leaves it before its program runs.
            self.errors += 1;
        }
    }

    pub fn edge(&mut self, t: Ps, high: bool) {
        if self.edges.is_empty() && high {
            return;
        }
        self.edges.push((t, high));
        if self.edges.len() == 1 {
            self.due = Some(t + self.bit * 19 / 2);
        }
    }

    pub fn due(&self) -> Option<Ps> {
        self.due
    }

    pub fn poll(&mut self, now: Ps) {
        let edges = std::mem::take(&mut self.edges);
        let Some(&(start, _)) = edges.first() else {
            self.due = None;
            return;
        };
        let bit_time = self.bit;
        self.frame(|bit| {
            edges
                .iter()
                .take_while(|(t, _)| *t <= start + bit_time / 2 + bit_time * bit)
                .last()
                .is_none_or(|(_, high)| *high)
        });
        self.edges = edges
            .into_iter()
            .skip_while(|(t, high)| *t < start + self.bit * 19 / 2 || *high)
            .collect();
        self.due = self.edges.first().map(|(t, _)| (*t + self.bit * 19 / 2).max(now + 1));
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OpenDrain {
    element: ElId,
}

impl OpenDrain {
    pub fn new(build: &mut Build, node: NodeId) -> Self {
        let element = build.add(ElementDef::Resistor {
            a: node,
            b: build.ground,
            ohms: f64::INFINITY,
        });
        Self { element }
    }

    pub fn low(&self, context: &mut Context, low: bool) {
        context.resistance(self.element, if low { 45.0 } else { f64::INFINITY });
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PushPull {
    high: ElId,
    low: ElId,
}

impl PushPull {
    pub fn new(build: &mut Build, node: NodeId, supply: NodeId) -> Self {
        let high = build.add(ElementDef::Resistor {
            a: node,
            b: supply,
            ohms: f64::INFINITY,
        });
        let low = build.add(ElementDef::Resistor {
            a: node,
            b: build.ground,
            ohms: f64::INFINITY,
        });
        Self { high, low }
    }

    pub fn drive(&self, context: &mut Context, level: Option<bool>) {
        context.resistance(self.high, if level == Some(true) { 40.0 } else { f64::INFINITY });
        context.resistance(self.low, if level == Some(false) { 40.0 } else { f64::INFINITY });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum I2cState {
    Idle,
    Address,
    Write,
    AckOut,
    AckHigh,
    Read,
    ReadAckWait,
    AckIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I2cEvent {
    Address(u8, bool),
    Write(u8),
    Read,
    Stop,
}

#[derive(Clone, Debug)]
pub struct I2cTarget {
    state: I2cState,
    count: usize,
    shift: u8,
    out: u8,
    read: bool,
    read_more: bool,
    selected: bool,
    ack: bool,
    low: bool,
}

impl Default for I2cTarget {
    fn default() -> Self {
        Self {
            state: I2cState::Idle,
            count: 0,
            shift: 0,
            out: 0xff,
            read: false,
            read_more: false,
            selected: false,
            ack: false,
            low: false,
        }
    }
}

impl I2cTarget {
    pub fn low(&self) -> bool {
        self.low
    }

    pub fn start(&mut self) {
        let selected = self.selected;
        *self = Self::default();
        self.selected = selected;
        self.state = I2cState::Address;
    }

    pub fn stop(&mut self) -> Option<I2cEvent> {
        let event = self.selected.then_some(I2cEvent::Stop);
        *self = Self::default();
        event
    }

    pub fn acknowledge(&mut self, ack: bool) {
        self.ack = ack;
        if self.state == I2cState::AckOut && self.count == 0 {
            self.selected = ack;
        }
    }

    pub fn provide(&mut self, byte: u8) {
        self.out = byte;
        self.count = 0;
        self.low = byte & 0x80 == 0;
    }

    pub fn scl(&mut self, high: bool, sda_high: bool) -> Option<I2cEvent> {
        if high {
            match self.state {
                I2cState::Address | I2cState::Write => {
                    let address = self.state == I2cState::Address;
                    self.shift = self.shift << 1 | sda_high as u8;
                    self.count += 1;
                    if self.count == 8 {
                        self.state = I2cState::AckOut;
                        self.count = 0;
                        if address {
                            self.read = self.shift & 1 != 0;
                        }
                        return Some(if address {
                            I2cEvent::Address(self.shift >> 1, self.read)
                        } else {
                            I2cEvent::Write(self.shift)
                        });
                    }
                }
                I2cState::Read => {
                    self.count += 1;
                    if self.count == 8 {
                        self.state = I2cState::ReadAckWait;
                    }
                }
                I2cState::AckIn => {
                    self.read_more = !sda_high;
                    if !self.read_more {
                        self.selected = false;
                        self.state = I2cState::Idle;
                    }
                }
                _ => {}
            }
            return None;
        }

        match self.state {
            I2cState::AckOut => {
                self.low = self.ack;
                self.state = I2cState::AckHigh;
            }
            I2cState::AckHigh => {
                self.low = false;
                self.ack = false;
                if self.selected && self.read {
                    self.state = I2cState::Read;
                    return Some(I2cEvent::Read);
                }
                self.state = if self.selected { I2cState::Write } else { I2cState::Idle };
            }
            I2cState::Read => {
                self.low = self.out & (0x80 >> self.count) == 0;
            }
            I2cState::ReadAckWait => {
                self.low = false;
                self.state = I2cState::AckIn;
            }
            I2cState::AckIn if self.read_more => {
                self.state = I2cState::Read;
                self.read_more = false;
                return Some(I2cEvent::Read);
            }
            _ => {}
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpiEvent {
    Byte(u8),
    Sample,
    Shift,
}

#[derive(Clone, Debug)]
pub struct SpiTarget {
    mode: u8,
    selected: bool,
    count: u8,
    shift: u8,
    out: u8,
}

impl SpiTarget {
    pub fn new(mode: u8) -> Self {
        Self {
            mode: mode & 3,
            selected: false,
            count: 0,
            shift: 0,
            out: 0,
        }
    }

    pub fn sample_rising(&self) -> bool {
        matches!(self.mode, 0 | 3)
    }

    fn output_bit(&self) -> bool {
        self.out << self.count & 0x80 != 0
    }

    pub fn selected(&self) -> bool {
        self.selected
    }

    pub fn output(&self) -> Option<bool> {
        self.selected.then_some(self.output_bit())
    }

    pub fn select(&mut self, selected: bool, first: u8) {
        self.selected = selected;
        self.count = 0;
        self.shift = 0;
        self.out = first;
    }

    pub fn provide(&mut self, byte: u8) {
        self.out = byte;
    }

    pub fn clock(&mut self, high: bool, mosi: bool) -> SpiEvent {
        if !self.selected {
            return SpiEvent::Shift;
        }
        if high == self.sample_rising() {
            self.shift = self.shift << 1 | mosi as u8;
            self.count += 1;
            if self.count == 8 {
                let byte = self.shift;
                self.count = 0;
                self.shift = 0;
                return SpiEvent::Byte(byte);
            }
            SpiEvent::Sample
        } else {
            SpiEvent::Shift
        }
    }
}
