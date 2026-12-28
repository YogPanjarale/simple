//! From instruction words to [`Instr`]. A 16-bit instruction becomes the 24-bit one it stands
//! for, so that execution knows only one form.
//!
//! In the register fields `d` is where the result goes and `s` and `t` are the operands in the
//! order of the assembler. Offsets of branches, jumps and loops count from the instruction.

use crate::Config;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binary {
    Add,
    /// The first operand is shifted left by 1 to 3 before adding or subtracting.
    AddShifted(u8),
    Sub,
    SubShifted(u8),
    And,
    Or,
    Xor,
    Min,
    Max,
    MinUnsigned,
    MaxUnsigned,
    LessThan,
    LessThanUnsigned,
    Multiply,
    MultiplyHigh,
    MultiplyHighUnsigned,
    Multiply16,
    Multiply16Unsigned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Division {
    Quotient,
    QuotientUnsigned,
    Remainder,
    RemainderUnsigned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unary {
    Negate,
    Absolute,
    /// NSA: how far the value can be shifted left without changing its sign.
    NormalizeShift,
    LeadingZeros,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shift {
    Left,
    Right,
    RightArithmetic,
}

/// How SSR, SSL, SSA8L and SSA8B make a shift amount of a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftSource {
    Right,
    Left,
    ByteLittleEndian,
    ByteBigEndian,
}

/// The condition of MOVEQZ and its relatives, of a register against zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    Zero,
    NotZero,
    Negative,
    NotNegative,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compare {
    Equal,
    NotEqual,
    Less,
    GreaterEqual,
    LessUnsigned,
    GreaterEqualUnsigned,
    /// No bit of the mask is set.
    None,
    Any,
    All,
    NotAll,
    /// The bit whose number is in the second operand.
    BitClear,
    BitSet,
}

/// What the count of LOOPNEZ and LOOPGTZ has to be for the loop to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopCondition {
    NotZero,
    Positive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BooleanOp {
    And,
    AndNot,
    Or,
    OrNot,
    Xor,
}

/// R?TLB0 and so on, for instructions or data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlbOp {
    ReadPage,
    ReadAttribute,
    Probe,
    Write,
    Invalidate,
}

/// What MAC16 does with the product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accumulate {
    SetUnsigned,
    Set,
    Add,
    Subtract,
}

/// Half of an address register or of a MAC16 register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Factor {
    pub mac_register: bool,
    pub number: u8,
    pub high: bool,
}

/// The load beside a MAC16 operation: `s` moves by `step` first, then `m` is loaded from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacLoad {
    pub m: u8,
    pub s: u8,
    pub step: i8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatBinary {
    Add,
    Sub,
    Multiply,
    MultiplyAdd,
    MultiplySub,
    /// MADDN.S, which rounds to nearest whatever the mode.
    MultiplyAddNearest,
    DivideStep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatUnary {
    Move,
    Absolute,
    Negate,
    Div0,
    Recip0,
    Sqrt0,
    Rsqrt0,
    Nexp01,
    MksAdj,
    MkdAdj,
    AddExp,
    AddExpM,
}

/// The rounding modes, numbered as in FCR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Zero,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatCompare {
    Unordered,
    Equal,
    UnorderedEqual,
    Less,
    UnorderedLess,
    LessEqual,
    UnorderedLessEqual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatOffset {
    Immediate(u32),
    Register(u8),
}

/// Instructions that need the floating point unit. `d`, `s` and `t` are its registers, `ar` and
/// `address` are address registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Float {
    Binary {
        op: FloatBinary,
        d: u8,
        s: u8,
        t: u8,
    },
    Unary {
        op: FloatUnary,
        d: u8,
        s: u8,
    },
    /// The value times 2^`scale`, as an integer.
    ToInteger {
        rounding: Rounding,
        unsigned: bool,
        ar: u8,
        s: u8,
        scale: u8,
    },
    /// The integer divided by 2^`scale`.
    FromInteger {
        unsigned: bool,
        d: u8,
        ar: u8,
        scale: u8,
    },
    Constant {
        d: u8,
        index: u8,
    },
    ToRegister {
        ar: u8,
        s: u8,
    },
    FromRegister {
        d: u8,
        ar: u8,
    },
    Compare {
        op: FloatCompare,
        boolean: u8,
        s: u8,
        t: u8,
    },
    MoveIf {
        when: Condition,
        d: u8,
        s: u8,
        ar: u8,
    },
    MoveIfBoolean {
        when: bool,
        d: u8,
        s: u8,
        boolean: u8,
    },
    /// With `update` the access is at the address itself and the offset is added to it after.
    Load {
        d: u8,
        address: u8,
        offset: FloatOffset,
        update: bool,
    },
    Store {
        s: u8,
        address: u8,
        offset: FloatOffset,
        update: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instr {
    Illegal,
    /// Real instructions that are not simulated, and what they are.
    Unmodelled(&'static str),
    /// Also the barriers and SIMCALL: nothing here is reordered, and the chips have nothing
    /// behind SIMCALL.
    Nop,
    MoveImmediate {
        d: u8,
        value: u32,
    },
    Move {
        d: u8,
        s: u8,
    },
    Binary {
        op: Binary,
        d: u8,
        s: u8,
        t: u8,
    },
    AddImmediate {
        d: u8,
        s: u8,
        value: u32,
    },
    Unary {
        op: Unary,
        d: u8,
        s: u8,
    },
    Divide {
        op: Division,
        d: u8,
        s: u8,
        t: u8,
    },
    Extract {
        d: u8,
        s: u8,
        shift: u8,
        mask: u32,
    },
    ShiftImmediate {
        op: Shift,
        d: u8,
        s: u8,
        amount: u8,
    },
    /// Shifts by SAR.
    Shift {
        op: Shift,
        d: u8,
        s: u8,
    },
    /// SRC: the low word of `s` and `t` in a row, shifted right by SAR.
    ShiftPair {
        d: u8,
        s: u8,
        t: u8,
    },
    SetShift {
        from: ShiftSource,
        s: u8,
    },
    SetShiftImmediate {
        amount: u8,
    },
    MoveIf {
        when: Condition,
        d: u8,
        s: u8,
        t: u8,
    },
    MoveIfBoolean {
        when: bool,
        d: u8,
        s: u8,
        boolean: u8,
    },
    /// `bit` is the number of the sign bit.
    SignExtend {
        d: u8,
        s: u8,
        bit: u8,
    },
    Clamp {
        d: u8,
        s: u8,
        bit: u8,
    },

    /// L32R; the offset counts from the address of the instruction, rounded up to a word.
    LoadLiteral {
        d: u8,
        offset: u32,
    },
    /// `ordered` stands for L32AI and S32RI, which insist on an aligned address.
    Load {
        d: u8,
        s: u8,
        offset: u32,
        size: u8,
        signed: bool,
        ordered: bool,
    },
    Store {
        t: u8,
        s: u8,
        offset: u32,
        size: u8,
        ordered: bool,
    },
    CompareAndSwap {
        t: u8,
        s: u8,
        offset: u32,
    },
    /// LDDR32.P and SDDR32.P: between memory and the register DDR.
    LoadDebugData {
        s: u8,
    },
    StoreDebugData {
        s: u8,
    },

    Branch {
        when: Compare,
        s: u8,
        t: u8,
        offset: u32,
    },
    BranchImmediate {
        when: Compare,
        s: u8,
        value: u32,
        offset: u32,
    },
    BranchBoolean {
        when: bool,
        boolean: u8,
        offset: u32,
    },
    Jump {
        offset: u32,
    },
    JumpRegister {
        s: u8,
    },
    /// The window moves by `window` times four registers at the ENTRY of the function. The offset
    /// counts from the word that holds the instruction.
    Call {
        window: u8,
        offset: u32,
    },
    CallRegister {
        window: u8,
        s: u8,
    },
    Entry {
        s: u8,
        frame: u32,
    },
    WindowedReturn,
    MoveStackPointer {
        d: u8,
        s: u8,
    },
    RotateWindow {
        by: i8,
    },
    /// Without a condition the loop runs at least once.
    Loop {
        when: Option<LoopCondition>,
        s: u8,
        offset: u32,
    },

    ReturnFromException,
    ReturnFromDoubleException,
    ReturnFromOverflow,
    ReturnFromUnderflow,
    ReturnFromInterrupt {
        level: u8,
    },
    SystemCall,
    Break {
        narrow: bool,
    },
    SetInterruptLevel {
        d: u8,
        level: u8,
    },
    WaitForInterrupt {
        level: u8,
    },
    ReadSpecial {
        d: u8,
        number: u8,
    },
    WriteSpecial {
        s: u8,
        number: u8,
    },
    ExchangeSpecial {
        t: u8,
        number: u8,
    },
    ReadUser {
        d: u8,
        number: u8,
    },
    WriteUser {
        s: u8,
        number: u8,
    },
    ReadExternal {
        d: u8,
        s: u8,
    },
    WriteExternal {
        s: u8,
        t: u8,
    },
    Tlb {
        op: TlbOp,
        data: bool,
        t: u8,
        s: u8,
    },

    Boolean {
        op: BooleanOp,
        d: u8,
        s: u8,
        t: u8,
    },
    /// ANY4, ANY8, ALL4 and ALL8.
    BooleanGroup {
        all: bool,
        d: u8,
        s: u8,
        count: u8,
    },
    Mac {
        op: Accumulate,
        first: Factor,
        second: Factor,
        load: Option<MacLoad>,
    },
    MacLoadOnly(MacLoad),
    Float(Float),
}

/// An instruction with what the core has to know before it runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decoded {
    pub instr: Instr,
    /// Bytes.
    pub length: u8,
    /// Cycles, without those of a taken branch.
    pub cost: u8,
    /// The highest group of four address registers that it uses, for the window check.
    pub group: u8,
}

/// The constants of BEQI and its relatives, section "Branch Immediate".
const B4: [u32; 16] = [u32::MAX, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256];
const B4_UNSIGNED: [u32; 16] = [32768, 65536, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256];

const DOUBLE: &str = "double-precision helper instruction";
const VECTOR: &str = "vector extension instruction";

fn sign_extend(value: u32, bits: u32) -> u32 {
    ((value << (32 - bits)) as i32 >> (32 - bits)) as u32
}

/// Bytes of an instruction from its first one.
pub fn length(first: u8, config: &Config) -> u32 {
    match first & 15 {
        0..=7 => 3,
        14 | 15 if config.lx7 => 4,
        _ => 2,
    }
}

/// Decodes an instruction. Bits of `word` after its end do not matter.
pub fn decode(word: u32, config: &Config) -> Decoded {
    let length = length(word as u8, config);
    let word = word & u32::MAX >> (32 - 8 * length);
    let fields = Fields {
        word,
        length,
        op0: word & 15,
        t: (word >> 4 & 15) as u8,
        s: (word >> 8 & 15) as u8,
        r: (word >> 12 & 15) as u8,
        op1: word >> 16 & 15,
        op2: word >> 20 & 15,
        config,
    };
    fields.decode()
}

/// The fields of the RRR format; the other formats join some of them.
struct Fields<'a> {
    word: u32,
    length: u32,
    op0: u32,
    t: u8,
    s: u8,
    r: u8,
    op1: u32,
    op2: u32,
    config: &'a Config,
}

impl Fields<'_> {
    fn decoded(&self, instr: Instr, cost: u8, registers: &[u8]) -> Decoded {
        Decoded {
            instr,
            length: self.length as u8,
            cost,
            group: registers.iter().max().map_or(0, |highest| highest / 4),
        }
    }

    fn illegal(&self) -> Decoded {
        self.decoded(Instr::Illegal, 1, &[])
    }

    fn imm8(&self) -> u32 {
        self.word >> 16 & 255
    }

    fn binary(&self, op: Binary, cost: u8) -> Decoded {
        let (d, s, t) = (self.r, self.s, self.t);
        self.decoded(Instr::Binary { op, d, s, t }, cost, &[d, s, t])
    }

    fn decode(&self) -> Decoded {
        let timing = &self.config.timing;
        let (t, s, r) = (self.t, self.s, self.r);
        match self.op0 {
            0 => match self.op1 {
                0 => self.group_0(),
                1 => self.group_1(),
                2 => self.group_2(),
                3 => self.group_3(),
                4 | 5 => {
                    let instr = Instr::Extract {
                        d: r,
                        s: t,
                        shift: s | (self.op1 as u8 & 1) << 4,
                        mask: (2 << self.op2) - 1,
                    };
                    self.decoded(instr, 1, &[r, t])
                }
                6 | 7 if self.config.lx7 => self.decoded(Instr::Unmodelled(VECTOR), 1, &[]),
                8 => self.float_indexed(),
                9 => {
                    // The offset of L32E and S32E is negative: -64 to -4.
                    let below = (r as u32 * 4).wrapping_sub(64);
                    match self.op2 {
                        0 => self.load(4, false, below, false),
                        4 => self.store(4, below, false),
                        // S32NB, a store that does not wait for earlier ones.
                        5 => self.store(4, r as u32 * 4, false),
                        _ => self.illegal(),
                    }
                }
                10 => self.float_arithmetic(),
                11 => self.float_compare(),
                14 | 15 if !self.config.lx7 => self.decoded(Instr::Unmodelled(DOUBLE), 1, &[t, s, r]),
                _ => self.illegal(),
            },
            1 => {
                let offset = 0xfffc_0000 | (self.word >> 8 & 0xffff) << 2;
                self.decoded(Instr::LoadLiteral { d: t, offset }, timing.load, &[t])
            }
            2 => self.with_immediate(),
            3 => {
                let offset = FloatOffset::Immediate(self.imm8() * 4);
                let update = r & 8 != 0;
                match r {
                    0 | 8 => self.float_load(t, offset, update, &[s]),
                    4 | 12 => self.float_store(t, offset, update, &[s]),
                    _ => self.illegal(),
                }
            }
            4 => match self.mac16() {
                Some(decoded) => decoded,
                None if self.config.lx7 => self.decoded(Instr::Unmodelled(VECTOR), 1, &[]),
                None => self.illegal(),
            },
            5 => {
                let window = t & 3;
                let offset = (sign_extend(self.word >> 6, 18) << 2).wrapping_add(4);
                self.decoded(Instr::Call { window, offset }, timing.call, &[4 * window])
            }
            6 => self.jumps(),
            7 => {
                let offset = sign_extend(self.imm8(), 8).wrapping_add(4);
                let when = match r & 7 {
                    0 => [Compare::None, Compare::Any],
                    1 => [Compare::Equal, Compare::NotEqual],
                    2 => [Compare::Less, Compare::GreaterEqual],
                    3 => [Compare::LessUnsigned, Compare::GreaterEqualUnsigned],
                    4 => [Compare::All, Compare::NotAll],
                    5 => [Compare::BitClear, Compare::BitSet],
                    // BBCI and BBSI, with the number of the bit in t and the lowest bit of r.
                    _ => {
                        let when = if r & 8 == 0 { Compare::None } else { Compare::Any };
                        return self.branch_immediate(when, 1 << (t | (r & 1) << 4), offset);
                    }
                }[r as usize >> 3];
                self.decoded(Instr::Branch { when, s, t, offset }, 1, &[s, t])
            }
            8 => self.load(4, false, r as u32 * 4, false),
            9 => self.store(4, r as u32 * 4, false),
            10 => self.binary(Binary::Add, 1),
            11 => {
                let value = if t == 0 { u32::MAX } else { t as u32 };
                self.decoded(Instr::AddImmediate { d: r, s, value }, 1, &[r, s])
            }
            12 if t < 8 => {
                // MOVI.N: -32 to 95.
                let value = (t as u32) << 4 | r as u32;
                let value = if value >= 96 { value.wrapping_sub(128) } else { value };
                self.decoded(Instr::MoveImmediate { d: s, value }, 1, &[s])
            }
            12 => {
                let when = if t & 4 == 0 { Compare::Equal } else { Compare::NotEqual };
                self.branch_immediate(when, 0, ((t as u32 & 3) << 4 | r as u32) + 4)
            }
            13 => match (r, t, s) {
                (0, _, _) => self.decoded(Instr::Move { d: t, s }, 1, &[t, s]),
                (15, 0, 0) => self.decoded(Instr::JumpRegister { s: 0 }, timing.ret, &[]),
                (15, 1, 0) => self.decoded(Instr::WindowedReturn, timing.ret, &[]),
                (15, 2, _) => self.decoded(Instr::Break { narrow: true }, 1, &[]),
                (15, 3, 0) => self.decoded(Instr::Nop, 1, &[]),
                _ => self.illegal(),
            },
            _ if self.config.lx7 => self.decoded(Instr::Unmodelled(VECTOR), 1, &[]),
            _ => self.illegal(),
        }
    }

    fn group_0(&self) -> Decoded {
        let timing = &self.config.timing;
        let (t, s, r) = (self.t, self.s, self.r);
        match self.op2 {
            0 => match r {
                0 => match (t, s) {
                    (8, 0) => self.decoded(Instr::JumpRegister { s: 0 }, timing.ret, &[]),
                    (9, 0) => self.decoded(Instr::WindowedReturn, timing.ret, &[]),
                    (10, _) => self.decoded(Instr::JumpRegister { s }, timing.jump, &[s]),
                    (12.., _) => {
                        let window = t & 3;
                        self.decoded(Instr::CallRegister { window, s }, timing.call, &[s, 4 * window])
                    }
                    _ => self.illegal(),
                },
                1 => self.decoded(Instr::MoveStackPointer { d: t, s }, 1, &[t, s]),
                2 if s == 0 => match t {
                    // ISYNC, RSYNC, ESYNC, DSYNC, EXCW, MEMW, EXTW
                    0..=3 | 8 | 12 | 13 => self.decoded(Instr::Nop, timing.sync, &[]),
                    15 => self.decoded(Instr::Nop, 1, &[]),
                    _ => self.illegal(),
                },
                3 => {
                    let instr = match (t, s) {
                        (0, 0) => Instr::ReturnFromException,
                        (0, 2) => Instr::ReturnFromDoubleException,
                        (0, 4) => Instr::ReturnFromOverflow,
                        (0, 5) => Instr::ReturnFromUnderflow,
                        (1, 2..=7) => Instr::ReturnFromInterrupt { level: s },
                        _ => return self.illegal(),
                    };
                    self.decoded(instr, timing.jump, &[])
                }
                4 => self.decoded(Instr::Break { narrow: false }, 1, &[]),
                5 if t == 0 && s == 0 => self.decoded(Instr::SystemCall, 1, &[]),
                // SIMCALL
                5 if t == 0 && s == 1 => self.decoded(Instr::Nop, 1, &[]),
                6 => self.decoded(Instr::SetInterruptLevel { d: t, level: s }, timing.special, &[t]),
                7 if t == 0 => self.decoded(Instr::WaitForInterrupt { level: s }, 1, &[]),
                7 if t == 14 => self.decoded(Instr::LoadDebugData { s }, timing.load, &[s]),
                7 if t == 15 => self.decoded(Instr::StoreDebugData { s }, timing.store, &[s]),
                8..=11 => {
                    let count = if r < 10 { 4 } else { 8 };
                    // Only whole groups; the rest of the field has no meaning.
                    let s = s & !(count - 1);
                    let all = r & 1 != 0;
                    self.decoded(Instr::BooleanGroup { all, d: t, s, count }, 1, &[])
                }
                _ => self.illegal(),
            },
            1 => self.binary(Binary::And, 1),
            // MOV is OR with the same register twice.
            2 if s == t => self.decoded(Instr::Move { d: r, s }, 1, &[r, s]),
            2 => self.binary(Binary::Or, 1),
            3 => self.binary(Binary::Xor, 1),
            4 => match r {
                0..=3 if t == 0 => {
                    let from = [
                        ShiftSource::Right,
                        ShiftSource::Left,
                        ShiftSource::ByteLittleEndian,
                        ShiftSource::ByteBigEndian,
                    ][r as usize];
                    self.decoded(Instr::SetShift { from, s }, 1, &[s])
                }
                4 if t < 2 => self.decoded(Instr::SetShiftImmediate { amount: s | t << 4 }, 1, &[]),
                6 => self.decoded(Instr::ReadExternal { d: t, s }, timing.special, &[s, t]),
                7 => self.decoded(Instr::WriteExternal { s, t }, timing.special, &[s, t]),
                8 if s == 0 => {
                    let by = sign_extend(t as u32, 4) as i8;
                    self.decoded(Instr::RotateWindow { by }, 1, &[])
                }
                14 => self.unary(Unary::NormalizeShift, t, s),
                15 => self.unary(Unary::LeadingZeros, t, s),
                _ => self.illegal(),
            },
            5 => {
                let op = match r & 7 {
                    3 => TlbOp::ReadPage,
                    4 if t == 0 => TlbOp::Invalidate,
                    5 => TlbOp::Probe,
                    6 => TlbOp::Write,
                    7 => TlbOp::ReadAttribute,
                    _ => return self.illegal(),
                };
                let data = r & 8 != 0;
                self.decoded(Instr::Tlb { op, data, t, s }, timing.special, &[s, t])
            }
            6 if s == 0 => self.unary(Unary::Negate, r, t),
            6 if s == 1 => self.unary(Unary::Absolute, r, t),
            8 => self.binary(Binary::Add, 1),
            9..=11 => self.binary(Binary::AddShifted(self.op2 as u8 - 8), 1),
            12 => self.binary(Binary::Sub, 1),
            13..=15 => self.binary(Binary::SubShifted(self.op2 as u8 - 12), 1),
            _ => self.illegal(),
        }
    }

    fn unary(&self, op: Unary, d: u8, s: u8) -> Decoded {
        self.decoded(Instr::Unary { op, d, s }, 1, &[d, s])
    }

    /// Shifts, XSR and the 16-bit multiplications.
    fn group_1(&self) -> Decoded {
        let timing = &self.config.timing;
        let (t, s, r) = (self.t, self.s, self.r);
        let fifth_bit = (self.op2 as u8 & 1) << 4;
        let by_constant = |op, from, amount| {
            self.decoded(
                Instr::ShiftImmediate {
                    op,
                    d: r,
                    s: from,
                    amount,
                },
                1,
                &[r, from],
            )
        };
        let by_sar = |op, from| self.decoded(Instr::Shift { op, d: r, s: from }, 1, &[r, from]);
        match self.op2 {
            0 | 1 => by_constant(Shift::Left, s, 32 - (t | fifth_bit)),
            2 | 3 => by_constant(Shift::RightArithmetic, t, s | fifth_bit),
            4 => by_constant(Shift::Right, t, s),
            6 => {
                let number = (self.word >> 8) as u8;
                // Number 226 is INTERRUPT to read and INTSET to write; XSR has no meaning for it.
                if number == 226 {
                    return self.illegal();
                }
                self.decoded(Instr::ExchangeSpecial { t, number }, timing.special, &[t])
            }
            8 => self.decoded(Instr::ShiftPair { d: r, s, t }, 1, &[r, s, t]),
            9 if s == 0 => by_sar(Shift::Right, t),
            10 if t == 0 => by_sar(Shift::Left, s),
            11 if s == 0 => by_sar(Shift::RightArithmetic, t),
            12 => self.binary(Binary::Multiply16Unsigned, timing.multiply),
            13 => self.binary(Binary::Multiply16, timing.multiply),
            _ => self.illegal(),
        }
    }

    /// Booleans, multiplication and division.
    fn group_2(&self) -> Decoded {
        let timing = &self.config.timing;
        let (d, s, t) = (self.r, self.s, self.t);
        let boolean = |op| self.decoded(Instr::Boolean { op, d, s, t }, 1, &[]);
        let divide = |op| self.decoded(Instr::Divide { op, d, s, t }, timing.divide, &[d, s, t]);
        match self.op2 {
            0 => boolean(BooleanOp::And),
            1 => boolean(BooleanOp::AndNot),
            2 => boolean(BooleanOp::Or),
            3 => boolean(BooleanOp::OrNot),
            4 => boolean(BooleanOp::Xor),
            6 if self.config.lx7 => self.binary(Binary::LessThanUnsigned, 1),
            7 if self.config.lx7 => self.binary(Binary::LessThan, 1),
            8 => self.binary(Binary::Multiply, timing.multiply),
            10 => self.binary(Binary::MultiplyHighUnsigned, timing.multiply_high),
            11 => self.binary(Binary::MultiplyHigh, timing.multiply_high),
            12 => divide(Division::QuotientUnsigned),
            13 => divide(Division::Quotient),
            14 => divide(Division::RemainderUnsigned),
            15 => divide(Division::Remainder),
            _ => self.illegal(),
        }
    }

    /// Special registers, minimum and maximum, conditional moves.
    fn group_3(&self) -> Decoded {
        let special = self.config.timing.special;
        let (t, s, r) = (self.t, self.s, self.r);
        let number = (self.word >> 8) as u8;
        let move_if = |when| self.decoded(Instr::MoveIf { when, d: r, s, t }, 1, &[r, s, t]);
        match self.op2 {
            0 => self.decoded(Instr::ReadSpecial { d: t, number }, special, &[t]),
            1 => self.decoded(Instr::WriteSpecial { s: t, number }, special, &[t]),
            2 => self.decoded(Instr::SignExtend { d: r, s, bit: t + 7 }, 1, &[r, s]),
            3 => self.decoded(Instr::Clamp { d: r, s, bit: t + 7 }, 1, &[r, s]),
            4 => self.binary(Binary::Min, 1),
            5 => self.binary(Binary::Max, 1),
            6 => self.binary(Binary::MinUnsigned, 1),
            7 => self.binary(Binary::MaxUnsigned, 1),
            8 => move_if(Condition::Zero),
            9 => move_if(Condition::NotZero),
            10 => move_if(Condition::Negative),
            11 => move_if(Condition::NotNegative),
            12 | 13 => {
                let instr = Instr::MoveIfBoolean {
                    when: self.op2 == 13,
                    d: r,
                    s,
                    boolean: t,
                };
                self.decoded(instr, 1, &[r, s])
            }
            14 => {
                let number = s << 4 | t;
                self.decoded(Instr::ReadUser { d: r, number }, special, &[r])
            }
            _ => self.decoded(Instr::WriteUser { s: t, number }, special, &[t]),
        }
    }

    fn load(&self, size: u8, signed: bool, offset: u32, ordered: bool) -> Decoded {
        let instr = Instr::Load {
            d: self.t,
            s: self.s,
            offset,
            size,
            signed,
            ordered,
        };
        self.decoded(instr, self.config.timing.load, &[self.s, self.t])
    }

    fn store(&self, size: u8, offset: u32, ordered: bool) -> Decoded {
        let instr = Instr::Store {
            t: self.t,
            s: self.s,
            offset,
            size,
            ordered,
        };
        self.decoded(instr, self.config.timing.store, &[self.s, self.t])
    }

    /// Loads and stores, MOVI, ADDI, ADDMI and S32C1I. The instructions for caches are missing
    /// because these cores have none of their own.
    fn with_immediate(&self) -> Decoded {
        let (t, s) = (self.t, self.s);
        let imm8 = self.imm8();
        let add = |value| self.decoded(Instr::AddImmediate { d: t, s, value }, 1, &[s, t]);
        match self.r {
            0 => self.load(1, false, imm8, false),
            1 => self.load(2, false, imm8 * 2, false),
            2 => self.load(4, false, imm8 * 4, false),
            4 => self.store(1, imm8, false),
            5 => self.store(2, imm8 * 2, false),
            6 => self.store(4, imm8 * 4, false),
            9 => self.load(2, true, imm8 * 2, false),
            10 => {
                let value = sign_extend((s as u32) << 8 | imm8, 12);
                self.decoded(Instr::MoveImmediate { d: t, value }, 1, &[t])
            }
            11 => self.load(4, false, imm8 * 4, true),
            12 => add(sign_extend(imm8, 8)),
            13 => add(sign_extend(imm8, 8) << 8),
            14 => {
                let offset = imm8 * 4;
                let instr = Instr::CompareAndSwap { t, s, offset };
                self.decoded(instr, self.config.timing.atomic, &[s, t])
            }
            15 => self.store(4, imm8 * 4, true),
            _ => self.illegal(),
        }
    }

    fn branch_immediate(&self, when: Compare, value: u32, offset: u32) -> Decoded {
        let instr = Instr::BranchImmediate {
            when,
            s: self.s,
            value,
            offset,
        };
        self.decoded(instr, 1, &[self.s])
    }

    /// J, ENTRY, the loops and the branches that compare with a constant.
    fn jumps(&self) -> Decoded {
        let timing = &self.config.timing;
        let (s, r) = (self.s, self.r);
        let short = sign_extend(self.imm8(), 8).wrapping_add(4);
        let imm12 = self.word >> 12;
        let zero = |when| self.branch_immediate(when, 0, sign_extend(imm12, 12).wrapping_add(4));
        let constant = |when| self.branch_immediate(when, B4[r as usize], short);
        let unsigned = |when| self.branch_immediate(when, B4_UNSIGNED[r as usize], short);
        match self.t {
            0 | 4 | 8 | 12 => {
                let offset = sign_extend(self.word >> 6, 18).wrapping_add(4);
                self.decoded(Instr::Jump { offset }, timing.jump, &[])
            }
            1 => zero(Compare::Equal),
            5 => zero(Compare::NotEqual),
            9 => zero(Compare::Less),
            13 => zero(Compare::GreaterEqual),
            2 => constant(Compare::Equal),
            6 => constant(Compare::NotEqual),
            10 => constant(Compare::Less),
            14 => constant(Compare::GreaterEqual),
            3 => self.decoded(Instr::Entry { s, frame: imm12 * 8 }, timing.entry, &[]),
            7 => match r {
                0 | 1 => {
                    let instr = Instr::BranchBoolean {
                        when: r == 1,
                        boolean: s,
                        offset: short,
                    };
                    self.decoded(instr, 1, &[])
                }
                8..=10 => {
                    let when = [None, Some(LoopCondition::NotZero), Some(LoopCondition::Positive)][r as usize - 8];
                    // The end of a loop lies ahead: its offset has no sign.
                    let offset = self.imm8() + 4;
                    self.decoded(Instr::Loop { when, s, offset }, timing.loop_setup, &[s])
                }
                _ => self.illegal(),
            },
            11 => unsigned(Compare::LessUnsigned),
            _ => unsigned(Compare::GreaterEqualUnsigned),
        }
    }

    fn mac16(&self) -> Option<Decoded> {
        let (t, s, r) = (self.t, self.s, self.r);
        let op = [
            Accumulate::SetUnsigned,
            Accumulate::Set,
            Accumulate::Add,
            Accumulate::Subtract,
        ][self.op1 as usize >> 2];
        let step = match self.op2 {
            0 | 4 | 8 => 4,
            1 | 5 | 9 => -4,
            _ => 0,
        };
        let load = MacLoad { m: r & 3, s, step };
        // Fields that an instruction does not use have to be zero.
        let defined = match self.op2 {
            0 | 1 => op == Accumulate::Add && r & 8 == 0 && t & 11 == 0,
            4 | 5 => op == Accumulate::Add && r & 8 == 0,
            8 | 9 => self.op1 == 0 && r & 12 == 0 && t == 0,
            2 => op != Accumulate::SetUnsigned && r & 11 == 0 && s == 0 && t & 11 == 0,
            3 => op != Accumulate::SetUnsigned && r == 0 && t & 11 == 0,
            6 => op != Accumulate::SetUnsigned && r & 11 == 0 && s == 0,
            7 => r == 0,
            _ => false,
        };
        if !defined {
            return None;
        }
        if self.op2 >= 8 {
            return Some(self.decoded(Instr::MacLoadOnly(load), 2, &[s]));
        }
        // The first factor may be M0 or M1, the second M2 or M3.
        let first_in_mac = matches!(self.op2, 0 | 1 | 2 | 4 | 5 | 6);
        let second_in_mac = matches!(self.op2, 0..=3);
        let first = Factor {
            mac_register: first_in_mac,
            number: if first_in_mac { r >> 2 & 1 } else { s },
            high: self.op1 & 1 != 0,
        };
        let second = Factor {
            mac_register: second_in_mac,
            number: if second_in_mac { 2 + (t >> 2 & 1) } else { t },
            high: self.op1 & 2 != 0,
        };
        let load = (step != 0).then_some(load);
        let used = [
            if first_in_mac { 0 } else { s },
            if second_in_mac { 0 } else { t },
            load.map_or(0, |load| load.s),
        ];
        let cost = if load.is_some() { 2 } else { 1 };
        let instr = Instr::Mac {
            op,
            first,
            second,
            load,
        };
        Some(self.decoded(instr, cost, &used))
    }

    fn float(&self, instr: Float, cost: u8, registers: &[u8]) -> Decoded {
        self.decoded(Instr::Float(instr), cost, registers)
    }

    fn float_load(&self, d: u8, offset: FloatOffset, update: bool, registers: &[u8]) -> Decoded {
        let instr = Float::Load {
            d,
            address: self.s,
            offset,
            update,
        };
        self.float(instr, self.config.timing.load, registers)
    }

    fn float_store(&self, s: u8, offset: FloatOffset, update: bool, registers: &[u8]) -> Decoded {
        let instr = Float::Store {
            s,
            address: self.s,
            offset,
            update,
        };
        self.float(instr, self.config.timing.store, registers)
    }

    /// LSX, LSXP, SSX and SSXP.
    fn float_indexed(&self) -> Decoded {
        let offset = FloatOffset::Register(self.t);
        let update = self.op2 & 1 != 0;
        match self.op2 {
            0 | 1 => self.float_load(self.r, offset, update, &[self.s, self.t]),
            4 | 5 => self.float_store(self.r, offset, update, &[self.s, self.t]),
            _ => self.illegal(),
        }
    }

    fn float_arithmetic(&self) -> Decoded {
        let cost = self.config.timing.float;
        let (t, s, r) = (self.t, self.s, self.r);
        let binary = |op| self.float(Float::Binary { op, d: r, s, t }, cost, &[]);
        let unary = |op| self.float(Float::Unary { op, d: r, s }, cost, &[]);
        let to_integer = |rounding, unsigned| {
            let instr = Float::ToInteger {
                rounding,
                unsigned,
                ar: r,
                s,
                scale: t,
            };
            self.float(instr, cost, &[r])
        };
        match self.op2 {
            0 => binary(FloatBinary::Add),
            1 => binary(FloatBinary::Sub),
            2 => binary(FloatBinary::Multiply),
            4 => binary(FloatBinary::MultiplyAdd),
            5 => binary(FloatBinary::MultiplySub),
            6 => binary(FloatBinary::MultiplyAddNearest),
            7 => binary(FloatBinary::DivideStep),
            8 => to_integer(Rounding::Nearest, false),
            9 => to_integer(Rounding::Zero, false),
            10 => to_integer(Rounding::Down, false),
            11 => to_integer(Rounding::Up, false),
            12 | 13 => {
                let instr = Float::FromInteger {
                    unsigned: self.op2 == 13,
                    d: r,
                    ar: s,
                    scale: t,
                };
                self.float(instr, cost, &[s])
            }
            14 => to_integer(Rounding::Zero, true),
            15 => match t {
                0 => unary(FloatUnary::Move),
                1 => unary(FloatUnary::Absolute),
                3 => self.float(Float::Constant { d: r, index: s }, 1, &[]),
                4 => self.float(Float::ToRegister { ar: r, s }, 1, &[r]),
                5 => self.float(Float::FromRegister { d: r, ar: s }, 1, &[s]),
                6 => unary(FloatUnary::Negate),
                7 => unary(FloatUnary::Div0),
                8 => unary(FloatUnary::Recip0),
                9 => unary(FloatUnary::Sqrt0),
                10 => unary(FloatUnary::Rsqrt0),
                11 => unary(FloatUnary::Nexp01),
                12 => unary(FloatUnary::MksAdj),
                13 => unary(FloatUnary::MkdAdj),
                14 => unary(FloatUnary::AddExp),
                15 => unary(FloatUnary::AddExpM),
                _ => self.illegal(),
            },
            _ => self.illegal(),
        }
    }

    fn float_compare(&self) -> Decoded {
        let (t, s, r) = (self.t, self.s, self.r);
        let compare = |op| {
            let instr = Float::Compare { op, boolean: r, s, t };
            self.float(instr, 1, &[])
        };
        let move_if = |when| self.float(Float::MoveIf { when, d: r, s, ar: t }, 1, &[t]);
        match self.op2 {
            1 => compare(FloatCompare::Unordered),
            2 => compare(FloatCompare::Equal),
            3 => compare(FloatCompare::UnorderedEqual),
            4 => compare(FloatCompare::Less),
            5 => compare(FloatCompare::UnorderedLess),
            6 => compare(FloatCompare::LessEqual),
            7 => compare(FloatCompare::UnorderedLessEqual),
            8 => move_if(Condition::Zero),
            9 => move_if(Condition::NotZero),
            10 => move_if(Condition::Negative),
            11 => move_if(Condition::NotNegative),
            12 | 13 => {
                let instr = Float::MoveIfBoolean {
                    when: self.op2 == 13,
                    d: r,
                    s,
                    boolean: t,
                };
                self.float(instr, 1, &[])
            }
            14 | 15 if !self.config.lx7 => self.decoded(Instr::Unmodelled(DOUBLE), 1, &[t, s, r]),
            _ => self.illegal(),
        }
    }
}
