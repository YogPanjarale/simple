//! The processor: 32 registers of eight bits, the status register and every instruction of the
//! ATmega328P, with the cycles of DS chapter 31 (instruction set summary).

/// Bits of the status register.
const C: u8 = 1;
const Z: u8 = 2;
const N: u8 = 4;
const V: u8 = 8;
const S: u8 = 16;
const H: u8 = 32;
const T: u8 = 64;
pub const I: u8 = 128;

/// Words of flash.
pub const WORDS: usize = 0x4000;

/// Data space beyond the registers, as the core sees it: I/O and RAM.
pub trait Data {
    fn read(&mut self, address: u16, cycle: u64) -> u8;
    fn write(&mut self, address: u16, value: u8, cycle: u64);
    /// Sets or clears one bit of an I/O register, as SBI and CBI do: only this bit is written.
    fn bit(&mut self, address: u16, bit: u8, set: bool, cycle: u64);
}

/// What an instruction asked for beyond registers and data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    Ran,
    Sleep,
    Watchdog,
    Store,
    Break,
    /// No instruction has this code.
    Unknown,
}

pub struct Core {
    pub r: [u8; 32],
    pub sreg: u8,
    pub sp: u16,
    /// In words.
    pub pc: u16,
    pub cycles: u64,
    pub flash: Vec<u16>,
    /// After SEI and RETI one more instruction runs before an interrupt: DS 6.7.
    pub shadow: bool,
}

impl Default for Core {
    fn default() -> Core {
        Core::new()
    }
}

fn put(sreg: &mut u8, mask: u8, on: bool) {
    if on {
        *sreg |= mask;
    } else {
        *sreg &= !mask;
    }
}

const X: usize = 26;
const Y: usize = 28;
const ZP: usize = 30;

impl Core {
    pub fn new() -> Core {
        Core {
            r: [0; 32],
            sreg: 0,
            sp: 0x8ff,
            pc: 0,
            cycles: 0,
            flash: vec![0xffff; WORDS],
            shadow: false,
        }
    }

    fn word(&self, at: u16) -> u16 {
        self.flash[at as usize % WORDS]
    }

    pub fn flash_byte(&self, at: u16) -> u8 {
        (self.word(at >> 1) >> (8 * (at & 1))) as u8
    }

    fn pair(&self, low: usize) -> u16 {
        u16::from_le_bytes([self.r[low], self.r[low + 1]])
    }

    fn set_pair(&mut self, low: usize, value: u16) {
        [self.r[low], self.r[low + 1]] = value.to_le_bytes();
    }

    fn load(&mut self, bus: &mut impl Data, at: u16, late: u64) -> u8 {
        match at {
            0..0x20 => self.r[at as usize],
            0x5d => self.sp as u8,
            0x5e => (self.sp >> 8) as u8,
            0x5f => self.sreg,
            _ => bus.read(at, self.cycles + late),
        }
    }

    fn store(&mut self, bus: &mut impl Data, at: u16, value: u8, late: u64) {
        match at {
            0..0x20 => self.r[at as usize] = value,
            0x5d => self.sp = self.sp & 0xff00 | value as u16,
            0x5e => self.sp = self.sp & 0xff | (value as u16) << 8,
            0x5f => {
                self.shadow = value & !self.sreg & I != 0;
                self.sreg = value;
            }
            _ => bus.write(at, value, self.cycles + late),
        }
    }

    fn push(&mut self, bus: &mut impl Data, value: u8) {
        let at = self.sp;
        self.store(bus, at, value, 1);
        self.sp = self.sp.wrapping_sub(1);
    }

    fn pop(&mut self, bus: &mut impl Data) -> u8 {
        self.sp = self.sp.wrapping_add(1);
        let at = self.sp;
        self.load(bus, at, 1)
    }

    fn push_pc(&mut self, bus: &mut impl Data, pc: u16) {
        self.push(bus, pc as u8);
        self.push(bus, (pc >> 8) as u8);
    }

    fn pop_pc(&mut self, bus: &mut impl Data) -> u16 {
        let high = self.pop(bus);
        let low = self.pop(bus);
        u16::from_le_bytes([low, high]) % WORDS as u16
    }

    /// Enters an interrupt: DS 6.7.1, four cycles.
    pub fn interrupt(&mut self, bus: &mut impl Data, vector: u16) {
        let pc = self.pc;
        self.push_pc(bus, pc);
        self.sreg &= !I;
        self.pc = vector;
        self.cycles += 4;
    }

    fn signs(&mut self, value: u8, over: bool) {
        put(&mut self.sreg, N, value & 0x80 != 0);
        put(&mut self.sreg, V, over);
        put(&mut self.sreg, S, (value & 0x80 != 0) != over);
    }

    fn add(&mut self, a: u8, b: u8, carry: bool) -> u8 {
        let (half, sum) = (
            (a & 15) + (b & 15) + carry as u8 > 15,
            a as u16 + b as u16 + carry as u16,
        );
        let value = sum as u8;
        put(&mut self.sreg, H, half);
        put(&mut self.sreg, C, sum > 255);
        self.signs(value, !(a ^ b) & (a ^ value) & 0x80 != 0);
        put(&mut self.sreg, Z, value == 0);
        value
    }

    /// With `chain`, zero stays only if it was: SBC, SBCI and CPC.
    fn sub(&mut self, a: u8, b: u8, carry: bool, chain: bool) -> u8 {
        let value = a.wrapping_sub(b).wrapping_sub(carry as u8);
        put(&mut self.sreg, H, (a & 15) < (b & 15) + carry as u8);
        put(&mut self.sreg, C, (a as u16) < b as u16 + carry as u16);
        self.signs(value, (a ^ b) & (a ^ value) & 0x80 != 0);
        let zero = value == 0 && (!chain || self.sreg & Z != 0);
        put(&mut self.sreg, Z, zero);
        value
    }

    fn logic(&mut self, value: u8) -> u8 {
        self.signs(value, false);
        put(&mut self.sreg, Z, value == 0);
        value
    }

    fn shifted(&mut self, value: u8, out: bool) -> u8 {
        put(&mut self.sreg, C, out);
        self.signs(value, (value & 0x80 != 0) != out);
        put(&mut self.sreg, Z, value == 0);
        value
    }

    fn product(&mut self, value: u16, fraction: bool) {
        put(&mut self.sreg, C, value & 0x8000 != 0);
        let value = if fraction { value << 1 } else { value };
        put(&mut self.sreg, Z, value == 0);
        self.set_pair(0, value);
        self.cycles += 1;
    }

    fn carry(&self) -> bool {
        self.sreg & C != 0
    }

    /// Leaves out the next instruction, whatever its length: one cycle for each word.
    fn skip(&mut self, yes: bool) {
        if yes {
            let next = self.word(self.pc);
            let long = next & 0xfe0c == 0x940c || next & 0xfc0f == 0x9000;
            self.pc = (self.pc + 1 + long as u16) % WORDS as u16;
            self.cycles += 1 + long as u64;
        }
    }

    /// One instruction.
    pub fn step(&mut self, bus: &mut impl Data) -> Did {
        let op = self.word(self.pc);
        self.pc = (self.pc + 1) % WORDS as u16;
        self.shadow = false;
        let d = (op >> 4 & 31) as usize;
        let r = (op & 15 | op >> 5 & 16) as usize;
        let high = 16 + (op >> 4 & 15) as usize;
        let k = (op >> 4 & 0xf0 | op & 15) as u8;
        let mut did = Did::Ran;
        match op >> 12 {
            0 => match op >> 10 & 3 {
                0 => match op >> 8 & 3 {
                    0 if op == 0 => {}
                    // MOVW
                    1 => {
                        let from = self.pair(2 * (op & 15) as usize);
                        self.set_pair(2 * (op >> 4 & 15) as usize, from);
                    }
                    // MULS
                    2 => {
                        let from = self.r[16 + (op & 15) as usize] as i8 as i16;
                        self.product((self.r[high] as i8 as i16 * from) as u16, false);
                    }
                    // MULSU, FMUL, FMULS, FMULSU
                    3 => {
                        let (a, b) = (self.r[16 + (op >> 4 & 7) as usize], self.r[16 + (op & 7) as usize]);
                        let kind = (op >> 6 & 2 | op >> 3 & 1) as u8;
                        let value = match kind {
                            1 => a as u16 * b as u16,
                            2 => (a as i8 as i16 * b as i8 as i16) as u16,
                            _ => (a as i8 as i16 * b as i16) as u16,
                        };
                        self.product(value, kind != 0);
                    }
                    _ => did = Did::Unknown,
                },
                1 => {
                    let carry = self.carry();
                    self.sub(self.r[d], self.r[r], carry, true);
                }
                2 => {
                    let carry = self.carry();
                    self.r[d] = self.sub(self.r[d], self.r[r], carry, true);
                }
                _ => self.r[d] = self.add(self.r[d], self.r[r], false),
            },
            1 => match op >> 10 & 3 {
                0 => self.skip(self.r[d] == self.r[r]),
                1 => {
                    self.sub(self.r[d], self.r[r], false, false);
                }
                2 => self.r[d] = self.sub(self.r[d], self.r[r], false, false),
                _ => {
                    let carry = self.carry();
                    self.r[d] = self.add(self.r[d], self.r[r], carry);
                }
            },
            2 => match op >> 10 & 3 {
                0 => self.r[d] = self.logic(self.r[d] & self.r[r]),
                1 => self.r[d] = self.logic(self.r[d] ^ self.r[r]),
                2 => self.r[d] = self.logic(self.r[d] | self.r[r]),
                _ => self.r[d] = self.r[r],
            },
            3 => {
                self.sub(self.r[high], k, false, false);
            }
            4 => {
                let carry = self.carry();
                self.r[high] = self.sub(self.r[high], k, carry, true);
            }
            5 => self.r[high] = self.sub(self.r[high], k, false, false),
            6 => self.r[high] = self.logic(self.r[high] | k),
            7 => self.r[high] = self.logic(self.r[high] & k),
            // LDD and STD with a displacement
            8 | 10 => {
                let far = op & 7 | op >> 7 & 0x18 | op >> 8 & 0x20;
                let at = self.pair(if op & 8 != 0 { Y } else { ZP }).wrapping_add(far);
                if op & 0x200 != 0 {
                    self.store(bus, at, self.r[d], 1);
                } else {
                    self.r[d] = self.load(bus, at, 1);
                }
                self.cycles += 1;
            }
            9 => did = self.nine(bus, op, d, r),
            11 => {
                let at = 0x20 + (op & 15 | op >> 5 & 0x30);
                if op & 0x800 != 0 {
                    self.store(bus, at, self.r[d], 0);
                } else {
                    self.r[d] = self.load(bus, at, 0);
                }
            }
            // RJMP and RCALL
            12 | 13 => {
                let far = ((op << 4) as i16 >> 4) as u16;
                if op & 0x1000 != 0 {
                    self.push_pc(bus, self.pc);
                    self.cycles += 1;
                }
                self.pc = self.pc.wrapping_add(far) % WORDS as u16;
                self.cycles += 1;
            }
            14 => self.r[high] = k,
            _ => match op >> 10 & 3 {
                // Branches on a bit of the status register
                way @ (0 | 1) => {
                    if (self.sreg >> (op & 7) & 1 != 0) == (way == 0) {
                        let far = ((op << 6) as i16 >> 9) as u16;
                        self.pc = self.pc.wrapping_add(far) % WORDS as u16;
                        self.cycles += 1;
                    }
                }
                _ if op & 8 != 0 => did = Did::Unknown,
                2 => {
                    let bit = 1 << (op & 7);
                    if op & 0x200 != 0 {
                        put(&mut self.sreg, T, self.r[d] & bit != 0);
                    } else if self.sreg & T != 0 {
                        self.r[d] |= bit;
                    } else {
                        self.r[d] &= !bit;
                    }
                }
                _ => {
                    let set = self.r[d] >> (op & 7) & 1 != 0;
                    self.skip(set == (op & 0x200 != 0));
                }
            },
        }
        self.cycles += 1;
        did
    }

    fn nine(&mut self, bus: &mut impl Data, op: u16, d: usize, r: usize) -> Did {
        match op >> 8 & 15 {
            0 | 1 => return self.fetch(bus, op, d),
            2 | 3 => return self.keep(bus, op, d),
            4 | 5 => return self.single(bus, op, d),
            // ADIW and SBIW
            way @ (6 | 7) => {
                let low = 24 + 2 * (op >> 4 & 3) as usize;
                let (old, by) = (self.pair(low), op & 15 | op >> 2 & 0x30);
                let new = if way == 6 {
                    old.wrapping_add(by)
                } else {
                    old.wrapping_sub(by)
                };
                let (over, out) = if way == 6 {
                    (!old & new, old & !new)
                } else {
                    (old & !new, new & !old)
                };
                self.set_pair(low, new);
                self.signs((new >> 8) as u8, over & 0x8000 != 0);
                put(&mut self.sreg, C, out & 0x8000 != 0);
                put(&mut self.sreg, Z, new == 0);
                self.cycles += 1;
            }
            // CBI, SBIC, SBI, SBIS
            way @ 8..12 => {
                let (at, bit) = (0x20 + (op >> 3 & 31), (op & 7) as u8);
                if way & 1 == 0 {
                    bus.bit(at, bit, way == 10, self.cycles + 1);
                    self.cycles += 1;
                } else {
                    let set = self.load(bus, at, 0) >> bit & 1 != 0;
                    self.skip(set == (way == 11));
                }
            }
            _ => {
                let value = self.r[d] as u16 * self.r[r] as u16;
                self.product(value, false);
            }
        }
        Did::Ran
    }

    /// The address of a load or store through X, Y or Z with its step.
    fn through(&mut self, how: u16) -> Option<u16> {
        let low = match how {
            1 | 2 => ZP,
            9 | 10 => Y,
            12..=14 => X,
            _ => return None,
        };
        let mut at = self.pair(low);
        if how & 3 == 2 {
            at = at.wrapping_sub(1);
            self.set_pair(low, at);
        } else if how & 3 == 1 {
            self.set_pair(low, at.wrapping_add(1));
        }
        Some(at)
    }

    /// LDS, LD, LPM and POP.
    fn fetch(&mut self, bus: &mut impl Data, op: u16, d: usize) -> Did {
        match op & 15 {
            0 => {
                let at = self.word(self.pc);
                self.pc += 1;
                self.r[d] = self.load(bus, at, 1);
            }
            how @ (4 | 5) => {
                let at = self.pair(ZP);
                self.r[d] = self.flash_byte(at);
                if how == 5 {
                    self.set_pair(ZP, at.wrapping_add(1));
                }
                self.cycles += 1;
            }
            15 => self.r[d] = self.pop(bus),
            how => {
                let Some(at) = self.through(how) else {
                    return Did::Unknown;
                };
                self.r[d] = self.load(bus, at, 1);
            }
        }
        self.cycles += 1;
        Did::Ran
    }

    /// STS, ST and PUSH.
    fn keep(&mut self, bus: &mut impl Data, op: u16, d: usize) -> Did {
        let value = self.r[d];
        match op & 15 {
            0 => {
                let at = self.word(self.pc);
                self.pc += 1;
                self.store(bus, at, value, 1);
            }
            15 => self.push(bus, value),
            how => {
                let Some(at) = self.through(how) else {
                    return Did::Unknown;
                };
                self.store(bus, at, value, 1);
            }
        }
        self.cycles += 1;
        Did::Ran
    }

    /// Instructions with one register, jumps and those without operands.
    fn single(&mut self, bus: &mut impl Data, op: u16, d: usize) -> Did {
        let value = self.r[d];
        match op & 15 {
            0 => {
                self.r[d] = self.logic(!value);
                self.sreg |= C;
            }
            1 => self.r[d] = self.sub(0, value, false, false),
            2 => self.r[d] = value.rotate_left(4),
            3 | 10 => {
                let up = op & 15 == 3;
                let new = if up {
                    value.wrapping_add(1)
                } else {
                    value.wrapping_sub(1)
                };
                self.signs(new, value == if up { 0x7f } else { 0x80 });
                put(&mut self.sreg, Z, new == 0);
                self.r[d] = new;
            }
            5 => self.r[d] = self.shifted(value & 0x80 | value >> 1, value & 1 != 0),
            6 => self.r[d] = self.shifted(value >> 1, value & 1 != 0),
            7 => {
                let top = (self.carry() as u8) << 7;
                self.r[d] = self.shifted(top | value >> 1, value & 1 != 0);
            }
            // BSET and BCLR
            8 if op & 0x100 == 0 => {
                let bit = 1 << (op >> 4 & 7);
                let on = op & 0x80 == 0;
                self.shadow = on && bit == I && self.sreg & I == 0;
                put(&mut self.sreg, bit, on);
            }
            8 => match op >> 4 & 15 {
                way @ (0 | 1) => {
                    self.pc = self.pop_pc(bus);
                    self.cycles += 3;
                    if way == 1 {
                        self.sreg |= I;
                        self.shadow = true;
                    }
                }
                8 => return Did::Sleep,
                9 => return Did::Break,
                10 => return Did::Watchdog,
                12 => {
                    self.r[0] = self.flash_byte(self.pair(ZP));
                    self.cycles += 2;
                }
                14 => return Did::Store,
                _ => return Did::Unknown,
            },
            // IJMP and ICALL
            9 if op & 0xf0 == 0 => {
                if op & 0x100 != 0 {
                    self.push_pc(bus, self.pc);
                    self.cycles += 1;
                }
                self.pc = self.pair(ZP) % WORDS as u16;
                self.cycles += 1;
            }
            // JMP and CALL
            way @ 12..=15 => {
                let to = self.word(self.pc);
                if way >= 14 {
                    self.push_pc(bus, self.pc + 1);
                    self.cycles += 1;
                }
                self.pc = to % WORDS as u16;
                self.cycles += 2;
            }
            _ => return Did::Unknown,
        }
        Did::Ran
    }
}

#[cfg(test)]
mod tests {
    //! Flags and cycles as the AVR Instruction Set Manual (DS40002198) gives them.
    use super::*;

    struct Ram([u8; 0x900]);

    impl Data for Ram {
        fn read(&mut self, address: u16, _: u64) -> u8 {
            self.0[address as usize]
        }
        fn write(&mut self, address: u16, value: u8, _: u64) {
            self.0[address as usize] = value;
        }
        fn bit(&mut self, address: u16, bit: u8, set: bool, _: u64) {
            let byte = &mut self.0[address as usize];
            *byte = *byte & !(1 << bit) | (set as u8) << bit;
        }
    }

    fn two(base: u16, d: u16, r: u16) -> u16 {
        base | (r & 16) << 5 | d << 4 | r & 15
    }

    fn ldi(d: u16, k: u8) -> u16 {
        0xe000 | (k as u16 & 0xf0) << 4 | (d - 16) << 4 | k as u16 & 15
    }

    fn with(code: &[u16]) -> (Core, Ram) {
        let mut core = Core::new();
        core.flash[..code.len()].copy_from_slice(code);
        (core, Ram([0; 0x900]))
    }

    /// The cycles that one instruction takes.
    fn one(core: &mut Core, ram: &mut Ram) -> u64 {
        let before = core.cycles;
        core.step(ram);
        core.cycles - before
    }

    fn flags(h: bool, v: bool, n: bool, z: bool, c: bool) -> u8 {
        (h as u8) << 5 | ((n != v) as u8) << 4 | (v as u8) << 3 | (n as u8) << 2 | (z as u8) << 1 | c as u8
    }

    #[test]
    fn every_sum_and_difference_has_its_flags() {
        // ADD, ADC, SUB, SBC, CP, CPC: all values with and without the carry and zero before.
        for (code, subtract, carries, keeps) in [
            (0x0c00, false, false, true),
            (0x1c00, false, true, true),
            (0x1800, true, false, true),
            (0x0800, true, true, true),
            (0x1400, true, false, false),
            (0x0400, true, true, false),
        ] {
            let (mut core, mut ram) = with(&[two(code, 1, 2)]);
            for a in 0..=255u8 {
                for b in 0..=255u8 {
                    for before in [0, C | Z] {
                        (core.pc, core.sreg, core.r[1], core.r[2]) = (0, before, a, b);
                        assert_eq!(one(&mut core, &mut ram), 1);
                        let c = (carries && before & C != 0) as i32;
                        let (wide, signed, half) = if subtract {
                            let half = (a & 15) as i32 - (b & 15) as i32 - c;
                            let signed = a as i8 as i32 - b as i8 as i32 - c;
                            (a as i32 - b as i32 - c, signed, half < 0)
                        } else {
                            let half = (a & 15) as i32 + (b & 15) as i32 + c;
                            let signed = a as i8 as i32 + b as i8 as i32 + c;
                            (a as i32 + b as i32 + c, signed, half > 15)
                        };
                        let value = wide as u8;
                        // SBC and CPC keep a zero, they do not make one.
                        let chains = matches!(code, 0x0800 | 0x0400);
                        let zero = value == 0 && (!chains || before & Z != 0);
                        let over = !(-128..128).contains(&signed);
                        let want = flags(half, over, value & 0x80 != 0, zero, !(0..256).contains(&wide));
                        assert_eq!(core.sreg, want, "{code:#06x} {a} {b} {before}");
                        assert_eq!(core.r[1], if keeps { value } else { a });
                    }
                }
            }
        }
    }

    #[test]
    fn products_of_all_kinds() {
        // MUL, MULS, MULSU and FMUL with 0xC0 and 0x90.
        for (code, value, carry) in [
            (two(0x9c00, 16, 17), 0xc0u16 * 0x90, false),
            (0x0201, (-64i16 * -112) as u16, false),
            (0x0301, (-64i16 * 0x90) as u16, true),
            (0x0309, (0xc0u16 * 0x90) << 1, false),
        ] {
            let (mut core, mut ram) = with(&[code]);
            (core.r[16], core.r[17]) = (0xc0, 0x90);
            assert_eq!(one(&mut core, &mut ram), 2);
            assert_eq!(core.pair(0), value, "{code:#06x}");
            assert_eq!(core.sreg & C != 0, carry, "{code:#06x}");
        }
    }

    #[test]
    fn words_with_a_constant() {
        // ADIW r24, 63 and SBIW r24, 1.
        let (mut core, mut ram) = with(&[0x96cf, 0x9701, 0x9701]);
        core.set_pair(24, 0x7fff);
        assert_eq!(one(&mut core, &mut ram), 2);
        assert_eq!((core.pair(24), core.sreg), (0x803e, N | V));
        core.set_pair(24, 0x8000);
        core.step(&mut ram);
        assert_eq!((core.pair(24), core.sreg), (0x7fff, V | S));
        core.set_pair(24, 0);
        core.step(&mut ram);
        assert_eq!((core.pair(24), core.sreg), (0xffff, C | N | S));
    }

    #[test]
    fn shifts_and_single_registers() {
        for (code, from, to, want) in [
            (0x9406, 0x01, 0x00, C | Z | V | S),
            (0x9405, 0x81, 0xc0, C | N | S),
            (0x9407, 0x02, 0x81, N | V),
            (0x9403, 0x7f, 0x80, N | V),
            (0x940a, 0x80, 0x7f, V | S),
            (0x9401, 0x80, 0x80, N | V | C),
            (0x9400, 0x55, 0xaa, N | S | C),
        ] {
            let (mut core, mut ram) = with(&[code]);
            core.r[0] = from;
            core.sreg = if code == 0x9407 { C } else { 0 };
            core.step(&mut ram);
            assert_eq!((core.r[0], core.sreg), (to, want), "{code:#06x}");
        }
    }

    #[test]
    fn skips_pass_over_both_words() {
        // SBRS r0,0 and CPSE before LDS, STS, JMP and CALL.
        for long in [0x9000, 0x9200, 0x940c, 0x940e] {
            for skip in [0xfe00, two(0x1000, 0, 1)] {
                let (mut core, mut ram) = with(&[skip, long, 0x0123, 0]);
                core.r[0] = (skip == 0xfe00) as u8;
                core.r[1] = core.r[0];
                assert_eq!(one(&mut core, &mut ram), 3, "{long:#06x}");
                assert_eq!(core.pc, 3);
            }
        }
        let (mut core, mut ram) = with(&[0xfe00, 0, 0]);
        core.r[0] = 1;
        assert_eq!((one(&mut core, &mut ram), core.pc), (2, 2));
    }

    #[test]
    fn calls_stack_and_flash_bytes() {
        // LDI r16,0x42; PUSH r16; POP r17; CALL 8; RCALL +0; ...; at 8: RET; LPM r18,Z+
        let code = [ldi(16, 0x42), 0x930f, 0x911f, 0x940e, 8, 0xd000, 0x9125, 0, 0x9508];
        let (mut core, mut ram) = with(&code);
        let took: Vec<u64> = (0..6).map(|_| one(&mut core, &mut ram)).collect();
        assert_eq!(took, [1, 2, 2, 4, 4, 3]);
        assert_eq!((core.r[17], core.sp, core.pc), (0x42, 0x8fd, 6));
        core.set_pair(30, 1);
        assert_eq!(one(&mut core, &mut ram), 3);
        assert_eq!((core.r[18], core.pair(30)), (0xe4, 2));
    }

    #[test]
    fn an_interrupt_takes_four_cycles_and_sei_lets_one_instruction_run() {
        let (mut core, mut ram) = with(&[0x9478, 0, 0]);
        core.step(&mut ram);
        assert!(core.shadow && core.sreg & I != 0);
        core.step(&mut ram);
        assert!(!core.shadow);
        let before = core.cycles;
        core.interrupt(&mut ram, 2);
        assert_eq!(
            (core.cycles - before, core.pc, core.sreg & I, core.sp),
            (4, 2, 0, 0x8fd)
        );
        assert_eq!((ram.0[0x8ff], ram.0[0x8fe]), (2, 0));
    }
}
