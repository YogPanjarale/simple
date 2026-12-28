//! From instruction words to [`Instr`]. A 16-bit instruction becomes the 32-bit one it stands
//! for, so that execution knows only one form.

use crate::alu::{Op, UnaryOp};

/// What a core has beyond RV32IMC, Zicsr and Zifencei. The rest is an illegal instruction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    pub a: bool,
    pub zba: bool,
    pub zbb: bool,
    pub zbs: bool,
    pub zbkb: bool,
    pub zcb: bool,
    pub zcmp: bool,
}

impl Extensions {
    pub const ALL: Extensions = Extensions {
        a: true,
        zba: true,
        zbb: true,
        zbs: true,
        zbkb: true,
        zcb: true,
        zcmp: true,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Ge,
    Ltu,
    Geu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsrOp {
    Write,
    Set,
    Clear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterPop {
    GoOn,
    Return,
    ReturnZero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instr {
    Lui {
        rd: u8,
        value: u32,
    },
    Auipc {
        rd: u8,
        value: u32,
    },
    Jal {
        rd: u8,
        offset: i32,
    },
    Jalr {
        rd: u8,
        rs1: u8,
        offset: i32,
    },
    Branch {
        when: Compare,
        rs1: u8,
        rs2: u8,
        offset: i32,
    },
    Load {
        rd: u8,
        rs1: u8,
        offset: i32,
        size: u8,
        signed: bool,
    },
    Store {
        rs1: u8,
        rs2: u8,
        offset: i32,
        size: u8,
    },
    Imm {
        op: Op,
        rd: u8,
        rs1: u8,
        imm: i32,
    },
    Reg {
        op: Op,
        rd: u8,
        rs1: u8,
        rs2: u8,
    },
    Unary {
        op: UnaryOp,
        rd: u8,
        rs1: u8,
    },
    LoadReserved {
        rd: u8,
        rs1: u8,
    },
    StoreConditional {
        rd: u8,
        rs1: u8,
        rs2: u8,
    },
    /// Without an `op` the values are swapped.
    Amo {
        op: Option<Op>,
        rd: u8,
        rs1: u8,
        rs2: u8,
    },
    /// `source` is a register, or the value itself if `immediate`.
    Csr {
        op: CsrOp,
        rd: u8,
        source: u8,
        immediate: bool,
        number: u16,
    },
    Fence,
    Ecall,
    Ebreak,
    Mret,
    Wfi,
    /// The first `count` registers of ra, s0 to s11 and a stack frame of `frame` bytes.
    Push {
        count: u8,
        frame: u8,
    },
    Pop {
        count: u8,
        frame: u8,
        then: AfterPop,
    },
    /// cm.mvsa01: a0 and a1 go to `s1` and `s2`.
    MoveToSaved {
        s1: u8,
        s2: u8,
    },
    /// cm.mva01s: `s1` and `s2` go to a0 and a1.
    MoveFromSaved {
        s1: u8,
        s2: u8,
    },
}

/// Bits `high` to `low` of `word`.
#[inline(always)]
fn bits(word: u32, high: u32, low: u32) -> u32 {
    word << (31 - high) >> (31 - high + low)
}

#[inline(always)]
fn sign_extend(value: u32, width: u32) -> i32 {
    (value << (32 - width)) as i32 >> (32 - width)
}

/// `word` holds a 16-bit instruction in its low half if its lowest two bits are not 11.
/// `None` is an illegal instruction.
#[inline]
pub fn decode(word: u32, ext: &Extensions) -> Option<Instr> {
    if word & 3 == 3 {
        decode_32(word, ext)
    } else {
        decode_16(word & 0xffff, ext)
    }
}

/// Volume I, "RV32/64G Instruction Set Listings".
#[inline]
fn decode_32(word: u32, ext: &Extensions) -> Option<Instr> {
    let rd = bits(word, 11, 7) as u8;
    let rs1 = bits(word, 19, 15) as u8;
    let rs2 = bits(word, 24, 20) as u8;
    let funct3 = bits(word, 14, 12);
    let funct7 = bits(word, 31, 25);
    let i_imm = word as i32 >> 20;

    Some(match bits(word, 6, 0) {
        0x37 => Instr::Lui {
            rd,
            value: word & 0xffff_f000,
        },
        0x17 => Instr::Auipc {
            rd,
            value: word & 0xffff_f000,
        },
        0x6f => {
            let offset = bits(word, 31, 31) << 20
                | bits(word, 19, 12) << 12
                | bits(word, 20, 20) << 11
                | bits(word, 30, 21) << 1;
            Instr::Jal {
                rd,
                offset: sign_extend(offset, 21),
            }
        }
        0x67 if funct3 == 0 => Instr::Jalr { rd, rs1, offset: i_imm },
        0x63 => {
            let when = match funct3 {
                0 => Compare::Eq,
                1 => Compare::Ne,
                4 => Compare::Lt,
                5 => Compare::Ge,
                6 => Compare::Ltu,
                7 => Compare::Geu,
                _ => return None,
            };
            let offset =
                bits(word, 31, 31) << 12 | bits(word, 7, 7) << 11 | bits(word, 30, 25) << 5 | bits(word, 11, 8) << 1;
            Instr::Branch {
                when,
                rs1,
                rs2,
                offset: sign_extend(offset, 13),
            }
        }
        0x03 => {
            let (size, signed) = match funct3 {
                0 => (1, true),
                1 => (2, true),
                2 => (4, false),
                4 => (1, false),
                5 => (2, false),
                _ => return None,
            };
            Instr::Load {
                rd,
                rs1,
                offset: i_imm,
                size,
                signed,
            }
        }
        0x23 if funct3 <= 2 => {
            let offset = sign_extend(funct7 << 5 | rd as u32, 12);
            Instr::Store {
                rs1,
                rs2,
                offset,
                size: 1 << funct3,
            }
        }
        0x13 => return decode_immediate(word, rd, rs1, ext),
        0x33 => Instr::Reg {
            op: register_op(funct7, funct3, rs2, ext)?,
            rd,
            rs1,
            rs2,
        },
        // Fields that a fence does not use are to be ignored: volume I, "Memory Ordering
        // Instructions" and "Zifencei".
        0x0f if funct3 <= 1 => Instr::Fence,
        0x2f if funct3 == 2 && ext.a => {
            let op = match funct7 >> 2 {
                0x02 if rs2 == 0 => return Some(Instr::LoadReserved { rd, rs1 }),
                0x03 => return Some(Instr::StoreConditional { rd, rs1, rs2 }),
                0x01 => None,
                0x00 => Some(Op::Add),
                0x04 => Some(Op::Xor),
                0x08 => Some(Op::Or),
                0x0c => Some(Op::And),
                0x10 => Some(Op::Min),
                0x14 => Some(Op::Max),
                0x18 => Some(Op::Minu),
                0x1c => Some(Op::Maxu),
                _ => return None,
            };
            Instr::Amo { op, rd, rs1, rs2 }
        }
        0x73 => {
            let op = match funct3 & 3 {
                1 => CsrOp::Write,
                2 => CsrOp::Set,
                3 => CsrOp::Clear,
                _ => {
                    return match word {
                        0x0000_0073 => Some(Instr::Ecall),
                        0x0010_0073 => Some(Instr::Ebreak),
                        0x3020_0073 => Some(Instr::Mret),
                        0x1050_0073 => Some(Instr::Wfi),
                        _ => None,
                    }
                }
            };
            Instr::Csr {
                op,
                rd,
                source: rs1,
                immediate: funct3 >= 4,
                number: (word >> 20) as u16,
            }
        }
        _ => return None,
    })
}

fn decode_immediate(word: u32, rd: u8, rs1: u8, ext: &Extensions) -> Option<Instr> {
    let imm = word as i32 >> 20;
    let shamt = bits(word, 24, 20) as i32;
    let unary = |op| Some(Instr::Unary { op, rd, rs1 });
    let (op, imm) = match (bits(word, 14, 12), bits(word, 31, 25)) {
        (0, _) => (Op::Add, imm),
        (2, _) => (Op::Slt, imm),
        (3, _) => (Op::Sltu, imm),
        (4, _) => (Op::Xor, imm),
        (6, _) => (Op::Or, imm),
        (7, _) => (Op::And, imm),
        (1, 0x00) => (Op::Sll, shamt),
        (5, 0x00) => (Op::Srl, shamt),
        (5, 0x20) => (Op::Sra, shamt),
        (5, 0x30) if ext.zbb || ext.zbkb => (Op::Ror, shamt),
        (1, 0x24) if ext.zbs => (Op::Bclr, shamt),
        (5, 0x24) if ext.zbs => (Op::Bext, shamt),
        (1, 0x34) if ext.zbs => (Op::Binv, shamt),
        (1, 0x14) if ext.zbs => (Op::Bset, shamt),
        (1, 0x30) if ext.zbb => {
            return match shamt {
                0 => unary(UnaryOp::Clz),
                1 => unary(UnaryOp::Ctz),
                2 => unary(UnaryOp::Cpop),
                4 => unary(UnaryOp::SextB),
                5 => unary(UnaryOp::SextH),
                _ => None,
            }
        }
        (5, 0x14) if shamt == 7 && ext.zbb => return unary(UnaryOp::OrcB),
        (5, 0x34) if shamt == 24 && (ext.zbb || ext.zbkb) => return unary(UnaryOp::Rev8),
        (5, 0x34) if shamt == 7 && ext.zbkb => return unary(UnaryOp::Brev8),
        (1, 0x04) if shamt == 15 && ext.zbkb => return unary(UnaryOp::Zip),
        (5, 0x04) if shamt == 15 && ext.zbkb => return unary(UnaryOp::Unzip),
        _ => return None,
    };
    Some(Instr::Imm { op, rd, rs1, imm })
}

fn register_op(funct7: u32, funct3: u32, rs2: u8, ext: &Extensions) -> Option<Op> {
    Some(match (funct7, funct3) {
        (0x00, 0) => Op::Add,
        (0x20, 0) => Op::Sub,
        (0x00, 1) => Op::Sll,
        (0x00, 2) => Op::Slt,
        (0x00, 3) => Op::Sltu,
        (0x00, 4) => Op::Xor,
        (0x00, 5) => Op::Srl,
        (0x20, 5) => Op::Sra,
        (0x00, 6) => Op::Or,
        (0x00, 7) => Op::And,
        (0x01, 0) => Op::Mul,
        (0x01, 1) => Op::Mulh,
        (0x01, 2) => Op::Mulhsu,
        (0x01, 3) => Op::Mulhu,
        (0x01, 4) => Op::Div,
        (0x01, 5) => Op::Divu,
        (0x01, 6) => Op::Rem,
        (0x01, 7) => Op::Remu,
        (0x10, 2) if ext.zba => Op::Sh1add,
        (0x10, 4) if ext.zba => Op::Sh2add,
        (0x10, 6) if ext.zba => Op::Sh3add,
        (0x20, 4) if ext.zbb || ext.zbkb => Op::Xnor,
        (0x20, 6) if ext.zbb || ext.zbkb => Op::Orn,
        (0x20, 7) if ext.zbb || ext.zbkb => Op::Andn,
        (0x30, 1) if ext.zbb || ext.zbkb => Op::Rol,
        (0x30, 5) if ext.zbb || ext.zbkb => Op::Ror,
        (0x05, 4) if ext.zbb => Op::Min,
        (0x05, 5) if ext.zbb => Op::Minu,
        (0x05, 6) if ext.zbb => Op::Max,
        (0x05, 7) if ext.zbb => Op::Maxu,
        (0x24, 1) if ext.zbs => Op::Bclr,
        (0x24, 5) if ext.zbs => Op::Bext,
        (0x34, 1) if ext.zbs => Op::Binv,
        (0x14, 1) if ext.zbs => Op::Bset,
        // Zbb's zext.h is pack with x0.
        (0x04, 4) if ext.zbkb || ext.zbb && rs2 == 0 => Op::Pack,
        (0x04, 7) if ext.zbkb => Op::Packh,
        _ => return None,
    })
}

/// Volume I, "Zca Instruction Set Listings", "Zcb" and "Zcmp".
#[inline]
fn decode_16(word: u32, ext: &Extensions) -> Option<Instr> {
    const SP: u8 = 2;
    // Full register fields, and the three-bit ones that name x8 to x15.
    let rd = bits(word, 11, 7) as u8;
    let rs2 = bits(word, 6, 2) as u8;
    let low = bits(word, 4, 2) as u8 + 8;
    let high = bits(word, 9, 7) as u8 + 8;
    let imm6 = bits(word, 12, 12) << 5 | bits(word, 6, 2);

    Some(match (word & 3, bits(word, 15, 13)) {
        (0, 0) => {
            let imm = bits(word, 10, 7) << 6 | bits(word, 12, 11) << 4 | bits(word, 5, 5) << 3 | bits(word, 6, 6) << 2;
            if imm == 0 {
                return None;
            }
            Instr::Imm {
                op: Op::Add,
                rd: low,
                rs1: SP,
                imm: imm as i32,
            }
        }
        (0, funct3 @ (2 | 6)) => {
            let offset = (bits(word, 5, 5) << 6 | bits(word, 12, 10) << 3 | bits(word, 6, 6) << 2) as i32;
            if funct3 == 2 {
                Instr::Load {
                    rd: low,
                    rs1: high,
                    offset,
                    size: 4,
                    signed: false,
                }
            } else {
                Instr::Store {
                    rs1: high,
                    rs2: low,
                    offset,
                    size: 4,
                }
            }
        }
        (0, 4) if ext.zcb => {
            let half = (bits(word, 5, 5) << 1) as i32;
            let byte = half | bits(word, 6, 6) as i32;
            match (bits(word, 12, 10), bits(word, 6, 6)) {
                (0, _) => Instr::Load {
                    rd: low,
                    rs1: high,
                    offset: byte,
                    size: 1,
                    signed: false,
                },
                (1, sign) => Instr::Load {
                    rd: low,
                    rs1: high,
                    offset: half,
                    size: 2,
                    signed: sign == 1,
                },
                (2, _) => Instr::Store {
                    rs1: high,
                    rs2: low,
                    offset: byte,
                    size: 1,
                },
                (3, 0) => Instr::Store {
                    rs1: high,
                    rs2: low,
                    offset: half,
                    size: 2,
                },
                _ => return None,
            }
        }

        (1, 0) => Instr::Imm {
            op: Op::Add,
            rd,
            rs1: rd,
            imm: sign_extend(imm6, 6),
        },
        (1, funct3 @ (1 | 5)) => {
            let offset = bits(word, 12, 12) << 11
                | bits(word, 8, 8) << 10
                | bits(word, 10, 9) << 8
                | bits(word, 6, 6) << 7
                | bits(word, 7, 7) << 6
                | bits(word, 2, 2) << 5
                | bits(word, 11, 11) << 4
                | bits(word, 5, 3) << 1;
            Instr::Jal {
                rd: (funct3 == 1) as u8,
                offset: sign_extend(offset, 12),
            }
        }
        (1, 2) => Instr::Imm {
            op: Op::Add,
            rd,
            rs1: 0,
            imm: sign_extend(imm6, 6),
        },
        (1, 3) if imm6 == 0 => return None,
        (1, 3) if rd == SP => {
            let imm = bits(word, 12, 12) << 9
                | bits(word, 4, 3) << 7
                | bits(word, 5, 5) << 6
                | bits(word, 2, 2) << 5
                | bits(word, 6, 6) << 4;
            Instr::Imm {
                op: Op::Add,
                rd,
                rs1: SP,
                imm: sign_extend(imm, 10),
            }
        }
        (1, 3) => Instr::Lui {
            rd,
            value: (sign_extend(imm6, 6) << 12) as u32,
        },
        (1, 4) => return decode_16_arithmetic(word, high, low, imm6, ext),
        (1, funct3) => {
            let offset = bits(word, 12, 12) << 8
                | bits(word, 6, 5) << 6
                | bits(word, 2, 2) << 5
                | bits(word, 11, 10) << 3
                | bits(word, 4, 3) << 1;
            let when = if funct3 == 6 { Compare::Eq } else { Compare::Ne };
            Instr::Branch {
                when,
                rs1: high,
                rs2: 0,
                offset: sign_extend(offset, 9),
            }
        }

        (2, 0) if imm6 < 32 => Instr::Imm {
            op: Op::Sll,
            rd,
            rs1: rd,
            imm: imm6 as i32,
        },
        (2, 2) if rd != 0 => {
            let offset = bits(word, 3, 2) << 6 | bits(word, 12, 12) << 5 | bits(word, 6, 4) << 2;
            Instr::Load {
                rd,
                rs1: SP,
                offset: offset as i32,
                size: 4,
                signed: false,
            }
        }
        (2, 4) => match (bits(word, 12, 12), rd, rs2) {
            (0, 0, 0) => return None,
            (1, 0, 0) => Instr::Ebreak,
            (link, _, 0) => Instr::Jalr {
                rd: link as u8,
                rs1: rd,
                offset: 0,
            },
            (0, _, _) => Instr::Reg {
                op: Op::Add,
                rd,
                rs1: 0,
                rs2,
            },
            _ => Instr::Reg {
                op: Op::Add,
                rd,
                rs1: rd,
                rs2,
            },
        },
        (2, 5) if ext.zcmp => return decode_zcmp(word),
        (2, 6) => {
            let offset = bits(word, 8, 7) << 6 | bits(word, 12, 9) << 2;
            Instr::Store {
                rs1: SP,
                rs2,
                offset: offset as i32,
                size: 4,
            }
        }
        _ => return None,
    })
}

fn decode_16_arithmetic(word: u32, rd: u8, rs2: u8, imm6: u32, ext: &Extensions) -> Option<Instr> {
    let immediate = |op, imm| Some(Instr::Imm { op, rd, rs1: rd, imm });
    let register = |op, rs2| Some(Instr::Reg { op, rd, rs1: rd, rs2 });
    let unary = |op| Some(Instr::Unary { op, rd, rs1: rd });
    match (bits(word, 11, 10), bits(word, 12, 12), bits(word, 6, 5)) {
        (0, 0, _) => immediate(Op::Srl, imm6 as i32),
        (1, 0, _) => immediate(Op::Sra, imm6 as i32),
        (2, _, _) => immediate(Op::And, sign_extend(imm6, 6)),
        (3, 0, 0) => register(Op::Sub, rs2),
        (3, 0, 1) => register(Op::Xor, rs2),
        (3, 0, 2) => register(Op::Or, rs2),
        (3, 0, 3) => register(Op::And, rs2),
        (3, 1, 2) if ext.zcb => register(Op::Mul, rs2),
        (3, 1, 3) if ext.zcb => match bits(word, 4, 2) {
            0 => immediate(Op::And, 0xff),
            1 if ext.zbb => unary(UnaryOp::SextB),
            2 if ext.zbb => register(Op::Pack, 0),
            3 if ext.zbb => unary(UnaryOp::SextH),
            5 => immediate(Op::Xor, -1),
            _ => None,
        },
        _ => None,
    }
}

fn decode_zcmp(word: u32) -> Option<Instr> {
    let list = bits(word, 7, 4);
    // s10 is never saved without s11, so list 14 has 11 registers and list 15 has 13.
    let count = if list == 15 { 13 } else { list.saturating_sub(3) };
    let frame = ((count * 4).next_multiple_of(16) + bits(word, 3, 2) * 16) as u8;
    let count = count as u8;

    // s0 and s1 are x8 and x9, s2 to s7 are x18 to x23.
    let saved = |s: u32| (if s < 2 { 8 + s } else { 16 + s }) as u8;
    let (s1, s2) = (saved(bits(word, 9, 7)), saved(bits(word, 4, 2)));

    match (bits(word, 12, 8), bits(word, 6, 5)) {
        (0x18, _) if list >= 4 => Some(Instr::Push { count, frame }),
        (0x1a, _) if list >= 4 => Some(Instr::Pop {
            count,
            frame,
            then: AfterPop::GoOn,
        }),
        (0x1c, _) if list >= 4 => Some(Instr::Pop {
            count,
            frame,
            then: AfterPop::ReturnZero,
        }),
        (0x1e, _) if list >= 4 => Some(Instr::Pop {
            count,
            frame,
            then: AfterPop::Return,
        }),
        (0x0c..=0x0f, 1) if s1 != s2 => Some(Instr::MoveToSaved { s1, s2 }),
        (0x0c..=0x0f, 3) => Some(Instr::MoveFromSaved { s1, s2 }),
        _ => None,
    }
}
