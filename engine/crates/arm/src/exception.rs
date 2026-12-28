//! Exceptions: priorities, entry, return, and faults on the way. ARMv7-M B1.5, ARMv6-M B1.5.

use crate::system::*;
use crate::{Arch, Cpu, Sleep};
use silicon::core::{Bus, Stop};
use silicon::mem::Fault;

/// Exception numbers, ARMv7-M table B1-4. Interrupt line 0 is number 16.
pub mod number {
    pub const NMI: u32 = 2;
    pub const HARD_FAULT: u32 = 3;
    pub const MEM_MANAGE: u32 = 4;
    pub const BUS_FAULT: u32 = 5;
    pub const USAGE_FAULT: u32 = 6;
    pub const SVCALL: u32 = 11;
    pub const DEBUG_MONITOR: u32 = 12;
    pub const PENDSV: u32 = 14;
    pub const SYSTICK: u32 = 15;
    pub const INTERRUPT: u32 = 16;
}
use number::*;

/// What keeps an instruction from completing.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Trap {
    Breakpoint,
    /// The bus wants the instruction to come again later.
    Retry,
    Supervisor,
    Fault(Report),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Report {
    exception: u32,
    /// Bit in the Configurable Fault Status Register.
    status: u32,
    address: Option<u32>,
    /// The address goes into MMFAR or BFAR.
    keep_address: bool,
    /// The answer of the bus, if it was asked.
    bus: Option<Fault>,
}

impl Trap {
    pub fn memory(status: u32, address: u32, keep_address: bool) -> Trap {
        Trap::Fault(Report {
            exception: MEM_MANAGE,
            status,
            address: Some(address),
            keep_address,
            bus: None,
        })
    }

    pub fn bus(status: u32, address: u32, keep_address: bool) -> Trap {
        Trap::Fault(Report {
            exception: BUS_FAULT,
            status,
            address: Some(address),
            keep_address,
            bus: None,
        })
    }

    /// The bus answered an access with `fault`.
    pub fn refused(status: u32, address: u32, keep_address: bool, fault: Fault) -> Trap {
        match fault {
            Fault::Retry => Trap::Retry,
            _ => Trap::Fault(Report {
                exception: BUS_FAULT,
                status,
                address: Some(address),
                keep_address,
                bus: Some(fault),
            }),
        }
    }

    pub fn usage(status: u32) -> Trap {
        Trap::Fault(Report {
            exception: USAGE_FAULT,
            status,
            address: None,
            keep_address: false,
            bus: None,
        })
    }

    pub fn usage_at(status: u32, address: u32) -> Trap {
        Trap::Fault(Report {
            exception: USAGE_FAULT,
            status,
            address: Some(address),
            keep_address: false,
            bus: None,
        })
    }

    /// The same fault while a stack frame moved, with its own status bits and no address.
    pub fn stacking(self, memory_status: u32, bus_status: u32) -> Trap {
        match self {
            Trap::Fault(report) => {
                let status = if report.exception == MEM_MANAGE {
                    memory_status
                } else {
                    bus_status
                };
                Trap::Fault(Report {
                    status,
                    keep_address: false,
                    ..report
                })
            }
            other => other,
        }
    }
}

/// One bit per exception. Word 0 holds the system exceptions 0 to 15, word 1 + n the interrupts
/// from 32 n on, as in the registers of the NVIC.
type Set = [u32; 9];

fn place(exception: u32) -> (usize, u32) {
    if exception < INTERRUPT {
        (0, 1 << exception)
    } else {
        (
            1 + (exception - INTERRUPT) as usize / 32,
            1 << ((exception - INTERRUPT) % 32),
        )
    }
}

fn members(set: &Set) -> impl Iterator<Item = u32> + '_ {
    set.iter().enumerate().flat_map(|(word, &bits)| {
        let first = if word == 0 { 0 } else { word as u32 * 32 - 16 };
        std::iter::successors(Some(bits), |bits| Some(bits & bits.wrapping_sub(1)))
            .take_while(|&bits| bits != 0)
            .map(move |bits| first + bits.trailing_zeros())
    })
}

pub(crate) struct Nvic {
    pub pending: Set,
    pub active: Set,
    pub enabled: Set,
    /// Interrupt lines that are high.
    lines: Set,
    /// By exception number. The fixed priorities of reset, NMI and HardFault are not in here.
    pub priority: [u8; 256],
    /// Set by everything that may let an exception in.
    pub changed: bool,
}

impl Nvic {
    pub fn new() -> Nvic {
        let mut enabled = [0; 9];
        enabled[0] = 0xFFFF & !(1 << MEM_MANAGE | 1 << BUS_FAULT | 1 << USAGE_FAULT);
        Nvic {
            pending: [0; 9],
            active: [0; 9],
            enabled,
            lines: [0; 9],
            priority: [0; 256],
            changed: false,
        }
    }

    fn is_active(&self, exception: u32) -> bool {
        let (word, bit) = place(exception);
        self.active[word] & bit != 0
    }

    fn deactivate(&mut self, exception: u32) {
        let (word, bit) = place(exception);
        self.active[word] &= !bit;
        // A line that is still high asks again.
        self.pending[word] |= self.lines[word] & bit;
        self.changed = true;
    }

    fn count_active(&self) -> u32 {
        self.active.iter().map(|word| word.count_ones()).sum()
    }

    /// No other exception than the running one is active: ICSR.RETTOBASE.
    pub fn at_base(&self) -> bool {
        self.count_active() <= 1
    }

    /// Clears pending interrupts. A line that is high keeps its interrupt pending.
    pub fn clear_pending(&mut self, word: usize, bits: u32) {
        self.pending[word] &= !bits | self.lines[word] & !self.active[word];
    }
}

impl Cpu {
    /// Drives an interrupt line. While it is high the interrupt is pending again after its handler.
    pub fn set_interrupt(&mut self, line: usize, high: bool) {
        assert!(line < self.config.interrupts, "no interrupt line {line}");
        let exception = INTERRUPT + line as u32;
        let (word, bit) = place(exception);
        let was_high = self.nvic.lines[word] & bit != 0;
        if high && !was_high {
            self.nvic.lines[word] |= bit;
            self.pend(exception);
        } else if !high {
            self.nvic.lines[word] &= !bit;
        }
    }

    /// Takes over the state of all lines, one bit each.
    pub(crate) fn set_interrupts(&mut self, lines: u128) {
        let old = (0..4).fold(0, |old, word| old | (self.nvic.lines[1 + word] as u128) << (32 * word));
        let mut changed = old ^ lines;
        while changed != 0 {
            let line = changed.trailing_zeros() as usize;
            self.set_interrupt(line, lines >> line & 1 != 0);
            changed &= changed - 1;
        }
    }

    /// Makes an exception pending, as a pulse on its line does.
    pub fn pend(&mut self, exception: u32) {
        let (word, bit) = place(exception);
        if self.nvic.pending[word] & bit == 0 {
            self.nvic.pending[word] |= bit;
            self.event |= self.system.wakes_on_pending();
        }
        self.nvic.changed = true;
    }

    fn priority(&self, exception: u32) -> i32 {
        match exception {
            0..=3 => exception as i32 - 4,
            _ => self.nvic.priority[exception as usize] as i32,
        }
    }

    /// Only this part of a priority decides who may interrupt whom, ARMv7-M B1.5.4.
    fn group(&self, priority: i32) -> i32 {
        if priority < 0 {
            priority
        } else {
            priority >> (self.system.priority_group + 1) << (self.system.priority_group + 1)
        }
    }

    /// ExecutionPriority(), ARMv7-M B1.5.4. Lower is more urgent, 256 is Thread mode.
    pub(crate) fn execution_priority(&self) -> i32 {
        let base = self.active_priority();
        if self.faultmask {
            base.min(-1)
        } else if self.primask {
            base.min(0)
        } else {
            base
        }
    }

    fn active_priority(&self) -> i32 {
        let base = if self.basepri != 0 {
            self.group(self.basepri as i32)
        } else {
            256
        };
        members(&self.nvic.active)
            .map(|exception| self.group(self.priority(exception)))
            .fold(base, i32::min)
    }

    /// The most urgent enabled pending exception, whether it may run now or not.
    pub(crate) fn most_urgent(&self) -> Option<u32> {
        let mut waiting = self.nvic.pending;
        for (waiting, enabled) in waiting.iter_mut().zip(&self.nvic.enabled) {
            *waiting &= enabled;
        }
        // Of equal ones the lowest number wins; `min_by_key` keeps the first.
        members(&waiting).min_by_key(|&exception| self.priority(exception))
    }

    pub(crate) fn next_exception(&self) -> Option<u32> {
        self.most_urgent()
            .filter(|&exception| self.group(self.priority(exception)) < self.execution_priority())
    }

    /// Ends WFI for an interrupt that would run if PRIMASK were clear, and WFE for an event.
    pub(crate) fn wakes(&mut self) -> bool {
        let wakes = if self.sleep == Sleep::Event {
            std::mem::take(&mut self.event)
        } else {
            let limit = if self.faultmask { -1 } else { self.active_priority() };
            self.most_urgent()
                .is_some_and(|exception| self.group(self.priority(exception)) < limit)
        };
        if wakes {
            self.sleep = Sleep::Awake;
        }
        wakes
    }

    fn can_take(&self, exception: u32) -> bool {
        let (word, bit) = place(exception);
        self.nvic.enabled[word] & bit != 0 && self.group(self.priority(exception)) < self.execution_priority()
    }

    /// Writes down a fault and says which exception it leads to: its own or HardFault.
    fn record(&mut self, report: &Report) -> u32 {
        if self.config.arch == Arch::V6M {
            return HARD_FAULT;
        }
        self.system
            .record(report.status, report.address.filter(|_| report.keep_address));
        self.escalate(report.exception)
    }

    fn escalate(&mut self, exception: u32) -> u32 {
        if self.can_take(exception) {
            return exception;
        }
        if self.config.arch >= Arch::V7M {
            self.system.hard_fault_status |= FORCED;
        }
        HARD_FAULT
    }

    /// `pc` already stands behind the instruction that starts at `from`.
    pub(crate) fn trap(&mut self, bus: &mut impl Bus, trap: Trap, from: u32, it: u8) -> Stop {
        let (wanted, address) = match trap {
            Trap::Breakpoint if !self.reported => {
                (self.pc, self.it, self.cost) = (from, it, 0);
                self.reported = true;
                return Stop::Breakpoint { pc: from };
            }
            // The core has no DebugMonitor to go to, ARMv7-M C1.6.1: DEMCR is not there.
            Trap::Breakpoint => {
                (self.pc, self.it) = (from, it);
                if self.config.arch >= Arch::V7M {
                    self.system.hard_fault_status |= DEBUGEVT;
                }
                (HARD_FAULT, Some((from, None)))
            }
            Trap::Retry => {
                (self.pc, self.it, self.cost) = (from, it, 0);
                return Stop::Waiting;
            }
            // An SVC that may not run now is a HardFault, ARMv7-M B1.5.8.
            Trap::Supervisor => (self.escalate(SVCALL), None),
            Trap::Fault(report) => {
                self.pc = from;
                self.it = it;
                (self.record(&report), Some((report.address.unwrap_or(from), report.bus)))
            }
        };
        if wanted == HARD_FAULT && self.execution_priority() <= -1 {
            self.pc = from;
            return self.lock_up();
        }
        self.cost += self.config.timing.exception_entry;
        self.enter(bus, wanted, self.pc);
        match (self.lockup, address) {
            (Some(stop), _) => stop,
            (None, Some((value, bus))) => Stop::Fault {
                pc: from,
                cause: wanted,
                value,
                bus,
            },
            (None, None) => Stop::Ran,
        }
    }

    fn lock_up(&mut self) -> Stop {
        let stop = Stop::Lockup { pc: self.pc };
        self.lockup = Some(stop);
        stop
    }

    /// A buffered write failed after its instruction was done, ARMv7-M B1.5.9.
    pub(crate) fn imprecise_bus_fault(&mut self) {
        self.system.record(IMPRECISERR, None);
        let (word, bit) = place(BUS_FAULT);
        // It waits if BusFault is only busy, but not if it is switched off.
        if self.nvic.enabled[word] & bit != 0 {
            self.pend(BUS_FAULT);
        } else {
            self.system.hard_fault_status |= FORCED;
            self.pend(HARD_FAULT);
        }
    }

    /// ExceptionEntry(), ARMv7-M B1.5.6
    pub(crate) fn enter(&mut self, bus: &mut impl Bus, exception: u32, return_address: u32) {
        self.reported = false;
        let mut link = match (self.ipsr, self.on_process_stack()) {
            (0, true) => 0xFFFF_FFFD,
            (0, false) => 0xFFFF_FFF9,
            _ => 0xFFFF_FFF1,
        };
        if self.control & FPCA != 0 {
            link &= !0x10;
        }
        let mut first = exception;
        if let Err(Trap::Fault(report)) = self.push_frame(bus, return_address) {
            let fault = self.record(&report);
            // The more urgent one runs first, the other one stays pending.
            if self.priority(fault) < self.priority(exception) {
                self.pend(exception);
                first = fault;
            } else if fault != exception {
                self.pend(fault);
            }
        }
        self.r[14] = link;
        self.take(bus, first);
    }

    /// PushStack(), ARMv7-M B1.5.6
    fn push_frame(&mut self, bus: &mut impl Bus, return_address: u32) -> Result<(), Trap> {
        let extended = self.control & FPCA != 0;
        let align = extended || self.config.arch == Arch::V6M || self.system.aligns_stack();
        let size = if extended { 0x68 } else { 0x20 };
        let sp = self.r[13];
        let frame = if align {
            sp.wrapping_sub(size) & !7
        } else {
            sp.wrapping_sub(size)
        };
        let padded = align && sp & 4 != 0;
        self.r[13] = frame;
        let words = [
            self.r[0],
            self.r[1],
            self.r[2],
            self.r[3],
            self.r[12],
            self.r[14],
            return_address,
            self.xpsr() | (padded as u32) << 9,
        ];
        let privileged = self.privileged();
        for (i, &word) in words.iter().enumerate() {
            self.store_frame(
                bus,
                frame.wrapping_add(4 * i as u32),
                word,
                privileged,
                (MSTKERR, STKERR),
            )?;
        }
        if extended {
            let space = frame.wrapping_add(0x20);
            if self.system.fp_control & LSPEN != 0 {
                self.reserve_fp_state(space);
            } else {
                self.save_fp_state(bus, space, privileged, (MSTKERR, STKERR))?;
            }
        }
        Ok(())
    }

    /// Lazy stacking: only notes where the registers belong, ARMv7-M B1.5.7.
    fn reserve_fp_state(&mut self, space: u32) {
        let mut control = self.system.fp_control & (ASPEN | LSPEN) | LSPACT;
        control |= (!self.privileged() as u32) << 1 | ((self.ipsr == 0) as u32) << 3;
        control |= ((self.execution_priority() > -1) as u32) << 4;
        control |= (self.can_take(MEM_MANAGE) as u32) << 5 | (self.can_take(BUS_FAULT) as u32) << 6;
        self.system.fp_control = control;
        self.system.fp_address = space;
    }

    fn save_fp_state(
        &mut self,
        bus: &mut impl Bus,
        space: u32,
        privileged: bool,
        status: (u32, u32),
    ) -> Result<(), Trap> {
        for i in 0..17 {
            let word = if i < 16 { self.s[i] } else { self.fpscr };
            self.store_frame(bus, space.wrapping_add(4 * i as u32), word, privileged, status)?;
        }
        Ok(())
    }

    /// Before every floating-point instruction: ExecuteFPCheck(), ARMv7-M B1.5.7.
    pub(crate) fn prepare_fp(&mut self, bus: &mut impl Bus) -> Result<(), Trap> {
        let access = self.system.coprocessors >> 20 & 3;
        if access != 3 && !(access == 1 && self.privileged()) {
            return Err(Trap::usage(NOCP));
        }
        if self.system.fp_control & LSPACT != 0 {
            let privileged = self.system.fp_control & 2 == 0;
            self.save_fp_state(bus, self.system.fp_address, privileged, (MLSPERR, LSPERR))?;
            self.system.fp_control &= !LSPACT;
        }
        if self.system.fp_control & ASPEN != 0 && self.control & FPCA == 0 {
            self.fpscr = self.system.fp_default;
            self.control |= FPCA;
        }
        Ok(())
    }

    /// ExceptionTaken(), ARMv7-M B1.5.6
    fn take(&mut self, bus: &mut impl Bus, exception: u32) {
        let (word, bit) = place(exception);
        self.nvic.pending[word] &= !bit;
        self.nvic.active[word] |= bit;
        self.nvic.changed = true;
        self.set_mode(exception, self.control & !(SPSEL | FPCA));
        self.it = 0;
        self.exclusive = None;
        self.event = true;
        match bus.read(self.system.vtor.wrapping_add(4 * exception), 4) {
            Ok((vector, wait)) => {
                self.cost += wait;
                self.pc = vector & !1;
                self.thumb = vector & 1 != 0;
            }
            Err(_) => {
                self.system.hard_fault_status |= VECTTBL;
                if exception <= HARD_FAULT {
                    self.lock_up();
                } else {
                    self.nvic.deactivate(exception);
                    self.take(bus, HARD_FAULT);
                }
            }
        }
    }

    /// ExceptionReturn(), ARMv7-M B1.5.8. `link` is the value written to PC.
    pub(crate) fn return_from_exception(&mut self, bus: &mut impl Bus, link: u32) {
        let to_thread = link & 8 != 0;
        let process = link & 4 != 0;
        let extended = link & 0x10 == 0;
        let alone = self.nvic.at_base();
        let good = self.nvic.is_active(self.ipsr)
            && (self.config.fpu || !extended)
            && match link & 15 {
                1 => !alone,
                9 | 13 => alone || self.system.returns_early(),
                _ => false,
            };
        self.nvic.deactivate(self.ipsr);
        if self.ipsr != NMI {
            self.faultmask = false;
        }
        if !good {
            return self.refuse_return(bus, link, Trap::usage(INVPC));
        }
        if let Some(next) = self.next_exception() {
            self.cost += self.config.timing.tail_chain;
            self.r[14] = link;
            return self.take(bus, next);
        }
        self.cost += self.config.timing.exception_return;
        if let Err(trap) = self.pop_frame(bus, to_thread, process, extended) {
            return self.refuse_return(bus, link, trap);
        }
        self.event = true;
        if to_thread && self.system.sleeps_on_exit() {
            self.sleep = Sleep::Interrupt;
        }
    }

    /// The fault of a bad return runs on the frame that is already there.
    fn refuse_return(&mut self, bus: &mut impl Bus, link: u32, trap: Trap) {
        if let Trap::Fault(report) = trap {
            let exception = self.record(&report);
            self.cost += self.config.timing.exception_entry;
            self.r[14] = link;
            if exception == HARD_FAULT && self.execution_priority() <= -1 {
                self.lock_up();
            } else {
                self.take(bus, exception);
            }
        }
    }

    /// PopStack(), ARMv7-M B1.5.8
    fn pop_frame(&mut self, bus: &mut impl Bus, to_thread: bool, process: bool, extended: bool) -> Result<(), Trap> {
        let frame = if process { self.psp() } else { self.msp() };
        let privileged = !to_thread || self.control & NPRIV == 0;
        let mut words = [0; 8];
        for (i, word) in words.iter_mut().enumerate() {
            *word = self.load_frame(bus, frame.wrapping_add(4 * i as u32), privileged)?;
        }
        let psr = words[7];
        if to_thread != (psr & 0x1FF == 0) {
            return Err(Trap::usage(INVPC));
        }
        if extended && self.system.fp_control & LSPACT != 0 {
            // Nobody used the registers: they still hold the state.
            self.system.fp_control &= !LSPACT;
        } else if extended {
            for i in 0..17 {
                let word = self.load_frame(bus, frame.wrapping_add(0x20 + 4 * i as u32), privileged)?;
                if i < 16 {
                    self.s[i] = word;
                } else {
                    self.fpscr = word & FPSCR_BITS;
                }
            }
        }
        let align = extended || self.config.arch == Arch::V6M || self.system.aligns_stack();
        let padding = if align { psr >> 7 & 4 } else { 0 };
        let sp = frame.wrapping_add(if extended { 0x68 } else { 0x20 }) | padding;
        if process {
            self.set_psp(sp);
        } else {
            self.set_msp(sp);
        }
        self.r[..4].copy_from_slice(&words[..4]);
        self.r[12] = words[4];
        self.r[14] = words[5];
        self.pc = words[6] & !1;
        self.set_flags(psr);
        self.set_ge(psr);
        self.thumb = psr & 1 << 24 != 0;
        if self.config.arch >= Arch::V7M {
            self.it = (psr >> 25 & 3 | psr >> 8 & 0xFC) as u8;
        }
        let control = self.control & NPRIV | (process as u32) << 1 | if extended { FPCA } else { 0 };
        self.set_mode(psr & 0x1FF, control);
        Ok(())
    }
}
