//! Crash reports with the calls that led to them, worked out from the register windows.

use super::{Esp32, ROM_AT, ROM_END};
use crate::trace::{self, PLUMBING};
use silicon::chip::Severity;
use xtensa::cause;

/// Frames followed at most, and callers named in a report.
const FRAMES: usize = 24;
const NAMED: usize = 8;

impl Esp32 {
    /// An address with its function and line, if the program came with symbols.
    pub(super) fn place(&self, address: u32) -> String {
        trace::place(address, ROM_AT..ROM_END, &self.rom_symbols, &self.image)
    }

    /// Code addresses from the innermost frame outwards. Those after the first point into the call
    /// instruction. Frames whose registers are still in the register file have not been written to
    /// the stack yet.
    fn walk(&self, core: usize, pc: u32) -> Vec<u32> {
        let cpu = &self.cpu[core];
        let mut base = cpu.window_base as u32;
        let (mut a0, mut a1) = (cpu.a(0), cpu.a(1));
        let mut calls = vec![pc];
        let mut in_registers = true;
        while calls.len() < FRAMES {
            // The top bits say by how many groups of four the call moved the window; the return
            // address has those of the code region instead.
            let groups = a0 >> 30;
            let back = a0 & 0x3fff_ffff | 0x4000_0000;
            if groups == 0 || self.bus.inspect(core, back, 1).is_none() {
                break;
            }
            calls.push(back - 3);
            base = base.wrapping_sub(groups) & 15;
            in_registers &= cpu.window_start >> base & 1 != 0;
            (a0, a1) = if in_registers {
                let first = 4 * base as usize;
                (cpu.registers[first], cpu.registers[first + 1])
            } else {
                // The base save area below the stack pointer of the callee.
                let word = |below: u32| self.bus.inspect(core, a1.wrapping_sub(below), 4);
                match (word(16), word(12)) {
                    (Some(a0), Some(a1)) => (a0, a1),
                    _ => break,
                }
            };
        }
        calls
    }

    /// The program's own handler then runs, as on hardware.
    pub(super) fn report_fault(&mut self, core: usize, pc: u32, cause: u32, value: u32) {
        let what = match cause {
            cause::ILLEGAL => "illegal instruction",
            2 => "instruction fetch error",
            cause::LOAD_STORE_ERROR => "load or store error: only whole words can be accessed there",
            cause::DIVIDE_BY_ZERO => "integer divide by zero",
            cause::ALIGNMENT => "misaligned load or store",
            cause::FETCH_PROHIBITED => "instruction fetch from an address with nothing behind it",
            cause::LOAD_PROHIBITED => "load from an address with nothing behind it",
            cause::STORE_PROHIBITED => "store to an address with nothing behind it",
            _ => return,
        };
        let with_address = [
            cause::LOAD_STORE_ERROR,
            cause::ALIGNMENT,
            cause::LOAD_PROHIBITED,
            cause::STORE_PROHIBITED,
        ];
        let address = match with_address.contains(&cause) {
            true => format!(" {value:#010x}"),
            false => String::new(),
        };
        self.report_crash(core, pc, format!("{what}{address}"));
    }

    pub(super) fn report_break(&mut self, core: usize, pc: u32) {
        self.report_crash(core, pc, "breakpoint without a debugger".into());
    }

    fn report_crash(&mut self, core: usize, pc: u32, mut what: String) {
        let mut calls = self.walk(core, pc);
        let plumbing = |pc| self.image.lookup(pc).is_some_and(|(name, _)| PLUMBING.contains(&name));
        while calls.len() > 1 && plumbing(calls[0]) {
            what = "the program gave up (abort)".into();
            calls.remove(0);
        }
        let mut message = format!("{what}, in {}", self.place(calls[0]));
        for (index, &call) in calls[1..].iter().take(NAMED).enumerate() {
            message += if index == 0 { "; called from " } else { " < " };
            message += &self.place(call);
        }
        let s = &mut self.bus.s;
        s.now = s.now.max(self.bus.clock.time(self.cpu[core].cycles));
        s.pc = calls[0];
        s.report(Severity::Error, "crash", message);
    }
}
