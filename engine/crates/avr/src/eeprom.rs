//! 1 KiB of EEPROM (DS 7.4).

use silicon::time::{Ps, US};

const READY_INTERRUPT: u8 = 0x08;
const MASTER: u8 = 0x04;
const WRITE: u8 = 0x02;
const READ: u8 = 0x01;

pub const SIZE: usize = 1024;

pub struct Eeprom {
    pub bytes: Vec<u8>,
    pub address: u16,
    pub data: u8,
    control: u8,
    /// Until this cycle EEPE is taken after EEMPE: DS 7.6.3.
    armed: u64,
    /// When the write ends.
    pub done: Option<Ps>,
}

impl Eeprom {
    pub fn new() -> Eeprom {
        Eeprom {
            bytes: vec![0xff; SIZE],
            address: 0,
            data: 0,
            control: 0,
            armed: 0,
            done: None,
        }
    }

    /// The registers; the memory and a write under way stay.
    pub fn reset(&mut self) {
        (self.control, self.armed, self.address, self.data) = (0, 0, 0, 0);
    }

    pub fn read(&self, cycle: u64) -> u8 {
        let armed = if cycle < self.armed { MASTER } else { 0 };
        self.control | armed | if self.done.is_some() { WRITE } else { 0 }
    }

    /// Writes EECR; the cycles for which the processor is halted.
    pub fn write(&mut self, value: u8, cycle: u64, now: Ps) -> u64 {
        let armed = cycle < self.armed;
        let busy = self.done.is_some();
        self.control = value & (0x30 | READY_INTERRUPT);
        if value & MASTER != 0 {
            self.armed = cycle + 5;
        }
        let at = self.address as usize % SIZE;
        if value & WRITE != 0 && armed && !busy {
            // DS table 7-2 (write 3.3 ms): erase and write 3.4 ms, either alone 1.8 ms.
            let (old, time) = match value >> 4 & 3 {
                1 => (0xff, 1800 * US),
                2 => (self.bytes[at] & self.data, 1800 * US),
                _ => (self.data, 3400 * US),
            };
            self.bytes[at] = old;
            self.done = Some(now + time);
            self.armed = 0;
            return 2;
        }
        if value & READ != 0 && !busy {
            self.data = self.bytes[at];
            return 4;
        }
        0
    }

    pub fn pending(&self) -> bool {
        self.control & READY_INTERRUPT != 0 && self.done.is_none()
    }
}
