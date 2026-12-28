//! Windows, loops, exceptions, interrupts, timers, the floating point unit and cycle counts,
//! checked against the text of the ISA manual.

mod common;

use common::Ram;
use silicon::core::{Processor, Stop};
use silicon::mem::Fault;
use xtensa::{cause, Config, Cpu};

const VECTORS: u32 = 0x1000;
const CODE: u32 = 0x2000;
const DATA: u32 = 0x4000;
const STACK: u32 = 0x7f00;

const WINDOW_OVERFLOW: [u32; 3] = [VECTORS, VECTORS + 0x80, VECTORS + 0x100];
const WINDOW_UNDERFLOW: [u32; 3] = [VECTORS + 0x40, VECTORS + 0xc0, VECTORS + 0x140];
const DEBUG: u32 = VECTORS + 0x280;
const KERNEL: u32 = VECTORS + 0x300;
const USER: u32 = VECTORS + 0x340;
const DOUBLE: u32 = VECTORS + 0x3c0;

// Fields of PS.
const EXCM: u32 = 1 << 4;
const UM: u32 = 1 << 5;
const WOE: u32 = 1 << 18;

// Numbers of special registers.
const SAR: u32 = 3;
const BR: u32 = 4;
const LCOUNT: u32 = 2;
const ACCLO: u32 = 16;
const ACCHI: u32 = 17;
const EPC1: u32 = 177;
const DEPC: u32 = 192;
const INTERRUPT: u32 = 226;
const INTCLEAR: u32 = 227;
const INTENABLE: u32 = 228;
const PS: u32 = 230;
const EXCCAUSE: u32 = 232;
const DEBUGCAUSE: u32 = 233;
const CCOUNT: u32 = 234;
const PRID: u32 = 235;
const EXCVADDR: u32 = 238;
const CCOMPARE0: u32 = 240;

// Encodings, chapter "Instruction Formats and Opcodes".

const NOP: u32 = 0x00_20f0;
const NOP_N: u32 = 0xf03d;
const ILL: u32 = 0;
const SYSCALL: u32 = 0x00_5000;
const BREAK: u32 = 0x00_4000;
const BREAK_N: u32 = 0xf02d;
const RETW: u32 = 0x00_0090;
const RFE: u32 = 0x00_3000;
const RFDE: u32 = 0x00_3200;
const RFWO: u32 = 0x00_3400;
const RFWU: u32 = 0x00_3500;

fn rrr(op2: u32, op1: u32, r: u32, s: u32, t: u32) -> u32 {
    op2 << 20 | op1 << 16 | r << 12 | s << 8 | t << 4
}

fn rri8(r: u32, t: u32, s: u32, imm8: i32) -> u32 {
    (imm8 as u32 & 0xff) << 16 | r << 12 | s << 8 | t << 4 | 2
}

fn movi(t: u32, value: i32) -> u32 {
    rri8(10, t, value as u32 >> 8 & 15, value)
}

fn addi(t: u32, s: u32, value: i32) -> u32 {
    rri8(12, t, s, value)
}

fn add(r: u32, s: u32, t: u32) -> u32 {
    rrr(8, 0, r, s, t)
}

fn l8ui(t: u32, s: u32, offset: i32) -> u32 {
    rri8(0, t, s, offset)
}

fn l32i(t: u32, s: u32, offset: i32) -> u32 {
    rri8(2, t, s, offset / 4)
}

fn s8i(t: u32, s: u32, offset: i32) -> u32 {
    rri8(4, t, s, offset)
}

fn s32i(t: u32, s: u32, offset: i32) -> u32 {
    rri8(6, t, s, offset / 4)
}

fn s32c1i(t: u32, s: u32, offset: i32) -> u32 {
    rri8(14, t, s, offset / 4)
}

/// `offset` is negative, -64 to -4.
fn l32e(t: u32, s: u32, offset: i32) -> u32 {
    rrr(0, 9, (offset + 64) as u32 / 4, s, t)
}

fn s32e(t: u32, s: u32, offset: i32) -> u32 {
    rrr(4, 9, (offset + 64) as u32 / 4, s, t)
}

fn rsr(number: u32, t: u32) -> u32 {
    3 << 16 | number << 8 | t << 4
}

fn wsr(number: u32, t: u32) -> u32 {
    rsr(number, t) | 1 << 20
}

fn xsr(number: u32, t: u32) -> u32 {
    6 << 20 | 1 << 16 | number << 8 | t << 4
}

fn rsil(t: u32, level: u32) -> u32 {
    rrr(0, 0, 6, level, t)
}

fn waiti(level: u32) -> u32 {
    rrr(0, 0, 7, level, 0)
}

fn rfi(level: u32) -> u32 {
    rrr(0, 0, 3, level, 1)
}

fn entry(s: u32, frame: u32) -> u32 {
    (frame / 8) << 12 | s << 8 | 3 << 4 | 6
}

fn movsp(t: u32, s: u32) -> u32 {
    rrr(0, 0, 1, s, t)
}

fn rotw(by: i32) -> u32 {
    rrr(4, 0, 8, 0, by as u32 & 15)
}

/// CALL0, CALL4, CALL8 and CALL12 for `window` 0 to 3; `words` counts from the word after the one
/// that holds the instruction.
fn call(window: u32, words: i32) -> u32 {
    (words as u32 & 0x3_ffff) << 6 | window << 4 | 5
}

fn callx(window: u32, s: u32) -> u32 {
    rrr(0, 0, 0, s, 12 + window)
}

/// Branches and loops count from the instruction, four bytes ahead of it.
fn beqz(s: u32, offset: i32) -> u32 {
    ((offset - 4) as u32 & 0xfff) << 12 | s << 8 | 1 << 4 | 6
}

fn jump(offset: i32) -> u32 {
    ((offset - 4) as u32 & 0x3_ffff) << 6 | 6
}

const LOOP: u32 = 8;
const LOOPNEZ: u32 = 9;
const LOOPGTZ: u32 = 10;

fn loop_(kind: u32, s: u32, offset: u32) -> u32 {
    (offset - 4) << 16 | kind << 12 | s << 8 | 7 << 4 | 6
}

/// One after the other, each with its own length.
fn put(ram: &mut Ram, mut addr: u32, code: &[u32]) {
    for word in code {
        let length = if word & 8 == 0 { 3 } else { 2 };
        ram.put(addr, &word.to_le_bytes()[..length]);
        addr += length as u32;
    }
}

/// A core in user mode with windows, all interrupts let through by level, and `code` at CODE.
fn machine_of(config: Config, code: &[u32]) -> (Cpu, Ram) {
    let mut ram = Ram::new(&[(0, 0x8000)]);
    put(&mut ram, CODE, code);
    let mut cpu = Cpu::new(config, 0);
    cpu.pc = CODE;
    cpu.ps = WOE | UM;
    cpu.special.vecbase = VECTORS;
    cpu.set_a(1, STACK);
    (cpu, ram)
}

fn machine(code: &[u32]) -> (Cpu, Ram) {
    machine_of(Config::ESP32, code)
}

fn steps(cpu: &mut Cpu, ram: &mut Ram, count: u32) {
    for _ in 0..count {
        assert_eq!(cpu.step(ram), Stop::Ran, "at {:08x}", cpu.pc);
    }
}

/// Runs `code` and returns the core after it.
fn after(code: &[u32], prepare: impl FnOnce(&mut Cpu)) -> Cpu {
    let (mut cpu, mut ram) = machine(code);
    prepare(&mut cpu);
    steps(&mut cpu, &mut ram, code.len() as u32);
    cpu
}

fn special(cpu: &Cpu, number: u32) -> u32 {
    cpu.read_special(number as u8).unwrap()
}

fn set_special(cpu: &mut Cpu, number: u32, value: u32) {
    cpu.write_special(number as u8, value).unwrap();
}

// ---- Windows ----

#[test]
fn a_call_moves_the_window_and_retw_moves_it_back() {
    for window in 1..=3 {
        let (mut cpu, mut ram) = machine(&[call(window, 0x3f), NOP]);
        put(&mut ram, CODE + 0x100, &[entry(1, 32), RETW]);
        cpu.set_a(4 * window as u8 + 2, 77);
        steps(&mut cpu, &mut ram, 1);
        let link = window << 30 | (CODE + 3);
        assert_eq!((cpu.pc, cpu.window_base), (CODE + 0x100, 0));
        assert_eq!((cpu.a(4 * window as u8), cpu.ps >> 16 & 3), (link, window));
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.window_base as u32, cpu.window_start), (window, 1 | 1 << window));
        assert_eq!((cpu.a(0), cpu.a(1), cpu.a(2)), (link, STACK - 32, 77));
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.window_base, cpu.window_start), (CODE + 3, 0, 1));
        assert_eq!(cpu.a(1), STACK);
    }
}

#[test]
fn callx_and_call0() {
    let (mut cpu, mut ram) = machine(&[callx(2, 3), call(0, 1)]);
    cpu.set_a(3, CODE + 3);
    steps(&mut cpu, &mut ram, 2);
    // CALL0 leaves PS alone and keeps the whole address.
    assert_eq!((cpu.a(8), cpu.a(0)), (2 << 30 | (CODE + 3), CODE + 6));
    assert_eq!((cpu.pc, cpu.ps >> 16 & 3), (CODE + 8, 2));
}

#[test]
fn a_register_of_a_caller_overflows_first() {
    // The frame in the way is `near` groups above, the one after it `size` further.
    for (near, size, vector) in [(1, 1, 0), (2, 1, 0), (1, 2, 1), (3, 2, 1), (1, 3, 2), (2, 3, 2)] {
        let register = 4 * near;
        let (mut cpu, mut ram) = machine(&[movi(register, 5)]);
        cpu.window_base = 14;
        cpu.window_start = [0, near, near + size]
            .iter()
            .fold(0, |bits, up| bits | 1 << ((14 + up) & 15));
        let before = cpu.registers;
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(cpu.pc, WINDOW_OVERFLOW[vector]);
        assert_eq!(cpu.window_base as u32, (14 + near) & 15);
        assert_eq!((cpu.ps >> 8 & 15, cpu.ps & EXCM), (14, EXCM));
        assert_eq!(special(&cpu, EPC1), CODE);
        assert_eq!(cpu.registers, before);
    }
}

#[test]
fn the_register_below_the_caller_is_free() {
    let cpu = after(&[movi(7, 5)], |cpu| cpu.window_start = 1 | 1 << 2);
    assert_eq!((cpu.pc, cpu.a(7)), (CODE + 3, 5));
}

#[test]
fn no_window_check_without_woe_or_in_an_exception() {
    for ps in [0, WOE | EXCM] {
        let cpu = after(&[movi(12, 5)], |cpu| {
            cpu.window_start = 0xffff;
            cpu.ps = ps;
        });
        assert_eq!((cpu.pc, cpu.a(12)), (CODE + 3, 5));
    }
}

#[test]
fn entry_overflows_for_the_window_of_its_call() {
    let (mut cpu, mut ram) = machine(&[entry(1, 32)]);
    cpu.ps |= 2 << 16;
    cpu.window_start = 1 | 1 << 2 | 1 << 3;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.window_base), (WINDOW_OVERFLOW[0], 2));
}

#[test]
fn retw_underflows_when_the_caller_is_on_the_stack() {
    for window in 1..=3 {
        let (mut cpu, mut ram) = machine(&[RETW]);
        cpu.window_base = 1;
        cpu.window_start = 1 << 1;
        cpu.set_a(0, window << 30 | (CODE + 0x100));
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(cpu.pc, WINDOW_UNDERFLOW[window as usize - 1]);
        assert_eq!(cpu.window_base as u32, (1 + 16 - window) & 15);
        assert_eq!((cpu.ps >> 8 & 15, special(&cpu, EPC1)), (1, CODE));
        assert_eq!(cpu.window_start, 1 << 1);
    }
}

#[test]
fn retw_to_a_frame_of_another_size_is_illegal() {
    for (link, start) in [(0, 1 << 4 | 1 << 3), (1 << 30, 1 << 4 | 1 << 2)] {
        let (mut cpu, mut ram) = machine(&[RETW]);
        cpu.window_base = 4;
        cpu.window_start = start;
        cpu.set_a(0, link);
        assert!(matches!(
            cpu.step(&mut ram),
            Stop::Fault {
                cause: cause::ILLEGAL,
                ..
            }
        ));
    }
}

#[test]
fn entry_is_illegal_without_windows_or_with_a_high_register() {
    for (register, ps) in [(1, UM), (1, WOE | EXCM), (4, WOE)] {
        let (mut cpu, mut ram) = machine(&[entry(register, 32)]);
        cpu.ps = ps;
        assert!(matches!(
            cpu.step(&mut ram),
            Stop::Fault {
                cause: cause::ILLEGAL,
                ..
            }
        ));
    }
}

#[test]
fn rfwo_and_rfwu_end_the_handlers() {
    for (code, start) in [(RFWO, 1 << 5), (RFWU, 1 << 5 | 1 << 7)] {
        let (mut cpu, mut ram) = machine(&[code]);
        cpu.window_base = 7;
        cpu.window_start = if code == RFWO { 1 << 5 | 1 << 7 } else { 1 << 5 };
        cpu.ps = WOE | EXCM | 5 << 8;
        set_special(&mut cpu, EPC1, 0x1234);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.window_base, cpu.window_start), (0x1234, 5, start));
        assert_eq!(cpu.ps & EXCM, 0);
    }
}

/// The handlers of section "Window Overflow/Underflow Examples".
fn window_handlers(ram: &mut Ram) {
    for window in 1..=3u32 {
        // Four registers go below the stack pointer of the callee, the others below that of the
        // caller's caller.
        let callee = 4 * window + 1;
        let mut save = vec![s32e(0, callee, -16)];
        let mut restore = [0, 1, 2].map(|n| l32e(n, callee, -16 + 4 * n as i32)).to_vec();
        if window > 1 {
            save.push(l32e(0, 1, -12));
            restore.push(l32e(4 * window - 1, 1, -12));
        }
        save.extend([1, 2, 3].map(|n| s32e(n, callee, -16 + 4 * n as i32)));
        restore.push(l32e(3, callee, -12 + 8));
        for n in 4..4 * window {
            let offset = -16 - 16 * (window as i32 - 1) + 4 * (n as i32 - 4);
            save.push(s32e(n, 0, offset));
            restore.push(l32e(n, 4 * window - 1, offset));
        }
        save.push(RFWO);
        restore.push(RFWU);
        put(ram, WINDOW_OVERFLOW[window as usize - 1], &save);
        put(ram, WINDOW_UNDERFLOW[window as usize - 1], &restore);
    }
}

#[test]
fn deep_recursion_spills_and_restores_every_window() {
    for window in 1..=3u32 {
        // sum(n) = n == 0 ? 0 : n + sum(n - 1), with n kept in the frame during the call. The
        // argument and the result are in a2 of the callee.
        let theirs = 4 * window + 2;
        let start = [call(window, 0x3f), jump(0)];
        let (mut cpu, mut ram) = machine(&start);
        let sum = [
            entry(1, 64),
            beqz(2, 15),
            addi(theirs, 2, -1),
            // Back to `sum`, from the third word.
            call(window, -3),
            add(2, 2, theirs),
            NOP,
            RETW,
        ];
        put(&mut ram, CODE + 0x100, &sum);
        window_handlers(&mut ram);
        // The frame of the caller's caller, for the first to be spilled.
        ram.put_word(STACK - 12, STACK - 0x40);
        cpu.set_a(theirs as u8, 40);
        let mut overflows = 0;
        let mut underflows = 0;
        for _ in 0..10_000 {
            assert_eq!(cpu.step(&mut ram), Stop::Ran, "at {:08x}", cpu.pc);
            overflows += (cpu.pc == WINDOW_OVERFLOW[window as usize - 1]) as u32;
            underflows += (cpu.pc == WINDOW_UNDERFLOW[window as usize - 1]) as u32;
        }
        assert_eq!(cpu.pc, CODE + 3, "CALL{}", 4 * window);
        assert_eq!((cpu.a(theirs as u8), cpu.a(1)), (820, STACK));
        assert_eq!((cpu.window_base, cpu.window_start), (0, 1));
        assert!(overflows > 25 && overflows == underflows, "{overflows} {underflows}");
    }
}

#[test]
fn movsp_needs_the_caller_in_its_registers() {
    let cpu = after(&[movsp(1, 3)], |cpu| {
        cpu.window_start = 1 | 1 << 14;
        cpu.set_a(3, 0x5000);
    });
    assert_eq!(cpu.a(1), 0x5000);
    // Otherwise a handler has to move the save area; that is no fault of the program.
    let cpu = after(&[movsp(1, 3)], |_| {});
    assert_eq!((cpu.pc, special(&cpu, EXCCAUSE)), (USER, cause::ALLOCA));
}

#[test]
fn rotw_moves_only_the_window() {
    let cpu = after(&[rotw(-3), rotw(1)], |cpu| cpu.ps = EXCM);
    assert_eq!((cpu.window_base, cpu.window_start), (14, 1));
}

// ---- Loops ----

#[test]
fn a_loop_runs_as_often_as_told() {
    for (kind, count, laps) in [
        (LOOP, 3, 3),
        (LOOPNEZ, 3, 3),
        (LOOPGTZ, 3, 3),
        (LOOP, 1, 1),
        (LOOPNEZ, 0, 0),
        (LOOPGTZ, 0, 0),
        (LOOPGTZ, -5, 0),
    ] {
        let (mut cpu, mut ram) = machine(&[loop_(kind, 2, 9), addi(3, 3, 1), addi(4, 4, 2), jump(0)]);
        cpu.set_a(2, count as u32);
        steps(&mut cpu, &mut ram, 1 + 2 * laps + 1);
        assert_eq!(
            (cpu.a(3), cpu.a(4), cpu.pc),
            (laps, 2 * laps, CODE + 9),
            "{kind} {count}"
        );
        if laps > 0 {
            assert_eq!(cpu.loop_count, 0);
        }
    }
}

#[test]
fn a_jump_to_the_end_of_a_loop_leaves_it() {
    let (mut cpu, mut ram) = machine(&[loop_(LOOP, 2, 9), jump(6), NOP, NOP]);
    cpu.set_a(2, 5);
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.pc, cpu.loop_count), (CODE + 9, 4));
}

#[test]
fn a_branch_that_is_not_taken_can_end_a_loop() {
    let (mut cpu, mut ram) = machine(&[loop_(LOOP, 2, 6), beqz(2, 20)]);
    cpu.set_a(2, 2);
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.pc, cpu.loop_count), (CODE + 3, 0));
}

#[test]
fn no_loop_back_in_an_exception_handler() {
    let (mut cpu, mut ram) = machine(&[loop_(LOOP, 2, 6), NOP]);
    cpu.set_a(2, 5);
    cpu.ps |= EXCM;
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.pc, special(&cpu, LCOUNT)), (CODE + 6, 4));
}

// ---- Exceptions ----

#[test]
fn an_exception_goes_to_the_vector_of_the_mode() {
    for (ps, vector) in [(UM, USER), (0, KERNEL)] {
        let (mut cpu, mut ram) = machine(&[NOP, SYSCALL]);
        put(&mut ram, vector, &[RFE]);
        cpu.ps = WOE | ps;
        steps(&mut cpu, &mut ram, 2);
        assert_eq!((cpu.pc, cpu.ps), (vector, WOE | ps | EXCM));
        assert_eq!(
            (special(&cpu, EPC1), special(&cpu, EXCCAUSE)),
            (CODE + 3, cause::SYSTEM_CALL)
        );
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.ps), (CODE + 3, WOE | ps));
    }
}

#[test]
fn an_exception_in_a_handler_is_a_double_exception() {
    let (mut cpu, mut ram) = machine(&[SYSCALL]);
    put(&mut ram, DOUBLE, &[RFDE]);
    cpu.ps |= EXCM;
    set_special(&mut cpu, EPC1, 0x1234);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!(
        (cpu.pc, special(&cpu, DEPC), special(&cpu, EPC1)),
        (DOUBLE, CODE, 0x1234)
    );
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.ps & EXCM), (CODE, EXCM));
}

/// The fault that `code` is reported with; it must not change a register.
fn fault(code: u32, prepare: impl FnOnce(&mut Cpu, &mut Ram)) -> (Cpu, u32, u32, Option<Fault>) {
    let (mut cpu, mut ram) = machine(&[code]);
    prepare(&mut cpu, &mut ram);
    let before = cpu.registers;
    let Stop::Fault { pc, cause, value, bus } = cpu.step(&mut ram) else {
        panic!("{code:06x} is no fault")
    };
    assert_eq!((pc, cpu.pc, special(&cpu, EXCCAUSE)), (CODE, USER, cause));
    assert_eq!(cpu.registers, before);
    (cpu, cause, value, bus)
}

#[test]
fn faults_name_their_cause_and_address() {
    let (_, cause, value, bus) = fault(0x00_0010, |_, _| {});
    assert_eq!((cause, value, bus), (cause::ILLEGAL, 0x10, None));

    // QUOS a4, a3, a2
    let (_, cause, ..) = fault(rrr(13, 2, 4, 3, 2), |cpu, _| cpu.set_a(3, 1));
    assert_eq!(cause, cause::DIVIDE_BY_ZERO);

    for (code, want) in [
        (l32i(3, 2, 8), cause::LOAD_PROHIBITED),
        (s32i(3, 2, 8), cause::STORE_PROHIBITED),
    ] {
        let (cpu, cause, value, bus) = fault(code, |cpu, _| cpu.set_a(2, 0x9000_0000));
        assert_eq!((cause, value, bus), (want, 0x9000_0008, Some(Fault::Unmapped)));
        assert_eq!(special(&cpu, EXCVADDR), 0x9000_0008);
    }
}

#[test]
fn a_fetch_from_nowhere_and_a_missing_vector() {
    let (mut cpu, mut ram) = machine(&[]);
    cpu.pc = 0x9000_0001;
    let stop = Stop::Fault {
        pc: 0x9000_0001,
        cause: cause::FETCH_PROHIBITED,
        value: 0x9000_0001,
        bus: Some(Fault::Unmapped),
    };
    assert_eq!(cpu.step(&mut ram), stop);
    assert_eq!((cpu.pc, special(&cpu, EXCVADDR)), (USER, 0x9000_0001));

    cpu.reset(CODE);
    cpu.special.vecbase = 0x9000_0000;
    let lockup = Stop::Lockup { pc: 0x9000_0300 };
    put(&mut ram, CODE, &[ILL]);
    cpu.ps = 0;
    assert!(matches!(cpu.step(&mut ram), Stop::Fault { .. }));
    assert_eq!((cpu.step(&mut ram), cpu.step(&mut ram)), (lockup, lockup));
    cpu.reset(CODE + 3);
    put(&mut ram, CODE + 3, &[NOP]);
    assert_eq!(cpu.step(&mut ram), Stop::Ran);
}

#[test]
fn the_instruction_bus_moves_whole_words_only() {
    let mut ram = Ram::new(&[(CODE, 0x100), (0x4008_0000, 0x100)]);
    put(
        &mut ram,
        CODE,
        &[l32i(3, 2, 4), l8ui(3, 2, 4), s8i(3, 2, 4), rri8(1, 3, 2, 2)],
    );
    ram.put_word(0x4008_0004, 0x1234_5678);
    let mut cpu = Cpu::new(Config::ESP32, 0);
    cpu.set_a(2, 0x4008_0000);
    for (pc, faults) in [(CODE, false), (CODE + 3, true), (CODE + 6, true), (CODE + 9, true)] {
        cpu.pc = pc;
        let stop = Stop::Fault {
            pc,
            cause: cause::LOAD_STORE_ERROR,
            value: 0x4008_0004,
            bus: None,
        };
        assert_eq!(cpu.step(&mut ram), if faults { stop } else { Stop::Ran });
    }
    assert_eq!(cpu.a(3), 0x1234_5678);
}

#[test]
fn unaligned_accesses_depend_on_the_memory() {
    let (mut cpu, mut ram) = machine(&[s32i(3, 2, 0), l32i(4, 2, 0)]);
    cpu.set_a(2, DATA + 1);
    cpu.set_a(3, 0x1122_3344);
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.a(4), ram.word(DATA)), (0x1122_3344, 0x2233_4400));

    let (cpu, cause, value, bus) = fault(l32i(4, 2, 0), |cpu, ram| {
        cpu.set_a(2, DATA + 2);
        ram.strict = true;
    });
    assert_eq!(
        (cause, value, bus),
        (cause::ALIGNMENT, DATA + 2, Some(Fault::Misaligned))
    );
    assert_eq!(special(&cpu, EXCVADDR), DATA + 2);

    // L32AI, S32RI and S32C1I insist on it.
    for code in [rri8(11, 4, 2, 0), rri8(15, 4, 2, 0), s32c1i(4, 2, 0)] {
        let (_, cause, value, bus) = fault(code, |cpu, _| cpu.set_a(2, DATA + 2));
        assert_eq!((cause, value, bus), (cause::ALIGNMENT, DATA + 2, None));
    }
}

#[test]
fn break_is_reported_and_then_raises_its_exception() {
    for (code, bit) in [(BREAK, 1 << 3), (BREAK_N, 1 << 4)] {
        let (mut cpu, mut ram) = machine(&[code, NOP]);
        put(&mut ram, DEBUG, &[rfi(6)]);
        let ps = cpu.ps;
        assert_eq!(cpu.step(&mut ram), Stop::Breakpoint { pc: CODE });
        assert_eq!((cpu.pc, cpu.cycles), (CODE, 0));
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.ps), (DEBUG, ps | EXCM | 6));
        assert_eq!((special(&cpu, DEBUGCAUSE), cpu.special.epc[6]), (bit, CODE));
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.ps), (CODE, ps));
        // From level 6 on it does nothing.
        cpu.ps |= 6;
        steps(&mut cpu, &mut ram, 1);
        assert!(cpu.pc > CODE && cpu.pc <= CODE + 3);
    }
}

#[test]
fn stop_at_stops_once_each_time() {
    let (mut cpu, mut ram) = machine(&[NOP, NOP, jump(-3)]);
    cpu.stop_at(&[CODE + 3]);
    steps(&mut cpu, &mut ram, 1);
    for _ in 0..2 {
        assert_eq!(cpu.step(&mut ram), Stop::Breakpoint { pc: CODE + 3 });
        steps(&mut cpu, &mut ram, 2);
    }
}

#[test]
fn a_busy_bus_starts_the_instruction_again() {
    let (mut cpu, mut ram) = machine(&[l32i(3, 2, 0)]);
    cpu.set_a(2, DATA);
    ram.put_word(DATA, 9);
    ram.waits = (1, 5, 0);
    ram.busy = Some(DATA);
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    assert_eq!((cpu.pc, cpu.cycles, cpu.instructions), (CODE, 0, 0));
    ram.busy = None;
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.a(3), cpu.instructions), (9, 1));
    // Two halfwords fetched, one read, and 2 cycles of the load.
    assert_eq!(cpu.cycles, 2 + 5 + 2);
}

// ---- Interrupts and timers ----

#[test]
fn a_level_1_interrupt_is_an_exception() {
    let (mut cpu, mut ram) = machine(&[NOP, NOP]);
    put(&mut ram, USER, &[NOP, RFE]);
    set_special(&mut cpu, INTENABLE, 1 << 3);
    // Interrupt 4 has the same level but is not enabled.
    ram.lines = Some(1 << 3 | 1 << 4);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, special(&cpu, EXCCAUSE)), (USER + 3, cause::LEVEL_1_INTERRUPT));
    assert_eq!((special(&cpu, EPC1), special(&cpu, INTERRUPT)), (CODE, 1 << 3 | 1 << 4));
    ram.lines = Some(0);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.ps & EXCM), (CODE, 0));
}

#[test]
fn high_levels_have_registers_and_vectors_of_their_own() {
    // An interrupt of each level: XCHAL_INT*_LEVEL in core-isa.h.
    for (level, interrupt) in [(2, 19), (3, 23), (4, 24), (5, 26)] {
        let (mut cpu, mut ram) = machine(&[NOP, NOP]);
        let vector = VECTORS + 0x180 + 0x40 * (level - 2);
        put(&mut ram, vector, &[rfi(level)]);
        set_special(&mut cpu, INTENABLE, u32::MAX);
        cpu.ps |= level - 1;
        let ps = cpu.ps;
        cpu.set_interrupts(1 << interrupt);
        cpu.stop_at(&[vector]);
        assert_eq!(cpu.step(&mut ram), Stop::Breakpoint { pc: vector });
        assert_eq!(cpu.ps, WOE | UM | EXCM | level);
        assert_eq!(
            (cpu.special.epc[level as usize], cpu.special.eps[level as usize]),
            (CODE, ps)
        );
        cpu.set_interrupts(0);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.pc, cpu.ps), (CODE, ps));
    }
}

#[test]
fn a_level_holds_back_its_own_and_lower_ones() {
    // Level 3 at level 3, and during an exception, which counts as level 3.
    for ps in [3, EXCM] {
        let (mut cpu, mut ram) = machine(&[NOP, NOP]);
        set_special(&mut cpu, INTENABLE, u32::MAX);
        cpu.ps = ps;
        cpu.set_interrupts(1 << 23);
        steps(&mut cpu, &mut ram, 1);
        assert_eq!(cpu.pc, CODE + 3);
        // Level 4 comes first and does not wait.
        cpu.set_interrupts(1 << 23 | 1 << 24);
        cpu.stop_at(&[VECTORS + 0x200]);
        assert!(matches!(cpu.step(&mut ram), Stop::Breakpoint { .. }));
    }
}

#[test]
fn rsil_lets_a_waiting_interrupt_in() {
    let (mut cpu, mut ram) = machine(&[rsil(2, 3), NOP, rsil(3, 0), NOP]);
    set_special(&mut cpu, INTENABLE, 1 << 3);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.a(2), cpu.level()), (WOE | UM, 3));
    cpu.set_interrupts(1 << 3);
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.pc, cpu.a(3)), (CODE + 9, WOE | UM | 3));
    cpu.stop_at(&[USER]);
    assert_eq!(cpu.step(&mut ram), Stop::Breakpoint { pc: USER });
}

#[test]
fn the_nmi_comes_once_for_each_edge() {
    let (mut cpu, mut ram) = machine(&[NOP]);
    let vector = VECTORS + 0x2c0;
    put(&mut ram, vector, &[rfi(7)]);
    cpu.ps |= 6;
    for _ in 0..2 {
        cpu.set_interrupts(0);
        cpu.set_interrupts(1 << 14);
        // Not in INTENABLE, and above every other level.
        steps(&mut cpu, &mut ram, 1);
        assert_eq!((cpu.special.epc[7], cpu.pc), (CODE, CODE));
        put(&mut ram, CODE, &[jump(0)]);
        cpu.special.epc[7] = 0;
        steps(&mut cpu, &mut ram, 3);
        assert_eq!(cpu.special.epc[7], 0);
    }
}

#[test]
fn edges_are_kept_and_levels_are_not() {
    let (mut cpu, _) = machine(&[]);
    // 10 and 22 count edges, 3 is a level.
    cpu.set_interrupts(1 << 3 | 1 << 10);
    cpu.set_interrupts(1 << 22);
    assert_eq!(special(&cpu, INTERRUPT), 1 << 10 | 1 << 22);
    set_special(&mut cpu, INTCLEAR, 1 << 10 | 1 << 22);
    // Still high, but no new edge.
    cpu.set_interrupts(1 << 22 | 1 << 3);
    assert_eq!(special(&cpu, INTERRUPT), 1 << 3);
    set_special(&mut cpu, INTCLEAR, 1 << 3);
    assert_eq!(special(&cpu, INTERRUPT), 1 << 3);
    // Only software sets 7 and 29, by INTSET; the lines have no way to them.
    cpu.set_interrupts(1 << 6 | 1 << 7 | 1 << 11 | 1 << 29);
    assert_eq!(special(&cpu, INTERRUPT), 0);
    set_special(&mut cpu, INTERRUPT, 1 << 7 | 1 << 3);
    assert_eq!(special(&cpu, INTERRUPT), 1 << 7);
}

#[test]
fn waiti_sleeps_until_an_interrupt_is_taken() {
    let (mut cpu, mut ram) = machine(&[waiti(2), NOP]);
    set_special(&mut cpu, INTENABLE, 1 << 3 | 1 << 23);
    cpu.ps |= 5;
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    assert_eq!((cpu.pc, cpu.level(), cpu.wake()), (CODE + 3, 2, None));
    // Level 1 is held back and does not wake.
    cpu.set_interrupts(1 << 3);
    let cycles = cpu.cycles;
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    assert!(cpu.waiting() && cpu.cycles == cycles);
    cpu.set_interrupts(1 << 23);
    assert!(!cpu.waiting());
    put(&mut ram, VECTORS + 0x1c0, &[NOP]);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, cpu.special.epc[3]), (VECTORS + 0x1c3, CODE + 3));
}

#[test]
fn ccompare_wakes_and_interrupts_when_ccount_matches() {
    let (mut cpu, mut ram) = machine(&[waiti(0), NOP]);
    put(&mut ram, USER, &[NOP, wsr(CCOMPARE0, 2), RFE]);
    cpu.cycles = 5000;
    set_special(&mut cpu, INTENABLE, 1 << 6);
    set_special(&mut cpu, CCOUNT, 100);
    set_special(&mut cpu, CCOMPARE0, 350);
    assert_eq!(special(&cpu, CCOUNT), 100);
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    assert_eq!(cpu.wake(), Some(5250));
    cpu.skip_to(5249);
    assert_eq!(cpu.step(&mut ram), Stop::Waiting);
    cpu.skip_to(5250);
    cpu.skip_to(1);
    assert_eq!((cpu.cycles, special(&cpu, CCOUNT)), (5250, 350));
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, special(&cpu, INTERRUPT)), (USER + 3, 1 << 6));
    // Writing CCOMPARE ends the interrupt.
    steps(&mut cpu, &mut ram, 2);
    assert_eq!((cpu.pc, special(&cpu, INTERRUPT)), (CODE + 3, 0));
    // The next match is when CCOUNT has gone round to 0.
    assert_eq!(cpu.wake(), Some(4900 + (1 << 32)));
}

#[test]
fn a_change_of_ccount_moves_the_match_and_a_stopped_clock_delays_it() {
    let (mut cpu, _) = machine(&[]);
    set_special(&mut cpu, CCOMPARE0, 1000);
    set_special(&mut cpu, CCOUNT, 900);
    assert_eq!(cpu.wake(), Some(100));
    cpu.pass(70);
    assert_eq!((cpu.cycles, special(&cpu, CCOUNT), cpu.wake()), (70, 900, Some(170)));
    // A match in this very cycle is over already.
    set_special(&mut cpu, CCOMPARE0, 900);
    assert_eq!(cpu.wake(), Some(70 + (1 << 32)));
}

#[test]
fn a_reset_starts_ccount_and_keeps_time() {
    let (mut cpu, mut ram) = machine(&[NOP]);
    cpu.special.prid = 0xabab;
    steps(&mut cpu, &mut ram, 1);
    cpu.cycles = 700;
    cpu.set_interrupts(1 << 3 | 1 << 10);
    cpu.reset(0x4000_0400);
    assert_eq!((cpu.pc, cpu.cycles, cpu.instructions), (0x4000_0400, 700, 1));
    assert_eq!((special(&cpu, CCOUNT), special(&cpu, PRID)), (0, 0xabab));
    // Interrupts off, exception mode, no windows; the vectors are in the mask ROM.
    assert_eq!((special(&cpu, PS), cpu.special.vecbase), (0x1f, 0x4000_0000));
    assert_eq!((cpu.window_base, cpu.window_start), (0, 1));
    // The line is still high, the edge is forgotten.
    assert_eq!(special(&cpu, INTERRUPT), 1 << 3);
}

// ---- Data ----

#[test]
fn s32c1i_stores_only_if_the_word_is_as_expected() {
    for (expected, stored) in [(5, 9), (6, 5)] {
        let (mut cpu, mut ram) = machine(&[s32c1i(3, 2, 4)]);
        ram.put_word(DATA + 4, 5);
        cpu.set_a(2, DATA);
        cpu.set_a(3, 9);
        cpu.scompare1 = expected;
        steps(&mut cpu, &mut ram, 1);
        // The register gets the old word in both cases.
        assert_eq!((cpu.a(3), ram.word(DATA + 4)), (5, stored));
    }
}

#[test]
fn l32r_reads_below_the_instruction() {
    // The instruction stands at 3, the next word boundary is 4, and the offset is -4.
    let (mut cpu, mut ram) = machine(&[NOP, 0xffff << 8 | 2 << 4 | 1]);
    cpu.pc = CODE + 3;
    let word = ram.word(CODE);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!(cpu.a(2), word);
}

#[test]
fn shifts_use_all_of_sar() {
    // SLL a4, a2; SRL a5, a2; SRA a6, a2; SRC a7, a2, a3
    let code = [
        rrr(10, 1, 4, 2, 0),
        rrr(9, 1, 5, 0, 2),
        rrr(11, 1, 6, 0, 2),
        rrr(8, 1, 7, 2, 3),
    ];
    for (sar, left, right, arithmetic, pair) in [
        (0, 0, 0x8765_4321, 0x8765_4321, 0x1111_2222),
        (4, 0x1000_0000, 0x0876_5432, 0xf876_5432, 0x1111_1222),
        (28, 0x7654_3210, 8, 0xffff_fff8, 0x7654_3211),
        (32, 0x8765_4321, 0, 0xffff_ffff, 0x8765_4321),
    ] {
        let cpu = after(&code, |cpu| {
            cpu.set_a(2, 0x8765_4321);
            cpu.set_a(3, 0x1111_2222);
            set_special(cpu, SAR, sar);
        });
        let have = [4, 5, 6, 7].map(|register| cpu.a(register));
        assert_eq!(have, [left, right, arithmetic, pair], "by {sar}");
    }
}

#[test]
fn shift_amounts_from_registers() {
    // SSR, SSL, SSA8L, SSA8B with 5, and SSAI 21
    for (code, sar) in [(0, 5), (1, 27), (2, 8), (3, 24)].map(|(r, sar)| (rrr(4, 0, r, 2, 0), sar)) {
        assert_eq!(after(&[code], |cpu| cpu.set_a(2, 5)).sar, sar);
    }
    assert_eq!(after(&[rrr(4, 0, 4, 5, 1)], |_| {}).sar, 21);
    // SSL with 0 makes 32, so that SLL leaves the value alone.
    assert_eq!(after(&[rrr(4, 0, 1, 2, 0)], |_| {}).sar, 32);
}

/// The result of an RRR instruction with these operands in s and t.
fn result(op2: u32, op1: u32, s: u32, t: u32) -> u32 {
    let (mut cpu, mut ram) = machine_of(Config::ESP32S3, &[rrr(op2, op1, 4, 2, 3)]);
    cpu.set_a(2, s);
    cpu.set_a(3, t);
    steps(&mut cpu, &mut ram, 1);
    cpu.a(4)
}

#[test]
fn arithmetic() {
    let minus = |n: u32| n.wrapping_neg();
    for (name, op2, op1, s, t, want) in [
        ("ADDX4", 10, 0, 3, 5, 17),
        ("SUBX8", 15, 0, 3, 5, 19),
        ("MUL16U", 12, 1, 0x1_ffff, 0xffff, 0xfffe_0001),
        ("MUL16S", 13, 1, 0x1_ffff, 5, minus(5)),
        ("SALTU", 6, 2, 1, u32::MAX, 1),
        ("SALT", 7, 2, 1, u32::MAX, 0),
        ("MULL", 8, 2, 0x1_0001, 0x1_0001, 0x2_0001),
        ("MULUH", 10, 2, u32::MAX, u32::MAX, 0xffff_fffe),
        ("MULSH", 11, 2, u32::MAX, u32::MAX, 0),
        ("QUOU", 12, 2, minus(7), 2, 0x7fff_fffc),
        ("QUOS", 13, 2, minus(7), 2, minus(3)),
        ("QUOS", 13, 2, 0x8000_0000, u32::MAX, 0x8000_0000),
        ("REMU", 14, 2, 7, 4, 3),
        ("REMS", 15, 2, minus(7), 4, minus(3)),
        ("REMS", 15, 2, 0x8000_0000, u32::MAX, 0),
        ("MIN", 4, 3, minus(1), 1, minus(1)),
        ("MAX", 5, 3, minus(1), 1, 1),
        ("MINU", 6, 3, minus(1), 1, 1),
        ("MAXU", 7, 3, minus(1), 1, minus(1)),
    ] {
        assert_eq!(result(op2, op1, s, t), want, "{name}");
    }
}

#[test]
fn single_operands() {
    let run = |code, value| after(&[code], |cpu| cpu.set_a(2, value)).a(4);
    // NEG and ABS have the operand in t.
    assert_eq!(run(rrr(6, 0, 4, 0, 2), 5), 5u32.wrapping_neg());
    assert_eq!(run(rrr(6, 0, 4, 1, 2), 5u32.wrapping_neg()), 5);
    for (value, nsa, nsau) in [(0, 31, 32), (u32::MAX, 31, 0), (0x00ff_0000, 7, 8), (0xff00_0000, 7, 0)] {
        assert_eq!(
            (run(rrr(4, 0, 14, 2, 4), value), run(rrr(4, 0, 15, 2, 4), value)),
            (nsa, nsau)
        );
    }
    // SEXT and CLAMPS with bit 7
    assert_eq!(run(rrr(2, 3, 4, 2, 0), 0x1280), 0xffff_ff80);
    for (value, want) in [(200, 127), (100, 100), (200u32.wrapping_neg(), 128u32.wrapping_neg())] {
        assert_eq!(run(rrr(3, 3, 4, 2, 0), value), want);
    }
}

#[test]
fn salt_is_for_the_lx7_only() {
    let (_, cause, ..) = fault(rrr(7, 2, 4, 2, 3), |_, _| {});
    assert_eq!(cause, cause::ILLEGAL);
}

#[test]
fn booleans() {
    // ANDB, ANDBC, ORB, ORBC, XORB b0, b1, b2
    for (op2, table) in [(0, 0b1000), (1, 0b0010), (2, 0b1110), (3, 0b1011), (4, 0b0110)] {
        for (operands, b1, b2) in [(0, 0, 0), (1, 1, 0), (2, 0, 1), (3, 1, 1)] {
            let cpu = after(&[rrr(op2, 2, 0, 1, 2)], |cpu| cpu.booleans = b1 << 1 | b2 << 2);
            assert_eq!(cpu.booleans & 1, table >> operands & 1, "{op2} {operands}");
        }
    }
    // ANY4, ALL4 b0, b4:b7 and ANY8, ALL8 b0, b8:b15
    for (r, s, set, want) in [
        (8, 4, 0x0040, 1),
        (8, 4, 0xff0e, 0),
        (9, 4, 0x00f0, 1),
        (9, 4, 0x00e0, 0),
        (10, 8, 0x8000, 1),
        (11, 8, 0xff00, 1),
        (11, 8, 0x7f00, 0),
    ] {
        let cpu = after(&[rrr(0, 0, r, s, 0)], |cpu| set_special(cpu, BR, set));
        assert_eq!(special(&cpu, BR) & 1, want, "{r} {set:04x}");
    }
}

#[test]
fn mac16_multiplies_halves() {
    let mac = |op1: u32, first: u32| {
        // MUL.AA and its relatives with a2 and a3, on an accumulator of 1000
        after(&[7 << 20 | op1 << 16 | 2 << 8 | 3 << 4 | 4], |cpu| {
            cpu.accumulator = 1000;
            cpu.set_a(2, first);
            cpu.set_a(3, 0x0003_0005);
        })
        .accumulator
    };
    let halves = 0x0002_fffe;
    // UMUL.AA.LL, and MUL.AA with LL, HL, LH, HH
    assert_eq!(mac(0, halves), 0xfffe * 5);
    assert_eq!([4, 5, 6, 7].map(|op1| mac(op1, halves)), [-10, 10, -6, 6]);
    // MULA and MULS
    assert_eq!((mac(8, halves), mac(12, halves)), (990, 1010));
}

#[test]
fn the_accumulator_has_40_bits() {
    let mut cpu = after(&[7 << 20 | 8 << 16 | 2 << 8 | 2 << 4 | 4], |cpu| {
        set_special(cpu, ACCLO, u32::MAX);
        set_special(cpu, ACCHI, 0x7f);
        cpu.set_a(2, 1);
    });
    assert_eq!((special(&cpu, ACCLO), special(&cpu, ACCHI)), (0, 0xffff_ff80));
    set_special(&mut cpu, ACCLO, 7);
    assert_eq!(cpu.accumulator, -(1i64 << 39) + 7);
}

#[test]
fn mac16_loads_beside_the_product() {
    // MULA.DD.LL.LDINC m0, a2, m0, m2: the product takes the old m0. LDDEC m1, a2
    let (mut cpu, mut ram) = machine(&[0x08_0204, 9 << 20 | 1 << 12 | 2 << 8 | 4]);
    cpu.mac = [3, 0, 4, 0];
    cpu.set_a(2, DATA);
    ram.put_word(DATA, 21);
    ram.put_word(DATA + 4, 22);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.accumulator, cpu.mac[0], cpu.a(2)), (12, 22, DATA + 4));
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.mac, cpu.a(2)), ([22, 21, 4, 0], DATA));
}

#[test]
fn special_registers_exchange_and_refuse() {
    let cpu = after(&[xsr(SAR, 2), rsr(PRID, 3)], |cpu| {
        cpu.set_a(2, 7);
        cpu.sar = 30;
        cpu.special.prid = 0xcdcd;
    });
    assert_eq!((cpu.a(2), cpu.sar, cpu.a(3)), (30, 7, 0xcdcd));
    // 200 is no register.
    for code in [rsr(200, 2), wsr(200, 2), xsr(200, 2)] {
        assert_eq!(fault(code, |_, _| {}).1, cause::ILLEGAL);
    }
}

#[test]
fn threadptr_and_the_tlb() {
    // WUR.THREADPTR a2; RUR.THREADPTR a3; WDTLB a4, a5; RDTLB1 a6, a5
    let code = [0xf3_e720, 0xe3_3e70, rrr(5, 0, 14, 5, 4), rrr(5, 0, 15, 5, 6)];
    let cpu = after(&code, |cpu| {
        cpu.set_a(2, 0x1234);
        cpu.set_a(4, 15);
        cpu.set_a(5, 0x3fff_0000);
    });
    assert_eq!((cpu.a(3), cpu.threadptr), (0x1234, 0x1234));
    assert_eq!((cpu.a(6), cpu.special.region_attributes[1][1]), (0x2000_000f, 15));
}

#[test]
fn what_is_not_modelled_is_noted() {
    // The first word of EE.ZERO.Q q0 has 4 in its lowest bits, F64ITER has 14 in op1.
    for (config, code) in [(Config::ESP32S3, 0xcd_7fa4), (Config::ESP32, 0xce_4d90)] {
        let (mut cpu, mut ram) = machine_of(config, &[code]);
        assert!(matches!(
            cpu.step(&mut ram),
            Stop::Fault {
                cause: cause::ILLEGAL,
                ..
            }
        ));
        assert_eq!(cpu.unmodelled.unwrap().0, CODE);
    }
}

#[test]
fn registers_by_number() {
    let (mut cpu, _) = machine(&[]);
    cpu.window_base = 3;
    assert!(cpu.set_register(2, 5) && cpu.set_register(49, 6));
    assert_eq!((cpu.registers[14], cpu.f[1]), (5, 6));
    assert_eq!(
        (cpu.register(2), cpu.register(49), cpu.register(16)),
        (Some(5), Some(6), None)
    );
    assert!(!cpu.set_register(64, 0));
}

// ---- Floating point ----

/// The result in f4 of one instruction with these operands in f2 and f3.
fn float(op2: u32, t: Option<u32>, a: f32, b: f32, mode: u32) -> f32 {
    let cpu = after(&[rrr(op2, 10, 4, 2, t.unwrap_or(3))], |cpu| {
        cpu.cpenable = 1;
        cpu.fcr = mode;
        cpu.f[2] = a.to_bits();
        cpu.f[3] = b.to_bits();
        cpu.f[4] = 1f32.to_bits();
    });
    f32::from_bits(cpu.f[4])
}

#[test]
fn the_floating_point_unit_has_to_be_switched_on() {
    let (mut cpu, mut ram) = machine(&[rrr(0, 10, 4, 2, 3)]);
    // An operating system does that at the first use, so it is no fault.
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.pc, special(&cpu, EXCCAUSE)), (USER, cause::COPROCESSOR_0));
}

#[test]
fn float_arithmetic_and_rounding() {
    assert_eq!(float(0, None, 1.5, 2.25, 0), 3.75);
    assert_eq!(float(1, None, 1.5, 2.25, 0), -0.75);
    assert_eq!(float(2, None, 1.5, 2.25, 0), 3.375);
    assert_eq!(float(4, None, 1.5, 2.0, 0), 4.0);
    assert_eq!(float(5, None, 1.5, 2.0, 0), -2.0);
    // 1 + 2^-25 to nearest, to zero, up and down
    let (small, above) = (2f32.powi(-25), 1f32.next_up());
    assert_eq!(
        [0, 1, 2, 3].map(|mode| float(0, None, 1.0, small, mode)),
        [1.0, 1.0, above, 1.0]
    );
    let below = (-1f32).next_down();
    assert_eq!(
        [0, 1, 2, 3].map(|mode| float(0, None, -1.0, -small, mode)),
        [-1.0, -1.0, -1.0, below]
    );
    // MADD.S rounds once: (1 + 2^-23)^2 - 1 with two roundings would lose the last bit.
    let square = float(5, None, above, above, 0);
    assert_eq!(square, -(above as f64 * above as f64 - 1.0) as f32);
    // MOV.S, ABS.S, NEG.S
    assert_eq!([0, 1, 6].map(|t| float(15, Some(t), -3.0, 0.0, 0)), [-3.0, 3.0, 3.0]);
}

#[test]
fn a_nan_comes_from_the_operand_or_is_made() {
    let nan = f32::from_bits(0xffc1_2345);
    assert_eq!(float(0, None, 1.0, nan, 0).to_bits(), 0xffc1_2345);
    let infinity = f32::INFINITY;
    assert_eq!(float(1, None, infinity, infinity, 0).to_bits(), 0x7fc0_0000);
}

#[test]
fn conversions_scale_and_saturate() {
    // ROUND.S, TRUNC.S, FLOOR.S, CEIL.S and UTRUNC.S a4, f2, scale
    let to_integer = |op2: u32, value: f32, scale: u32| {
        after(&[rrr(op2, 10, 4, 2, scale)], |cpu| {
            cpu.cpenable = 1;
            cpu.f[2] = value.to_bits();
        })
        .a(4) as i32
    };
    assert_eq!([8, 9, 10, 11].map(|op2| to_integer(op2, 2.5, 0)), [2, 2, 2, 3]);
    assert_eq!([8, 9, 10, 11].map(|op2| to_integer(op2, -2.5, 0)), [-2, -2, -3, -2]);
    assert_eq!(to_integer(9, 1.5, 4), 24);
    assert_eq!((to_integer(9, 1e20, 0), to_integer(9, -1e20, 0)), (i32::MAX, i32::MIN));
    assert_eq!(
        (to_integer(9, f32::NAN, 0), to_integer(14, 3e9, 0) as u32),
        (i32::MAX, 3_000_000_000)
    );
    // FLOAT.S and UFLOAT.S f4, a2, scale
    let from_integer = |op2: u32, value: u32, scale: u32| {
        let cpu = after(&[rrr(op2, 10, 4, 2, scale)], |cpu| {
            cpu.cpenable = 1;
            cpu.set_a(2, value);
        });
        f32::from_bits(cpu.f[4])
    };
    assert_eq!(
        (from_integer(12, u32::MAX, 1), from_integer(13, 1 << 31, 0)),
        (-0.5, 2f32.powi(31))
    );
}

#[test]
fn comparisons_set_booleans() {
    let compare = |a: f32, b: f32| {
        // UN.S, OEQ.S, UEQ.S, OLT.S, ULT.S, OLE.S, ULE.S into b1 to b7
        let code: Vec<u32> = (1..8).map(|op2| rrr(op2, 11, op2, 2, 3)).collect();
        after(&code, |cpu| {
            cpu.cpenable = 1;
            cpu.f[2] = a.to_bits();
            cpu.f[3] = b.to_bits();
        })
        .booleans
            >> 1
    };
    assert_eq!(compare(1.0, 2.0), 0b111_1000);
    assert_eq!(compare(2.0, 2.0), 0b110_0110);
    assert_eq!(compare(3.0, 2.0), 0);
    assert_eq!(compare(f32::NAN, 2.0), 0b101_0101);
}

#[test]
fn division_and_square_root_sequences_end_with_the_right_value() {
    let root = |d, t, s| rrr(15, 10, d, s, t);
    let (addexp, addexpm) = (14, 15);
    // The end of what GCC makes of a / b: MKDADJ.S f5, f2; ADDEXPM.S f4, f5; ADDEXP.S f6, f5;
    // DIVN.S f4, f7, f6. The approximation before it does not matter here.
    let division = [
        root(5, 13, 2),
        root(4, addexpm, 5),
        root(6, addexp, 5),
        rrr(7, 10, 4, 7, 6),
    ];
    let square_root = [
        root(5, 12, 2),
        root(4, addexpm, 5),
        root(6, addexp, 5),
        rrr(7, 10, 4, 7, 6),
    ];
    for (a, b) in [
        (1f32, 3f32),
        (-7.5, 0.3),
        (1e-40, 3.0),
        (3e38, 1e-3),
        (1.0, 0.0),
        (0.0, 0.0),
    ] {
        let run = |code: &[u32]| {
            let cpu = after(code, |cpu| {
                cpu.cpenable = 1;
                cpu.f[2] = a.to_bits();
                cpu.f[5] = b.to_bits();
            });
            f32::from_bits(cpu.f[4])
        };
        let (quotient, root) = (run(&division), run(&square_root));
        assert!(
            quotient == a / b || quotient.is_nan() && (a / b).is_nan(),
            "{a} / {b}: {quotient}"
        );
        assert!(root == a.sqrt() || root.is_nan() && a < 0.0, "{a}: {root}");
    }
}

#[test]
fn float_loads_and_stores_move_the_address() {
    // SSIP f2, a2, 8; LSX f3, a2, a3; LSXP f4, a2, a3
    let ssip = 2 << 16 | 12 << 12 | 2 << 8 | 2 << 4 | 3;
    let (mut cpu, mut ram) = machine(&[ssip, rrr(0, 8, 3, 2, 3), rrr(1, 8, 4, 2, 3)]);
    cpu.cpenable = 1;
    cpu.f[2] = 0x4048_f5c3;
    cpu.set_a(2, DATA);
    cpu.set_a(3, 8u32.wrapping_neg());
    ram.put_word(DATA + 8, 77);
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((ram.word(DATA), cpu.a(2)), (0x4048_f5c3, DATA + 8));
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.f[3], cpu.a(2)), (0x4048_f5c3, DATA + 8));
    steps(&mut cpu, &mut ram, 1);
    assert_eq!((cpu.f[4], cpu.a(2)), (77, DATA));
}

// ---- Cycles ----

#[test]
fn instructions_cost_what_the_configuration_says() {
    for config in [Config::ESP32, Config::ESP32S3] {
        let timing = config.timing;
        let taken = 1 + timing.taken;
        for (code, zero, want) in [
            (NOP_N, true, 1),
            (l32i(3, 2, 0), true, timing.load),
            (rrr(8, 2, 4, 2, 3), true, timing.multiply),
            (jump(8), true, timing.jump),
            (beqz(2, 8), true, taken),
            (beqz(2, 8), false, 1),
            (SYSCALL, true, timing.exception),
        ] {
            let (mut cpu, mut ram) = machine_of(config, &[code]);
            cpu.set_a(2, if zero { 0 } else { 4 });
            steps(&mut cpu, &mut ram, 1);
            assert_eq!(cpu.cycles, want as u64, "{code:06x}");
        }
    }
}
