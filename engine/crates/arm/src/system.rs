//! Registers of the core at 0xE000E000: NVIC, System Control Block, SysTick, MPU, FPU control.
//! ARMv7-M B3.2 to B3.5, ARMv6-M B3.2 to B3.5.

use crate::exception::number::*;
use crate::{Arch, Config, Cpu};

// Configurable Fault Status Register, ARMv7-M B3.2.15
pub(crate) const IACCVIOL: u32 = 1;
pub(crate) const DACCVIOL: u32 = 1 << 1;
pub(crate) const MUNSTKERR: u32 = 1 << 3;
pub(crate) const MSTKERR: u32 = 1 << 4;
pub(crate) const MLSPERR: u32 = 1 << 5;
const MMARVALID: u32 = 1 << 7;
pub(crate) const IBUSERR: u32 = 1 << 8;
pub(crate) const PRECISERR: u32 = 1 << 9;
pub(crate) const IMPRECISERR: u32 = 1 << 10;
pub(crate) const UNSTKERR: u32 = 1 << 11;
pub(crate) const STKERR: u32 = 1 << 12;
pub(crate) const LSPERR: u32 = 1 << 13;
const BFARVALID: u32 = 1 << 15;
pub(crate) const UNDEFINSTR: u32 = 1 << 16;
pub(crate) const INVSTATE: u32 = 1 << 17;
pub(crate) const INVPC: u32 = 1 << 18;
pub(crate) const NOCP: u32 = 1 << 19;
pub(crate) const UNALIGNED: u32 = 1 << 24;
pub(crate) const DIVBYZERO: u32 = 1 << 25;
// HardFault Status Register, B3.2.16
pub(crate) const VECTTBL: u32 = 1 << 1;
pub(crate) const FORCED: u32 = 1 << 30;
pub(crate) const DEBUGEVT: u32 = 1 << 31;
// CONTROL, B1.4.4
pub(crate) const NPRIV: u32 = 1;
pub(crate) const SPSEL: u32 = 2;
pub(crate) const FPCA: u32 = 4;
// Floating-point Context Control Register, B3.2.21
pub(crate) const LSPACT: u32 = 1;
pub(crate) const LSPEN: u32 = 1 << 30;
pub(crate) const ASPEN: u32 = 1 << 31;
/// The bits of FPSCR that exist, A2.5.3
pub(crate) const FPSCR_BITS: u32 = 0xF7C0_009F;

/// Active and pending bits of the System Handler Control and State Register, B3.2.13.
const ACTIVE_BITS: [(u32, u32); 7] = [
    (MEM_MANAGE, 0),
    (BUS_FAULT, 1),
    (USAGE_FAULT, 3),
    (SVCALL, 7),
    (DEBUG_MONITOR, 8),
    (PENDSV, 10),
    (SYSTICK, 11),
];
const PENDING_BITS: [(u32, u32); 4] = [(USAGE_FAULT, 12), (MEM_MANAGE, 13), (BUS_FAULT, 14), (SVCALL, 15)];
/// MemManage, BusFault and UsageFault, enabled by bits 16 to 18 of the same register.
const FAULTS: u32 = 7 << MEM_MANAGE;

/// ID_PFR0 to ID_MMFR3, table 4-1 of both the Cortex-M3 and the Cortex-M4 TRM.
const FEATURES: [u32; 8] = [0x30, 0x200, 0x0010_0000, 0, 0x0010_0030, 0, 0x0100_0000, 0];
/// ID_ISAR0 to ID_ISAR4, same tables.
const INSTRUCTION_SET_M3: [u32; 5] = [0x0110_0110, 0x0211_1000, 0x2111_2231, 0x0111_1110, 0x0131_0132];
const INSTRUCTION_SET_M4: [u32; 5] = [0x0114_1110, 0x0211_2000, 0x2123_2231, 0x0111_1131, 0x0131_0132];

pub(crate) fn is_control_space(addr: u32) -> bool {
    addr >> 12 == 0xE000E
}

pub(crate) struct System {
    pub vtor: u32,
    /// PRIGROUP
    pub priority_group: u32,
    pub hard_fault_status: u32,
    pub coprocessors: u32,
    pub fp_control: u32,
    pub fp_address: u32,
    pub fp_default: u32,
    auxiliary: u32,
    sleep_control: u32,
    configuration: u32,
    fault_status: u32,
    /// MMFAR and BFAR are one register, Cortex-M3 TRM table 4-1.
    fault_address: u32,
}

impl System {
    pub fn new(config: &Config) -> System {
        System {
            vtor: 0,
            priority_group: 0,
            hard_fault_status: 0,
            coprocessors: 0,
            fp_control: if config.fpu { ASPEN | LSPEN } else { 0 },
            fp_address: 0,
            fp_default: 0,
            auxiliary: 0,
            sleep_control: 0,
            // STKALIGN, and on ARMv6-M UNALIGN_TRP: both fixed there
            configuration: if config.arch == Arch::V6M { 0x208 } else { 0x200 },
            fault_status: 0,
            fault_address: 0,
        }
    }

    pub fn returns_early(&self) -> bool {
        self.configuration & 1 != 0
    }

    pub fn traps_unaligned(&self) -> bool {
        self.configuration & 1 << 3 != 0
    }

    pub fn traps_division_by_zero(&self) -> bool {
        self.configuration & 1 << 4 != 0
    }

    pub fn aligns_stack(&self) -> bool {
        self.configuration & 1 << 9 != 0
    }

    pub fn sleeps_on_exit(&self) -> bool {
        self.sleep_control & 1 << 1 != 0
    }

    pub fn sleeps_deeply(&self) -> bool {
        self.sleep_control & 1 << 2 != 0
    }

    pub fn wakes_on_pending(&self) -> bool {
        self.sleep_control & 1 << 4 != 0
    }

    /// Not with DISDEFWBUF, Cortex-M3 TRM 4.3.2.
    pub fn buffers_writes(&self) -> bool {
        self.auxiliary & 2 == 0
    }

    pub fn record(&mut self, status: u32, address: Option<u32>) {
        self.fault_status |= status;
        if let Some(address) = address {
            self.fault_address = address;
            self.fault_status &= !(MMARVALID | BFARVALID);
            self.fault_status |= if status & 0xFF != 0 { MMARVALID } else { BFARVALID };
        }
    }
}

/// Counts down from RELOAD to 0 and sets COUNTFLAG when it arrives there, ARMv7-M B3.3. The value
/// is computed when it is read.
pub(crate) struct SysTick {
    control: u32,
    count_flag: bool,
    reload: u32,
    /// The value while it stands still; while it runs, what it was last loaded with.
    value: u32,
    /// Cycle in which it reaches 0, never if it does not run.
    pub due: u64,
}

impl SysTick {
    pub fn new() -> SysTick {
        SysTick {
            control: 0,
            count_flag: false,
            reload: 0,
            value: 0,
            due: u64::MAX,
        }
    }

    fn running(&self) -> bool {
        self.control & 1 != 0
    }
}

impl Cpu {
    /// Core cycles per count: 1, or those of the external clock.
    fn tick_length(&self) -> u64 {
        if self.tick.control & 4 != 0 || self.config.systick_reference == 0 {
            1
        } else {
            self.config.systick_reference
        }
    }

    /// Loading takes one count, so that a round has RELOAD + 1 of them.
    fn load_tick(&mut self, from: u64) {
        self.tick.value = self.tick.reload;
        self.tick.due = if self.tick.reload == 0 {
            u64::MAX
        } else {
            from + (self.tick.reload as u64 + 1) * self.tick_length()
        };
    }

    pub(crate) fn tick_expired(&mut self) {
        while self.tick.due <= self.cycles {
            self.load_tick(self.tick.due);
        }
        self.tick.count_flag = true;
        if self.tick.control & 2 != 0 {
            self.pend(SYSTICK);
        }
    }

    fn tick_value(&self) -> u32 {
        if !self.tick.running() {
            return self.tick.value;
        }
        if self.tick.due == u64::MAX {
            return 0;
        }
        let left = (self.tick.due - self.cycles).div_ceil(self.tick_length());
        // One count more than was loaded: it stands at 0 and is about to load.
        if left > self.tick.value as u64 {
            0
        } else {
            left as u32
        }
    }

    fn write_tick_control(&mut self, value: u32) {
        let now = self.tick_value();
        let control = if self.config.systick_reference == 0 {
            value & 3 | 4
        } else {
            value & 7
        };
        self.tick.control = control;
        self.tick.value = now;
        self.tick.due = u64::MAX;
        if control & 1 != 0 {
            if now == 0 {
                self.load_tick(self.cycles);
            } else {
                self.tick.due = self.cycles + now as u64 * self.tick_length();
            }
        }
    }

    /// `None` means a BusFault, as for all of this without privileges.
    pub(crate) fn read_system(&mut self, addr: u32, size: u32, privileged: bool) -> Option<u32> {
        if !privileged {
            return None;
        }
        let word = self.read_register(addr & 0xFFC);
        Some(match size {
            1 => word >> (8 * (addr & 3)) & 0xFF,
            2 => word >> (8 * (addr & 2)) & 0xFFFF,
            _ => word,
        })
    }

    pub(crate) fn write_system(&mut self, addr: u32, size: u32, value: u32, privileged: bool) -> Option<()> {
        let register = addr & 0xFFC;
        if !privileged && !(register == 0xF00 && self.system.configuration & 2 != 0) {
            return None;
        }
        let shift = 8 * (addr & 3);
        let value = match size {
            4 => value,
            // The other bytes of a status register get 0, which clears nothing there.
            _ => {
                let mask = (1 << (8 * size)) - 1;
                let rest = if matches!(register, 0x400..=0x7FC | 0xD18..=0xD20) {
                    self.read_register(register) & !(mask << shift)
                } else {
                    0
                };
                rest | (value & mask) << shift
            }
        };
        self.write_register(register, value);
        self.nvic.changed = true;
        Some(())
    }

    fn read_register(&mut self, register: u32) -> u32 {
        let v7 = self.config.arch >= Arch::V7M;
        let word = 1 + (register >> 2 & 7) as usize;
        match register {
            0x004 if v7 => (self.config.interrupts as u32 - 1) / 32,
            0x008 => self.system.auxiliary,
            0x010 => {
                let flag = std::mem::take(&mut self.tick.count_flag) as u32;
                let fixed = if self.config.systick_reference == 0 { 4 } else { 0 };
                self.tick.control | fixed | flag << 16
            }
            0x014 => self.tick.reload,
            0x018 => self.tick_value(),
            // NOREF: there is no external clock
            0x01C => ((self.config.systick_reference == 0) as u32) << 31,
            0x100..=0x11C | 0x180..=0x19C => self.nvic.enabled[word],
            0x200..=0x21C | 0x280..=0x29C => self.nvic.pending[word],
            0x300..=0x31C if v7 => self.nvic.active[word],
            0x400..=0x4EC => self.read_priorities(register - 0x400 + INTERRUPT),
            0xD00 => self.config.cpuid,
            0xD04 => self.interrupt_state(),
            0xD08 => self.system.vtor,
            0xD0C => 0xFA05_0000 | self.system.priority_group << 8,
            0xD10 => self.system.sleep_control,
            0xD14 => self.system.configuration,
            0xD18..=0xD20 => self.read_priorities(register - 0xD18 + 4),
            0xD90 => (self.config.mpu_regions as u32) << 8,
            0xD94 => self.mpu.control,
            0xD98 => self.mpu.region as u32,
            0xD9C | 0xDA4 | 0xDAC | 0xDB4 => self.mpu.base[self.mpu.region] | self.mpu.region as u32,
            0xDA0 | 0xDA8 | 0xDB0 | 0xDB8 => self.mpu.attributes[self.mpu.region],
            _ if !v7 => 0,
            0xD24 => self.handler_state(),
            0xD28 => self.system.fault_status,
            0xD2C => self.system.hard_fault_status,
            0xD34 | 0xD38 => self.system.fault_address,
            0xD40..=0xD5C => FEATURES[(register - 0xD40) as usize / 4],
            0xD60..=0xD70 => {
                let set = if self.config.arch == Arch::V7EM {
                    INSTRUCTION_SET_M4
                } else {
                    INSTRUCTION_SET_M3
                };
                set[(register - 0xD60) as usize / 4]
            }
            _ if !self.config.fpu => 0,
            0xD88 => self.system.coprocessors,
            0xF34 => self.system.fp_control,
            0xF38 => self.system.fp_address,
            0xF3C => self.system.fp_default,
            // Media and VFP feature registers, Cortex-M4 TRM table 7-3
            0xF40 => 0x1011_0021,
            0xF44 => 0x1100_0011,
            _ => 0,
        }
    }

    fn write_register(&mut self, register: u32, value: u32) {
        let v7 = self.config.arch >= Arch::V7M;
        let word = 1 + (register >> 2 & 7) as usize;
        let lines = self.config.interrupts.saturating_sub(32 * (word - 1));
        let exist = if lines >= 32 { !0 } else { (1 << lines) - 1 };
        match register {
            0x008 => self.system.auxiliary = value,
            0x010 => self.write_tick_control(value),
            0x014 => self.tick.reload = value & 0xFF_FFFF,
            0x018 => {
                self.tick.count_flag = false;
                self.tick.value = 0;
                if self.tick.running() {
                    self.load_tick(self.cycles);
                }
            }
            0x100..=0x11C => self.nvic.enabled[word] |= value & exist,
            0x180..=0x19C => self.nvic.enabled[word] &= !value,
            0x200..=0x21C => self.pend_all(word, value & exist),
            0x280..=0x29C => self.nvic.clear_pending(word, value),
            0x400..=0x4EC => self.write_priorities(register - 0x400 + INTERRUPT, value),
            0xD04 => {
                for (bit, exception) in [(31, NMI), (28, PENDSV), (26, SYSTICK)] {
                    if value & 1 << bit != 0 {
                        self.pend(exception);
                    }
                }
                for (bit, exception) in [(27, PENDSV), (25, SYSTICK)] {
                    if value & 1 << bit != 0 {
                        self.nvic.clear_pending(0, 1 << exception);
                    }
                }
            }
            0xD08 => self.system.vtor = value & if v7 { !0x7F } else { !0xFF },
            // Only with the key, ARMv7-M B3.2.6
            0xD0C if value >> 16 == 0x05FA => {
                self.reset_requested |= value & 4 != 0;
                if v7 {
                    self.system.priority_group = value >> 8 & 7;
                }
            }
            0xD10 => self.system.sleep_control = value & 0x16,
            0xD14 if v7 => self.system.configuration = value & 0x31B,
            0xD18..=0xD20 => self.write_priorities(register - 0xD18 + 4, value),
            _ if self.config.mpu_regions > 0 && matches!(register, 0xD94..=0xDB8) => {
                self.write_protection(register, value)
            }
            _ if !v7 => {}
            0xD24 => {
                self.nvic.enabled[0] = self.nvic.enabled[0] & !FAULTS | value >> 12 & FAULTS;
                for (exception, bit) in ACTIVE_BITS {
                    self.nvic.active[0] = self.nvic.active[0] & !(1 << exception) | (value >> bit & 1) << exception;
                }
                for (exception, bit) in PENDING_BITS {
                    self.nvic.pending[0] = self.nvic.pending[0] & !(1 << exception) | (value >> bit & 1) << exception;
                }
            }
            0xD28 => self.system.fault_status &= !value,
            0xD2C => self.system.hard_fault_status &= !value,
            0xD34 | 0xD38 => self.system.fault_address = value,
            0xF00 if (value as usize & 0x1FF) < self.config.interrupts => self.pend(INTERRUPT + (value & 0x1FF)),
            _ if !self.config.fpu => {}
            0xD88 => self.system.coprocessors = value & 0xF << 20,
            0xF34 => self.system.fp_control = value & (ASPEN | LSPEN | 0x17B),
            0xF38 => self.system.fp_address = value & !7,
            0xF3C => self.system.fp_default = value & 0x07C0_0000,
            _ => {}
        }
    }

    fn pend_all(&mut self, word: usize, bits: u32) {
        for bit in (0..32).filter(|bit| bits >> bit & 1 != 0) {
            self.pend(INTERRUPT + 32 * (word as u32 - 1) + bit);
        }
    }

    /// Interrupt Control and State Register, ARMv7-M B3.2.4
    fn interrupt_state(&self) -> u32 {
        let system = self.nvic.pending[0];
        let interrupts = self.nvic.pending[1..].iter().any(|&word| word != 0);
        let at_base = self.config.arch >= Arch::V7M && self.nvic.at_base();
        self.ipsr
            | (at_base as u32) << 11
            | self.most_urgent().unwrap_or(0) << 12
            | (interrupts as u32) << 22
            | (system >> SYSTICK & 1) << 26
            | (system >> PENDSV & 1) << 28
            | (system >> NMI & 1) << 31
    }

    fn handler_state(&self) -> u32 {
        let active = ACTIVE_BITS
            .iter()
            .map(|(exception, bit)| (self.nvic.active[0] >> exception & 1) << bit);
        let pending = PENDING_BITS
            .iter()
            .map(|(exception, bit)| (self.nvic.pending[0] >> exception & 1) << bit);
        active
            .chain(pending)
            .fold((self.nvic.enabled[0] & FAULTS) << 12, |all, bit| all | bit)
    }

    fn read_priorities(&self, first: u32) -> u32 {
        let first = first as usize;
        u32::from_le_bytes(self.nvic.priority[first..first + 4].try_into().unwrap())
    }

    fn write_priorities(&mut self, first: u32, value: u32) {
        let implemented = !(0xFF >> self.config.priority_bits) as u8;
        for (i, byte) in value.to_le_bytes().into_iter().enumerate() {
            let exception = first + i as u32;
            let exists = match exception {
                MEM_MANAGE..=USAGE_FAULT | DEBUG_MONITOR => self.config.arch >= Arch::V7M,
                SVCALL | PENDSV | SYSTICK => true,
                _ => exception >= INTERRUPT && ((exception - INTERRUPT) as usize) < self.config.interrupts,
            };
            if exists {
                self.nvic.priority[exception as usize] = byte & implemented;
            }
        }
    }

    /// ARMv7-M B3.5.5 to B3.5.9. Regions of ARMv6-M have at least 256 bytes.
    fn write_protection(&mut self, register: u32, value: u32) {
        let count = self.config.mpu_regions;
        match register {
            0xD94 => self.mpu.control = value & 7,
            0xD98 => self.mpu.region = (value & 0xFF) as usize % count,
            _ if register & 4 != 0 => {
                if value & 0x10 != 0 {
                    self.mpu.region = (value & 15) as usize % count;
                }
                let smallest = if self.config.arch == Arch::V6M { 0xFF } else { 0x1F };
                self.mpu.base[self.mpu.region] = value & !smallest;
            }
            _ => self.mpu.attributes[self.mpu.region] = value & 0x173F_FF3F,
        }
    }
}
