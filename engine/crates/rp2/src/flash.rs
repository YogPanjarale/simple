//! The flash chip on the QSPI bus: commands of the Winbond W25Q-JV, as on the Raspberry Pi Pico.
//! Times are the typical ones of the W25Q16JV datasheet.

use crate::soc::FLASH;
use silicon::mem::{BankId, Mem};
use silicon::time::{Ps, MS, US};

const PROGRAM_TIME: Ps = 400 * US;
const SECTOR_TIME: Ps = 45 * MS;
const HALF_BLOCK_TIME: Ps = 120 * MS;
const BLOCK_TIME: Ps = 150 * MS;
const CHIP_TIME: Ps = 5000 * MS;
const STATUS_TIME: Ps = 10 * MS;
const PAGE: usize = 256;
/// Bits of the three status registers that keep what is written.
const STATUS_BITS: [u8; 3] = [0xFC, 0x7B, 0x64];
/// Fixed, so that runs repeat; every real chip has its own.
const UNIQUE_ID: [u8; 8] = [0xE6, 0x60, 0x58, 0x38, 0x83, 0x21, 0x4A, 0x2B];

pub struct Flash {
    /// Bytes, 0 if no chip is fitted.
    pub size: u32,
    bank: BankId,
    status: [u8; 3],
    write_enabled: bool,
    /// End of the running erase, program or status write.
    pub busy_until: Ps,
    powered_down: bool,
    reset_enabled: bool,
    /// Continuous reading: the command that the next transaction leaves out.
    continuous: Option<u8>,
    selected: bool,
    command: u8,
    /// Bytes received since the chip was selected.
    received: u32,
    address: u32,
    page: [Option<u8>; PAGE],
}

impl Flash {
    pub fn new(bank: BankId, size: u32) -> Flash {
        Flash {
            size,
            bank,
            // The parts on the Pico leave the factory with Quad Enable set.
            status: [0, 2, 0],
            write_enabled: false,
            busy_until: 0,
            powered_down: false,
            reset_enabled: false,
            continuous: None,
            selected: false,
            command: 0,
            received: 0,
            address: 0,
            page: [None; PAGE],
        }
    }

    pub fn none() -> Flash {
        Flash::new(BankId(0), 0)
    }

    /// The array stays, the rest starts over.
    pub fn power_on(&mut self) {
        let status = self.status;
        *self = Flash::new(self.bank, self.size);
        self.status = status;
    }

    fn busy(&self, now: Ps) -> bool {
        now < self.busy_until
    }

    fn quad(&self) -> bool {
        self.status[1] & 2 != 0
    }

    fn byte_at(&self, mem: &Mem, address: u32) -> u8 {
        mem.read(FLASH + (address & (self.size - 1)), 1).unwrap_or(0xFF) as u8
    }

    /// Writes past the commands, as a programmer does.
    pub fn poke(&self, mem: &mut Mem, address: u32, bytes: &[u8]) -> bool {
        self.size != 0 && mem.poke(self.bank, address, bytes).is_ok()
    }

    pub fn erase(&self, mem: &mut Mem, address: u32, length: u32) {
        self.poke(mem, address, &vec![0xFF; length as usize]);
    }

    /// The chip select changed. Most commands start when it is released.
    pub fn select(&mut self, on: bool, mem: &mut Mem, now: Ps) {
        if on == self.selected || self.size == 0 {
            return;
        }
        self.selected = on;
        if on {
            self.received = 0;
            self.command = self.continuous.unwrap_or(0);
            return;
        }
        if self.received == 0 {
            return;
        }
        if self.continuous.is_some() {
            // Without the right mode bits any transaction ends continuous reading. The boot ROM
            // sends 32 ones for that.
            self.continuous = None;
            return;
        }
        let is_status_read = matches!(self.command, 0x05 | 0x35 | 0x15);
        if self.powered_down && self.command != 0xAB || self.busy(now) && !is_status_read {
            return;
        }
        let reset_enabled = std::mem::take(&mut self.reset_enabled);
        match self.command {
            0x06 => self.write_enabled = true,
            0x04 => self.write_enabled = false,
            0xB9 => self.powered_down = true,
            0xAB => self.powered_down = false,
            0x66 => self.reset_enabled = true,
            0x99 if reset_enabled => self.power_on(),
            0x02 | 0x32 if self.write_enabled && self.received > 4 => {
                self.program(mem);
                self.start(now, PROGRAM_TIME);
            }
            0x20 | 0x52 | 0xD8 if self.write_enabled && self.received >= 4 => {
                let (length, time) = match self.command {
                    0x20 => (4 << 10, SECTOR_TIME),
                    0x52 => (32 << 10, HALF_BLOCK_TIME),
                    _ => (64 << 10, BLOCK_TIME),
                };
                if !self.protected() {
                    self.erase(mem, self.address & (self.size - 1) & !(length - 1), length);
                }
                self.start(now, time);
            }
            0xC7 | 0x60 if self.write_enabled => {
                if !self.protected() {
                    self.erase(mem, 0, self.size);
                }
                self.start(now, CHIP_TIME);
            }
            0x01 | 0x31 | 0x11 if self.write_enabled && self.received > 1 => {
                let (first, most) = match self.command {
                    0x01 => (0, 2),
                    0x31 => (1, 1),
                    _ => (2, 1),
                };
                for i in 0..most.min(self.received as usize - 1) {
                    self.status[first + i] = self.page[i].unwrap_or(0) & STATUS_BITS[first + i];
                }
                self.start(now, STATUS_TIME);
            }
            _ => {}
        }
    }

    fn start(&mut self, now: Ps, time: Ps) {
        self.write_enabled = false;
        self.busy_until = now + time;
    }

    /// Of the protection bits only "everything" is known.
    fn protected(&self) -> bool {
        self.status[0] >> 2 & 7 == 7
    }

    /// Programming only clears bits.
    fn program(&mut self, mem: &mut Mem) {
        if self.protected() {
            return;
        }
        let page = self.address & (self.size - 1) & !(PAGE as u32 - 1);
        let bytes: Vec<u8> = (0..PAGE)
            .map(|i| self.byte_at(mem, page + i as u32) & self.page[i].unwrap_or(0xFF))
            .collect();
        self.poke(mem, page, &bytes);
    }

    /// Exchanges one byte over the two single data lines.
    pub fn exchange(&mut self, mem: &Mem, byte: u8, now: Ps) -> u8 {
        if !self.selected || self.size == 0 {
            return 0xFF;
        }
        let n = self.received;
        self.received += 1;
        if self.continuous.is_some() {
            return 0xFF;
        }
        if n == 0 {
            (self.command, self.address, self.page) = (byte, 0, [None; PAGE]);
            return 0xFF;
        }
        if self.powered_down && self.command != 0xAB {
            return 0xFF;
        }
        let id = [0xEF, 0x40, self.size.trailing_zeros() as u8];
        match self.command {
            0x05 => self.status[0] | self.busy(now) as u8 | (self.write_enabled as u8) << 1,
            0x35 => self.status[1],
            0x15 => self.status[2],
            _ if self.busy(now) => 0xFF,
            0x9F => id[(n as usize - 1) % 3],
            0x4B if n >= 5 => UNIQUE_ID[(n as usize - 5) % 8],
            0xAB if n >= 4 => id[2] - 1,
            0x01 | 0x31 | 0x11 => {
                self.page[(n as usize - 1) % PAGE] = Some(byte);
                0xFF
            }
            0x02 | 0x32 | 0x03 | 0x0B | 0x20 | 0x52 | 0xD8 | 0x90 if n <= 3 => {
                self.address = self.address << 8 | byte as u32;
                0xFF
            }
            0x02 | 0x32 => {
                self.page[(self.address + n - 4) as usize % PAGE] = Some(byte);
                0xFF
            }
            0x03 => self.byte_at(mem, self.address + n - 4),
            0x0B if n >= 5 => self.byte_at(mem, self.address + n - 5),
            0x90 => [id[0], id[2] - 1][((n + self.address) % 2) as usize],
            _ => 0xFF,
        }
    }

    /// Whether the chip understands a read by the controller: the command, or `None` if it is left
    /// out, address bits with mode bits, clocks of waiting, and data lines.
    pub fn understands(&self, command: Option<u8>, mode: u32, bits: u32, wait: u32, lines: u32) -> bool {
        if self.size == 0 || self.powered_down || command.is_some() && self.continuous.is_some() {
            return false;
        }
        // Without a command each read has to ask that the next one may leave it out too.
        let goes_on = command.is_some() || mode & 0x30 == 0x20;
        match command.or(self.continuous) {
            Some(0x03) => (bits, wait, lines) == (24, 0, 1),
            Some(0x0B) => (bits, wait, lines) == (24, 8, 1),
            Some(0x3B) => (bits, wait, lines) == (24, 8, 2),
            Some(0x6B) => (bits, wait, lines) == (24, 8, 4) && self.quad(),
            Some(0xBB) => (bits, wait, lines) == (32, 0, 2) && goes_on,
            Some(0xEB) => (bits, wait, lines) == (32, 4, 4) && self.quad() && goes_on,
            _ => false,
        }
    }

    /// A read over two or four lines. Returns where its data starts, or `None` if the chip
    /// answers nothing useful. `address` holds the mode bits at its end if there are any.
    pub fn read_wide(
        &mut self,
        command: Option<u8>,
        address: u32,
        bits: u32,
        wait: u32,
        lines: u32,
        now: Ps,
    ) -> Option<u32> {
        // Every mode is good for one read, also the last one without a command.
        let understood = self.understands(command, 0x20, bits, wait, lines);
        if self.busy(now) || !understood {
            self.continuous = None;
            return None;
        }
        if bits == 24 {
            return Some(address & 0x00FF_FFFF);
        }
        let command = command.or(self.continuous);
        self.continuous = command.filter(|_| address & 0x30 == 0x20);
        Some(address >> 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silicon::mem::BankKind;

    fn send(flash: &mut Flash, mem: &mut Mem, now: Ps, bytes: &[u8]) -> Vec<u8> {
        flash.select(true, mem, now);
        let answer = bytes.iter().map(|&byte| flash.exchange(mem, byte, now)).collect();
        flash.select(false, mem, now);
        answer
    }

    #[test]
    fn erase_and_program_need_write_enable_and_take_their_time() {
        let mut mem = Mem::new();
        let bank = mem.bank(BankKind::Flash, FLASH, 2 << 20).unwrap();
        let mut flash = Flash::new(bank, 2 << 20);
        send(&mut flash, &mut mem, 0, &[0x20, 0, 0x10, 0]);
        assert_eq!(
            mem.read(FLASH + 0x1004, 1),
            Ok(0),
            "nothing happens without write enable"
        );
        send(&mut flash, &mut mem, 0, &[0x06]);
        send(&mut flash, &mut mem, 0, &[0x20, 0, 0x10, 0]);
        assert_eq!(mem.read(FLASH + 0x1004, 1), Ok(0xFF));
        assert_eq!(send(&mut flash, &mut mem, 1, &[0x05, 0]), [0xFF, 1]);
        let now = SECTOR_TIME;
        assert_eq!(send(&mut flash, &mut mem, now, &[0x05, 0]), [0xFF, 0]);

        // A page program goes round inside its page and only clears bits.
        send(&mut flash, &mut mem, now, &[0x06]);
        send(&mut flash, &mut mem, now, &[0x02, 0, 0x10, 0xFF, 0x0F, 0xF0]);
        assert_eq!(mem.read(FLASH + 0x10FF, 1), Ok(0x0F));
        assert_eq!(mem.read(FLASH + 0x1000, 1), Ok(0xF0));
        let now = now + PROGRAM_TIME;
        send(&mut flash, &mut mem, now, &[0x06]);
        send(&mut flash, &mut mem, now, &[0x02, 0, 0x10, 0xFF, 0xF1]);
        assert_eq!(mem.read(FLASH + 0x10FF, 1), Ok(0x01));

        let now = now + PROGRAM_TIME;
        assert_eq!(send(&mut flash, &mut mem, now, &[0x9F, 0, 0, 0])[1..], [0xEF, 0x40, 21]);
        assert_eq!(
            send(&mut flash, &mut mem, now, &[0x03, 0, 0x10, 0xFF, 0, 0])[4..],
            [0x01, 0xFF]
        );
    }
}
