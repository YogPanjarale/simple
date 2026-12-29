//! From an address of the program to the bus: privilege, alignment, protection, bit-banding.

use crate::exception::Trap;
use crate::system::{self, UNALIGNED};
use crate::{Arch, Cpu};
use silicon::core::Bus;
use silicon::mem::Fault;

/// The private peripheral bus, ARMv7-M B3.1.1.
fn is_private(addr: u32) -> bool {
    addr >> 20 == 0xE00
}

/// Data watchpoint unit, ARMv6-M C1.8. A program may look for a cycle counter here: there is
/// none, only the two comparators of the Cortex-M0+ in the RP2040 (datasheet 2.4), and writes
/// change nothing.
fn small_watchpoint_unit(addr: u32) -> Option<u32> {
    match addr & !3 {
        0xE000_1000 => Some(2 << 28),
        0xE000_1004..=0xE000_1FFF => Some(0),
        _ => None,
    }
}

/// Addresses that never hold code in the default memory map, ARMv7-M table B3-1: peripherals,
/// external devices and everything from the private peripheral bus on.
fn never_executes(addr: u32) -> bool {
    matches!(addr >> 29, 2 | 5 | 6 | 7)
}

/// Memory protection unit, PMSAv7: ARMv7-M B3.5, ARMv6-M B3.5.
pub(crate) struct Mpu {
    pub control: u32,
    pub region: usize,
    pub base: [u32; 8],
    pub attributes: [u32; 8],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
    Execute,
}

impl Mpu {
    pub fn new() -> Mpu {
        Mpu {
            control: 0,
            region: 0,
            base: [0; 8],
            attributes: [0; 8],
        }
    }

    /// Access permission and execute-never of the highest enabled region with this address.
    fn find(&self, addr: u32) -> Option<(u32, bool)> {
        (0..8).rev().find_map(|i| {
            let attributes = self.attributes[i];
            let log = (attributes >> 1 & 31) + 1;
            let offset = addr.wrapping_sub(self.base[i]);
            let inside = attributes & 1 != 0 && log >= 5 && (offset as u64) < 1 << log;
            // Regions of 256 bytes and more consist of eight parts that can be switched off.
            let hidden = log >= 8 && inside && attributes >> (8 + (offset >> (log - 3))) & 1 != 0;
            (inside && !hidden).then_some((attributes >> 24 & 7, attributes & 1 << 28 != 0))
        })
    }
}

/// Table B3-15: AP of a region.
fn permitted(permission: u32, privileged: bool, write: bool) -> bool {
    match permission {
        1 => privileged,
        2 => privileged || !write,
        3 => true,
        5 => privileged && !write,
        6 | 7 => !write,
        _ => false,
    }
}

/// The word and bit that an alias address of the bit-band regions stands for, ARMv7-M B3.1.2 and
/// Cortex-M3 TRM 3.7.
fn bit_band(addr: u32) -> Option<(u32, u32)> {
    matches!(addr >> 24, 0x22 | 0x23 | 0x42 | 0x43).then(|| {
        let offset = addr & 0x01FF_FFFF;
        ((addr & 0xF000_0000) + (offset >> 5), offset >> 2 & 7)
    })
}

impl Cpu {
    fn allowed(&self, addr: u32, access: Access, privileged: bool) -> bool {
        let xn = access == Access::Execute && never_executes(addr);
        let control = self.mpu.control;
        if control & 1 == 0 || xn || is_private(addr) {
            return !xn;
        }
        // HFNMIENA: the MPU also serves HardFault, NMI and FAULTMASK.
        if control & 2 == 0 && self.execution_priority() < 0 {
            return true;
        }
        match self.mpu.find(addr) {
            Some((permission, never)) => {
                permitted(permission, privileged, access == Access::Write) && !(never && access == Access::Execute)
            }
            // PRIVDEFENA: the default map for privileged code
            None => privileged && control & 4 != 0,
        }
    }

    pub(crate) fn fetch(&mut self, bus: &mut impl Bus, addr: u32) -> Result<u16, Trap> {
        if (self.mpu.control & 1 != 0 || never_executes(addr))
            && !self.allowed(addr, Access::Execute, self.privileged())
        {
            return Err(Trap::memory(system::IACCVIOL, addr, false));
        }
        match bus.fetch(addr) {
            Ok((half, wait)) => {
                self.cost += wait;
                Ok(half)
            }
            Err(fault) => Err(Trap::refused(system::IBUSERR, addr, false, fault)),
        }
    }

    pub(crate) fn load(&mut self, bus: &mut impl Bus, addr: u32, size: u32) -> Result<u32, Trap> {
        self.load_as(bus, addr, size, self.privileged())
    }

    pub(crate) fn store(&mut self, bus: &mut impl Bus, addr: u32, size: u32, value: u32) -> Result<(), Trap> {
        self.store_as(bus, addr, size, value, self.privileged())
    }

    pub(crate) fn load_as(&mut self, bus: &mut impl Bus, addr: u32, size: u32, privileged: bool) -> Result<u32, Trap> {
        if addr & (size - 1) != 0 {
            self.check_unaligned(addr)?;
            let mut value = 0;
            for (offset, size) in pieces(addr, size) {
                value |= self.load_as(bus, addr.wrapping_add(offset), size, privileged)? << (8 * offset);
                self.cost += 1;
            }
            // The first part is in the price of the instruction.
            self.cost -= 1;
            return Ok(value);
        }
        if self.mpu.control & 1 != 0 && !self.allowed(addr, Access::Read, privileged) {
            return Err(Trap::memory(system::DACCVIOL, addr, true));
        }
        if let (Arch::V6M, Some(value)) = (self.config.arch, small_watchpoint_unit(addr)) {
            return Ok(value >> (8 * (addr & 3)) & (!0 >> (32 - 8 * size)));
        }
        if is_private(addr) && system::is_control_space(addr) {
            self.system_uses = self.system_uses.wrapping_add(1);
            return self
                .read_system(addr, size, privileged)
                .ok_or(Trap::bus(system::PRECISERR, addr, true));
        }
        if self.config.bit_band {
            if let Some((target, bit)) = bit_band(addr) {
                return self.bus_read(bus, target, 1, addr).map(|value| value >> bit & 1);
            }
        }
        self.bus_read(bus, addr, size, addr)
    }

    pub(crate) fn store_as(
        &mut self,
        bus: &mut impl Bus,
        addr: u32,
        size: u32,
        value: u32,
        privileged: bool,
    ) -> Result<(), Trap> {
        if addr & (size - 1) != 0 {
            self.check_unaligned(addr)?;
            for (offset, size) in pieces(addr, size) {
                self.store_as(bus, addr.wrapping_add(offset), size, value >> (8 * offset), privileged)?;
                self.cost += 1;
            }
            self.cost -= 1;
            return Ok(());
        }
        if self.mpu.control & 1 != 0 && !self.allowed(addr, Access::Write, privileged) {
            return Err(Trap::memory(system::DACCVIOL, addr, true));
        }
        if self.config.arch == Arch::V6M && small_watchpoint_unit(addr).is_some() {
            return Ok(());
        }
        if is_private(addr) && system::is_control_space(addr) {
            self.system_uses = self.system_uses.wrapping_add(1);
            return self
                .write_system(addr, size, value, privileged)
                .ok_or(Trap::bus(system::PRECISERR, addr, true));
        }
        let value = match size {
            1 => value & 0xFF,
            2 => value & 0xFFFF,
            _ => value,
        };
        if self.config.bit_band {
            if let Some((target, bit)) = bit_band(addr) {
                let old = self.bus_read(bus, target, 1, addr)?;
                return self.bus_write(bus, target, 1, old & !(1 << bit) | (value & 1) << bit, addr);
            }
        }
        self.bus_write(bus, addr, size, value, addr)
    }

    /// Stores a word of an exception frame. `status` names the bits of a MemManage fault and a BusFault.
    pub(crate) fn store_frame(
        &mut self,
        bus: &mut impl Bus,
        addr: u32,
        value: u32,
        privileged: bool,
        status: (u32, u32),
    ) -> Result<(), Trap> {
        if !self.allowed(addr, Access::Write, privileged) {
            return Err(Trap::memory(status.0, addr, false));
        }
        match bus.write(addr, 4, value) {
            Ok(wait) => {
                self.cost += wait;
                Ok(())
            }
            Err(fault) => Err(Trap::refused(status.1, addr, false, fault)),
        }
    }

    pub(crate) fn load_frame(&mut self, bus: &mut impl Bus, addr: u32, privileged: bool) -> Result<u32, Trap> {
        self.load_as(bus, addr, 4, privileged)
            .map_err(|trap| trap.stacking(system::MUNSTKERR, system::UNSTKERR))
    }

    /// `named` is the address the program used.
    fn bus_read(&mut self, bus: &mut impl Bus, addr: u32, size: u32, named: u32) -> Result<u32, Trap> {
        match bus.read(addr, size) {
            Ok((value, wait)) => {
                self.cost += wait;
                Ok(value)
            }
            Err(fault) => Err(Trap::refused(system::PRECISERR, named, true, fault)),
        }
    }

    fn bus_write(&mut self, bus: &mut impl Bus, addr: u32, size: u32, value: u32, named: u32) -> Result<(), Trap> {
        match bus.write(addr, size, value) {
            Ok(wait) => {
                self.cost += wait;
                Ok(())
            }
            Err(fault) if fault != Fault::Retry && self.config.arch >= Arch::V7M && self.system.buffers_writes() => {
                self.imprecise_bus_fault();
                Ok(())
            }
            Err(fault) => Err(Trap::refused(system::PRECISERR, named, true, fault)),
        }
    }

    /// ARMv6-M has no unaligned access at all, ARMv7-M only with CCR.UNALIGN_TRP clear.
    fn check_unaligned(&self, addr: u32) -> Result<(), Trap> {
        if self.config.arch == Arch::V6M || self.system.traps_unaligned() || is_private(addr) {
            return Err(Trap::usage_at(UNALIGNED, addr));
        }
        Ok(())
    }

    /// For the instructions that need an aligned address whatever CCR says, ARMv7-M A3.2.1.
    pub(crate) fn check_aligned(&self, addr: u32, size: u32) -> Result<(), Trap> {
        if addr & (size - 1) != 0 {
            Err(Trap::usage_at(UNALIGNED, addr))
        } else {
            Ok(())
        }
    }
}

/// How the core splits an unaligned access: offset and size of the aligned parts.
fn pieces(addr: u32, size: u32) -> impl Iterator<Item = (u32, u32)> {
    let parts: &[(u32, u32)] = match (size, addr & 1) {
        (2, _) => &[(0, 1), (1, 1)],
        (_, 0) => &[(0, 2), (2, 2)],
        _ => &[(0, 1), (1, 2), (3, 1)],
    };
    parts.iter().copied()
}
