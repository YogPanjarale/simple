//! The RSA engine: multiplication, and multiplication and powers modulo a number, of up to 3072
//! bits. It works on whole numbers, so the Montgomery constants that software puts beside the
//! operands play no part here. The manuals give no cycle count; the speed meets the limits in
//! ESP-IDF's `idf_performance_target.h`.

use crate::regs::*;
use crate::sys::{periods, Source, Sys};
use silicon::time::Ps;

/// The product of two numbers of 32-bit digits, the lowest first.
pub(crate) fn multiply(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut product = vec![0; a.len() + b.len()];
    for (i, x) in a.iter().enumerate() {
        let mut carry = 0;
        for (j, y) in b.iter().enumerate() {
            let sum = *x as u64 * *y as u64 + product[i + j] as u64 + carry;
            product[i + j] = sum as u32;
            carry = sum >> 32;
        }
        product[i + b.len()] = carry as u32;
    }
    product
}

/// `number` times 2^`shift`, one digit longer.
fn shifted(number: &[u32], shift: u32) -> Vec<u32> {
    let mut carry = 0;
    let mut out: Vec<u32> = (number.iter())
        .map(|digit| {
            let value = (*digit as u64) << shift | carry;
            carry = value >> 32;
            value as u32
        })
        .collect();
    out.push(carry as u32);
    out
}

/// The remainder of a division, 0 for a division by 0. Knuth, The Art of Computer Programming,
/// volume 2, algorithm D.
fn remainder(number: &[u32], modulus: &[u32]) -> Vec<u32> {
    let mut out = vec![0; modulus.len()];
    let Some(top) = modulus.iter().rposition(|digit| *digit != 0) else {
        return out;
    };
    if top == 0 {
        let divisor = modulus[0] as u64;
        let rest = number
            .iter()
            .rev()
            .fold(0, |rest, digit| (rest << 32 | *digit as u64) % divisor);
        out[0] = rest as u32;
        return out;
    }
    let length = top + 1;
    let shift = modulus[top].leading_zeros();
    let divisor = shifted(&modulus[..length], shift);
    let mut rest = shifted(number, shift);
    let (first, second) = (divisor[top] as u64, divisor[top - 1] as u64);
    for j in (0..rest.len().saturating_sub(length)).rev() {
        let head = (rest[j + length] as u64) << 32 | rest[j + top] as u64;
        let (mut quotient, mut left) = (head / first, head % first);
        while quotient >> 32 != 0 || quotient * second > (left << 32 | rest[j + top - 1] as u64) {
            quotient -= 1;
            left += first;
            if left >> 32 != 0 {
                break;
            }
        }
        let (mut borrow, mut carry) = (0, 0);
        for i in 0..=length {
            let digit = if i < length { divisor[i] } else { 0 };
            let product = quotient * digit as u64 + carry;
            carry = product >> 32;
            let difference = rest[i + j] as i64 - borrow - (product as u32) as i64;
            rest[i + j] = difference as u32;
            borrow = (difference < 0) as i64;
        }
        if borrow != 0 {
            // The estimate was one too high.
            let mut carry = 0;
            for i in 0..=length {
                let digit = if i < length { divisor[i] } else { 0 };
                let sum = rest[i + j] as u64 + digit as u64 + carry;
                rest[i + j] = sum as u32;
                carry = sum >> 32;
            }
        }
    }
    for i in 0..length {
        let pair = (rest[i + 1] as u64) << 32 | rest[i] as u64;
        out[i] = (pair >> shift) as u32;
    }
    out
}

fn multiply_modulo(a: &[u32], b: &[u32], modulus: &[u32]) -> Vec<u32> {
    remainder(&multiply(a, b), modulus)
}

// The headers of the two chips name the registers differently.
const MODULUS: usize = 0;
const RESULT: usize = 0x200;
const Y: usize = 0x400;
const X: usize = 0x600;
const MEMORY: u32 = 0x800;
const M_PRIME: u32 = 0x800;
const LENGTH: u32 = 0x804;
/// The memory has been cleared after power-up.
const CLEAN: u32 = 0x808;
const START_POWER: u32 = 0x80c;
const START_MULTIPLY_MODULO: u32 = 0x810;
const START_MULTIPLY: u32 = 0x814;
const IDLE: u32 = 0x818;
const CLEAR_INTERRUPT: u32 = 0x81c;
const CONSTANT_TIME: u32 = 0x820;
const SEARCH_ENABLE: u32 = 0x824;
const SEARCH_POSITION: u32 = 0x828;
const INTERRUPT_ENABLE: u32 = 0x82c;

pub struct Rsa {
    irq: u8,
    memory: Vec<u32>,
    m_prime: u32,
    /// Digits of the operands, less one.
    length: u32,
    constant_time: bool,
    search: bool,
    position: u32,
    enabled: bool,
    raw: bool,
    busy: Ps,
}

impl Rsa {
    pub fn new(s: &Sys) -> Rsa {
        Rsa {
            irq: s.each(
                c3::ETS_RSA_INTR_SOURCE,
                c6::ETS_RSA_INTR_SOURCE,
                s3::ETS_RSA_INTR_SOURCE,
            ),
            memory: vec![0; MEMORY as usize / 4],
            m_prime: 0,
            length: 0,
            constant_time: true,
            search: false,
            position: 0,
            enabled: true,
            raw: false,
            busy: 0,
        }
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = Rsa::new(s);
        s.cancel(Source::Rsa);
        s.set_irq(self.irq, false);
    }

    fn digits(&self) -> usize {
        self.length as usize + 1
    }

    fn operand(&self, at: usize, digits: usize) -> &[u32] {
        &self.memory[at / 4..][..digits]
    }

    /// X to the power of Y modulo M, and the number of multiplications.
    fn power(&self) -> (Vec<u32>, usize) {
        let digits = self.digits();
        let [modulus, x, y] = [MODULUS, X, Y].map(|at| self.operand(at, digits));
        let bit = |index: usize| y[index / 32] >> (index % 32) & 1 != 0;
        // The engine walks the exponent from the given position or from its top bit.
        let length = match self.search {
            true => (self.position as usize + 1).min(32 * digits),
            false => 32 * digits,
        };
        let mut one = vec![0; digits];
        one[0] = 1;
        let mut result = remainder(&one, modulus);
        let mut ones = 0;
        // Leading zeros only square a one.
        let top = (0..length).rev().find(|&index| bit(index)).map_or(0, |top| top + 1);
        for index in (0..top).rev() {
            result = multiply_modulo(&result, &result, modulus);
            if bit(index) {
                result = multiply_modulo(&result, x, modulus);
                ones += 1;
            }
        }
        // For a constant time it multiplies for nothing at every zero.
        (result, length + if self.constant_time { length } else { ones })
    }

    fn start(&mut self, s: &mut Sys, command: u32) {
        let digits = self.digits();
        let (result, multiplications) = match command {
            START_POWER => self.power(),
            START_MULTIPLY_MODULO => {
                let [modulus, x, y] = [MODULUS, X, Y].map(|at| self.operand(at, digits));
                (multiply_modulo(x, y, modulus), 2)
            }
            _ => {
                // The length is that of the product. Y stands in the upper half of the result.
                let half = digits / 2;
                let y = self.operand(RESULT + 4 * half, half);
                (multiply(self.operand(X, half), y), 1)
            }
        };
        self.memory[RESULT / 4..][..result.len()].copy_from_slice(&result);
        let clocks = 43 * (digits * digits) as u64 / 10 + 20;
        self.busy = s.now + periods(multiplications as u64 * clocks, s.hz.crypto);
        s.at(Source::Rsa, self.busy);
    }

    pub fn fire(&mut self, s: &mut Sys) {
        self.raw = true;
        self.irq(s);
    }

    fn irq(&self, s: &mut Sys) {
        s.set_irq(self.irq, self.raw && self.enabled);
    }

    pub fn read(&self, s: &Sys, offset: u32) -> u32 {
        match offset {
            0..MEMORY => self.memory[offset as usize / 4],
            M_PRIME => self.m_prime,
            LENGTH => self.length,
            CLEAN => 1,
            IDLE => (s.now >= self.busy) as u32,
            CONSTANT_TIME => self.constant_time as u32,
            SEARCH_ENABLE => self.search as u32,
            SEARCH_POSITION => self.position,
            INTERRUPT_ENABLE => self.enabled as u32,
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &mut Sys, offset: u32, value: u32) {
        match offset {
            0..MEMORY => self.memory[offset as usize / 4] = value,
            M_PRIME => self.m_prime = value,
            LENGTH => self.length = value & 0x7f,
            START_POWER | START_MULTIPLY_MODULO | START_MULTIPLY => self.start(s, offset),
            CLEAR_INTERRUPT => {
                self.raw = false;
                self.irq(s);
            }
            CONSTANT_TIME => self.constant_time = value & 1 != 0,
            SEARCH_ENABLE => self.search = value & 1 != 0,
            SEARCH_POSITION => self.position = value & 0xfff,
            INTERRUPT_ENABLE => {
                self.enabled = value & 1 != 0;
                self.irq(s);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn products_and_remainders_agree_with_the_compiler() {
        let mut noise = crate::misc::Rng::new();
        let value = |digits: &[u32]| digits.iter().rev().fold(0u128, |v, digit| v << 32 | *digit as u128);
        for round in 0..3000 {
            // Digits of all ones and zeros bring out the rare corrections of the division.
            let mut digit = || match noise.next() % 4 {
                0 => u32::MAX,
                1 => 0,
                _ => noise.next(),
            };
            let (a, b) = ([digit(), digit()], [digit(), digit()]);
            let modulus = [digit(), digit() >> (round % 32), digit()];
            let modulus = &modulus[..2 + round % 2];
            if value(modulus) != 0 {
                let result = multiply_modulo(&a, &b, modulus);
                assert_eq!(
                    value(&result),
                    value(&a) * value(&b) % value(modulus),
                    "{a:x?} {b:x?} {modulus:x?}"
                );
            }
        }
    }
}
