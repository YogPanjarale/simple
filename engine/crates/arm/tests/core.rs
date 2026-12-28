//! Hand-made cases. Expected values come from the definitions in the ARMv6-M and ARMv7-M manuals
//! and the timing tables of the technical reference manuals, named at each test.

mod common;

use arm::{number, Config, Cpu, Flags};
use common::{Memory, RAM};
use silicon::core::{Bus, Processor, Stop};
use silicon::mem::Fault;

const STACK: u32 = RAM + 0x1000;
const START: u32 = 0x400;
const ICSR: u32 = 0xE000_ED04;
const SYST_CSR: u32 = 0xE000_E010;

/// A core about to run `code`. The handler of exception n is a BKPT n followed by BX LR.
fn machine(config: Config, code: &[u16]) -> (Cpu, Memory) {
    let mut memory = Memory::new();
    memory.set_word(0, STACK);
    memory.set_word(4, START + 1);
    for n in 2..48 {
        memory.set_word(4 * n, handler(n) + 1);
        memory.set_code(handler(n), &[0xBE00 | n as u16, 0x4770]);
    }
    memory.set_code(START, code);
    let mut cpu = Cpu::new(config);
    cpu.reset(&mut memory, 0);
    (cpu, memory)
}

fn handler(n: u32) -> u32 {
    0x200 + 8 * n
}

fn m0(code: &[u16]) -> (Cpu, Memory) {
    machine(Config::cortex_m0plus(), code)
}

fn m3(code: &[u16]) -> (Cpu, Memory) {
    machine(Config::cortex_m3(), code)
}

/// Runs as a chip does: while the core waits, time goes on to its next own event.
fn run(cpu: &mut Cpu, memory: &mut Memory, until: u64) -> Stop {
    loop {
        match cpu.run(memory, until) {
            Stop::Waiting if cpu.cycles < until => cpu.skip_to(cpu.wake().unwrap_or(until).min(until)),
            stop => return stop,
        }
    }
}

/// Steps to the next breakpoint and says which number it has. The next step finds it again.
fn go(cpu: &mut Cpu, memory: &mut Memory) -> u8 {
    match cpu.run(memory, cpu.cycles + 1000) {
        Stop::Breakpoint { pc } => {
            cpu.set_pc(pc);
            memory.fetch(pc).unwrap().0 as u8
        }
        stop => panic!("{stop:x?}"),
    }
}

/// A fault that no bus had a part in.
fn fault(cause: u32, pc: u32, value: u32) -> Stop {
    Stop::Fault {
        pc,
        cause,
        value,
        bus: None,
    }
}

/// Runs into the handler of an exception, leaves it again and stops behind its return.
fn leave_handler(cpu: &mut Cpu, memory: &mut Memory, n: u32) {
    assert_eq!(go(cpu, memory), n as u8);
    assert_eq!(cpu.ipsr, n);
    cpu.pc += 2;
    assert_eq!(cpu.step(memory), Stop::Ran);
}

/// Lets the program write a word, so that it takes the way through the core.
fn poke(cpu: &mut Cpu, memory: &mut Memory, addr: u32, value: u32) {
    let (pc, r0, r1) = (cpu.pc, cpu.r[0], cpu.r[1]);
    memory.set_code(0x7000, &[0x6008]); // STR r0, [r1]
    (cpu.pc, cpu.r[0], cpu.r[1]) = (0x7000, value, addr);
    assert_eq!(cpu.step(memory), Stop::Ran);
    (cpu.pc, cpu.r[0], cpu.r[1]) = (pc, r0, r1);
}

fn peek(cpu: &mut Cpu, memory: &mut Memory, addr: u32) -> u32 {
    let (pc, r0, r1) = (cpu.pc, cpu.r[0], cpu.r[1]);
    memory.set_code(0x7000, &[0x6808]); // LDR r0, [r1]
    (cpu.pc, cpu.r[1]) = (0x7000, addr);
    assert_eq!(cpu.step(memory), Stop::Ran);
    let value = cpu.r[0];
    (cpu.pc, cpu.r[0], cpu.r[1]) = (pc, r0, r1);
    value
}

fn flags(n: u8, z: u8, c: u8, v: u8) -> Flags {
    Flags {
        n: n != 0,
        z: z != 0,
        c: c != 0,
        v: v != 0,
        ..Flags::default()
    }
}

/// ARMv7-M A7.4.2: a shift by 0 keeps the carry, one by 32 has the last bit that left as carry,
/// beyond that both are 0 (or the sign). A register gives 8 bits.
#[test]
fn shifts() {
    const LSL: u16 = 0x4088; // r0, r1
    const LSR: u16 = 0x40C8;
    const ASR: u16 = 0x4108;
    const ROR: u16 = 0x41C8;
    #[rustfmt::skip]
    let cases = [
        // operation, value, amount, carry before, result, carry
        (LSL, 0x8000_0001, 0, true, 0x8000_0001, true),
        (LSL, 0x8000_0001, 0, false, 0x8000_0001, false),
        (LSL, 0x8000_0001, 1, false, 0x0000_0002, true),
        (LSL, 0x0000_0003, 31, false, 0x8000_0000, true),
        (LSL, 0x0000_0001, 32, false, 0, true),
        (LSL, 0x8000_0000, 32, true, 0, false),
        (LSL, 0xFFFF_FFFF, 33, true, 0, false),
        (LSL, 0x0000_0001, 0x100, true, 1, true),
        (LSR, 0x8000_0001, 0, true, 0x8000_0001, true),
        (LSR, 0x8000_0001, 1, false, 0x4000_0000, true),
        (LSR, 0xC000_0000, 31, false, 1, true),
        (LSR, 0x8000_0000, 32, false, 0, true),
        (LSR, 0x7FFF_FFFF, 32, true, 0, false),
        (LSR, 0xFFFF_FFFF, 33, true, 0, false),
        (ASR, 0x8000_0000, 0, false, 0x8000_0000, false),
        (ASR, 0x8000_0000, 31, true, 0xFFFF_FFFF, false),
        (ASR, 0x8000_0000, 32, false, 0xFFFF_FFFF, true),
        (ASR, 0x7FFF_FFFF, 32, true, 0, false),
        (ASR, 0x8000_0000, 200, false, 0xFFFF_FFFF, true),
        (ROR, 0x8000_0001, 0, false, 0x8000_0001, false),
        (ROR, 0x0000_0001, 1, false, 0x8000_0000, true),
        (ROR, 0x8000_0001, 32, false, 0x8000_0001, true),
        (ROR, 0x7000_0001, 32, true, 0x7000_0001, false),
        (ROR, 0x0000_0001, 33, false, 0x8000_0000, true),
    ];
    for (op, value, amount, before, result, carry) in cases {
        let (mut cpu, mut memory) = m0(&[op]);
        cpu.r[0] = value;
        cpu.r[1] = amount;
        cpu.flags = flags(0, 0, before as u8, 1);
        cpu.step(&mut memory);
        assert_eq!(
            (cpu.r[0], cpu.flags.c),
            (result, carry),
            "{op:#x}: {value:#x} by {amount}"
        );
        assert_eq!(
            (cpu.flags.n, cpu.flags.z, cpu.flags.v),
            (result >> 31 != 0, result == 0, true)
        );
    }
}

/// The number 0 in LSRS and ASRS means 32, in LSLS it means 0: A7.4.2, DecodeImmShift().
#[test]
fn immediate_shifts() {
    for (op, value, result, carry) in [
        (0x0008, 0x8000_0000, 0x8000_0000, true), // LSLS r0, r1, #0: the carry stays
        (0x0808, 0x8000_0000, 0, true),           // LSRS r0, r1, #32
        (0x1008, 0x8000_0000, 0xFFFF_FFFF, true), // ASRS r0, r1, #32
        (0x0808, 0x7FFF_FFFF, 0, false),
        (0x1008, 0x7FFF_FFFF, 0, false),
    ] {
        let (mut cpu, mut memory) = m0(&[op]);
        cpu.r[1] = value;
        cpu.flags.c = true;
        cpu.step(&mut memory);
        assert_eq!((cpu.r[0], cpu.flags.c), (result, carry), "{op:#x}: {value:#x}");
    }
}

/// AddWithCarry(), ARMv7-M A2.2.1. The carry of a subtraction is "no borrow".
#[test]
fn additions() {
    const ADDS: u16 = 0x1840; // r0, r0, r1
    const SUBS: u16 = 0x1A40;
    const ADCS: u16 = 0x4148; // r0, r1
    const SBCS: u16 = 0x4188;
    const RSBS: u16 = 0x4248; // r0, r1, #0
    #[rustfmt::skip]
    let cases = [
        // operation, a, b, carry before, result, flags after
        (ADDS, 1, 2, 1, 3, flags(0, 0, 0, 0)),
        (ADDS, 0x7FFF_FFFF, 1, 0, 0x8000_0000, flags(1, 0, 0, 1)),
        (ADDS, 0xFFFF_FFFF, 1, 0, 0, flags(0, 1, 1, 0)),
        (ADDS, 0x8000_0000, 0x8000_0000, 0, 0, flags(0, 1, 1, 1)),
        (SUBS, 5, 5, 0, 0, flags(0, 1, 1, 0)),
        (SUBS, 0, 1, 1, 0xFFFF_FFFF, flags(1, 0, 0, 0)),
        (SUBS, 0x8000_0000, 1, 0, 0x7FFF_FFFF, flags(0, 0, 1, 1)),
        (SUBS, 0x7FFF_FFFF, 0xFFFF_FFFF, 0, 0x8000_0000, flags(1, 0, 0, 1)),
        (SUBS, 0, 0x8000_0000, 0, 0x8000_0000, flags(1, 0, 0, 1)),
        (ADCS, 1, 1, 0, 2, flags(0, 0, 0, 0)),
        (ADCS, 1, 1, 1, 3, flags(0, 0, 0, 0)),
        (ADCS, 0xFFFF_FFFF, 0, 1, 0, flags(0, 1, 1, 0)),
        (ADCS, 0xFFFF_FFFF, 0xFFFF_FFFF, 1, 0xFFFF_FFFF, flags(1, 0, 1, 0)),
        (ADCS, 0x7FFF_FFFF, 0, 1, 0x8000_0000, flags(1, 0, 0, 1)),
        (SBCS, 5, 5, 1, 0, flags(0, 1, 1, 0)),
        (SBCS, 5, 5, 0, 0xFFFF_FFFF, flags(1, 0, 0, 0)),
        (SBCS, 0, 0xFFFF_FFFF, 0, 0, flags(0, 1, 0, 0)),
        (SBCS, 0x8000_0000, 0, 0, 0x7FFF_FFFF, flags(0, 0, 1, 1)),
        (RSBS, 0, 0, 0, 0, flags(0, 1, 1, 0)),
        (RSBS, 0, 1, 1, 0xFFFF_FFFF, flags(1, 0, 0, 0)),
        (RSBS, 0, 0x8000_0000, 0, 0x8000_0000, flags(1, 0, 0, 1)),
    ];
    for (op, a, b, carry, result, after) in cases {
        let (mut cpu, mut memory) = m0(&[op]);
        cpu.r[0] = a;
        cpu.r[1] = b;
        cpu.flags = flags(0, 0, carry, 0);
        cpu.step(&mut memory);
        assert_eq!(
            (cpu.r[0], cpu.flags),
            (result, after),
            "{op:#x}: {a:#x}, {b:#x}, carry {carry}"
        );
    }
}

/// Table A7-1 of the ARMv7-M manual.
#[test]
fn conditions() {
    for bits in 0..16u8 {
        let [n, z, c, v] = [bits >> 3 & 1, bits >> 2 & 1, bits >> 1 & 1, bits & 1];
        let expected = [
            z == 1,
            z == 0,
            c == 1,
            c == 0,
            n == 1,
            n == 0,
            v == 1,
            v == 0,
            c == 1 && z == 0,
            c == 0 || z == 1,
            n == v,
            n != v,
            z == 0 && n == v,
            z == 1 || n != v,
        ];
        for (condition, taken) in expected.into_iter().enumerate() {
            let (mut cpu, mut memory) = m0(&[0xD006 | (condition as u16) << 8]);
            cpu.flags = flags(n, z, c, v);
            cpu.step(&mut memory);
            let target = if taken { START + 4 + 12 } else { START + 2 };
            assert_eq!(cpu.pc, target, "condition {condition}, NZCV {bits:04b}");
        }
    }
}

#[test]
fn loads_extend() {
    for (op, value) in [
        (0x5688, 0xFFFF_FF85), // LDRSB r0, [r1, r2]
        (0x5C88, 0x85),        // LDRB
        (0x5E88, 0xFFFF_8485), // LDRSH
        (0x5A88, 0x8485),      // LDRH
        (0x5888, 0x8283_8485), // LDR
    ] {
        let (mut cpu, mut memory) = m0(&[op]);
        memory.set_word(RAM + 8, 0x8283_8485);
        cpu.r[1] = RAM;
        cpu.r[2] = 8;
        cpu.step(&mut memory);
        assert_eq!(cpu.r[0], value, "{op:#x}");
    }
}

/// ARMv6-M A3.2: every unaligned access is a HardFault, and the instruction has done nothing.
#[test]
fn unaligned_on_m0() {
    // LDR r0, [r1]; STR; LDRH; STRH; LDMIA r1!, {r0}; STMIA
    for (op, offset) in [
        (0x6808, 1),
        (0x6808, 2),
        (0x6008, 3),
        (0x8808, 1),
        (0x8008, 1),
        (0xC901, 2),
        (0xC101, 1),
    ] {
        let (mut cpu, mut memory) = m0(&[op]);
        cpu.r[0] = 7;
        cpu.r[1] = RAM + offset;
        let address = RAM + offset;
        assert_eq!(cpu.step(&mut memory), fault(3, START, address), "{op:#x}");
        assert_eq!((cpu.pc, cpu.r[0], cpu.r[1]), (handler(3), 7, address));
        assert_eq!(memory.word(RAM), 0);
        // The frame names the instruction itself: ARMv6-M B1.5.6.
        assert_eq!(memory.word(cpu.r[13] + 24), START);
    }
}

/// ARMv7-M A3.2.1: single loads and stores may be unaligned, and the core splits them.
#[test]
fn unaligned_on_m3() {
    for (offset, value, parts) in [
        (1, 0x5544_3322, &[(1, 1), (2, 2), (4, 1)][..]),
        (2, 0x6655_4433, &[(2, 2), (4, 2)]),
        (3, 0x7766_5544, &[(3, 1), (4, 2), (6, 1)]),
    ] {
        let (mut cpu, mut memory) = m3(&[0x6808, 0x6010]); // LDR r0, [r1]; STR r0, [r2]
        memory.set_word(RAM, 0x4433_2211);
        memory.set_word(RAM + 4, 0x8877_6655);
        cpu.r[1] = RAM + offset;
        cpu.r[2] = RAM + 0x20 + offset;
        memory.log_accesses = true;
        cpu.step(&mut memory);
        assert_eq!(cpu.r[0], value);
        let expected: Vec<_> = parts.iter().map(|&(at, size)| (RAM + at, size)).collect();
        assert_eq!(memory.accesses, expected);
        assert_eq!(cpu.cycles, 1 + parts.len() as u64);
        cpu.step(&mut memory);
        let stored = (memory.word(RAM + 0x20) as u64 | (memory.word(RAM + 0x24) as u64) << 32) >> (8 * offset);
        assert_eq!(stored, value as u64);
    }
    // LDMIA r1!, {r0}; LDRD r0, r2, [r1]: UsageFault, here as HardFault
    for code in [&[0xC901][..], &[0xE9D1, 0x0200]] {
        let (mut cpu, mut memory) = m3(code);
        cpu.r[1] = RAM + 2;
        assert_eq!(cpu.step(&mut memory), fault(3, START, RAM + 2));
        assert_eq!(peek(&mut cpu, &mut memory, 0xE000_ED28), 1 << 24);
        assert_eq!(peek(&mut cpu, &mut memory, 0xE000_ED2C), 1 << 30);
    }
}

/// ARMv6-M B1.5.6 and B1.5.8: what lies in the frame, and that a return restores it.
#[test]
fn stack_frame() {
    for (sp, pad) in [(STACK, 0), (STACK - 4, 4)] {
        let (mut cpu, mut memory) = m0(&[0xDF05, 0xBE00]); // SVC 5
        cpu.r = [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, sp, 24, 0];
        cpu.flags = flags(1, 0, 1, 0);
        assert_eq!(cpu.step(&mut memory), Stop::Ran);
        let frame = sp - 32 - pad;
        assert_eq!(
            (cpu.r[13], cpu.r[14], cpu.ipsr, cpu.pc),
            (frame, 0xFFFF_FFF9, 11, handler(11))
        );
        let words: Vec<u32> = (0..8).map(|i| memory.word(frame + 4 * i)).collect();
        // An SVC returns behind itself. Bit 9 tells that the stack had to be aligned.
        assert_eq!(words, [10, 11, 12, 13, 22, 24, START + 2, 0xA100_0000 | (pad / 4) << 9]);
        cpu.r[..4].fill(0);
        cpu.flags = Flags::default();
        leave_handler(&mut cpu, &mut memory, 11);
        assert_eq!(
            cpu.r[..15],
            [10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, sp, 24]
        );
        assert_eq!((cpu.flags, cpu.ipsr, cpu.pc), (flags(1, 0, 1, 0), 0, START + 2));
    }
}

#[test]
fn process_stack() {
    // MSR PSP, r0; MOVS r1, #2; MSR CONTROL, r1; ISB; SVC 0; MRS r2, CONTROL; BKPT
    let (mut cpu, mut memory) = m0(&[
        0xF380, 0x8809, 0x2102, 0xF381, 0x8814, 0xF3BF, 0x8F6F, 0xDF00, 0xF3EF, 0x8214, 0xBE00,
    ]);
    cpu.r[0] = RAM + 0x800;
    assert_eq!(go(&mut cpu, &mut memory), 11);
    assert_eq!((cpu.r[14], cpu.r[13], cpu.psp()), (0xFFFF_FFFD, STACK, RAM + 0x7E0));
    cpu.pc += 2;
    assert_eq!(go(&mut cpu, &mut memory), 0);
    assert_eq!((cpu.r[13], cpu.msp(), cpu.r[2]), (RAM + 0x800, STACK, 2));
}

/// ARMv6-M B1.5.4: the lower number runs first, equal ones by exception number.
#[test]
fn priorities() {
    let (mut cpu, mut memory) = m0(&[0xBF00; 8]);
    poke(&mut cpu, &mut memory, 0xE000_E100, 0xF);
    poke(&mut cpu, &mut memory, 0xE000_E400, 0x80C0_8040); // lines 0 to 3
    for line in [0, 1, 2, 3] {
        cpu.set_interrupt(line, true);
        cpu.set_interrupt(line, false);
    }
    leave_handler(&mut cpu, &mut memory, 16);
    leave_handler(&mut cpu, &mut memory, 17);
    leave_handler(&mut cpu, &mut memory, 19);
    // A more urgent one interrupts the handler, an equal one waits.
    assert_eq!(go(&mut cpu, &mut memory), 18);
    cpu.set_interrupt(1, true);
    cpu.set_interrupt(1, false);
    assert_eq!(go(&mut cpu, &mut memory), 17);
    assert_eq!(cpu.r[14], 0xFFFF_FFF1);
    cpu.set_interrupt(3, true);
    cpu.set_interrupt(3, false);
    assert_eq!(go(&mut cpu, &mut memory), 17);
    leave_handler(&mut cpu, &mut memory, 17);
    leave_handler(&mut cpu, &mut memory, 19);
    leave_handler(&mut cpu, &mut memory, 18);
    assert_eq!((cpu.ipsr, cpu.r[13]), (0, STACK));
}

/// ARMv6-M B3.4.1: a line that stays high is pending again after the handler.
#[test]
fn level_of_a_line() {
    let (mut cpu, mut memory) = m0(&[0xBF00; 8]);
    poke(&mut cpu, &mut memory, 0xE000_E100, 1 << 5);
    cpu.set_interrupt(5, true);
    leave_handler(&mut cpu, &mut memory, 21);
    assert_eq!(go(&mut cpu, &mut memory), 21);
    cpu.set_interrupt(5, false);
    leave_handler(&mut cpu, &mut memory, 21);
    assert_eq!(cpu.ipsr, 0);
}

#[test]
fn primask() {
    let (mut cpu, mut memory) = m0(&[0xB672, 0xBF00, 0xB662, 0xBF00]); // CPSID i; NOP; CPSIE i
    cpu.step(&mut memory);
    cpu.pend(number::PENDSV);
    cpu.step(&mut memory);
    cpu.step(&mut memory);
    assert_eq!((cpu.ipsr, cpu.pc), (0, START + 6));
    cpu.step(&mut memory);
    assert_eq!(cpu.ipsr, 14);
    // NMI does not care.
    let (mut cpu, mut memory) = m0(&[0xB672, 0xBF00]);
    cpu.step(&mut memory);
    poke(&mut cpu, &mut memory, ICSR, 1 << 31);
    assert_eq!(go(&mut cpu, &mut memory), 2);
}

/// ARMv6-M B1.5.17 and B1.5.18
#[test]
fn sleeping() {
    // CPSID i; WFI; NOP. A masked interrupt ends WFI without running.
    let (mut cpu, mut memory) = m0(&[0xB672, 0xBF30, 0xBF00, 0xBF00]);
    poke(&mut cpu, &mut memory, 0xE000_E100, 1);
    let start = cpu.cycles;
    assert_eq!(cpu.run(&mut memory, start + 100), Stop::Waiting);
    // One cycle for CPSID and two for WFI, Cortex-M0+ TRM table 3-1. Then time stands still.
    assert_eq!((cpu.cycles, cpu.wake()), (start + 3, None));
    cpu.skip_to(start + 100);
    assert_eq!((cpu.cycles, cpu.pc), (start + 100, START + 4));
    cpu.set_interrupt(1, true); // not enabled
    assert_eq!(cpu.step(&mut memory), Stop::Waiting);
    cpu.set_interrupt(0, true);
    assert_eq!(cpu.step(&mut memory), Stop::Ran);
    assert_eq!((cpu.ipsr, cpu.pc), (0, START + 6));

    // SEV; WFE; WFE. The first event is already there.
    let (mut cpu, mut memory) = m0(&[0xBF40, 0xBF20, 0xBF20, 0xBF00]);
    cpu.step(&mut memory);
    assert!(cpu.event_sent);
    cpu.step(&mut memory);
    assert_eq!(cpu.step(&mut memory), Stop::Ran);
    assert_eq!(cpu.step(&mut memory), Stop::Waiting);
    cpu.event = true; // from another core
    assert_eq!(cpu.step(&mut memory), Stop::Ran);
    assert_eq!((cpu.pc, cpu.event), (START + 8, false));

    // SEVONPEND: an interrupt that is not enabled wakes WFE when it becomes pending.
    for wakes in [false, true] {
        let (mut cpu, mut memory) = m0(&[0xBF20, 0xBF00]);
        poke(&mut cpu, &mut memory, 0xE000_ED10, if wakes { 16 } else { 0 });
        cpu.step(&mut memory);
        cpu.set_interrupt(3, true);
        assert_eq!(cpu.step(&mut memory) == Stop::Ran, wakes);
    }

    // SLEEPONEXIT
    let (mut cpu, mut memory) = m0(&[0xBF00; 4]);
    poke(&mut cpu, &mut memory, 0xE000_ED10, 2);
    cpu.pend(number::PENDSV);
    leave_handler(&mut cpu, &mut memory, 14);
    assert_eq!(cpu.step(&mut memory), Stop::Waiting);
    cpu.pend(number::PENDSV);
    leave_handler(&mut cpu, &mut memory, 14);
}

/// ARMv6-M B3.3: from RELOAD down to 0 and once more to load, RELOAD + 1 cycles a round.
#[test]
fn systick() {
    let (mut cpu, mut memory) = m0(&[0xE7FE]); // B .
    poke(&mut cpu, &mut memory, SYST_CSR + 4, 99);
    poke(&mut cpu, &mut memory, SYST_CSR + 8, 1234);
    assert_eq!(peek(&mut cpu, &mut memory, SYST_CSR + 8), 0);
    let start = cpu.cycles;
    poke(&mut cpu, &mut memory, SYST_CSR, 5);
    for at in [2, 50, 99, 100, 101, 102, 199, 200, 350] {
        cpu.cycles = start + at;
        let value = peek(&mut cpu, &mut memory, SYST_CSR + 8);
        assert_eq!(value as u64, (100 - at % 100) % 100, "after {at} cycles");
    }
    assert_eq!(peek(&mut cpu, &mut memory, SYST_CSR), 0x1_0005);
    assert_eq!(peek(&mut cpu, &mut memory, SYST_CSR), 0x0_0005);

    poke(&mut cpu, &mut memory, SYST_CSR + 8, 0);
    let start = cpu.cycles;
    poke(&mut cpu, &mut memory, SYST_CSR, 0);
    poke(&mut cpu, &mut memory, SYST_CSR, 7);
    memory.set_code(START, &[0xBF30, 0xE7FD]); // WFI; B .-2
    for _ in 0..3 {
        assert_eq!(
            run(&mut cpu, &mut memory, start + 1000),
            Stop::Breakpoint { pc: handler(15) }
        );
        cpu.set_pc(handler(15) + 2);
    }
    assert!((300..340).contains(&(cpu.cycles - start)), "{}", cpu.cycles - start);
}

/// Cortex-M0+ TRM table 3-1; two of the lines with a slow memory and the I/O port.
#[test]
fn cycles_of_m0() {
    #[rustfmt::skip]
    let cases: &[(&[u16], u64, &str)] = &[
        (&[0x2001], 1, "MOVS"),
        (&[0x4348], 1, "MULS"),
        (&[0x46F7], 2, "MOV PC, LR"),
        (&[0x448F], 2, "ADD PC, R1"),
        (&[0x6810], 2, "LDR"),
        (&[0x6010], 2, "STR"),
        (&[0xCA0B], 4, "LDM of three"),
        (&[0xC203], 3, "STM of two"),
        (&[0xB507], 5, "PUSH of three and LR"),
        (&[0xBC07], 4, "POP of three"),
        (&[0xBD01], 5, "POP of one and PC"),
        (&[0xD100], 2, "BNE taken"),
        (&[0xD000], 1, "BEQ not taken"),
        (&[0xE000], 2, "B"),
        (&[0xF000, 0xF800], 3, "BL"),
        (&[0x4770], 2, "BX"),
        (&[0x47F0], 2, "BLX"),
        (&[0xF3EF, 0x8010], 3, "MRS"),
        (&[0xF380, 0x8810], 3, "MSR"),
        (&[0xF3BF, 0x8F4F], 3, "DSB"),
        (&[0xF3BF, 0x8F5F], 3, "DMB"),
        (&[0xF3BF, 0x8F6F], 3, "ISB"),
        (&[0xB672], 1, "CPSID"),
        (&[0xBF40], 1, "SEV"),
        (&[0xBF30], 2, "WFI"),
        (&[0xBF00], 1, "NOP"),
        (&[0xDF00], 1 + 15, "SVC, one cycle and the entry"),
    ];
    for &(code, cycles, name) in cases {
        let (mut cpu, mut memory) = m0(code);
        cpu.r[1] = 0;
        cpu.r[2] = RAM + 0x100;
        cpu.r[13] = RAM + 0x200;
        cpu.r[14] = START + 0x41;
        memory.set_word(RAM + 0x204, START + 1);
        cpu.step(&mut memory);
        assert_eq!(cpu.cycles, cycles, "{name}");
    }

    let (mut cpu, mut memory) = m0(&[0xF000, 0xF800]);
    memory.code_wait = 3;
    cpu.step(&mut memory);
    assert_eq!(cpu.cycles, 3 + 2 * 3, "BL with two slow fetches");

    let (mut cpu, mut memory) = machine(
        Config {
            io_port: Some((RAM, RAM + 0xFF)),
            ..Config::cortex_m0plus()
        },
        &[0x6010, 0x6010],
    );
    cpu.r[2] = RAM;
    cpu.step(&mut memory);
    assert_eq!(cpu.cycles, 1, "STR to the I/O port");
    cpu.r[2] = RAM + 0x100;
    cpu.step(&mut memory);
    assert_eq!(cpu.cycles, 3, "STR beside it");
}

/// ARMv6-M A5.1: what belongs to ARMv7-M is undefined.
#[test]
fn undefined_on_m0() {
    // UDF; CBZ; IT; UDF.W; MOV.W; SDIV; CPSID f; CLREX; LDR.W; VMOV
    for code in [
        [0xDE00, 0],
        [0xB100, 0],
        [0xBF08, 0],
        [0xF7F0, 0xA000],
        [0xF04F, 0x0000],
        [0xFB90, 0xF0F1],
        [0xB671, 0],
        [0xF3BF, 0x8F2F],
        [0xF8D1, 0x0000],
        [0xEE00, 0x0A10],
    ] {
        let (mut cpu, mut memory) = m0(&code);
        assert_eq!(cpu.step(&mut memory), fault(3, START, START), "{code:x?}");
    }
}

/// ARMv6-M B1.5.13: a fault inside HardFault, and an SVC in there, lock the core up.
#[test]
fn lockup() {
    for inside in [0xDE00, 0xDF00] {
        let (mut cpu, mut memory) = m0(&[0xDE00]);
        memory.set_code(handler(3), &[inside]);
        assert!(matches!(cpu.step(&mut memory), Stop::Fault { .. }));
        let stop = Stop::Lockup { pc: handler(3) };
        assert_eq!(cpu.step(&mut memory), stop);
        assert_eq!(cpu.step(&mut memory), stop);
        cpu.reset(&mut memory, 0);
        assert_eq!((cpu.pc, cpu.ipsr), (START, 0));
    }
}

#[test]
fn faults_of_m0() {
    // LDR from an address without memory; BX to an even address, where the fault names the target
    let (mut cpu, mut memory) = m0(&[0x6808]);
    cpu.r[1] = 0x6000_0000;
    assert_eq!(
        cpu.step(&mut memory),
        Stop::Fault {
            pc: START,
            cause: 3,
            value: 0x6000_0000,
            bus: Some(Fault::Unmapped)
        }
    );
    let (mut cpu, mut memory) = m0(&[0x4708]);
    cpu.r[1] = 0x600;
    cpu.step(&mut memory);
    assert_eq!(cpu.step(&mut memory), fault(3, 0x600, 0x600));
    assert_eq!(memory.word(cpu.r[13] + 28) >> 24 & 1, 0, "the T bit in the frame");
    // Peripherals hold no code.
    let (mut cpu, mut memory) = m0(&[0x4708]);
    cpu.r[1] = 0x4000_0001;
    cpu.step(&mut memory);
    assert_eq!(cpu.step(&mut memory), fault(3, 0x4000_0000, 0x4000_0000));
}

#[test]
fn vector_table_and_reset() {
    let (mut cpu, mut memory) = m0(&[0xBF00; 4]);
    memory.set_word(RAM + 0x100 + 4 * 14, handler(20) + 1);
    poke(&mut cpu, &mut memory, 0xE000_ED08, RAM + 0x1FF);
    assert_eq!(peek(&mut cpu, &mut memory, 0xE000_ED08), RAM + 0x100);
    cpu.pend(number::PENDSV);
    assert_eq!(go(&mut cpu, &mut memory), 20);
    poke(&mut cpu, &mut memory, 0xE000_ED0C, 4);
    assert!(!cpu.reset_requested, "without the key");
    poke(&mut cpu, &mut memory, 0xE000_ED0C, 0x05FA_0004);
    assert!(cpu.reset_requested);
}

/// ARMv7-M B3.1.2: a word of the alias region is one bit, here bit 13 of the word at 0x100.
#[test]
fn bit_banding() {
    let (mut cpu, mut memory) = m3(&[0x6008, 0x680A]); // STR r0, [r1]; LDR r2, [r1]
    memory.set_word(RAM + 0x100, 0x1111_0000);
    cpu.r[0] = 0xFFFF_FFFF;
    cpu.r[1] = 0x2200_0000 + 0x100 * 32 + 13 * 4;
    cpu.step(&mut memory);
    cpu.step(&mut memory);
    assert_eq!((memory.word(RAM + 0x100), cpu.r[2]), (0x1111_2000, 1));
}

/// ARMv7-M A7.3.3: the frame keeps the rest of the IT block, and the return goes on with it.
#[test]
fn interrupt_in_it_block() {
    // CMP r0, r0; ITTEE EQ; ADDEQ r1, #1; ADDEQ r1, #2; ADDNE r1, #4; ADDNE r1, #8; BKPT
    let (mut cpu, mut memory) = m3(&[0x4280, 0xBF07, 0x3101, 0x3102, 0x3104, 0x3108, 0xBE00]);
    for _ in 0..3 {
        cpu.step(&mut memory);
    }
    cpu.pend(number::PENDSV);
    cpu.step(&mut memory);
    let psr = memory.word(cpu.r[13] + 28);
    // ITSTATE was 0000 0111 and moved on by one: 0000 1110.
    assert_eq!((psr >> 25 & 3, psr >> 10 & 0x3F), (0b10, 0b000011));
    leave_handler(&mut cpu, &mut memory, 14);
    assert_eq!(go(&mut cpu, &mut memory), 0);
    assert_eq!(cpu.r[1], 3);
    // Inside a block ADDS becomes ADD: the flags are still those of the comparison.
    assert_eq!(cpu.flags, flags(0, 1, 1, 0));
}

/// ARMv7-M B1.5.4 and B1.4.3
#[test]
fn basepri_and_faultmask() {
    let (mut cpu, mut memory) = m3(&[0xBF00; 16]);
    poke(&mut cpu, &mut memory, 0xE000_E100, 3);
    poke(&mut cpu, &mut memory, 0xE000_E400, 0x3050);
    cpu.basepri = 0x40;
    cpu.set_interrupt(0, true);
    cpu.set_interrupt(1, true);
    assert_eq!(go(&mut cpu, &mut memory), 17);
    cpu.set_interrupt(1, false);
    cpu.pc += 2;
    for _ in 0..3 {
        cpu.step(&mut memory);
    }
    assert_eq!(cpu.ipsr, 0);
    memory.set_code(cpu.pc, &[0xB671, 0xF380, 0x8811, 0xBF00, 0xB661]); // CPSID f; MSR BASEPRI, r0; NOP; CPSIE f
    for _ in 0..4 {
        cpu.step(&mut memory);
    }
    assert_eq!((cpu.basepri, cpu.ipsr), (0, 0));
    assert_eq!(go(&mut cpu, &mut memory), 16);
}

/// ARMv7-M B1.5.14: with its handler switched on a fault runs there, else in HardFault.
#[test]
fn fault_escalation() {
    for enabled in [false, true] {
        let (mut cpu, mut memory) = m3(&[0xDE00]);
        if enabled {
            poke(&mut cpu, &mut memory, 0xE000_ED24, 7 << 16);
        }
        let exception = if enabled { 6 } else { 3 };
        assert_eq!(cpu.step(&mut memory), fault(exception, START, START));
        assert_eq!(peek(&mut cpu, &mut memory, 0xE000_ED28), 1 << 16);
        assert_eq!(
            peek(&mut cpu, &mut memory, 0xE000_ED2C),
            if enabled { 0 } else { 1 << 30 }
        );
    }
}

/// ARMv7-M B1.5.9 and Cortex-M3 TRM 4.3.2: a buffered store fails after its instruction.
#[test]
fn imprecise_bus_fault() {
    for buffered in [true, false] {
        let (mut cpu, mut memory) = m3(&[0x6008, 0xBF00]); // STR r0, [r1]
        cpu.r[1] = 0x6000_0000;
        poke(&mut cpu, &mut memory, 0xE000_ED24, 7 << 16);
        poke(&mut cpu, &mut memory, 0xE000_E008, if buffered { 0 } else { 2 });
        cpu.step(&mut memory);
        cpu.step(&mut memory);
        assert_eq!(cpu.ipsr, 5);
        let returns_to = memory.word(STACK - 32 + 24);
        let status = peek(&mut cpu, &mut memory, 0xE000_ED28);
        assert_eq!(
            (returns_to, status),
            if buffered {
                (START + 2, 1 << 10)
            } else {
                (START, 1 << 9 | 1 << 15)
            }
        );
    }
}

/// ARMv7-M B1.5.7: space for the registers is reserved, but they go there only when the handler
/// uses the unit.
#[test]
fn lazy_stacking() {
    // VMOV.F32 s0, #1.0; SVC 0
    let (mut cpu, mut memory) = machine(Config::cortex_m4f(), &[0xEEB7, 0x0A00, 0xDF00, 0xBF00]);
    poke(&mut cpu, &mut memory, 0xE000_ED88, 0xF << 20);
    cpu.step(&mut memory);
    cpu.s[15] = 0x1234;
    memory.set_code(handler(11), &[0xBE01, 0xEEB0, 0x0A00, 0xBE02, 0x4770]); // VMOV.F32 s0, #2.0
    assert_eq!(go(&mut cpu, &mut memory), 1);
    let frame = STACK - 0x68;
    assert_eq!((cpu.r[13], cpu.r[14]), (frame, 0xFFFF_FFE9));
    assert_eq!(memory.word(frame + 0x20), 0);
    assert_eq!(peek(&mut cpu, &mut memory, 0xE000_EF38), frame + 0x20);
    cpu.pc += 2;
    assert_eq!(go(&mut cpu, &mut memory), 2);
    assert_eq!(
        (memory.word(frame + 0x20), memory.word(frame + 0x5C)),
        (0x3F80_0000, 0x1234)
    );
    assert_eq!(cpu.s[0], 0x4000_0000);
    cpu.pc += 2;
    cpu.step(&mut memory);
    assert_eq!((cpu.s[0], cpu.s[15], cpu.r[13]), (0x3F80_0000, 0x1234, STACK));
}

/// Cortex-M3 TRM table 3-1, Cortex-M4 TRM tables 3-1 and 7-1, with a pipeline refill P of 2.
#[test]
fn cycles_of_m3_and_m4() {
    #[rustfmt::skip]
    let cases: &[(&[u16], u64, u64, &str)] = &[
        (&[0xFB01, 0xF001], 1, 1, "MUL"),
        (&[0xFB01, 0x0001], 2, 1, "MLA"),
        (&[0xD100], 3, 3, "BNE taken"),
        (&[0xD000], 1, 1, "BEQ not taken"),
        (&[0xF000, 0xF800], 3, 3, "BL"),
        (&[0x46F7], 3, 3, "MOV PC, LR"),
        (&[0x6810], 2, 2, "LDR"),
        (&[0x6010], 1, 1, "STR with an immediate offset"),
        (&[0x5050], 2, 2, "STR with a register offset"),
        (&[0xE9D2, 0x0100], 3, 3, "LDRD"),
        (&[0xCA0B], 4, 4, "LDM of three"),
        (&[0xBD01], 5, 5, "POP of one and PC"),
        (&[0xE8D2, 0xF001], 4, 4, "TBB"),
        (&[0xDF00], 1 + 12, 1 + 12, "SVC, one cycle and the entry"),
    ];
    let fp: &[(&[u16], u64, u64, &str)] = &[
        (&[0xFBA2, 0x0103], 4, 1, "UMULL"),
        (&[0xEE80, 0x0A00], 0, 14, "VDIV"),
        (&[0xEEB1, 0x0AC0], 0, 14, "VSQRT"),
        (&[0xEE00, 0x0A00], 0, 3, "VMLA"),
        (&[0xEE30, 0x0A00], 0, 1, "VADD"),
        (&[0xED92, 0x0A00], 0, 2, "VLDR of a single"),
        (&[0xED92, 0x0B00], 0, 3, "VLDR of a double"),
    ];
    for &(code, on_m3, on_m4, name) in cases.iter().chain(fp) {
        for (config, cycles) in [(Config::cortex_m3(), on_m3), (Config::cortex_m4f(), on_m4)] {
            if cycles == 0 {
                continue;
            }
            let (mut cpu, mut memory) = machine(config, code);
            if cpu.config.fpu {
                poke(&mut cpu, &mut memory, 0xE000_ED88, 0xF << 20);
            }
            cpu.r[1] = 0;
            cpu.r[2] = RAM + 0x100;
            cpu.r[13] = RAM + 0x200;
            cpu.r[14] = START + 0x41;
            memory.set_word(RAM + 0x204, START + 1);
            let before = cpu.cycles;
            assert_eq!(cpu.step(&mut memory), Stop::Ran);
            assert_eq!(cpu.cycles - before, cycles, "{name}");
        }
    }
}

/// ARMv6-M B3.5: a region without access, one eighth of it switched off.
#[test]
fn protection_on_m0() {
    for (offset, allowed) in [(0x00, false), (0x3C, true), (0xFC, false), (0x100, true)] {
        let (mut cpu, mut memory) = m0(&[0x6808]); // LDR r0, [r1]
        poke(&mut cpu, &mut memory, 0xE000_ED9C, RAM);
        poke(&mut cpu, &mut memory, 0xE000_EDA0, 0x0000_020F); // 256 bytes, without the second 32
        poke(&mut cpu, &mut memory, 0xE000_ED94, 5);
        cpu.r[1] = RAM + offset;
        let stop = cpu.step(&mut memory);
        let expected = if allowed {
            Stop::Ran
        } else {
            fault(3, START, RAM + offset)
        };
        assert_eq!(stop, expected, "at {offset:#x}");
    }
}

/// A BKPT stops with nothing done. Run again it is a HardFault, ARMv7-M C1.6.1.
#[test]
fn breakpoint_without_a_debugger() {
    for (config, status) in [(Config::cortex_m0plus(), None), (Config::cortex_m3(), Some(1 << 31))] {
        let (mut cpu, mut memory) = machine(config, &[0xBE07]);
        let start = cpu.cycles;
        assert_eq!(cpu.step(&mut memory), Stop::Breakpoint { pc: START });
        assert_eq!((cpu.pc, cpu.cycles, cpu.ipsr), (START, start, 0));
        assert_eq!(cpu.step(&mut memory), fault(3, START, START));
        assert_eq!((cpu.pc, cpu.ipsr, memory.word(cpu.r[13] + 24)), (handler(3), 3, START));
        if let Some(status) = status {
            assert_eq!(peek(&mut cpu, &mut memory, 0xE000_ED2C), status);
        }
    }
}

#[test]
fn a_debugger_reads_changes_and_stops() {
    // MOVS r0, #1; ADDS r0, #1; B .-2
    let (mut cpu, mut memory) = machine(Config::cortex_m4f(), &[0x2001, 0x3001, 0xE7FD]);
    for number in (0..=18).chain([33]).chain(64..=95) {
        let value = match number {
            16 => 0xA100_0000,
            33 => 0x0300_0000,
            _ => 0x1000 + 16 * number as u32,
        };
        assert!(cpu.set_register(number, value), "{number}");
        assert_eq!(cpu.register(number), Some(value), "{number}");
        if number == 17 {
            assert_eq!(cpu.r[13], value, "MSP is in use");
        }
    }
    assert!(!cpu.set_register(19, 0) && cpu.register(19).is_none());
    assert!(m0(&[]).0.register(64).is_none());

    cpu.set_pc(START);
    cpu.stop_at(&[START + 200, START + 2]);
    for r0 in 1..4 {
        assert_eq!(cpu.run(&mut memory, 1000), Stop::Breakpoint { pc: START + 2 });
        assert_eq!((cpu.pc(), cpu.register(0)), (START + 2, Some(r0)));
    }
    cpu.stop_at(&[]);
    assert_eq!(cpu.run(&mut memory, 1000), Stop::Ran);
}

/// The fetch of either half, or the first access: nothing has happened, and later it all does.
#[test]
fn retry_leaves_no_trace() {
    // LDR.W r0, [r1]; STR.W; LDMIA r1!, {r0, r2}; STMIA; PUSH {r0, r2}
    for (code, retries) in [
        (&[0xF8D1, 0x0000][..], 0..3),
        (&[0xF8C1, 0x0000], 0..3),
        (&[0xC905], 0..2),
        (&[0xC105], 0..2),
        (&[0xB405], 0..2),
    ] {
        for after in retries {
            let (mut cpu, mut memory) = m3(code);
            memory.code_wait = 3;
            (cpu.r[0], cpu.r[1], cpu.r[2]) = (7, RAM, 9);
            let (mut other, mut plain) = m3(code);
            plain.code_wait = 3;
            other.r = cpu.r;
            let before = (cpu.r, cpu.pc, cpu.cycles, cpu.xpsr());
            memory.retry_after = Some(after);
            assert_eq!(cpu.step(&mut memory), Stop::Waiting, "{code:x?} {after}");
            // R15 is only what the instruction under way reads.
            cpu.r[15] = before.0[15];
            assert_eq!((cpu.r, cpu.pc, cpu.cycles, cpu.xpsr()), before, "{code:x?} {after}");
            assert_eq!(cpu.step(&mut memory), Stop::Ran);
            assert_eq!(other.step(&mut plain), Stop::Ran);
            assert_eq!((cpu.r, cpu.pc, cpu.cycles), (other.r, other.pc, other.cycles));
            assert!(memory.ram == plain.ram);
        }
    }
}

#[test]
fn retry_keeps_the_it_block_and_the_reservation() {
    // CMP r0, r0; ITT EQ; LDREQ r0, [r1]; MOVEQ r2, #5
    let (mut cpu, mut memory) = m3(&[0x4280, 0xBF04, 0x6808, 0x2205]);
    cpu.r[1] = RAM;
    cpu.step(&mut memory);
    cpu.step(&mut memory);
    let psr = cpu.xpsr();
    memory.retry_after = Some(1);
    assert_eq!(cpu.step(&mut memory), Stop::Waiting);
    assert_eq!(cpu.xpsr(), psr);
    cpu.step(&mut memory);
    cpu.step(&mut memory);
    assert_eq!((cpu.r[2], cpu.xpsr() & 0x0600_FC00), (5, 0));

    // LDREX r0, [r1]; STREX r2, r3, [r1]
    let (mut cpu, mut memory) = m3(&[0xE851, 0x0F00, 0xE841, 0x3200]);
    (cpu.r[1], cpu.r[2], cpu.r[3]) = (RAM, 8, 4);
    cpu.step(&mut memory);
    memory.retry_after = Some(2);
    assert_eq!(cpu.step(&mut memory), Stop::Waiting);
    assert_eq!((cpu.r[2], memory.word(RAM)), (8, 0));
    assert_eq!(cpu.step(&mut memory), Stop::Ran);
    assert_eq!((cpu.r[2], memory.word(RAM)), (0, 4));
}

#[test]
fn a_handler_that_clears_its_source_is_entered_once() {
    let (mut cpu, mut memory) = m0(&[0xBF00; 8]);
    poke(&mut cpu, &mut memory, 0xE000_E100, 1 << 5);
    memory.set_code(handler(21), &[0x6008, 0x4770]); // STR r0, [r1]; BX LR
    cpu.r[1] = RAM;
    (memory.lines, memory.clear_at) = (Some(1 << 5), Some(RAM));
    // Entry, two instructions, and back in the program for good.
    for ipsr in [21, 21, 0, 0, 0] {
        assert_eq!(cpu.step(&mut memory), Stop::Ran);
        assert_eq!(cpu.ipsr, ipsr);
    }
    assert_eq!(cpu.pc, START + 4);
}
