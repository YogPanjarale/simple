//! Interrupt matrix and CPU interrupt controller.
//!
//! Any source can be mapped to any of 31 CPU interrupts. A CPU interrupt is
//! level or edge triggered, has a priority from 1 to 15 and is taken when that
//! is at least the threshold. ESP32-C3 has the controller beside the matrix;
//! ESP32-C6 has it in a PLIC, where the `mie` CSR gates each line as well.

use crate::reg::Regs;
use crate::regs::*;
use crate::sys::Sys;

pub struct Intc {
    c6: bool,
    /// Source to CPU interrupt.
    map: [u8; 128],
    sources: u32,
    pub enable: u32,
    /// 1: edge triggered.
    edge: u32,
    latch: u32,
    level: u32,
    prio: [u8; 32],
    pub thresh: u32,
    /// The enable mask of the processor itself.
    pub mie: u32,
    rest: Regs,
}

impl Intc {
    pub fn new(s: &Sys) -> Intc {
        Intc {
            c6: s.c6(),
            map: [0; 128],
            sources: if s.c6() { 77 } else { 62 },
            enable: 0,
            edge: 0,
            latch: 0,
            level: 0,
            prio: [0; 32],
            thresh: 0,
            mie: 0,
            rest: Regs::new(
                s.table,
                if s.c6() { "INTERRUPT_MATRIX" } else { "INTERRUPT_CORE0" },
                0x800,
            ),
        }
    }

    pub fn reset(&mut self) {
        (
            self.map,
            self.enable,
            self.edge,
            self.latch,
            self.level,
            self.prio,
            self.thresh,
        ) = ([0; 128], 0, 0, 0, 0, [0; 32], 0);
        self.rest.reset();
    }

    /// Follow the sources; true if any CPU interrupt line moved.
    pub fn update(&mut self, irq: u128) {
        let (mut lines, mut left) = (0u32, irq);
        while left != 0 {
            let i = left.trailing_zeros();
            left &= left - 1;
            lines |= 1 << self.map[i as usize];
        }
        // Line 0 is "not connected".
        lines &= !1;
        self.latch |= lines & !self.level & self.edge;
        self.level = lines;
    }

    pub fn pending(&self) -> u32 {
        (self.level & !self.edge) | (self.latch & self.edge)
    }

    /// The interrupt to take now.
    pub fn best(&self) -> Option<u32> {
        let mut p = self.pending() & self.enable;
        if self.c6 {
            p &= self.mie;
        }
        let mut best: Option<(u8, u32)> = None;
        while p != 0 {
            let i = p.trailing_zeros();
            p &= p - 1;
            let pr = self.prio[i as usize];
            if pr != 0 && pr as u32 >= self.thresh && best.is_none_or(|b| pr > b.0) {
                best = Some((pr, i));
            }
        }
        best.map(|b| b.1)
    }

    /// Anything enabled is pending: ends WFI whatever the threshold says.
    pub fn wakes(&self) -> bool {
        self.pending() & self.enable & if self.c6 { self.mie } else { !0 } != 0
    }

    pub fn read(&mut self, s: &mut Sys, off: u32) -> u32 {
        let status = if self.c6 {
            c6::INTMTX_CORE0_INT_STATUS_REG_0_REG
        } else {
            c3::INTERRUPT_CORE0_INTR_STATUS_0_REG
        };
        if off / 4 < self.sources {
            return self.map[off as usize / 4] as u32;
        }
        if off >= status && off < status + if self.c6 { 12 } else { 8 } {
            return (s.irq >> (8 * (off - status))) as u32;
        }
        if self.c6 {
            return self.rest[off];
        }
        match off {
            c3::INTERRUPT_CORE0_CPU_INT_ENABLE_REG => self.enable,
            c3::INTERRUPT_CORE0_CPU_INT_TYPE_REG => self.edge,
            c3::INTERRUPT_CORE0_CPU_INT_CLEAR_REG => self.rest[off],
            c3::INTERRUPT_CORE0_CPU_INT_EIP_STATUS_REG => self.pending(),
            c3::INTERRUPT_CORE0_CPU_INT_THRESH_REG => self.thresh,
            c3::INTERRUPT_CORE0_CPU_INT_PRI_0_REG..c3::INTERRUPT_CORE0_CPU_INT_THRESH_REG => {
                self.prio[(off - c3::INTERRUPT_CORE0_CPU_INT_PRI_0_REG) as usize / 4] as u32
            }
            _ => self.rest[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        s.irq_dirty = true;
        s.end = true;
        if off / 4 < self.sources {
            self.map[off as usize / 4] = (v & 31) as u8;
            return;
        }
        if self.c6 {
            self.rest.store(off, v);
            return;
        }
        match off {
            c3::INTERRUPT_CORE0_CPU_INT_ENABLE_REG => self.enable = v & !1,
            c3::INTERRUPT_CORE0_CPU_INT_TYPE_REG => self.set_edge(v),
            c3::INTERRUPT_CORE0_CPU_INT_CLEAR_REG => {
                self.latch &= !v;
                self.rest[off] = v;
            }
            c3::INTERRUPT_CORE0_CPU_INT_THRESH_REG => self.thresh = v & 15,
            c3::INTERRUPT_CORE0_CPU_INT_PRI_0_REG..c3::INTERRUPT_CORE0_CPU_INT_THRESH_REG => {
                self.prio[(off - c3::INTERRUPT_CORE0_CPU_INT_PRI_0_REG) as usize / 4] = (v & 15) as u8
            }
            _ => {
                self.rest.store(off, v);
            }
        }
    }

    fn set_edge(&mut self, v: u32) {
        self.latch &= v;
        self.edge = v;
    }

    /// ESP32-C6 PLIC, machine-mode half.
    pub fn plic_read(&self, off: u32) -> u32 {
        match off {
            c6::PLIC_MXINT_ENABLE_REG => self.enable,
            c6::PLIC_MXINT_TYPE_REG => self.edge,
            c6::PLIC_EMIP_STATUS_REG => self.pending(),
            c6::PLIC_MXINT0_PRI_REG..c6::PLIC_MXINT_THRESH_REG => {
                self.prio[(off - c6::PLIC_MXINT0_PRI_REG) as usize / 4] as u32
            }
            c6::PLIC_MXINT_THRESH_REG => self.thresh,
            c6::PLIC_MXINT_CLAIM_REG => self.best().unwrap_or(0),
            _ => 0,
        }
    }
    pub fn plic_write(&mut self, s: &mut Sys, off: u32, v: u32) {
        s.irq_dirty = true;
        s.end = true;
        match off {
            c6::PLIC_MXINT_ENABLE_REG => self.enable = v & !1,
            c6::PLIC_MXINT_TYPE_REG => self.set_edge(v),
            c6::PLIC_MXINT_CLEAR_REG => self.latch &= !v,
            c6::PLIC_MXINT0_PRI_REG..c6::PLIC_MXINT_THRESH_REG => {
                self.prio[(off - c6::PLIC_MXINT0_PRI_REG) as usize / 4] = (v & 15) as u8
            }
            c6::PLIC_MXINT_THRESH_REG => self.thresh = v & 15,
            _ => {}
        }
    }
}
