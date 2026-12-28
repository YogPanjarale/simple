//! The decoder against the disassembler of Espressif's toolchain (GNU binutils): each line of
//! `fixtures/objdump-*.txt` is an address, a word and what objdump makes of it there. The words
//! are random, a few for each instruction that turned up. Left out are RET and RETW with bits set
//! that have to be zero, RFI for levels that do not exist, and words that objdump calls LSI although
//! they do not have its opcode.

use xtensa::*;

/// Names of the special registers that programs reach through RSR, WSR and XSR.
const SPECIAL: &[(u8, &str)] = &[
    (0, "lbeg"),
    (1, "lend"),
    (2, "lcount"),
    (3, "sar"),
    (4, "br"),
    (5, "litbase"),
    (12, "scompare1"),
    (16, "acclo"),
    (17, "acchi"),
    (32, "m0"),
    (33, "m1"),
    (34, "m2"),
    (35, "m3"),
    (72, "windowbase"),
    (73, "windowstart"),
    (89, "mmid"),
    (95, "eraccess"),
    (96, "ibreakenable"),
    (97, "memctl"),
    (99, "atomctl"),
    (104, "ddr"),
    (128, "ibreaka0"),
    (129, "ibreaka1"),
    (144, "dbreaka0"),
    (145, "dbreaka1"),
    (160, "dbreakc0"),
    (161, "dbreakc1"),
    (176, "configid0"),
    (177, "epc1"),
    (178, "epc2"),
    (179, "epc3"),
    (180, "epc4"),
    (181, "epc5"),
    (182, "epc6"),
    (183, "epc7"),
    (192, "depc"),
    (194, "eps2"),
    (195, "eps3"),
    (196, "eps4"),
    (197, "eps5"),
    (198, "eps6"),
    (199, "eps7"),
    (208, "configid1"),
    (209, "excsave1"),
    (210, "excsave2"),
    (211, "excsave3"),
    (212, "excsave4"),
    (213, "excsave5"),
    (214, "excsave6"),
    (215, "excsave7"),
    (224, "cpenable"),
    (226, "interrupt"),
    (226, "intset"),
    (227, "intclear"),
    (228, "intenable"),
    (230, "ps"),
    (231, "vecbase"),
    (232, "exccause"),
    (233, "debugcause"),
    (234, "ccount"),
    (235, "prid"),
    (236, "icount"),
    (237, "icountlevel"),
    (238, "excvaddr"),
    (240, "ccompare0"),
    (241, "ccompare1"),
    (242, "ccompare2"),
    (244, "misc0"),
    (245, "misc1"),
    (246, "misc2"),
    (247, "misc3"),
];

const USER: &[(u8, &str)] = &[
    (230, "expstate"),
    (231, "threadptr"),
    (232, "fcr"),
    (233, "fsr"),
    (234, "f64r_lo"),
    (235, "f64r_hi"),
    (236, "f64s"),
];

fn number(names: &[(u8, &str)], name: &str) -> Option<u8> {
    names.iter().find(|entry| entry.1 == name).map(|entry| entry.0)
}

fn compare(when: Compare) -> &'static str {
    match when {
        Compare::Equal => "beq",
        Compare::NotEqual => "bne",
        Compare::Less => "blt",
        Compare::GreaterEqual => "bge",
        Compare::LessUnsigned => "bltu",
        Compare::GreaterEqualUnsigned => "bgeu",
        Compare::None => "bnone",
        Compare::Any => "bany",
        Compare::All => "ball",
        Compare::NotAll => "bnall",
        Compare::BitClear => "bbc",
        Compare::BitSet => "bbs",
    }
}

fn condition(when: Condition) -> &'static str {
    match when {
        Condition::Zero => "eqz",
        Condition::NotZero => "nez",
        Condition::Negative => "ltz",
        Condition::NotNegative => "gez",
    }
}

fn mac(op: Accumulate, first: Factor, second: Factor, load: Option<MacLoad>) -> String {
    let op = match op {
        Accumulate::SetUnsigned => "umul",
        Accumulate::Set => "mul",
        Accumulate::Add => "mula",
        Accumulate::Subtract => "muls",
    };
    let kind = |factor: Factor| if factor.mac_register { 'd' } else { 'a' };
    let half = |factor: Factor| if factor.high { 'h' } else { 'l' };
    let register = |factor: Factor| format!("{}{}", if factor.mac_register { 'm' } else { 'a' }, factor.number);
    let (step, loaded) = load.map_or(Default::default(), |MacLoad { m, s, step }| {
        let step = if step > 0 { ".ldinc" } else { ".lddec" };
        (step, format!("m{m} a{s} "))
    });
    format!(
        "{op}.{}{}.{}{}{step} {loaded}{} {}",
        kind(first),
        kind(second),
        half(first),
        half(second),
        register(first),
        register(second)
    )
}

fn float(instr: Float) -> String {
    let access = |name, f, address, offset, update| {
        let (index, offset) = match offset {
            FloatOffset::Immediate(offset) => ("i", format!("{offset}")),
            FloatOffset::Register(register) => ("x", format!("a{register}")),
        };
        let update = if update { "p" } else { "" };
        format!("{name}{index}{update} f{f} a{address} {offset}")
    };
    match instr {
        Float::Binary { op, d, s, t } => {
            let name = match op {
                FloatBinary::Add => "add",
                FloatBinary::Sub => "sub",
                FloatBinary::Multiply => "mul",
                FloatBinary::MultiplyAdd => "madd",
                FloatBinary::MultiplySub => "msub",
                FloatBinary::MultiplyAddNearest => "maddn",
                FloatBinary::DivideStep => "divn",
            };
            format!("{name}.s f{d} f{s} f{t}")
        }
        Float::Unary { op, d, s } => {
            let name = match op {
                FloatUnary::Move => "mov",
                FloatUnary::Absolute => "abs",
                FloatUnary::Negate => "neg",
                FloatUnary::Div0 => "div0",
                FloatUnary::Recip0 => "recip0",
                FloatUnary::Sqrt0 => "sqrt0",
                FloatUnary::Rsqrt0 => "rsqrt0",
                FloatUnary::Nexp01 => "nexp01",
                FloatUnary::MksAdj => "mksadj",
                FloatUnary::MkdAdj => "mkdadj",
                FloatUnary::AddExp => "addexp",
                FloatUnary::AddExpM => "addexpm",
            };
            format!("{name}.s f{d} f{s}")
        }
        Float::ToInteger {
            rounding,
            unsigned,
            ar,
            s,
            scale,
        } => {
            let name = match (rounding, unsigned) {
                (Rounding::Nearest, _) => "round",
                (Rounding::Zero, false) => "trunc",
                (Rounding::Zero, true) => "utrunc",
                (Rounding::Up, _) => "ceil",
                (Rounding::Down, _) => "floor",
            };
            format!("{name}.s a{ar} f{s} {scale}")
        }
        Float::FromInteger { unsigned, d, ar, scale } => {
            format!("{}float.s f{d} a{ar} {scale}", if unsigned { "u" } else { "" })
        }
        Float::Constant { d, index } => format!("const.s f{d} {index}"),
        Float::ToRegister { ar, s } => format!("rfr a{ar} f{s}"),
        Float::FromRegister { d, ar } => format!("wfr f{d} a{ar}"),
        Float::Compare { op, boolean, s, t } => {
            let name = match op {
                FloatCompare::Unordered => "un",
                FloatCompare::Equal => "oeq",
                FloatCompare::UnorderedEqual => "ueq",
                FloatCompare::Less => "olt",
                FloatCompare::UnorderedLess => "ult",
                FloatCompare::LessEqual => "ole",
                FloatCompare::UnorderedLessEqual => "ule",
            };
            format!("{name}.s b{boolean} f{s} f{t}")
        }
        Float::MoveIf { when, d, s, ar } => format!("mov{}.s f{d} f{s} a{ar}", condition(when)),
        Float::MoveIfBoolean { when, d, s, boolean } => {
            format!("mov{}.s f{d} f{s} b{boolean}", if when { "t" } else { "f" })
        }
        Float::Load {
            d,
            address,
            offset,
            update,
        } => access("ls", d, address, offset, update),
        Float::Store {
            s,
            address,
            offset,
            update,
        } => access("ss", s, address, offset, update),
    }
}

/// The instruction as objdump writes it, without commas and with plain unsigned numbers. `pc` is
/// where it stands.
fn text(instr: Instr, pc: u32) -> String {
    let to = |offset: u32| pc.wrapping_add(offset);
    match instr {
        Instr::Illegal | Instr::Unmodelled(_) => "illegal".into(),
        Instr::Nop => "nop".into(),
        Instr::MoveImmediate { d, value } => format!("movi a{d} {value}"),
        Instr::Move { d, s } => format!("mov a{d} a{s}"),
        Instr::Binary { op, d, s, t } => {
            let name = match op {
                Binary::Add => "add",
                Binary::AddShifted(by) => ["addx2", "addx4", "addx8"][by as usize - 1],
                Binary::Sub => "sub",
                Binary::SubShifted(by) => ["subx2", "subx4", "subx8"][by as usize - 1],
                Binary::And => "and",
                Binary::Or => "or",
                Binary::Xor => "xor",
                Binary::Min => "min",
                Binary::Max => "max",
                Binary::MinUnsigned => "minu",
                Binary::MaxUnsigned => "maxu",
                Binary::LessThan => "salt",
                Binary::LessThanUnsigned => "saltu",
                Binary::Multiply => "mull",
                Binary::MultiplyHigh => "mulsh",
                Binary::MultiplyHighUnsigned => "muluh",
                Binary::Multiply16 => "mul16s",
                Binary::Multiply16Unsigned => "mul16u",
            };
            format!("{name} a{d} a{s} a{t}")
        }
        Instr::AddImmediate { d, s, value } => format!("addi a{d} a{s} {value}"),
        Instr::Unary { op, d, s } => {
            let name = match op {
                Unary::Negate => "neg",
                Unary::Absolute => "abs",
                Unary::NormalizeShift => "nsa",
                Unary::LeadingZeros => "nsau",
            };
            format!("{name} a{d} a{s}")
        }
        Instr::Divide { op, d, s, t } => {
            let name = match op {
                Division::Quotient => "quos",
                Division::QuotientUnsigned => "quou",
                Division::Remainder => "rems",
                Division::RemainderUnsigned => "remu",
            };
            format!("{name} a{d} a{s} a{t}")
        }
        Instr::Extract { d, s, shift, mask } => format!("extui a{d} a{s} {shift} {}", mask.count_ones()),
        Instr::ShiftImmediate { op, d, s, amount } => {
            let name = match op {
                Shift::Left => "slli",
                Shift::Right => "srli",
                Shift::RightArithmetic => "srai",
            };
            format!("{name} a{d} a{s} {amount}")
        }
        Instr::Shift { op, d, s } => {
            let name = match op {
                Shift::Left => "sll",
                Shift::Right => "srl",
                Shift::RightArithmetic => "sra",
            };
            format!("{name} a{d} a{s}")
        }
        Instr::ShiftPair { d, s, t } => format!("src a{d} a{s} a{t}"),
        Instr::SetShift { from, s } => {
            let name = match from {
                ShiftSource::Right => "ssr",
                ShiftSource::Left => "ssl",
                ShiftSource::ByteLittleEndian => "ssa8l",
                ShiftSource::ByteBigEndian => "ssa8b",
            };
            format!("{name} a{s}")
        }
        Instr::SetShiftImmediate { amount } => format!("ssai {amount}"),
        Instr::MoveIf { when, d, s, t } => format!("mov{} a{d} a{s} a{t}", condition(when)),
        Instr::MoveIfBoolean { when, d, s, boolean } => {
            format!("mov{} a{d} a{s} b{boolean}", if when { "t" } else { "f" })
        }
        Instr::SignExtend { d, s, bit } => format!("sext a{d} a{s} {bit}"),
        Instr::Clamp { d, s, bit } => format!("clamps a{d} a{s} {bit}"),
        Instr::LoadLiteral { d, offset } => format!("l32r a{d} {}", (pc.wrapping_add(3) & !3).wrapping_add(offset)),
        Instr::Load {
            d,
            s,
            offset,
            size,
            signed,
            ordered,
        } => {
            let name = match (size, signed, ordered) {
                (1, false, false) => "l8ui",
                (2, false, false) => "l16ui",
                (2, true, false) => "l16si",
                (4, false, false) => "l32i",
                (4, false, true) => "l32ai",
                _ => "?",
            };
            format!("{name} a{d} a{s} {offset}")
        }
        Instr::Store {
            t,
            s,
            offset,
            size,
            ordered,
        } => {
            let name = match (size, ordered) {
                (1, false) => "s8i",
                (2, false) => "s16i",
                (4, false) => "s32i",
                (4, true) => "s32ri",
                _ => "?",
            };
            format!("{name} a{t} a{s} {offset}")
        }
        Instr::CompareAndSwap { t, s, offset } => format!("s32c1i a{t} a{s} {offset}"),
        Instr::LoadDebugData { s } => format!("lddr32.p a{s}"),
        Instr::StoreDebugData { s } => format!("sddr32.p a{s}"),
        Instr::Branch { when, s, t, offset } => format!("{} a{s} a{t} {}", compare(when), to(offset)),
        Instr::BranchImmediate {
            when: when @ (Compare::None | Compare::Any),
            s,
            value,
            offset,
        } => {
            assert!(value.is_power_of_two());
            let name = if when == Compare::None { "bbci" } else { "bbsi" };
            format!("{name} a{s} {} {}", value.trailing_zeros(), to(offset))
        }
        Instr::BranchImmediate {
            when,
            s,
            value: 0,
            offset,
        } => format!("{}z a{s} {}", compare(when), to(offset)),
        Instr::BranchImmediate { when, s, value, offset } => {
            format!("{}i a{s} {value} {}", compare(when), to(offset))
        }
        Instr::BranchBoolean { when, boolean, offset } => {
            format!("{} b{boolean} {}", if when { "bt" } else { "bf" }, to(offset))
        }
        Instr::Jump { offset } => format!("j {}", to(offset)),
        Instr::JumpRegister { s } => format!("jx a{s}"),
        Instr::Call { window, offset } => format!("call{} {}", 4 * window, (pc & !3).wrapping_add(offset)),
        Instr::CallRegister { window, s } => format!("callx{} a{s}", 4 * window),
        Instr::Entry { s, frame } => format!("entry a{s} {frame}"),
        Instr::WindowedReturn => "retw".into(),
        Instr::MoveStackPointer { d, s } => format!("movsp a{d} a{s}"),
        Instr::RotateWindow { by } => format!("rotw {}", by as u32),
        Instr::Loop { when, s, offset } => {
            let name = match when {
                None => "loop",
                Some(LoopCondition::NotZero) => "loopnez",
                Some(LoopCondition::Positive) => "loopgtz",
            };
            format!("{name} a{s} {}", to(offset))
        }
        Instr::ReturnFromException => "rfe".into(),
        Instr::ReturnFromDoubleException => "rfde".into(),
        Instr::ReturnFromOverflow => "rfwo".into(),
        Instr::ReturnFromUnderflow => "rfwu".into(),
        Instr::ReturnFromInterrupt { level } => format!("rfi {level}"),
        Instr::SystemCall => "syscall".into(),
        Instr::Break { narrow } => if narrow { "break.n" } else { "break" }.into(),
        Instr::SetInterruptLevel { d, level } => format!("rsil a{d} {level}"),
        Instr::WaitForInterrupt { level } => format!("waiti {level}"),
        Instr::ReadSpecial { d, number } => format!("rsr {number} a{d}"),
        Instr::WriteSpecial { s, number } => format!("wsr {number} a{s}"),
        Instr::ExchangeSpecial { t, number } => format!("xsr {number} a{t}"),
        Instr::ReadUser { d, number } => format!("rur {number} a{d}"),
        Instr::WriteUser { s, number } => format!("wur {number} a{s}"),
        Instr::ReadExternal { d, s } => format!("rer a{d} a{s}"),
        Instr::WriteExternal { s, t } => format!("wer a{t} a{s}"),
        Instr::Tlb { op, data, t, s } => {
            let side = if data { 'd' } else { 'i' };
            match op {
                TlbOp::ReadPage => format!("r{side}tlb0 a{t} a{s}"),
                TlbOp::ReadAttribute => format!("r{side}tlb1 a{t} a{s}"),
                TlbOp::Probe => format!("p{side}tlb a{t} a{s}"),
                TlbOp::Write => format!("w{side}tlb a{t} a{s}"),
                TlbOp::Invalidate => format!("i{side}tlb a{s}"),
            }
        }
        Instr::Boolean { op, d, s, t } => {
            let name = match op {
                BooleanOp::And => "andb",
                BooleanOp::AndNot => "andbc",
                BooleanOp::Or => "orb",
                BooleanOp::OrNot => "orbc",
                BooleanOp::Xor => "xorb",
            };
            format!("{name} b{d} b{s} b{t}")
        }
        Instr::BooleanGroup { all, d, s, count } => {
            let group: Vec<String> = (s..s + count).map(|b| format!("b{b}")).collect();
            format!("{}{count} b{d} {}", if all { "all" } else { "any" }, group.join(":"))
        }
        Instr::Mac {
            op,
            first,
            second,
            load,
        } => mac(op, first, second, load),
        Instr::MacLoadOnly(MacLoad { m, s, step }) => {
            format!("{} m{m} a{s}", if step > 0 { "ldinc" } else { "lddec" })
        }
        Instr::Float(instr) => float(instr),
    }
}

/// Brings a line of objdump to the form of [`text`]: several of its names are one instruction
/// here.
fn expected(line: &str, config: &Config) -> String {
    let line = line.replace(',', " ");
    let mut words = line.split_whitespace();
    let name = words.next().unwrap();
    let plain = match name.strip_suffix(".n") {
        Some(short) if name != "break.n" => short,
        _ => name,
    };
    let vector = ["ee.", "ld.qr", "st.qr", "mv.qr"]
        .iter()
        .any(|start| name.starts_with(start));
    let double = name.starts_with("f64") || matches!(name, "rf64r" | "wf64r");
    let plain = match plain {
        "nop" | "isync" | "rsync" | "esync" | "dsync" | "excw" | "memw" | "extw" | "simcall" => return "nop".into(),
        // Instructions of the debug mode, which a program cannot be in.
        ".byte" | "ill" | "rfdo" | "rfdd" => return "illegal".into(),
        _ if vector || double => return "illegal".into(),
        "ret" => return "jx a0".into(),
        // Their operands are for a debugger.
        "break" | "break.n" => return plain.into(),
        "addmi" => "addi",
        "l32e" => "l32i",
        "s32e" | "s32nb" => "s32i",
        _ => plain,
    };
    let mut out = match plain.split_once('.') {
        Some((access @ ("rsr" | "wsr" | "xsr"), register)) => match number(SPECIAL, register) {
            Some(number) => format!("{access} {number}"),
            None => panic!("{register} is missing in the table"),
        },
        Some((access @ ("rur" | "wur"), register)) => match number(USER, register) {
            Some(number) => format!("{access} {number}"),
            // State of the vector extension: decoded as any user register, illegal when it runs.
            None if config.lx7 => return access.into(),
            None => panic!("{register} is missing in the table"),
        },
        _ => plain.to_string(),
    };
    for word in words {
        let value = match (word.strip_prefix("0x"), word.strip_prefix('-')) {
            (Some(hex), _) => Some(u32::from_str_radix(hex, 16).unwrap()),
            (_, Some(digits)) => Some(digits.parse::<u32>().unwrap().wrapping_neg()),
            _ => word.parse().ok(),
        };
        out += &value.map_or(format!(" {word}"), |value| format!(" {value}"));
    }
    // The same register twice makes a move of an OR.
    match out.split(' ').collect::<Vec<_>>()[..] {
        ["or", d, s, t] if s == t => format!("mov {d} {s}"),
        _ => out,
    }
}

/// The highest group of four address registers that objdump names.
fn group(line: &str) -> u8 {
    let named = line
        .split([',', ' '])
        .filter_map(|word| word.strip_prefix('a')?.parse::<u8>().ok());
    let by_call = match line.split(' ').next().unwrap() {
        "call4" | "callx4" => 4,
        "call8" | "callx8" => 8,
        "call12" | "callx12" => 12,
        _ => 0,
    };
    named.chain([by_call]).max().unwrap() / 4
}

fn check(config: Config, listing: &str) {
    let mut known = 0;
    let mut wrong = Vec::new();
    for line in listing.lines() {
        let mut parts = line.splitn(3, ' ');
        let mut part = || parts.next().unwrap();
        let (address, digits, objdump) = (part(), part(), part());
        let pc = u32::from_str_radix(address, 16).unwrap();
        let word = u32::from_str_radix(digits, 16).unwrap();
        let decoded = decode(word, &config);
        let want = expected(objdump, &config);
        let have = text(decoded.instr, pc);
        // Which registers there are shows only when the instruction runs.
        let unnamed = match decoded.instr {
            // CONFIGID1 and PRID are for reading only.
            Instr::WriteSpecial { number: 208 | 235, .. } | Instr::ExchangeSpecial { number: 208 | 235, .. } => true,
            Instr::ReadSpecial { number, .. }
            | Instr::WriteSpecial { number, .. }
            | Instr::ExchangeSpecial { number, .. } => SPECIAL.iter().all(|entry| entry.0 != number),
            Instr::ReadUser { number, .. } | Instr::WriteUser { number, .. } => {
                USER.iter().all(|entry| entry.0 != number)
            }
            _ => false,
        };
        if want == "illegal" && unnamed {
            continue;
        }
        if want == "rur" || want == "wur" {
            assert!(have.starts_with(&want), "{line}: {have}");
            continue;
        }
        if have != want {
            wrong.push(format!("{line}: {have}"));
            continue;
        }
        if want == "illegal" {
            continue;
        }
        known += 1;
        // `add.n` and the like are written with six digits, too.
        let length = if word & 8 == 0 { 3 } else { 2 };
        assert_eq!(decoded.length, length, "{line}");
        // ENTRY has a check of its own.
        if !objdump.starts_with("entry") {
            assert_eq!(decoded.group, group(objdump), "{line}");
        }
        // Whatever follows a short instruction does not matter.
        assert_eq!(xtensa::decode(word | !0 << (8 * length), &config), decoded, "{line}");
    }
    let first = &wrong[..wrong.len().min(20)];
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), first.join("\n"));
    assert!(known > 800, "{known} instructions");
}

#[test]
fn esp32() {
    check(Config::ESP32, include_str!("fixtures/objdump-esp32.txt"));
}

#[test]
fn esp32s3() {
    check(Config::ESP32S3, include_str!("fixtures/objdump-esp32s3.txt"));
}

#[test]
fn unused_bits_of_mac16_loads_have_to_be_zero() {
    let instr = |word| decode(word, &Config::ESP32).instr;
    let load = MacLoad { m: 0, s: 2, step: 4 };
    assert_eq!(instr(0x80_0204), Instr::MacLoadOnly(load));
    // objdump falls back to LSI for these, which has another opcode.
    for word in [0x80_4204, 0x81_0204, 0x80_0214] {
        assert_eq!(instr(word), Instr::Illegal, "{word:06x}");
    }
}
