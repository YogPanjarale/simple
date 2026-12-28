//! DPORT: clock gates and resets, the interrupt matrix of both cores, start and stop of the APP
//! CPU, the flash caches and their address tables.
//!
//! The caches themselves are not modelled: no misses and no stale lines.

use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::Sys;

/// An entry from here on leads nowhere, or to external RAM, which is not modelled.
const NOWHERE: u32 = 1 << 8;
/// Entries of the table of a core that the hardware has room for.
const ENTRIES: usize = 2048;

/// The windows of the caches that can show flash: from where to where, the first table entry, and
/// the bit of CACHE_CTRL1 that closes it. ESP32 reference manual, "Cache" and "MMU".
const WINDOWS: [(u32, u32, u32, u32); 4] = [
    (0x3f40_0000, 0x3f80_0000, 0, 1 << 4),
    // What lies below is internal memory.
    (0x400d_0000, 0x4040_0000, 64 + 13, 1 << 0),
    (0x4040_0000, 0x4080_0000, 128, 1 << 1),
    (0x4080_0000, 0x40c0_0000, 192, 1 << 2),
];

pub struct Dport {
    pub r: Regs,
    /// Table of each core, words from 0x3ff10000 and 0x3ff12000.
    tables: [Vec<u32>; 2],
}

pub enum Effect {
    None,
    Clocks,
    /// Peripherals whose reset line was raised, as in PERIP_RST_EN.
    Reset(u32),
    /// The APP CPU was started or stopped.
    Cores,
}

impl Dport {
    pub fn new(s: &Sys) -> Dport {
        Dport {
            r: Regs::new(s.table, "DPORT", 0x1000),
            tables: [vec![NOWHERE; ENTRIES], vec![NOWHERE; ENTRIES]],
        }
    }

    pub fn reset(&mut self) {
        self.r.reset();
        self.tables.iter_mut().for_each(|table| table.fill(NOWHERE));
    }

    /// Interrupt inputs of a core, from the sources that are active.
    pub fn lines(&self, core: usize, mut active: u128) -> u32 {
        let first = [DPORT_PRO_MAC_INTR_MAP_REG, DPORT_APP_MAC_INTR_MAP_REG][core];
        let mut lines = 0;
        while active != 0 {
            let source = active.trailing_zeros();
            active &= active - 1;
            lines |= 1 << (self.r[first + 4 * source] & 31);
        }
        lines
    }

    // Flash caches

    fn control(core: usize) -> u32 {
        [DPORT_PRO_CACHE_CTRL_REG, DPORT_APP_CACHE_CTRL_REG][core]
    }

    pub fn cache_on(&self, core: usize) -> bool {
        DPORT_PRO_CACHE_ENABLE.on(self.r[Dport::control(core)])
    }

    /// Whether an address is in a window of the flash cache.
    pub fn cached(address: u32) -> bool {
        WINDOWS.iter().any(|window| (window.0..window.1).contains(&address))
    }

    /// Where in the flash a core finds an address of one of the windows.
    #[inline]
    pub fn translate(&self, core: usize, address: u32) -> Option<u32> {
        let (start, _, first, closed) = WINDOWS
            .into_iter()
            .find(|window| (window.0..window.1).contains(&address))?;
        let windows = [DPORT_PRO_CACHE_CTRL1_REG, DPORT_APP_CACHE_CTRL1_REG][core];
        if !self.cache_on(core) || self.r[windows] & closed != 0 {
            return None;
        }
        let entry = self.tables[core][(first + ((address - start) >> 16)) as usize];
        (entry < NOWHERE).then_some(entry << 16 | address & 0xffff)
    }

    pub fn read_table(&self, core: usize, offset: u32) -> u32 {
        self.tables[core][offset as usize / 4 % ENTRIES]
    }

    pub fn write_table(&mut self, core: usize, offset: u32, value: u32) {
        self.tables[core][offset as usize / 4 % ENTRIES] = value;
    }

    // Registers

    /// `active`: the interrupt sources as each core sees them.
    pub fn read(&self, active: [u128; 2], offset: u32) -> u32 {
        let word = |sources: u128, first: u32| (sources >> (8 * (offset - first))) as u32;
        match offset {
            DPORT_PRO_INTR_STATUS_0_REG..=DPORT_PRO_INTR_STATUS_2_REG => word(active[0], DPORT_PRO_INTR_STATUS_0_REG),
            DPORT_APP_INTR_STATUS_0_REG..=DPORT_APP_INTR_STATUS_2_REG => word(active[1], DPORT_APP_INTR_STATUS_0_REG),
            // The cache is idle: programs wait for that before they switch it off.
            DPORT_PRO_DCACHE_DBUG0_REG | DPORT_APP_DCACHE_DBUG0_REG => 1 << 7,
            _ => self.r[offset],
        }
    }

    pub fn write(&mut self, s: &mut Sys, offset: u32, value: u32) -> Effect {
        let old = self.r.store(offset, value);
        match offset {
            DPORT_PERIP_RST_EN_REG => return Effect::Reset(value & !old),
            DPORT_CPU_PER_CONF_REG => return Effect::Clocks,
            DPORT_PRO_CACHE_CTRL_REG | DPORT_APP_CACHE_CTRL_REG => {
                // Emptying the cache takes no time.
                let flushed = DPORT_PRO_CACHE_FLUSH_ENA.get(value);
                self.r.set(offset, DPORT_PRO_CACHE_FLUSH_DONE, flushed);
            }
            DPORT_APPCPU_CTRL_A_REG | DPORT_APPCPU_CTRL_B_REG | DPORT_APPCPU_CTRL_C_REG => return Effect::Cores,
            DPORT_CPU_INTR_FROM_CPU_0_REG..=DPORT_CPU_INTR_FROM_CPU_3_REG => {
                let number = ((offset - DPORT_CPU_INTR_FROM_CPU_0_REG) / 4) as u8;
                s.set_irq(ETS_FROM_CPU_INTR0_SOURCE + number, value & 1 != 0);
            }
            DPORT_PRO_MAC_INTR_MAP_REG..=DPORT_APP_CACHE_IA_INT_MAP_REG => s.irq_dirty = true,
            _ => {}
        }
        Effect::None
    }

    /// Whether a peripheral has no clock or is held in reset. `bit` as in PERIP_CLK_EN.
    pub fn gated(&self, bit: u8) -> bool {
        self.r[DPORT_PERIP_CLK_EN_REG] >> bit & 1 == 0 || self.r[DPORT_PERIP_RST_EN_REG] >> bit & 1 != 0
    }

    /// The APP CPU is held in reset or has no clock.
    pub fn app_off(&self) -> bool {
        self.r[DPORT_APPCPU_CTRL_A_REG] & 1 != 0 || self.r[DPORT_APPCPU_CTRL_B_REG] & 1 == 0
    }

    pub fn app_stalled(&self) -> bool {
        self.r[DPORT_APPCPU_CTRL_C_REG] & 1 != 0
    }
}
