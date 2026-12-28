//! What each instruction does.

use crate::cpu::{cause, Cpu, Trap, PS_EXCM, PS_INTLEVEL};
use crate::decode::{
    Accumulate, Binary, BooleanOp, Compare, Condition, Division, Factor, Float, FloatBinary, FloatOffset, FloatUnary,
    Instr, LoopCondition, MacLoad, Rounding, Shift, ShiftSource, Unary,
};
use crate::float;
use silicon::core::Bus;
use silicon::mem::Fault;

/// Where the program goes on.
pub(crate) enum Next {
    Follows,
    Jump(u32),
    /// A conditional branch that was taken, which costs more.
    Branch(u32),
}

/// The bus for instructions, which moves whole words only: 0x4xxx_xxxx on both chips.
fn is_instruction_bus(addr: u32) -> bool {
    addr >> 28 == 4
}

impl Binary {
    fn apply(self, a: u32, b: u32) -> u32 {
        let (signed_a, signed_b) = (a as i32, b as i32);
        match self {
            Binary::Add => a.wrapping_add(b),
            Binary::AddShifted(by) => (a << by).wrapping_add(b),
            Binary::Sub => a.wrapping_sub(b),
            Binary::SubShifted(by) => (a << by).wrapping_sub(b),
            Binary::And => a & b,
            Binary::Or => a | b,
            Binary::Xor => a ^ b,
            Binary::Min => signed_a.min(signed_b) as u32,
            Binary::Max => signed_a.max(signed_b) as u32,
            Binary::MinUnsigned => a.min(b),
            Binary::MaxUnsigned => a.max(b),
            Binary::LessThan => (signed_a < signed_b) as u32,
            Binary::LessThanUnsigned => (a < b) as u32,
            Binary::Multiply => a.wrapping_mul(b),
            Binary::MultiplyHigh => ((signed_a as i64 * signed_b as i64) >> 32) as u32,
            Binary::MultiplyHighUnsigned => ((a as u64 * b as u64) >> 32) as u32,
            Binary::Multiply16 => (a as i16 as i32 * b as i16 as i32) as u32,
            Binary::Multiply16Unsigned => (a & 0xffff) * (b & 0xffff),
        }
    }
}

impl Division {
    /// `b` is not zero.
    fn apply(self, a: u32, b: u32) -> u32 {
        match self {
            Division::Quotient => (a as i32).wrapping_div(b as i32) as u32,
            Division::QuotientUnsigned => a / b,
            Division::Remainder => (a as i32).wrapping_rem(b as i32) as u32,
            Division::RemainderUnsigned => a % b,
        }
    }
}

impl Unary {
    fn apply(self, a: u32) -> u32 {
        match self {
            Unary::Negate => a.wrapping_neg(),
            Unary::Absolute => (a as i32).wrapping_abs() as u32,
            Unary::NormalizeShift => (a ^ (a as i32 >> 31) as u32).leading_zeros() - 1,
            Unary::LeadingZeros => a.leading_zeros(),
        }
    }
}

impl Condition {
    fn holds(self, a: u32) -> bool {
        match self {
            Condition::Zero => a == 0,
            Condition::NotZero => a != 0,
            Condition::Negative => (a as i32) < 0,
            Condition::NotNegative => a as i32 >= 0,
        }
    }
}

impl Compare {
    /// Whether the branch is taken.
    pub fn holds(self, a: u32, b: u32) -> bool {
        match self {
            Compare::Equal => a == b,
            Compare::NotEqual => a != b,
            Compare::Less => (a as i32) < b as i32,
            Compare::GreaterEqual => a as i32 >= b as i32,
            Compare::LessUnsigned => a < b,
            Compare::GreaterEqualUnsigned => a >= b,
            Compare::None => a & b == 0,
            Compare::Any => a & b != 0,
            Compare::All => !a & b == 0,
            Compare::NotAll => !a & b != 0,
            Compare::BitClear => a >> (b & 31) & 1 == 0,
            Compare::BitSet => a >> (b & 31) & 1 != 0,
        }
    }
}

fn clamp(value: u32, bit: u8) -> u32 {
    let limit = 1i64 << bit;
    (value as i32 as i64).clamp(-limit, limit - 1) as u32
}

impl Cpu {
    #[inline(always)]
    fn load(&mut self, bus: &mut impl Bus, addr: u32, size: u8) -> Result<u32, Trap> {
        if size < 4 && is_instruction_bus(addr) {
            return Err(Trap::at(cause::LOAD_STORE_ERROR, addr, None));
        }
        match bus.read(addr, size as u32) {
            Ok((value, wait)) => {
                self.cycles += wait as u64;
                Ok(value)
            }
            Err(fault) => Err(refused(fault, cause::LOAD_PROHIBITED, addr)),
        }
    }

    #[inline(always)]
    fn store(&mut self, bus: &mut impl Bus, addr: u32, size: u8, value: u32) -> Result<(), Trap> {
        if size < 4 && is_instruction_bus(addr) {
            return Err(Trap::at(cause::LOAD_STORE_ERROR, addr, None));
        }
        match bus.write(addr, size as u32, value & u32::MAX >> (32 - 8 * size)) {
            Ok(wait) => {
                self.cycles += wait as u64;
                Ok(())
            }
            Err(fault) => Err(refused(fault, cause::STORE_PROHIBITED, addr)),
        }
    }

    fn boolean(&self, number: u8) -> bool {
        self.booleans >> number & 1 != 0
    }

    fn set_boolean(&mut self, number: u8, value: bool) {
        self.booleans = self.booleans & !(1 << number) | (value as u16) << number;
    }

    /// Runs one instruction. `next` is the address of the one after it, `word` its own word.
    #[inline(always)]
    pub(crate) fn execute(&mut self, bus: &mut impl Bus, instr: Instr, next: u32, word: u32) -> Result<Next, Trap> {
        let pc = self.pc;
        match instr {
            Instr::Nop => {}
            Instr::MoveImmediate { d, value } => self.set_a(d, value),
            Instr::Move { d, s } => self.set_a(d, self.a(s)),
            Instr::Binary { op, d, s, t } => self.set_a(d, op.apply(self.a(s), self.a(t))),
            Instr::AddImmediate { d, s, value } => self.set_a(d, self.a(s).wrapping_add(value)),
            Instr::Unary { op, d, s } => self.set_a(d, op.apply(self.a(s))),
            Instr::Divide { op, d, s, t } => match self.a(t) {
                0 => return Err(Trap::plain(cause::DIVIDE_BY_ZERO)),
                divisor => self.set_a(d, op.apply(self.a(s), divisor)),
            },
            Instr::Extract { d, s, shift, mask } => self.set_a(d, self.a(s) >> shift & mask),
            Instr::ShiftImmediate { op, d, s, amount } => {
                let value = self.a(s);
                let shifted = match op {
                    // 32 comes out of the encoding, too.
                    Shift::Left => ((value as u64) << amount) as u32,
                    Shift::Right => value >> amount,
                    Shift::RightArithmetic => (value as i32 >> amount) as u32,
                };
                self.set_a(d, shifted);
            }
            // SAR ranges from 0 to 63.
            Instr::Shift { op, d, s } => {
                let value = self.a(s);
                let shifted = match op {
                    Shift::Left => ((value as u64) << 32 >> self.sar) as u32,
                    Shift::Right => (value as u64 >> self.sar) as u32,
                    Shift::RightArithmetic => (value as i32 as i64 >> self.sar) as u32,
                };
                self.set_a(d, shifted);
            }
            Instr::ShiftPair { d, s, t } => {
                let pair = (self.a(s) as u64) << 32 | self.a(t) as u64;
                self.set_a(d, (pair >> self.sar) as u32);
            }
            Instr::SetShift { from, s } => {
                let value = self.a(s) as u8;
                self.sar = match from {
                    ShiftSource::Right => value & 31,
                    ShiftSource::Left => 32 - (value & 31),
                    ShiftSource::ByteLittleEndian => (value & 3) * 8,
                    ShiftSource::ByteBigEndian => 32 - (value & 3) * 8,
                };
            }
            Instr::SetShiftImmediate { amount } => self.sar = amount,
            Instr::MoveIf { when, d, s, t } => {
                if when.holds(self.a(t)) {
                    self.set_a(d, self.a(s));
                }
            }
            Instr::MoveIfBoolean { when, d, s, boolean } => {
                if self.boolean(boolean) == when {
                    self.set_a(d, self.a(s));
                }
            }
            Instr::SignExtend { d, s, bit } => {
                let unused = 31 - bit;
                self.set_a(d, ((self.a(s) << unused) as i32 >> unused) as u32);
            }
            Instr::Clamp { d, s, bit } => self.set_a(d, clamp(self.a(s), bit)),

            Instr::LoadLiteral { d, offset } => {
                let addr = (pc.wrapping_add(3) & !3).wrapping_add(offset);
                let value = self.load(bus, addr, 4)?;
                self.set_a(d, value);
            }
            Instr::Load {
                d,
                s,
                offset,
                size,
                signed,
                ordered,
            } => {
                let addr = self.a(s).wrapping_add(offset);
                if ordered {
                    aligned(addr)?;
                }
                let value = self.load(bus, addr, size)?;
                self.set_a(d, if signed { value as i16 as u32 } else { value });
            }
            Instr::Store {
                t,
                s,
                offset,
                size,
                ordered,
            } => {
                let addr = self.a(s).wrapping_add(offset);
                if ordered {
                    aligned(addr)?;
                }
                self.store(bus, addr, size, self.a(t))?;
            }
            Instr::CompareAndSwap { t, s, offset } => {
                let addr = self.a(s).wrapping_add(offset);
                aligned(addr)?;
                let old = self.load(bus, addr, 4)?;
                if old == self.scompare1 {
                    self.store(bus, addr, 4, self.a(t))?;
                }
                self.set_a(t, old);
            }
            Instr::LoadDebugData { s } => {
                let addr = self.a(s);
                self.special.ddr = self.load(bus, addr, 4)?;
                self.set_a(s, addr.wrapping_add(4));
            }
            Instr::StoreDebugData { s } => {
                let addr = self.a(s);
                self.store(bus, addr, 4, self.special.ddr)?;
                self.set_a(s, addr.wrapping_add(4));
            }

            Instr::Branch { when, s, t, offset } => {
                if when.holds(self.a(s), self.a(t)) {
                    return Ok(Next::Branch(pc.wrapping_add(offset)));
                }
            }
            Instr::BranchImmediate { when, s, value, offset } => {
                if when.holds(self.a(s), value) {
                    return Ok(Next::Branch(pc.wrapping_add(offset)));
                }
            }
            Instr::BranchBoolean { when, boolean, offset } => {
                if self.boolean(boolean) == when {
                    return Ok(Next::Branch(pc.wrapping_add(offset)));
                }
            }
            Instr::Jump { offset } => return Ok(Next::Jump(pc.wrapping_add(offset))),
            Instr::JumpRegister { s } => return Ok(Next::Jump(self.a(s))),
            Instr::Call { window, offset } => {
                self.link(window, next);
                return Ok(Next::Jump((pc & !3).wrapping_add(offset)));
            }
            Instr::CallRegister { window, s } => {
                let target = self.a(s);
                self.link(window, next);
                return Ok(Next::Jump(target));
            }
            Instr::Entry { s, frame } => self.entry(s, frame, word)?,
            Instr::WindowedReturn => return Ok(Next::Jump(self.windowed_return(word)?)),
            Instr::MoveStackPointer { d, s } => self.move_stack_pointer(d, s)?,
            Instr::RotateWindow { by } => self.move_window(by as i32),
            Instr::Loop { when, s, offset } => {
                let count = self.a(s);
                self.loop_count = count.wrapping_sub(1);
                self.loop_begin = next;
                self.loop_end = pc.wrapping_add(offset);
                let runs = match when {
                    None => true,
                    Some(LoopCondition::NotZero) => count != 0,
                    Some(LoopCondition::Positive) => count as i32 > 0,
                };
                if !runs {
                    return Ok(Next::Jump(self.loop_end));
                }
            }
            _ => return self.execute_rare(bus, instr, word),
        }
        Ok(Next::Follows)
    }

    /// The instructions that programs use seldom, apart from the others to keep those fast.
    #[inline(never)]
    fn execute_rare(&mut self, bus: &mut impl Bus, instr: Instr, word: u32) -> Result<Next, Trap> {
        match instr {
            Instr::ReturnFromException => {
                self.ps &= !PS_EXCM;
                return Ok(Next::Jump(self.special.epc[1]));
            }
            Instr::ReturnFromDoubleException => return Ok(Next::Jump(self.special.depc)),
            Instr::ReturnFromOverflow | Instr::ReturnFromUnderflow => {
                self.return_from_window(instr == Instr::ReturnFromUnderflow);
                return Ok(Next::Jump(self.special.epc[1]));
            }
            Instr::ReturnFromInterrupt { level } => {
                self.ps = self.special.eps[level as usize];
                return Ok(Next::Jump(self.special.epc[level as usize]));
            }
            Instr::SystemCall => return Err(Trap::plain(cause::SYSTEM_CALL)),
            Instr::Break { narrow } => {
                if self.breaks() {
                    return Err(Trap::Break { narrow });
                }
            }
            Instr::SetInterruptLevel { d, level } => {
                self.set_a(d, self.ps);
                self.ps = self.ps & !PS_INTLEVEL | level as u32;
            }
            Instr::WaitForInterrupt { level } => {
                self.ps = self.ps & !PS_INTLEVEL | level as u32;
                self.wait();
            }
            Instr::ReadSpecial { d, number } => {
                let value = self.read_special(number).ok_or(self.illegal(word))?;
                self.set_a(d, value);
            }
            Instr::WriteSpecial { s, number } => self.write_special(number, self.a(s)).ok_or(self.illegal(word))?,
            Instr::ExchangeSpecial { t, number } => {
                let old = self.read_special(number).ok_or(self.illegal(word))?;
                self.write_special(number, self.a(t)).ok_or(self.illegal(word))?;
                self.set_a(t, old);
            }
            Instr::ReadUser { d, number } => {
                let value = self.read_user(number).ok_or(self.illegal(word))?;
                self.set_a(d, value);
            }
            Instr::WriteUser { s, number } => self.write_user(number, self.a(s)).ok_or(self.illegal(word))?,
            // External registers belong to the debug and trace units, which are not there.
            Instr::ReadExternal { d, .. } => self.set_a(d, 0),
            Instr::WriteExternal { .. } => {}
            Instr::Tlb { op, data, t, s } => {
                if let Some(value) = self.tlb(op, data, self.a(s), self.a(t)) {
                    self.set_a(t, value);
                }
            }

            Instr::Boolean { op, d, s, t } => {
                let (a, b) = (self.boolean(s), self.boolean(t));
                let value = match op {
                    BooleanOp::And => a && b,
                    BooleanOp::AndNot => a && !b,
                    BooleanOp::Or => a || b,
                    BooleanOp::OrNot => a || !b,
                    BooleanOp::Xor => a != b,
                };
                self.set_boolean(d, value);
            }
            Instr::BooleanGroup { all, d, s, count } => {
                let mask = (1 << count) - 1;
                let group = self.booleans as u32 >> s & mask;
                self.set_boolean(d, if all { group == mask } else { group != 0 });
            }
            Instr::Mac {
                op,
                first,
                second,
                load,
            } => {
                // The product takes the registers as they were before the load.
                let loaded = match load {
                    Some(load) => Some((load, self.mac_load(bus, load)?)),
                    None => None,
                };
                self.accumulate(op, first, second);
                if let Some((load, value)) = loaded {
                    self.finish_mac_load(load, value);
                }
            }
            Instr::MacLoadOnly(load) => {
                let value = self.mac_load(bus, load)?;
                self.finish_mac_load(load, value);
            }
            Instr::Float(float) => {
                if self.cpenable & 1 == 0 {
                    return Err(Trap::plain(cause::COPROCESSOR_0));
                }
                self.float(bus, float)?;
            }
            Instr::Unmodelled(what) => {
                self.unmodelled.get_or_insert((self.pc, what));
                return Err(self.illegal(word));
            }
            _ => return Err(self.illegal(word)),
        }
        Ok(Next::Follows)
    }

    fn mac_load(&mut self, bus: &mut impl Bus, load: MacLoad) -> Result<u32, Trap> {
        let addr = self.a(load.s).wrapping_add_signed(load.step as i32);
        self.load(bus, addr, 4)
    }

    fn finish_mac_load(&mut self, load: MacLoad, value: u32) {
        self.set_a(load.s, self.a(load.s).wrapping_add_signed(load.step as i32));
        self.mac[load.m as usize] = value;
    }

    fn accumulate(&mut self, op: Accumulate, first: Factor, second: Factor) {
        let half = |factor: Factor| {
            let value = if factor.mac_register {
                self.mac[factor.number as usize]
            } else {
                self.a(factor.number)
            };
            (if factor.high { value >> 16 } else { value }) as u16
        };
        let (a, b) = (half(first), half(second));
        let product = a as i16 as i64 * b as i16 as i64;
        let sum = match op {
            Accumulate::SetUnsigned => a as i64 * b as i64,
            Accumulate::Set => product,
            Accumulate::Add => self.accumulator + product,
            Accumulate::Subtract => self.accumulator - product,
        };
        // 40 bits
        self.accumulator = sum << 24 >> 24;
    }

    #[inline(never)]
    fn float(&mut self, bus: &mut impl Bus, float: Float) -> Result<(), Trap> {
        let f = |register: u8| register as usize;
        let mode = match self.fcr & 3 {
            0 => Rounding::Nearest,
            1 => Rounding::Zero,
            2 => Rounding::Up,
            _ => Rounding::Down,
        };
        match float {
            Float::Binary { op, d, s, t } => {
                let (a, b, sum) = (self.f[f(s)], self.f[f(t)], self.f[f(d)]);
                self.f[f(d)] = match op {
                    FloatBinary::Add => float::add(a, b, mode),
                    FloatBinary::Sub => float::sub(a, b, mode),
                    FloatBinary::Multiply => float::multiply(a, b, mode),
                    FloatBinary::MultiplyAdd => float::multiply_add(sum, a, b, false, mode),
                    FloatBinary::MultiplySub => float::multiply_add(sum, a, b, true, mode),
                    FloatBinary::MultiplyAddNearest => float::multiply_add(sum, a, b, false, Rounding::Nearest),
                    // The result is there already, see `float`.
                    FloatBinary::DivideStep => sum,
                };
            }
            Float::Unary { op, d, s } => {
                let a = self.f[f(s)];
                self.f[f(d)] = match op {
                    FloatUnary::Move => a,
                    FloatUnary::Absolute => a & 0x7fff_ffff,
                    FloatUnary::Negate => a ^ 0x8000_0000,
                    FloatUnary::Div0 => float::div0(a),
                    FloatUnary::Recip0 => float::recip0(a),
                    FloatUnary::Sqrt0 => float::sqrt0(a),
                    FloatUnary::Rsqrt0 => float::rsqrt0(a),
                    FloatUnary::Nexp01 => float::nexp01(a),
                    FloatUnary::MksAdj => float::mksadj(a, mode),
                    FloatUnary::MkdAdj => float::mkdadj(self.f[f(d)], a, mode),
                    FloatUnary::AddExp => self.f[f(d)],
                    FloatUnary::AddExpM => a,
                };
            }
            Float::ToInteger {
                rounding,
                unsigned,
                ar,
                s,
                scale,
            } => self.set_a(ar, float::to_integer(self.f[f(s)], scale, rounding, unsigned)),
            Float::FromInteger { unsigned, d, ar, scale } => {
                self.f[f(d)] = float::from_integer(self.a(ar), scale, unsigned, mode);
            }
            Float::Constant { d, index } => self.f[f(d)] = float::constant(index),
            Float::ToRegister { ar, s } => self.set_a(ar, self.f[f(s)]),
            Float::FromRegister { d, ar } => self.f[f(d)] = self.a(ar),
            Float::Compare { op, boolean, s, t } => {
                self.set_boolean(boolean, float::compare(op, self.f[f(s)], self.f[f(t)]));
            }
            Float::MoveIf { when, d, s, ar } => {
                if when.holds(self.a(ar)) {
                    self.f[f(d)] = self.f[f(s)];
                }
            }
            Float::MoveIfBoolean { when, d, s, boolean } => {
                if self.boolean(boolean) == when {
                    self.f[f(d)] = self.f[f(s)];
                }
            }
            Float::Load {
                d,
                address,
                offset,
                update,
            } => {
                let (addr, moved) = self.float_address(address, offset, update);
                self.f[f(d)] = self.load(bus, addr, 4)?;
                if update {
                    self.set_a(address, moved);
                }
            }
            Float::Store {
                s,
                address,
                offset,
                update,
            } => {
                let (addr, moved) = self.float_address(address, offset, update);
                self.store(bus, addr, 4, self.f[f(s)])?;
                if update {
                    self.set_a(address, moved);
                }
            }
        }
        Ok(())
    }

    /// The address of the access, and that with the offset added.
    fn float_address(&self, address: u8, offset: FloatOffset, update: bool) -> (u32, u32) {
        let base = self.a(address);
        let moved = base.wrapping_add(match offset {
            FloatOffset::Immediate(offset) => offset,
            FloatOffset::Register(register) => self.a(register),
        });
        (if update { base } else { moved }, moved)
    }
}

fn refused(fault: Fault, prohibited: u32, addr: u32) -> Trap {
    let cause = if fault == Fault::Misaligned {
        cause::ALIGNMENT
    } else {
        prohibited
    };
    Trap::at(cause, addr, Some(fault))
}

/// S32C1I, L32AI and S32RI want this even where other accesses need no alignment.
fn aligned(addr: u32) -> Result<(), Trap> {
    if addr.is_multiple_of(4) {
        Ok(())
    } else {
        Err(Trap::at(cause::ALIGNMENT, addr, None))
    }
}
