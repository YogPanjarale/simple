//! What each instruction does. ARMv7-M A7.7, ARMv6-M A6.7.

use crate::alu::{add_with_carry, saturate, shift, Alu, Shift};
use crate::decode::{Address, Dsp, Lanes, Op, Parallel, Size, NOWHERE};
use crate::exception::Trap;
use crate::system::{DIVBYZERO, FPCA, NOCP, NPRIV, SPSEL, UNDEFINSTR};
use crate::{Arch, Cpu, Sleep};
use silicon::core::Bus;

/// Lower or upper half of a register as a signed number.
fn half(value: u32, top: bool) -> i64 {
    (if top { value >> 16 } else { value }) as i16 as i64
}

impl Cpu {
    pub(crate) fn execute(&mut self, bus: &mut impl Bus, op: Op) -> Result<(), Trap> {
        match op {
            Op::AluImm {
                op,
                d,
                n,
                imm,
                carry,
                flags,
            } => {
                let carry = carry.unwrap_or(self.flags.c);
                self.alu(op, d, self.reg(n), imm, carry, flags);
            }
            Op::AluReg {
                op,
                d,
                n,
                m,
                shift: kind,
                amount,
                flags,
            } => {
                let (b, carry) = shift(self.reg(m), kind, amount as u32, self.flags.c);
                self.alu(op, d, self.reg(n), b, carry, flags);
            }
            Op::ShiftReg {
                shift: kind,
                d,
                n,
                m,
                flags,
            } => {
                let (result, carry) = shift(self.reg(n), kind, self.reg(m) & 0xFF, self.flags.c);
                self.alu(Alu::Mov, d, 0, result, carry, flags);
            }
            Op::AddPc { d, offset } => self.r[d as usize] = (self.r[15] & !3).wrapping_add_signed(offset),
            Op::MoveTop { d, imm } => self.r[d as usize] = self.reg(d) & 0xFFFF | (imm as u32) << 16,
            Op::Extract {
                signed,
                d,
                n,
                low,
                width,
            } => {
                let up = self.reg(n) << (32 - low - width);
                let down = 32 - width;
                self.r[d as usize] = if signed { (up as i32 >> down) as u32 } else { up >> down };
            }
            Op::Insert { d, n, low, width } => {
                let mask = (!0 >> (32 - width)) << low;
                let value = if n == 15 { 0 } else { self.reg(n) };
                self.r[d as usize] = self.reg(d) & !mask | value << low & mask;
            }
            Op::Extend {
                signed,
                size,
                d,
                n,
                m,
                rotate,
            } => {
                let value = self.reg(m).rotate_right(rotate as u32);
                let value = extend(value, size, signed);
                self.r[d as usize] = if n == 15 {
                    value
                } else {
                    self.reg(n).wrapping_add(value)
                };
            }
            Op::ExtendTwo {
                signed,
                d,
                n,
                m,
                rotate,
            } => {
                let value = self.reg(m).rotate_right(rotate as u32);
                let base = if n == 15 { 0 } else { self.reg(n) };
                let lane = |at: u32| (base >> at).wrapping_add(extend(value >> at, Size::Byte, signed)) & 0xFFFF;
                self.r[d as usize] = lane(0) | lane(16) << 16;
            }
            Op::Reverse { d, m } => self.r[d as usize] = self.reg(m).swap_bytes(),
            Op::ReverseHalves { d, m } => self.r[d as usize] = self.reg(m).swap_bytes().rotate_right(16),
            Op::ReverseSigned { d, m } => self.r[d as usize] = (self.reg(m) as u16).swap_bytes() as i16 as u32,
            Op::ReverseBits { d, m } => self.r[d as usize] = self.reg(m).reverse_bits(),
            Op::LeadingZeros { d, m } => self.r[d as usize] = self.reg(m).leading_zeros(),
            Op::Mul { d, n, m, flags } => {
                let result = self.reg(n).wrapping_mul(self.reg(m));
                self.r[d as usize] = result;
                self.cost = self.config.timing.mul;
                if flags {
                    self.flags.n = result >> 31 != 0;
                    self.flags.z = result == 0;
                }
            }
            Op::MulAdd { d, n, m, a } => {
                self.r[d as usize] = self.reg(a).wrapping_add(self.reg(n).wrapping_mul(self.reg(m)));
                self.cost = self.config.timing.mla;
            }
            Op::MulSub { d, n, m, a } => {
                self.r[d as usize] = self.reg(a).wrapping_sub(self.reg(n).wrapping_mul(self.reg(m)));
                self.cost = self.config.timing.mla;
            }
            Op::LongMul {
                signed,
                add,
                low,
                high,
                n,
                m,
            } => {
                let (n, m) = (self.reg(n), self.reg(m));
                let product = if signed {
                    (n as i32 as i64 * m as i32 as i64) as u64
                } else {
                    n as u64 * m as u64
                };
                let before = if add { self.pair(low, high) } else { 0 };
                self.set_pair(low, high, product.wrapping_add(before));
                self.cost = if add {
                    self.config.timing.long_mla
                } else {
                    self.config.timing.long_mul
                };
            }
            Op::Divide { signed, d, n, m } => return self.divide(signed, d, n, m),
            Op::Saturate {
                signed,
                d,
                n,
                bits,
                shift: kind,
                amount,
            } => {
                let (value, _) = shift(self.reg(n), kind, amount as u32, false);
                self.r[d as usize] = self.saturate(value as i32 as i64, signed, bits);
            }
            Op::SaturateTwo { signed, d, n, bits } => {
                let value = self.reg(n);
                let low = self.saturate(half(value, false), signed, bits);
                let high = self.saturate(half(value, true), signed, bits);
                self.r[d as usize] = low & 0xFFFF | high << 16;
            }
            Op::Pack {
                d,
                n,
                m,
                top_first,
                amount,
            } => {
                let kind = if top_first { Shift::Asr } else { Shift::Lsl };
                let (m, _) = shift(self.reg(m), kind, amount as u32, false);
                let n = self.reg(n);
                self.r[d as usize] = if top_first {
                    n & 0xFFFF_0000 | m & 0xFFFF
                } else {
                    m & 0xFFFF_0000 | n & 0xFFFF
                };
            }
            Op::Dsp { op, d, n, m, a } => self.dsp(op, d, n, m, a),

            Op::Load {
                size,
                signed,
                t,
                n,
                address,
                user,
            } => {
                let (addr, back) = self.address(n, address);
                let value = self.load_as(bus, addr, size as u32, !user && self.privileged())?;
                self.cost += self.on_bus(addr);
                self.write_back(n, back);
                let value = if signed { extend(value, size, true) } else { value };
                if t == 15 {
                    self.cost += self.config.timing.load_pc;
                    self.exchange(bus, value);
                } else {
                    self.r[t as usize] = value;
                }
            }
            Op::Store {
                size,
                t,
                n,
                address,
                user,
            } => {
                let (addr, back) = self.address(n, address);
                self.store_as(bus, addr, size as u32, self.reg(t), !user && self.privileged())?;
                // The write buffer takes a store with an immediate offset in one cycle,
                // Cortex-M3 TRM 3.3.3.
                if self.config.arch == Arch::V6M || !matches!(address, Address::Offset(_)) {
                    self.cost += self.on_bus(addr);
                }
                self.write_back(n, back);
            }
            Op::LoadPair { t, t2, n, address } => {
                let (addr, back) = self.address(n, address);
                self.check_aligned(addr, 4)?;
                let first = self.load(bus, addr, 4)?;
                let second = self.load(bus, addr.wrapping_add(4), 4)?;
                self.cost += 2;
                self.r[t as usize] = first;
                self.r[t2 as usize] = second;
                self.write_back(n, back);
            }
            Op::StorePair { t, t2, n, address } => {
                let (addr, back) = self.address(n, address);
                self.check_aligned(addr, 4)?;
                self.store(bus, addr, 4, self.reg(t))?;
                self.store(bus, addr.wrapping_add(4), 4, self.reg(t2))?;
                self.cost += 2;
                self.write_back(n, back);
            }
            Op::LoadExclusive { size, t, n, offset } => {
                let addr = self.reg(n).wrapping_add(offset);
                self.check_aligned(addr, size as u32)?;
                self.r[t as usize] = self.load(bus, addr, size as u32)?;
                self.exclusive = Some(addr);
                self.cost += 1;
            }
            Op::StoreExclusive { size, d, t, n, offset } => {
                let addr = self.reg(n).wrapping_add(offset);
                self.check_aligned(addr, size as u32)?;
                let own = self.exclusive == Some(addr);
                let stored = if own {
                    self.store(bus, addr, size as u32, self.reg(t))
                } else {
                    Ok(())
                };
                if !matches!(stored, Err(Trap::Retry)) {
                    self.exclusive = None;
                }
                stored?;
                self.r[d as usize] = !own as u32;
                self.cost += 1;
            }
            Op::ClearExclusive => self.exclusive = None,
            Op::LoadMany {
                n,
                list,
                write_back,
                down,
            } => {
                let count = list.count_ones();
                let base = self.reg(n);
                let start = if down { base.wrapping_sub(4 * count) } else { base };
                self.check_aligned(start, 4)?;
                let mut addr = start;
                // A fault must leave the base as it was, so it is written last.
                let mut new_base = match (write_back, down) {
                    (false, _) => base,
                    (true, false) => base.wrapping_add(4 * count),
                    (true, true) => start,
                };
                let mut target = None;
                for t in (0..16).filter(|t| list >> t & 1 != 0) {
                    let value = self.load(bus, addr, 4)?;
                    addr = addr.wrapping_add(4);
                    match t {
                        15 => target = Some(value),
                        _ if t == n as usize => new_base = value,
                        _ => self.r[t] = value,
                    }
                }
                self.cost += count;
                self.set_reg(n, new_base);
                if let Some(target) = target {
                    self.cost += self.config.timing.load_pc;
                    self.exchange(bus, target);
                }
            }
            Op::StoreMany {
                n,
                list,
                write_back,
                down,
            } => {
                let count = list.count_ones();
                let base = self.reg(n);
                let start = if down { base.wrapping_sub(4 * count) } else { base };
                self.check_aligned(start, 4)?;
                let mut addr = start;
                for t in (0..16).filter(|t| list >> t & 1 != 0) {
                    self.store(bus, addr, 4, self.r[t])?;
                    addr = addr.wrapping_add(4);
                }
                self.cost += count;
                if write_back {
                    self.set_reg(n, if down { start } else { addr });
                }
            }

            Op::Branch { offset } => self.jump(offset),
            Op::BranchIf { condition, offset } => {
                if self.condition(condition) {
                    self.jump(offset);
                }
            }
            Op::BranchLink { offset } => {
                self.r[14] = self.pc | 1;
                self.pc = self.r[15].wrapping_add_signed(offset);
                self.cost += self.config.timing.link;
            }
            Op::BranchReg { m, link } => {
                let target = self.reg(m);
                self.cost += self.config.timing.exchange;
                if link {
                    self.r[14] = self.pc | 1;
                    self.thumb = target & 1 != 0;
                    self.pc = target & !1;
                } else {
                    self.exchange(bus, target);
                }
            }
            Op::BranchZero { n, offset, nonzero } => {
                if (self.reg(n) == 0) != nonzero {
                    self.jump(offset);
                }
            }
            Op::TableBranch { n, m, half } => {
                let (index, size) = if half { (self.reg(m) << 1, 2) } else { (self.reg(m), 1) };
                let entry = self.load(bus, self.reg(n).wrapping_add(index), size)?;
                self.cost += 1;
                self.jump(2 * entry as i32);
            }
            Op::IfThen { state } => self.it = state,

            Op::Supervisor => return Err(Trap::Supervisor),
            Op::Breakpoint => return Err(Trap::Breakpoint),
            Op::Mask {
                disable,
                primask,
                faultmask,
            } => {
                if self.privileged() {
                    if primask {
                        self.set_primask(disable);
                    }
                    if faultmask {
                        self.set_faultmask(disable);
                    }
                }
            }
            Op::ReadSpecial { d, special } => {
                self.r[d as usize] = self.read_special(special);
                self.cost = self.config.timing.special;
            }
            Op::WriteSpecial { n, special, mask } => {
                self.write_special(special, mask, self.reg(n));
                self.cost = self.config.timing.special;
            }
            Op::Barrier => self.cost = self.config.timing.barrier,
            Op::WaitInterrupt => {
                self.sleep = Sleep::Interrupt;
                self.cost = self.config.timing.sleep;
            }
            Op::WaitEvent => {
                self.cost = self.config.timing.sleep;
                if !std::mem::take(&mut self.event) {
                    self.sleep = Sleep::Event;
                }
            }
            Op::SendEvent => {
                self.event = true;
                self.event_sent = true;
            }
            Op::Nop => {}
            Op::Fp(op) => {
                self.prepare_fp(bus)?;
                return self.floating_point(bus, op);
            }
            Op::NoCoprocessor => return Err(Trap::usage(NOCP)),
            Op::Undefined => return Err(Trap::usage(UNDEFINSTR)),
        }
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn reg(&self, n: u8) -> u32 {
        self.r[(n & 15) as usize]
    }

    /// The lowest two bits of a stack pointer are always 0.
    fn set_reg(&mut self, n: u8, value: u32) {
        self.r[(n & 15) as usize] = if n == 13 { value & !3 } else { value };
    }

    fn pair(&self, low: u8, high: u8) -> u64 {
        (self.reg(high) as u64) << 32 | self.reg(low) as u64
    }

    fn set_pair(&mut self, low: u8, high: u8, value: u64) {
        self.r[low as usize] = value as u32;
        self.r[high as usize] = (value >> 32) as u32;
    }

    /// `carry` is the one of the second operand. Logical operations keep it, additions make their own.
    #[inline(always)]
    fn alu(&mut self, op: Alu, d: u8, a: u32, b: u32, carry: bool, flags: bool) {
        let add = |a, b, c| {
            let (result, carry, overflow) = add_with_carry(a, b, c);
            (result, carry, Some(overflow))
        };
        let (result, carry, overflow) = match op {
            Alu::And => (a & b, carry, None),
            Alu::Bic => (a & !b, carry, None),
            Alu::Orr => (a | b, carry, None),
            Alu::Orn => (a | !b, carry, None),
            Alu::Eor => (a ^ b, carry, None),
            Alu::Mov => (b, carry, None),
            Alu::Mvn => (!b, carry, None),
            Alu::Add => add(a, b, false),
            Alu::Adc => add(a, b, self.flags.c),
            // Subtracting is adding the complement: carry means "no borrow".
            Alu::Sub => add(a, !b, true),
            Alu::Sbc => add(a, !b, self.flags.c),
            Alu::Rsb => add(!a, b, true),
        };
        if flags {
            self.flags.n = result >> 31 != 0;
            self.flags.z = result == 0;
            self.flags.c = carry;
            if let Some(overflow) = overflow {
                self.flags.v = overflow;
            }
        }
        match d {
            NOWHERE => {}
            15 => {
                self.pc = result & !1;
                self.cost += self.config.timing.exchange;
            }
            _ => self.set_reg(d, result),
        }
    }

    fn jump(&mut self, offset: i32) {
        self.pc = self.r[15].wrapping_add_signed(offset);
        self.cost += self.config.timing.branch;
    }

    /// BXWritePC(), ARMv7-M A2.3.1: bit 0 chooses the state, and in a handler 0xFxxxxxxx returns.
    fn exchange(&mut self, bus: &mut impl Bus, target: u32) {
        if self.ipsr != 0 && target >> 28 == 0xF {
            self.return_from_exception(bus, target);
        } else {
            self.thumb = target & 1 != 0;
            self.pc = target & !1;
        }
    }

    /// The address of an access, and what the base becomes if it changes.
    fn address(&self, n: u8, address: Address) -> (u32, Option<u32>) {
        let base = if n == 15 { self.r[15] & !3 } else { self.reg(n) };
        match address {
            Address::Offset(offset) => (base.wrapping_add_signed(offset), None),
            Address::Pre(offset) => {
                let addr = base.wrapping_add_signed(offset);
                (addr, Some(addr))
            }
            Address::Post(offset) => (base, Some(base.wrapping_add_signed(offset))),
            Address::Index(m, left) => (base.wrapping_add(self.reg(m) << left), None),
        }
    }

    fn write_back(&mut self, n: u8, value: Option<u32>) {
        if let Some(value) = value {
            self.set_reg(n, value);
        }
    }

    /// The second cycle of a load or store, which the I/O port of a Cortex-M0+ does not need.
    fn on_bus(&self, addr: u32) -> u32 {
        !self
            .config
            .io_port
            .is_some_and(|(first, last)| (first..=last).contains(&addr)) as u32
    }

    fn divide(&mut self, signed: bool, d: u8, n: u8, m: u8) -> Result<(), Trap> {
        let (n, m) = (self.reg(n), self.reg(m));
        let result = match (m, signed) {
            (0, _) if self.system.traps_division_by_zero() => return Err(Trap::usage(DIVBYZERO)),
            (0, _) => 0,
            (_, true) => (n as i32).wrapping_div(m as i32) as u32,
            (_, false) => n / m,
        };
        self.r[d as usize] = result;
        // The TRM says 2 to 12 and that small quotients are quicker; the steps between are a guess.
        let size = if signed { (result as i32).unsigned_abs() } else { result };
        self.cost = 2 + (32 - size.leading_zeros()).div_ceil(4);
        Ok(())
    }

    fn saturate(&mut self, value: i64, signed: bool, bits: u8) -> u32 {
        let (result, limited) = saturate(value, signed, bits as u32);
        self.flags.q |= limited;
        result
    }

    /// A 32-bit sum: too large it wraps and sets Q.
    fn sum(&mut self, value: i64) -> u32 {
        self.flags.q |= value != value as i32 as i64;
        value as u32
    }

    fn dsp(&mut self, op: Dsp, d: u8, n: u8, m: u8, a: u8) {
        let long = self.pair(a, d);
        let (n, m) = (self.reg(n), self.reg(m));
        let add = if a == 15 { 0 } else { self.reg(a) };
        let signed_add = add as i32 as i64;
        let product = (n as i32 as i64) * (m as i32 as i64);
        let dual = |subtract, swap| {
            let first = half(n, false) * half(m, swap);
            let second = half(n, true) * half(m, !swap);
            if subtract {
                first - second
            } else {
                first + second
            }
        };
        let result = match op {
            Dsp::Parallel { signed, how, lanes } => self.parallel(signed, how, lanes, n, m),
            Dsp::Select => {
                let mask = (0..4)
                    .filter(|lane| self.flags.ge >> lane & 1 != 0)
                    .fold(0, |mask, lane| mask | 0xFF << (8 * lane));
                n & mask | m & !mask
            }
            Dsp::Saturating { double, subtract } => {
                let mut n = n as i32 as i64;
                if double {
                    n = self.saturate(2 * n, true, 32) as i32 as i64;
                }
                let m = m as i32 as i64;
                self.saturate(if subtract { m - n } else { m + n }, true, 32)
            }
            Dsp::MulHalf { n_top, m_top } => self.sum(half(n, n_top) * half(m, m_top) + signed_add),
            Dsp::MulWordHalf { m_top } => self.sum(((n as i32 as i64 * half(m, m_top)) >> 16) + signed_add),
            Dsp::MulDual { subtract, swap } => self.sum(dual(subtract, swap) + signed_add),
            Dsp::MulTop { subtract, round } => {
                let product = if subtract { product.wrapping_neg() } else { product };
                let rounding = if round { 1 << 31 } else { 0 };
                (((add as i64) << 32).wrapping_add(product).wrapping_add(rounding) >> 32) as u32
            }
            Dsp::LongMulHalf { n_top, m_top } => {
                return self.set_pair(a, d, long.wrapping_add_signed(half(n, n_top) * half(m, m_top)));
            }
            Dsp::LongMulDual { subtract, swap } => {
                return self.set_pair(a, d, long.wrapping_add_signed(dual(subtract, swap)))
            }
            Dsp::LongMulAddAdd => {
                return self.set_pair(a, d, n as u64 * m as u64 + (long >> 32) + (long & 0xFFFF_FFFF))
            }
            Dsp::AbsoluteDifferences => {
                let differences = n
                    .to_le_bytes()
                    .into_iter()
                    .zip(m.to_le_bytes())
                    .map(|(n, m)| n.abs_diff(m) as u32);
                add.wrapping_add(differences.sum())
            }
        };
        self.r[d as usize] = result;
    }

    /// SADD8 and its 35 relatives. Only the ones that wrap set GE, one bit per byte.
    fn parallel(&mut self, signed: bool, how: Parallel, lanes: Lanes, n: u32, m: u32) -> u32 {
        let bits = if matches!(lanes, Lanes::Add8 | Lanes::Sub8) {
            8
        } else {
            16
        };
        let mask = (1u32 << bits) - 1;
        let lane = |value: u32, at: u32| {
            let value = value >> at & mask;
            match (signed, bits) {
                (false, _) => value as i32,
                (true, 8) => value as i8 as i32,
                (true, _) => value as i16 as i32,
            }
        };
        let (mut result, mut ge) = (0, 0);
        for at in (0..32).step_by(bits as usize) {
            let (subtract, from) = match lanes {
                Lanes::Add8 | Lanes::Add16 => (false, at),
                Lanes::Sub8 | Lanes::Sub16 => (true, at),
                // The upper half adds, the lower one subtracts, each with the other half of m.
                Lanes::AddSub => (at == 0, 16 - at),
                Lanes::SubAdd => (at == 16, 16 - at),
            };
            let (a, b) = (lane(n, at), lane(m, from));
            let value = if subtract { a - b } else { a + b };
            let done = match how {
                Parallel::Wrap => value as u32,
                Parallel::Saturate => saturate(value as i64, signed, bits).0,
                Parallel::Halve => (value >> 1) as u32,
            };
            result |= (done & mask) << at;
            // Unsigned additions tell a carry, all others that the result is not negative.
            if value >= if signed || subtract { 0 } else { 1 << bits } {
                ge |= ((1 << (bits / 8)) - 1) << (at / 8);
            }
        }
        if how == Parallel::Wrap {
            self.flags.ge = ge;
        }
        result
    }

    fn set_primask(&mut self, value: bool) {
        self.primask = value;
        self.nvic.changed = true;
    }

    /// HardFault and NMI cannot set it; clearing always works.
    fn set_faultmask(&mut self, value: bool) {
        if !value || self.execution_priority() > -1 {
            self.faultmask = value;
        }
        self.nvic.changed = true;
    }

    /// MRS, ARMv7-M B5.2.2. Without privileges the masks and stack pointers read as 0.
    fn read_special(&self, special: u8) -> u32 {
        let v7 = self.config.arch >= Arch::V7M;
        match special {
            // Any mixture of APSR and IPSR; EPSR reads as 0.
            0..=7 => (if special & 4 == 0 { self.apsr() } else { 0 }) | if special & 1 != 0 { self.ipsr } else { 0 },
            20 => self.control,
            _ if !self.privileged() => 0,
            8 => self.msp(),
            9 => self.psp(),
            16 => self.primask as u32,
            17 | 18 if v7 => self.basepri as u32,
            19 if v7 => self.faultmask as u32,
            _ => 0,
        }
    }

    /// MSR, ARMv7-M B5.2.3
    fn write_special(&mut self, special: u8, mask: u8, value: u32) {
        if special < 4 {
            if mask & 2 != 0 {
                self.set_flags(value);
            }
            if mask & 1 != 0 {
                self.set_ge(value);
            }
            return;
        }
        if !self.privileged() {
            return;
        }
        let v7 = self.config.arch >= Arch::V7M;
        let level = value as u8 & !(0xFFu32 >> self.config.priority_bits) as u8;
        match special {
            8 => self.set_msp(value),
            9 => self.set_psp(value),
            16 => self.set_primask(value & 1 != 0),
            17 if v7 => self.basepri = level,
            // BASEPRI_MAX only makes the limit stricter.
            18 if v7 && level != 0 && (level < self.basepri || self.basepri == 0) => self.basepri = level,
            19 if v7 => self.set_faultmask(value & 1 != 0),
            20 => {
                // A handler always runs on the main stack.
                let mut writable = if self.ipsr == 0 { NPRIV | SPSEL } else { NPRIV };
                if self.config.fpu {
                    writable |= FPCA;
                }
                self.set_mode(self.ipsr, self.control & !writable | value & writable);
            }
            _ => {}
        }
        self.nvic.changed = true;
    }
}

fn extend(value: u32, size: Size, signed: bool) -> u32 {
    match (size, signed) {
        (Size::Byte, false) => value as u8 as u32,
        (Size::Byte, true) => value as i8 as u32,
        (Size::Half, false) => value as u16 as u32,
        (Size::Half, true) => value as i16 as u32,
        (Size::Word, _) => value,
    }
}
