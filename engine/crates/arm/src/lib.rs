//! Interpreter for the ARM Cortex-M0+, M3 and M4F.
//!
//! [`Cpu`] holds the state of one core. [`Processor::step`] decodes and executes one instruction on
//! a [`Bus`] that the chip around it provides. The registers of the core itself, from NVIC to
//! SysTick, live in here; all other addresses go to the bus.
//!
//! Sources: ARMv6-M Architecture Reference Manual (DDI 0419E), ARMv7-M Architecture Reference
//! Manual (DDI 0403E) and the technical reference manuals named in [`Config`].

mod alu;
mod config;
mod decode;
mod exception;
mod execute;
mod fp;
mod memory;
mod system;

pub use config::{Arch, Config, Timing};
pub use exception::number;

use decode::Op;
use exception::{Nvic, Trap};
use memory::Mpu;
use silicon::core::{Bus, Processor, Stop};
use system::{SysTick, System};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Flags {
    pub n: bool,
    pub z: bool,
    pub c: bool,
    pub v: bool,
    pub q: bool,
    pub ge: u8,
}

/// All that decides what a core without floating-point unit does next, but for the time, the bus
/// and the registers of the core itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct State {
    pc: u32,
    r: [u32; 15],
    other_sp: u32,
    flags: Flags,
    ipsr: u32,
    control: u32,
    primask: bool,
    faultmask: bool,
    basepri: u8,
    event: bool,
    it: u8,
    exclusive: Option<u32>,
    /// An interrupt may have become possible.
    changed: bool,
    /// How often the registers of the core itself were used. They count time and have side effects.
    system_uses: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sleep {
    Awake,
    Interrupt,
    Event,
}

pub struct Cpu {
    pub config: Config,
    /// R0 to R12, the stack pointer in use, LR. R15 is what an instruction reads as PC, four bytes
    /// ahead of it; `pc` is the address of the next instruction.
    pub r: [u32; 16],
    pub pc: u32,
    pub flags: Flags,
    /// Number of the running exception, 0 in Thread mode.
    pub ipsr: u32,
    pub control: u32,
    pub primask: bool,
    pub faultmask: bool,
    pub basepri: u8,
    pub cycles: u64,
    /// Single-precision registers and the status of the floating-point unit.
    pub s: [u32; 32],
    pub fpscr: u32,
    /// The event register of WFE. The chip sets it when another core executes SEV.
    pub event: bool,
    /// Set by SEV and by SYSRESETREQ, for the chip to see and clear.
    pub event_sent: bool,
    pub reset_requested: bool,

    /// The stack pointer that is not in use, of MSP and PSP.
    other_sp: u32,
    thumb: bool,
    it: u8,
    /// Address of the last exclusive load.
    exclusive: Option<u32>,
    sleep: Sleep,
    lockup: Option<Stop>,
    stop_at: Vec<u32>,
    /// The breakpoint at `pc` has been reported; the next step passes it.
    reported: bool,
    /// Cycles of the instruction under way.
    cost: u32,
    nvic: Nvic,
    system: System,
    tick: SysTick,
    mpu: Mpu,
    system_uses: u32,
}

impl Cpu {
    /// A core before its first reset.
    pub fn new(config: Config) -> Cpu {
        Cpu {
            r: [0; 16],
            pc: 0,
            flags: Flags::default(),
            ipsr: 0,
            control: 0,
            primask: false,
            faultmask: false,
            basepri: 0,
            cycles: 0,
            s: [0; 32],
            fpscr: 0,
            event: false,
            event_sent: false,
            reset_requested: false,
            other_sp: 0,
            thumb: true,
            it: 0,
            exclusive: None,
            sleep: Sleep::Awake,
            lockup: None,
            stop_at: Vec::new(),
            reported: false,
            cost: 0,
            nvic: Nvic::new(),
            system: System::new(&config),
            tick: SysTick::new(),
            mpu: Mpu::new(),
            system_uses: 0,
            config,
        }
    }

    /// If the core comes back to the same state, without `Bus` accesses that matter, it goes round
    /// in circles until something outside changes. None with a floating-point unit, whose
    /// registers are left out.
    pub fn state(&self) -> Option<State> {
        (!self.config.fpu).then(|| State {
            pc: self.pc,
            // R15 is written before every use.
            r: std::array::from_fn(|register| self.r[register]),
            other_sp: self.other_sp,
            flags: self.flags,
            ipsr: self.ipsr,
            control: self.control,
            primask: self.primask,
            faultmask: self.faultmask,
            basepri: self.basepri,
            event: self.event,
            it: self.it,
            exclusive: self.exclusive,
            changed: self.nvic.changed,
            system_uses: self.system_uses,
        })
    }

    /// Puts the core into a state it had since its last reset. Time and the registers of the core
    /// itself stay as they are.
    pub fn restore(&mut self, state: &State) {
        self.pc = state.pc;
        self.r[..15].copy_from_slice(&state.r);
        self.other_sp = state.other_sp;
        self.flags = state.flags;
        self.ipsr = state.ipsr;
        self.control = state.control;
        self.primask = state.primask;
        self.faultmask = state.faultmask;
        self.basepri = state.basepri;
        self.event = state.event;
        self.it = state.it;
        self.exclusive = state.exclusive;
        self.nvic.changed = state.changed;
        self.reported = false;
    }

    /// Resets the core and reads stack pointer and start address from the vector table. Time goes on.
    pub fn reset(&mut self, bus: &mut impl Bus, vector_table: u32) {
        let (cycles, stop_at) = (self.cycles, std::mem::take(&mut self.stop_at));
        *self = Cpu::new(self.config.clone());
        self.cycles = cycles;
        self.stop_at = stop_at;
        self.system.vtor = vector_table;
        let mut word = |addr| bus.read(addr, 4).map_or(0, |(value, _)| value);
        self.r[13] = word(vector_table) & !3;
        self.r[14] = !0;
        let start = word(vector_table.wrapping_add(4));
        self.pc = start & !1;
        self.thumb = start & 1 != 0;
    }

    fn instruction(&mut self, bus: &mut impl Bus) -> Result<(), Trap> {
        if !self.thumb {
            return Err(Trap::usage(system::INVSTATE));
        }
        let pc = self.pc;
        let first = self.fetch(bus, pc)?;
        let op = if decode::is_wide(first) {
            let second = self.fetch(bus, pc.wrapping_add(2))?;
            self.pc = pc.wrapping_add(4);
            decode::wide(first, second, &self.config)
        } else {
            self.pc = pc.wrapping_add(2);
            decode::narrow(first, self.it != 0, self.config.arch)
        };
        self.r[15] = pc.wrapping_add(4);
        if self.it != 0 {
            let condition = self.it >> 4;
            // ITAdvance(), ARMv7-M A7.3.3
            self.it = if self.it & 7 == 0 {
                0
            } else {
                self.it & 0xE0 | self.it << 1 & 0x1F
            };
            if !self.condition(condition) && !matches!(op, Op::Breakpoint) {
                return Ok(());
            }
        }
        self.execute(bus, op)
    }

    /// ConditionPassed(), ARMv7-M A7.3.1
    fn condition(&self, condition: u8) -> bool {
        let Flags { n, z, c, v, .. } = self.flags;
        let holds = match condition >> 1 {
            0 => z,
            1 => c,
            2 => n,
            3 => v,
            4 => c && !z,
            5 => n == v,
            6 => n == v && !z,
            _ => return true,
        };
        holds != (condition & 1 != 0)
    }

    /// The program status register with all its parts.
    pub fn xpsr(&self) -> u32 {
        self.apsr() | (self.it as u32 & 3) << 25 | (self.thumb as u32) << 24 | (self.it as u32 >> 2) << 10 | self.ipsr
    }

    pub fn apsr(&self) -> u32 {
        let f = &self.flags;
        (f.n as u32) << 31
            | (f.z as u32) << 30
            | (f.c as u32) << 29
            | (f.v as u32) << 28
            | (f.q as u32) << 27
            | (f.ge as u32) << 16
    }

    fn set_flags(&mut self, psr: u32) {
        let bit = |n: u32| psr >> n & 1 != 0;
        self.flags.n = bit(31);
        self.flags.z = bit(30);
        self.flags.c = bit(29);
        self.flags.v = bit(28);
        if self.config.arch >= Arch::V7M {
            self.flags.q = bit(27);
        }
    }

    fn set_ge(&mut self, psr: u32) {
        if self.config.arch == Arch::V7EM {
            self.flags.ge = (psr >> 16 & 15) as u8;
        }
    }

    fn on_process_stack(&self) -> bool {
        self.ipsr == 0 && self.control & 2 != 0
    }

    pub fn msp(&self) -> u32 {
        if self.on_process_stack() {
            self.other_sp
        } else {
            self.r[13]
        }
    }

    pub fn psp(&self) -> u32 {
        if self.on_process_stack() {
            self.r[13]
        } else {
            self.other_sp
        }
    }

    fn set_msp(&mut self, value: u32) {
        let sp = if self.on_process_stack() {
            &mut self.other_sp
        } else {
            &mut self.r[13]
        };
        *sp = value & !3;
    }

    fn set_psp(&mut self, value: u32) {
        let sp = if self.on_process_stack() {
            &mut self.r[13]
        } else {
            &mut self.other_sp
        };
        *sp = value & !3;
    }

    /// Mode and CONTROL.SPSEL together choose the stack pointer.
    fn set_mode(&mut self, ipsr: u32, control: u32) {
        let before = self.on_process_stack();
        self.ipsr = ipsr;
        self.control = control;
        if before != self.on_process_stack() {
            std::mem::swap(&mut self.r[13], &mut self.other_sp);
        }
    }

    /// SCR.SLEEPDEEP: the sleep that WFI and WFE ask for is the deep one.
    pub fn sleeps_deeply(&self) -> bool {
        self.system.sleeps_deeply()
    }

    fn privileged(&self) -> bool {
        self.ipsr != 0 || self.control & 1 == 0
    }
}

impl Processor for Cpu {
    fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Enters a pending exception or executes one instruction.
    fn step(&mut self, bus: &mut impl Bus) -> Stop {
        if let Some(lines) = bus.interrupts() {
            self.set_interrupts(lines);
        }
        if self.cycles >= self.tick.due {
            self.tick_expired();
        }
        if self.nvic.changed {
            self.nvic.changed = false;
            if let Some(exception) = self.next_exception() {
                self.sleep = Sleep::Awake;
                self.cost = self.config.timing.exception_entry;
                self.enter(bus, exception, self.pc);
                self.cycles += self.cost as u64;
                return self.lockup.unwrap_or(Stop::Ran);
            }
        }
        if let Some(stop) = self.lockup {
            return stop;
        }
        if self.sleep != Sleep::Awake && !self.wakes() {
            return Stop::Waiting;
        }

        let pc = self.pc;
        if self.stop_at.contains(&pc) && !self.reported {
            self.reported = true;
            return Stop::Breakpoint { pc };
        }
        self.cost = 1;
        let it = self.it;
        let stop = match self.instruction(bus) {
            Ok(()) => {
                self.reported = false;
                Stop::Ran
            }
            Err(trap) => self.trap(bus, trap, pc, it),
        };
        self.cycles += self.cost as u64;
        stop
    }

    fn wake(&self) -> Option<u64> {
        (self.tick.due != u64::MAX).then_some(self.tick.due)
    }

    fn skip_to(&mut self, cycle: u64) {
        self.cycles = self.cycles.max(cycle);
    }

    /// Numbered as in the Debug Core Register Selector Register, ARMv7-M C1.6.3: R0 to R12, SP, LR
    /// and the address of the next instruction, 16 xPSR, 17 MSP, 18 PSP, 20 CONTROL with the masks,
    /// 33 FPSCR, from 64 on S0 to S31.
    fn register(&self, number: u8) -> Option<u32> {
        Some(match number {
            15 => self.pc,
            0..=14 => self.r[number as usize],
            16 => self.xpsr(),
            17 => self.msp(),
            18 => self.psp(),
            20 => {
                let masks = [
                    self.primask as u8,
                    self.basepri,
                    self.faultmask as u8,
                    self.control as u8,
                ];
                u32::from_le_bytes(masks)
            }
            33 if self.config.fpu => self.fpscr,
            64..=95 if self.config.fpu => self.s[number as usize - 64],
            _ => return None,
        })
    }

    fn set_register(&mut self, number: u8, value: u32) -> bool {
        match number {
            13 => self.r[13] = value & !3,
            15 => self.set_pc(value & !1),
            0..=14 => self.r[number as usize] = value,
            // Not the number of the running exception, which decides about the stack in use.
            16 => {
                self.set_flags(value);
                self.set_ge(value);
                self.thumb = value & 1 << 24 != 0;
                if self.config.arch >= Arch::V7M {
                    self.it = (value >> 25 & 3 | value >> 8 & 0xFC) as u8;
                }
            }
            17 => self.set_msp(value),
            18 => self.set_psp(value),
            33 if self.config.fpu => self.fpscr = value & system::FPSCR_BITS,
            64..=95 if self.config.fpu => self.s[number as usize - 64] = value,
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
