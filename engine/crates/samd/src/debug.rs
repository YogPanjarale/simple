//! The chip under a debugger.

use crate::chip::Samd21;
use silicon::chip::{Chip, Halt, Run, RunStop};
use silicon::core::Processor;
use silicon::debug::{Debug, Layout};
use silicon::time::MS;

const CORE: (&str, &[(&str, u8)]) = (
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
);

const LAYOUT: Layout = Layout {
    architecture: "arm",
    features: &[CORE, ("org.gnu.gdb.arm.m-system", &[("msp", 17), ("psp", 18)])],
};

/// The largest access at an address that stays within a length.
fn piece(address: u32, length: usize) -> usize {
    match (address % 4, length) {
        (0, 4..) => 4,
        (0 | 2, 2..) => 2,
        _ => 1,
    }
}

impl Debug for Samd21 {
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
        self.cpu.register(number)
    }

    fn set_register(&mut self, _core: usize, number: u8, value: u32) -> bool {
        self.cpu.set_register(number, value)
    }

    fn peek(&mut self, _core: usize, address: u32, bytes: &mut [u8]) -> bool {
        let mut done = 0;
        while done < bytes.len() {
            let at = address.wrapping_add(done as u32);
            let size = piece(at, bytes.len() - done);
            let Some(value) = self.read(at, size as u32) else {
                return false;
            };
            bytes[done..done + size].copy_from_slice(&value.to_le_bytes()[..size]);
            done += size;
        }
        true
    }

    fn poke(&mut self, _core: usize, address: u32, bytes: &[u8]) -> bool {
        let mut done = 0;
        while done < bytes.len() {
            let at = address.wrapping_add(done as u32);
            let size = piece(at, bytes.len() - done);
            let mut word = [0; 4];
            word[..size].copy_from_slice(&bytes[done..done + size]);
            if !self.write(at, size as u32, u32::from_le_bytes(word)) {
                return false;
            }
            done += size;
        }
        true
    }

    fn stop_at(&mut self, addresses: &[u32]) {
        self.cpu.stop_at(addresses);
    }

    fn step(&mut self, _core: usize) -> Run {
        let done = RunStop::Halted {
            core: 0,
            by: Halt::Breakpoint,
        };
        if !self.runs() {
            return Run {
                at: self.time,
                stop: done,
            };
        }
        self.single = true;
        // Far longer than any instruction.
        let run = self.run(self.time + MS);
        self.single = false;
        let stop = if run.stop == RunStop::Until { done } else { run.stop };
        Run { at: run.at, stop }
    }

    fn restart(&mut self) {
        Chip::reset(self, self.time, true);
        Chip::reset(self, self.time, false);
    }
}
