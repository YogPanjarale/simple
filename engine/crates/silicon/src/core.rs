use crate::mem::{Fault, Mem};

/// A processor bus; access starts with the instruction and its cost is added after.
/// `Fault::Retry` is valid only before the instruction's first access has happened.
pub trait Bus {
    /// Reads a value and returns it with its additional cycle cost.
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault>;
    /// Writes a value and returns its additional cycle cost.
    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault>;
    /// Fetches a halfword and returns it with its additional cycle cost.
    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault>;
}

impl Bus for Mem {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        Mem::read(self, addr, size).map(|value| (value, 0))
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        Mem::write(self, addr, size, value).map(|()| 0)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        Mem::read(self, addr, 2).map(|value| (value as u16, 0))
    }
}

/// Why a processor stopped its current run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Ran,
    Waiting,
    Breakpoint,
    Fault(u32, Fault),
}

/// The common execution interface for processor architectures.
pub trait Processor {
    /// Returns the number of cycles already executed.
    fn cycles(&self) -> u64;
    /// Executes one instruction or reports why execution stopped.
    fn step(&mut self, bus: &mut impl Bus) -> Stop;
    /// Runs until the cycle limit or the first stopping condition.
    fn run(&mut self, bus: &mut impl Bus, until_cycle: u64) -> Stop {
        while self.cycles() < until_cycle {
            match self.step(bus) {
                Stop::Ran => {}
                other => return other,
            }
        }
        Stop::Ran
    }
}
