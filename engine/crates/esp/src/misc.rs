//! Small blocks: eFuses, the bus to the analog registers, the random number
//! generator and the RTC memory checksum.

use crate::reg::Regs;
use crate::regs::*;
use crate::sys::Sys;
use silicon::chip::Severity;
use std::collections::HashMap;

/// Unique per simulated board only through `set_mac`; everything else follows
/// from it, so a run never depends on the host.
pub const DEFAULT_MAC: [u8; 6] = [0x60, 0x55, 0xf9, 0x00, 0x00, 0x01];

pub struct Efuse {
    pub r: Regs,
    /// 11 blocks of 256 bits as programmed.
    pub blk: [[u32; 8]; 11],
}

/// Fuse value of the converter's comparator trim: 500 above the driver's base.
pub const INIT_FUSE: u32 = 500;

/// Reading at the calibration voltage above the driver's base value, the same for every
/// attenuation (`esp_efuse_rtc_calib.c`).
fn calibration_fuse(c6: bool) -> u32 {
    if c6 {
        0
    } else {
        60
    }
}

fn put(b: &mut [u32; 8], bit: usize, len: usize, v: u32) {
    for i in 0..len {
        if v >> i & 1 != 0 {
            b[(bit + i) / 32] |= 1 << ((bit + i) % 32);
        }
    }
}

impl Efuse {
    pub fn new(s: &Sys) -> Efuse {
        let c6 = s.c6();
        let mut e = Efuse {
            r: Regs::new(s.table, "EFUSE", 0x200),
            blk: [[0; 8]; 11],
        };
        let b1 = &mut e.blk[1];
        for (i, v) in DEFAULT_MAC.iter().enumerate() {
            put(b1, 40 - 8 * i, 8, *v as u32);
        }
        if c6 {
            // ESP32-C6FH4 would report its flash; the bare chip has none.
            put(b1, 32, 16, 0xfeff);
            put(b1, 64, 5, 25);
            put(b1, 69, 5, 28);
            put(b1, 114, 4, 0); // v0.0, the revision of the mask ROM used
            put(b1, 120, 3, 0);
            put(b1, 123, 3, 3);
        } else if s.s3() {
            put(b1, 114, 3, 2); // v0.2, the revision of the mask ROM used
        } else {
            put(b1, 114, 3, 3); // v0.3, the revision of the mask ROM used
            put(b1, 120, 3, 3);
            put(b1, 135, 7, 0);
            put(b1, 170, 10, 400);
        }
        let b2 = &mut e.blk[2];
        for i in 0..4 {
            put(
                b2,
                32 * i,
                32,
                0x4c1f_7a51u32.rotate_left(7 * i as u32) ^ 0x9e37_79b9u32.wrapping_mul(i as u32 + 1),
            );
        }
        if s.s3() {
            // Version of the calibration, which has zeros for the rest: the converter of
            // `s3/sar.rs` is the ideal one that they describe.
            put(b2, 128, 2, 1);
            e.latch();
            return e;
        }
        // Factory calibration of the ADC.
        let (temp, ocode, init, vol) = if c6 { (128, 137, 145, 185) } else { (131, 140, 148, 188) };
        if !c6 {
            put(b2, 128, 2, 1);
        }
        put(b2, temp, 9, 0);
        put(b2, ocode, 8, 90);
        for atten in 0..4 {
            put(b2, init + 10 * atten, 10, INIT_FUSE);
            put(b2, vol + 10 * atten, 10, calibration_fuse(c6));
        }
        e.latch();
        e
    }

    /// Copy the fuses to the read registers, as after reset or a read command.
    pub fn latch(&mut self) {
        for i in 0..6 {
            self.r[EFUSE_RD_WR_DIS_REG + 4 * i] = self.blk[0][i as usize];
            self.r[EFUSE_RD_MAC_SPI_SYS_0_REG + 4 * i] = self.blk[1][i as usize];
        }
        for b in 2..11 {
            // Keys and SYS_DATA2 can be read protected.
            let hidden = b >= 4 && self.blk[0][1] >> (b - 4) & 1 != 0;
            for i in 0..8 {
                self.r[EFUSE_RD_SYS_PART1_DATA0_REG + 32 * (b as u32 - 2) + 4 * i] =
                    if hidden { 0 } else { self.blk[b][i as usize] };
            }
        }
    }

    /// The address for Wi-Fi that Espressif gives every chip.
    pub fn mac(&self) -> [u8; 6] {
        std::array::from_fn(|index| (self.blk[1][(5 - index) / 4] >> (8 * ((5 - index) % 4))) as u8)
    }

    pub fn wdt_delay(&self) -> u32 {
        self.blk[0][2] >> 16 & 3
    }

    pub fn read(&self, off: u32) -> u32 {
        match off {
            // Idle state machine.
            EFUSE_STATUS_REG => 1,
            EFUSE_CMD_REG => self.r[off] & !3,
            EFUSE_INT_ST_REG => self.r[EFUSE_INT_RAW_REG] & self.r[EFUSE_INT_ENA_REG],
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, off: u32, v: u32) {
        self.r.store(off, v);
        match off {
            EFUSE_CMD_REG if v & 1 != 0 => {
                self.latch();
                self.r[EFUSE_INT_RAW_REG] |= 1;
            }
            EFUSE_CMD_REG if v & 2 != 0 => {
                let n = (v >> 2 & 15) as usize;
                if self.r[EFUSE_CONF_REG] & 0xffff == 0x5a5a && n < 11 {
                    for i in 0..8 {
                        self.blk[n][i] |= self.r[EFUSE_PGM_DATA0_REG + 4 * i as u32];
                    }
                    s.find(Severity::Note, "efuse-burn", n as u32, || {
                        format!("eFuse block {n} was programmed; on a real chip this can never be undone")
                    });
                }
                self.r[EFUSE_INT_RAW_REG] |= 2;
            }
            EFUSE_INT_CLR_REG => self.r[EFUSE_INT_RAW_REG] &= !v,
            _ => {}
        }
        let src = s.each(
            c3::ETS_EFUSE_INTR_SOURCE,
            c6::ETS_EFUSE_INTR_SOURCE,
            s3::ETS_EFUSE_INTR_SOURCE,
        );
        s.set_irq(src, self.r[EFUSE_INT_RAW_REG] & self.r[EFUSE_INT_ENA_REG] != 0);
    }
}

/// Internal serial bus to PLL, bias, regulator and ADC trim registers. Two
/// masters reach the same slaves.
pub struct Analog {
    cmd: [u32; 16],
    regs: HashMap<(u8, u8), u8>,
    s3: bool,
}

pub const BOD: u8 = 0x61;
pub const BBPLL: u8 = 0x66;
pub const SAR_ADC: u8 = 0x69;

impl Analog {
    pub fn new(s: &Sys) -> Analog {
        Analog {
            s3: s.s3(),
            cmd: [0; 16],
            regs: HashMap::new(),
        }
    }
    pub fn reset(&mut self) {
        self.regs.clear();
        self.cmd = [0; 16];
    }

    pub fn get(&self, block: u8, reg: u8) -> u8 {
        if let Some(v) = self.regs.get(&(block, reg)) {
            return *v;
        }
        match (block, reg) {
            // PLL calibration finished and locked, with a mid-range capacitor
            // code, as `bbpll_cal` checks.
            (BBPLL, 8) => 0xc8,
            // Boards run at 3.0 V before any program sets the brownout
            // threshold, so the power-on code has to be the lowest one. The
            // manuals do not print it.
            (BOD, 5) => 7,
            // Regulator calibration: O-code (bit 0) and band gap (bit 3) done.
            (0x61, 3) => 0x09,
            _ => 0,
        }
    }

    /// Master register `n`: bit 24 write, 23:16 data, 15:8 address, 7:0 slave.
    pub fn command(&mut self, n: usize, v: u32) -> Option<(u8, u8)> {
        let (block, reg) = (v as u8, (v >> 8) as u8);
        let mut wrote = None;
        if v >> 24 & 1 != 0 {
            self.regs.insert((block, reg), (v >> 16) as u8);
            wrote = Some((block, reg));
        }
        self.cmd[n] = v & 0x00ff_ffff & !0xff_0000 | (self.get(block, reg) as u32) << 16;
        wrote
    }
    /// Never busy: a transfer takes well under a microsecond.
    pub fn status(&self, n: usize) -> u32 {
        self.cmd[n]
    }

    /// Brownout threshold in volts for the three-bit code.
    pub fn bod_level(&self) -> f64 {
        let code = self.get(BOD, 5) as usize & 7;
        // `CONFIG_ESP_BROWNOUT_DET_LVL_SEL_n` texts in the IDF Kconfig files;
        // codes 0 and 1 are not offered there and continue the series.
        if self.s3 {
            return [3.30, 3.30, 3.19, 2.98, 2.84, 2.67, 2.56, 2.44][code];
        }
        [3.41, 3.34, 3.27, 3.1, 2.92, 2.76, 2.64, 2.51][code]
    }
}

/// xorshift, reseeded at power-on so a run repeats exactly.
pub struct Rng(u32);
impl Rng {
    pub fn new() -> Rng {
        Rng(0x6d2b_79f5)
    }
    /// The generator a program reads, stirred with the moment of the read: the
    /// same run repeats exactly, a start one millisecond later does not.
    pub fn noise(&mut self, now: u64) -> u32 {
        self.0 = (self.0 ^ (now / 1000) as u32).max(1);
        self.next()
    }
    pub fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

/// Checksum unit over RTC memory. The ROM compares two results of the same
/// unit, so any 32-bit CRC detects what the real one does.
pub fn rtc_crc(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for b in data {
        c ^= *b as u32;
        for _ in 0..8 {
            c = c >> 1 ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}
