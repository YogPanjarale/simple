//! Pins (DS 13): direction, level, pull-ups, which block has which pin, and the external and
//! pin change interrupts (DS 12).

use crate::io::Io;
use silicon::chip::{Pad, Severity, Source};

pub const PINS: usize = 27;
pub const RESET_PIN: u8 = 14;
pub const AREF: u8 = 26;

/// Output resistance, DS 29.1.4 figures of the pin drivers, about 0.5 V at 20 mA.
const OUTPUT_OHMS: f64 = 25.0;
/// Typical pull-up, DS 28.2: 20 to 50 kohm.
const PULL_OHMS: f64 = 35e3;
/// Input levels as parts of the supply, DS 28.2.
const LOW: f64 = 0.3;
const HIGH: f64 = 0.6;

const NAMES: [&str; PINS] = [
    "PB0", "PB1", "PB2", "PB3", "PB4", "PB5", "PB6", "PB7", "PC0", "PC1", "PC2", "PC3", "PC4", "PC5", "PC6", "", "PD0",
    "PD1", "PD2", "PD3", "PD4", "PD5", "PD6", "PD7", "ADC6", "ADC7", "AREF",
];

pub fn name(pin: u8) -> Option<&'static str> {
    NAMES.get(pin as usize).copied().filter(|name| !name.is_empty())
}

#[derive(Clone, Copy)]
pub struct Port {
    /// DDR and PORT of B, C and D.
    pub dir: [u8; 3],
    pub out: [u8; 3],
    /// Levels on the pins, one bit each.
    pub level: u32,
    /// What the board last said.
    pub volts: [Option<f64>; PINS],
    pub pads: [Pad; PINS],
}

impl Port {
    pub fn new() -> Port {
        Port {
            dir: [0; 3],
            out: [0; 3],
            level: 1 << RESET_PIN,
            volts: [None; PINS],
            pads: [Pad::default(); PINS],
        }
    }

    pub fn high(&self, pin: u8) -> bool {
        self.level >> pin & 1 != 0
    }

    /// PINB, PINC or PIND.
    pub fn read(&self, group: usize) -> u8 {
        let mask = [0x3f, 0x3f, 0xff][group];
        (self.level >> (8 * group)) as u8 & mask
    }
}

impl Io {
    /// Works out what a pad does now and what the pin then reads.
    pub(crate) fn refresh(&mut self, pin: u8) {
        if name(pin).is_none() {
            return;
        }
        let i = pin as usize;
        let mut pad = Pad::default();
        let mut level = None;
        if self.volts > 0.0 && pin < 24 {
            let (group, bit) = (i / 8, i % 8);
            let pulls = self.regs[0x55] & 0x10 == 0;
            let mut out = self.port.dir[group] >> bit & 1 != 0;
            let mut value = self.port.out[group] >> bit & 1 != 0;
            let mut pull = value && pulls;
            // The blocks that take a pin over: DS 13.3.
            let timer = match pin {
                22 => Some((0, 0)),
                21 => Some((0, 1)),
                1 => Some((1, 0)),
                2 => Some((1, 1)),
                3 => Some((2, 0)),
                19 => Some((2, 1)),
                _ => None,
            };
            if let Some((timer, channel)) = timer {
                if self.timers[timer].connected(channel) {
                    value = self.timers[timer].out[channel];
                }
            }
            let master = self.spi.on() && self.spi.master();
            match pin {
                3 if master => value = self.spi.data,
                4 if master => out = false,
                5 if master => value = self.spi.clock,
                16 if self.usart.hears() => out = false,
                17 if self.usart.sends() => (out, value) = (true, self.usart.line),
                12 | 13 if self.twi.on() => {
                    let low = if pin == 13 {
                        self.twi.clock_low
                    } else {
                        self.twi.data_low
                    };
                    (out, value) = (low, false);
                }
                // The crystal, and the reset input with its pull-up.
                6 | 7 => (out, pull) = (false, false),
                RESET_PIN => (out, pull, value) = (false, true, true),
                _ => {}
            }
            if out {
                pad.drive = Some(Source {
                    volts: if value { self.volts } else { 0.0 },
                    ohms: OUTPUT_OHMS,
                });
                level = Some(value);
            } else if pull {
                pad.pull = Some(Source {
                    volts: self.volts,
                    ohms: PULL_OHMS,
                });
            }
        }
        if std::mem::replace(&mut self.port.pads[i], pad) != pad {
            self.emit(pin);
        }
        // Without a word from the board a pulled pin reads high.
        if level.is_none() && self.port.volts[i].is_none() {
            level = Some(pad.pull.is_some());
        }
        if let Some(level) = level {
            self.set_level(pin, level);
        }
    }

    pub(crate) fn refresh_all(&mut self) {
        for pin in 0..PINS as u8 {
            self.refresh(pin);
        }
    }

    /// The board puts a voltage on a pin.
    pub(crate) fn set_volts(&mut self, pin: u8, volts: f64) {
        let was = self.port.high(pin);
        self.port.volts[pin as usize] = Some(volts);
        let high = volts > self.volts * if was { LOW } else { HIGH };
        self.set_level(pin, high);
    }

    /// A pin reads another level: everything that listens to it.
    fn set_level(&mut self, pin: u8, high: bool) {
        if self.port.high(pin) == high {
            return;
        }
        self.port.level ^= 1 << pin;
        self.dirty = true;
        if pin >= 24 || self.off {
            return;
        }
        let group = pin as usize / 8;
        if self.regs[0x6b + group] >> (pin % 8) & 1 != 0 {
            self.regs[0x3b] |= 1 << group;
        }
        // Everything below needs the I/O clock: DS 8.1.2 and 13.
        if self.frozen {
            return;
        }
        let cycle = self.cycle;
        match pin {
            18 | 19 => {
                let n = pin - 18;
                let sense = self.regs[0x69] >> (2 * n) & 3;
                if sense == 1 || sense == 2 && !high || sense == 3 && high {
                    self.regs[0x3c] |= 1 << n;
                }
            }
            0 if high == (self.timers[1].b & 0x40 != 0) => {
                self.timers_to(cycle);
                self.timers[1].captured();
            }
            20 | 21 => {
                self.timers_to(cycle);
                self.timers[pin as usize - 20].edge(high);
                self.timer_pins();
            }
            2 if !high && self.spi.on() && self.spi.master() && self.port.dir[0] & 4 == 0 => {
                self.spi.deselected();
                self.refresh_spi();
            }
            16 => self.usart.input(high, cycle),
            12 | 13 if self.twi.on() => {
                let (clock, data) = (self.port.high(13), self.port.high(12));
                self.twi.input(clock, data, cycle);
            }
            _ => {}
        }
    }

    pub(crate) fn refresh_spi(&mut self) {
        for pin in [3, 4, 5] {
            self.refresh(pin);
        }
    }

    pub(crate) fn port_write(&mut self, address: u16, value: u8) {
        let group = (address as usize - 0x23) / 3;
        match (address - 0x23) % 3 {
            // Writing a one to PIN toggles PORT: DS 13.2.2.
            0 => self.port.out[group] ^= value,
            1 => self.port.dir[group] = value,
            _ => self.port.out[group] = value,
        }
        if group == 0 && self.port.dir[0] & 0xc0 != 0 {
            self.note(
                "crystal-pins",
                0,
                "PB6 and PB7 carry the crystal and cannot be used as pins (DS 1.1.3)".into(),
            );
        }
        for bit in 0..8 {
            self.refresh((8 * group + bit) as u8);
        }
    }

    pub(crate) fn emit(&mut self, pin: u8) {
        let t = self.time();
        self.emit_at(t, pin);
    }

    pub(crate) fn note(&mut self, code: &'static str, key: u32, message: String) {
        self.find(Severity::Note, code, key, message);
    }
}
