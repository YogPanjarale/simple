//! Arithmetic on two registers or on one, without any state.

/// `rd = rs1 op rs2`; many also exist with an immediate in place of `rs2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Sll,
    Slt,
    Sltu,
    Xor,
    Srl,
    Sra,
    Or,
    And,
    Mul,
    Mulh,
    Mulhsu,
    Mulhu,
    Div,
    Divu,
    Rem,
    Remu,
    Sh1add,
    Sh2add,
    Sh3add,
    Andn,
    Orn,
    Xnor,
    Min,
    Minu,
    Max,
    Maxu,
    Rol,
    Ror,
    Bclr,
    Bext,
    Binv,
    Bset,
    Pack,
    Packh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Clz,
    Ctz,
    Cpop,
    SextB,
    SextH,
    OrcB,
    Rev8,
    Brev8,
    Zip,
    Unzip,
}

impl Op {
    #[inline(always)]
    pub fn apply(self, a: u32, b: u32) -> u32 {
        let (sa, sb) = (a as i32, b as i32);
        // Only the low five bits of a shift amount or bit number count, which is what the
        // wrapping shifts and the rotates do.
        match self {
            Op::Add => a.wrapping_add(b),
            Op::Sub => a.wrapping_sub(b),
            Op::Sll => a.wrapping_shl(b),
            Op::Slt => (sa < sb) as u32,
            Op::Sltu => (a < b) as u32,
            Op::Xor => a ^ b,
            Op::Srl => a.wrapping_shr(b),
            Op::Sra => sa.wrapping_shr(b) as u32,
            Op::Or => a | b,
            Op::And => a & b,
            Op::Mul => a.wrapping_mul(b),
            Op::Mulh => ((sa as i64 * sb as i64) >> 32) as u32,
            Op::Mulhsu => ((sa as i64 * b as i64) >> 32) as u32,
            Op::Mulhu => ((a as u64 * b as u64) >> 32) as u32,
            // Division never traps. By zero the quotient is all ones and the remainder is the
            // dividend; the smallest number by -1 gives itself, remainder 0. Volume I,
            // "M" extension, "Semantics for division by zero and division overflow".
            Op::Div if b == 0 => u32::MAX,
            Op::Div => sa.wrapping_div(sb) as u32,
            Op::Divu => a.checked_div(b).unwrap_or(u32::MAX),
            Op::Rem if b == 0 => a,
            Op::Rem => sa.wrapping_rem(sb) as u32,
            Op::Remu => a.checked_rem(b).unwrap_or(a),
            Op::Sh1add => (a << 1).wrapping_add(b),
            Op::Sh2add => (a << 2).wrapping_add(b),
            Op::Sh3add => (a << 3).wrapping_add(b),
            Op::Andn => a & !b,
            Op::Orn => a | !b,
            Op::Xnor => !(a ^ b),
            Op::Min => sa.min(sb) as u32,
            Op::Minu => a.min(b),
            Op::Max => sa.max(sb) as u32,
            Op::Maxu => a.max(b),
            Op::Rol => a.rotate_left(b & 31),
            Op::Ror => a.rotate_right(b & 31),
            Op::Bclr => a & !1u32.wrapping_shl(b),
            Op::Bext => a.wrapping_shr(b) & 1,
            Op::Binv => a ^ 1u32.wrapping_shl(b),
            Op::Bset => a | 1u32.wrapping_shl(b),
            Op::Pack => a & 0xffff | b << 16,
            Op::Packh => a & 0xff | (b & 0xff) << 8,
        }
    }
}

impl UnaryOp {
    #[inline(always)]
    pub fn apply(self, a: u32) -> u32 {
        match self {
            UnaryOp::Clz => a.leading_zeros(),
            UnaryOp::Ctz => a.trailing_zeros(),
            UnaryOp::Cpop => a.count_ones(),
            UnaryOp::SextB => a as i8 as u32,
            UnaryOp::SextH => a as i16 as u32,
            UnaryOp::OrcB => u32::from_le_bytes(a.to_le_bytes().map(|b| if b == 0 { 0 } else { 0xff })),
            UnaryOp::Rev8 => a.swap_bytes(),
            UnaryOp::Brev8 => a.reverse_bits().swap_bytes(),
            UnaryOp::Zip => (0..16).fold(0, |z, i| {
                z | (a >> i & 1) << (2 * i) | (a >> (i + 16) & 1) << (2 * i + 1)
            }),
            UnaryOp::Unzip => (0..16).fold(0, |z, i| {
                z | (a >> (2 * i) & 1) << i | (a >> (2 * i + 1) & 1) << (i + 16)
            }),
        }
    }
}
