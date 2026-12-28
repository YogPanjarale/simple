//! Special and user registers, by the numbers of section "Special Registers".

use crate::cpu::{Cpu, EDGE_INTERRUPTS, PS_FIELDS, SOFTWARE_INTERRUPTS, TIMER_INTERRUPT};
use crate::decode::TlbOp;

/// ATOMCTL after a reset, section "The Atomic Operation Control Register". Nothing obeys it.
const ATOMCTL_RESET: u32 = 0x28;

/// VECBASE after a reset, XCHAL_VECBASE_RESET_VADDR.
const VECBASE_RESET: u32 = 0x4000_0000;

/// Special registers that only RSR, WSR, XSR and exceptions use.
#[derive(Clone, Debug, Default)]
pub struct Special {
    /// By interrupt level, from 1.
    pub epc: [u32; 8],
    /// By interrupt level, from 2.
    pub eps: [u32; 8],
    /// By interrupt level, from 1.
    pub excsave: [u32; 8],
    pub depc: u32,
    pub exccause: u32,
    pub excvaddr: u32,
    pub vecbase: u32,
    pub debugcause: u32,
    pub ccompare: [u32; 3],
    pub misc: [u32; 4],
    pub prid: u32,
    /// The attribute of each 512 MiB of addresses, for instructions and for data. Nothing obeys
    /// it.
    pub region_attributes: [[u8; 8]; 2],

    // Kept without an effect.
    litbase: u32,
    memctl: u32,
    atomctl: u32,
    eraccess: u32,
    ibreakenable: u32,
    ibreaka: [u32; 2],
    dbreaka: [u32; 2],
    dbreakc: [u32; 2],
    icount: u32,
    icountlevel: u32,
    pub(crate) ddr: u32,
    /// F64R_LO, F64R_HI and F64S of the ESP32.
    double: [u32; 3],
    expstate: u32,
}

impl Special {
    pub(crate) fn after_reset(prid: u32) -> Special {
        Special {
            vecbase: VECBASE_RESET,
            prid,
            atomctl: ATOMCTL_RESET,
            region_attributes: [[2; 8]; 2],
            ..Special::default()
        }
    }
}

impl Cpu {
    /// Reads a special register; `None` if the core has none with this number.
    pub fn read_special(&self, number: u8) -> Option<u32> {
        let special = &self.special;
        let index = number as usize;
        let lx7 = self.config.lx7;
        Some(match number {
            0 => self.loop_begin,
            1 => self.loop_end,
            2 => self.loop_count,
            3 => self.sar as u32,
            4 => self.booleans as u32,
            5 => special.litbase,
            12 => self.scompare1,
            16 => self.accumulator as u32,
            17 => (self.accumulator >> 32) as u32,
            32..=35 => self.mac[index - 32],
            72 => self.window_base as u32,
            73 => self.window_start as u32,
            95 if lx7 => special.eraccess,
            96 => special.ibreakenable,
            97 => special.memctl,
            99 => special.atomctl,
            104 => special.ddr,
            128 | 129 => special.ibreaka[index - 128],
            144 | 145 => special.dbreaka[index - 144],
            160 | 161 => special.dbreakc[index - 160],
            // CONFIGID0 and CONFIGID1: XCHAL_HW_CONFIGID0 and 1 in core-isa.h.
            176 if lx7 => 0xc2f0_fffe,
            176 => 0xc2bc_fffe,
            208 if lx7 => 0x2309_0f1f,
            208 => 0x1cc5_fe96,
            177..=183 => special.epc[index - 176],
            192 => special.depc,
            194..=199 => special.eps[index - 192],
            209..=215 => special.excsave[index - 208],
            224 => self.cpenable as u32,
            226 => self.pending,
            228 => self.enabled,
            230 => self.ps,
            231 => special.vecbase,
            232 => special.exccause,
            233 => special.debugcause,
            234 => self.ccount(),
            235 => special.prid,
            236 => special.icount,
            237 => special.icountlevel,
            238 => special.excvaddr,
            240..=242 => special.ccompare[index - 240],
            244..=247 => special.misc[index - 244],
            _ => return None,
        })
    }

    /// Writes a special register; `None` if the core has none with this number.
    pub fn write_special(&mut self, number: u8, value: u32) -> Option<()> {
        let index = number as usize;
        let special = &mut self.special;
        match number {
            0 => self.loop_begin = value,
            1 => self.loop_end = value,
            2 => self.loop_count = value,
            3 => self.sar = value as u8 & 63,
            4 => self.booleans = value as u16,
            5 => special.litbase = value & 0xffff_f001,
            12 => self.scompare1 = value,
            16 => self.accumulator = self.accumulator & !0xffff_ffff | value as i64,
            17 => self.accumulator = (value as i8 as i64) << 32 | self.accumulator & 0xffff_ffff,
            32..=35 => self.mac[index - 32] = value,
            72 => self.window_base = value as u8 & 15,
            73 => self.window_start = value as u16,
            // MMID, for trace tools.
            89 => {}
            95 if self.config.lx7 => special.eraccess = value & 0xffff,
            96 => special.ibreakenable = value & 3,
            97 => special.memctl = value,
            99 => special.atomctl = value & 63,
            104 => special.ddr = value,
            128 | 129 => special.ibreaka[index - 128] = value,
            144 | 145 => special.dbreaka[index - 144] = value,
            160 | 161 => special.dbreakc[index - 160] = value & 0xc000_003f,
            // Read only: CONFIGID0 and DEBUGCAUSE.
            176 | 233 => {}
            177..=183 => special.epc[index - 176] = value,
            192 => special.depc = value,
            194..=199 => special.eps[index - 192] = value & PS_FIELDS,
            209..=215 => special.excsave[index - 208] = value,
            224 => self.cpenable = value as u8,
            // INTSET and INTCLEAR
            226 => self.pending |= value & SOFTWARE_INTERRUPTS,
            227 => self.pending &= !(value & (SOFTWARE_INTERRUPTS | EDGE_INTERRUPTS)),
            228 => self.enabled = value,
            230 => self.ps = value & PS_FIELDS,
            231 => special.vecbase = value & !0x3ff,
            232 => special.exccause = value & 63,
            234 => {
                self.ccount_offset = value.wrapping_sub(self.cycles as u32);
                for timer in 0..3 {
                    if self.timer_due[timer] != u64::MAX {
                        self.arm(timer);
                    }
                }
            }
            236 => special.icount = value,
            237 => special.icountlevel = value & 15,
            238 => special.excvaddr = value,
            240..=242 => {
                let timer = index - 240;
                special.ccompare[timer] = value;
                // Writing is also how a handler ends the interrupt.
                self.pending &= !(1 << TIMER_INTERRUPT[timer]);
                self.arm(timer);
            }
            244..=247 => special.misc[index - 244] = value,
            _ => return None,
        }
        Some(())
    }

    /// Finds the cycle at which CCOUNT will match the timer.
    fn arm(&mut self, timer: usize) {
        let distance = match self.special.ccompare[timer].wrapping_sub(self.ccount()) {
            0 => 1 << 32,
            distance => distance as u64,
        };
        self.timer_due[timer] = self.cycles + distance;
    }

    pub(crate) fn read_user(&mut self, number: u8) -> Option<u32> {
        let lx6 = !self.config.lx7;
        Some(match number {
            230 if lx6 => self.special.expstate,
            231 => self.threadptr,
            232 => self.fcr,
            233 => {
                let what = "FSR exception flags (always read as written)";
                self.unmodelled.get_or_insert((self.pc, what));
                self.fsr
            }
            234..=236 if lx6 => self.special.double[number as usize - 234],
            _ => return None,
        })
    }

    pub(crate) fn write_user(&mut self, number: u8, value: u32) -> Option<()> {
        let lx6 = !self.config.lx7;
        match number {
            230 if lx6 => self.special.expstate = value,
            231 => self.threadptr = value,
            232 => self.fcr = value & 0x0fff_ffff,
            233 => self.fsr = value & 0xffff_ff80,
            234..=236 if lx6 => self.special.double[number as usize - 234] = value,
            _ => return None,
        }
        Some(())
    }

    /// Section "Region Translation Option": each 512 MiB has one entry, always in the way that
    /// is asked for. Returns what goes to the register `t`.
    pub(crate) fn tlb(&mut self, op: TlbOp, data: bool, address: u32, value: u32) -> Option<u32> {
        let page = address & 0xe000_0000;
        let attribute = &mut self.special.region_attributes[data as usize][(address >> 29) as usize];
        match op {
            TlbOp::ReadPage => Some(page),
            TlbOp::ReadAttribute => Some(page | *attribute as u32),
            TlbOp::Probe => Some(page | address >> 29 | if data { 0x10 } else { 0x08 }),
            TlbOp::Write => {
                *attribute = value as u8 & 15;
                None
            }
            TlbOp::Invalidate => None,
        }
    }
}
