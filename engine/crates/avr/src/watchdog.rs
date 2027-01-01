//! The watchdog on its own oscillator of 128 kHz (DS 10.8).

use silicon::time::{Ps, NEVER, SEC};

const FLAG: u8 = 0x80;
const INTERRUPT: u8 = 0x40;
const CHANGE: u8 = 0x10;
const ENABLE: u8 = 0x08;

/// One cycle of the oscillator.
const TICK: Ps = SEC / 128_000;

#[derive(Default)]
pub struct Watchdog {
    control: u8,
    /// Until this cycle of the processor WDE and the period may be changed: DS 10.9.2.
    open: u64,
    /// When it last began to count.
    since: Ps,
}

impl Watchdog {
    /// After a reset; `forced` is WDRF, which keeps it on.
    pub fn reset(&mut self, forced: bool, now: Ps) {
        *self = Watchdog {
            control: if forced { ENABLE } else { 0 },
            open: 0,
            since: now,
        };
    }

    pub fn runs(&self) -> bool {
        self.control & (ENABLE | INTERRUPT) != 0
    }

    pub fn read(&self, cycle: u64) -> u8 {
        let change = if cycle < self.open { CHANGE } else { 0 };
        self.control | change
    }

    pub fn write(&mut self, value: u8, forced: bool, cycle: u64, now: Ps) {
        let ran = self.runs();
        let mut control = self.control;
        if value & FLAG != 0 {
            control &= !FLAG;
        }
        control = control & !INTERRUPT | value & INTERRUPT;
        if value & (CHANGE | ENABLE) == CHANGE | ENABLE {
            self.open = cycle + 5;
            control |= ENABLE;
        } else if cycle < self.open {
            control = control & !(ENABLE | 0x27) | value & (ENABLE | 0x27);
        } else {
            control |= value & ENABLE;
        }
        if forced {
            control |= ENABLE;
        }
        self.control = control;
        if !ran {
            self.since = now;
        }
    }

    /// WDR.
    pub fn pet(&mut self, now: Ps) {
        self.since = now;
    }

    /// DS table 10-3: 2048 cycles, doubled with each step up to 1024 K.
    fn period(&self) -> Ps {
        let step = (self.control & 7 | self.control >> 2 & 8).min(9);
        (2048u64 << step) * TICK
    }

    pub fn due(&self) -> Ps {
        if self.runs() {
            self.since.saturating_add(self.period())
        } else {
            NEVER
        }
    }

    /// The time is over; `true` if the chip is to be reset.
    pub fn fire(&mut self, now: Ps) -> bool {
        self.since = now;
        if self.control & INTERRUPT != 0 {
            self.control |= FLAG;
            false
        } else {
            self.control & ENABLE != 0
        }
    }

    pub fn pending(&self) -> bool {
        self.control & (FLAG | INTERRUPT) == FLAG | INTERRUPT
    }

    /// The interrupt is taken: with WDE the next time-out resets.
    pub fn served(&mut self) {
        self.control &= !FLAG;
        if self.control & ENABLE != 0 {
            self.control &= !INTERRUPT;
        }
    }
}
