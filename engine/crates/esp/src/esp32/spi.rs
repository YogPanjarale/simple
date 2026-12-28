//! The four SPI controllers of the ESP32. SPI0 serves the flash cache, SPI1 sends commands to the
//! flash chip, SPI2 (HSPI) and SPI3 (VSPI) are free. The free ones only keep their registers.

use crate::flash::{Cmd, Flash};
use crate::reg::Regs;
use crate::regs::esp32::*;
use crate::sys::{periods, Sys};
use silicon::chip::Severity;
use silicon::mem::Mem;
use silicon::time::Ps;

/// The command bits of SPI_CMD above the reserved half.
const COMMANDS: u32 = 0xffff_0000;
/// Command bit of the transaction that the user registers describe.
const USER: u32 = 18;
/// Bytes of the data buffer.
const BUFFER: usize = 64;

pub struct Spi {
    n: usize,
    pub r: Regs,
    done: Ps,
}

impl Spi {
    pub fn new(s: &Sys, n: usize) -> Spi {
        // All four have the registers of SPI1.
        let mut r = Regs::new(s.table, "SPI1", 0x400);
        // The header describes no field in the address register, but programs write it.
        r.define(SPI_ADDR_REG, 0, !0);
        Spi { n, r, done: 0 }
    }

    pub fn reset(&mut self) {
        self.r.reset();
        self.done = 0;
    }

    /// SPI clock: APB over two dividers, or APB itself.
    pub fn hz(&self, s: &Sys) -> u64 {
        let c = self.r[SPI_CLOCK_REG];
        match SPI_CLK_EQU_SYSCLK.on(c) {
            true => s.hz.apb,
            false => s.hz.apb / ((SPI_CLKDIV_PRE.get(c) as u64 + 1) * (SPI_CLKCNT_N.get(c) as u64 + 1)),
        }
    }

    pub fn read(&self, s: &Sys, off: u32) -> u32 {
        match off {
            SPI_CMD_REG if s.now >= self.done => 0,
            // The state machine rests.
            SPI_EXT2_REG => (s.now < self.done) as u32,
            _ => self.r[off],
        }
    }

    pub fn write(&mut self, s: &mut Sys, mem: &mut Mem, flash: &mut Flash, off: u32, v: u32) {
        match off {
            SPI_CMD_REG if v & COMMANDS != 0 => {
                if self.n < 2 {
                    self.command(s, mem, flash, v);
                } else {
                    let n = self.n;
                    s.find(Severity::Note, "unmodelled-mode", n as u32, || {
                        format!("SPI{n} of the ESP32 does not transfer anything yet: the command ends at once")
                    });
                }
            }
            _ => {
                self.r.store(off, v);
            }
        }
    }

    /// Run a command on the flash chip.
    fn command(&mut self, s: &mut Sys, mem: &mut Mem, flash: &mut Flash, v: u32) {
        let r = &self.r;
        let (user, user1, user2) = (r[SPI_USER_REG], r[SPI_USER1_REG], r[SPI_USER2_REG]);
        let mut fifo = [0u8; BUFFER];
        for (i, to) in fifo.chunks_mut(4).enumerate() {
            to.copy_from_slice(&r[SPI_W0_REG + 4 * i as u32].to_le_bytes());
        }
        let register = r[SPI_ADDR_REG];
        let mut address = register & 0xff_ffff;
        let (mut op, mut tx, mut rx, mut bits) = (0u8, 0usize, 0usize, 8u32);
        let bit = 31 - v.leading_zeros();
        match bit {
            // The command bits of the ready-made flash commands, TRM "SPI_CMD_REG".
            31 => (op, rx, bits) = (0x03, 32, 32),
            30 => op = 0x06,
            29 => op = 0x04,
            28 => (op, rx) = (0x9f, 3),
            27 => (op, rx) = (0x05, 1),
            26 => {
                (op, tx) = (0x01, if SPI_WRSR_2B.on(r[SPI_CTRL_REG]) { 2 } else { 1 });
                fifo[..4].copy_from_slice(&r[SPI_RD_STATUS_REG].to_le_bytes());
            }
            25 => (op, tx, bits) = (0x02, (register >> 24) as usize, 32),
            24 => (op, bits) = (0x20, 32),
            23 => (op, bits) = (0xd8, 32),
            22 => op = 0xc7,
            21 => op = 0xb9,
            20 => op = 0xab,
            19 => op = 0xa3,
            USER => {
                bits = 0;
                if SPI_USR_COMMAND.on(user) {
                    op = SPI_USR_COMMAND_VALUE.get(user2) as u8;
                    bits += SPI_USR_COMMAND_BITLEN.get(user2) + 1;
                }
                if SPI_USR_ADDR.on(user) {
                    // The address goes out from bit 31 down.
                    let n = SPI_USR_ADDR_BITLEN.get(user1) + 1;
                    address = if n >= 32 { register } else { register >> (32 - n) };
                    // Dual and quad reads send mode bits after a 24-bit address.
                    if n > 24 && matches!(op, 0xbb | 0xeb) {
                        address >>= n - 24;
                    }
                    bits += n;
                }
                if SPI_USR_DUMMY.on(user) {
                    bits += SPI_USR_DUMMY_CYCLELEN.get(user1) + 1;
                }
                if SPI_USR_MOSI.on(user) {
                    tx = (SPI_USR_MOSI_DBITLEN.get(r[SPI_MOSI_DLEN_REG]) as usize + 1).div_ceil(8);
                }
                if SPI_USR_MISO.on(user) {
                    rx = (SPI_USR_MISO_DBITLEN.get(r[SPI_MISO_DLEN_REG]) as usize + 1).div_ceil(8);
                }
            }
            17 => op = 0x75,
            16 => op = 0x7a,
            _ => {}
        }
        let (tx, rx) = (tx.min(BUFFER), rx.min(BUFFER));
        let control = r[SPI_CTRL_REG];
        let lanes = if SPI_FREAD_QIO.on(control) || SPI_FREAD_QUAD.on(control) {
            4
        } else if SPI_FREAD_DIO.on(control) || SPI_FREAD_DUAL.on(control) {
            2
        } else {
            1
        };
        bits += (8 * (tx + rx) as u32) / lanes;
        let mut out = [0u8; BUFFER];
        flash.exec(s, mem, Cmd { op, addr: address }, &fifo[..tx], &mut out[..rx]);
        if bit == 27 {
            self.r[SPI_RD_STATUS_REG] = out[0] as u32;
        } else {
            for (i, bytes) in out.chunks(4).enumerate().take(rx.div_ceil(4)) {
                self.r[SPI_W0_REG + 4 * i as u32] = u32::from_le_bytes(bytes.try_into().unwrap());
            }
        }
        self.r[SPI_CMD_REG] = v & COMMANDS;
        self.done = s.now + periods(bits as u64 + 2, self.hz(s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg::Table;
    use crate::sys::Model;
    use silicon::time::SEC;

    struct Rig {
        s: Sys,
        mem: Mem,
        flash: Flash,
        spi: Spi,
    }

    impl Rig {
        fn new() -> Rig {
            let mut s = Sys::new(Model::C3);
            s.table = Table::esp32();
            let mut mem = Mem::new();
            let flash = Flash::new(&mut mem, 4 << 20);
            let spi = Spi::new(&s, 1);
            Rig { s, mem, flash, spi }
        }

        fn write(&mut self, off: u32, v: u32) {
            self.spi.write(&mut self.s, &mut self.mem, &mut self.flash, off, v);
        }

        /// Starts a command and polls as the ROM and ESP-IDF do.
        fn run(&mut self, command: u32) {
            self.write(SPI_CMD_REG, 1 << command);
            assert_eq!(self.spi.read(&self.s, SPI_CMD_REG), 1 << command);
            assert_eq!(self.spi.read(&self.s, SPI_EXT2_REG), 1);
            self.s.now += SEC;
            assert_eq!(self.spi.read(&self.s, SPI_CMD_REG), 0);
        }

        fn word(&self) -> u32 {
            self.spi.read(&self.s, SPI_W0_REG)
        }
    }

    #[test]
    fn identification_by_both_ways() {
        let mut rig = Rig::new();
        rig.run(28);
        let id = rig.flash.id();
        assert_eq!(rig.word(), u32::from_le_bytes([id[0], id[1], id[2], 0]));
        rig.write(SPI_W0_REG, 0);
        // `spi_flash_ll`: a user transaction of command 0x9f and 24 bits in.
        rig.write(SPI_USER_REG, SPI_USR_COMMAND.mask() | SPI_USR_MISO.mask());
        rig.write(SPI_USER2_REG, SPI_USR_COMMAND_BITLEN.put(7) | 0x9f);
        rig.write(SPI_MISO_DLEN_REG, 23);
        rig.run(USER);
        assert_eq!(rig.word(), u32::from_le_bytes([id[0], id[1], id[2], 0]));
    }

    #[test]
    fn erase_program_and_read_back() {
        let mut rig = Rig::new();
        // Write enable, then page program: the length stands above the address.
        rig.write(SPI_ADDR_REG, 4 << 24 | 0x1_0000);
        rig.write(SPI_W0_REG, 0x1234_5678);
        rig.run(30);
        rig.run(25);
        rig.write(SPI_W0_REG, 0);
        rig.write(SPI_ADDR_REG, 0x1_0000);
        rig.run(31);
        assert_eq!(rig.word(), 0x1234_5678);
        rig.run(30);
        rig.run(24);
        rig.run(31);
        assert_eq!(rig.word(), u32::MAX);
        // A fast read as the second stage sets it up: 24 address bits from the top, 8 dummy clocks.
        rig.write(SPI_W0_REG, 0);
        rig.write(
            SPI_USER_REG,
            SPI_USR_COMMAND.mask() | SPI_USR_ADDR.mask() | SPI_USR_DUMMY.mask() | SPI_USR_MISO.mask(),
        );
        rig.write(
            SPI_USER1_REG,
            SPI_USR_ADDR_BITLEN.put(23) | SPI_USR_DUMMY_CYCLELEN.put(7),
        );
        rig.write(SPI_USER2_REG, SPI_USR_COMMAND_BITLEN.put(7) | 0x0b);
        rig.write(SPI_MISO_DLEN_REG, 31);
        rig.write(SPI_ADDR_REG, 0x1_0000 << 8);
        rig.run(USER);
        assert_eq!(rig.word(), u32::MAX);
        assert!(rig.s.findings.is_empty(), "{:?}", rig.s.findings);
    }

    #[test]
    fn a_free_controller_says_that_it_does_nothing() {
        let mut rig = Rig::new();
        rig.spi = Spi::new(&rig.s, 2);
        rig.write(SPI_CMD_REG, 1 << USER);
        assert_eq!(rig.spi.read(&rig.s, SPI_CMD_REG), 0);
        assert_eq!(rig.s.findings.len(), 1);
    }
}
