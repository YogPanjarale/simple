//! CRC unit, random number generator, debug support block.

use crate::bus::{td, Bus};
use crate::regs::*;

pub struct Crc {
    dr: u32,
    idr: u32,
}
impl Default for Crc {
    fn default() -> Self {
        Crc { dr: !0, idr: 0 }
    }
}

/// CRC-32 (polynomial 0x04C11DB7) over whole words, most significant bit first.
fn crc_word(crc: u32, w: u32) -> u32 {
    let mut c = crc ^ w;
    for _ in 0..32 {
        c = if c >> 31 != 0 { c << 1 ^ 0x04c1_1db7 } else { c << 1 };
    }
    c
}

#[derive(Default)]
pub struct Rng {
    cr: u32,
    sr: u32,
    dr: u32,
    state: u64,
}

#[derive(Default)]
pub struct Dbg {
    pub cr: u32,
    fz: [u32; 2],
}

impl Bus {
    pub fn crc_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            O_CRC_DR => self.crc.dr,
            O_CRC_IDR => self.crc.idr,
            O_CRC_CR => 0,
            _ => return None,
        })
    }
    pub fn crc_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            O_CRC_DR => self.crc.dr = crc_word(self.crc.dr, v),
            O_CRC_IDR => self.crc.idr = v & 0xff,
            O_CRC_CR => {
                if v & CRC_CR_RESET != 0 {
                    self.crc.dr = !0;
                }
            }
            _ => return false,
        }
        true
    }

    // RNG: one word per 40 periods of the 48 MHz clock. The sequence comes
    // from a fixed seed, so runs repeat.

    pub fn rng_reset(&mut self) {
        self.rng = Rng {
            state: 0x9e37_79b9_7f4a_7c15,
            ..Default::default()
        };
        self.disarm_ps(td::RNG);
        self.rng_irq();
    }
    fn rng_irq(&mut self) {
        if let Some(n) = self.d.irq("HASH_RNG").or(self.d.irq("RNG")) {
            let on = self.rng.cr & RNG_CR_IE != 0 && self.rng.sr & (RNG_SR_DRDY | RNG_SR_CEIS | RNG_SR_SEIS) != 0;
            self.set_irq(n, on);
        }
    }
    fn rng_start(&mut self) {
        let t = self.ps();
        let hz = self.rcc.clk48.max(1) as u64;
        self.arm_ps(td::RNG, t + 40 * silicon::time::SEC / hz);
    }
    pub fn rng_due(&mut self, _t: u64) {
        if self.rng.cr & RNG_CR_RNGEN == 0 {
            return;
        }
        // The analog source needs the PLL's 48 MHz output (RM0090 24.3.2).
        if self.rcc.clk48 == 0 {
            self.rng.sr |= RNG_SR_CECS | RNG_SR_CEIS;
        } else {
            let s = &mut self.rng.state;
            *s ^= *s << 13;
            *s ^= *s >> 7;
            *s ^= *s << 17;
            self.rng.dr = (*s >> 16) as u32;
            self.rng.sr |= RNG_SR_DRDY;
        }
        self.rng_irq();
    }
    pub fn rng_read(&mut self, off: u32) -> Option<u32> {
        Some(match off {
            O_RNG_CR => self.rng.cr,
            O_RNG_SR => self.rng.sr,
            O_RNG_DR => {
                let v = if self.rng.sr & RNG_SR_DRDY != 0 { self.rng.dr } else { 0 };
                if self.rng.sr & RNG_SR_DRDY != 0 {
                    self.rng.sr &= !RNG_SR_DRDY;
                    self.rng_start();
                    self.rng_irq();
                }
                v
            }
            _ => return None,
        })
    }
    pub fn rng_write(&mut self, off: u32, v: u32) -> bool {
        match off {
            O_RNG_CR => {
                let on = v & RNG_CR_RNGEN != 0 && self.rng.cr & RNG_CR_RNGEN == 0;
                self.rng.cr = v & (RNG_CR_RNGEN | RNG_CR_IE);
                if on {
                    self.rng_start();
                }
                self.rng_irq();
            }
            // Interrupt status bits clear when written with 0.
            O_RNG_SR => {
                self.rng.sr &= v | !(RNG_SR_CEIS | RNG_SR_SEIS);
                self.rng_irq();
            }
            _ => return false,
        }
        true
    }

    // DBGMCU: identity, and which clocks go on while a debugger halts the core.

    pub fn dbg_read(&mut self, off: u32) -> u32 {
        match off {
            O_DBGMCU_IDCODE => self.part.idcode,
            O_DBGMCU_CR => self.dbg.cr,
            f4::O_DBGMCU_APB1FZ if self.part.f4() => self.dbg.fz[0],
            f4::O_DBGMCU_APB2FZ if self.part.f4() => self.dbg.fz[1],
            _ => {
                self.unmodelled(0xe004_2000 + off, None);
                0
            }
        }
    }
    pub fn dbg_write(&mut self, off: u32, v: u32) {
        match off {
            O_DBGMCU_CR => self.dbg.cr = v,
            f4::O_DBGMCU_APB1FZ if self.part.f4() => self.dbg.fz[0] = v,
            f4::O_DBGMCU_APB2FZ if self.part.f4() => self.dbg.fz[1] = v,
            _ => self.unmodelled(0xe004_2000 + off, Some(v)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_mpeg2_variant() {
        // CRC-32/MPEG-2 of "12345678" fed as two big-endian words.
        let c = crc_word(crc_word(!0, 0x3132_3334), 0x3536_3738);
        let bitwise = b"12345678".iter().fold(!0u32, |mut c, b| {
            c ^= (*b as u32) << 24;
            for _ in 0..8 {
                c = if c >> 31 != 0 { c << 1 ^ 0x04c1_1db7 } else { c << 1 };
            }
            c
        });
        assert_eq!(c, bitwise);
    }
}
