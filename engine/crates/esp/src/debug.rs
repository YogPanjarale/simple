//! The chip under a debugger.

use crate::soc::{FLASH_AT, ROM_END};
use crate::{Esp, RESET_VECTOR};
use silicon::chip::{Chip, Halt, Run, RunStop};
use silicon::core::{Bus, Processor};
use silicon::debug::{Debug, Layout};
use silicon::time::MS;

/// The number under which `register` gives the program counter; 0 to 31 are x0 to x31.
const PC: u8 = 32;

/// The registers that GDB's manual lists for RISC-V (appendix G, "RISC-V Features"), and of the
/// control registers those that describe a trap.
const LAYOUT: Layout = Layout {
    architecture: "riscv:rv32",
    features: &[
        (
            "org.gnu.gdb.riscv.cpu",
            &[
                ("zero", 0),
                ("ra", 1),
                ("sp", 2),
                ("gp", 3),
                ("tp", 4),
                ("t0", 5),
                ("t1", 6),
                ("t2", 7),
                ("fp", 8),
                ("s1", 9),
                ("a0", 10),
                ("a1", 11),
                ("a2", 12),
                ("a3", 13),
                ("a4", 14),
                ("a5", 15),
                ("a6", 16),
                ("a7", 17),
                ("s2", 18),
                ("s3", 19),
                ("s4", 20),
                ("s5", 21),
                ("s6", 22),
                ("s7", 23),
                ("s8", 24),
                ("s9", 25),
                ("s10", 26),
                ("s11", 27),
                ("t3", 28),
                ("t4", 29),
                ("t5", 30),
                ("t6", 31),
                ("pc", PC),
            ],
        ),
        (
            "org.gnu.gdb.riscv.csr",
            &[
                ("mstatus", 33),
                ("mtvec", 34),
                ("mepc", 35),
                ("mcause", 36),
                ("mtval", 37),
            ],
        ),
    ],
};

/// The largest access at an address that stays within a length.
fn piece(address: u32, length: usize) -> usize {
    match (address % 4, length) {
        (0, 4..) => 4,
        (0 | 2, 2..) => 2,
        _ => 1,
    }
}

impl Debug for Esp {
    fn layout(&self) -> &'static Layout {
        &LAYOUT
    }

    fn cores(&self) -> usize {
        1
    }

    fn attach(&mut self, attached: bool) {
        self.debugged = attached;
        if !attached {
            self.stop_at(&[]);
        }
    }

    fn register(&self, _core: usize, number: u8) -> Option<u32> {
        let cpu = &self.cpu;
        match number {
            PC => Some(cpu.pc),
            33 => Some(cpu.mstatus),
            34 => Some(cpu.mtvec),
            35 => Some(cpu.mepc),
            36 => Some(cpu.mcause),
            37 => Some(cpu.mtval),
            _ => cpu.register(number),
        }
    }

    fn set_register(&mut self, _core: usize, number: u8, value: u32) -> bool {
        let cpu = &mut self.cpu;
        match number {
            PC => cpu.set_pc(value),
            33 => cpu.mstatus = value,
            34 => cpu.mtvec = value,
            35 => cpu.mepc = value,
            36 => cpu.mcause = value,
            37 => cpu.mtval = value,
            _ => return cpu.set_register(number, value),
        }
        true
    }

    fn peek(&mut self, _core: usize, address: u32, bytes: &mut [u8]) -> bool {
        // A debugger's look is not the program's: what it brings up is not reported.
        let findings = self.soc.s.findings.len();
        (self.soc.cycle, self.soc.s.pc) = (self.cpu.cycles, self.cpu.pc);
        let mut done = 0;
        while done < bytes.len() {
            let at = address.wrapping_add(done as u32);
            let size = piece(at, bytes.len() - done);
            let value = match self.soc.inspect(at, size as u32) {
                Some(value) => value,
                None => match self.soc.read(at, size as u32) {
                    Ok((value, _)) => value,
                    Err(_) => break,
                },
            };
            bytes[done..done + size].copy_from_slice(&value.to_le_bytes()[..size]);
            done += size;
        }
        self.soc.s.findings.truncate(findings);
        done == bytes.len()
    }

    fn poke(&mut self, _core: usize, address: u32, bytes: &[u8]) -> bool {
        let findings = self.soc.s.findings.len();
        (self.soc.cycle, self.soc.s.pc) = (self.cpu.cycles, self.cpu.pc);
        let mut done = 0;
        while done < bytes.len() {
            let at = address.wrapping_add(done as u32);
            let size = piece(at, bytes.len() - done);
            let mut word = [0; 4];
            word[..size].copy_from_slice(&bytes[done..done + size]);
            // The mask ROM, and on the C3 its constants on the data bus, stay as they are.
            if (RESET_VECTOR..ROM_END).contains(&at) || (0x3ff0_0000..0x3ff2_0000).contains(&at) {
                break;
            }
            let written = match self.soc.memory(at) {
                Some(place) if place >= FLASH_AT => self.soc.mem.load(place, &word[..size]).is_ok(),
                _ => self.soc.write(at, size as u32, u32::from_le_bytes(word)).is_ok(),
            };
            if !written {
                break;
            }
            done += size;
        }
        self.soc.s.findings.truncate(findings);
        done == bytes.len()
    }

    fn stop_at(&mut self, addresses: &[u32]) {
        self.cpu.stop_at(addresses);
    }

    fn step(&mut self, _core: usize) -> Run {
        let done = RunStop::Halted {
            core: 0,
            by: Halt::Breakpoint,
        };
        if !self.powered {
            return Run {
                at: self.time,
                stop: done,
            };
        }
        self.single = true;
        // Far longer than any instruction; a processor that waits for an interrupt stays put.
        let run = self.run(self.time + MS);
        self.single = false;
        let stop = if run.stop == RunStop::Until { done } else { run.stop };
        Run { at: run.at, stop }
    }

    fn restart(&mut self) {
        self.reset(self.time, true);
        self.reset(self.time, false);
    }
}
