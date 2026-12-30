//! Two-channel DAC. The board has no analog event for it yet, so the output
//! voltage can only be asked for (`dac_volts`).

use crate::bus::Bus;
use crate::data::Data;

pub struct Dac {
    cr: u32,
    dhr: [u32; 2],
    dor: [u32; 2],
    sr: u32,
    req: [u128; 2],
    irq: Option<usize>,
}

impl Dac {
    pub fn new(d: &Data) -> Dac {
        Dac {
            cr: 0,
            dhr: [0; 2],
            dor: [0; 2],
            sr: 0,
            req: [1, 2].map(|c| d.req(&format!("DAC_DAC{c}")) | d.req(&format!("DAC_CH{c}"))),
            irq: d.irq("TIM6_DAC"),
        }
    }
    /// Timer whose TRGO converts channel `c` (RM0090 table 74).
    fn timer(&self, c: usize) -> Option<u8> {
        let r = self.cr >> (16 * c);
        (r & 5 == 5)
            .then(|| [6, 8, 7, 5, 2, 4, 0, 0][(r >> 3 & 7) as usize])
            .filter(|t| *t != 0)
    }
}

impl Bus {
    pub fn dac_reset(&mut self) {
        self.dac = Dac::new(self.d);
    }
    pub fn dac_wants_trgo(&self, n: u8) -> bool {
        (0..2).any(|c| self.dac.timer(c) == Some(n))
    }
    pub fn dac_trgo(&mut self, n: u8) {
        for c in 0..2 {
            if self.dac.timer(c) == Some(n) {
                self.dac_convert(c);
            }
        }
    }
    fn dac_convert(&mut self, c: usize) {
        self.dac.dor[c] = self.dac.dhr[c];
        // DMAEN; a request nobody served in time is an underrun.
        if self.dac.cr >> (16 * c + 12) & 1 != 0 {
            if self.dreq & self.dac.req[c] != 0 {
                self.dac.sr |= 1 << (16 * c + 13);
            }
            self.dreq |= self.dac.req[c];
        }
        self.dac_irq();
    }
    fn dac_irq(&mut self) {
        let on = (0..2).any(|c| self.dac.sr >> (16 * c + 13) & 1 != 0 && self.dac.cr >> (16 * c + 13) & 1 != 0);
        if let Some(v) = self.dac.irq {
            self.set_irq_from(v, 0, on);
        }
    }
    pub fn dac_read(&mut self, off: u32) -> Option<u32> {
        let d = &self.dac;
        Some(match off {
            0x00 => d.cr,
            0x04 => 0,
            0x08 | 0x14 => d.dhr[(off as usize - 8) / 12],
            0x0c | 0x18 => d.dhr[(off as usize - 0x0c) / 12] << 4,
            0x10 | 0x1c => d.dhr[(off as usize - 0x10) / 12] >> 4,
            0x20 => d.dhr[0] | d.dhr[1] << 16,
            0x24 => d.dhr[0] << 4 | d.dhr[1] << 20,
            0x28 => d.dhr[0] >> 4 | d.dhr[1] >> 4 << 8,
            0x2c | 0x30 => d.dor[(off as usize - 0x2c) / 4],
            0x34 => d.sr,
            _ => return None,
        })
    }
    pub fn dac_write(&mut self, off: u32, v: u32) -> bool {
        let d = &mut self.dac;
        let mut hit = 0;
        match off {
            0x00 => {
                d.cr = v & 0x3fff_3fff;
                for i in 0..self.tim.len() {
                    self.tim_rearm(i);
                }
                self.dac_irq();
                return true;
            }
            0x04 => {
                for c in 0..2 {
                    if v >> c & 1 != 0 && d.cr >> (16 * c) & 0x3d == 0x3d {
                        d.dor[c] = d.dhr[c];
                    }
                }
                return true;
            }
            0x08 | 0x14 => (d.dhr[(off as usize - 8) / 12], hit) = (v & 0xfff, 1 << ((off - 8) / 12)),
            0x0c | 0x18 => (d.dhr[(off as usize - 0x0c) / 12], hit) = (v >> 4 & 0xfff, 1 << ((off - 0x0c) / 12)),
            0x10 | 0x1c => (d.dhr[(off as usize - 0x10) / 12], hit) = ((v & 0xff) << 4, 1 << ((off - 0x10) / 12)),
            0x20 => (d.dhr, hit) = ([v & 0xfff, v >> 16 & 0xfff], 3),
            0x24 => (d.dhr, hit) = ([v >> 4 & 0xfff, v >> 20], 3),
            0x28 => (d.dhr, hit) = ([(v & 0xff) << 4, (v >> 8 & 0xff) << 4], 3),
            0x34 => d.sr &= !v,
            _ => return false,
        }
        // Without a trigger the output follows at once.
        for c in 0..2 {
            if hit >> c & 1 != 0 && d.cr >> (16 * c + 2) & 1 == 0 {
                d.dor[c] = d.dhr[c];
            }
        }
        true
    }
}
