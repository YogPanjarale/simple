use crate::mem::{Fault, Mem};

/// A processor bus; access starts with the instruction and its cost is added after.
/// `Fault::Retry` is valid only before the instruction's first access has happened, and never
/// for what the processor reads or writes on its own to enter or leave an exception.
pub trait Bus {
    /// Reads a value and returns it with its additional cycle cost.
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault>;
    /// Writes a value and returns its additional cycle cost.
    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault>;
    /// Fetches a halfword and returns it with its additional cycle cost.
    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault>;
    /// The four bytes from an address on, if fetching each of them would cost nothing, change
    /// nothing and not fail. An instruction can be taken from them at once.
    #[inline(always)]
    fn fetch_word(&self, _addr: u32) -> Option<u32> {
        None
    }
    /// The interrupt lines, one bit each, if any has changed since the last call. Asked before
    /// every instruction, so that a handler which clears its source is not entered twice.
    fn interrupts(&mut self) -> Option<u128> {
        None
    }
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
    /// Nothing can go on before something outside happens: the processor sleeps, or the bus
    /// answered `Retry`. Its time stands still until `skip_to`.
    Waiting,
    /// A breakpoint instruction, or the address of `stop_at`. Nothing of it has been done, `pc`
    /// stands on it, and the next step goes on as if nobody had asked: a breakpoint instruction
    /// then raises its exception, as in a chip without a debugger. `set_pc` skips it instead.
    Breakpoint {
        pc: u32,
    },
    /// The instruction at `pc` raised an exception, and the next step runs its handler. `cause`
    /// is the number the architecture gives it, `value` the address or word it concerns, and
    /// `bus` the answer of the bus if that was the reason.
    Fault {
        pc: u32,
        cause: u32,
        value: u32,
        bus: Option<Fault>,
    },
    /// A fault while handling a fault: only a reset helps.
    Lockup {
        pc: u32,
    },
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
    /// The cycle at which a timer of its own can end `Waiting`, if it has one.
    fn wake(&self) -> Option<u64> {
        None
    }
    /// Lets time pass while the processor waits; never moves it back.
    fn skip_to(&mut self, cycle: u64);
    /// Reads a register by the number the architecture gives it.
    fn register(&self, number: u8) -> Option<u32>;
    /// Writes a register; false if there is none with this number.
    fn set_register(&mut self, number: u8, value: u32) -> bool;
    /// The address of the next instruction.
    fn pc(&self) -> u32;
    fn set_pc(&mut self, address: u32);
    /// Stops once each time before an instruction at one of these addresses; the program is not
    /// changed.
    fn stop_at(&mut self, addresses: &[u32]);
}
