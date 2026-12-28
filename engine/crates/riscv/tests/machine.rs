//! Traps, interrupts, control registers, atomics, Zcb, Zcmp and cycle counts, checked against
//! the text of the ISA manual. The official tests here do not cover them, apart from lr.w,
//! sc.w and the AMOs.

mod common;

use common::Ram;
use riscv::{ChipCsrs, Costs, Cpu, Extensions, NoChipCsrs};
use silicon::core::{Bus, Processor, Stop};
use silicon::mem::Fault;

const CODE: u32 = 0x1000;
const HANDLER: u32 = 0x2000;
const DATA: u32 = 0x3000;

const NOP: u32 = 0x0000_0013;
const ECALL: u32 = 0x0000_0073;
const EBREAK: u32 = 0x0010_0073;
const MRET: u32 = 0x3020_0073;
const WFI: u32 = 0x1050_0073;

const MSTATUS: u32 = 0x300;
const MISA: u32 = 0x301;
const MIE: u32 = 0x304;
const MTVEC: u32 = 0x305;
const MSCRATCH: u32 = 0x340;
const MEPC: u32 = 0x341;
const MCAUSE: u32 = 0x342;
const MIP: u32 = 0x344;
const MCYCLE: u32 = 0xb00;
const MINSTRET: u32 = 0xb02;
const MCYCLEH: u32 = 0xb80;
const MHARTID: u32 = 0xf14;

fn csrrw(rd: u32, csr: u32, rs1: u32) -> u32 {
    csr << 20 | rs1 << 15 | 1 << 12 | rd << 7 | 0x73
}

fn csrrs(rd: u32, csr: u32, rs1: u32) -> u32 {
    csr << 20 | rs1 << 15 | 2 << 12 | rd << 7 | 0x73
}

fn csrrc(rd: u32, csr: u32, rs1: u32) -> u32 {
    csr << 20 | rs1 << 15 | 3 << 12 | rd << 7 | 0x73
}

fn csrrsi(rd: u32, csr: u32, value: u32) -> u32 {
    csrrs(rd, csr, value) | 4 << 12
}

fn addi(rd: u32, rs1: u32, imm: u32) -> u32 {
    imm << 20 | rs1 << 15 | rd << 7 | 0x13
}

/// A core with 16 KiB of memory from address 0, `code` at CODE and nops at HANDLER.
fn machine(code: &[u32]) -> (Cpu, Ram) {
    let mut ram = Ram::new(0, 0x4000);
    for (i, word) in code.iter().enumerate() {
        ram.put_word(CODE + 4 * i as u32, *word);
    }
    for i in 0..64 {
        ram.put_word(HANDLER + 4 * i, NOP);
    }
    let mut cpu = Cpu::new(CODE, Extensions::ALL, NoChipCsrs);
    cpu.mtvec = HANDLER;
    (cpu, ram)
}

/// The same with 16-bit instructions.
fn machine_16(code: &[u16]) -> (Cpu, Ram) {
    let (cpu, mut ram) = machine(&[]);
    for (i, half) in code.iter().enumerate() {
        ram.put(CODE + 2 * i as u32, &half.to_le_bytes());
    }
    (cpu, ram)
}

fn steps(cpu: &mut Cpu, ram: &mut Ram, count: u32) {
    for _ in 0..count {
        assert_eq!(cpu.step(ram), Stop::Ran, "at {:08x}", cpu.pc);
    }
}

#[test]
fn ecall_traps_and_mret_returns() {
    let (mut cpu, mut ram) = machine(&[NOP, ECALL]);
    ram.put_word(HANDLER, MRET);
    cpu.mstatus = 1 << 3;
    cpu.mtval = 5;
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.pc, cpu.mepc, cpu.mcause, cpu.mtval), (HANDLER, CODE + 4, 11, 0));
    // MIE moves to MPIE and is cleared; mret puts it back and sets MPIE.
    assert_eq!(cpu.mstatus, 1 << 7);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.mstatus), (CODE + 4, 1 << 7 | 1 << 3));
}

#[test]
fn mret_keeps_interrupts_off_if_they_were_off() {
    let (mut cpu, mut ram) = machine(&[ECALL]);
    ram.put_word(HANDLER, MRET);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!(cpu.mstatus, 0);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.mstatus), (CODE, 1 << 7));
}

#[test]
fn ebreak_is_reported_and_traps() {
    let (mut cpu, mut ram) = machine(&[EBREAK]);
    assert_eq!(cpu.step(&mut ram), Stop::Breakpoint { pc: CODE });
    assert_eq!((cpu.pc, cpu.cycles, cpu.mcause), (CODE, 0, 0));
    // Nobody has moved it on, so it does what it does without a debugger.
    assert_eq!(cpu.step(&mut ram), Stop::Ran);
    assert_eq!((cpu.pc, cpu.mepc, cpu.mcause), (HANDLER, CODE, 3));

    let (mut cpu, mut ram) = machine(&[EBREAK, NOP]);
    cpu.step(&mut ram);
    cpu.set_pc(CODE + 4);
    assert_eq!(cpu.step(&mut ram), Stop::Ran);
    assert_eq!((cpu.pc, cpu.mcause), (CODE + 8, 0));
}

#[test]
fn faults_give_cause_and_address() {
    let lw = 0x0002_a303; // lw x6, 0(x5)
    let sw = 0x0062_a023; // sw x6, 0(x5)
    let lr = 0x1002_a32f; // lr.w x6, (x5)
    let sc = 0x1862_a32f; // sc.w x6, x6, (x5)
    let amoadd = 0x0062_a32f; // amoadd.w x6, x6, (x5)
    let misaligned = DATA + 2;
    let nowhere = 0x9000_0000;
    let cases = [
        (lw, nowhere, true, 5),
        (sw, nowhere, true, 7),
        (lr, nowhere, true, 5),
        (amoadd, nowhere, true, 7),
        (lw, misaligned, true, 4),
        (sw, misaligned, true, 6),
        // Atomics must be aligned even if the memory would not mind.
        (lr, misaligned, false, 4),
        (sc, misaligned, false, 6),
        (amoadd, misaligned, false, 6),
    ];
    for (word, addr, strict, cause) in cases {
        let (mut cpu, mut ram) = machine(&[word]);
        ram.strict = strict;
        cpu.x[5] = addr;
        cpu.x[6] = 77;
        assert_eq!(
            cpu.step(&mut ram),
            Stop::Fault {
                pc: CODE,
                cause,
                value: addr,
                bus: strict.then_some(if matches!(cause, 4 | 6) {
                    Fault::Misaligned
                } else {
                    Fault::Unmapped
                }),
            },
            "{word:08x}"
        );
        assert_eq!((cpu.mepc, cpu.mcause, cpu.mtval), (CODE, cause, addr));
        assert_eq!((cpu.pc, cpu.x[6], cpu.minstret), (HANDLER, 77, 0));
    }
    // An sc.w without reservation fails and does not touch the memory.
    let (mut cpu, mut ram) = machine(&[sc]);
    cpu.x[5] = nowhere;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!(cpu.x[6], 1);
}

#[test]
fn fetch_faults_name_the_half_that_is_missing() {
    let (mut cpu, mut ram) = machine(&[]);
    cpu.pc = 0x8000;
    assert_eq!(
        cpu.step(&mut ram),
        Stop::Fault {
            pc: 0x8000,
            cause: 1,
            value: 0x8000,
            bus: Some(Fault::Unmapped),
        }
    );
    // The first half is the last one in memory, the second half lies behind it.
    ram.put(0x3ffe, &[0x13, 0]);
    cpu.pc = 0x3ffe;
    assert_eq!(
        cpu.step(&mut ram),
        Stop::Fault {
            pc: 0x3ffe,
            cause: 1,
            value: 0x4000,
            bus: Some(Fault::Unmapped),
        }
    );
}

#[test]
fn illegal_instructions_trap_with_their_word() {
    let unknown_csr = csrrs(1, 0x7c0, 0);
    let write_read_only = csrrw(0, MHARTID, 1);
    let cases = [
        (0xffff_ffff, 0xffff_ffff),
        (0xffff_0000, 0),
        (unknown_csr, unknown_csr),
        (write_read_only, write_read_only),
    ];
    for (word, value) in cases {
        let (mut cpu, mut ram) = machine(&[word]);
        assert_eq!(
            cpu.step(&mut ram),
            Stop::Fault {
                pc: CODE,
                cause: 2,
                value,
                bus: None,
            }
        );
    }
}

#[test]
fn interrupt_direct_and_vectored() {
    for (mtvec, pc) in [(HANDLER, HANDLER), (HANDLER | 1, HANDLER + 4 * 7)] {
        let (mut cpu, mut ram) = machine(&[NOP, NOP]);
        cpu.mtvec = mtvec;
        cpu.mstatus = 1 << 3;
        cpu.mie = 1 << 7;
        steps(&mut cpu, &mut ram, 1);
        cpu.lines = 1 << 7;
        // The first instruction of the handler runs in the same step.
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.mepc, cpu.mcause), (pc + 4, CODE + 4, 0x8000_0007));
        assert_eq!(cpu.mstatus, 1 << 7);
    }
    // Exceptions go to the base in vectored mode, too.
    let (mut cpu, mut ram) = machine(&[ECALL]);
    cpu.mtvec = HANDLER | 1;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!(cpu.pc, HANDLER);
}

#[test]
fn interrupts_need_both_enables() {
    for (mstatus, mie) in [(0, 1 << 11), (1 << 3, 0), (1 << 3, 1 << 7)] {
        let (mut cpu, mut ram) = machine(&[NOP]);
        (cpu.mstatus, cpu.mie, cpu.lines) = (mstatus, mie, 1 << 11);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.mcause), (CODE + 4, 0));
    }
}

#[test]
fn interrupt_priority() {
    // External, software, timer; lines of the chip before them, the highest first.
    for (lines, first) in [
        (0x888, 11),
        (0x088, 3),
        (0x080, 7),
        (0x0003_0888, 17),
        (0x8001_0000, 31),
    ] {
        let (mut cpu, mut ram) = machine(&[NOP]);
        (cpu.mstatus, cpu.mie, cpu.lines) = (1 << 3, u32::MAX, lines);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(cpu.mcause, 1 << 31 | first, "{lines:x}");
    }
}

#[test]
fn wfi_waits_for_an_enabled_line() {
    let (mut cpu, mut ram) = machine(&[WFI, NOP]);
    cpu.mie = 1 << 7;
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    assert_eq!((cpu.cycles, cpu.pc), (1, CODE + 4));
    cpu.lines = 1 << 11;
    assert_eq!(cpu.run(&mut ram, 100), Stop::Waiting);
    assert_eq!((cpu.cycles, cpu.pc), (1, CODE + 4));
    // mstatus.MIE is off: execution goes on without a trap.
    cpu.lines = 1 << 7;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.mcause), (CODE + 8, 0));

    // With mstatus.MIE on, the trap returns to the instruction after wfi.
    let (mut cpu, mut ram) = machine(&[WFI, NOP]);
    (cpu.mstatus, cpu.mie) = (1 << 3, 1 << 7);
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    cpu.lines = 1 << 7;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.mepc, cpu.mcause), (CODE + 4, 0x8000_0007));

    // A line that is already up does not let it wait at all.
    let (mut cpu, mut ram) = machine(&[WFI]);
    (cpu.mie, cpu.lines) = (1 << 7, 1 << 7);
    steps(&mut cpu, &mut ram, 1);
}

#[test]
fn an_interrupt_held_back_by_the_chip_ends_wfi() {
    let (mut cpu, mut ram) = machine(&[WFI, addi(1, 0, 1)]);
    cpu.step(&mut ram);
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    cpu.held_back = true;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.x[1], cpu.mcause), (1, 0));
}

#[test]
fn csr_instructions_read_set_and_clear() {
    let (mut cpu, mut ram) = machine(&[
        csrrw(1, MSCRATCH, 5),
        csrrs(2, MSCRATCH, 6),
        csrrc(3, MSCRATCH, 7),
        csrrsi(4, MSCRATCH, 0),
        csrrs(8, MHARTID, 0),
    ]);
    (cpu.mscratch, cpu.x[5], cpu.x[6], cpu.x[7], cpu.hart_id) = (9, 0xf0, 0x0f, 0x3c, 3);
    steps(&mut cpu, &mut ram, 5);
    assert_eq!((cpu.x[1], cpu.x[2], cpu.x[3], cpu.x[4]), (9, 0xf0, 0xff, 0xc3));
    assert_eq!(cpu.x[8], 3);
}

#[test]
fn fields_that_cannot_hold_every_value() {
    let ones = 5;
    let cases = [
        // MIE, MPIE and MPP; MPP stays machine mode.
        (MSTATUS, 0x1888),
        (MIE, 0xffff_0888),
        (MTVEC, 0xffff_fffd),
        (MEPC, 0xffff_fffe),
        (MCAUSE, 0xffff_ffff),
        // Lines come from outside only.
        (MIP, 0x80),
        // I, M, A, B, C, RV32
        (MISA, 0x4000_1107),
    ];
    for (csr, expected) in cases {
        let (mut cpu, mut ram) = machine(&[csrrw(0, csr, ones), csrrs(1, csr, 0)]);
        (cpu.x[ones as usize], cpu.lines) = (u32::MAX, 0x80);
        steps(&mut cpu, &mut ram, 2);
        assert_eq!(cpu.x[1], expected, "csr {csr:x}");
    }
}

#[test]
fn a_core_may_know_only_vectored_mode() {
    let (mut cpu, mut ram) = machine(&[csrrw(0, MTVEC, 5), csrrs(1, MTVEC, 0)]);
    cpu.always_vectored = true;
    cpu.x[5] = HANDLER;
    steps(&mut cpu, &mut ram, 2);
    assert_eq!(cpu.x[1], HANDLER | 1);
}

#[test]
fn misa_names_the_extensions_of_the_core() {
    let (_, mut ram) = machine(&[csrrs(1, MISA, 0)]);
    let mut cpu = Cpu::new(CODE, Extensions::default(), NoChipCsrs);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!(cpu.x[1], 0x4000_1104);
}

#[test]
fn counters() {
    let read = csrrs(1, MCYCLE, 0);
    let (mut cpu, mut ram) = machine(&[NOP, NOP, read, csrrs(2, MINSTRET, 0)]);
    steps(&mut cpu, &mut ram, 4);
    assert_eq!((cpu.x[1], cpu.x[2]), (2, 3));

    // The instruction after a write sees the written value.
    let (mut cpu, mut ram) = machine(&[csrrw(0, MCYCLE, 5), read, csrrw(0, MINSTRET, 5), csrrs(2, MINSTRET, 0)]);
    cpu.x[5] = 1000;
    steps(&mut cpu, &mut ram, 4);
    assert_eq!((cpu.x[1], cpu.x[2]), (1000, 1000));

    let (mut cpu, mut ram) = machine(&[csrrw(0, MCYCLEH, 5), csrrs(1, MCYCLEH, 0), csrrs(2, 0xc80, 0)]);
    cpu.x[5] = 7;
    steps(&mut cpu, &mut ram, 3);
    assert_eq!((cpu.x[1], cpu.x[2]), (7, 7));
}

/// Register 0x7e2 counts its accesses, mtvec is fixed.
#[derive(Default)]
struct Chip {
    value: u32,
    reads: u32,
    writes: u32,
}

impl ChipCsrs for Chip {
    fn read(&mut self, number: u16, _cycles: u64) -> Option<u32> {
        match number {
            0x7e2 => {
                self.reads += 1;
                Some(self.value)
            }
            0x305 => Some(0x4200_0001),
            _ => None,
        }
    }

    fn write(&mut self, number: u16, value: u32, _cycles: u64) -> bool {
        if number == 0x7e2 {
            self.writes += 1;
            self.value = value;
        }
        number == 0x7e2
    }
}

#[test]
fn a_chip_adds_and_replaces_registers() {
    let code = [
        csrrw(0, 0x7e2, 5), // rd is x0: no read
        csrrs(1, 0x7e2, 0), // rs1 is x0: no write
        csrrs(2, MTVEC, 0),
        csrrs(3, MSCRATCH, 0),
        csrrs(4, 0x7e3, 0),
    ];
    let (_, mut ram) = machine(&code);
    let mut cpu = Cpu::new(CODE, Extensions::default(), Chip::default());
    (cpu.x[5], cpu.mscratch) = (42, 8);
    for _ in 0..4 {
        assert_eq!(cpu.step(&mut ram), Stop::Ran);
    }
    assert_eq!((cpu.x[1], cpu.x[2], cpu.x[3]), (42, 0x4200_0001, 8));
    assert_eq!((cpu.chip.reads, cpu.chip.writes), (1, 1));
    assert!(matches!(cpu.step(&mut ram), Stop::Fault { cause: 2, .. }));
}

#[test]
fn store_conditional_needs_its_reservation() {
    let lr = 0x1002_a0af; // lr.w x1, (x5)
    let sc = 0x1862_a12f; // sc.w x2, x6, (x5)
    let sc_other = 0x1863_a1af; // sc.w x3, x6, (x7)
    let start = |code: &[u32]| {
        let (mut cpu, mut ram) = machine(code);
        (cpu.x[5], cpu.x[6], cpu.x[7]) = (DATA, 99, DATA + 64);
        ram.put_word(DATA, 11);
        (cpu, ram)
    };

    // Success writes 0 to rd and works only once.
    let (mut cpu, mut ram) = start(&[lr, sc, sc]);
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.x[1], cpu.x[2], ram.word(DATA)), (11, 0, 99));
    cpu.x[6] = 5;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.x[2], ram.word(DATA)), (1, 99));

    // Another address fails and ends the reservation.
    let (mut cpu, mut ram) = start(&[lr, sc_other, sc]);
    steps(&mut cpu, &mut ram, 3);
    assert_eq!((cpu.x[3], cpu.x[2], ram.word(DATA), ram.word(DATA + 64)), (1, 1, 11, 0));

    // Somebody else wrote to the word.
    let (mut cpu, mut ram) = start(&[lr, sc]);
    steps(&mut cpu, &mut ram, 1);
    cpu.reservation = None;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.x[2], ram.word(DATA)), (1, 11));
}

#[test]
fn x0_stays_zero() {
    let (mut cpu, mut ram) = machine(&[addi(0, 0, 5), 0x0000_2003, 0x0000_006f]);
    ram.put_word(0, 0x1234);
    steps(&mut cpu, &mut ram, 3);
    assert_eq!(cpu.x[0], 0);
}

#[test]
fn compressed_calls_link_to_the_next_half_word() {
    // c.jal +4; c.nop; c.jalr x5
    let (mut cpu, mut ram) = machine_16(&[0x2011, 0x0001, 0x9282]);
    cpu.x[5] = HANDLER + 1;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.x[1]), (CODE + 4, CODE + 2));
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.x[1]), (HANDLER, CODE + 6));
}

#[test]
fn zcb_results() {
    let one = |word: u16, a: u32| {
        let (mut cpu, mut ram) = machine_16(&[word]);
        (cpu.x[9], cpu.x[10]) = (a, 0x1_0001);
        ram.put_word(DATA, 0x8182_8384);
        steps(&mut cpu, &mut ram, 1);
        (cpu.x[9], cpu.x[10], ram.word(DATA))
    };
    // zext.b, sext.b, zext.h, sext.h, not, mul
    assert_eq!(one(0x9ce1, 0x1234_8687).0, 0x87);
    assert_eq!(one(0x9ce5, 0x1234_8687).0, 0xffff_ff87);
    assert_eq!(one(0x9ce9, 0x1234_8687).0, 0x8687);
    assert_eq!(one(0x9ced, 0x1234_8687).0, 0xffff_8687);
    assert_eq!(one(0x9cf5, 0x1234_8687).0, 0xedcb_7978);
    assert_eq!(one(0x9cc9, 0x1234_8687).0, 0x98bb_8687);
    // lbu 1, lhu 2, lh 2, then sb 1 and sh 2 of x10
    assert_eq!(one(0x80c8, DATA).1, 0x83);
    assert_eq!(one(0x84a8, DATA).1, 0x8182);
    assert_eq!(one(0x84e8, DATA).1, 0xffff_8182);
    assert_eq!(one(0x88c8, DATA).2, 0x8182_0184);
    assert_eq!(one(0x8ca8, DATA).2, 0x0001_8384);
}

/// ra and s0 to s11 in the order of the register lists of "Zcmp".
const SAVED: [usize; 13] = [1, 8, 9, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];

#[test]
fn push_stores_below_the_stack_pointer() {
    // The two examples of "Example RV32I PUSH/POP sequences": {ra, s0-s2}, -64 with rlist 7
    // and spimm 3, {ra, s0-s11}, -112 with rlist 15 and spimm 3.
    for (word, count, frame) in [(0xb87e, 4, 64), (0xb8fe, 13, 112)] {
        let (mut cpu, mut ram) = machine_16(&[word]);
        for register in SAVED {
            cpu.x[register] = 100 + register as u32;
        }
        cpu.x[2] = DATA + 256;
        ram.logging = true;
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(cpu.x[2], DATA + 256 - frame);
        let expected: Vec<_> = (0..count)
            .map(|i| (DATA + 252 - 4 * i as u32, 4, Some(100 + SAVED[count - 1 - i] as u32)))
            .collect();
        assert_eq!(ram.log, expected);
    }
}

#[test]
fn pop_loads_from_the_top_of_the_frame() {
    // {ra, s0-s3}, 48 with rlist 8 and spimm 1: s3 at 44(sp) down to ra at 28(sp).
    for (word, returns, zero) in [(0xba86, false, false), (0xbe86, true, false), (0xbc86, true, true)] {
        let (mut cpu, mut ram) = machine_16(&[word]);
        for (register, offset) in [(19, 44), (18, 40), (9, 36), (8, 32), (1, 28)] {
            ram.put_word(DATA + offset, 0x2000 + register);
        }
        (cpu.x[2], cpu.x[10], cpu.x[20]) = (DATA, 5, 6);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(
            [1, 8, 9, 18, 19].map(|r| cpu.x[r]),
            [0x2001, 0x2008, 0x2009, 0x2012, 0x2013]
        );
        assert_eq!((cpu.x[2], cpu.x[20]), (DATA + 48, 6));
        assert_eq!(cpu.x[10], if zero { 0 } else { 5 });
        // The lowest bit of a return address is cleared, as jalr does it.
        assert_eq!(cpu.pc, if returns { 0x2000 } else { CODE + 2 });
    }
}

#[test]
fn a_fault_in_push_or_pop_leaves_the_stack_pointer() {
    // Memory ends at 0x4000 and begins at 0: the fourth register of the push does not fit.
    let (mut cpu, mut ram) = machine_16(&[0xb872]);
    cpu.x[2] = 12;
    assert_eq!(
        cpu.step(&mut ram),
        Stop::Fault {
            pc: CODE,
            cause: 7,
            value: 0xffff_fffc,
            bus: Some(Fault::Unmapped),
        }
    );
    assert_eq!((cpu.x[2], cpu.mepc), (12, CODE));
    // cm.popretz {ra}, 16
    let (mut cpu, mut ram) = machine_16(&[0xbc42]);
    (cpu.x[2], cpu.x[10]) = (0x3ff4, 5);
    assert_eq!(
        cpu.step(&mut ram),
        Stop::Fault {
            pc: CODE,
            cause: 5,
            value: 0x4000,
            bus: Some(Fault::Unmapped),
        }
    );
    assert_eq!((cpu.x[2], cpu.x[10]), (0x3ff4, 5));
}

#[test]
fn moves_between_arguments_and_saved_registers() {
    // cm.mvsa01 s0, s7; cm.mva01s s7, s0
    let (mut cpu, mut ram) = machine_16(&[0xac3e, 0xafe2]);
    (cpu.x[10], cpu.x[11]) = (1, 2);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.x[8], cpu.x[23]), (1, 2));
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.x[10], cpu.x[11]), (2, 1));
}

#[test]
fn one_cycle_for_each_instruction_and_the_waits_of_the_bus() {
    // nop; lw x6, 0(x5); sw x6, 0(x5); c.nop
    let code = [NOP, 0x0002_a303, 0x0062_a023, 0x0001_0001];
    let (mut cpu, mut ram) = machine(&code);
    cpu.x[5] = DATA;
    steps(&mut cpu, &mut ram, 4);
    assert_eq!(cpu.cycles, 4);

    let (mut cpu, mut ram) = machine(&code);
    cpu.x[5] = DATA;
    ram.waits = (1, 10, 100);
    steps(&mut cpu, &mut ram, 4);
    assert_eq!(cpu.cycles, 4 + 7 + 10 + 100);
}

#[test]
fn a_chip_sets_its_costs() {
    let costs = Costs {
        load: 2,
        store: 3,
        atomic: 5,
        multiply: 7,
        divide: 11,
        jump: 13,
        branch_taken: 17,
        branch_not_taken: 19,
        other: 23,
        next_register: 29,
        trap: 31,
    };
    let cases = [
        (NOP, 23),
        (0x0002_a303, 2),          // lw
        (0x0062_a023, 3),          // sw
        (0x0062_a32f, 5),          // amoadd.w
        (0x0220_8133, 7),          // mul
        (0x0220_c133, 11),         // div
        (0x0000_006f, 13),         // j
        (0x0000_0063, 17),         // beq x0, x0
        (0x0000_1063, 19),         // bne x0, x0
        (0x0001_b87e, 3 + 3 * 29), // cm.push of four registers
        (0x0001_ba86, 2 + 4 * 29), // cm.pop of five registers
        (ECALL, 23 + 31),
    ];
    for (word, cycles) in cases {
        let (mut cpu, mut ram) = machine(&[word]);
        cpu.costs = costs;
        (cpu.x[2], cpu.x[5]) = (DATA + 256, DATA);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(cpu.cycles, cycles, "{word:08x}");
    }
}

struct RetryRam {
    ram: Ram,
    fetch: bool,
    read: bool,
    write: bool,
}

impl Bus for RetryRam {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        if self.read {
            self.read = false;
            Err(Fault::Retry)
        } else {
            self.ram.read(addr, size)
        }
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if self.write {
            self.write = false;
            Err(Fault::Retry)
        } else {
            self.ram.write(addr, size, value)
        }
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        if self.fetch {
            self.fetch = false;
            Err(Fault::Retry)
        } else {
            self.ram.fetch(addr)
        }
    }
}

#[test]
fn retry_leaves_the_instruction_and_registers_untouched() {
    let (cpu, ram) = machine(&[NOP]);
    let mut cpu = cpu;
    let mut bus = RetryRam {
        ram,
        fetch: true,
        read: false,
        write: false,
    };
    let before = (cpu.pc, cpu.cycles, cpu.x);
    assert_eq!(cpu.step(&mut bus), Stop::Waiting);
    assert_eq!((cpu.pc, cpu.cycles, cpu.x), before);
    assert_eq!(cpu.step(&mut bus), Stop::Ran);

    let (mut cpu, ram) = machine(&[0x0002_a303]);
    cpu.x[6] = 77;
    let mut bus = RetryRam {
        ram,
        fetch: false,
        read: true,
        write: false,
    };
    assert_eq!(cpu.step(&mut bus), Stop::Waiting);
    assert_eq!((cpu.pc, cpu.cycles, cpu.x[6], cpu.mcause), (CODE, 0, 77, 0));
    assert_eq!(cpu.step(&mut bus), Stop::Ran);
}

#[test]
fn retry_in_atomics_preserves_the_reservation_and_memory() {
    let (mut cpu, ram) = machine(&[0x0062_a32f]);
    cpu.x[5] = DATA;
    cpu.x[6] = 7;
    let mut bus = RetryRam {
        ram,
        fetch: false,
        read: true,
        write: false,
    };
    assert_eq!(cpu.step(&mut bus), Stop::Waiting);
    assert_eq!((cpu.pc, cpu.cycles, cpu.x[6], bus.ram.word(DATA)), (CODE, 0, 7, 0));
    assert_eq!(cpu.step(&mut bus), Stop::Ran);
    assert_eq!(bus.ram.word(DATA), 7);

    let (mut cpu, ram) = machine(&[0x1002_a32f, 0x1862_a32f]);
    cpu.x[5] = DATA;
    cpu.x[6] = 9;
    let mut bus = RetryRam {
        ram,
        fetch: false,
        read: false,
        write: false,
    };
    assert_eq!(cpu.step(&mut bus), Stop::Ran);
    cpu.x[6] = 9;
    bus.write = true;
    assert_eq!(cpu.step(&mut bus), Stop::Waiting);
    assert_eq!(
        (cpu.pc, cpu.cycles, cpu.reservation, bus.ram.word(DATA)),
        (CODE + 4, 1, Some(DATA), 0)
    );
    assert_eq!(cpu.step(&mut bus), Stop::Ran);
    assert_eq!((cpu.reservation, bus.ram.word(DATA)), (None, 9));
}

#[test]
fn retry_in_push_or_pop_restarts_the_whole_instruction() {
    for (word, write) in [(0xb87e, true), (0xba86, false)] {
        let (mut cpu, ram) = machine_16(&[word]);
        cpu.x[2] = if write { DATA + 256 } else { DATA };
        let mut bus = RetryRam {
            ram,
            fetch: false,
            read: !write,
            write,
        };
        let before = (cpu.pc, cpu.cycles, cpu.x);
        assert_eq!(cpu.step(&mut bus), Stop::Waiting);
        assert_eq!((cpu.pc, cpu.cycles, cpu.x), before);
        assert_eq!(cpu.step(&mut bus), Stop::Ran);
        assert_eq!((cpu.pc, cpu.cycles), (CODE + 2, 1));
    }
}

#[test]
fn a_retry_does_not_count_the_fetch_twice() {
    let (mut cpu, mut ram) = machine(&[0x0002_a303]);
    ram.waits = (5, 0, 0);
    cpu.x[5] = DATA;
    let mut bus = RetryRam {
        ram,
        fetch: false,
        read: true,
        write: false,
    };
    assert_eq!(cpu.step(&mut bus), Stop::Waiting);
    assert_eq!(cpu.cycles, 0);
    cpu.skip_to(100);
    assert_eq!(cpu.step(&mut bus), Stop::Ran);
    // Two halves with five waits each, and the load.
    assert_eq!(cpu.cycles, 111);
}

#[test]
fn a_handler_that_clears_its_source_is_entered_once() {
    let (mut cpu, mut ram) = machine(&[NOP; 8]);
    // sw x0, 0(x5); mret
    ram.put_word(HANDLER, 0x0002_a023);
    ram.put_word(HANDLER + 4, MRET);
    cpu.x[5] = DATA;
    (cpu.mstatus, cpu.mie) = (1 << 3, 1 << 7);
    (ram.lines, ram.clear_at) = (Some(1 << 7), Some(DATA));
    assert_eq!(cpu.run(&mut ram, 5), Stop::Ran);
    // Two instructions of the handler, then three of the program.
    assert_eq!((cpu.pc, cpu.lines), (CODE + 12, 0));
}

#[test]
fn a_debugger_reads_changes_and_stops() {
    // The last one jumps back to the first.
    let (mut cpu, mut ram) = machine(&[NOP, NOP, 0xff9f_f06f]);
    assert!(cpu.set_register(5, 42) && !cpu.set_register(32, 1));
    assert_eq!((cpu.register(5), cpu.register(32)), (Some(42), None));
    assert!(cpu.set_register(0, 7));
    assert_eq!(cpu.register(0), Some(0));

    let stop = Stop::Breakpoint { pc: CODE + 4 };
    cpu.stop_at(&[CODE + 200, CODE + 4]);
    for cycles in [1, 4, 7] {
        assert_eq!(cpu.run(&mut ram, 100), stop);
        assert_eq!((cpu.pc(), cpu.cycles()), (CODE + 4, cycles));
    }
    cpu.set_pc(CODE + 4);
    assert_eq!(cpu.step(&mut ram), stop);
    cpu.stop_at(&[]);
    assert_eq!(cpu.run(&mut ram, 100), Stop::Ran);
}

#[test]
fn run_stops_at_the_cycle_or_at_an_event() {
    let (mut cpu, mut ram) = machine(&[NOP, NOP, NOP, EBREAK]);
    assert_eq!(cpu.run(&mut ram, 2), Stop::Ran);
    assert_eq!((cpu.cycles, cpu.pc), (2, CODE + 8));
    assert_eq!(cpu.run(&mut ram, 100), Stop::Breakpoint { pc: CODE + 12 });
}
