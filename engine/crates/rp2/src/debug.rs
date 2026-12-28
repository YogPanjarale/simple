//! The chip under a debugger.

use crate::{Rp2040, ROM_SIZE};
use silicon::chip::{Chip, Halt, Run, RunStop};
use silicon::core::Processor;
use silicon::debug::{Debug, Layout};
use silicon::time::MS;

const LAYOUT: Layout = Layout {
    architecture: "arm",
    features: &[
        (
            "org.gnu.gdb.arm.m-profile",
            &[
                ("r0", 0),
                ("r1", 1),
                ("r2", 2),
                ("r3", 3),
                ("r4", 4),
                ("r5", 5),
                ("r6", 6),
                ("r7", 7),
                ("r8", 8),
                ("r9", 9),
                ("r10", 10),
                ("r11", 11),
                ("r12", 12),
                ("sp", 13),
                ("lr", 14),
                ("pc", 15),
                ("xpsr", 16),
            ],
        ),
        ("org.gnu.gdb.arm.m-system", &[("msp", 17), ("psp", 18)]),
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

impl Debug for Rp2040 {
    fn layout(&self) -> &'static Layout {
        &LAYOUT
    }

    fn cores(&self) -> usize {
        self.cores.len()
    }

    fn attach(&mut self, attached: bool) {
        self.debugged = attached;
        if !attached {
            self.stop_at(&[]);
        }
    }

    fn register(&self, core: usize, number: u8) -> Option<u32> {
        self.cores[core].register(number)
    }

    fn set_register(&mut self, core: usize, number: u8, value: u32) -> bool {
        self.cores[core].set_register(number, value)
    }

    fn peek(&mut self, core: usize, address: u32, bytes: &mut [u8]) -> bool {
        self.soc.silent = true;
        let mut done = 0;
        while done < bytes.len() {
            let at = address.wrapping_add(done as u32);
            let size = piece(at, bytes.len() - done);
            // Memory first: a debugger wants to see the flash even while the chip cannot.
            let value = match self.soc.mem.read(at, size as u32) {
                Ok(value) => value,
                Err(_) => match self.soc.load(core, at, size as u32) {
                    Ok((value, _)) => value,
                    Err(_) => break,
                },
            };
            bytes[done..done + size].copy_from_slice(&value.to_le_bytes()[..size]);
            done += size;
        }
        self.soc.silent = false;
        done == bytes.len()
    }

    fn poke(&mut self, core: usize, address: u32, bytes: &[u8]) -> bool {
        if address >= ROM_SIZE && self.soc.mem.load(address, bytes).is_ok() {
            return true;
        }
        self.soc.silent = true;
        let mut done = 0;
        while done < bytes.len() {
            let at = address.wrapping_add(done as u32);
            let size = piece(at, bytes.len() - done);
            let mut word = [0; 4];
            word[..size].copy_from_slice(&bytes[done..done + size]);
            if at < ROM_SIZE || self.soc.store(core, at, size as u32, u32::from_le_bytes(word)).is_err() {
                break;
            }
            done += size;
        }
        self.soc.silent = false;
        done == bytes.len()
    }

    fn stop_at(&mut self, addresses: &[u32]) {
        for core in &mut self.cores {
            core.stop_at(addresses);
        }
    }

    fn step(&mut self, core: usize) -> Run {
        let done = RunStop::Halted {
            core: core as u8,
            by: Halt::Breakpoint,
        };
        if !self.powered || !self.runs(core) {
            return Run {
                at: self.time,
                stop: done,
            };
        }
        self.single = Some(core);
        // Far longer than any instruction, unless the clock stands still.
        let run = self.run(self.time + MS);
        self.single = None;
        let stop = if run.stop == RunStop::Until { done } else { run.stop };
        Run { at: run.at, stop }
    }

    fn restart(&mut self) {
        self.reset(self.time, true);
        self.reset(self.time, false);
    }
}
