//! eFuses of the ESP32: four blocks of 256 bits, of which block 0 holds the address, the
//! revision and the package.

use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::Sys;
use silicon::chip::Severity;
use silicon::time::{Ps, MS, US};

/// Espressif address block; unique per simulated board only through `set_mac`.
pub const DEFAULT_MAC: [u8; 6] = [0x24, 0x0a, 0xc4, 0x00, 0x00, 0x01];

/// Time to read all blocks and to burn them. Not in the manuals; the order of magnitude follows
/// from the pulse widths in EFUSE_CLK and EFUSE_DAC_CONF.
const READ: Ps = 5 * US;
const PROGRAM: Ps = 2 * MS;

/// Commands of the command register.
const CMD_READ: u32 = 1;
const CMD_PROGRAM: u32 = 2;
/// Key that the configuration register needs before fuses are burnt, TRM "eFuse controller".
const PROGRAM_KEY: u32 = 0x5a5a;

/// First read and first write register of each block, and its length in words.
const BLOCKS: [(u32, u32, usize); 4] = [
    (EFUSE_BLK0_RDATA0_REG, EFUSE_BLK0_WDATA0_REG, 7),
    (EFUSE_BLK1_RDATA0_REG, EFUSE_BLK1_WDATA0_REG, 8),
    (EFUSE_BLK2_RDATA0_REG, EFUSE_BLK2_WDATA0_REG, 8),
    (EFUSE_BLK3_RDATA0_REG, EFUSE_BLK3_WDATA0_REG, 8),
];

pub struct Efuse {
    pub r: Regs,
    pub blk: [[u32; 8]; 4],
    /// The command under way, and until when.
    command: (u32, Ps),
}

/// Checksum the ROM and ESP-IDF test the address with.
fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ byte, |c, _| c >> 1 ^ if c & 1 != 0 { 0x8c } else { 0 })
    })
}

impl Efuse {
    /// `major`: chip revision 0, 1 or 3.
    pub fn new(s: &Sys, major: u8) -> Efuse {
        let mut r = Regs::new(s.table, "EFUSE", 0x200);
        // The header describes no field in this one of the words to be burnt.
        r.define(EFUSE_BLK3_WDATA0_REG + 16, 0, !0);
        let mut efuse = Efuse {
            r,
            blk: [[0; 8]; 4],
            command: (0, 0),
        };
        // Newer chips come in the 5 mm package (D0WD), the first ones in 6 mm (D0WDQ6).
        let package = (major >= 3) as u32;
        let revision1 = (major >= 1) as u32 * EFUSE_RD_CHIP_VER_REV1.mask();
        efuse.blk[0][3] = package << 9 | revision1 | 1 << 13;
        // EFUSE_RD_CK8M_FREQ: what the factory measured for RC_FAST, in steps of 100 kHz. The mask ROM
        // works out from it which crystal is fitted (`ets_get_detected_xtal_freq`).
        efuse.blk[0][4] = (s.hz.rc_fast / 100_000) as u32;
        efuse.blk[0][5] = (major >= 2) as u32 * EFUSE_RD_CHIP_VER_REV2.mask();
        efuse.set_mac(DEFAULT_MAC);
        efuse
    }

    pub fn set_mac(&mut self, m: [u8; 6]) {
        self.blk[0][1] = u32::from_be_bytes([m[2], m[3], m[4], m[5]]);
        self.blk[0][2] = (crc8(&m) as u32) << 16 | (m[0] as u32) << 8 | m[1] as u32;
        self.latch();
    }

    /// The fuses stay over a reset, and are read again.
    pub fn reset(&mut self, s: &mut Sys) {
        self.r.reset();
        self.command = (0, 0);
        self.latch();
        s.set_irq(ETS_EFUSE_INTR_SOURCE, false);
    }

    /// Copy the fuses to the read registers, as after reset or a read command.
    pub fn latch(&mut self) {
        for (b, (read, _, words)) in BLOCKS.iter().enumerate() {
            // RD_DIS, from bit 16 of the first word on, hides blocks 1 to 3.
            let hidden = b > 0 && self.blk[0][0] >> (15 + b) & 1 != 0;
            for i in 0..*words {
                self.r[read + 4 * i as u32] = if hidden { 0 } else { self.blk[b][i] };
            }
        }
    }

    pub fn read(&self, s: &Sys, off: u32) -> u32 {
        match off {
            // The ROM of revision 3 resets the chip if it never sees the bit up.
            EFUSE_CMD_REG if s.now < self.command.1 => self.command.0,
            EFUSE_CMD_REG => 0,
            EFUSE_INT_ST_REG => self.r[EFUSE_INT_RAW_REG] & self.r[EFUSE_INT_ENA_REG],
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        self.r.store(off, v);
        match off {
            EFUSE_CMD_REG if v & CMD_READ != 0 => {
                self.latch();
                self.command = (CMD_READ, s.now + READ);
                self.r[EFUSE_INT_RAW_REG] |= CMD_READ;
            }
            EFUSE_CMD_REG if v & CMD_PROGRAM != 0 => {
                if self.r[EFUSE_CONF_REG] & 0xffff == PROGRAM_KEY {
                    self.burn(s);
                }
                self.command = (CMD_PROGRAM, s.now + PROGRAM);
                self.r[EFUSE_INT_RAW_REG] |= CMD_PROGRAM;
            }
            EFUSE_INT_CLR_REG => self.r[EFUSE_INT_RAW_REG] &= !v,
            _ => {}
        }
        let pending = self.r[EFUSE_INT_RAW_REG] & self.r[EFUSE_INT_ENA_REG] != 0;
        s.set_irq(ETS_EFUSE_INTR_SOURCE, pending);
    }

    fn burn(&mut self, s: &mut Sys) {
        for (b, (_, write, words)) in BLOCKS.iter().enumerate() {
            for i in 0..*words {
                self.blk[b][i] |= std::mem::take(&mut self.r[write + 4 * i as u32]);
            }
        }
        s.find(Severity::Note, "efuse-burn", 0, || {
            "eFuses were programmed; on a real chip this can never be undone".into()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg::Table;
    use crate::sys::Model;

    fn sys() -> Sys {
        let mut s = Sys::new(Model::C3);
        s.table = Table::esp32();
        s
    }

    #[test]
    fn checksum() {
        // Dallas/Maxim CRC-8 of the usual test string.
        assert_eq!(crc8(b"123456789"), 0xa1);
    }

    /// The words of block 3 are free for the user, all of their bits.
    #[test]
    fn block_3_can_be_written_whole() {
        let mut s = sys();
        let mut efuse = Efuse::new(&s, 3);
        for off in (0..8).map(|i| EFUSE_BLK3_WDATA0_REG + 4 * i) {
            efuse.write(&mut s, off, u32::MAX);
            assert_eq!(efuse.read(&s, off), u32::MAX, "{off:#x}");
        }
    }

    #[test]
    fn address_and_revision() {
        let s = sys();
        let efuse = Efuse::new(&s, 3);
        // `esp_efuse_mac_get_default`: the high bytes are in RDATA2, above them the checksum.
        let (low, high) = (
            efuse.read(&s, EFUSE_BLK0_RDATA0_REG + 4),
            efuse.read(&s, EFUSE_BLK0_RDATA0_REG + 8),
        );
        assert_eq!(low, 0xc400_0001);
        assert_eq!(high, (crc8(&DEFAULT_MAC) as u32) << 16 | 0x240a);
        for (major, first, second) in [(0, false, false), (1, true, false), (3, true, true)] {
            let efuse = Efuse::new(&s, major);
            let words = [
                efuse.read(&s, EFUSE_BLK0_RDATA0_REG + 12),
                efuse.read(&s, EFUSE_BLK0_RDATA0_REG + 20),
            ];
            assert_eq!(EFUSE_RD_CHIP_VER_REV1.on(words[0]), first);
            assert_eq!(EFUSE_RD_CHIP_VER_REV2.on(words[1]), second);
        }
    }

    /// The sequence of ESP-IDF's `esp_efuse_utility_burn_chip` and the read that follows.
    #[test]
    fn burning_needs_the_key_and_lasts() {
        let mut s = sys();
        let mut efuse = Efuse::new(&s, 3);
        let (read, write) = (EFUSE_BLK3_RDATA0_REG, EFUSE_BLK3_WDATA0_REG);
        efuse.write(&mut s, write, 0x1234);
        efuse.write(&mut s, EFUSE_CONF_REG, PROGRAM_KEY);
        efuse.write(&mut s, EFUSE_CMD_REG, CMD_PROGRAM);
        assert_eq!(efuse.read(&s, EFUSE_CMD_REG), CMD_PROGRAM);
        s.now += PROGRAM;
        assert_eq!(efuse.read(&s, EFUSE_CMD_REG), 0);
        assert_eq!(efuse.read(&s, read), 0, "not read yet");
        efuse.write(&mut s, EFUSE_CONF_REG, 0x5aa5);
        efuse.write(&mut s, EFUSE_CMD_REG, CMD_READ);
        s.now += READ;
        assert_eq!(efuse.read(&s, EFUSE_CMD_REG), 0);
        efuse.reset(&mut s);
        assert_eq!(efuse.read(&s, read), 0x1234);
        assert_eq!(s.findings.len(), 1);
        // Without the key nothing is burnt.
        efuse.write(&mut s, write, 0xff_0000);
        efuse.write(&mut s, EFUSE_CMD_REG, CMD_PROGRAM);
        assert_eq!(efuse.blk[3][0], 0x1234);
    }
}
