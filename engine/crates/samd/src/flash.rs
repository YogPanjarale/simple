//! Flash and its controller (NVMCTRL, DS 22): page buffer, erasing, writing, wait states.

use crate::soc::{due, irq, Lanes, Soc, AUX, FLASH_SIZE};
use silicon::chip::Severity;
use silicon::time::{MS, US};

const PAGE: usize = 64;
const ROW: u32 = 256;
/// Longest page write and row erase: DS table 37-43.
const WRITE_TIME: u64 = 5 * MS / 2;
const ERASE_TIME: u64 = 6 * MS;
/// Lines of the cache and bytes in each: DS 22.6.6.
const LINES: usize = 8;
const LINE: u32 = 8;

const READY: u32 = 1;
const ERROR: u32 = 2;
const PROGRAMMED: u32 = 4;

pub struct Nvm {
    b: u32,
    inten: u32,
    error: bool,
    status: u32,
    address: u32,
    page: [u8; PAGE],
    busy: bool,
    cache: [u32; LINES],
}

impl Default for Nvm {
    fn default() -> Nvm {
        Nvm {
            // Manual writes are the reset setting: DS 22.8.2.
            b: 0x80,
            inten: 0,
            error: false,
            status: 0,
            address: 0,
            page: [0xff; PAGE],
            busy: false,
            cache: [!0; LINES],
        }
    }
}

impl Nvm {
    pub fn waits(&self) -> u32 {
        self.b >> 1 & 15
    }
}

impl Soc {
    /// What reading the flash costs. Each miss of the cache takes the wait states.
    pub fn flash_wait(&mut self, address: u32) -> u32 {
        let waits = self.nvm.waits();
        if self.nvm.busy {
            // The core stands still until the flash is ready again.
            self.cycle_hold();
        }
        if waits == 0 {
            return 0;
        }
        let line = address / LINE;
        let place = &mut self.nvm.cache[line as usize % LINES];
        if self.nvm.b >> 18 & 1 == 0 && *place == line {
            return 0;
        }
        *place = line;
        waits
    }

    fn cycle_hold(&mut self) {
        self.end = true;
    }

    pub fn flash_busy(&self) -> bool {
        self.nvm.busy
    }

    /// The factory's calibration: DS tables 10-5 and 10-6. The values of a real chip differ from
    /// one to the next; these are the middle of each field, and the serial number is empty.
    pub fn calibration(&mut self) {
        let row: u64 = 0x20 << 27 | 4 << 35 | 0x40 << 38 | 5 << 45 | 0x1d << 50 | 3 << 55 | 0x1f << 58;
        let _ = self.mem.poke(self.aux, 0x6020, &row.to_le_bytes());
        // User row as delivered: no boot protection, no emulated EEPROM, brown-out at 1.77 V.
        // DS table 10-4.
        let user: u64 = 0xffff_fc5d_d8e0_c7ff;
        let _ = self.mem.poke(self.aux, 0x4000, &user.to_le_bytes());
    }

    pub fn nvm_read(&self, o: u32) -> u32 {
        let nvm = &self.nvm;
        match o {
            0x04 => nvm.b,
            // 4096 pages of 64 bytes.
            0x08 => (3 << 16) | (FLASH_SIZE / PAGE as u32),
            0x0c | 0x10 => nvm.inten,
            0x14 => (!nvm.busy as u32 * READY) | (nvm.error as u32 * ERROR),
            0x18 => nvm.status,
            0x1c => nvm.address,
            0x20 => 0xffff,
            _ => 0,
        }
    }

    pub fn nvm_write(&mut self, o: u32, w: Lanes) {
        match o {
            0x00 => {
                if let Some(v) = w.half(0, 0) {
                    if v >> 8 == 0xa5 {
                        self.flash_command(v & 0x7f);
                    } else {
                        self.nvm.status |= PROGRAMMED;
                        self.nvm.error = true;
                    }
                }
            }
            0x04 => {
                self.nvm.b = w.over(self.nvm.b) & 0x0007_039e;
                self.nvm.cache = [!0; LINES];
                self.flash_speed();
            }
            0x0c => self.nvm.inten &= !w.v,
            0x10 => self.nvm.inten |= w.v & 3,
            0x14 => self.nvm.error &= w.v & ERROR == 0,
            0x18 => self.nvm.status &= !(w.v & 0x1e),
            0x1c => self.nvm.address = w.over(self.nvm.address) & 0x3f_ffff,
            _ => {}
        }
        self.nvm_irq();
    }

    fn nvm_irq(&mut self) {
        let flags = self.nvm_read(0x14);
        self.interrupt(irq::NVMCTRL, flags & self.nvm.inten != 0);
    }

    fn flash_command(&mut self, command: u32) {
        if self.nvm.busy {
            self.nvm.status |= PROGRAMMED;
            self.nvm.error = true;
            return;
        }
        // The register counts halfwords.
        let at = self.nvm.address * 2;
        match command {
            0x02 if at < FLASH_SIZE => {
                self.erase(self.flash, at & !(ROW - 1), ROW);
                self.flash_work(ERASE_TIME);
            }
            0x04 if at < FLASH_SIZE => {
                self.write_page(false, at);
                self.flash_work(WRITE_TIME);
            }
            0x05 | 0x06 if at >> 16 == AUX >> 16 && at & 0xffff == at & 0xff | 0x4000 => {
                if command == 5 {
                    self.erase(self.aux, 0x4000, ROW);
                    self.flash_work(ERASE_TIME);
                } else {
                    self.write_page(true, at & 0xffff);
                    self.flash_work(WRITE_TIME);
                }
            }
            // Region locks, power reduction, and dropping the cache.
            0x40..=0x43 => {}
            0x44 => self.nvm.page = [0xff; PAGE],
            0x46 => self.nvm.cache = [!0; LINES],
            _ => {
                self.nvm.status |= PROGRAMMED;
                self.nvm.error = true;
                self.find(Severity::Warning, "flash-command", command, |_| {
                    format!("NVMCTRL refuses command {command:#04x} for address {at:#x} (DS 22.8.1)")
                });
            }
        }
    }

    fn write_page(&mut self, aux: bool, at: u32) {
        let at = at & !(PAGE as u32 - 1);
        let base = if aux { AUX } else { 0 };
        let mut page = std::mem::replace(&mut self.nvm.page, [0xff; PAGE]);
        let mut dirty = false;
        for (i, byte) in page.iter_mut().enumerate() {
            let old = self.mem.read(base + at + i as u32, 1).unwrap_or(0xff) as u8;
            dirty |= *byte != 0xff && old & *byte != *byte;
            // Writing only clears bits.
            *byte &= old;
        }
        if dirty {
            self.find(Severity::Warning, "flash-not-erased", at, |_| {
                format!("the page at {:#x} was written without erasing its row first; bits cannot go back to 1 (DS 22.6.4.3)", base + at)
            });
        }
        let bank = if aux { self.aux } else { self.flash };
        let _ = self.mem.poke(bank, at, &page);
    }

    fn flash_work(&mut self, time: u64) {
        self.nvm.cache = [!0; LINES];
        self.nvm.busy = true;
        self.end = true;
        self.arm(due::FLASH, self.now + time.max(US));
    }

    pub fn flash_due(&mut self) {
        self.nvm.busy = false;
        self.nvm_irq();
    }

    /// A store into the flash goes to the page buffer.
    pub fn flash_store(&mut self, address: u32, size: u32, value: u32) -> bool {
        if size == 1 || !address.is_multiple_of(size) {
            // DS 22.6.4.1: only halfwords and words.
            return false;
        }
        let at = address as usize % PAGE;
        for i in 0..size as usize {
            self.nvm.page[at + i] &= (value >> (8 * i)) as u8;
        }
        self.nvm.address = address / 2;
        // With automatic writes the last word of a page starts it.
        if self.nvm.b & 0x80 == 0 && at + size as usize == PAGE {
            self.flash_command(if address < FLASH_SIZE { 4 } else { 6 });
        }
        true
    }
}
