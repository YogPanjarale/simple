//! Flash controller: unlock keys, programming, erase, option bytes, wait
//! states. F1 programs half-words and erases pages of
//! 1 KiB, 2 KiB on parts above 128 KiB; F4 programs units of
//! PSIZE and erases sectors.
//!
//! Neither family can read flash while it is being programmed or erased: a
//! core that fetches from flash stands still until the operation ends.

use crate::base::{BankId, Mem};
use crate::bus::{cd, fld, Bus};
use crate::part::Part;
use crate::regs::*;
use silicon::chip::Severity;
use silicon::time::Ps;
use silicon::time::{MS, US};

const KEY1: u32 = 0x4567_0123;
const KEY2: u32 = 0xcdef_89ab;
const OPTKEY1_F4: u32 = 0x0819_2a3b;
const OPTKEY2_F4: u32 = 0x4c5d_6e7f;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Program { bank: BankId, off: u32, size: u32, v: u32 },
    Erase { off: u32, len: u32 },
    EraseOptions,
    SaveOptions,
}

pub struct Flash {
    f4: bool,
    size: u32,
    acr: u32,
    sr: u32,
    cr: u32,
    ar: u32,
    optcr: u32,
    /// Position in the key sequences; 9 = locked out until reset.
    key: u8,
    optkey: u8,
    /// F1 option bytes as loaded at reset.
    pub obr: u32,
    pub wrpr: u32,
    op: Option<Op>,
}

impl Flash {
    pub fn new(part: &'static Part) -> Flash {
        Flash {
            f4: part.f4(),
            size: part.flash,
            acr: 0,
            sr: 0,
            cr: 0,
            ar: 0,
            optcr: 0x0fff_aaed,
            key: 0,
            optkey: 0,
            obr: 0x03ff_fffc,
            wrpr: !0,
            op: None,
        }
    }
    pub fn latency(&self) -> u32 {
        self.acr & if self.f4 { 15 } else { 7 }
    }
    /// An operation runs, so flash cannot be read.
    pub fn busy(&self) -> bool {
        self.op.is_some()
    }
    /// F1 page (PM0075 2.1).
    fn page(&self) -> u32 {
        if self.size > 128 * 1024 {
            0x800
        } else {
            0x400
        }
    }
    /// Offset and length of an F4 sector.
    fn sector(&self, n: u32) -> Option<(u32, u32)> {
        let r = match n {
            0..=3 => (n * 0x4000, 0x4000),
            4 => (0x1_0000, 0x1_0000),
            _ => ((n - 4) * 0x2_0000, 0x2_0000),
        };
        (r.0 + r.1 <= self.size).then_some(r)
    }
}

impl Bus {
    pub fn flash_reset(&mut self) {
        let f = &mut self.flash;
        *f = Flash {
            acr: if f.f4 { 0 } else { 0x30 },
            cr: if f.f4 { f4::FLASH_CR_LOCK } else { f1::FLASH_CR_LOCK },
            sr: 0,
            ar: 0,
            key: 0,
            optkey: 0,
            op: None,
            ..*f
        };
        f.optcr |= 1;
        self.disarm(cd::FLASH);
    }

    /// Load the option bytes, as happens at reset.
    pub fn option_load(&mut self, mem: &Mem) {
        if self.part.f4() {
            return;
        }
        let b = mem.bytes(self.banks.option);
        let user = b[2] as u32;
        let rdp = (b[0] != 0xa5) as u32;
        self.flash.obr = rdp << 1 | (user & 7) << 2 | 0x03ff_ffe0;
        self.flash.wrpr = u32::from_le_bytes([b[8], b[10], b[12], b[14]]);
    }
    /// Option bits: independent watchdog starts by hardware, reset instead of
    /// stop, reset instead of standby.
    pub fn option_user(&self) -> (bool, bool, bool) {
        let u = if self.flash.f4 {
            self.flash.optcr >> 5 & 7
        } else {
            self.flash.obr >> 2 & 7
        };
        (u & 1 == 0, u & 2 == 0, u & 4 == 0)
    }

    /// Wait states the present supply and clock call for.
    pub fn flash_need(&self, hclk: u32) -> u32 {
        let mhz = hclk.div_ceil(1_000_000);
        if !self.flash.f4 {
            return if mhz <= 24 {
                0
            } else if mhz <= 48 {
                1
            } else {
                2
            };
        }
        // RM0090 table 10, RM0383 table 5.
        let v = self.volts[0];
        let f411 = self.part.max_hclk == 100_000_000;
        let steps: &[u32] = if v >= 2.7 {
            if f411 {
                &[30, 64, 90, 100]
            } else {
                &[30, 60, 90, 120, 150, 168]
            }
        } else if v >= 2.4 {
            if f411 {
                &[24, 48, 72, 96, 100]
            } else {
                &[24, 48, 72, 96, 120, 144, 168]
            }
        } else if v >= 2.1 {
            if f411 {
                &[18, 36, 54, 72, 90, 100]
            } else {
                &[22, 44, 66, 88, 110, 132, 154, 168]
            }
        } else if f411 {
            &[16, 32, 48, 64, 80, 96, 100]
        } else {
            &[20, 40, 60, 80, 100, 120, 140, 160]
        };
        steps.iter().position(|s| mhz <= *s).unwrap_or(steps.len()) as u32
    }

    fn flash_irq(&mut self) {
        let f = &self.flash;
        let on = if f.f4 {
            f.cr & f4::FLASH_CR_EOPIE != 0 && f.sr & f4::FLASH_SR_EOP != 0
                || f.cr & f4::FLASH_CR_ERRIE != 0 && f.sr & 0xf2 != 0
        } else {
            f.cr & f1::FLASH_CR_EOPIE != 0 && f.sr & f1::FLASH_SR_EOP != 0
                || f.cr & f1::FLASH_CR_ERRIE != 0 && f.sr & (FLASH_SR_PGERR | FLASH_SR_WRPRTERR) != 0
        };
        if let Some(n) = self.d.irq("FLASH") {
            self.set_irq(n, on);
        }
    }

    pub fn flash_read(&mut self, off: u32) -> Option<u32> {
        let f = &self.flash;
        Some(if f.f4 {
            match off {
                f4::O_FLASH_ACR => f.acr,
                f4::O_FLASH_KEYR | f4::O_FLASH_OPTKEYR => 0,
                f4::O_FLASH_SR => f.sr | if f.op.is_some() { f4::FLASH_SR_BSY } else { 0 },
                f4::O_FLASH_CR => f.cr,
                O_FLASH_OPTCR => f.optcr,
                _ => return None,
            }
        } else {
            match off {
                f1::O_FLASH_ACR => {
                    f.acr & !FLASH_ACR_PRFTBS
                        | if f.acr & FLASH_ACR_PRFTBE != 0 {
                            FLASH_ACR_PRFTBS
                        } else {
                            0
                        }
                }
                f1::O_FLASH_KEYR | f1::O_FLASH_OPTKEYR | O_FLASH_AR => 0,
                f1::O_FLASH_SR => f.sr | if f.op.is_some() { f1::FLASH_SR_BSY } else { 0 },
                f1::O_FLASH_CR => f.cr,
                O_FLASH_OBR => f.obr,
                O_FLASH_WRPR => f.wrpr,
                _ => return None,
            }
        })
    }

    pub fn flash_write(&mut self, off: u32, v: u32) -> bool {
        let is4 = self.flash.f4;
        let lock = if is4 { f4::FLASH_CR_LOCK } else { f1::FLASH_CR_LOCK };
        match off {
            0x00 => {
                let f = &mut self.flash;
                f.acr = v & if is4 {
                    0x1f0f & !(FLASH_ACR_ICRST | FLASH_ACR_DCRST)
                } else {
                    0x1f
                };
                self.clock_check();
                self.end = true;
            }
            0x04 => {
                let f = &mut self.flash;
                f.key = match (f.key, v) {
                    (0, KEY1) => 1,
                    (1, KEY2) => {
                        f.cr &= !lock;
                        0
                    }
                    _ => 9,
                };
                if f.key == 9 {
                    self.find(Severity::Warning, "flash-key", 0, "PM0075 2.3.1 / RM0090 3.6.1", |_| {
                        "a wrong flash unlock key locks the controller until the next reset".into()
                    });
                }
            }
            0x08 => {
                let f = &mut self.flash;
                let (k1, k2) = if is4 { (OPTKEY1_F4, OPTKEY2_F4) } else { (KEY1, KEY2) };
                f.optkey = match (f.optkey, v) {
                    (0, k) if k == k1 => 1,
                    (1, k) if k == k2 => {
                        if is4 {
                            f.optcr &= !1;
                        } else {
                            f.cr |= FLASH_CR_OPTWRE;
                        }
                        0
                    }
                    _ => 9,
                };
            }
            0x0c => {
                let w1c = if is4 {
                    0x1f3
                } else {
                    f1::FLASH_SR_EOP | FLASH_SR_PGERR | FLASH_SR_WRPRTERR
                };
                self.flash.sr &= !(v & w1c);
                self.flash_irq();
            }
            0x10 => self.flash_cr(v, lock),
            0x14 if is4 => {
                let f = &mut self.flash;
                if f.optcr & 1 == 0 {
                    f.optcr = v & 0x0fff_ffed;
                    if v & 2 != 0 {
                        f.optcr &= !2;
                        self.flash_start(Op::SaveOptions, 16 * US);
                    }
                }
            }
            0x14 => self.flash.ar = v,
            _ => return false,
        }
        true
    }

    fn flash_cr(&mut self, v: u32, lock: u32) {
        let is4 = self.flash.f4;
        let f = &mut self.flash;
        if f.cr & lock != 0 {
            if v & !lock != 0 {
                self.find(
                    Severity::Warning,
                    "flash-locked",
                    0,
                    "PM0075 2.3.1 / RM0090 3.6.1",
                    |_| "FLASH_CR was written while locked; the write is ignored".into(),
                );
            }
            return;
        }
        if f.op.is_some() {
            return;
        }
        let strt = if is4 { f4::FLASH_CR_STRT } else { f1::FLASH_CR_STRT };
        // STRT clears itself; OPTWRE can only be cleared here, never set.
        f.cr = if is4 {
            v & (0x0300_037f | lock)
        } else {
            v & (0x1437 | lock) | f.cr & FLASH_CR_OPTWRE & v
        };
        self.flash_irq();
        if v & strt == 0 {
            return;
        }
        let f = &self.flash;
        if is4 {
            if f.cr & f4::FLASH_CR_MER != 0 {
                let len = f.size;
                self.flash_start(Op::Erase { off: 0, len }, len as u64 / 0x2_0000 * 1000 * MS);
            } else if f.cr & FLASH_CR_SER != 0 {
                let n = fld(f.cr, 0x78);
                let Some((off, len)) = f.sector(n) else {
                    self.flash.sr |= FLASH_SR_PGSERR;
                    return;
                };
                // DS8626 table 47, by programming width.
                let w = fld(f.cr, FLASH_CR_PSIZE).min(2) as usize;
                let ms = match len {
                    0x4000 => [400, 300, 250][w],
                    0x1_0000 => [1200, 700, 550][w],
                    _ => [2000, 1300, 1000][w],
                };
                if f.optcr >> (16 + n) & 1 == 0 {
                    self.flash.sr |= FLASH_SR_WRPERR;
                    self.flash_irq();
                    return;
                }
                self.flash_start(Op::Erase { off, len }, ms * MS);
            }
        } else if f.cr & f1::FLASH_CR_MER != 0 {
            let len = f.size;
            self.flash_start(Op::Erase { off: 0, len }, 20 * MS);
        } else if f.cr & FLASH_CR_PER != 0 {
            let off = f.ar.wrapping_sub(0x0800_0000) & !(f.page() - 1);
            if off >= f.size {
                self.flash.sr |= f1::FLASH_SR_EOP;
            } else if f.wrpr >> (off >> 12).min(31) & 1 == 0 {
                self.flash.sr |= FLASH_SR_WRPRTERR;
                self.flash_irq();
            } else {
                let len = f.page();
                self.flash_start(Op::Erase { off, len }, 20 * MS);
            }
        } else if f.cr & FLASH_CR_OPTER != 0 && f.cr & FLASH_CR_OPTWRE != 0 {
            self.flash_start(Op::EraseOptions, 20 * MS);
        }
    }

    fn flash_start(&mut self, op: Op, dt: Ps) {
        self.flash.op = Some(op);
        let c = (dt as u128 * self.clk.hz() as u128 / silicon::time::SEC as u128) as u64;
        let at = self.now + c.max(1);
        self.arm(cd::FLASH, at);
        self.end = true;
    }

    pub fn flash_due(&mut self, mem: &mut Mem) {
        let Some(op) = self.flash.op.take() else { return };
        match op {
            Op::Program { bank, off, size, v } => mem.poke(bank, off, &v.to_le_bytes()[..size as usize]),
            Op::Erase { off, len } => mem.fill(self.banks.flash, off, len, 0xff),
            Op::EraseOptions => mem.fill(self.banks.option, 0, 16, 0xff),
            Op::SaveOptions => {}
        }
        let is4 = self.flash.f4;
        // F4 sets EOP only when its interrupt is enabled (RM0090 3.9.7).
        if !is4 {
            self.flash.sr |= f1::FLASH_SR_EOP;
        } else if self.flash.cr & f4::FLASH_CR_EOPIE != 0 {
            self.flash.sr |= f4::FLASH_SR_EOP;
        }
        self.flash_irq();
    }

    /// A store that lands in read-only memory. `false`: bus error.
    pub fn flash_program(&mut self, mem: &mut Mem, bank: BankId, off: u32, addr: u32, size: u32, v: u32) -> bool {
        if bank != self.banks.flash && bank != self.banks.option {
            return bank == self.banks.sys;
        }
        let f = &self.flash;
        let options = bank == self.banks.option;
        if f.op.is_some() {
            // The bus would wait for the running operation; it ends first.
            let at = self.cd.get(cd::FLASH);
            self.now = self.now.max(at);
            self.disarm(cd::FLASH);
            self.flash_due(mem);
        }
        let f = &self.flash;
        if f.f4 {
            if f.cr & f4::FLASH_CR_PG == 0 || f.cr & f4::FLASH_CR_LOCK != 0 || options {
                self.flash.sr |= FLASH_SR_PGSERR;
                self.flash_store_finding(addr);
                self.flash_irq();
                return true;
            }
            let want = 1 << fld(f.cr, FLASH_CR_PSIZE);
            // 64-bit programming arrives as two words.
            if size != want && !(want == 8 && size == 4) {
                self.flash.sr |= FLASH_SR_PGPERR;
                self.flash_irq();
                return true;
            }
            let n = (0..12)
                .find(|n| f.sector(*n).is_some_and(|s| off >= s.0 && off < s.0 + s.1))
                .unwrap_or(11);
            if f.optcr >> (16 + n) & 1 == 0 {
                self.flash.sr |= FLASH_SR_WRPERR;
                self.flash_irq();
                return true;
            }
            // Programming only clears bits.
            let old = mem.bytes(bank)[off as usize..(off + size) as usize]
                .iter()
                .rev()
                .fold(0u32, |a, b| a << 8 | *b as u32);
            self.flash_start(
                Op::Program {
                    bank,
                    off,
                    size,
                    v: v & old,
                },
                16 * US,
            );
            return true;
        }
        let en = if options { FLASH_CR_OPTPG } else { f1::FLASH_CR_PG };
        if f.cr & en == 0 || f.cr & f1::FLASH_CR_LOCK != 0 || options && f.cr & FLASH_CR_OPTWRE == 0 {
            // With the controller locked the store is dropped.
            self.flash_store_finding(addr);
            return true;
        }
        if size != 2 || off & 1 != 0 {
            // "Any attempt to write data that are not half-word long will
            // result in a bus error" (PM0075 2.3.3).
            return false;
        }
        let b = mem.bytes(bank);
        let old = b[off as usize] as u32 | (b[off as usize + 1] as u32) << 8;
        let v = if options {
            v & 0xff | (!v & 0xff) << 8
        } else {
            v & 0xffff
        };
        if !options && f.wrpr >> (off >> 12).min(31) & 1 == 0 {
            self.flash.sr |= FLASH_SR_WRPRTERR;
        } else if old != 0xffff && v != 0 {
            self.flash.sr |= FLASH_SR_PGERR;
        } else {
            self.flash_start(Op::Program { bank, off, size, v }, 52_500_000);
        }
        self.flash_irq();
        true
    }

    fn flash_store_finding(&mut self, addr: u32) {
        self.find(
            Severity::Error,
            "flash-store",
            addr & !0x3ff,
            "PM0075 2.3.3 / RM0090 3.6.4",
            |_| format!("store to flash at {addr:#010x} while programming is not enabled; the data is lost"),
        );
    }
}
