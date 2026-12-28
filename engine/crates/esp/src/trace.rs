//! Crash reports with the calls that led to them. The programs have no frame pointers, so the call
//! stack is worked out from each function's entry code: how far it moves the stack pointer and
//! where it puts the return address.

use crate::soc::ROM_END;
use crate::{Esp, RESET_VECTOR};
use silicon::chip::Severity;
use silicon::elf::Image;
use std::ops::Range;

/// Frames followed at most, and callers named in a report.
const FRAMES: usize = 24;
const NAMED: usize = 8;

/// The functions inside `abort` and `assert`, which are of no interest in a report.
pub(crate) const PLUMBING: [&str; 6] = [
    "panic_abort",
    "esp_system_abort",
    "abort",
    "__assert_func",
    "_esp_error_check_failed",
    "task_wdt_timeout_abort",
];

/// The functions of a mask ROM from a list with an address and a name on each line.
pub(crate) fn rom_symbols(list: &'static str) -> Vec<(u32, &'static str)> {
    let symbol = |line: &'static str| {
        let (address, name) = line.split_once(' ')?;
        Some((u32::from_str_radix(address, 16).ok()?, name))
    };
    list.lines().filter_map(symbol).collect()
}

/// An address with its function and line, if the program came with symbols.
pub(crate) fn place(address: u32, rom: Range<u32>, rom_symbols: &[(u32, &'static str)], image: &Image) -> String {
    if rom.contains(&address) {
        let after = rom_symbols.partition_point(|symbol| symbol.0 <= address);
        let name = after.checked_sub(1).map_or("start", |index| rom_symbols[index].1);
        return format!("{address:#010x} {name} (ROM)");
    }
    let mut place = match image.lookup(address) {
        Some((name, offset)) => format!("{name}+{offset:#x}"),
        None => format!("{address:#010x}"),
    };
    if let Some(line) = image.line(address) {
        place += &format!(" ({}:{})", line.file, line.line);
    }
    place
}

fn bit(value: u32, from: u32, to: u32) -> i32 {
    ((value >> from & 1) << to) as i32
}

/// How far an instruction (16 or 32 bits in the low end) moves the stack pointer.
fn moves(instruction: u32) -> Option<i32> {
    let i = instruction;
    let sign = -bit(i, 12, 0);
    if i & 0xf_ffff == 0x1_0113 {
        // addi sp, sp, n
        Some(i as i32 >> 20)
    } else if i & 0xef83 == 0x6101 {
        // c.addi16sp
        Some(sign << 9 | bit(i, 6, 4) | bit(i, 5, 6) | bit(i, 4, 8) | bit(i, 3, 7) | bit(i, 2, 5))
    } else if i & 0xef83 == 0x0101 {
        // c.addi sp, n
        Some(sign << 5 | (i >> 2 & 31) as i32)
    } else {
        None
    }
}

impl Esp {
    /// A word of memory, read without any effect.
    fn word(&self, address: u32) -> Option<u32> {
        self.soc.inspect(address, 4)
    }

    /// First address of the function around `pc`.
    fn entry(&self, pc: u32) -> Option<u32> {
        if (RESET_VECTOR..ROM_END).contains(&pc) {
            let after = self.rom_symbols.partition_point(|symbol| symbol.0 <= pc);
            return Some(self.rom_symbols[after.checked_sub(1)?].0);
        }
        self.image.lookup(pc).map(|(_, offset)| pc - offset)
    }

    /// Registers (pc, ra, sp) of what an interrupt entry function interrupted. FreeRTOS keeps the
    /// stack pointer of the running task in its control block; the registers lie there
    /// (`RvExcFrame` of ESP-IDF: mepc, ra, sp).
    fn interrupted(&self, function: u32) -> Option<(u32, u32, u32)> {
        let symbol = |name| self.image.symbol(name).map(|symbol| symbol.address);
        symbol("_interrupt_handler").filter(|&address| address == function)?;
        let task = self.word(symbol("pxCurrentTCBs").or_else(|| symbol("pxCurrentTCB"))?)?;
        let frame = self.word(task)?;
        Some((self.word(frame)?, self.word(frame + 4)?, self.word(frame + 8)?))
    }

    /// One frame up, from `pc` in the function at `entry`: return address and stack pointer of the
    /// caller. `ra` is the register, which holds the return address until the function saves it.
    fn caller(&self, entry: u32, pc: u32, ra: Option<u32>, sp: u32) -> Option<(u32, u32)> {
        let (mut at, mut size, mut saved) = (entry, 0i32, None);
        while at < pc {
            let low = self.word(at & !3)? as u64;
            let high = self.word((at & !3) + 4).unwrap_or(0) as u64;
            let instruction = ((high << 32 | low) >> (8 * (at & 3))) as u32;
            let grows = moves(instruction).unwrap_or(0);
            let mut store = None;
            if instruction & 3 == 3 {
                at += 4;
                if instruction & 0x01ff_f07f == 0x0011_2023 {
                    // sw ra, n(sp)
                    store = Some((instruction >> 25 << 5 | instruction >> 7 & 31) as i32);
                }
            } else {
                at += 2;
                if instruction & 0xe07f == 0xc006 {
                    // c.swsp ra, n
                    store = Some(((instruction >> 9 & 15) << 2 | (instruction >> 7 & 3) << 6) as i32);
                }
            }
            // The stack shrinks again before a return; what follows belongs to another path that
            // still has its frame.
            if grows < 0 {
                size -= grows;
            }
            if let (Some(offset), None) = (store, saved) {
                saved = Some(offset - size);
            }
        }
        let top = sp.wrapping_add(size as u32);
        let ra = match saved {
            Some(offset) => self.word(top.wrapping_add(offset as u32))?,
            None => ra?,
        };
        Some((ra, top))
    }

    /// Code addresses from the innermost frame outwards. Those after the first point into the call
    /// instruction.
    fn walk(&self, pc: u32, ra: u32, sp: u32) -> Vec<u32> {
        let mut calls = vec![pc];
        let (mut pc, mut ra, mut sp) = (pc, Some(ra), sp);
        while calls.len() < FRAMES {
            let Some(entry) = self.entry(pc) else { break };
            if let Some((interrupted, its_ra, its_sp)) = self.interrupted(entry) {
                (pc, ra, sp) = (interrupted, Some(its_ra), its_sp);
                calls.push(pc);
                continue;
            }
            let Some((back, top)) = self.caller(entry, pc, ra, sp) else {
                break;
            };
            if back == 0 || top & 3 != 0 || self.entry(back).is_none() {
                break;
            }
            (pc, ra, sp) = (back - 2, None, top);
            calls.push(pc);
        }
        calls
    }

    /// "; called from a < b", or nothing if there are no callers to be found.
    fn callers(&self, calls: &[u32]) -> String {
        let mut text = String::new();
        for (index, &call) in calls.iter().skip(1).take(NAMED).enumerate() {
            text += if index == 0 { "; called from " } else { " < " };
            text += &self.place(call);
        }
        text
    }

    /// The callers of the instruction at `pc`, by the registers as they are.
    pub(crate) fn backtrace(&self, pc: u32) -> String {
        self.callers(&self.walk(pc, self.cpu.x[1], self.cpu.x[2]))
    }

    /// The program is at the entry of ESP-IDF's panic handler: reports what its description of
    /// the panic (`panic_info_t`) says.
    pub(crate) fn report_panic(&mut self) {
        let info = self.cpu.x[10];
        let field = |offset: u32| self.word(info.wrapping_add(offset)).unwrap_or(0);
        // `frame` and `reason` of panic_info_t.
        let (frame, reason) = (field(28), field(8));
        let register = |index: u32| self.word(frame.wrapping_add(4 * index)).unwrap_or(0);
        let variable = |name, size| {
            let symbol = self.image.symbol(name)?;
            self.soc.inspect(symbol.address, size)
        };
        let aborted = variable("g_panic_abort", 1) == Some(1);
        let details = variable("g_panic_abort_details", 4).unwrap_or(0);
        let mut what = self
            .string(if aborted { details } else { reason })
            .unwrap_or_else(|| "panic".into());
        // Load and store access faults have the address in mtval.
        if !aborted && matches!(self.cpu.mcause, 5 | 7) {
            what += &format!(" at address {:#010x}", self.cpu.mtval);
        }
        let mut calls = self.walk(register(0), register(1), register(2));
        let plumbing = |pc| self.image.lookup(pc).is_some_and(|(name, _)| PLUMBING.contains(&name));
        while calls.len() > 1 && plumbing(calls[0]) {
            calls.remove(0);
        }
        let message = format!("{what}, in {}{}", self.place(calls[0]), self.callers(&calls));
        self.soc.s.now = self.soc.clock.time(self.cpu.cycles);
        self.soc.s.pc = calls[0];
        self.soc.s.report(Severity::Error, "crash", message);
    }

    /// The C string at an address, on one line.
    fn string(&self, address: u32) -> Option<String> {
        let bytes: Vec<u8> = (0..200)
            .map_while(|index| self.soc.inspect(address.wrapping_add(index), 1))
            .map(|byte| byte as u8)
            .take_while(|&byte| byte != 0)
            .collect();
        let text = String::from_utf8_lossy(&bytes).trim().replace(['\n', '\r'], " ");
        (address != 0 && !text.is_empty()).then_some(text)
    }
}
