//! Control and status registers: the standard ones of machine mode, and the hook for those
//! that a chip adds. Volume II, "Machine-Level CSRs".

use crate::cpu::Cpu;

/// Control registers of a chip. It is asked before the standard registers and may replace
/// them. `cycles` is the time of the core, for counters of its own.
pub trait ChipCsrs {
    /// `None` if the chip does not have this register.
    fn read(&mut self, _number: u16, _cycles: u64) -> Option<u32> {
        None
    }

    /// `false` if the chip does not have this register.
    fn write(&mut self, _number: u16, _value: u32, _cycles: u64) -> bool {
        false
    }
}

/// A chip without registers of its own.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoChipCsrs;

impl ChipCsrs for NoChipCsrs {}

pub(crate) const MSTATUS_MIE: u32 = 1 << 3;
pub(crate) const MSTATUS_MPIE: u32 = 1 << 7;
/// Previous privilege; without user mode it always reads as machine mode.
const MSTATUS_MPP: u32 = 3 << 11;

const MSTATUS: u16 = 0x300;
const MISA: u16 = 0x301;
const MIE: u16 = 0x304;
const MTVEC: u16 = 0x305;
const MSTATUSH: u16 = 0x310;
const MCOUNTINHIBIT: u16 = 0x320;
const MHPMEVENT3: u16 = 0x323;
const MHPMEVENT31: u16 = 0x33f;
const MSCRATCH: u16 = 0x340;
const MEPC: u16 = 0x341;
const MCAUSE: u16 = 0x342;
const MTVAL: u16 = 0x343;
const MIP: u16 = 0x344;
const MCYCLE: u16 = 0xb00;
const MINSTRET: u16 = 0xb02;
const MHPMCOUNTER3: u16 = 0xb03;
const MHPMCOUNTER31: u16 = 0xb1f;
const MCYCLEH: u16 = 0xb80;
const MINSTRETH: u16 = 0xb82;
const MHPMCOUNTER3H: u16 = 0xb83;
const MHPMCOUNTER31H: u16 = 0xb9f;
const CYCLE: u16 = 0xc00;
const INSTRET: u16 = 0xc02;
const CYCLEH: u16 = 0xc80;
const INSTRETH: u16 = 0xc82;
const MVENDORID: u16 = 0xf11;
const MIMPID: u16 = 0xf13;
const MHARTID: u16 = 0xf14;
const MCONFIGPTR: u16 = 0xf15;

fn with_low(value: u64, low: u32) -> u64 {
    value & !0xffff_ffff | low as u64
}

fn with_high(value: u64, high: u32) -> u64 {
    value & 0xffff_ffff | (high as u64) << 32
}

impl<C: ChipCsrs> Cpu<C> {
    fn mcycle(&self) -> u64 {
        self.cycles.wrapping_add(self.mcycle_offset)
    }

    /// The counter shall hold `value` once the writing instruction is over, so the cost of
    /// that instruction is taken off: volume I, "CSR Access Ordering".
    fn set_mcycle(&mut self, value: u64) {
        let end = self.cycles + self.costs.other as u64;
        self.mcycle_offset = value.wrapping_sub(end);
    }

    pub(crate) fn read_csr(&mut self, number: u16) -> Option<u32> {
        if let Some(value) = self.chip.read(number, self.cycles) {
            return Some(value);
        }
        Some(match number {
            MSTATUS => self.mstatus | MSTATUS_MPP,
            MISA => self.misa(),
            MIE => self.mie,
            MTVEC => self.mtvec,
            MSCRATCH => self.mscratch,
            MEPC => self.mepc,
            MCAUSE => self.mcause,
            MTVAL => self.mtval,
            MIP => self.lines & self.interrupts,
            MCYCLE | CYCLE => self.mcycle() as u32,
            MCYCLEH | CYCLEH => (self.mcycle() >> 32) as u32,
            MINSTRET | INSTRET => self.minstret as u32,
            MINSTRETH | INSTRETH => (self.minstret >> 32) as u32,
            MHARTID => self.hart_id,
            // They must exist, but may be read-only zero.
            MVENDORID..=MIMPID | MCONFIGPTR | MSTATUSH | MCOUNTINHIBIT => 0,
            MHPMEVENT3..=MHPMEVENT31 => 0,
            MHPMCOUNTER3..=MHPMCOUNTER31 | MHPMCOUNTER3H..=MHPMCOUNTER31H => 0,
            _ => return None,
        })
    }

    pub(crate) fn write_csr(&mut self, number: u16, value: u32) -> Option<()> {
        // The top two bits of the number mark a read-only register: volume II, "CSR Address
        // Mapping Conventions".
        if number >> 10 == 3 {
            return None;
        }
        if self.chip.write(number, value, self.cycles) {
            return Some(());
        }
        match number {
            MSTATUS => self.mstatus = value & (MSTATUS_MIE | MSTATUS_MPIE),
            MIE => self.mie = value & self.interrupts,
            // Modes 2 and 3 are reserved; bit 1 stays zero.
            MTVEC => self.mtvec = value & !2 | self.always_vectored as u32,
            MSCRATCH => self.mscratch = value,
            MEPC => self.mepc = value & !1,
            MCAUSE => self.mcause = value,
            MTVAL => self.mtval = value,
            MCYCLE => self.set_mcycle(with_low(self.mcycle(), value)),
            MCYCLEH => self.set_mcycle(with_high(self.mcycle(), value)),
            // The write replaces the increment by the writing instruction itself.
            MINSTRET => self.minstret = with_low(self.minstret, value).wrapping_sub(1),
            MINSTRETH => self.minstret = with_high(self.minstret, value).wrapping_sub(1),
            // The rest cannot be changed; an unknown register is an illegal instruction.
            _ => return self.read_csr(number).map(|_| ()),
        }
        Some(())
    }

    fn misa(&self) -> u32 {
        let letter = |c: u8, present: bool| (present as u32) << (c - b'A');
        let ext = &self.extensions;
        let rv32 = 1 << 30;
        rv32 | letter(b'I', true)
            | letter(b'M', true)
            | letter(b'C', true)
            | letter(b'A', ext.a)
            | letter(b'B', ext.zba && ext.zbb && ext.zbs)
    }
}
