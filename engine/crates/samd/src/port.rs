//! Pins (PORT, DS 23): direction, level, pulls, and which block has which pin.

use crate::soc::{Lanes, Soc};
use silicon::chip::{Pad, Severity, Source};
use silicon::time::Ps;

pub const PINS: usize = 64;

/// Signals between blocks and pins, numbered in one row.
pub mod signal {
    /// Pad `p` of SERCOM `n` is `SERCOM + 4 * n + p`.
    pub const SERCOM: u8 = 0;
    /// Outputs of TCC0 (8), TCC1 (4), TCC2 (2), TC3, TC4, TC5 (2 each).
    pub const TIMER: [u8; 6] = [24, 32, 36, 38, 40, 42];
    pub const EXTINT: u8 = 44;
    pub const NMI: u8 = 60;
    pub const ANALOG: u8 = 61;
    /// Something that is not modelled.
    pub const OTHER: u8 = 62;
    /// D- and D+.
    pub const USB: u8 = 63;
    pub const N: usize = 65;
}

/// What each pin can be, DS table 7-1: the external interrupt (function A), the pads of the
/// serial blocks (C, D), and the outputs of the timers (E, F). `S1.0` is pad 0 of SERCOM1,
/// `T0.4` output 4 of the first timer, where TCC0 to TCC2 are T0 to T2 and TC3 to TC5 are T3 to
/// T5. USB is function G of PA24 and PA25.
const FUNCTIONS: &str = "
A00 0 - S1.0 T2.0 -
A01 1 - S1.1 T2.1 -
A02 2 - - - -
A03 3 - - - -
A04 4 - S0.0 T0.0 -
A05 5 - S0.1 T0.1 -
A06 6 - S0.2 T1.0 -
A07 7 - S0.3 T1.1 -
A08 N S0.0 S2.0 T0.0 T1.2
A09 9 S0.1 S2.1 T0.1 T1.3
A10 10 S0.2 S2.2 T1.0 T0.2
A11 11 S0.3 S2.3 T1.1 T0.3
A12 12 S2.0 S4.0 T2.0 T0.6
A13 13 S2.1 S4.1 T2.1 T0.7
A14 14 S2.2 S4.2 T3.0 T0.4
A15 15 S2.3 S4.3 T3.1 T0.5
A16 0 S1.0 S3.0 T2.0 T0.6
A17 1 S1.1 S3.1 T2.1 T0.7
A18 2 S1.2 S3.2 T3.0 T0.2
A19 3 S1.3 S3.3 T3.1 T0.3
A20 4 S5.2 S3.2 - T0.6
A21 5 S5.3 S3.3 - T0.7
A22 6 S3.0 S5.0 T4.0 T0.4
A23 7 S3.1 S5.1 T4.1 T0.5
A24 12 S3.2 S5.2 T5.0 T1.2
A25 13 S3.3 S5.3 T5.1 T1.3
A27 15 - - - -
A28 8 - - - -
A30 10 - S1.2 T1.0 -
A31 11 - S1.3 T1.1 -
B02 2 - S5.0 - -
B03 3 - S5.1 - -
B08 8 - S4.0 T4.0 -
B09 9 - S4.1 T4.1 -
B10 10 - S4.2 T5.0 T0.4
B11 11 - S4.3 T5.1 T0.5
B22 6 - S5.2 - -
B23 7 - S5.3 - -
";

const INEN: u8 = 2;
const PULLEN: u8 = 4;
const STRONG: u8 = 0x40;
/// Volts across an output at its rated current, as a part of the supply: DS table 37-15, typical.
const OUTPUT_DROP: f64 = 0.1;
/// Rated currents in amperes, normal and strong: DS table 37-15.
const SINK: [f64; 2] = [2.5e-3, 10e-3];
const SOURCE: [f64; 2] = [2e-3, 7e-3];
/// Typical pull resistor: DS table 37-15.
const PULL_OHMS: f64 = 40e3;
/// Input levels as parts of the supply, 2.7 V and more: DS table 37-15.
const LOW: f64 = 0.3;
const HIGH: f64 = 0.55;

pub struct Port {
    dir: [u32; 2],
    out: [u32; 2],
    config: [u8; PINS],
    mux: [u8; PINS],
    /// Levels on the pins, from outside.
    level: u64,
    pub volts: [f64; PINS],
    /// The pins each signal is on.
    routes: [u64; signal::N],
    pads: [Pad; PINS],
    /// `functions[pin][f]`, f from A = 0 to G = 6.
    functions: [[u8; 7]; PINS],
    names: [Option<&'static str>; PINS],
}

fn parse(word: &str) -> u8 {
    let mut parts = word[1..].split('.').map(|n| n.parse::<u8>().unwrap_or(0));
    let (n, p) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if word.starts_with('S') {
        signal::SERCOM + 4 * n + p
    } else {
        signal::TIMER[n as usize] + p
    }
}

impl Port {
    pub fn new() -> Port {
        let mut functions = [[signal::OTHER; 7]; PINS];
        let mut names = [None; PINS];
        for line in FUNCTIONS.lines().filter(|line| !line.is_empty()) {
            let words: Vec<&str> = line.split(' ').collect();
            let bit: usize = words[0][1..].parse().unwrap_or(0);
            let pin = bit + if words[0].starts_with('B') { 32 } else { 0 };
            names[pin] = Some(&*Box::leak(format!("P{}", words[0]).into_boxed_str()));
            functions[pin][0] = words[1].parse().map_or(signal::NMI, |n: u8| signal::EXTINT + n);
            functions[pin][1] = signal::ANALOG;
            for (f, word) in words[2..].iter().enumerate().filter(|(_, word)| **word != "-") {
                functions[pin][2 + f] = parse(word);
            }
        }
        (functions[24][6], functions[25][6]) = (signal::USB, signal::USB + 1);
        Port {
            dir: [0; 2],
            out: [0; 2],
            config: [0; PINS],
            mux: [0; PINS],
            level: 0,
            volts: [0.0; PINS],
            routes: [0; signal::N],
            pads: [Pad::default(); PINS],
            functions,
            names,
        }
    }

    pub fn name(&self, pin: u8) -> Option<&'static str> {
        *self.names.get(pin as usize)?
    }

    pub fn level(&self, pin: u8) -> bool {
        self.level >> pin & 1 != 0
    }

    pub fn routed(&self, signal: u8) -> bool {
        self.routes[signal as usize] != 0
    }

    /// The pin of a signal that is on one pin only.
    pub fn only(&self, signal: u8) -> Option<u8> {
        let pins = self.routes[signal as usize];
        (pins.count_ones() == 1).then(|| pins.trailing_zeros() as u8)
    }

    /// The level of an input, or `idle` when it is on no pin.
    pub fn input(&self, signal: u8, idle: bool) -> bool {
        match self.routes[signal as usize] {
            0 => idle,
            pins => self.level & pins != 0,
        }
    }

    fn signal(&self, pin: usize) -> Option<u8> {
        if self.config[pin] & 1 == 0 {
            return None;
        }
        let half = self.mux[pin / 2] >> (4 * (pin & 1)) & 15;
        Some(self.functions[pin].get(half as usize).copied().unwrap_or(signal::OTHER))
    }

    /// Whether the pin is switched to its analog function.
    pub fn analog(&self, pin: usize) -> bool {
        self.signal(pin) == Some(signal::ANALOG)
    }
}

impl Soc {
    pub fn port_reset(&mut self) {
        let fresh = Port::new();
        let old = std::mem::replace(&mut self.port, fresh);
        (self.port.level, self.port.volts, self.port.pads) = (old.level, old.volts, old.pads);
        for pin in 0..PINS as u8 {
            self.refresh(pin);
        }
    }

    pub fn port_read(&self, o: u32) -> u32 {
        let (g, o) = ((o >> 7) as usize, o & 0x7f);
        if g > 1 {
            return 0;
        }
        let bytes = |from: &[u8], at: u32| {
            let at = at as usize;
            u32::from_le_bytes([from[at], from[at + 1], from[at + 2], from[at + 3]])
        };
        match o {
            0x00..=0x0c => self.port.dir[g],
            0x10..=0x1c => self.port.out[g],
            0x20 => (0..32).fold(0, |v, b| {
                let pin = 32 * g + b;
                let seen = self.port.config[pin] & INEN != 0 && self.port.level >> pin & 1 != 0;
                v | (seen as u32) << b
            }),
            0x30..=0x3c => bytes(&self.port.mux[16 * g..], o - 0x30),
            0x40..=0x5c => bytes(&self.port.config[32 * g..], o - 0x40),
            _ => 0,
        }
    }

    pub fn port_write(&mut self, o: u32, w: Lanes) {
        let (g, o) = ((o >> 7) as usize, o & 0x7f);
        if g > 1 {
            return;
        }
        let mut changed = 0u32;
        match o {
            0x00..=0x1c => {
                let register = if o < 0x10 {
                    &mut self.port.dir[g]
                } else {
                    &mut self.port.out[g]
                };
                let old = *register;
                *register = match o & 0xc {
                    0x0 => w.over(old),
                    0x4 => old & !w.v,
                    0x8 => old | w.v,
                    _ => old ^ w.v,
                };
                changed = old ^ *register;
            }
            0x28 => {
                // WRCONFIG: up to sixteen pins at once.
                let half = 16 * (w.v >> 31) as usize;
                for b in (0..16).filter(|b| w.v >> b & 1 != 0) {
                    let pin = 32 * g + half + b;
                    if w.v >> 28 & 1 != 0 {
                        self.port.set_mux(pin, w.v >> 24);
                    }
                    if w.v >> 30 & 1 != 0 {
                        self.port.config[pin] = (w.v >> 16) as u8 & 0x47;
                    }
                    changed |= 1 << (half + b);
                }
            }
            0x30..=0x3c => {
                for i in 0..4 {
                    if let Some(v) = w.byte(i) {
                        let place = (o - 0x30 + i) as usize;
                        self.port.mux[16 * g + place] = v as u8;
                        changed |= 3 << (2 * place);
                    }
                }
            }
            0x40..=0x5c => {
                for i in 0..4 {
                    if let Some(v) = w.byte(i) {
                        let bit = (o - 0x40 + i) as usize;
                        self.port.config[32 * g + bit] = v as u8 & 0x47;
                        changed |= 1 << bit;
                    }
                }
            }
            _ => {}
        }
        for b in (0..32).filter(|b| changed >> b & 1 != 0) {
            let pin = 32 * g + b;
            if o >= 0x28 {
                self.route(pin);
            }
            self.refresh(pin as u8);
        }
    }

    /// The function of a pin changed.
    fn route(&mut self, pin: usize) {
        let bit = 1u64 << pin;
        let new = self.port.signal(pin);
        let old = self.port.routes.iter().position(|pins| pins & bit != 0);
        if old == new.map(|s| s as usize) {
            return;
        }
        let was = old.map(|s| (s, self.port.input(s as u8, true)));
        if let Some(old) = old {
            self.port.routes[old] &= !bit;
        }
        let Some(new) = new else {
            if let Some((s, was)) = was {
                self.input_changed(s as u8, was);
            }
            return;
        };
        let before = self.port.input(new, true);
        self.port.routes[new as usize] |= bit;
        if new == signal::OTHER && self.port.names[pin].is_some() {
            self.find(Severity::Note, "unmodelled-pin-function", pin as u32, |soc| {
                format!(
                    "{} is switched to a function that is not modelled or that the pin does not have (DS table 7-1)",
                    soc.port.names[pin].unwrap_or("a pin")
                )
            });
        }
        self.input_changed(new, before);
        self.timer_routed(new);
        if new >= signal::USB {
            self.usb_attach();
        }
    }

    fn input_changed(&mut self, s: u8, was: bool) {
        let now = self.port.input(s, true);
        if now == was {
            return;
        }
        match s {
            0..24 => self.sercom_input(s as usize / 4, s as usize % 4, now),
            signal::EXTINT..=signal::NMI => self.eic_input((s - signal::EXTINT) as usize, now),
            _ => {}
        }
    }

    /// A block changed what it puts on a signal.
    pub fn drive(&mut self, s: u8) {
        let mut pins = self.port.routes[s as usize];
        while pins != 0 {
            self.refresh(pins.trailing_zeros() as u8);
            pins &= pins - 1;
        }
    }

    pub fn pad(&self, pin: u8) -> Pad {
        self.port.pads.get(pin as usize).copied().unwrap_or_default()
    }

    /// Works out what a pad does now.
    pub fn refresh(&mut self, pin: u8) {
        let i = pin as usize;
        if self.port.names[i].is_none() {
            return;
        }
        let (g, b) = (i / 32, i % 32);
        let config = self.port.config[i];
        let high = self.port.out[g] >> b & 1 != 0;
        let signal = self.port.signal(i);
        let out = match signal {
            None => (self.port.dir[g] >> b & 1 != 0).then_some(high),
            Some(s @ 0..24) => self.sercom_output(s as usize / 4, s as usize % 4),
            Some(s @ 24..signal::EXTINT) => self.timer_output(s),
            _ => None,
        };
        let strong = (config & STRONG != 0) as usize;
        let volts = self.volts;
        let mut pad = Pad {
            drive: out.map(|high| Source {
                volts: if high { volts } else { 0.0 },
                ohms: OUTPUT_DROP * 3.3 / if high { SOURCE[strong] } else { SINK[strong] },
            }),
            pull: None,
        };
        if signal == Some(signal::ANALOG) {
            pad.drive = self.dac.output(pin, volts);
        } else if config & PULLEN != 0 && out.is_none() {
            pad.pull = Some(Source {
                volts: if high { volts } else { 0.0 },
                ohms: PULL_OHMS,
            });
        }
        if std::mem::replace(&mut self.port.pads[i], pad) != pad {
            self.emit(pin);
        }
    }

    /// The board puts a voltage on a pin.
    pub fn set_pin(&mut self, t: Ps, pin: u8, volts: f64) {
        self.now = self.now.max(t);
        let i = pin as usize;
        self.port.volts[i] = volts;
        let was = self.port.level(pin);
        let high = volts > self.volts * if was { LOW } else { HIGH };
        if high == was {
            return;
        }
        let signal = self.port.signal(i).filter(|s| *s < signal::ANALOG);
        let before = signal.map(|s| self.port.input(s, true));
        self.port.level ^= 1 << pin;
        if let (Some(signal), Some(before)) = (signal, before) {
            self.input_changed(signal, before);
        }
    }
}

impl Port {
    fn set_mux(&mut self, pin: usize, function: u32) {
        let shift = 4 * (pin & 1);
        let mux = &mut self.mux[pin / 2];
        *mux = *mux & !(15 << shift) | ((function & 15) as u8) << shift;
    }
}
