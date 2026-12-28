//! The core: registers, traps, interrupts and the execution of one instruction.

use crate::csr::{ChipCsrs, NoChipCsrs, MSTATUS_MIE, MSTATUS_MPIE};
use crate::decode::{decode, AfterPop, Compare, CsrOp, Extensions, Instr};
use crate::Op;
use silicon::core::{Bus, Processor, Stop};
use silicon::mem::Fault;

/// Cycles of each kind of instruction, without the wait cycles of the bus. The defaults are
/// one cycle per instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Costs {
    pub load: u32,
    pub store: u32,
    pub atomic: u32,
    pub multiply: u32,
    pub divide: u32,
    pub jump: u32,
    pub branch_taken: u32,
    pub branch_not_taken: u32,
    pub other: u32,
    /// Added to `load` or `store` for each register after the first in cm.push and cm.pop.
    pub next_register: u32,
    /// Added when a trap is taken.
    pub trap: u32,
}

impl Default for Costs {
    fn default() -> Costs {
        Costs {
            load: 1,
            store: 1,
            atomic: 1,
            multiply: 1,
            divide: 1,
            jump: 1,
            branch_taken: 1,
            branch_not_taken: 1,
            other: 1,
            next_register: 0,
            trap: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Exception {
    cause: u32,
    value: u32,
    bus: Option<Fault>,
}

// Volume II, table "Machine cause (mcause) register values after trap".
const FETCH_MISALIGNED: u32 = 0;
const FETCH_FAULT: u32 = 1;
const ILLEGAL: u32 = 2;
const BREAKPOINT: u32 = 3;
const LOAD_MISALIGNED: u32 = 4;
const LOAD_FAULT: u32 = 5;
const STORE_MISALIGNED: u32 = 6;
const STORE_FAULT: u32 = 7;
const ECALL_FROM_MACHINE: u32 = 11;

const RA: u8 = 1;
const SP: u8 = 2;
const A0: u8 = 10;
const A1: u8 = 11;
/// ra and s0 to s11, in the order in which cm.push and cm.pop count them.
const SAVED: [u8; 13] = [RA, 8, 9, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];

/// Words decoded lately. What a word means depends on nothing but the word, so that code
/// which changes in memory cannot make an entry wrong.
#[derive(Clone, Copy, Debug)]
struct Decoded {
    word: u32,
    instr: Option<Instr>,
}

const DECODED: usize = 1024;

#[derive(Clone, Debug)]
pub struct Cpu<C: ChipCsrs = NoChipCsrs> {
    /// x0 is always zero.
    pub x: [u32; 32],
    pub pc: u32,
    pub cycles: u64,
    /// Interrupt lines, as the bus last reported them. The bit number is the cause: 3 software, 7 timer,
    /// 11 external, the others belong to the chip.
    pub lines: u32,
    /// The lines that this core has.
    pub interrupts: u32,
    /// The address of the last lr.w. Whoever else writes to that word has to clear this.
    pub reservation: Option<u32>,
    pub mstatus: u32,
    pub mie: u32,
    pub mtvec: u32,
    /// The mode bit of mtvec is fixed to vectored; set `mtvec` to 1 at reset, too.
    pub always_vectored: bool,
    pub mscratch: u32,
    pub mepc: u32,
    pub mcause: u32,
    pub mtval: u32,
    pub minstret: u64,
    pub hart_id: u32,
    pub costs: Costs,
    /// An interrupt that the controller of the chip does not let through yet. It ends wfi all the
    /// same.
    pub held_back: bool,
    pub chip: C,
    pub(crate) extensions: Extensions,
    pub(crate) mcycle_offset: u64,
    waiting: bool,
    stop_at: Vec<u32>,
    /// The breakpoint at `pc` has been reported; the next step passes it.
    reported: bool,
    decoded: Box<[Decoded; DECODED]>,
}

impl<C: ChipCsrs> Cpu<C> {
    pub fn new(pc: u32, extensions: Extensions, chip: C) -> Cpu<C> {
        Cpu {
            x: [0; 32],
            pc,
            cycles: 0,
            lines: 0,
            // Volume II, "Machine Interrupt (mip and mie) Registers": bits 16 and up are free.
            interrupts: 0xffff_0888,
            reservation: None,
            mstatus: 0,
            mie: 0,
            mtvec: 0,
            always_vectored: false,
            mscratch: 0,
            mepc: 0,
            mcause: 0,
            mtval: 0,
            minstret: 0,
            hart_id: 0,
            extensions,
            costs: Costs::default(),
            held_back: false,
            chip,
            mcycle_offset: 0,
            waiting: false,
            stop_at: Vec::new(),
            reported: false,
            // All zeros is the defined illegal instruction, so this entry is true.
            decoded: Box::new([Decoded { word: 0, instr: None }; DECODED]),
        }
    }

    /// Ends a wfi, as a reset does.
    pub fn wake_up(&mut self) {
        self.waiting = false;
    }

    fn pending(&self) -> u32 {
        self.lines & self.mie & self.interrupts
    }

    /// Volume II, "Privilege and Global Interrupt-Enable Stack in mstatus register".
    fn trap(&mut self, cause: u32, value: u32, vector: u32) {
        self.mepc = self.pc;
        self.mcause = cause;
        self.mtval = value;
        self.mstatus = if self.mstatus & MSTATUS_MIE != 0 {
            MSTATUS_MPIE
        } else {
            0
        };
        self.pc = (self.mtvec & !3).wrapping_add(vector);
        self.reported = false;
        self.cycles += self.costs.trap as u64;
    }

    #[inline(always)]
    fn get(&self, register: u8) -> u32 {
        self.x[register as usize & 31]
    }

    #[inline(always)]
    fn set(&mut self, register: u8, value: u32) {
        self.x[register as usize & 31] = value;
        self.x[0] = 0;
    }

    #[inline(always)]
    fn fetch(&mut self, bus: &mut impl Bus, addr: u32) -> Result<u32, Exception> {
        match bus.fetch(addr) {
            Ok((half, wait)) => {
                self.cycles += wait as u64;
                Ok(half as u32)
            }
            Err(fault) => Err(exception(fault, FETCH_MISALIGNED, FETCH_FAULT, addr)),
        }
    }

    #[inline(always)]
    fn load(&mut self, bus: &mut impl Bus, addr: u32, size: u32) -> Result<u32, Exception> {
        match bus.read(addr, size) {
            Ok((value, wait)) => {
                self.cycles += wait as u64;
                Ok(value)
            }
            Err(fault) => Err(exception(fault, LOAD_MISALIGNED, LOAD_FAULT, addr)),
        }
    }

    #[inline(always)]
    fn store(&mut self, bus: &mut impl Bus, addr: u32, size: u32, value: u32) -> Result<(), Exception> {
        match bus.write(addr, size, value) {
            Ok(wait) => {
                self.cycles += wait as u64;
                Ok(())
            }
            Err(fault) => Err(exception(fault, STORE_MISALIGNED, STORE_FAULT, addr)),
        }
    }

    #[inline(always)]
    fn decode(&mut self, word: u32) -> Option<Instr> {
        // The golden ratio spreads words that differ in few bits: Knuth, "The Art of Computer
        // Programming", volume 3, section 6.4.
        let entry = &mut self.decoded[(word.wrapping_mul(0x9e37_79b1) >> 22) as usize];
        if entry.word != word {
            *entry = Decoded {
                word,
                instr: decode(word, &self.extensions),
            };
        }
        entry.instr
    }

    /// Runs the instruction at `pc` and returns its cost. After an exception `pc` still
    /// points to the instruction.
    #[inline(always)]
    fn instruction(&mut self, bus: &mut impl Bus) -> Result<u32, Exception> {
        let pc = self.pc;
        let mut word = self.fetch(bus, pc)?;
        let mut next = pc.wrapping_add(2);
        if word & 3 == 3 {
            word |= self.fetch(bus, next)? << 16;
            next = pc.wrapping_add(4);
        }
        let illegal = Exception {
            cause: ILLEGAL,
            value: word,
            bus: None,
        };
        let instr = self.decode(word).ok_or(illegal)?;

        let mut cost = self.costs.other;
        match instr {
            Instr::Lui { rd, value } => self.set(rd, value),
            Instr::Auipc { rd, value } => self.set(rd, pc.wrapping_add(value)),
            Instr::Imm { op, rd, rs1, imm } => self.set(rd, op.apply(self.get(rs1), imm as u32)),
            Instr::Unary { op, rd, rs1 } => self.set(rd, op.apply(self.get(rs1))),
            Instr::Reg { op, rd, rs1, rs2 } => {
                self.set(rd, op.apply(self.get(rs1), self.get(rs2)));
                cost = match op {
                    Op::Mul | Op::Mulh | Op::Mulhsu | Op::Mulhu => self.costs.multiply,
                    Op::Div | Op::Divu | Op::Rem | Op::Remu => self.costs.divide,
                    _ => self.costs.other,
                };
            }

            Instr::Jal { rd, offset } => {
                self.set(rd, next);
                next = pc.wrapping_add_signed(offset);
                cost = self.costs.jump;
            }
            Instr::Jalr { rd, rs1, offset } => {
                let target = self.get(rs1).wrapping_add_signed(offset) & !1;
                self.set(rd, next);
                next = target;
                cost = self.costs.jump;
            }
            Instr::Branch { when, rs1, rs2, offset } => {
                let (a, b) = (self.get(rs1), self.get(rs2));
                let taken = match when {
                    Compare::Eq => a == b,
                    Compare::Ne => a != b,
                    Compare::Lt => (a as i32) < b as i32,
                    Compare::Ge => a as i32 >= b as i32,
                    Compare::Ltu => a < b,
                    Compare::Geu => a >= b,
                };
                cost = self.costs.branch_not_taken;
                if taken {
                    next = pc.wrapping_add_signed(offset);
                    cost = self.costs.branch_taken;
                }
            }

            Instr::Load {
                rd,
                rs1,
                offset,
                size,
                signed,
            } => {
                let addr = self.get(rs1).wrapping_add_signed(offset);
                let value = self.load(bus, addr, size as u32)?;
                let value = match (signed, size) {
                    (true, 1) => value as i8 as u32,
                    (true, 2) => value as i16 as u32,
                    _ => value,
                };
                self.set(rd, value);
                cost = self.costs.load;
            }
            Instr::Store { rs1, rs2, offset, size } => {
                let addr = self.get(rs1).wrapping_add_signed(offset);
                let mask = u32::MAX >> (32 - 8 * size as u32);
                self.store(bus, addr, size as u32, self.get(rs2) & mask)?;
                cost = self.costs.store;
            }

            Instr::LoadReserved { rd, rs1 } => {
                let addr = self.get(rs1);
                if !addr.is_multiple_of(4) {
                    return Err(Exception {
                        cause: LOAD_MISALIGNED,
                        value: addr,
                        bus: None,
                    });
                }
                let value = self.load(bus, addr, 4)?;
                self.reservation = Some(addr);
                self.set(rd, value);
                cost = self.costs.atomic;
            }
            Instr::StoreConditional { rd, rs1, rs2 } => {
                let addr = self.atomic_address(rs1)?;
                // An sc.w ends the reservation whether it succeeds or not: volume I, "Zalrsc".
                let reserved = self.reservation == Some(addr);
                let stored = if reserved {
                    self.store(bus, addr, 4, self.get(rs2))
                } else {
                    Ok(())
                };
                if !matches!(
                    stored,
                    Err(Exception {
                        bus: Some(Fault::Retry),
                        ..
                    })
                ) {
                    self.reservation = None;
                }
                stored?;
                self.set(rd, !reserved as u32);
                cost = self.costs.atomic;
            }
            Instr::Amo { op, rd, rs1, rs2 } => {
                let addr = self.atomic_address(rs1)?;
                // The read half of an AMO, too, raises a store exception: volume II, "Machine
                // Cause (mcause) Register".
                let old = self.load(bus, addr, 4).map_err(|e| Exception {
                    cause: if e.cause == LOAD_MISALIGNED {
                        STORE_MISALIGNED
                    } else {
                        STORE_FAULT
                    },
                    ..e
                })?;
                let operand = self.get(rs2);
                self.store(bus, addr, 4, op.map_or(operand, |op| op.apply(old, operand)))?;
                self.set(rd, old);
                cost = self.costs.atomic;
            }

            Instr::Csr {
                op,
                rd,
                source,
                immediate,
                number,
            } => {
                let operand = if immediate { source as u32 } else { self.get(source) };
                // Reading and writing are left out where volume I, "CSR Instructions", says so,
                // because either may have a side effect.
                let reads = op != CsrOp::Write || rd != 0;
                let writes = op == CsrOp::Write || source != 0;
                let old = match reads {
                    true => self.read_csr(number).ok_or(illegal)?,
                    false => 0,
                };
                if writes {
                    let new = match op {
                        CsrOp::Write => operand,
                        CsrOp::Set => old | operand,
                        CsrOp::Clear => old & !operand,
                    };
                    self.write_csr(number, new).ok_or(illegal)?;
                }
                self.set(rd, old);
            }

            // Nothing is reordered or cached here.
            Instr::Fence => {}
            Instr::Ecall => {
                return Err(Exception {
                    cause: ECALL_FROM_MACHINE,
                    value: 0,
                    bus: None,
                })
            }
            Instr::Ebreak => {
                return Err(Exception {
                    cause: BREAKPOINT,
                    value: 0,
                    bus: None,
                })
            }
            Instr::Mret => {
                let enable = if self.mstatus & MSTATUS_MPIE != 0 {
                    MSTATUS_MIE
                } else {
                    0
                };
                self.mstatus = MSTATUS_MPIE | enable;
                next = self.mepc;
            }
            Instr::Wfi => self.waiting = self.pending() == 0 && !self.held_back,

            Instr::Push { count, frame } => {
                let sp = self.get(SP);
                let mut addr = sp;
                for &register in SAVED[..count as usize].iter().rev() {
                    addr = addr.wrapping_sub(4);
                    self.store(bus, addr, 4, self.get(register))?;
                }
                // Only now, so that the instruction can start again after an exception.
                self.set(SP, sp.wrapping_sub(frame as u32));
                cost = self.costs.store + self.costs.next_register * (count as u32 - 1);
            }
            Instr::Pop { count, frame, then } => {
                let top = self.get(SP).wrapping_add(frame as u32);
                let mut addr = top;
                for &register in SAVED[..count as usize].iter().rev() {
                    addr = addr.wrapping_sub(4);
                    let value = self.load(bus, addr, 4)?;
                    self.set(register, value);
                }
                self.set(SP, top);
                if then == AfterPop::ReturnZero {
                    self.set(A0, 0);
                }
                if then != AfterPop::GoOn {
                    next = self.get(RA) & !1;
                }
                cost = self.costs.load + self.costs.next_register * (count as u32 - 1);
            }
            Instr::MoveToSaved { s1, s2 } => {
                self.set(s1, self.get(A0));
                self.set(s2, self.get(A1));
            }
            Instr::MoveFromSaved { s1, s2 } => {
                self.set(A0, self.get(s1));
                self.set(A1, self.get(s2));
            }
        }
        self.pc = next;
        Ok(cost)
    }

    /// Volume I, "Zaamo" and "Zalrsc": the address must be aligned even where plain
    /// misaligned accesses work.
    fn atomic_address(&self, rs1: u8) -> Result<u32, Exception> {
        match self.get(rs1) {
            addr if addr.is_multiple_of(4) => Ok(addr),
            addr => Err(Exception {
                cause: STORE_MISALIGNED,
                value: addr,
                bus: None,
            }),
        }
    }
}

fn exception(fault: Fault, misaligned: u32, access: u32, addr: u32) -> Exception {
    Exception {
        cause: if fault == Fault::Misaligned { misaligned } else { access },
        value: addr,
        bus: Some(fault),
    }
}

impl<C: ChipCsrs> Processor for Cpu<C> {
    fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Takes a pending interrupt if there is one, then runs one instruction.
    #[inline]
    fn step(&mut self, bus: &mut impl Bus) -> Stop {
        if let Some(lines) = bus.interrupts() {
            self.lines = lines as u32;
        }
        let pending = self.pending();
        if pending != 0 {
            // wfi ends even if mstatus.MIE holds the interrupt back: volume II, "Wait for
            // Interrupt".
            self.waiting = false;
            if self.mstatus & MSTATUS_MIE != 0 {
                let line = highest_priority(pending);
                let vector = if self.mtvec & 1 != 0 { 4 * line } else { 0 };
                self.trap(1 << 31 | line, 0, vector);
            }
        } else if self.waiting && !self.held_back {
            return Stop::Waiting;
        }
        self.waiting = false;

        let pc = self.pc;
        if self.stop_at.contains(&pc) && !self.reported {
            self.reported = true;
            return Stop::Breakpoint { pc };
        }
        let start = self.cycles;
        match self.instruction(bus) {
            Ok(cost) => {
                self.reported = false;
                self.cycles += cost as u64;
                self.minstret = self.minstret.wrapping_add(1);
                if self.waiting {
                    Stop::Waiting
                } else {
                    Stop::Ran
                }
            }
            Err(Exception {
                bus: Some(Fault::Retry),
                ..
            }) => {
                // The fetch is done again later, and so are its wait cycles.
                self.cycles = start;
                Stop::Waiting
            }
            Err(Exception { cause: BREAKPOINT, .. }) if !self.reported => {
                self.cycles = start;
                self.reported = true;
                Stop::Breakpoint { pc }
            }
            Err(Exception { cause, value, bus }) => {
                self.cycles += self.costs.other as u64;
                self.trap(cause, value, 0);
                match cause {
                    ECALL_FROM_MACHINE | BREAKPOINT => Stop::Ran,
                    _ => Stop::Fault { pc, cause, value, bus },
                }
            }
        }
    }

    fn skip_to(&mut self, cycle: u64) {
        self.cycles = self.cycles.max(cycle);
    }

    fn register(&self, number: u8) -> Option<u32> {
        self.x.get(number as usize).copied()
    }

    fn set_register(&mut self, number: u8, value: u32) -> bool {
        if number < 32 {
            self.set(number, value);
        }
        number < 32
    }

    fn pc(&self) -> u32 {
        self.pc
    }

    fn set_pc(&mut self, address: u32) {
        self.pc = address;
        self.reported = false;
    }

    fn stop_at(&mut self, addresses: &[u32]) {
        self.stop_at = addresses.to_vec();
    }
}

/// Lines of the chip come first, the highest number before the others; then external, software,
/// timer: volume II, "Machine Interrupt (mip and mie) Registers".
fn highest_priority(pending: u32) -> u32 {
    let of_the_chip = pending & !0x888;
    if of_the_chip != 0 {
        return 31 - of_the_chip.leading_zeros();
    }
    [11, 3, 7]
        .into_iter()
        .find(|line| pending >> line & 1 != 0)
        .unwrap_or(0)
}
