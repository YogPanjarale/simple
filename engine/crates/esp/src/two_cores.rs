//! Runs the two Xtensa cores of a chip in turn.
//!
//! A core runs alone for some cycles, then the other one catches up. Between them stands the time
//! that each has reached, its front. Accesses to peripherals happen in the order of the cycles of
//! both cores: one that comes before something the other core still has to do is refused with
//! `Fault::Retry`, and the other core runs first.

use silicon::core::{Bus, Processor, Stop};
use xtensa::Cpu;

/// How far one core may run ahead of the other, in cycles. Two cores that wait for each other in
/// shared memory see each other's writes this much late at most.
const QUANTUM: u64 = 250;

/// A front that no other core has to wait for: the core stands still.
pub const NOWHERE: u64 = u64::MAX;

/// The cycle at which each core next does something by itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fronts(pub [u64; 2]);

impl Fronts {
    /// The core whose turn it is.
    pub fn first(&self) -> usize {
        (self.0[1] < self.0[0]) as usize
    }

    /// The cycle at which its turn ends, at `limit` or before. It gets one cycle in any case.
    pub fn end(&self, core: usize, limit: u64) -> u64 {
        limit
            .min(self.0[1 - core].saturating_add(QUANTUM))
            .max(self.0[core] + 1)
    }

    /// Whether the other core has to do something before a core may touch a peripheral at `cycle`.
    pub fn is_early(&self, core: usize, cycle: u64) -> bool {
        cycle > self.0[1 - core]
    }
}

/// The cycle at which a core next does something by itself.
pub fn front(cpu: &Cpu) -> u64 {
    match cpu.waiting() {
        true => cpu.wake().unwrap_or(NOWHERE).max(cpu.cycles),
        false => cpu.cycles,
    }
}

/// What a bus with two cores has to know.
pub trait SharedBus: Bus {
    /// An instruction of a core begins.
    fn begin(&mut self, core: usize, cycle: u64, pc: u32);
    /// Something changed that the cores have to notice before they go on.
    fn is_disturbed(&self) -> bool;
}

/// Runs one core up to a cycle, or to the first instruction that needs attention.
pub fn turn(core: usize, cpu: &mut Cpu, bus: &mut impl SharedBus, end: u64) -> Stop {
    loop {
        bus.begin(core, cpu.cycles, cpu.pc);
        let stop = cpu.step(bus);
        if stop != Stop::Ran || cpu.cycles >= end || bus.is_disturbed() {
            return stop;
        }
    }
}
