//! ASSIST_DEBUG: program counter at the last reset ("Saved PC" of the mask
//! ROM) and the stack pointer monitor behind ESP-IDF's stack guard. Same
//! registers on both chips. The memory area monitors only hold their values.

use crate::reg::Regs;
use crate::regs::*;
use crate::sys::Sys;

const SPILL: u32 = ASSIST_DEBUG_CORE_0_SP_SPILL_MIN_ENA.mask() | ASSIST_DEBUG_CORE_0_SP_SPILL_MAX_ENA.mask();

pub struct Assist {
    r: Regs,
    raw: u32,
    saved: u32,
    src: u8,
    /// Stack pointer monitor is on.
    pub guard: bool,
}

impl Assist {
    pub fn new(s: &Sys) -> Assist {
        Assist {
            r: Regs::new(s.table, "ASSIST_DEBUG", 0x100),
            raw: 0,
            saved: 0,
            src: if s.c6() {
                c6::ETS_ASSIST_DEBUG_INTR_SOURCE
            } else {
                c3::ETS_ASSIST_DEBUG_INTR_SOURCE
            },
            guard: false,
        }
    }

    /// `pc` is where the core was, or 0 after a power cycle.
    pub fn reset(&mut self, s: &mut Sys, pc: u32) {
        if pc == 0
            || self
                .r
                .on(ASSIST_DEBUG_CORE_0_RCD_EN_REG, ASSIST_DEBUG_CORE_0_RCD_RECORDEN)
        {
            self.saved = pc;
        }
        self.r.reset();
        self.raw = 0;
        self.guard = false;
        self.irq(s);
    }

    fn irq(&self, s: &mut Sys) {
        s.set_irq(self.src, self.raw & self.r[ASSIST_DEBUG_CORE_0_INTR_RLS_REG] != 0);
    }

    /// Called whenever the core stops, not after every instruction.
    pub fn check(&mut self, s: &mut Sys, sp: u32, pc: u32) {
        let (lo, hi) = (
            self.r[ASSIST_DEBUG_CORE_0_SP_MIN_REG],
            self.r[ASSIST_DEBUG_CORE_0_SP_MAX_REG],
        );
        let mut hit = 0;
        if sp < lo {
            hit |= ASSIST_DEBUG_CORE_0_SP_SPILL_MIN_ENA.mask();
        }
        if sp > hi {
            hit |= ASSIST_DEBUG_CORE_0_SP_SPILL_MAX_ENA.mask();
        }
        hit &= self.r[ASSIST_DEBUG_CORE_0_INTR_ENA_REG] & !self.raw;
        if hit != 0 {
            self.raw |= hit;
            self.r[ASSIST_DEBUG_CORE_0_SP_PC_REG] = pc;
            self.irq(s);
        }
    }

    pub fn read(&mut self, off: u32) -> u32 {
        match off {
            ASSIST_DEBUG_CORE_0_INTR_RAW_REG => self.raw,
            ASSIST_DEBUG_CORE_0_RCD_PDEBUGPC_REG => self.saved,
            _ => self.r[off & 0xfc],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        match off {
            ASSIST_DEBUG_CORE_0_INTR_CLR_REG => self.raw &= !v,
            _ => {
                self.r.store(off & 0xfc, v);
            }
        }
        self.guard = self.r[ASSIST_DEBUG_CORE_0_INTR_ENA_REG] & SPILL != 0;
        self.irq(s);
    }
}
