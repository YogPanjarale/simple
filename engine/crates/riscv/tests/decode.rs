//! Instruction words put together by hand from the tables of the ISA manual, volume I:
//! "RV32/64G Instruction Set Listings", "Zca Instruction Set Listings", "Zcb" and "Zcmp".

use riscv::{decode, AfterPop, Compare, CsrOp, Extensions, Instr, Op, UnaryOp};

fn all(word: u32) -> Option<Instr> {
    decode(word, &Extensions::ALL)
}

fn check(cases: &[(u32, Instr)]) {
    for (word, expected) in cases {
        assert_eq!(all(*word), Some(*expected), "{word:08x}");
    }
}

#[test]
fn upper_immediate_and_register_formats() {
    check(&[
        (
            0x1234_5537,
            Instr::Lui {
                rd: 10,
                value: 0x1234_5000,
            },
        ),
        (
            0xffff_f297,
            Instr::Auipc {
                rd: 5,
                value: 0xffff_f000,
            },
        ),
        // add x3, x4, x5; sub x3, x4, x5; mulhsu x31, x1, x2
        (
            0x0052_01b3,
            Instr::Reg {
                op: Op::Add,
                rd: 3,
                rs1: 4,
                rs2: 5,
            },
        ),
        (
            0x4052_01b3,
            Instr::Reg {
                op: Op::Sub,
                rd: 3,
                rs1: 4,
                rs2: 5,
            },
        ),
        (
            0x0220_afb3,
            Instr::Reg {
                op: Op::Mulhsu,
                rd: 31,
                rs1: 1,
                rs2: 2,
            },
        ),
    ]);
}

#[test]
fn immediate_format() {
    check(&[
        // addi x1, x2, -1; addi x1, x2, 2047; jalr x1, -4(x5)
        (
            0xfff1_0093,
            Instr::Imm {
                op: Op::Add,
                rd: 1,
                rs1: 2,
                imm: -1,
            },
        ),
        (
            0x7ff1_0093,
            Instr::Imm {
                op: Op::Add,
                rd: 1,
                rs1: 2,
                imm: 2047,
            },
        ),
        (
            0xffc2_80e7,
            Instr::Jalr {
                rd: 1,
                rs1: 5,
                offset: -4,
            },
        ),
        // srai x1, x1, 31; slli x1, x1, 1; rori x1, x1, 8
        (
            0x41f0_d093,
            Instr::Imm {
                op: Op::Sra,
                rd: 1,
                rs1: 1,
                imm: 31,
            },
        ),
        (
            0x0010_9093,
            Instr::Imm {
                op: Op::Sll,
                rd: 1,
                rs1: 1,
                imm: 1,
            },
        ),
        (
            0x6080_d093,
            Instr::Imm {
                op: Op::Ror,
                rd: 1,
                rs1: 1,
                imm: 8,
            },
        ),
        // lb x6, -2048(x7); lhu x6, 1(x7); lw x6, 4(x7)
        (
            0x8003_8303,
            Instr::Load {
                rd: 6,
                rs1: 7,
                offset: -2048,
                size: 1,
                signed: true,
            },
        ),
        (
            0x0013_d303,
            Instr::Load {
                rd: 6,
                rs1: 7,
                offset: 1,
                size: 2,
                signed: false,
            },
        ),
        (
            0x0043_a303,
            Instr::Load {
                rd: 6,
                rs1: 7,
                offset: 4,
                size: 4,
                signed: false,
            },
        ),
    ]);
}

#[test]
fn store_format() {
    // imm[11:5] is in bits 31 to 25, imm[4:0] in bits 11 to 7.
    check(&[
        (
            0x0050_a0a3,
            Instr::Store {
                rs1: 1,
                rs2: 5,
                offset: 1,
                size: 4,
            },
        ),
        (
            0x0250_a023,
            Instr::Store {
                rs1: 1,
                rs2: 5,
                offset: 32,
                size: 4,
            },
        ),
        (
            0xfe50_8fa3,
            Instr::Store {
                rs1: 1,
                rs2: 5,
                offset: -1,
                size: 1,
            },
        ),
        (
            0x8050_9023,
            Instr::Store {
                rs1: 1,
                rs2: 5,
                offset: -2048,
                size: 2,
            },
        ),
    ]);
}

/// One word for each bit of the offset, so that no two bits can be swapped unnoticed.
fn check_offsets(base: u32, bits: &[(i32, u32)], instr: impl Fn(i32) -> Instr) {
    for &(offset, bit) in bits {
        assert_eq!(all(base | bit), Some(instr(offset)), "offset {offset}");
    }
}

#[test]
fn branch_offset() {
    // imm[12|10:5] is in bits 31 to 25, imm[4:1|11] in bits 11 to 7.
    let bits = [
        (2, 1 << 8),
        (4, 1 << 9),
        (8, 1 << 10),
        (16, 1 << 11),
        (32, 1 << 25),
        (64, 1 << 26),
        (128, 1 << 27),
        (256, 1 << 28),
        (512, 1 << 29),
        (1024, 1 << 30),
        (2048, 1 << 7),
        (-4096, 1 << 31),
    ];
    // bltu x10, x11
    check_offsets(0x00b5_6063, &bits, |offset| Instr::Branch {
        when: Compare::Ltu,
        rs1: 10,
        rs2: 11,
        offset,
    });
}

#[test]
fn jump_offset() {
    // imm[20|10:1|11|19:12] is in bits 31 to 12.
    let mut bits = vec![(2048, 1 << 20), (-1_048_576, 1 << 31)];
    bits.extend((1..=10).map(|bit| (1 << bit, 1 << (bit + 20))));
    bits.extend((12..=19).map(|bit| (1 << bit, 1 << bit)));
    check_offsets(0x0000_00ef, &bits, |offset| Instr::Jal { rd: 1, offset });
    // From the listing in "Zcmp", "Example usage": jal t0, 11f48 at 1080e; j 11f84 at 10866.
    check(&[
        (0x73a0_12ef, Instr::Jal { rd: 5, offset: 0x173a }),
        (0x71e0_106f, Instr::Jal { rd: 0, offset: 0x171e }),
    ]);
}

#[test]
fn compressed_jump_and_branch_offsets() {
    // c.j: imm[11|4|9:8|10|6|7|3:1|5] is in bits 12 to 2.
    let bits = [
        (2, 1 << 3),
        (4, 1 << 4),
        (8, 1 << 5),
        (16, 1 << 11),
        (32, 1 << 2),
        (64, 1 << 7),
        (128, 1 << 6),
        (256, 1 << 9),
        (512, 1 << 10),
        (1024, 1 << 8),
        (-2048, 1 << 12),
    ];
    check_offsets(0xa001, &bits, |offset| Instr::Jal { rd: 0, offset });
    check_offsets(0x2001, &bits, |offset| Instr::Jal { rd: 1, offset });
    // c.beqz and c.bnez: imm[8|4:3] is in bits 12 to 10, imm[7:6|2:1|5] in bits 6 to 2.
    let bits = [
        (2, 1 << 3),
        (4, 1 << 4),
        (8, 1 << 10),
        (16, 1 << 11),
        (32, 1 << 2),
        (64, 1 << 5),
        (128, 1 << 6),
        (-256, 1 << 12),
    ];
    check_offsets(0xc101, &bits, |offset| Instr::Branch {
        when: Compare::Eq,
        rs1: 10,
        rs2: 0,
        offset,
    });
    check_offsets(0xe101, &bits, |offset| Instr::Branch {
        when: Compare::Ne,
        rs1: 10,
        rs2: 0,
        offset,
    });
}

#[test]
fn compressed_loads_and_stores() {
    let load = |rd, rs1, offset| Instr::Load {
        rd,
        rs1,
        offset,
        size: 4,
        signed: false,
    };
    let store = |rs2, rs1, offset| Instr::Store {
        rs1,
        rs2,
        offset,
        size: 4,
    };
    check(&[
        // c.lw x9, (x10): offset 4 in bit 6, 8 in bit 10, 32 in bit 12, 64 in bit 5
        (0x4144, load(9, 10, 4)),
        (0x4504, load(9, 10, 8)),
        (0x5104, load(9, 10, 32)),
        (0x4124, load(9, 10, 64)),
        (0xc144, store(9, 10, 4)),
        (0xd104, store(9, 10, 32)),
        // c.lwsp x31: offset 4 in bit 4, 32 in bit 12, 64 in bit 2, 128 in bit 3
        (0x4f92, load(31, 2, 4)),
        (0x5f82, load(31, 2, 32)),
        (0x4f86, load(31, 2, 64)),
        (0x4f8a, load(31, 2, 128)),
        // From the listing in "Zcmp", "Example usage".
        (0xc8ca, store(18, 2, 80)),
        (0xce86, store(1, 2, 92)),
        (0xd66e, store(27, 2, 44)),
        (0x40f6, load(1, 2, 92)),
        (0x5db2, load(27, 2, 44)),
        // c.swsp x31: offset 64 in bit 7, 128 in bit 8
        (0xc0fe, store(31, 2, 64)),
        (0xc17e, store(31, 2, 128)),
    ]);
}

#[test]
fn compressed_arithmetic() {
    let imm = |op, rd, rs1, imm| Instr::Imm { op, rd, rs1, imm };
    let reg = |op, rd, rs1, rs2| Instr::Reg { op, rd, rs1, rs2 };
    check(&[
        // c.addi4spn x8: 4 in bit 6, 8 in bit 5, 16 in bit 11, 64 in bit 7, 512 in bit 10
        (0x0040, imm(Op::Add, 8, 2, 4)),
        (0x0020, imm(Op::Add, 8, 2, 8)),
        (0x0800, imm(Op::Add, 8, 2, 16)),
        (0x0080, imm(Op::Add, 8, 2, 64)),
        (0x0400, imm(Op::Add, 8, 2, 512)),
        // c.addi16sp: 16 in bit 6, 32 in bit 2, 64 in bit 5, 128 in bit 3, 256 in bit 4
        (0x6141, imm(Op::Add, 2, 2, 16)),
        (0x6105, imm(Op::Add, 2, 2, 32)),
        (0x6121, imm(Op::Add, 2, 2, 64)),
        (0x6109, imm(Op::Add, 2, 2, 128)),
        (0x6111, imm(Op::Add, 2, 2, 256)),
        (0x7101, imm(Op::Add, 2, 2, -512)),
        // From the listing in "Zcmp", "Example usage".
        (0x711d, imm(Op::Add, 2, 2, -96)),
        (0x1101, imm(Op::Add, 2, 2, -32)),
        (0x6125, imm(Op::Add, 2, 2, 96)),
        (0x4501, imm(Op::Add, 10, 0, 0)),
        // c.nop; c.li x31, -1; c.lui x3, 0xfffe1; c.lui x3, 1
        (0x0001, imm(Op::Add, 0, 0, 0)),
        (0x5ffd, imm(Op::Add, 31, 0, -1)),
        (
            0x7185,
            Instr::Lui {
                rd: 3,
                value: 0xfffe_1000,
            },
        ),
        (0x6185, Instr::Lui { rd: 3, value: 0x1000 }),
        // c.slli x31, 31; c.srli x8, 1; c.srai x8, 1; c.andi x8, -1
        (0x0ffe, imm(Op::Sll, 31, 31, 31)),
        (0x8005, imm(Op::Srl, 8, 8, 1)),
        (0x8405, imm(Op::Sra, 8, 8, 1)),
        (0x987d, imm(Op::And, 8, 8, -1)),
        // c.sub, c.xor, c.or and c.and x8, x9
        (0x8c05, reg(Op::Sub, 8, 8, 9)),
        (0x8c25, reg(Op::Xor, 8, 8, 9)),
        (0x8c45, reg(Op::Or, 8, 8, 9)),
        (0x8c65, reg(Op::And, 8, 8, 9)),
        // c.mv x5, x6; c.add x5, x6; c.jr x5; c.jalr x5; ret; c.ebreak
        (0x829a, reg(Op::Add, 5, 0, 6)),
        (0x929a, reg(Op::Add, 5, 5, 6)),
        (
            0x8282,
            Instr::Jalr {
                rd: 0,
                rs1: 5,
                offset: 0,
            },
        ),
        (
            0x9282,
            Instr::Jalr {
                rd: 1,
                rs1: 5,
                offset: 0,
            },
        ),
        (
            0x8082,
            Instr::Jalr {
                rd: 0,
                rs1: 1,
                offset: 0,
            },
        ),
        (0x9002, Instr::Ebreak),
    ]);
}

#[test]
fn system_and_atomic() {
    check(&[
        (0x0000_0073, Instr::Ecall),
        (0x0010_0073, Instr::Ebreak),
        (0x3020_0073, Instr::Mret),
        (0x1050_0073, Instr::Wfi),
        (0x0ff0_000f, Instr::Fence),
        (0x0000_100f, Instr::Fence),
        // csrrw x1, mstatus, x2; csrrsi x0, mie, 8; csrrc x5, mcycleh, x0
        (
            0x3001_10f3,
            Instr::Csr {
                op: CsrOp::Write,
                rd: 1,
                source: 2,
                immediate: false,
                number: 0x300,
            },
        ),
        (
            0x3044_6073,
            Instr::Csr {
                op: CsrOp::Set,
                rd: 0,
                source: 8,
                immediate: true,
                number: 0x304,
            },
        ),
        (
            0xb800_32f3,
            Instr::Csr {
                op: CsrOp::Clear,
                rd: 5,
                source: 0,
                immediate: false,
                number: 0xb80,
            },
        ),
        // lr.w x5, (x6); sc.w.rl x5, x7, (x6); amoswap.w.aqrl x5, x7, (x6); amomaxu.w
        (0x1003_22af, Instr::LoadReserved { rd: 5, rs1: 6 }),
        (0x1a73_22af, Instr::StoreConditional { rd: 5, rs1: 6, rs2: 7 }),
        (
            0x0e73_22af,
            Instr::Amo {
                op: None,
                rd: 5,
                rs1: 6,
                rs2: 7,
            },
        ),
        (
            0xe073_22af,
            Instr::Amo {
                op: Some(Op::Maxu),
                rd: 5,
                rs1: 6,
                rs2: 7,
            },
        ),
    ]);
}

#[test]
fn zcb() {
    let reg = |op, rs2| Instr::Reg { op, rd: 9, rs1: 9, rs2 };
    check(&[
        // c.lbu x10, 1(x9) and 2(x9): uimm[0] is bit 6, uimm[1] is bit 5
        (
            0x80c8,
            Instr::Load {
                rd: 10,
                rs1: 9,
                offset: 1,
                size: 1,
                signed: false,
            },
        ),
        (
            0x80a8,
            Instr::Load {
                rd: 10,
                rs1: 9,
                offset: 2,
                size: 1,
                signed: false,
            },
        ),
        // c.lhu x10, 2(x9); c.lh x10, 2(x9); c.lh x10, 0(x9)
        (
            0x84a8,
            Instr::Load {
                rd: 10,
                rs1: 9,
                offset: 2,
                size: 2,
                signed: false,
            },
        ),
        (
            0x84e8,
            Instr::Load {
                rd: 10,
                rs1: 9,
                offset: 2,
                size: 2,
                signed: true,
            },
        ),
        (
            0x84c8,
            Instr::Load {
                rd: 10,
                rs1: 9,
                offset: 0,
                size: 2,
                signed: true,
            },
        ),
        // c.sb x10, 1(x9); c.sb x10, 2(x9); c.sh x10, 2(x9)
        (
            0x88c8,
            Instr::Store {
                rs1: 9,
                rs2: 10,
                offset: 1,
                size: 1,
            },
        ),
        (
            0x88a8,
            Instr::Store {
                rs1: 9,
                rs2: 10,
                offset: 2,
                size: 1,
            },
        ),
        (
            0x8ca8,
            Instr::Store {
                rs1: 9,
                rs2: 10,
                offset: 2,
                size: 2,
            },
        ),
        // zext.b, sext.b, zext.h, sext.h, not and mul on x9
        (
            0x9ce1,
            Instr::Imm {
                op: Op::And,
                rd: 9,
                rs1: 9,
                imm: 0xff,
            },
        ),
        (
            0x9ce5,
            Instr::Unary {
                op: UnaryOp::SextB,
                rd: 9,
                rs1: 9,
            },
        ),
        (0x9ce9, reg(Op::Pack, 0)),
        (
            0x9ced,
            Instr::Unary {
                op: UnaryOp::SextH,
                rd: 9,
                rs1: 9,
            },
        ),
        (
            0x9cf5,
            Instr::Imm {
                op: Op::Xor,
                rd: 9,
                rs1: 9,
                imm: -1,
            },
        ),
        (0x9cc9, reg(Op::Mul, 10)),
    ]);
    // c.sh with bit 6 set, c.zext.w (RV64 only) and the two free code points
    for word in [0x8ce8, 0x9cf1, 0x9cf9, 0x9cfd] {
        assert_eq!(all(word), None, "{word:04x}");
    }
}

#[test]
fn zcmp() {
    check(&[
        // Both words from the listing in "Zcmp", "Example usage".
        (0xb8fa, Instr::Push { count: 13, frame: 96 }),
        (
            0xbcfa,
            Instr::Pop {
                count: 13,
                frame: 96,
                then: AfterPop::ReturnZero,
            },
        ),
        // cm.pop {ra}, 16; cm.pop {ra, s0-s3}, 48; cm.popret {ra, s0-s4}, 64
        (
            0xba42,
            Instr::Pop {
                count: 1,
                frame: 16,
                then: AfterPop::GoOn,
            },
        ),
        (
            0xba86,
            Instr::Pop {
                count: 5,
                frame: 48,
                then: AfterPop::GoOn,
            },
        ),
        (
            0xbe9a,
            Instr::Pop {
                count: 6,
                frame: 64,
                then: AfterPop::Return,
            },
        ),
        // cm.mvsa01 s0, s7; cm.mva01s s2, s2
        (0xac3e, Instr::MoveToSaved { s1: 8, s2: 23 }),
        (0xad6a, Instr::MoveFromSaved { s1: 18, s2: 18 }),
    ]);
    // stack_adj_base for each register list on RV32I, with its number of registers.
    let table = [
        (4, 1, 16),
        (5, 2, 16),
        (6, 3, 16),
        (7, 4, 16),
        (8, 5, 32),
        (9, 6, 32),
        (10, 7, 32),
        (11, 8, 32),
        (12, 9, 48),
        (13, 10, 48),
        (14, 11, 48),
        (15, 13, 64),
    ];
    for (list, count, base) in table {
        for spimm in 0..4 {
            let word = 0xb802 | list << 4 | spimm << 2;
            let frame = base + 16 * spimm as u8;
            assert_eq!(all(word), Some(Instr::Push { count, frame }), "{word:04x}");
        }
    }
    // Lists 0 to 3; cm.mvsa01 s1, s1; cm.jt of Zcmt; c.fsdsp of the D extension
    for word in [0xb832, 0xba32, 0xbc02, 0xbe22, 0xaca6, 0xa002, 0xb002] {
        assert_eq!(all(word), None, "{word:04x}");
    }
}

#[test]
fn illegal_words() {
    let words = [
        0x0000_0000, // defined illegal instruction
        0xffff_ffff,
        0x0000_2063, // branch, funct3 2
        0x0000_3003, // ld
        0x0000_3023, // sd
        0x0000_1067, // jalr, funct3 1
        0x0200_1013, // slli with shamt[5]
        0x0a10_9033, // clmul
        0x3020_00f3, // mret with a destination
        0x1200_0073, // sfence.vma
        0x1013_22af, // lr.w with rs2
        0x1003_32af, // lr.d
        0x0000_2007, // flw
    ];
    for word in words {
        assert_eq!(all(word), None, "{word:08x}");
    }
    // c.addi4spn 0; c.lui 0; c.addi16sp 0; c.slli and c.srli with shamt[5]; c.lwsp x0;
    // c.jr x0; c.subw; c.flw; c.fld; c.flwsp
    for word in [
        0x0004, 0x6181, 0x6101, 0x1082, 0x9001, 0x4002, 0x8002, 0x9c05, 0x6000, 0x2000, 0x6082,
    ] {
        assert_eq!(all(word), None, "{word:04x}");
    }
}

#[test]
fn extensions_that_a_core_lacks_are_illegal() {
    let none = Extensions::default();
    let cases = [
        (0x0e73_22af, Extensions { a: true, ..none }),
        (0x2052_21b3, Extensions { zba: true, ..none }), // sh1add
        (0x6000_9093, Extensions { zbb: true, ..none }), // clz
        (0x4052_71b3, Extensions { zbb: true, ..none }), // andn
        (0x4052_71b3, Extensions { zbkb: true, ..none }),
        (0x0802_41b3, Extensions { zbb: true, ..none }),  // zext.h
        (0x0852_41b3, Extensions { zbkb: true, ..none }), // pack
        (0x4852_11b3, Extensions { zbs: true, ..none }),  // bclr
        (0x9cc9, Extensions { zcb: true, ..none }),
        (
            0x9ce5,
            Extensions {
                zcb: true,
                zbb: true,
                ..none
            },
        ), // c.sext.b
        (0xb8fa, Extensions { zcmp: true, ..none }),
    ];
    for (word, enough) in cases {
        assert_eq!(decode(word, &none), None, "{word:08x}");
        assert!(decode(word, &enough).is_some(), "{word:08x}");
    }
    // pack with another register than x0 is not in Zbb; c.sext.b needs Zbb.
    assert_eq!(decode(0x0852_41b3, &Extensions { zbb: true, ..none }), None);
    assert_eq!(decode(0x9ce5, &Extensions { zcb: true, ..none }), None);
}
