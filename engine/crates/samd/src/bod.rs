//! The brown-out detector of the 3.3 V supply, BOD33 (SYSCTRL, DS 17).
//!
//! Modelled: the register and its values from the user row, the levels, hysteresis, the actions
//! reset and interrupt, RCAUSE.BOD33 and the status and interrupt bits. Sampling mode, the
//! prescaler and the run-in-standby bit are kept and change nothing: the detector always looks,
//! and at once.
//!
//! Assumptions, not checked against the data sheet's table:
//! - The level is linear in LEVEL, through 1.77 V at 7 (the user row as delivered) and 2.77 V
//!   at 39, 31.25 mV a step.
//! - Hysteresis is 40 mV.
//! - The register is loaded from the user row at every reset. A reset that the detector made
//!   lasts until the supply is above the level that made it.
//! - The register can be written while the detector is enabled.

use crate::soc::{irq, Lanes, Soc};

const ENABLE: u32 = 1 << 1;
const HYSTERESIS: u32 = 1 << 2;
const RESET: u32 = 1;
const INTERRUPT: u32 = 2;
/// The bits of BOD33 in INTFLAG and PCLKSR: ready, detected, synchronisation ready.
const READY: u32 = 1 << 9;
const DETECTED: u32 = 1 << 10;
const SYNC_READY: u32 = 1 << 11;
pub const BITS: u32 = READY | DETECTED | SYNC_READY;

const BAND: f64 = 0.04;

/// Volts below which a level detects.
fn volts(level: u32) -> f64 {
    1.77 + (level as f64 - 7.0) * (1.0 / 32.0)
}

#[derive(Default)]
pub struct Bod {
    control: u32,
    inten: u32,
    flags: u32,
    /// What the detector says now.
    low: bool,
}

impl Bod {
    fn level(&self) -> f64 {
        volts(self.control >> 16 & 0x3f)
    }

    fn band(&self) -> f64 {
        if self.control & HYSTERESIS != 0 {
            BAND
        } else {
            0.0
        }
    }
}

impl Soc {
    /// The user row: LEVEL in bits 8 to 13, ENABLE in 14, ACTION in 15 and 16, HYST in 40
    /// (DS table 10-4).
    pub fn bod_reset(&mut self) {
        let word = |at| self.mem.read(at, 4).unwrap_or(!0);
        let (low, high) = (word(0x0080_4000), word(0x0080_4004));
        let control = (low >> 8 & 0x3f) << 16 | (low >> 15 & 3) << 3 | (low >> 14 & 1) << 1 | (high >> 8 & 1) << 2;
        self.bod = Bod {
            control,
            ..Bod::default()
        };
    }

    /// Looks at the supply. A detection that resets the chip leaves the voltage that releases it
    /// in `brownout`.
    pub fn bod_look(&mut self) {
        let bod = &mut self.bod;
        let (level, band) = (bod.level(), bod.band());
        let low = bod.control & ENABLE != 0 && self.volts < level + if bod.low { band } else { 0.0 };
        if low && !bod.low {
            bod.flags |= DETECTED;
            if bod.control >> 3 & 3 == RESET {
                self.brownout = Some(level + band);
                self.end = true;
            }
        }
        bod.low = low;
        self.bod_irq();
    }

    fn bod_irq(&mut self) {
        let bod = &self.bod;
        let on = bod.control >> 3 & 3 == INTERRUPT && bod.flags & bod.inten & DETECTED != 0;
        self.interrupt(irq::SYSCTRL, on);
    }

    /// BOD33's share of the registers: INTENCLR, INTENSET, INTFLAG, PCLKSR and BOD33.
    pub fn bod_read(&self, o: u32) -> u32 {
        let bod = &self.bod;
        let ready = (bod.control & ENABLE != 0) as u32 * READY;
        match o {
            0x00 | 0x04 => bod.inten,
            0x08 => bod.flags,
            0x0c => SYNC_READY | ready | (bod.low as u32 * DETECTED),
            0x34 => bod.control,
            _ => 0,
        }
    }

    pub fn bod_write(&mut self, o: u32, w: Lanes) {
        let bod = &mut self.bod;
        match o {
            0x00 => bod.inten &= !(w.v & BITS),
            0x04 => bod.inten |= w.v & BITS,
            0x08 => bod.flags &= !(w.v & BITS),
            0x34 => {
                bod.control = w.over(bod.control) & 0x003f_f35e;
                return self.bod_look();
            }
            _ => {}
        }
        self.bod_irq();
    }
}
