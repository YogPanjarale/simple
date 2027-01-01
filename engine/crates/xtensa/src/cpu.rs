//! The core: its registers, exceptions, interrupts and timers.

use crate::decode::{decode, length, Decoded};
use crate::execute::Next;
use crate::special::Special;
use crate::Config;
use silicon::core::{Bus, Processor, Stop};
use silicon::mem::Fault;

// Fields of PS, section "Processor Status Special Register".
pub(crate) const PS_INTLEVEL: u32 = 15;
pub(crate) const PS_EXCM: u32 = 1 << 4;
const PS_UM: u32 = 1 << 5;
pub(crate) const PS_OWB_SHIFT: u32 = 8;
pub(crate) const PS_CALLINC_SHIFT: u32 = 16;
pub(crate) const PS_WOE: u32 = 1 << 18;
pub(crate) const PS_FIELDS: u32 = 0x0007_0f3f;

// Offsets from VECBASE, XCHAL_*_VECOFS in core-isa.h. Those of the windows are in `window`.
const LEVEL_2_VECTOR: u32 = 0x180;
const DEBUG_VECTOR: u32 = 0x280;
const KERNEL_VECTOR: u32 = 0x300;
const USER_VECTOR: u32 = 0x340;
const DOUBLE_VECTOR: u32 = 0x3c0;
const VECTORS_END: u32 = 0x400;
/// XCHAL_RESET_VECTOR1_VADDR, in the mask ROM.
const RESET_VECTOR: u32 = 0x4000_0400;

/// The interrupts of each level, XCHAL_INTLEVEL*_MASK in core-isa.h; the same on both chips.
const LEVEL_MASK: [u32; 8] = [
    0,
    0x0006_37ff,
    0x0038_0000,
    0x28c0_8800,
    0x5300_0000,
    0x8401_0000,
    0,
    0x0000_4000,
];
/// XCHAL_EXCM_LEVEL: PS.EXCM holds back interrupts up to this level.
const EXCM_LEVEL: u32 = 3;
/// XCHAL_DEBUGLEVEL
const DEBUG_LEVEL: u32 = 6;
/// The level of the NMI, which INTENABLE does not hold back.
const NMI_LEVEL: u32 = 7;
/// The interrupts of CCOMPARE0 to CCOMPARE2.
pub(crate) const TIMER_INTERRUPT: [u32; 3] = [6, 15, 16];
const TIMER_INTERRUPTS: u32 = 1 << 6 | 1 << 15 | 1 << 16;
pub(crate) const SOFTWARE_INTERRUPTS: u32 = 1 << 7 | 1 << 29;
const PROFILING_INTERRUPT: u32 = 1 << 11;
/// External interrupts that count edges, the NMI among them.
pub(crate) const EDGE_INTERRUPTS: u32 = 1 << 10 | 1 << 14 | 1 << 22 | 1 << 28 | 1 << 30;

/// Bits of DEBUGCAUSE.
const BREAK: u32 = 1 << 3;
const BREAK_NARROW: u32 = 1 << 4;

/// Values of EXCCAUSE, table "Exception Causes".
pub mod cause {
    pub const ILLEGAL: u32 = 0;
    pub const SYSTEM_CALL: u32 = 1;
    pub const LOAD_STORE_ERROR: u32 = 3;
    pub const LEVEL_1_INTERRUPT: u32 = 4;
    /// MOVSP while the registers of the caller are on the stack.
    pub const ALLOCA: u32 = 5;
    pub const DIVIDE_BY_ZERO: u32 = 6;
    pub const ALIGNMENT: u32 = 9;
    pub const FETCH_PROHIBITED: u32 = 20;
    pub const LOAD_PROHIBITED: u32 = 28;
    pub const STORE_PROHIBITED: u32 = 29;
    /// The floating point unit is switched off in CPENABLE.
    pub const COPROCESSOR_0: u32 = 32;
}

/// Why an instruction did not run to its end. Nothing of it has been done.
pub(crate) enum Trap {
    /// The bus is not ready.
    Retry,
    /// The registers that it needs belong to a caller and have to be saved first.
    WindowOverflow,
    /// RETW, whose caller `by` groups below is on the stack.
    WindowUnderflow {
        by: u32,
    },
    Break {
        narrow: bool,
    },
    Exception {
        cause: u32,
        /// For EXCVADDR.
        address: Option<u32>,
        /// What a report shows: the address or the instruction word.
        value: u32,
        bus: Option<Fault>,
    },
}

impl Trap {
    pub(crate) fn plain(cause: u32) -> Trap {
        Trap::Exception {
            cause,
            address: None,
            value: 0,
            bus: None,
        }
    }

    pub(crate) fn at(cause: u32, address: u32, bus: Option<Fault>) -> Trap {
        match bus {
            Some(Fault::Retry) => Trap::Retry,
            _ => Trap::Exception {
                cause,
                address: Some(address),
                value: address,
                bus,
            },
        }
    }
}

/// Instructions decoded lately, by their word: all offsets in [`Decoded`] are relative, so that the
/// place does not matter and code that changes in memory cannot make an entry wrong.
#[derive(Clone, Copy)]
struct Entry {
    word: u32,
    decoded: Decoded,
}

const ENTRIES: usize = 2048;

/// One core. The fields are its registers; those that few instructions use are in `special`.
pub struct Cpu {
    pub config: Config,
    /// All 64 address registers. The window makes 16 of them a0 to a15, see [`Cpu::a`].
    pub registers: [u32; 64],
    /// The first group of four that the window shows, 0 to 15.
    pub window_base: u8,
    /// One bit for each group of four where the window of an unfinished call starts.
    pub window_start: u16,
    pub pc: u32,
    pub ps: u32,
    pub sar: u8,
    pub loop_begin: u32,
    pub loop_end: u32,
    pub loop_count: u32,
    /// The sixteen registers of the booleans option, BR.
    pub booleans: u16,
    /// The 40-bit accumulator of MAC16, with its sign extended.
    pub accumulator: i64,
    pub mac: [u32; 4],
    pub scompare1: u32,
    pub threadptr: u32,
    pub cpenable: u8,
    /// Registers of the floating point unit as bits.
    pub f: [u32; 16],
    pub fcr: u32,
    pub fsr: u32,
    pub special: Special,

    pub cycles: u64,
    /// Instructions started, also those that a window exception made start again.
    pub instructions: u64,
    /// The first use of something that is not modelled: its address and what it is. The chip may
    /// take it to report it.
    pub unmodelled: Option<(u32, &'static str)>,

    /// INTERRUPT: everything pending, enabled or not.
    pub(crate) pending: u32,
    pub(crate) enabled: u32,
    /// The levels of the external interrupts, to find edges.
    lines: u32,
    /// CCOUNT is `cycles` plus this.
    pub(crate) ccount_offset: u32,
    /// The cycles at which the timers match CCOUNT next.
    pub(crate) timer_due: [u64; 3],
    waiting: bool,
    lockup: bool,
    stop_at: Vec<u32>,
    /// The breakpoint at `pc` has been reported; the next step passes it.
    reported: bool,
    decoded: Box<[Entry; ENTRIES]>,
}

impl Cpu {
    /// A core after its reset. `processor_id` is PRID, by which programs tell the cores apart.
    pub fn new(config: Config, processor_id: u32) -> Cpu {
        // A word of zeros is ILL, so this entry is true.
        let illegal = Entry {
            word: 0,
            decoded: decode(0, &config),
        };
        Cpu {
            config,
            registers: [0; 64],
            window_base: 0,
            window_start: 1,
            pc: RESET_VECTOR,
            ps: PS_INTLEVEL | PS_EXCM,
            sar: 0,
            loop_begin: 0,
            loop_end: 0,
            loop_count: 0,
            booleans: 0,
            accumulator: 0,
            mac: [0; 4],
            scompare1: 0,
            threadptr: 0,
            cpenable: 0,
            f: [0; 16],
            fcr: 0,
            fsr: 0,
            special: Special::after_reset(processor_id),
            cycles: 0,
            instructions: 0,
            unmodelled: None,
            pending: 0,
            enabled: 0,
            lines: 0,
            ccount_offset: 0,
            timer_due: [u64::MAX; 3],
            waiting: false,
            lockup: false,
            stop_at: Vec::new(),
            reported: false,
            decoded: Box::new([illegal; ENTRIES]),
        }
    }

    /// Resets the core. `cycles` and `instructions` run on, CCOUNT starts at 0.
    pub fn reset(&mut self, pc: u32) {
        let lines = self.lines;
        *self = Cpu {
            pc,
            cycles: self.cycles,
            instructions: self.instructions,
            unmodelled: self.unmodelled,
            ccount_offset: (self.cycles as u32).wrapping_neg(),
            stop_at: std::mem::take(&mut self.stop_at),
            ..Cpu::new(self.config, self.special.prid)
        };
        self.pending = lines & !EDGE_INTERRUPTS;
        self.lines = lines;
    }

    pub fn ccount(&self) -> u32 {
        (self.cycles as u32).wrapping_add(self.ccount_offset)
    }

    /// Lets time pass with the clock of the core stopped: CCOUNT stands still.
    pub fn pass(&mut self, cycles: u64) {
        self.cycles += cycles;
        self.ccount_offset = self.ccount_offset.wrapping_sub(cycles as u32);
        for due in &mut self.timer_due {
            *due = due.saturating_add(cycles);
        }
    }

    /// In WAITI, and no interrupt that could end it is there.
    pub fn waiting(&self) -> bool {
        self.waiting && self.deliverable() == 0
    }

    /// The level below which interrupts are held back, CINTLEVEL.
    pub fn level(&self) -> u32 {
        let by_exception = if self.ps & PS_EXCM != 0 { EXCM_LEVEL } else { 0 };
        (self.ps & PS_INTLEVEL).max(by_exception)
    }

    /// The level of the most urgent interrupt that can be taken now, or 0.
    fn deliverable(&self) -> u32 {
        let pending = self.pending & (self.enabled | LEVEL_MASK[NMI_LEVEL as usize]);
        if pending == 0 {
            return 0;
        }
        (self.level() + 1..=NMI_LEVEL)
            .rev()
            .find(|level| pending & LEVEL_MASK[*level as usize] != 0)
            .unwrap_or(0)
    }

    /// Sets the external interrupt inputs, one bit for each interrupt number. The bus does it, too.
    pub fn set_interrupts(&mut self, lines: u32) {
        let lines = lines & !(TIMER_INTERRUPTS | SOFTWARE_INTERRUPTS | PROFILING_INTERRUPT);
        let rising = lines & !self.lines;
        self.lines = lines;
        let latched = self.pending & (EDGE_INTERRUPTS | TIMER_INTERRUPTS | SOFTWARE_INTERRUPTS);
        self.pending = latched | lines & !EDGE_INTERRUPTS | rising & EDGE_INTERRUPTS;
    }

    #[inline(never)]
    fn poll_timers(&mut self) {
        for (due, interrupt) in self.timer_due.iter_mut().zip(TIMER_INTERRUPT) {
            if *due <= self.cycles {
                // CCOUNT comes by again after it has gone all the way round.
                *due += 1 << 32;
                self.pending |= 1 << interrupt;
            }
        }
    }

    fn next_timer(&self) -> u64 {
        let [a, b, c] = self.timer_due;
        a.min(b).min(c)
    }

    #[inline(never)]
    fn take_interrupt(&mut self) {
        match self.deliverable() {
            0 => {}
            1 => self.exception(cause::LEVEL_1_INTERRUPT),
            level => {
                self.high_priority(level, LEVEL_2_VECTOR + 0x40 * (level - 2));
                if level == NMI_LEVEL {
                    self.pending &= !LEVEL_MASK[NMI_LEVEL as usize];
                }
            }
        }
    }

    /// Goes to a vector; the instruction at `pc` has not run.
    pub(crate) fn enter(&mut self, vector: u32) {
        self.pc = self.special.vecbase.wrapping_add(vector);
        self.cycles += self.config.timing.exception as u64;
        self.waiting = false;
        self.reported = false;
    }

    /// Section "Exception Semantics", GeneralException.
    fn exception(&mut self, cause: u32) {
        self.special.exccause = cause;
        let vector = if self.ps & PS_EXCM != 0 {
            self.special.depc = self.pc;
            DOUBLE_VECTOR
        } else {
            self.special.epc[1] = self.pc;
            if self.ps & PS_UM != 0 {
                USER_VECTOR
            } else {
                KERNEL_VECTOR
            }
        };
        self.ps |= PS_EXCM;
        self.enter(vector);
    }

    /// Section "High-Priority Interrupt Option".
    fn high_priority(&mut self, level: u32, vector: u32) {
        self.special.epc[level as usize] = self.pc;
        self.special.eps[level as usize] = self.ps;
        self.ps = self.ps & !PS_INTLEVEL | level | PS_EXCM;
        self.enter(vector);
    }

    /// Follows WAITI, which has set the level.
    pub(crate) fn wait(&mut self) {
        self.waiting = true;
    }

    #[inline(always)]
    fn fetch_halfword(&mut self, bus: &mut impl Bus, addr: u32) -> Result<u32, Trap> {
        match bus.fetch(addr) {
            Ok((half, wait)) => {
                self.cycles += wait as u64;
                Ok(half as u32)
            }
            Err(fault) => Err(Trap::at(cause::FETCH_PROHIBITED, self.pc, Some(fault))),
        }
    }

    /// Instructions start at any byte; the bus is asked for whole halfwords only.
    #[inline(always)]
    fn fetch(&mut self, bus: &mut impl Bus) -> Result<u32, Trap> {
        let pc = self.pc;
        if let Some(word) = bus.fetch_word(pc) {
            return Ok(word & u32::MAX >> (32 - 8 * length(word as u8, &self.config)));
        }
        let first = self.fetch_halfword(bus, pc & !1)?;
        let (mut word, mut have) = if pc & 1 == 0 { (first, 2) } else { (first >> 8, 1) };
        let length = length(word as u8, &self.config);
        while have < length {
            word |= self.fetch_halfword(bus, pc.wrapping_add(have))? << (8 * have);
            have += 2;
        }
        Ok(word & u32::MAX >> (32 - 8 * length))
    }

    #[inline(always)]
    fn decode(&mut self, word: u32) -> Decoded {
        // The golden ratio spreads words that differ in few bits: Knuth, "The Art of Computer
        // Programming", volume 3, section 6.4.
        let entry = &mut self.decoded[(word.wrapping_mul(0x9e37_79b1) >> 21) as usize];
        if entry.word != word {
            *entry = Entry {
                word,
                decoded: decode(word, &self.config),
            };
        }
        entry.decoded
    }

    /// Runs the instruction at `pc` and returns its cycles. After a trap `pc` still points to it.
    #[inline(always)]
    fn instruction(&mut self, bus: &mut impl Bus) -> Result<u32, Trap> {
        let word = self.fetch(bus)?;
        let Decoded {
            instr,
            length,
            cost,
            group,
        } = self.decode(word);
        if group != 0 && group > self.free_groups() {
            return Err(Trap::WindowOverflow);
        }
        let next = self.pc.wrapping_add(length as u32);
        let extra = match self.execute(bus, instr, next, word)? {
            Next::Follows => {
                self.pc = next;
                // Only here: a jump to the end of a loop leaves it, section "Loop Option".
                if next == self.loop_end && self.loop_count != 0 && self.ps & PS_EXCM == 0 {
                    self.loop_count -= 1;
                    self.pc = self.loop_begin;
                }
                0
            }
            Next::Jump(target) => {
                self.pc = target;
                0
            }
            Next::Branch(target) => {
                self.pc = target;
                self.config.timing.taken as u32
            }
        };
        Ok(cost as u32 + extra)
    }

    pub(crate) fn illegal(&self, word: u32) -> Trap {
        Trap::Exception {
            cause: cause::ILLEGAL,
            address: None,
            value: word,
            bus: None,
        }
    }

    /// Follows up on an instruction that did not run to its end.
    #[cold]
    fn trap(&mut self, trap: Trap, start: u64) -> Stop {
        let pc = self.pc;
        match trap {
            Trap::Retry => {
                // The fetch is done again later, and so are its wait cycles.
                self.cycles = start;
                return Stop::Waiting;
            }
            Trap::Break { .. } if !self.reported => {
                self.cycles = start;
                self.reported = true;
                return Stop::Breakpoint { pc };
            }
            // Without a vector to go to the core would fault for ever.
            Trap::Exception {
                cause: cause::FETCH_PROHIBITED,
                ..
            } if pc.wrapping_sub(self.special.vecbase) < VECTORS_END => {
                self.lockup = true;
                return Stop::Lockup { pc };
            }
            _ => self.instructions += 1,
        }
        match trap {
            Trap::Retry => {}
            Trap::Break { narrow } => {
                self.special.debugcause = if narrow { BREAK_NARROW } else { BREAK };
                self.high_priority(DEBUG_LEVEL, DEBUG_VECTOR);
            }
            Trap::WindowOverflow => self.window_overflow(),
            Trap::WindowUnderflow { by } => self.window_underflow(by),
            Trap::Exception {
                cause,
                address,
                value,
                bus,
            } => {
                if let Some(address) = address {
                    self.special.excvaddr = address;
                }
                self.exception(cause);
                // These three are part of how programs normally work.
                if !matches!(cause, cause::SYSTEM_CALL | cause::ALLOCA | cause::COPROCESSOR_0) {
                    return Stop::Fault { pc, cause, value, bus };
                }
            }
        }
        Stop::Ran
    }

    /// Whether BREAK raises its exception at the current level.
    pub(crate) fn breaks(&self) -> bool {
        self.level() < DEBUG_LEVEL
    }
}

impl Processor for Cpu {
    fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Takes a pending interrupt if there is one, then runs one instruction.
    #[inline]
    fn step(&mut self, bus: &mut impl Bus) -> Stop {
        if let Some(lines) = bus.interrupts() {
            self.set_interrupts(lines as u32);
        }
        if self.lockup {
            return Stop::Lockup { pc: self.pc };
        }
        if self.cycles >= self.next_timer() {
            self.poll_timers();
        }
        if self.pending != 0 {
            self.take_interrupt();
        }
        if self.waiting {
            return Stop::Waiting;
        }
        let pc = self.pc;
        if self.stop_at.contains(&pc) && !self.reported {
            self.reported = true;
            return Stop::Breakpoint { pc };
        }
        let start = self.cycles;
        match self.instruction(bus) {
            Ok(cost) => {
                self.reported = false;
                self.cycles += cost as u64;
                self.instructions += 1;
                if self.waiting() {
                    Stop::Waiting
                } else {
                    Stop::Ran
                }
            }
            Err(trap) => self.trap(trap, start),
        }
    }

    fn wake(&self) -> Option<u64> {
        Some(self.next_timer()).filter(|due| *due != u64::MAX)
    }

    fn skip_to(&mut self, cycle: u64) {
        self.cycles = self.cycles.max(cycle);
    }

    /// 0 to 15 are a0 to a15 of the current window and 48 to 63 are f0 to f15, as GCC numbers them
    /// in its debug information.
    fn register(&self, number: u8) -> Option<u32> {
        match number {
            0..=15 => Some(self.a(number)),
            48..=63 => Some(self.f[number as usize - 48]),
            _ => None,
        }
    }

    fn set_register(&mut self, number: u8, value: u32) -> bool {
        match number {
            0..=15 => self.set_a(number, value),
            48..=63 => self.f[number as usize - 48] = value,
            _ => return false,
        }
        true
    }

    fn pc(&self) -> u32 {
        self.pc
    }

    fn set_pc(&mut self, address: u32) {
        self.pc = address;
        self.reported = false;
    }

    fn stop_at(&mut self, addresses: &[u32]) {
        self.stop_at = addresses.to_vec();
    }
}
