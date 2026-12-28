//! What a debugger may ask of a chip, whatever processor is in it.

use crate::chip::{Chip, Run};

/// The registers of a processor under the names GDB knows.
pub struct Layout {
    /// As in GDB's `set architecture`.
    pub architecture: &'static str,
    /// Groups of registers: the name of GDB's feature, then the name of each register and the
    /// number that `Processor::register` gives it.
    pub features: &'static [(&'static str, &'static [(&'static str, u8)])],
}

/// A chip with its debug port in use. Only `run` and `step` let time pass.
pub trait Debug: Chip {
    fn layout(&self) -> &'static Layout;
    fn cores(&self) -> usize;
    /// With a debugger, `run` ends with `RunStop::Halted` at breakpoints and after faults.
    /// Without one, they do what they do in a chip on its own.
    fn attach(&mut self, attached: bool);
    fn register(&self, core: usize, number: u8) -> Option<u32>;
    fn set_register(&mut self, core: usize, number: u8, value: u32) -> bool;
    /// Reads as a core would, side effects on peripherals included. False if nothing is there.
    fn peek(&mut self, core: usize, address: u32, bytes: &mut [u8]) -> bool;
    /// Writes as a core would, and flash like memory.
    fn poke(&mut self, core: usize, address: u32, bytes: &[u8]) -> bool;
    /// Stops each core before an instruction at one of these addresses.
    fn stop_at(&mut self, addresses: &[u32]);
    /// Lets one core do one instruction, and the others what they do in that time.
    fn step(&mut self, core: usize) -> Run;
    /// Presses the reset button. The first instruction is not done yet.
    fn restart(&mut self);
}
