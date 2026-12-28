//! Single-precision floating point of the Cortex-M4F, computed with integers so that every host
//! gives the same bits. ARMv7-M A2.5 (the arithmetic) and A7.7 (the instructions).

use crate::decode::{Fp, FpArith, FpUnary};
use crate::exception::Trap;
use crate::system::FPSCR_BITS;
use crate::Cpu;
use silicon::core::Bus;
use std::cmp::Ordering;

const SIGN: u32 = 1 << 31;
const INFINITY: u32 = 0x7F80_0000;
const DEFAULT_NAN: u32 = 0x7FC0_0000;
const QUIET: u32 = 1 << 22;

// Exception flags of FPSCR, A2.5.3
const INVALID: u32 = 1;
const DIVISION_BY_ZERO: u32 = 1 << 1;
const OVERFLOW: u32 = 1 << 2;
const UNDERFLOW: u32 = 1 << 3;
const INEXACT: u32 = 1 << 4;
const INPUT_DENORMAL: u32 = 1 << 7;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rounding {
    Nearest,
    Up,
    Down,
    Zero,
}

/// frac * 2^exp. Zero is a `frac` of 0.
#[derive(Clone, Copy)]
struct Number {
    negative: bool,
    exp: i32,
    frac: u128,
}

#[derive(Clone, Copy)]
enum Value {
    /// Its bits, for the payload.
    Nan(u32),
    Infinity(bool),
    Number(Number),
}
use Value::*;

struct Format {
    fraction_bits: i32,
    smallest_exponent: i32,
    infinity: u32,
    sign: u32,
}

const SINGLE: Format = Format {
    fraction_bits: 23,
    smallest_exponent: -126,
    infinity: INFINITY,
    sign: SIGN,
};
const HALF: Format = Format {
    fraction_bits: 10,
    smallest_exponent: -14,
    infinity: 0x7C00,
    sign: 1 << 15,
};

/// Shifts right and rounds to a whole number. Says also whether something was lost.
fn round_off(frac: u128, shift: i32, negative: bool, rounding: Rounding) -> (u128, bool) {
    if shift <= 0 {
        return (frac << -shift, false);
    }
    let shift = shift.min(127);
    let whole = frac >> shift;
    let rest = frac & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    let up = match rounding {
        Rounding::Nearest => rest > half || rest == half && whole & 1 != 0,
        Rounding::Up => rest != 0 && !negative,
        Rounding::Down => rest != 0 && negative,
        Rounding::Zero => false,
    };
    (whole + up as u128, rest != 0)
}

/// The exact sum, except that bits far below the others melt into the lowest one. Rounding
/// cannot tell the difference.
fn sum(a: Number, b: Number) -> Number {
    if a.frac == 0 || b.frac == 0 {
        return if a.frac == 0 { b } else { a };
    }
    // Leading one at bit 120: room for a carry above and for many bits below.
    let align = |x: Number| {
        let up = x.frac.leading_zeros() as i32 - 7;
        Number {
            frac: x.frac << up,
            exp: x.exp - up,
            ..x
        }
    };
    let (a, b) = (align(a), align(b));
    let (large, small) = if a.exp >= b.exp { (a, b) } else { (b, a) };
    let distance = (large.exp - small.exp).min(127);
    let shifted = small.frac >> distance;
    let small_frac = shifted | (shifted << distance != small.frac) as u128;
    if a.negative == b.negative {
        Number {
            frac: large.frac + small_frac,
            ..large
        }
    } else if large.frac >= small_frac {
        Number {
            frac: large.frac - small_frac,
            ..large
        }
    } else {
        Number {
            frac: small_frac - large.frac,
            negative: !large.negative,
            ..large
        }
    }
}

/// One operation: the modes from FPSCR and the flags it raises.
struct Unit {
    alternative_half: bool,
    default_nan: bool,
    flush: bool,
    rounding: Rounding,
    raised: u32,
}

impl Unit {
    fn new(fpscr: u32) -> Unit {
        Unit {
            alternative_half: fpscr & 1 << 26 != 0,
            default_nan: fpscr & 1 << 25 != 0,
            flush: fpscr & 1 << 24 != 0,
            rounding: [Rounding::Nearest, Rounding::Up, Rounding::Down, Rounding::Zero][(fpscr >> 22 & 3) as usize],
            raised: 0,
        }
    }

    /// FPUnpack(), A2.5.4
    fn unpack(&mut self, bits: u32) -> Value {
        let negative = bits & SIGN != 0;
        let exponent = (bits >> 23 & 0xFF) as i32;
        let fraction = bits & 0x7F_FFFF;
        match exponent {
            0xFF if fraction != 0 => Nan(bits),
            0xFF => Infinity(negative),
            0 if fraction != 0 && self.flush => {
                self.raised |= INPUT_DENORMAL;
                Number(Number {
                    negative,
                    exp: 0,
                    frac: 0,
                })
            }
            0 => Number(Number {
                negative,
                exp: -149,
                frac: fraction as u128,
            }),
            _ => Number(Number {
                negative,
                exp: exponent - 150,
                frac: (fraction | 1 << 23) as u128,
            }),
        }
    }

    fn invalid(&mut self) -> u32 {
        self.raised |= INVALID;
        DEFAULT_NAN
    }

    /// FPProcessNaNs(): the first signalling one, else the first quiet one.
    fn pick_nan(&mut self, values: &[Value]) -> Option<u32> {
        let nans = || {
            values
                .iter()
                .filter_map(|value| if let Nan(bits) = value { Some(*bits) } else { None })
        };
        let signalling = nans().find(|bits| bits & QUIET == 0);
        if signalling.is_some() {
            self.raised |= INVALID;
        }
        let bits = signalling.or(nans().next())?;
        Some(if self.default_nan { DEFAULT_NAN } else { bits | QUIET })
    }

    /// FPRound(), A2.5.5
    fn round(&mut self, value: Number, format: &Format) -> u32 {
        let sign = if value.negative { format.sign } else { 0 };
        if value.frac == 0 {
            return sign;
        }
        let exponent = value.exp + 127 - value.frac.leading_zeros() as i32;
        // Judged before rounding: a result that rounds up to the smallest normal one is tiny too.
        let tiny = exponent < format.smallest_exponent;
        if tiny && self.flush && format.sign == SIGN {
            self.raised |= UNDERFLOW;
            return sign;
        }
        let exponent = exponent.max(format.smallest_exponent);
        let (whole, inexact) = round_off(
            value.frac,
            exponent - format.fraction_bits - value.exp,
            value.negative,
            self.rounding,
        );
        // The leading one of a normal number adds 1 to the exponent field, and so does a carry.
        let bits = (((exponent - format.smallest_exponent) as u64) << format.fraction_bits) + whole as u64;
        if format.sign != SIGN && self.alternative_half {
            if bits > 0x7FFF {
                self.raised |= INVALID;
                return sign | 0x7FFF;
            }
        } else if bits >= format.infinity as u64 {
            self.raised |= OVERFLOW | INEXACT;
            let to_infinity = match self.rounding {
                Rounding::Nearest => true,
                Rounding::Up => !value.negative,
                Rounding::Down => value.negative,
                Rounding::Zero => false,
            };
            return sign
                | if to_infinity {
                    format.infinity
                } else {
                    format.infinity - 1
                };
        }
        if inexact {
            self.raised |= INEXACT | if tiny { UNDERFLOW } else { 0 };
        }
        sign | bits as u32
    }

    /// Rounds a sum. An exact zero is positive unless both parts were negative zeros or the
    /// rounding goes down.
    fn finish_sum(&mut self, a: Number, b: Number) -> u32 {
        let mut result = sum(a, b);
        if result.frac == 0 {
            let same = a.frac == 0 && b.frac == 0 && a.negative == b.negative;
            result.negative = if same {
                a.negative
            } else {
                self.rounding == Rounding::Down
            };
        }
        self.round(result, &SINGLE)
    }

    fn add(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.unpack(a), self.unpack(b));
        if let Some(nan) = self.pick_nan(&[a, b]) {
            return nan;
        }
        match (a, b) {
            (Infinity(a), Infinity(b)) if a != b => self.invalid(),
            (Infinity(negative), _) | (_, Infinity(negative)) => infinity(negative),
            (Number(a), Number(b)) => self.finish_sum(a, b),
            _ => unreachable!("NaNs are gone"),
        }
    }

    fn multiply(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.unpack(a), self.unpack(b));
        if let Some(nan) = self.pick_nan(&[a, b]) {
            return nan;
        }
        match product(a, b) {
            Some(Number(value)) => self.round(value, &SINGLE),
            Some(Infinity(negative)) => infinity(negative),
            _ => self.invalid(),
        }
    }

    /// addend + a * b, rounded once.
    fn multiply_add(&mut self, addend: u32, a: u32, b: u32) -> u32 {
        let (addend, a, b) = (self.unpack(addend), self.unpack(a), self.unpack(b));
        let nan = self.pick_nan(&[addend, a, b]);
        let product = product(a, b);
        if let Some(nan) = nan {
            // Infinity times zero is invalid even next to a quiet NaN.
            let undefined = !matches!(a, Nan(_)) && !matches!(b, Nan(_)) && product.is_none();
            return if undefined && self.raised & INVALID == 0 {
                self.invalid()
            } else {
                nan
            };
        }
        match (addend, product) {
            (_, None) => self.invalid(),
            (Infinity(a), Some(Infinity(b))) if a != b => self.invalid(),
            (Infinity(negative), _) | (_, Some(Infinity(negative))) => infinity(negative),
            (Number(a), Some(Number(b))) => self.finish_sum(a, b),
            _ => unreachable!("NaNs are gone"),
        }
    }

    fn divide(&mut self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.unpack(a), self.unpack(b));
        if let Some(nan) = self.pick_nan(&[a, b]) {
            return nan;
        }
        match (a, b) {
            (Infinity(_), Infinity(_)) => self.invalid(),
            (Infinity(a), Number(b)) => infinity(a != b.negative),
            (Number(a), Infinity(b)) => infinity(a.negative != b) & SIGN,
            (Number(a), Number(b)) => {
                let negative = a.negative != b.negative;
                if b.frac == 0 {
                    if a.frac == 0 {
                        return self.invalid();
                    }
                    self.raised |= DIVISION_BY_ZERO;
                    return infinity(negative);
                }
                let (quotient, rest) = ((a.frac << 64) / b.frac, (a.frac << 64) % b.frac);
                let frac = quotient << 1 | (rest != 0) as u128;
                self.round(
                    Number {
                        negative,
                        exp: a.exp - b.exp - 65,
                        frac,
                    },
                    &SINGLE,
                )
            }
            _ => unreachable!("NaNs are gone"),
        }
    }

    fn square_root(&mut self, bits: u32) -> u32 {
        let value = self.unpack(bits);
        if let Some(nan) = self.pick_nan(&[value]) {
            return nan;
        }
        match value {
            Number(value) if value.frac == 0 => bits & SIGN,
            Infinity(false) => bits,
            Number(value) if !value.negative => {
                // An even exponent can be halved.
                let up = 64 + (value.exp & 1);
                let square = value.frac << up;
                let root = square.isqrt();
                let frac = root << 1 | (root * root != square) as u128;
                self.round(
                    Number {
                        negative: false,
                        exp: (value.exp - up) / 2 - 1,
                        frac,
                    },
                    &SINGLE,
                )
            }
            _ => self.invalid(),
        }
    }

    /// FPCompare(): N, Z, C, V in the upper four bits.
    fn compare(&mut self, a: u32, b: u32, signal: bool) -> u32 {
        let (a, b) = (self.unpack(a), self.unpack(b));
        if matches!(a, Nan(_)) || matches!(b, Nan(_)) {
            self.pick_nan(&[a, b]);
            if signal {
                self.raised |= INVALID;
            }
            return 0b0011 << 28;
        }
        let order = match (a, b) {
            (Infinity(a), Infinity(b)) => b.cmp(&a),
            (Infinity(negative), _) | (_, Infinity(negative)) => {
                let a_is_larger = negative == matches!(b, Infinity(_));
                if a_is_larger {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Number(a), Number(b)) => {
                let difference = sum(
                    a,
                    Number {
                        negative: !b.negative,
                        ..b
                    },
                );
                match (difference.frac, difference.negative) {
                    (0, _) => Ordering::Equal,
                    (_, true) => Ordering::Less,
                    _ => Ordering::Greater,
                }
            }
            _ => unreachable!("NaNs are gone"),
        };
        match order {
            Ordering::Equal => 0b0110 << 28,
            Ordering::Less => 0b1000 << 28,
            Ordering::Greater => 0b0010 << 28,
        }
    }

    /// FPToFixed(): what does not fit becomes the nearest number that does.
    fn single_to_fixed(&mut self, bits: u32, fraction: u8, signed: bool, size: u8, rounding: Rounding) -> u32 {
        let (low, high) = if signed {
            (-(1i128 << (size - 1)), (1i128 << (size - 1)) - 1)
        } else {
            (0, (1i128 << size) - 1)
        };
        let (value, inexact) = match self.unpack(bits) {
            Nan(_) => {
                self.raised |= INVALID;
                return 0;
            }
            Infinity(true) => (i128::MIN, false),
            Infinity(false) => (i128::MAX, false),
            Number(value) => {
                // Above 2^64 everything is too large; the limit keeps the shift in range.
                let exp = (value.exp + fraction as i32).min(64);
                let (whole, inexact) = round_off(value.frac, -exp, value.negative, rounding);
                (
                    if value.negative {
                        -(whole as i128)
                    } else {
                        whole as i128
                    },
                    inexact,
                )
            }
        };
        let limited = value.clamp(low, high);
        if limited != value {
            self.raised |= INVALID;
        } else if inexact {
            self.raised |= INEXACT;
        }
        limited as u32
    }

    fn fixed_to_single(&mut self, value: i64, fraction: u8) -> u32 {
        self.round(
            Number {
                negative: value < 0,
                exp: -(fraction as i32),
                frac: value.unsigned_abs() as u128,
            },
            &SINGLE,
        )
    }

    /// FPHalfToSingle()
    fn half_to_single(&mut self, half: u32) -> u32 {
        let negative = half & 1 << 15 != 0;
        let sign = (half & 1 << 15) << 16;
        let (exponent, fraction) = ((half >> 10 & 31) as i32, half & 0x3FF);
        if exponent == 31 && !self.alternative_half {
            if fraction == 0 {
                return sign | INFINITY;
            }
            return self
                .pick_nan(&[Nan(sign | INFINITY | fraction << 13)])
                .unwrap_or(DEFAULT_NAN);
        }
        let (exp, frac) = if exponent == 0 {
            (-24, fraction)
        } else {
            (exponent - 25, fraction | 1 << 10)
        };
        self.round(
            Number {
                negative,
                exp,
                frac: frac as u128,
            },
            &SINGLE,
        )
    }

    /// FPSingleToHalf(). The alternative format has neither infinity nor NaN.
    fn single_to_half(&mut self, bits: u32) -> u32 {
        let sign = bits >> 16 & 1 << 15;
        match self.unpack(bits) {
            Nan(_) if self.alternative_half => {
                self.raised |= INVALID;
                sign
            }
            Nan(bits) => {
                let nan = self.pick_nan(&[Nan(bits)]).unwrap_or(DEFAULT_NAN);
                nan >> 16 & 1 << 15 | HALF.infinity | nan >> 13 & 0x3FF
            }
            Infinity(_) if self.alternative_half => {
                self.raised |= INVALID;
                sign | 0x7FFF
            }
            Infinity(_) => sign | HALF.infinity,
            Number(value) => self.round(value, &HALF),
        }
    }
}

fn infinity(negative: bool) -> u32 {
    if negative {
        SIGN | INFINITY
    } else {
        INFINITY
    }
}

/// The exact product of two values that are not NaN; nothing for infinity times zero.
fn product(a: Value, b: Value) -> Option<Value> {
    match (a, b) {
        (Number(a), Number(b)) => Some(Number(Number {
            negative: a.negative != b.negative,
            exp: a.exp + b.exp,
            frac: a.frac * b.frac,
        })),
        (Infinity(a), Infinity(b)) => Some(Infinity(a != b)),
        (Infinity(infinite), Number(number)) | (Number(number), Infinity(infinite)) if number.frac != 0 => {
            Some(Infinity(infinite != number.negative))
        }
        _ => None,
    }
}

impl Cpu {
    pub(crate) fn floating_point(&mut self, bus: &mut impl Bus, op: Fp) -> Result<(), Trap> {
        let mut unit = Unit::new(self.fpscr);
        let s = |n: u8| n as usize;
        match op {
            Fp::Arith { op, d, n, m } => {
                self.s[s(d)] = self.arithmetic(&mut unit, op, self.s[s(d)], self.s[s(n)], self.s[s(m)]);
            }
            Fp::Unary { op, d, m } => {
                let value = self.s[s(m)];
                self.s[s(d)] = match op {
                    FpUnary::Move => value,
                    FpUnary::Abs => value & !SIGN,
                    FpUnary::Neg => value ^ SIGN,
                    FpUnary::Sqrt => {
                        self.cost = 14;
                        unit.square_root(value)
                    }
                };
            }
            Fp::Constant { d, bits } => self.s[s(d)] = bits,
            Fp::Compare { d, m, signal } => {
                let flags = unit.compare(self.s[s(d)], m.map_or(0, |m| self.s[s(m)]), signal);
                self.fpscr = self.fpscr & 0x0FFF_FFFF | flags;
            }
            Fp::ToInt { d, m, signed, truncate } => {
                let rounding = if truncate { Rounding::Zero } else { unit.rounding };
                self.s[s(d)] = unit.single_to_fixed(self.s[s(m)], 0, signed, 32, rounding);
            }
            Fp::FromInt { d, m, signed } => {
                let value = self.s[s(m)];
                self.s[s(d)] = unit.fixed_to_single(if signed { value as i32 as i64 } else { value as i64 }, 0);
            }
            Fp::ToFixed {
                d,
                signed,
                bits,
                fraction,
            } => {
                self.s[s(d)] = unit.single_to_fixed(self.s[s(d)], fraction, signed, bits, Rounding::Zero);
            }
            Fp::FromFixed {
                d,
                signed,
                bits,
                fraction,
            } => {
                let value = self.s[s(d)];
                let value = match (signed, bits) {
                    (true, 16) => value as i16 as i64,
                    (true, _) => value as i32 as i64,
                    (false, 16) => value as u16 as i64,
                    (false, _) => value as i64,
                };
                // Always to the nearest, A7.7.228.
                unit.rounding = Rounding::Nearest;
                self.s[s(d)] = unit.fixed_to_single(value, fraction);
            }
            Fp::FromHalf { d, m, top } => {
                self.s[s(d)] = unit.half_to_single(self.s[s(m)] >> if top { 16 } else { 0 } & 0xFFFF)
            }
            Fp::ToHalf { d, m, top } => {
                let half = unit.single_to_half(self.s[s(m)]);
                let old = self.s[s(d)];
                self.s[s(d)] = if top {
                    old & 0xFFFF | half << 16
                } else {
                    old & 0xFFFF_0000 | half
                };
            }
            Fp::ToCore { t, n } => self.r[s(t)] = self.s[s(n)],
            Fp::FromCore { t, n } => self.s[s(n)] = self.r[s(t)],
            Fp::PairToCore { t, t2, m } => {
                self.r[s(t)] = self.s[s(m)];
                self.r[s(t2)] = self.s[s(m) + 1];
                self.cost = 2;
            }
            Fp::PairFromCore { t, t2, m } => {
                self.s[s(m)] = self.r[s(t)];
                self.s[s(m) + 1] = self.r[s(t2)];
                self.cost = 2;
            }
            Fp::ReadStatus { t: 15 } => {
                self.flags.n = self.fpscr & 1 << 31 != 0;
                self.flags.z = self.fpscr & 1 << 30 != 0;
                self.flags.c = self.fpscr & 1 << 29 != 0;
                self.flags.v = self.fpscr & 1 << 28 != 0;
            }
            Fp::ReadStatus { t } => self.r[s(t)] = self.fpscr,
            Fp::WriteStatus { t } => self.fpscr = self.r[s(t)] & FPSCR_BITS,
            Fp::Load { d, count, n, offset } => {
                let base = if n == 15 { self.r[15] & !3 } else { self.reg(n) };
                self.load_singles(bus, base.wrapping_add_signed(offset), d, count)?;
            }
            Fp::Store { d, count, n, offset } => {
                let base = if n == 15 { self.r[15] & !3 } else { self.reg(n) };
                self.store_singles(bus, base.wrapping_add_signed(offset), d, count)?;
            }
            Fp::LoadMany {
                d,
                count,
                n,
                write_back,
                down,
            } => {
                let (start, end) = self.span(n, count, down);
                self.load_singles(bus, start, d, count)?;
                if write_back {
                    self.r[s(n)] = end;
                }
            }
            Fp::StoreMany {
                d,
                count,
                n,
                write_back,
                down,
            } => {
                let (start, end) = self.span(n, count, down);
                self.store_singles(bus, start, d, count)?;
                if write_back {
                    self.r[s(n)] = end;
                }
            }
        }
        self.fpscr |= unit.raised;
        Ok(())
    }

    fn arithmetic(&mut self, unit: &mut Unit, op: FpArith, d: u32, n: u32, m: u32) -> u32 {
        self.cost = match op {
            FpArith::Div => 14,
            FpArith::Add | FpArith::Sub | FpArith::Mul | FpArith::Nmul => 1,
            _ => 3,
        };
        match op {
            FpArith::Add => unit.add(n, m),
            // Not n plus the negated m: that would change the sign of a NaN.
            FpArith::Sub => {
                let m = if m & !SIGN > INFINITY { m } else { m ^ SIGN };
                unit.add(n, m)
            }
            FpArith::Mul => unit.multiply(n, m),
            FpArith::Nmul => unit.multiply(n, m) ^ SIGN,
            FpArith::Div => unit.divide(n, m),
            // These round the product and then the sum.
            FpArith::Mla => {
                let product = unit.multiply(n, m);
                unit.add(d, product)
            }
            FpArith::Mls => {
                let product = unit.multiply(n, m);
                unit.add(d, product ^ SIGN)
            }
            FpArith::Nmla => {
                let product = unit.multiply(n, m);
                unit.add(d ^ SIGN, product ^ SIGN)
            }
            FpArith::Nmls => {
                let product = unit.multiply(n, m);
                unit.add(d ^ SIGN, product)
            }
            // These only the sum.
            FpArith::Fma => unit.multiply_add(d, n, m),
            FpArith::Fms => unit.multiply_add(d, n ^ SIGN, m),
            FpArith::Fnma => unit.multiply_add(d ^ SIGN, n ^ SIGN, m),
            FpArith::Fnms => unit.multiply_add(d ^ SIGN, n, m),
        }
    }

    /// Lowest address of a block, and what the base becomes with write-back.
    fn span(&self, n: u8, count: u8, down: bool) -> (u32, u32) {
        let base = self.reg(n);
        let size = 4 * count as u32;
        if down {
            (base.wrapping_sub(size), base.wrapping_sub(size))
        } else {
            (base, base.wrapping_add(size))
        }
    }

    fn load_singles(&mut self, bus: &mut impl Bus, addr: u32, d: u8, count: u8) -> Result<(), Trap> {
        self.check_aligned(addr, 4)?;
        for i in 0..count {
            self.s[(d + i) as usize] = self.load(bus, addr.wrapping_add(4 * i as u32), 4)?;
        }
        self.cost += count as u32;
        Ok(())
    }

    fn store_singles(&mut self, bus: &mut impl Bus, addr: u32, d: u8, count: u8) -> Result<(), Trap> {
        self.check_aligned(addr, 4)?;
        for i in 0..count {
            self.store(bus, addr.wrapping_add(4 * i as u32), 4, self.s[(d + i) as usize])?;
        }
        self.cost += count as u32;
        Ok(())
    }
}
