//! The serial NOR flash chip on the flash bus: a 4 MB GigaDevice GD25Q32 unless
//! the board fits another size. It understands the commands the ROM, the
//! bootloader and `esp_flash` send, obeys write enable and block protection, and
//! takes typical datasheet time to program and erase.

use crate::soc::FLASH_AT;
use crate::sys::Sys;
use silicon::chip::Severity;
use silicon::mem::{BankId, BankKind, Mem};
use silicon::time::{Ps, MS, SEC, US};

/// Typical times of the GD25Q32E datasheet.
const T_PROGRAM: Ps = 500 * US;
const T_SECTOR: Ps = 50 * MS;
const T_BLOCK32: Ps = 160 * MS;
const T_BLOCK64: Ps = 250 * MS;
const T_STATUS: Ps = 5 * MS;
const T_CHIP_PER_MB: Ps = 3 * SEC;

const BUSY: u8 = 1;
const WEL: u8 = 2;

#[derive(Clone, Copy, Debug)]
struct Work {
    until: Ps,
    /// Time left when suspended.
    paused: Option<Ps>,
    /// Erase, as opposed to program.
    erase: bool,
}

pub struct Flash {
    pub bank: BankId,
    pub size: u32,
    /// Status registers 1 to 3 without BUSY and WEL.
    sr: [u8; 3],
    wel: bool,
    volatile: bool,
    work: Option<Work>,
    reset_armed: bool,
    pub asleep: bool,
}

/// A command as the controller puts it on the bus.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cmd {
    pub op: u8,
    pub addr: u32,
}

impl Flash {
    /// `size`: a power of two, or 0 for no chip.
    pub fn new(mem: &mut Mem, size: u32) -> Flash {
        let bank = mem
            .bank(BankKind::Flash, FLASH_AT, size)
            .expect("nothing else is there");
        let mut flash = Flash {
            bank,
            size,
            sr: [0, 2, 0],
            wel: false,
            volatile: false,
            work: None,
            reset_armed: false,
            asleep: false,
        };
        flash.fill(mem, 0, size);
        flash
    }

    pub(crate) fn fill(&mut self, mem: &mut Mem, at: u32, length: u32) {
        mem.poke(self.bank, at, &vec![0xff; length as usize])
            .expect("inside the chip");
    }

    pub fn erase_all(&mut self, mem: &mut Mem) {
        self.fill(mem, 0, self.size);
    }

    /// The chip leaves out address bits that it does not have.
    #[inline(always)]
    pub fn wrap(&self, at: u32) -> u32 {
        at & self.size.wrapping_sub(1)
    }

    fn byte(&self, mem: &Mem, at: u32) -> u8 {
        mem.read(FLASH_AT + self.wrap(at), 1).expect("inside the chip") as u8
    }

    /// Power cycle: the array stays, everything volatile goes.
    pub fn power_up(&mut self) {
        self.wel = false;
        self.volatile = false;
        self.work = None;
        self.asleep = false;
        self.reset_armed = false;
    }

    fn settle(&mut self, now: Ps) {
        if self.work.is_some_and(|w| w.paused.is_none() && now >= w.until) {
            self.work = None;
            self.wel = false;
        }
    }
    fn running(&self) -> bool {
        self.work.is_some_and(|w| w.paused.is_none())
    }

    pub fn id(&self) -> [u8; 3] {
        [0xc8, 0x40, self.size.trailing_zeros() as u8]
    }

    /// Address range protected by BP0..BP4 and CMP. IDF only ever clears the
    /// bits or sets "all"; intermediate ranges follow the upper-part scheme.
    fn protected(&self, addr: u32) -> bool {
        let bp = self.sr[0] >> 2 & 31;
        let cmp = self.sr[1] & 0x40 != 0;
        let hit = match bp & 7 {
            0 => false,
            7 => true,
            n => addr >= self.size - (self.size >> (7 - n as u32)),
        };
        hit != cmp && (bp & 7 != 0 || cmp)
    }

    fn start(&mut self, now: Ps, dt: Ps, erase: bool) {
        self.work = Some(Work {
            until: now + dt,
            paused: None,
            erase,
        });
    }

    /// Run one transaction: `tx` is written, the reply fills `rx`.
    pub fn exec(&mut self, s: &mut Sys, mem: &mut Mem, c: Cmd, tx: &[u8], rx: &mut [u8]) {
        rx.fill(0xff);
        if self.size == 0 {
            return;
        }
        self.settle(s.now);
        if self.asleep && c.op != 0xab {
            return;
        }
        let status = self.sr[0] & !3 | (self.running() as u8 * BUSY) | (self.wel as u8 * WEL);
        // While it works the chip answers status reads and suspend only.
        if self.running() && !matches!(c.op, 0x05 | 0x35 | 0x15 | 0x75 | 0x66 | 0x99) {
            s.find(Severity::Error, "flash-busy", c.op as u32, || {
                format!(
                    "command {:#04x} sent to the flash chip while it is still programming or erasing: ignored",
                    c.op
                )
            });
            return;
        }
        let armed = std::mem::replace(&mut self.reset_armed, c.op == 0x66);
        let addr = c.addr & (self.size - 1);
        match c.op {
            0x05 => rx.fill(status),
            0x35 => rx.fill(self.sr[1] | (self.work.is_some_and(|w| w.paused.is_some()) as u8) << 7),
            0x15 => rx.fill(self.sr[2]),
            0x9f => rx.iter_mut().enumerate().for_each(|(i, b)| *b = self.id()[i % 3]),
            0x90 => rx
                .iter_mut()
                .enumerate()
                .for_each(|(i, b)| *b = [0xc8, self.id()[2] - 1][i & 1]),
            0x4b => rx
                .iter_mut()
                .enumerate()
                .for_each(|(i, b)| *b = [0x41, 0x46, 0x31, 0x32, 0x36, 0x0a, 0x2c, 0x5e][i & 7]),
            0xab => {
                self.asleep = false;
                rx.fill(self.id()[2] - 1);
            }
            0xb9 => self.asleep = true,
            0x5a => {
                let t = sfdp(self.size);
                rx.iter_mut()
                    .enumerate()
                    .for_each(|(i, b)| *b = t.get(c.addr as usize + i).copied().unwrap_or(0xff));
            }
            0x03 | 0x0b | 0x3b | 0x6b | 0xbb | 0xeb | 0x13 | 0x0c | 0xbc | 0xec => {
                rx.iter_mut()
                    .enumerate()
                    .for_each(|(i, b)| *b = self.byte(mem, addr + i as u32));
            }
            0x06 => self.wel = true,
            0x04 => self.wel = false,
            0x50 => self.volatile = true,
            0x01 | 0x31 | 0x11 => {
                if self.wel || self.volatile {
                    let first = match c.op {
                        0x01 => 0,
                        0x31 => 1,
                        _ => 2,
                    };
                    for (i, &v) in tx.iter().take(3 - first).enumerate() {
                        self.sr[first + i] = if first + i == 0 { v & !3 } else { v };
                    }
                    if !self.volatile {
                        self.start(s.now, T_STATUS, false);
                    }
                    self.volatile = false;
                    self.wel = false;
                }
            }
            0x02 | 0x32 | 0x38 => {
                if !self.allowed(s, addr, c.op) || tx.is_empty() {
                    return;
                }
                let page = addr & !0xff;
                let mut buf: [u8; 256] = std::array::from_fn(|i| self.byte(mem, page + i as u32));
                // Programming can only clear bits, and wraps inside the page.
                for (i, &v) in tx.iter().enumerate() {
                    buf[(addr as usize + i) & 0xff] &= v;
                }
                mem.poke(self.bank, page, &buf).expect("inside the chip");
                self.start(s.now, T_PROGRAM, false);
            }
            0x20 => self.erase(s, mem, addr, 4 << 10, T_SECTOR),
            0x52 => self.erase(s, mem, addr, 32 << 10, T_BLOCK32),
            0xd8 => self.erase(s, mem, addr, 64 << 10, T_BLOCK64),
            0x60 | 0xc7 => self.erase(s, mem, 0, self.size, T_CHIP_PER_MB * (self.size as u64 >> 20).max(1)),
            0x75 => {
                if let Some(w) = self.work.as_mut().filter(|w| w.paused.is_none()) {
                    w.paused = Some(w.until - s.now);
                }
            }
            0x7a => {
                if let Some(w) = self.work.as_mut() {
                    if let Some(left) = w.paused.take() {
                        w.until = s.now + left;
                    }
                }
            }
            0x99 if armed => self.power_up(),
            0x66 | 0x99 | 0x00 | 0xff | 0xa3 | 0xb7 | 0xe9 | 0xc5 | 0x77 => {}
            _ => s.find(Severity::Note, "flash-command", c.op as u32, || {
                format!("flash command {:#04x} is not modelled: ignored", c.op)
            }),
        }
    }

    fn allowed(&mut self, s: &mut Sys, addr: u32, op: u8) -> bool {
        if !self.wel {
            s.find(Severity::Warning, "flash-write-disabled", op as u32, || {
                format!("flash command {op:#04x} without write enable: ignored")
            });
            return false;
        }
        if self.protected(addr) {
            s.find(Severity::Warning, "flash-protected", addr >> 16, || {
                format!(
                    "flash address {addr:#x} is write protected (status {:#04x}): ignored",
                    self.sr[0]
                )
            });
            self.wel = false;
            return false;
        }
        true
    }

    fn erase(&mut self, s: &mut Sys, mem: &mut Mem, addr: u32, len: u32, t: Ps) {
        if self.work.is_some_and(|w| w.erase) || !self.allowed(s, addr, 0x20) {
            return;
        }
        self.fill(mem, addr & !(len - 1), len);
        self.start(s.now, t, true);
    }
}

/// JESD216 header and basic parameter table.
fn sfdp(size: u32) -> Vec<u8> {
    let mut v = vec![0xffu8; 0x60];
    v[..16].copy_from_slice(&[
        0x53, 0x46, 0x44, 0x50, 0x00, 0x01, 0x00, 0xff, 0x00, 0x00, 0x01, 0x09, 0x30, 0x00, 0x00, 0xff,
    ]);
    let words: [u32; 9] = [
        0xfff1_20e5,
        size * 8 - 1,
        0x6b08_eb44,
        0xbb42_3b08,
        0xffff_ffee,
        0xff00_ffff,
        0xff00_ffff,
        0x520f_200c,
        0xff00_d810,
    ];
    for (i, w) in words.iter().enumerate() {
        v[0x30 + 4 * i..0x34 + 4 * i].copy_from_slice(&w.to_le_bytes());
    }
    v
}
