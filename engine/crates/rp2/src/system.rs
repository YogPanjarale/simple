//! Resets, the power-on sequence, and what the chip says about itself.

use crate::registers::{busctrl, id, psm, resets, sysinfo, tbman, vreg_and_chip_reset, BLOCKS};
use crate::soc::Soc;

const ALL_BLOCKS: u32 = 0x01FF_FFFF;
const ALL_STAGES: u32 = 0x1_FFFF;

/// Stages of the power-on sequence, datasheet 2.13.
pub mod stage {
    pub const ROSC: u32 = 0;
    pub const XOSC: u32 = 1;
    pub const CLOCKS: u32 = 2;
    pub const RESETS: u32 = 3;
    pub const XIP: u32 = 12;
    pub const VREG: u32 = 13;
    pub const SIO: u32 = 14;
    /// The first of the two processors.
    pub const PROC: u32 = 15;
}

impl Soc {
    pub fn in_reset(&self, bit: u32) -> bool {
        self.value(id::RESETS, resets::RESET) >> bit & 1 != 0
    }

    /// A processor that PSM keeps off.
    pub fn is_off(&self, core: usize) -> bool {
        self.value(id::PSM, psm::FRCE_OFF) >> (stage::PROC + core as u32) & 1 != 0
    }

    pub fn read_system(&mut self, block: usize, offset: u32) -> Option<u32> {
        Some(match (block, offset) {
            (id::RESETS, resets::RESET_DONE) => !self.value(block, resets::RESET) & ALL_BLOCKS,
            (id::PSM, psm::DONE) => !self.value(block, psm::FRCE_OFF) & ALL_STAGES,
            // Revision 2 of part 2 by manufacturer 0x927 is the B2 silicon the boot ROM is from.
            (id::SYSINFO, sysinfo::CHIP_ID) => 0x2000_2927,
            (id::SYSINFO, sysinfo::PLATFORM) => 2,
            (id::TBMAN, tbman::PLATFORM) => 1,
            (id::BUSCTRL, busctrl::BUS_PRIORITY_ACK) => 1,
            // The regulator is always in regulation.
            (id::VREG_AND_CHIP_RESET, vreg_and_chip_reset::VREG) => self.value(block, offset) | 1 << 12,
            _ => return None,
        })
    }

    pub fn write_resets(&mut self, block: usize, offset: u32, old: u32) {
        if (block, offset) == (id::RESETS, resets::RESET) {
            let entered = self.value(block, offset) & !old;
            self.reset_blocks(entered);
        }
        // A processor may have been switched off or on.
        self.attention = true;
    }

    /// Puts the registers of blocks, by their RESETS bits, back to where they start.
    pub fn reset_blocks(&mut self, bits: u32) {
        for (index, block) in BLOCKS.iter().enumerate() {
            let Some(bit) = block.reset else { continue };
            if bits >> bit & 1 == 0 {
                continue;
            }
            self.reset_values(index);
            match index {
                id::PLL_SYS | id::PLL_USB => self.settle_clocks(),
                id::IO_BANK0 | id::IO_QSPI | id::PADS_BANK0 | id::PADS_QSPI => self.reset_pins(),
                id::TIMER => self.reset_timer(),
                id::PIO0 | id::PIO1 => self.reset_pio(index - id::PIO0),
                id::PWM => self.reset_pwm(),
                id::DMA => self.reset_dma(),
                id::ADC => self.reset_adc(),
                id::RTC => self.reset_rtc(),
                id::UART0 | id::UART1 => self.reset_uart(index - id::UART0),
                id::SPI0 | id::SPI1 => self.reset_spi(index - id::SPI0),
                id::I2C0 | id::I2C1 => self.reset_i2c(index - id::I2C0),
                _ => {}
            }
        }
    }

    /// Resets stages of the power-on sequence. The processors are left to the caller.
    pub fn reset_stages(&mut self, stages: u32) {
        let on = |stage: u32| stages >> stage & 1 != 0;
        if on(stage::ROSC) {
            self.reset_values(id::ROSC);
        }
        if on(stage::XOSC) {
            self.reset_values(id::XOSC);
        }
        if on(stage::CLOCKS) {
            self.reset_values(id::CLOCKS);
        }
        if on(stage::ROSC) || on(stage::XOSC) || on(stage::CLOCKS) {
            self.reset_clocks(on(stage::ROSC), on(stage::XOSC), on(stage::CLOCKS));
        }
        if on(stage::RESETS) {
            self.reset_values(id::RESETS);
            self.reset_blocks(ALL_BLOCKS);
        }
        if on(stage::XIP) {
            self.reset_values(id::SSI);
            self.reset_values(id::XIP_CTRL);
            self.reset_ssi();
        }
        if on(stage::VREG) {
            for (offset, value) in [(vreg_and_chip_reset::VREG, 0xB1), (vreg_and_chip_reset::BOD, 0x91)] {
                self.set_value(id::VREG_AND_CHIP_RESET, offset, value);
            }
        }
        if on(stage::SIO) {
            self.reset_sio();
        }
    }
}
