//! Single-precision arithmetic with the core's NaN rules and rounding modes.
//! Host arithmetic does the work; results the host would treat differently
//! (NaN operands, directed rounding) are handled here.

use crate::decode::{FloatCompare, Rounding};

/// The NaN that an invalid operation gives.
const NAN: u32 = 0x7fc0_0000;

fn is_nan(a: u32) -> bool {
    a & 0x7fff_ffff > 0x7f80_0000
}
fn f(a: u32) -> f32 {
    f32::from_bits(a)
}

/// The next value away from zero (`up` = larger magnitude) or towards it.
fn step(v: u32, away: bool) -> u32 {
    if away {
        v + 1
    } else {
        v - 1
    }
}

/// Round the exact value `s + e` (`e` smaller than half a unit of `s`) to f32.
fn round(s: f64, e: f64, mode: Rounding) -> u32 {
    // Round to odd first: keeps the discarded part visible to the second,
    // narrower rounding, which is then exact in every mode.
    let mut s = s;
    if e != 0.0 && s.to_bits() & 1 == 0 {
        let b = s.to_bits();
        s = f64::from_bits(if (e > 0.0) == (s > 0.0) { b + 1 } else { b - 1 });
    }
    let r = s as f32;
    let (wide, bits) = (r as f64, r.to_bits());
    if mode == Rounding::Nearest || wide == s || s.is_infinite() {
        return bits;
    }
    let neg = s < 0.0;
    // Whether the nearest value lies further from zero than the exact one.
    let over = wide.abs() > s.abs();
    let want_away = match mode {
        Rounding::Zero => false,
        Rounding::Up => !neg,
        _ => neg,
    };
    match (over, want_away) {
        (true, false) => step(bits, false),
        (false, true) => step(bits & 0x7fff_ffff, true) | (neg as u32) << 31,
        _ => bits,
    }
}

fn sum(a: f64, b: f64, mode: Rounding) -> u32 {
    let s = a + b;
    if s == 0.0 {
        // Exact zero from opposite signs is -0 only when rounding down.
        let neg = if a == 0.0 && b == 0.0 && a.is_sign_negative() == b.is_sign_negative() {
            a.is_sign_negative()
        } else {
            mode == Rounding::Down
        };
        return (neg as u32) << 31;
    }
    if !s.is_finite() {
        return if s.is_nan() { NAN } else { (s as f32).to_bits() };
    }
    let t = s - a;
    let e = (a - (s - t)) + (b - t);
    round(s, e, mode)
}

pub(crate) fn add(a: u32, b: u32, mode: Rounding) -> u32 {
    let r = f(a) + f(b);
    if r.is_nan() || mode != Rounding::Nearest {
        return add_slow(a, b, mode);
    }
    r.to_bits()
}
pub(crate) fn sub(a: u32, b: u32, mode: Rounding) -> u32 {
    let r = f(a) - f(b);
    if r.is_nan() || mode != Rounding::Nearest {
        return if is_nan(b) && !is_nan(a) {
            b
        } else {
            add_slow(a, b ^ 0x8000_0000, mode)
        };
    }
    r.to_bits()
}
pub(crate) fn multiply(a: u32, b: u32, mode: Rounding) -> u32 {
    let r = f(a) * f(b);
    if r.is_nan() || mode != Rounding::Nearest {
        if let Some(n) = pick(a, b) {
            return n;
        }
        if r.is_nan() {
            return NAN;
        }
        let p = f(a) as f64 * f(b) as f64;
        return if p == 0.0 || p.is_infinite() {
            r.to_bits()
        } else {
            round(p, 0.0, mode)
        };
    }
    r.to_bits()
}

/// First NaN operand, as it is.
fn pick(a: u32, b: u32) -> Option<u32> {
    if is_nan(a) {
        Some(a)
    } else if is_nan(b) {
        Some(b)
    } else {
        None
    }
}

#[cold]
fn add_slow(a: u32, b: u32, mode: Rounding) -> u32 {
    pick(a, b).unwrap_or_else(|| sum(f(a) as f64, f(b) as f64, mode))
}

/// c + a * b, or c - a * b, rounded once.
pub(crate) fn multiply_add(c: u32, a: u32, b: u32, sub: bool, mode: Rounding) -> u32 {
    if is_nan(a) || is_nan(b) || is_nan(c) {
        // Operand order of the multiplier: a, b, then the addend.
        return if is_nan(a) {
            a
        } else if is_nan(b) {
            b
        } else {
            c
        };
    }
    let p = f(a) as f64 * f(b) as f64;
    if p.is_nan() {
        return NAN;
    }
    sum(if sub { -p } else { p }, f(c) as f64, mode)
}

/// Fixed-point conversion: `a * 2^scale` rounded and saturated.
pub(crate) fn to_integer(a: u32, scale: u8, mode: Rounding, unsigned: bool) -> u32 {
    if is_nan(a) {
        return if unsigned { !0 } else { 0x7fff_ffff };
    }
    let v = f(a) as f64 * (1u64 << scale) as f64;
    let v = match mode {
        Rounding::Nearest => v.round_ties_even(),
        Rounding::Zero => v.trunc(),
        Rounding::Up => v.ceil(),
        _ => v.floor(),
    };
    if unsigned {
        // Negative values convert like signed ones.
        if v < 0.0 {
            v as i32 as u32
        } else {
            v as u32
        }
    } else {
        v as i32 as u32
    }
}

pub(crate) fn from_integer(a: u32, scale: u8, unsigned: bool, mode: Rounding) -> u32 {
    let v = if unsigned { a as f64 } else { a as i32 as f64 };
    if v == 0.0 {
        return 0;
    }
    round(v / (1u64 << scale) as f64, 0.0, mode)
}

/// The table of CONST.S; the manual leaves the numbers from 4 open.
pub(crate) fn constant(index: u8) -> u32 {
    [0.0f32, 1.0, 2.0, 0.5]
        .get(index as usize)
        .map_or(0, |value| value.to_bits())
}

pub(crate) fn compare(op: FloatCompare, a: u32, b: u32) -> bool {
    let (x, y) = (f(a), f(b));
    let unordered = x.is_nan() || y.is_nan();
    match op {
        FloatCompare::Unordered => unordered,
        FloatCompare::Equal => x == y,
        FloatCompare::UnorderedEqual => unordered || x == y,
        FloatCompare::Less => x < y,
        FloatCompare::UnorderedLess => unordered || x < y,
        FloatCompare::LessEqual => x <= y,
        FloatCompare::UnorderedLessEqual => unordered || x <= y,
    }
}

// Division and square root.
//
// The compiler expands `/`, `sqrtf` and their approximations into sequences
// of the instructions below. The estimates here are accurate to 8 bits like
// the hardware's tables, so sequences that refine them converge as on the
// chip. MKDADJ and MKSADJ hand the exactly rounded result to ADDEXPM instead
// of a pair of exponent adjustments; the final value is the same, the
// intermediate register contents are not.

/// Significand scaled into [1, 4) keeping the parity of the exponent, negated.
pub(crate) fn nexp01(a: u32) -> u32 {
    let (m, e) = split(a);
    if m == 0.0 {
        return (a & 0x8000_0000) ^ 0x8000_0000;
    }
    ((if e & 1 != 0 { m * 2.0 } else { m }).to_bits() | a & 0x8000_0000) ^ 0x8000_0000
}

/// |a| = m * 2^e with m in [1, 2); (0, 0) for zero and non-finite values.
fn split(a: u32) -> (f32, i32) {
    let v = f(a & 0x7fff_ffff);
    if v == 0.0 || !v.is_finite() {
        return (0.0, 0);
    }
    let (v, adj) = if v < f32::MIN_POSITIVE {
        (v * 8_388_608.0, 23)
    } else {
        (v, 0)
    };
    let b = v.to_bits();
    (f(b & 0x007f_ffff | 0x3f80_0000), (b >> 23) as i32 - 127 - adj)
}

/// Keep the hidden bit and 7 more.
fn coarse(v: f64) -> f32 {
    let b = (v as f32).to_bits();
    f(b.wrapping_add(1 << 15) & 0xffff_0000)
}

pub(crate) fn recip0(a: u32) -> u32 {
    let v = f(a);
    if is_nan(a) {
        return a;
    }
    if v == 0.0 || v.is_infinite() {
        return (1.0 / v).to_bits();
    }
    let r = 1.0 / v as f64;
    if r.abs() > f32::MAX as f64 {
        (r as f32).to_bits()
    } else {
        coarse(r).to_bits()
    }
}

pub(crate) fn rsqrt0(a: u32) -> u32 {
    let v = f(a);
    if is_nan(a) {
        return a;
    }
    if v == 0.0 {
        return f32::INFINITY.copysign(v).to_bits();
    }
    if v < 0.0 {
        return NAN;
    }
    coarse(1.0 / (v as f64).sqrt()).to_bits()
}

/// Estimate of the reciprocal of `-nexp01(a)`.
pub(crate) fn div0(a: u32) -> u32 {
    recip0(nexp01(a) ^ 0x8000_0000)
}

/// Estimate of the reciprocal square root of `|nexp01(a)|`.
pub(crate) fn sqrt0(a: u32) -> u32 {
    rsqrt0(nexp01(a) & 0x7fff_ffff)
}

/// The quotient itself (see above): `num / den`.
pub(crate) fn mkdadj(den: u32, num: u32, mode: Rounding) -> u32 {
    if let Some(n) = pick(num, den) {
        return n;
    }
    let r = f(num) / f(den);
    if r.is_nan() {
        return NAN;
    }
    if mode == Rounding::Nearest
        || r == 0.0 && f(num) == 0.0
        || f(den) == 0.0
        || f(num).is_infinite()
        || f(den).is_infinite()
    {
        return r.to_bits();
    }
    let (n, d) = (f(num) as f64, f(den) as f64);
    let q = n / d;
    round(q, (-q).mul_add(d, n) / d, mode)
}

pub(crate) fn mksadj(a: u32, mode: Rounding) -> u32 {
    if is_nan(a) {
        return a;
    }
    let v = f(a) as f64;
    if v < 0.0 {
        return NAN;
    }
    if v == 0.0 || v.is_infinite() {
        return a;
    }
    let q = v.sqrt();
    round(q, (-q).mul_add(q, v) / (2.0 * q), mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directed_rounding_brackets_the_exact_result() {
        let mut x = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u32
        };
        for _ in 0..200_000 {
            let (a, b, c) = (next(), next(), next());
            if [a, b, c].iter().any(|v| !f(*v).is_finite()) {
                continue;
            }
            let near = f(a).mul_add(f(b), f(c));
            assert_eq!(
                multiply_add(c, a, b, false, Rounding::Nearest),
                near.to_bits(),
                "{a:#x} {b:#x} {c:#x}"
            );
            let (lo, hi) = (
                f(multiply_add(c, a, b, false, Rounding::Down)),
                f(multiply_add(c, a, b, false, Rounding::Up)),
            );
            assert!(lo <= hi && (near == lo || near == hi));
            assert!(lo == hi || lo.next_up() == hi, "{a:#x} {b:#x} {c:#x}: {lo:e} {hi:e}");
            let z = f(multiply_add(c, a, b, false, Rounding::Zero));
            assert_eq!(z, if z > 0.0 || lo >= 0.0 { lo } else { hi });
            let (dl, dh) = (f(mkdadj(b, a, Rounding::Down)), f(mkdadj(b, a, Rounding::Up)));
            let q = f(a) / f(b);
            assert!(
                f(b) == 0.0 || dl <= q && q <= dh && (dl == dh || dl.next_up() == dh),
                "{a:#x} / {b:#x}: {dl:e} {q:e} {dh:e}"
            );
            assert_eq!(sub(a, b, Rounding::Nearest), (f(a) - f(b)).to_bits());
        }
    }

    #[test]
    fn estimates_are_good_to_eight_bits() {
        for i in 0..4096u32 {
            let a = (0x3f80_0000 + i * 4099) & 0x7f7f_ffff;
            assert!((f(recip0(a)) as f64 * f(a) as f64 - 1.0).abs() < 1.0 / 200.0);
            assert!((f(rsqrt0(a)) as f64 * (f(a) as f64).sqrt() - 1.0).abs() < 1.0 / 200.0);
        }
    }
}
