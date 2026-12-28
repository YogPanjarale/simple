//! Integer arithmetic without a processor around it.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alu {
    And,
    Bic,
    Orr,
    Orn,
    Eor,
    Mov,
    Mvn,
    Add,
    Adc,
    Sub,
    Sbc,
    Rsb,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shift {
    Lsl,
    Lsr,
    Asr,
    Ror,
    /// Rotate right by one through the carry.
    Rrx,
}

/// AddWithCarry() of the ARMv7-M manual, A2.2.1: result, carry, overflow.
pub fn add_with_carry(a: u32, b: u32, carry: bool) -> (u32, bool, bool) {
    let wide = a as u64 + b as u64 + carry as u64;
    let result = wide as u32;
    (result, wide >> 32 != 0, (a ^ result) & (b ^ result) & 1 << 31 != 0)
}

/// Shift_C() of the ARMv7-M manual, A7.4.2: result and carry. Amounts up to 255 occur, because
/// a shift by a register uses its lowest byte.
pub fn shift(value: u32, kind: Shift, amount: u32, carry: bool) -> (u32, bool) {
    if kind == Shift::Rrx {
        return (value >> 1 | (carry as u32) << 31, value & 1 != 0);
    }
    if amount == 0 {
        return (value, carry);
    }
    let bit = |n: u32| value >> n & 1 != 0;
    match kind {
        Shift::Lsl if amount < 32 => (value << amount, bit(32 - amount)),
        Shift::Lsl => (0, amount == 32 && bit(0)),
        Shift::Lsr if amount < 32 => (value >> amount, bit(amount - 1)),
        Shift::Lsr => (0, amount == 32 && bit(31)),
        Shift::Asr if amount < 32 => ((value as i32 >> amount) as u32, bit(amount - 1)),
        Shift::Asr => ((value as i32 >> 31) as u32, bit(31)),
        _ => {
            let result = value.rotate_right(amount & 31);
            (result, result >> 31 != 0)
        }
    }
}

/// SignedSatQ() and UnsignedSatQ(), A2.2.1: the value and whether it had to be limited.
pub fn saturate(value: i64, signed: bool, bits: u32) -> (u32, bool) {
    let (low, high) = if signed {
        (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1)
    } else {
        (0, (1i64 << bits) - 1)
    };
    let limited = value.clamp(low, high);
    (limited as u32, limited != value)
}
