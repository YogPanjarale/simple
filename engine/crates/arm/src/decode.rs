//! Turns the bits of an instruction into an [`Op`]. Nothing here touches the processor.
//!
//! Section and table numbers are those of the ARMv7-M Architecture Reference Manual (DDI 0403E),
//! chapter A5 for the tables and A7.7 for the single instructions. ARMv6-M has the same encodings
//! and fewer of them (DDI 0419E, chapter A5).

use crate::alu::{Alu, Shift};
use crate::config::{Arch, Config};

/// A destination that keeps nothing: CMP is a SUB into it.
pub const NOWHERE: u8 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
/// The value is the number of bytes.
pub enum Size {
    Byte = 1,
    Half = 2,
    Word = 4,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Address {
    Offset(i32),
    /// Writes the address back before the access.
    Pre(i32),
    /// Accesses the base, then writes the sum back.
    Post(i32),
    /// Register shifted left.
    Index(u8, u8),
}

/// Lanes of the parallel additions and subtractions; the exchanging ones mix both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lanes {
    Add8,
    Add16,
    AddSub,
    Sub8,
    Sub16,
    SubAdd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Parallel {
    Wrap,
    Saturate,
    Halve,
}

/// Instructions of the DSP extension with the operands d, n, m and a. `a` is 15 where nothing is
/// accumulated; for the 64-bit ones `a` is the low and `d` the high half.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dsp {
    Parallel {
        signed: bool,
        how: Parallel,
        lanes: Lanes,
    },
    Select,
    /// QADD and relatives: m plus or minus n, n doubled first or not.
    Saturating {
        double: bool,
        subtract: bool,
    },
    MulHalf {
        n_top: bool,
        m_top: bool,
    },
    MulWordHalf {
        m_top: bool,
    },
    MulDual {
        subtract: bool,
        swap: bool,
    },
    MulTop {
        subtract: bool,
        round: bool,
    },
    LongMulHalf {
        n_top: bool,
        m_top: bool,
    },
    LongMulDual {
        subtract: bool,
        swap: bool,
    },
    LongMulAddAdd,
    AbsoluteDifferences,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FpArith {
    Mla,
    Mls,
    Nmla,
    Nmls,
    Mul,
    Nmul,
    Add,
    Sub,
    Div,
    Fma,
    Fms,
    Fnma,
    Fnms,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FpUnary {
    Move,
    Abs,
    Neg,
    Sqrt,
}

/// Floating point. `d`, `n` and `m` are single registers; a double register is the pair at `d`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fp {
    Arith {
        op: FpArith,
        d: u8,
        n: u8,
        m: u8,
    },
    Unary {
        op: FpUnary,
        d: u8,
        m: u8,
    },
    Constant {
        d: u8,
        bits: u32,
    },
    /// Without `m`: with zero.
    Compare {
        d: u8,
        m: Option<u8>,
        signal: bool,
    },
    ToInt {
        d: u8,
        m: u8,
        signed: bool,
        truncate: bool,
    },
    FromInt {
        d: u8,
        m: u8,
        signed: bool,
    },
    ToFixed {
        d: u8,
        signed: bool,
        bits: u8,
        fraction: u8,
    },
    FromFixed {
        d: u8,
        signed: bool,
        bits: u8,
        fraction: u8,
    },
    FromHalf {
        d: u8,
        m: u8,
        top: bool,
    },
    ToHalf {
        d: u8,
        m: u8,
        top: bool,
    },
    ToCore {
        t: u8,
        n: u8,
    },
    FromCore {
        t: u8,
        n: u8,
    },
    PairToCore {
        t: u8,
        t2: u8,
        m: u8,
    },
    PairFromCore {
        t: u8,
        t2: u8,
        m: u8,
    },
    /// To register 15: into the flags.
    ReadStatus {
        t: u8,
    },
    WriteStatus {
        t: u8,
    },
    Load {
        d: u8,
        count: u8,
        n: u8,
        offset: i32,
    },
    Store {
        d: u8,
        count: u8,
        n: u8,
        offset: i32,
    },
    /// The registers lie from the base upwards, or below it with `down`.
    LoadMany {
        d: u8,
        count: u8,
        n: u8,
        write_back: bool,
        down: bool,
    },
    StoreMany {
        d: u8,
        count: u8,
        n: u8,
        write_back: bool,
        down: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    /// `carry` is the carry of an immediate that was rotated.
    AluImm {
        op: Alu,
        d: u8,
        n: u8,
        imm: u32,
        carry: Option<bool>,
        flags: bool,
    },
    AluReg {
        op: Alu,
        d: u8,
        n: u8,
        m: u8,
        shift: Shift,
        amount: u8,
        flags: bool,
    },
    ShiftReg {
        shift: Shift,
        d: u8,
        n: u8,
        m: u8,
        flags: bool,
    },
    /// ADR: the word-aligned PC plus an offset.
    AddPc {
        d: u8,
        offset: i32,
    },
    MoveTop {
        d: u8,
        imm: u16,
    },
    Extract {
        signed: bool,
        d: u8,
        n: u8,
        low: u8,
        width: u8,
    },
    /// BFI, and BFC with `n` 15.
    Insert {
        d: u8,
        n: u8,
        low: u8,
        width: u8,
    },
    /// SXTB and relatives; `n` is 15 where nothing is added.
    Extend {
        signed: bool,
        size: Size,
        d: u8,
        n: u8,
        m: u8,
        rotate: u8,
    },
    /// SXTB16 and relatives.
    ExtendTwo {
        signed: bool,
        d: u8,
        n: u8,
        m: u8,
        rotate: u8,
    },
    Reverse {
        d: u8,
        m: u8,
    },
    ReverseHalves {
        d: u8,
        m: u8,
    },
    ReverseSigned {
        d: u8,
        m: u8,
    },
    ReverseBits {
        d: u8,
        m: u8,
    },
    LeadingZeros {
        d: u8,
        m: u8,
    },
    Mul {
        d: u8,
        n: u8,
        m: u8,
        flags: bool,
    },
    MulAdd {
        d: u8,
        n: u8,
        m: u8,
        a: u8,
    },
    MulSub {
        d: u8,
        n: u8,
        m: u8,
        a: u8,
    },
    LongMul {
        signed: bool,
        add: bool,
        low: u8,
        high: u8,
        n: u8,
        m: u8,
    },
    Divide {
        signed: bool,
        d: u8,
        n: u8,
        m: u8,
    },
    Saturate {
        signed: bool,
        d: u8,
        n: u8,
        bits: u8,
        shift: Shift,
        amount: u8,
    },
    SaturateTwo {
        signed: bool,
        d: u8,
        n: u8,
        bits: u8,
    },
    Pack {
        d: u8,
        n: u8,
        m: u8,
        top_first: bool,
        amount: u8,
    },
    Dsp {
        op: Dsp,
        d: u8,
        n: u8,
        m: u8,
        a: u8,
    },

    /// `user`: checked as if the core were unprivileged.
    Load {
        size: Size,
        signed: bool,
        t: u8,
        n: u8,
        address: Address,
        user: bool,
    },
    Store {
        size: Size,
        t: u8,
        n: u8,
        address: Address,
        user: bool,
    },
    LoadPair {
        t: u8,
        t2: u8,
        n: u8,
        address: Address,
    },
    StorePair {
        t: u8,
        t2: u8,
        n: u8,
        address: Address,
    },
    LoadExclusive {
        size: Size,
        t: u8,
        n: u8,
        offset: u32,
    },
    StoreExclusive {
        size: Size,
        d: u8,
        t: u8,
        n: u8,
        offset: u32,
    },
    ClearExclusive,
    /// The registers lie from the base upwards, or below it with `down`.
    LoadMany {
        n: u8,
        list: u16,
        write_back: bool,
        down: bool,
    },
    StoreMany {
        n: u8,
        list: u16,
        write_back: bool,
        down: bool,
    },

    Branch {
        offset: i32,
    },
    BranchIf {
        condition: u8,
        offset: i32,
    },
    BranchLink {
        offset: i32,
    },
    BranchReg {
        m: u8,
        link: bool,
    },
    BranchZero {
        n: u8,
        offset: i32,
        nonzero: bool,
    },
    TableBranch {
        n: u8,
        m: u8,
        half: bool,
    },
    IfThen {
        state: u8,
    },

    Supervisor,
    Breakpoint,
    /// CPSIE and CPSID.
    Mask {
        disable: bool,
        primask: bool,
        faultmask: bool,
    },
    ReadSpecial {
        d: u8,
        special: u8,
    },
    WriteSpecial {
        n: u8,
        special: u8,
        mask: u8,
    },
    Barrier,
    WaitInterrupt,
    WaitEvent,
    SendEvent,
    Nop,
    Fp(Fp),
    /// For a coprocessor that is not there or switched off.
    NoCoprocessor,
    Undefined,
}

/// Table A5-9: these three start a 32-bit instruction.
pub fn is_wide(first: u16) -> bool {
    first >= 0xE800
}

fn sign_extend(value: u32, bits: u32) -> i32 {
    ((value << (32 - bits)) as i32) >> (32 - bits)
}

/// Registers of 16-bit instructions: three bits from `at`.
fn low(h: u16, at: u32) -> u8 {
    (h >> at & 7) as u8
}

/// 16-bit instructions, A5.2. Inside an IT block most of them leave the flags alone.
pub fn narrow(h: u16, in_it: bool, arch: Arch) -> Op {
    let flags = !in_it;
    let imm5 = (h >> 6 & 31) as u8;
    let imm8 = (h & 0xFF) as u32;
    let (d, n, m, high) = (low(h, 0), low(h, 3), low(h, 6), low(h, 8));
    let load = |size, signed, n, address| Op::Load {
        size,
        signed,
        t: d,
        n,
        address,
        user: false,
    };
    let store = |size, n, address| Op::Store {
        size,
        t: d,
        n,
        address,
        user: false,
    };
    let alu_imm = |op, d, n, imm, flags| Op::AluImm {
        op,
        d,
        n,
        imm,
        carry: None,
        flags,
    };
    match h >> 11 {
        // A shift right by 0 means 32.
        0 => Op::AluReg {
            op: Alu::Mov,
            d,
            n: 15,
            m: n,
            shift: Shift::Lsl,
            amount: imm5,
            flags,
        },
        1 | 2 => {
            let shift = if h >> 11 == 1 { Shift::Lsr } else { Shift::Asr };
            Op::AluReg {
                op: Alu::Mov,
                d,
                n: 15,
                m: n,
                shift,
                amount: if imm5 == 0 { 32 } else { imm5 },
                flags,
            }
        }
        3 => {
            let op = if h & 1 << 9 == 0 { Alu::Add } else { Alu::Sub };
            if h & 1 << 10 == 0 {
                Op::AluReg {
                    op,
                    d,
                    n,
                    m,
                    shift: Shift::Lsl,
                    amount: 0,
                    flags,
                }
            } else {
                alu_imm(op, d, n, m as u32, flags)
            }
        }
        4 => alu_imm(Alu::Mov, high, 15, imm8, flags),
        5 => alu_imm(Alu::Sub, NOWHERE, high, imm8, true),
        6 => alu_imm(Alu::Add, high, high, imm8, flags),
        7 => alu_imm(Alu::Sub, high, high, imm8, flags),
        8 if h & 1 << 10 == 0 => data_processing(h, flags),
        8 => high_registers(h),
        9 => Op::Load {
            size: Size::Word,
            signed: false,
            t: high,
            n: 15,
            address: Address::Offset(imm8 as i32 * 4),
            user: false,
        },
        10 | 11 => {
            let address = Address::Index(m, 0);
            match h >> 9 & 7 {
                0 => store(Size::Word, n, address),
                1 => store(Size::Half, n, address),
                2 => store(Size::Byte, n, address),
                3 => load(Size::Byte, true, n, address),
                4 => load(Size::Word, false, n, address),
                5 => load(Size::Half, false, n, address),
                6 => load(Size::Byte, false, n, address),
                _ => load(Size::Half, true, n, address),
            }
        }
        12 => store(Size::Word, n, Address::Offset(imm5 as i32 * 4)),
        13 => load(Size::Word, false, n, Address::Offset(imm5 as i32 * 4)),
        14 => store(Size::Byte, n, Address::Offset(imm5 as i32)),
        15 => load(Size::Byte, false, n, Address::Offset(imm5 as i32)),
        16 => store(Size::Half, n, Address::Offset(imm5 as i32 * 2)),
        17 => load(Size::Half, false, n, Address::Offset(imm5 as i32 * 2)),
        18 => Op::Store {
            size: Size::Word,
            t: high,
            n: 13,
            address: Address::Offset(imm8 as i32 * 4),
            user: false,
        },
        19 => Op::Load {
            size: Size::Word,
            signed: false,
            t: high,
            n: 13,
            address: Address::Offset(imm8 as i32 * 4),
            user: false,
        },
        20 => Op::AddPc {
            d: high,
            offset: imm8 as i32 * 4,
        },
        21 => alu_imm(Alu::Add, high, 13, imm8 * 4, false),
        22 | 23 => miscellaneous(h, arch),
        24 => Op::StoreMany {
            n: high,
            list: h & 0xFF,
            write_back: true,
            down: false,
        },
        // The base is not written back when it is loaded.
        25 => Op::LoadMany {
            n: high,
            list: h & 0xFF,
            write_back: h >> high & 1 == 0,
            down: false,
        },
        26 | 27 => match h >> 8 & 15 {
            14 => Op::Undefined,
            15 => Op::Supervisor,
            condition => Op::BranchIf {
                condition: condition as u8,
                offset: sign_extend(imm8 * 2, 9),
            },
        },
        28 => Op::Branch {
            offset: sign_extend((h as u32 & 0x7FF) * 2, 12),
        },
        _ => Op::Undefined,
    }
}

/// Table A5-3.
fn data_processing(h: u16, flags: bool) -> Op {
    let (d, m) = (low(h, 0), low(h, 3));
    let alu = |op, d, flags| Op::AluReg {
        op,
        d,
        n: low(h, 0),
        m,
        shift: Shift::Lsl,
        amount: 0,
        flags,
    };
    let by_register = |shift| Op::ShiftReg {
        shift,
        d,
        n: d,
        m,
        flags,
    };
    match h >> 6 & 15 {
        0 => alu(Alu::And, d, flags),
        1 => alu(Alu::Eor, d, flags),
        2 => by_register(Shift::Lsl),
        3 => by_register(Shift::Lsr),
        4 => by_register(Shift::Asr),
        5 => alu(Alu::Adc, d, flags),
        6 => alu(Alu::Sbc, d, flags),
        7 => by_register(Shift::Ror),
        8 => alu(Alu::And, NOWHERE, true),
        9 => Op::AluImm {
            op: Alu::Rsb,
            d,
            n: m,
            imm: 0,
            carry: None,
            flags,
        },
        10 => alu(Alu::Sub, NOWHERE, true),
        11 => alu(Alu::Add, NOWHERE, true),
        12 => alu(Alu::Orr, d, flags),
        13 => Op::Mul { d, n: m, m: d, flags },
        14 => alu(Alu::Bic, d, flags),
        _ => alu(Alu::Mvn, d, flags),
    }
}

/// Table A5-4: ADD, CMP, MOV of any register, BX and BLX.
fn high_registers(h: u16) -> Op {
    let d = low(h, 0) | (h >> 4 & 8) as u8;
    let m = (h >> 3 & 15) as u8;
    let alu = |op, d, n, flags| Op::AluReg {
        op,
        d,
        n,
        m,
        shift: Shift::Lsl,
        amount: 0,
        flags,
    };
    match h >> 8 & 3 {
        0 => alu(Alu::Add, d, d, false),
        1 => alu(Alu::Sub, NOWHERE, d, true),
        2 => alu(Alu::Mov, d, 15, false),
        _ => Op::BranchReg {
            m,
            link: h & 1 << 7 != 0,
        },
    }
}

/// Table A5-5.
fn miscellaneous(h: u16, arch: Arch) -> Op {
    let (d, m) = (low(h, 0), low(h, 3));
    let extend = |signed, size| Op::Extend {
        signed,
        size,
        d,
        n: 15,
        m,
        rotate: 0,
    };
    let v7 = arch >= Arch::V7M;
    match h >> 8 & 15 {
        0 => {
            let op = if h & 0x80 == 0 { Alu::Add } else { Alu::Sub };
            Op::AluImm {
                op,
                d: 13,
                n: 13,
                imm: (h as u32 & 0x7F) * 4,
                carry: None,
                flags: false,
            }
        }
        1 | 3 | 9 | 11 if v7 => {
            let offset = (h >> 3 & 31) << 1 | (h >> 9 & 1) << 6;
            Op::BranchZero {
                n: d,
                offset: offset as i32,
                nonzero: h & 1 << 11 != 0,
            }
        }
        2 => match h >> 6 & 3 {
            0 => extend(true, Size::Half),
            1 => extend(true, Size::Byte),
            2 => extend(false, Size::Half),
            _ => extend(false, Size::Byte),
        },
        4 | 5 => Op::StoreMany {
            n: 13,
            list: h & 0xFF | (h & 0x100) << 6,
            write_back: true,
            down: true,
        },
        6 if h & 0xE8 == 0x60 && (v7 || h & 7 == 2) => Op::Mask {
            disable: h & 0x10 != 0,
            primask: h & 2 != 0,
            faultmask: h & 1 != 0,
        },
        10 => match h >> 6 & 3 {
            0 => Op::Reverse { d, m },
            1 => Op::ReverseHalves { d, m },
            3 => Op::ReverseSigned { d, m },
            _ => Op::Undefined,
        },
        12 | 13 => Op::LoadMany {
            n: 13,
            list: h & 0xFF | (h & 0x100) << 7,
            write_back: true,
            down: false,
        },
        14 => Op::Breakpoint,
        15 if h & 15 == 0 => hint(h >> 4 & 15),
        15 if v7 => Op::IfThen { state: h as u8 },
        _ => Op::Undefined,
    }
}

/// Table A5-7. Numbers without a meaning do nothing.
fn hint(number: u16) -> Op {
    match number {
        2 => Op::WaitEvent,
        3 => Op::WaitInterrupt,
        4 => Op::SendEvent,
        _ => Op::Nop,
    }
}

/// 32-bit instructions, A5.3.
pub fn wide(h1: u16, h2: u16, config: &Config) -> Op {
    if config.arch == Arch::V6M && !(h1 & 0xF800 == 0xF000 && in_v6m(h1, h2)) {
        return Op::Undefined;
    }
    if h1 & 0xEC00 == 0xEC00 {
        return coprocessor(h1, h2, config);
    }
    let op = match h1 >> 9 & 15 {
        // 1110 100
        4 if h1 & 0x40 == 0 => load_store_many(h1, h2),
        4 => load_store_pair(h1, h2),
        // 1110 101
        5 => shifted_register(h1, h2),
        // 1111 0
        8..=11 if h2 & 0x8000 != 0 => branches_and_control(h1, h2),
        8 | 10 => modified_immediate(h1, h2),
        9 | 11 => plain_immediate(h1, h2),
        // 1111 100
        12 => load_store_single(h1, h2),
        // 1111 101
        13 if h1 & 0x100 == 0 => data_register(h1, h2),
        13 if h1 & 0x80 == 0 => multiply(h1, h2),
        13 => long_multiply(h1, h2),
        _ => Op::Undefined,
    };
    let dsp = match op {
        Op::Dsp { .. } | Op::Pack { .. } | Op::SaturateTwo { .. } | Op::ExtendTwo { .. } => true,
        Op::Extend { n, .. } => n != 15,
        _ => false,
    };
    if dsp && config.arch < Arch::V7EM {
        Op::Undefined
    } else {
        op
    }
}

/// The 32-bit instructions of ARMv6-M (table A5-9 there): BL, MSR, MRS and the barriers.
fn in_v6m(h1: u16, h2: u16) -> bool {
    h2 & 0xD000 == 0xD000
        || h2 & 0xD000 == 0x8000
            && (h1 & 0xFFE0 == 0xF380
                || h1 & 0xFFE0 == 0xF3E0
                || h1 & 0xFFF0 == 0xF3B0 && matches!(h2 >> 4 & 15, 4..=6))
}

fn bits(h: u16, at: u32) -> u8 {
    (h >> at & 15) as u8
}

/// A5.3.5
fn load_store_many(h1: u16, h2: u16) -> Op {
    let (n, list, write_back) = (bits(h1, 0), h2, h1 & 0x20 != 0);
    let down = match h1 >> 7 & 3 {
        1 => false,
        2 => true,
        _ => return Op::Undefined,
    };
    if h1 & 0x10 != 0 {
        Op::LoadMany {
            n,
            list,
            write_back,
            down,
        }
    } else {
        Op::StoreMany {
            n,
            list,
            write_back,
            down,
        }
    }
}

/// A5.3.6: doubles, exclusives and table branches.
fn load_store_pair(h1: u16, h2: u16) -> Op {
    let (n, t, t2) = (bits(h1, 0), bits(h2, 12), bits(h2, 8));
    let offset = (h2 as u32 & 0xFF) * 4;
    let (pre, up, write_back, load) = (h1 & 0x100 != 0, h1 & 0x80 != 0, h1 & 0x20 != 0, h1 & 0x10 != 0);
    if pre || write_back {
        let signed = if up { offset as i32 } else { -(offset as i32) };
        let address = match (pre, write_back) {
            (true, false) => Address::Offset(signed),
            (true, true) => Address::Pre(signed),
            _ => Address::Post(signed),
        };
        return if load {
            Op::LoadPair { t, t2, n, address }
        } else {
            Op::StorePair { t, t2, n, address }
        };
    }
    if !up {
        return if load {
            Op::LoadExclusive {
                size: Size::Word,
                t,
                n,
                offset,
            }
        } else {
            Op::StoreExclusive {
                size: Size::Word,
                d: t2,
                t,
                n,
                offset,
            }
        };
    }
    let size = match h2 >> 4 & 15 {
        half @ (0 | 1) if load => {
            return Op::TableBranch {
                n,
                m: bits(h2, 0),
                half: half == 1,
            }
        }
        4 => Size::Byte,
        5 => Size::Half,
        _ => return Op::Undefined,
    };
    if load {
        Op::LoadExclusive { size, t, n, offset: 0 }
    } else {
        Op::StoreExclusive {
            size,
            d: bits(h2, 0),
            t,
            n,
            offset: 0,
        }
    }
}

/// DecodeImmShift(), A7.4.2
fn immediate_shift(kind: u16, amount: u8) -> (Shift, u8) {
    match (kind & 3, amount) {
        (0, n) => (Shift::Lsl, n),
        (1, 0) => (Shift::Lsr, 32),
        (1, n) => (Shift::Lsr, n),
        (2, 0) => (Shift::Asr, 32),
        (2, n) => (Shift::Asr, n),
        (_, 0) => (Shift::Rrx, 1),
        (_, n) => (Shift::Ror, n),
    }
}

/// Tables A5-10 and A5-22 share their operations: with a destination of 15 the logical ones and
/// the additions only compare, with a first operand of 15 ORR and ORN only move.
fn data_operation(h1: u16, d: u8) -> Option<(Alu, u8, u8)> {
    let n = bits(h1, 0);
    let flags = h1 & 0x10 != 0;
    let compare = if d == 15 && flags { NOWHERE } else { d };
    Some(match h1 >> 5 & 15 {
        0 => (Alu::And, compare, n),
        1 => (Alu::Bic, d, n),
        2 if n == 15 => (Alu::Mov, d, n),
        2 => (Alu::Orr, d, n),
        3 if n == 15 => (Alu::Mvn, d, n),
        3 => (Alu::Orn, d, n),
        4 => (Alu::Eor, compare, n),
        8 => (Alu::Add, compare, n),
        10 => (Alu::Adc, d, n),
        11 => (Alu::Sbc, d, n),
        13 => (Alu::Sub, compare, n),
        14 => (Alu::Rsb, d, n),
        _ => return None,
    })
}

/// A5.3.11
fn shifted_register(h1: u16, h2: u16) -> Op {
    let (d, m) = (bits(h2, 8), bits(h2, 0));
    let amount = (h2 >> 10 & 0x1C | h2 >> 6 & 3) as u8;
    let (shift, amount) = immediate_shift(h2 >> 4, amount);
    if h1 >> 4 & 31 == 12 && h2 & 0x10 == 0 {
        return Op::Pack {
            d,
            n: bits(h1, 0),
            m,
            top_first: shift == Shift::Asr,
            amount,
        };
    }
    match data_operation(h1, d) {
        Some((op, d, n)) => Op::AluReg {
            op,
            d,
            n,
            m,
            shift,
            amount,
            flags: h1 & 0x10 != 0,
        },
        None => Op::Undefined,
    }
}

/// i:imm3:imm8 of the 32-bit immediates
fn imm12(h1: u16, h2: u16) -> u32 {
    (h1 as u32 >> 10 & 1) << 11 | (h2 as u32 >> 12 & 7) << 8 | h2 as u32 & 0xFF
}

/// A5.3.1. ThumbExpandImm_C(), A5.3.2: a byte repeated in one of four patterns, or a byte with its
/// top bit set rotated right by 8 to 31. Only the rotated one has a carry.
fn modified_immediate(h1: u16, h2: u16) -> Op {
    let field = imm12(h1, h2);
    let byte = field & 0xFF;
    let (imm, carry) = match field >> 8 {
        0 => (byte, None),
        1 => (byte << 16 | byte, None),
        2 => (byte << 24 | byte << 8, None),
        3 => (byte * 0x0101_0101, None),
        _ => {
            let value = (0x80 | byte & 0x7F).rotate_right(field >> 7);
            (value, Some(value >> 31 != 0))
        }
    };
    match data_operation(h1, bits(h2, 8)) {
        Some((op, d, n)) => Op::AluImm {
            op,
            d,
            n,
            imm,
            carry,
            flags: h1 & 0x10 != 0,
        },
        None => Op::Undefined,
    }
}

/// A5.3.3
fn plain_immediate(h1: u16, h2: u16) -> Op {
    let (d, n) = (bits(h2, 8), bits(h1, 0));
    let imm = imm12(h1, h2);
    let imm16 = ((n as u32) << 12 | imm) as u16;
    let amount = (h2 >> 10 & 0x1C | h2 >> 6 & 3) as u8;
    let field = (h2 & 31) as u8;
    let add = |op| Op::AluImm {
        op,
        d,
        n,
        imm,
        carry: None,
        flags: false,
    };
    let saturate = |signed: bool| {
        let bits = field + signed as u8;
        if h1 & 0x20 != 0 && amount == 0 {
            return Op::SaturateTwo { signed, d, n, bits };
        }
        let shift = if h1 & 0x20 != 0 { Shift::Asr } else { Shift::Lsl };
        Op::Saturate {
            signed,
            d,
            n,
            bits,
            shift,
            amount,
        }
    };
    match h1 >> 4 & 31 {
        0 if n == 15 => Op::AddPc { d, offset: imm as i32 },
        0 => add(Alu::Add),
        4 => Op::AluImm {
            op: Alu::Mov,
            d,
            n: 15,
            imm: imm16 as u32,
            carry: None,
            flags: false,
        },
        10 if n == 15 => Op::AddPc {
            d,
            offset: -(imm as i32),
        },
        10 => add(Alu::Sub),
        12 => Op::MoveTop { d, imm: imm16 },
        16 | 18 => saturate(true),
        24 | 26 => saturate(false),
        code @ (20 | 28) if amount + field < 32 => Op::Extract {
            signed: code == 20,
            d,
            n,
            low: amount,
            width: field + 1,
        },
        22 if field >= amount => Op::Insert {
            d,
            n,
            low: amount,
            width: field - amount + 1,
        },
        _ => Op::Undefined,
    }
}

/// A5.3.4
fn branches_and_control(h1: u16, h2: u16) -> Op {
    let sign = (h1 >> 10 & 1) as u32;
    let (j1, j2) = ((h2 >> 13 & 1) as u32, (h2 >> 11 & 1) as u32);
    // I1 and I2 are J1 and J2, inverted if the sign is 0.
    let far = sign << 24
        | (!(j1 ^ sign) & 1) << 23
        | (!(j2 ^ sign) & 1) << 22
        | (h1 as u32 & 0x3FF) << 12
        | (h2 as u32 & 0x7FF) << 1;
    match h2 >> 12 & 5 {
        1 => {
            return Op::Branch {
                offset: sign_extend(far, 25),
            }
        }
        5 => {
            return Op::BranchLink {
                offset: sign_extend(far, 25),
            }
        }
        4 => return Op::Undefined,
        _ => {}
    }
    let condition = (h1 >> 6 & 15) as u8;
    if condition < 14 {
        let near = sign << 20 | j2 << 19 | j1 << 18 | (h1 as u32 & 0x3F) << 12 | (h2 as u32 & 0x7FF) << 1;
        return Op::BranchIf {
            condition,
            offset: sign_extend(near, 21),
        };
    }
    match h1 & 0xFFF0 {
        0xF380 | 0xF390 => Op::WriteSpecial {
            n: bits(h1, 0),
            special: h2 as u8,
            mask: (h2 >> 10 & 3) as u8,
        },
        0xF3A0 if h2 & 0x700 == 0 => hint(h2 & 0xFF),
        0xF3B0 => match h2 >> 4 & 15 {
            2 => Op::ClearExclusive,
            4..=6 => Op::Barrier,
            _ => Op::Undefined,
        },
        0xF3E0 | 0xF3F0 => Op::ReadSpecial {
            d: bits(h2, 8),
            special: h2 as u8,
        },
        _ => Op::Undefined,
    }
}

/// A5.3.7 to A5.3.10
fn load_store_single(h1: u16, h2: u16) -> Op {
    let (n, t) = (bits(h1, 0), bits(h2, 12));
    let load = h1 & 0x10 != 0;
    let signed = h1 & 0x100 != 0;
    let size = match h1 >> 5 & 3 {
        0 => Size::Byte,
        1 => Size::Half,
        2 if !signed => Size::Word,
        _ => return Op::Undefined,
    };
    let imm8 = (h2 & 0xFF) as i32;
    let signed8 = if h2 & 0x200 != 0 { imm8 } else { -imm8 };
    let mut user = false;
    let address = if n == 15 {
        let imm = (h2 & 0xFFF) as i32;
        Address::Offset(if h1 & 0x80 != 0 { imm } else { -imm })
    } else if h1 & 0x80 != 0 {
        Address::Offset((h2 & 0xFFF) as i32)
    } else if h2 & 0x800 != 0 {
        match h2 >> 8 & 7 {
            4 => Address::Offset(-imm8),
            6 => {
                user = true;
                Address::Offset(imm8)
            }
            5 | 7 => Address::Pre(signed8),
            1 | 3 => Address::Post(signed8),
            _ => return Op::Undefined,
        }
    } else if h2 & 0xFC0 == 0 {
        Address::Index(bits(h2, 0), (h2 >> 4 & 3) as u8)
    } else {
        return Op::Undefined;
    };
    match (load, size, t) {
        // PLD and PLI
        (true, Size::Byte | Size::Half, 15) => Op::Nop,
        (true, ..) => Op::Load {
            size,
            signed,
            t,
            n,
            address,
            user,
        },
        _ if signed || n == 15 => Op::Undefined,
        _ => Op::Store {
            size,
            t,
            n,
            address,
            user,
        },
    }
}

/// A5.3.12 to A5.3.15
fn data_register(h1: u16, h2: u16) -> Op {
    let (n, d, m) = (bits(h1, 0), bits(h2, 8), bits(h2, 0));
    if h2 & 0xF000 != 0xF000 {
        return Op::Undefined;
    }
    let rotate = (h2 >> 4 & 3) as u8 * 8;
    let dsp = |op| Op::Dsp { op, d, n, m, a: 15 };
    match (h1 & 0x80 != 0, h2 >> 6 & 3) {
        (false, 0) if h2 & 0x30 == 0 => {
            let shift = [Shift::Lsl, Shift::Lsr, Shift::Asr, Shift::Ror][(h1 >> 5 & 3) as usize];
            Op::ShiftReg {
                shift,
                d,
                n,
                m,
                flags: h1 & 0x10 != 0,
            }
        }
        (false, 2 | 3) => {
            let signed = h1 & 0x10 == 0;
            match h1 >> 5 & 3 {
                0 => Op::Extend {
                    signed,
                    size: Size::Half,
                    d,
                    n,
                    m,
                    rotate,
                },
                1 => Op::ExtendTwo {
                    signed,
                    d,
                    n,
                    m,
                    rotate,
                },
                2 => Op::Extend {
                    signed,
                    size: Size::Byte,
                    d,
                    n,
                    m,
                    rotate,
                },
                _ => Op::Undefined,
            }
        }
        (true, sign @ (0 | 1)) => {
            let lanes = match h1 >> 4 & 7 {
                0 => Lanes::Add8,
                1 => Lanes::Add16,
                2 => Lanes::AddSub,
                4 => Lanes::Sub8,
                5 => Lanes::Sub16,
                6 => Lanes::SubAdd,
                _ => return Op::Undefined,
            };
            let how = match h2 >> 4 & 3 {
                0 => Parallel::Wrap,
                1 => Parallel::Saturate,
                2 => Parallel::Halve,
                _ => return Op::Undefined,
            };
            dsp(Dsp::Parallel {
                signed: sign == 0,
                how,
                lanes,
            })
        }
        (true, 2) => match (h1 >> 4 & 7, h2 >> 4 & 3) {
            (0, how) => dsp(Dsp::Saturating {
                double: how & 1 != 0,
                subtract: how & 2 != 0,
            }),
            (1, 0) => Op::Reverse { d, m },
            (1, 1) => Op::ReverseHalves { d, m },
            (1, 2) => Op::ReverseBits { d, m },
            (1, _) => Op::ReverseSigned { d, m },
            (2, 0) => dsp(Dsp::Select),
            (3, 0) => Op::LeadingZeros { d, m },
            _ => Op::Undefined,
        },
        _ => Op::Undefined,
    }
}

/// A5.3.16
fn multiply(h1: u16, h2: u16) -> Op {
    let (n, a, d, m) = (bits(h1, 0), bits(h2, 12), bits(h2, 8), bits(h2, 0));
    let (x, y) = (h2 & 0x20 != 0, h2 & 0x10 != 0);
    let dsp = |op| Op::Dsp { op, d, n, m, a };
    if h2 & 0xC0 != 0 {
        return Op::Undefined;
    }
    match (h1 >> 4 & 7, x) {
        (0, false) if y => Op::MulSub { d, n, m, a },
        (0, false) if a == 15 => Op::Mul { d, n, m, flags: false },
        (0, false) => Op::MulAdd { d, n, m, a },
        (1, _) => dsp(Dsp::MulHalf { n_top: x, m_top: y }),
        (2, false) => dsp(Dsp::MulDual {
            subtract: false,
            swap: y,
        }),
        (3, false) => dsp(Dsp::MulWordHalf { m_top: y }),
        (4, false) => dsp(Dsp::MulDual {
            subtract: true,
            swap: y,
        }),
        (5, false) => dsp(Dsp::MulTop {
            subtract: false,
            round: y,
        }),
        (6, false) => dsp(Dsp::MulTop {
            subtract: true,
            round: y,
        }),
        (7, false) if !y => dsp(Dsp::AbsoluteDifferences),
        _ => Op::Undefined,
    }
}

/// A5.3.17
fn long_multiply(h1: u16, h2: u16) -> Op {
    let (n, low, high, m) = (bits(h1, 0), bits(h2, 12), bits(h2, 8), bits(h2, 0));
    let (x, y) = (h2 & 0x20 != 0, h2 & 0x10 != 0);
    let long = |signed, add| Op::LongMul {
        signed,
        add,
        low,
        high,
        n,
        m,
    };
    let dsp = |op| Op::Dsp {
        op,
        d: high,
        n,
        m,
        a: low,
    };
    match (h1 >> 4 & 7, h2 >> 4 & 15) {
        (0, 0) => long(true, false),
        (1, 15) => Op::Divide {
            signed: true,
            d: high,
            n,
            m,
        },
        (2, 0) => long(false, false),
        (3, 15) => Op::Divide {
            signed: false,
            d: high,
            n,
            m,
        },
        (4, 0) => long(true, true),
        (4, 8..=11) => dsp(Dsp::LongMulHalf { n_top: x, m_top: y }),
        (4, 12 | 13) => dsp(Dsp::LongMulDual {
            subtract: false,
            swap: y,
        }),
        (5, 12 | 13) => dsp(Dsp::LongMulDual {
            subtract: true,
            swap: y,
        }),
        (6, 0) => long(false, true),
        (6, 6) => dsp(Dsp::LongMulAddAdd),
        _ => Op::Undefined,
    }
}

/// A5.3.18, A6.4 to A6.7. Only coprocessors 10 and 11, the floating-point unit, exist.
fn coprocessor(h1: u16, h2: u16, config: &Config) -> Op {
    if h1 & 0x300 == 0x300 {
        return Op::Undefined;
    }
    if !config.fpu || h2 >> 9 & 7 != 5 {
        return Op::NoCoprocessor;
    }
    if h1 & 0x1000 != 0 {
        return Op::Undefined;
    }
    let fp = if h1 & 0xFFE0 == 0xEC40 {
        fp_pair(h1, h2)
    } else if h1 & 0x200 == 0 {
        fp_load_store(h1, h2)
    } else if h2 & 0x10 != 0 {
        fp_move(h1, h2)
    } else if h2 & 0x100 == 0 {
        fp_data(h1, h2)
    } else {
        None
    };
    fp.map_or(Op::Undefined, Op::Fp)
}

/// The number of a single register: its lowest bit stands apart from the other four.
fn single(upper: u8, lowest: u16) -> u8 {
    upper << 1 | (lowest & 1) as u8
}

/// A6.7
fn fp_pair(h1: u16, h2: u16) -> Option<Fp> {
    let (t, t2) = (bits(h2, 12), bits(h1, 0));
    if h2 & 0xD0 != 0x10 {
        return None;
    }
    let m = if h2 & 0x100 == 0 {
        single(bits(h2, 0), h2 >> 5)
    } else if h2 & 0x20 == 0 {
        bits(h2, 0) * 2
    } else {
        return None;
    };
    if m == 31 {
        return None;
    }
    Some(if h1 & 0x10 != 0 {
        Fp::PairToCore { t, t2, m }
    } else {
        Fp::PairFromCore { t, t2, m }
    })
}

/// A6.5
fn fp_load_store(h1: u16, h2: u16) -> Option<Fp> {
    let n = bits(h1, 0);
    let double = h2 & 0x100 != 0;
    let imm8 = (h2 & 0xFF) as u8;
    let (d, count) = match (double, h1 & 0x40 != 0) {
        (false, _) => (single(bits(h2, 12), h1 >> 6), imm8),
        (true, false) => (bits(h2, 12) * 2, imm8 & !1),
        (true, true) => return None,
    };
    let (pre, up, write_back, load) = (h1 & 0x100 != 0, h1 & 0x80 != 0, h1 & 0x20 != 0, h1 & 0x10 != 0);
    if pre && !write_back {
        let count = 1 + double as u8;
        let offset = if up { imm8 as i32 * 4 } else { imm8 as i32 * -4 };
        return Some(if load {
            Fp::Load { d, count, n, offset }
        } else {
            Fp::Store { d, count, n, offset }
        });
    }
    if pre == up || count == 0 || d + count > 32 {
        return None;
    }
    let down = !up;
    Some(if load {
        Fp::LoadMany {
            d,
            count,
            n,
            write_back,
            down,
        }
    } else {
        Fp::StoreMany {
            d,
            count,
            n,
            write_back,
            down,
        }
    })
}

/// A6.6
fn fp_move(h1: u16, h2: u16) -> Option<Fp> {
    let t = bits(h2, 12);
    let load = h1 & 0x10 != 0;
    let status = h1 & 0xEF == 0xE1;
    let n = match (h2 & 0x100 != 0, h1 >> 5 & 7) {
        (false, 0) => single(bits(h1, 0), h2 >> 7),
        // One half of a double register
        (true, half @ (0 | 1)) if h2 & 0xE0 == 0 => bits(h1, 0) * 2 + half as u8,
        (false, 7) if status && load => return Some(Fp::ReadStatus { t }),
        (false, 7) if status => return Some(Fp::WriteStatus { t }),
        _ => return None,
    };
    Some(if load {
        Fp::ToCore { t, n }
    } else {
        Fp::FromCore { t, n }
    })
}

/// Table A6-4 and VFPExpandImm(), A6.4.1
fn fp_data(h1: u16, h2: u16) -> Option<Fp> {
    let d = single(bits(h2, 12), h1 >> 6);
    let n = single(bits(h1, 0), h2 >> 7);
    let m = single(bits(h2, 0), h2 >> 5);
    let second = h2 & 0x40 != 0;
    let arith = |plain, other| {
        Some(Fp::Arith {
            op: if second { other } else { plain },
            d,
            n,
            m,
        })
    };
    match h1 >> 4 & 0xB {
        0 => return arith(FpArith::Mla, FpArith::Mls),
        1 => return arith(FpArith::Nmls, FpArith::Nmla),
        2 => return arith(FpArith::Mul, FpArith::Nmul),
        3 => return arith(FpArith::Add, FpArith::Sub),
        8 if !second => return arith(FpArith::Div, FpArith::Div),
        9 => return arith(FpArith::Fnms, FpArith::Fnma),
        10 => return arith(FpArith::Fma, FpArith::Fms),
        11 => {}
        _ => return None,
    }
    if !second {
        let imm = (h1 as u32 & 15) << 4 | h2 as u32 & 15;
        let exponent = if imm & 0x40 != 0 { 0x3E00_0000 } else { 0x4000_0000 };
        return Some(Fp::Constant {
            d,
            bits: (imm & 0x80) << 24 | exponent | (imm & 0x3F) << 19,
        });
    }
    let top = h2 & 0x80 != 0;
    let unary = |op| Some(Fp::Unary { op, d, m });
    let kind = bits(h1, 0);
    let signed = kind & 1 == 0;
    let bits = if top { 32 } else { 16 };
    match kind {
        0 => unary(if top { FpUnary::Abs } else { FpUnary::Move }),
        1 => unary(if top { FpUnary::Sqrt } else { FpUnary::Neg }),
        2 => Some(Fp::FromHalf { d, m, top }),
        3 => Some(Fp::ToHalf { d, m, top }),
        4 => Some(Fp::Compare {
            d,
            m: Some(m),
            signal: top,
        }),
        5 => Some(Fp::Compare {
            d,
            m: None,
            signal: top,
        }),
        8 => Some(Fp::FromInt { d, m, signed: top }),
        12 | 13 => Some(Fp::ToInt {
            d,
            m,
            signed: !signed,
            truncate: top,
        }),
        // The field of register m holds the number of bits before the point.
        10 | 11 | 14 | 15 => {
            let whole = (h2 as u8 & 15) << 1 | (h2 >> 5 & 1) as u8;
            if whole > bits {
                return None;
            }
            let fraction = bits - whole;
            Some(if kind < 12 {
                Fp::FromFixed {
                    d,
                    signed,
                    bits,
                    fraction,
                }
            } else {
                Fp::ToFixed {
                    d,
                    signed,
                    bits,
                    fraction,
                }
            })
        }
        _ => None,
    }
}
