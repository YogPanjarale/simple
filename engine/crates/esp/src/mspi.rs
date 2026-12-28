//! SPI0 / SPI1 (the flash controllers), the flash cache and its MMU.
//!
//! SPI1 sends commands to the flash chip on behalf of software. SPI0 serves the
//! cache; here every read goes to the flash itself, so there are no cache misses
//! and no stale lines.

use crate::flash::{Cmd, Flash};
use crate::reg::Regs;
use crate::regs::*;
use crate::sys::{periods, Sys};
use silicon::chip::Severity;
use silicon::mem::Mem;
use silicon::time::Ps;

const USR: u32 = 1 << 18;

/// Entries of the table for the S3, and bits of one: `soc/ext_mem_defs.h`.
const S3_ENTRIES: usize = 512;
const S3_INVALID: u32 = 1 << 14;
const S3_EXTERNAL_RAM: u32 = 1 << 15;

/// The two caches of the S3.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cache {
    Instruction,
    Data,
}

pub struct Mspi {
    c6: bool,
    s3: bool,
    invalid: u32,
    pub spi: [Regs; 2],
    done: Ps,
    pub cache: Regs,
    entries: Vec<u32>,
    /// The cache is on.
    open: bool,
    /// Whether each core of the S3 gets through each cache.
    ways: [[bool; 2]; 2],
    page: u32,
    index: u32,
}

impl Mspi {
    pub fn new(s: &Sys) -> Mspi {
        let c6 = s.c6();
        let r = Regs::new(s.table, "SPI0", 0x400);
        let n = s.each(128, 256, S3_ENTRIES);
        let invalid = s.each(1 << 8, 0, S3_INVALID);
        Mspi {
            c6,
            s3: s.s3(),
            invalid,
            spi: [r.clone(), r],
            done: 0,
            cache: Regs::new(s.table, "EXTMEM", 0x400),
            entries: vec![invalid; n],
            open: false,
            ways: [[false; 2]; 2],
            page: 0x1_0000,
            index: 0,
        }
    }

    pub fn reset(&mut self) {
        self.spi.iter_mut().for_each(Regs::reset);
        self.cache.reset();
        self.entries.fill(self.invalid);
        self.page = 0x1_0000;
        self.open_up();
        self.done = 0;
    }

    // Mapping

    pub fn enabled(&self) -> bool {
        if self.c6 {
            self.cache[c6::EXTMEM_L1_CACHE_CTRL_REG] & 3 != 3
                && !c6::EXTMEM_L1_CACHE_FREEZE_EN.on(self.cache[c6::EXTMEM_L1_CACHE_FREEZE_CTRL_REG])
        } else if self.s3 {
            (self.cache[s3::EXTMEM_ICACHE_CTRL_REG] | self.cache[s3::EXTMEM_DCACHE_CTRL_REG]) & 1 != 0
        } else {
            self.cache[c3::EXTMEM_ICACHE_CTRL_REG] & 1 != 0
        }
    }

    fn open_up(&mut self) {
        self.open = self.enabled();
        if self.s3 {
            // Each cache has a switch, and a bit for each core that cuts it off.
            let caches = [
                (s3::EXTMEM_ICACHE_CTRL_REG, s3::EXTMEM_ICACHE_CTRL1_REG),
                (s3::EXTMEM_DCACHE_CTRL_REG, s3::EXTMEM_DCACHE_CTRL1_REG),
            ];
            self.ways = [0, 1]
                .map(|core| caches.map(|(on, shut)| self.cache[on] & 1 != 0 && self.cache[shut] >> core & 1 == 0));
        }
    }

    /// Whether a core of the S3 gets through one of its caches.
    pub fn is_open(&self, core: usize, cache: Cache) -> bool {
        self.ways[core][cache as usize]
    }

    /// Where in the flash the byte is that a core of the S3 sees at `at` in the window of a cache.
    #[inline]
    pub fn translate_s3(&self, core: usize, cache: Cache, at: u32) -> Option<u32> {
        if !self.is_open(core, cache) {
            return None;
        }
        let entry = *self.entries.get((at / self.page) as usize)?;
        (entry & (S3_INVALID | S3_EXTERNAL_RAM) == 0).then_some((entry & 0x3fff) * self.page + at % self.page)
    }

    fn target(&self, e: u32) -> Option<u32> {
        let ok = if self.c6 { e & 1 << 9 != 0 } else { e & 1 << 8 == 0 };
        // Neither chip can address more than 256 pages of flash.
        ok.then_some((e & 0xff) * self.page)
    }

    /// Where in the flash the byte is that the processor sees at `address`, if the cache is on
    /// and the page is there.
    #[inline]
    pub fn translate(&self, address: u32) -> Option<u32> {
        let at = address & if self.c6 { 0xff_ffff } else { 0x7f_ffff };
        let entry = *self.entries.get((at / self.page) as usize)?;
        self.open.then(|| self.target(entry))?.map(|page| page + at % self.page)
    }

    pub fn mmu_read(&self, i: u32) -> u32 {
        self.entries.get(i as usize).copied().unwrap_or(0)
    }
    pub fn mmu_write(&mut self, s: &mut Sys, i: u32, v: u32) {
        if let Some(e) = self.entries.get_mut(i as usize) {
            if *e != v {
                *e = v;
                s.end = true;
            }
        }
    }

    // Cache registers

    pub fn cache_read(&mut self, off: u32) -> u32 {
        let v = self.cache[off];
        // Every operation is instant: "done" is always set.
        if self.c6 {
            match off {
                c6::EXTMEM_L1_CACHE_FREEZE_CTRL_REG => {
                    v & !c6::EXTMEM_L1_CACHE_FREEZE_DONE.mask()
                        | c6::EXTMEM_L1_CACHE_FREEZE_DONE.put(c6::EXTMEM_L1_CACHE_FREEZE_EN.get(v))
                }
                c6::EXTMEM_L1_CACHE_SYNC_CTRL_REG => v & !15 | c6::EXTMEM_L1_CACHE_SYNC_DONE.mask(),
                c6::EXTMEM_L1_CACHE_LOCK_CTRL_REG => v & !3 | 4,
                c6::EXTMEM_L1_CACHE_PRELOAD_CTRL_REG => v & !1 | 2,
                c6::EXTMEM_L1_CACHE_AUTOLOAD_CTRL_REG => v | 2,
                _ => v,
            }
        } else if self.s3 {
            match off {
                s3::EXTMEM_DCACHE_SYNC_CTRL_REG => v & !7 | 8,
                s3::EXTMEM_ICACHE_SYNC_CTRL_REG
                | s3::EXTMEM_DCACHE_OCCUPY_CTRL_REG
                | s3::EXTMEM_DCACHE_PRELOAD_CTRL_REG
                | s3::EXTMEM_ICACHE_PRELOAD_CTRL_REG => v & !1 | 2,
                s3::EXTMEM_DCACHE_LOCK_CTRL_REG | s3::EXTMEM_ICACHE_LOCK_CTRL_REG => v & !3 | 4,
                s3::EXTMEM_DCACHE_AUTOLOAD_CTRL_REG | s3::EXTMEM_ICACHE_AUTOLOAD_CTRL_REG => v | 8,
                s3::EXTMEM_DCACHE_FREEZE_REG | s3::EXTMEM_ICACHE_FREEZE_REG => v & !4 | (v & 1) << 2,
                _ => v,
            }
        } else {
            match off {
                c3::EXTMEM_ICACHE_SYNC_CTRL_REG => v & !1 | 2,
                c3::EXTMEM_ICACHE_LOCK_CTRL_REG => v & !3 | 4,
                c3::EXTMEM_ICACHE_PRELOAD_CTRL_REG => v & !1 | 2,
                c3::EXTMEM_ICACHE_AUTOLOAD_CTRL_REG => v | 8,
                c3::EXTMEM_ICACHE_FREEZE_REG => v & !4 | (v & 1) << 2,
                _ => v,
            }
        }
    }

    pub fn cache_write(&mut self, s: &mut Sys, off: u32, v: u32) {
        self.cache.store(off, v);
        self.open_up();
        s.end = true;
    }

    // SPI1 / SPI0 registers

    pub fn read(&mut self, s: &mut Sys, n: usize, off: u32) -> u32 {
        match off {
            SPI_MEM_CMD_REG => {
                if n == 1 && s.now < self.done {
                    self.spi[1][off]
                } else {
                    0
                }
            }
            c6::SPI_MEM_MMU_ITEM_CONTENT_REG if self.c6 && n == 0 => self.mmu_read(self.index),
            c6::SPI_MEM_MMU_ITEM_INDEX_REG if self.c6 && n == 0 => self.index,
            _ => self.spi[n][off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, mem: &mut Mem, flash: &mut Flash, n: usize, off: u32, v: u32) {
        match off {
            SPI_MEM_CMD_REG if n == 1 => {
                if v & 0xffff_0000 != 0 {
                    self.start(s, mem, flash, v);
                }
            }
            SPI_MEM_W0_REG..=SPI_MEM_W15_REG => self.spi[n][off] = v,
            SPI_MEM_RD_STATUS_REG => self.spi[n][off] = v,
            c6::SPI_MEM_MMU_ITEM_CONTENT_REG if self.c6 && n == 0 => self.mmu_write(s, self.index, v),
            c6::SPI_MEM_MMU_ITEM_INDEX_REG if self.c6 && n == 0 => self.index = v & 0xff,
            c6::SPI_MEM_MMU_POWER_CTRL_REG if self.c6 && n == 0 => {
                self.spi[0].store(off, v);
                self.page = 0x1_0000 >> c6::SPI_MEM_MMU_PAGE_SIZE.get(v);
            }
            s3::SPI_MEM_INT_CLR_REG if self.s3 => self.spi[n][s3::SPI_MEM_INT_RAW_REG] &= !v,
            SPI_MEM_INT_CLR_REG if !self.s3 => self.spi[n][SPI_MEM_INT_RAW_REG] &= !v,
            SPI_MEM_FLASH_SUS_CTRL_REG if n == 1 && !self.s3 => {
                self.spi[1].store(off, v);
                let (cmd, sus) = (
                    self.spi[1][SPI_MEM_FLASH_SUS_CMD_REG],
                    self.spi[1][SPI_MEM_SUS_STATUS_REG],
                );
                let ops = if self.c6 {
                    [
                        c6::SPI_MEM_FLASH_PER_COMMAND.get(sus),
                        c6::SPI_MEM_FLASH_PES_COMMAND.get(cmd),
                    ]
                } else {
                    [
                        c3::SPI_MEM_FLASH_PER_COMMAND.get(cmd),
                        c3::SPI_MEM_FLASH_PES_COMMAND.get(cmd),
                    ]
                };
                for (bit, op) in ops.into_iter().enumerate() {
                    if v >> bit & 1 != 0 {
                        flash.exec(s, mem, Cmd { op: op as u8, addr: 0 }, &[], &mut []);
                        self.spi[1].set(SPI_MEM_SUS_STATUS_REG, SPI_MEM_FLASH_SUS, bit as u32);
                    }
                }
                self.spi[1][off] &= !3;
            }
            _ => {
                self.spi[n].store(off, v);
            }
        }
    }

    fn clock(&self, s: &Sys) -> u64 {
        let c = self.spi[1][SPI_MEM_CLOCK_REG];
        // Flash clock runs from 80 MHz (PLL) or the crystal.
        let src = if s.hz.pll { 80_000_000 } else { s.hz.xtal };
        if SPI_MEM_CLK_EQU_SYSCLK.on(c) {
            src
        } else {
            src / (SPI_MEM_CLKCNT_N.get(c) as u64 + 1)
        }
    }

    fn start(&mut self, s: &mut Sys, mem: &mut Mem, flash: &mut Flash, v: u32) {
        let r = &self.spi[1];
        let (user, u1, u2) = (r[SPI_MEM_USER_REG], r[SPI_MEM_USER1_REG], r[SPI_MEM_USER2_REG]);
        let mut fifo = [0u8; 64];
        for i in 0..16u32 {
            fifo[4 * i as usize..][..4].copy_from_slice(&r[SPI_MEM_W0_REG + 4 * i].to_le_bytes());
        }
        let addr = r[SPI_MEM_ADDR_REG];
        let (mut op, mut a, mut tx, mut rx, mut bits) = (0u8, addr & 0xff_ffff, 0usize, 0usize, 8u32);
        let bit = 31 - v.leading_zeros();
        match bit {
            31 => (op, rx, bits) = (0x03, 32, 32),
            30 => op = 0x06,
            29 => op = 0x04,
            28 => (op, rx) = (0x9f, 3),
            27 => (op, rx) = (0x05, 1),
            26 => {
                (op, tx) = (0x01, if SPI_MEM_WRSR_2B.on(r[SPI_MEM_CTRL_REG]) { 2 } else { 1 });
                fifo[..4].copy_from_slice(&r[SPI_MEM_RD_STATUS_REG].to_le_bytes());
            }
            25 => (op, tx, bits) = (0x02, (addr >> 24) as usize, 32),
            24 => (op, bits) = (0x20, 32),
            23 => (op, bits) = (0xd8, 32),
            22 => op = 0xc7,
            21 => op = 0xb9,
            20 => op = 0xab,
            19 => op = 0xa3,
            17 | 18 => {
                bits = 0;
                if SPI_MEM_USR_COMMAND.on(user) {
                    let n = SPI_MEM_USR_COMMAND_BITLEN.get(u2) + 1;
                    op = SPI_MEM_USR_COMMAND_VALUE.get(u2) as u8;
                    bits += n;
                }
                if SPI_MEM_USR_ADDR.on(user) {
                    let n = SPI_MEM_USR_ADDR_BITLEN.get(u1) + 1;
                    a = if n >= 32 { addr } else { addr & ((1 << n) - 1) };
                    // Dual and quad reads send mode bits after a 24-bit address;
                    // they come from a register of their own.
                    if !matches!(op, 0x13 | 0x0c | 0xbc | 0xec | 0x12 | 0x21 | 0xdc) {
                        a &= 0xff_ffff;
                    }
                    bits += n;
                }
                if SPI_MEM_USR_DUMMY.on(user) {
                    bits += SPI_MEM_USR_DUMMY_CYCLELEN.get(u1) + 1;
                }
                if SPI_MEM_USR_MOSI.on(user) {
                    tx = (SPI_MEM_USR_MOSI_DBITLEN.get(r[SPI_MEM_MOSI_DLEN_REG]) as usize + 1).div_ceil(8);
                }
                if SPI_MEM_USR_MISO.on(user) {
                    rx = (SPI_MEM_USR_MISO_DBITLEN.get(r[SPI_MEM_MISO_DLEN_REG]) as usize + 1).div_ceil(8);
                }
                // The first command byte goes out first when 16 bits are sent.
            }
            _ => {}
        }
        if bit == 17 {
            s.find(Severity::Note, "flash-command", 0x1_0017, || {
                "SPI1 automatic program/erase suspend sequence is not modelled".into()
            });
        }
        let (tx, rx) = (tx.min(64), rx.min(64));
        let lanes = |quad: bool, dual: bool| {
            if quad {
                4
            } else if dual {
                2
            } else {
                1
            }
        };
        let c = r[SPI_MEM_CTRL_REG];
        let data_lanes = lanes(
            SPI_MEM_FREAD_QIO.on(c) || SPI_MEM_FREAD_QUAD.on(c),
            SPI_MEM_FREAD_DIO.on(c) || SPI_MEM_FREAD_DUAL.on(c),
        );
        bits += (8 * (tx + rx) as u32) / data_lanes;
        let mut out = [0u8; 64];
        flash.exec(s, mem, Cmd { op, addr: a }, &fifo[..tx], &mut out[..rx]);
        let r = &mut self.spi[1];
        if bit == 27 {
            r[SPI_MEM_RD_STATUS_REG] = out[0] as u32;
        } else if rx > 0 {
            for i in 0..rx.div_ceil(4) {
                r[SPI_MEM_W0_REG + 4 * i as u32] = u32::from_le_bytes(out[4 * i..4 * i + 4].try_into().unwrap());
            }
        }
        r[SPI_MEM_CMD_REG] = v & (0xffff_0000 | USR);
        r[SPI_MEM_INT_RAW_REG] |= 1 << 4;
        let hz = self.clock(s);
        self.done = s.now + periods(bits as u64 + 2, hz);
    }
}
