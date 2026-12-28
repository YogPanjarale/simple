//! The HMAC engine: HMAC-SHA256 with a key from the eFuses that software cannot see. The manuals
//! give no cycle count; here the result is there at once.

use crate::misc::Efuse;
use crate::regs::*;
use crate::sha::{sha256, sha256_block, H256};

/// Purposes of a key, `esp_efuse.h`. A key for all purposes of the hardware serves the next two.
const FOR_HARDWARE: u32 = 5;
const FOR_JTAG: u32 = 6;
const FOR_SIGNATURE: u32 = 7;
const FOR_SOFTWARE: u32 = 8;

const MESSAGE: u32 = 0x80;
const RESULT: u32 = 0xc0;

pub struct Hmac {
    purpose: u32,
    key: usize,
    state: [u32; 8],
    /// Blocks since the start, the one of the key included.
    blocks: u64,
    /// The next block is the last one; software has padded it.
    padded: bool,
    message: [u8; 64],
    result: [u8; 32],
    wrong_purpose: bool,
}

impl Default for Hmac {
    fn default() -> Hmac {
        Hmac {
            purpose: 0,
            key: 0,
            state: H256,
            blocks: 0,
            padded: false,
            message: [0; 64],
            result: [0; 32],
            wrong_purpose: false,
        }
    }
}

impl Hmac {
    /// The key filled up to a block, with every byte changed as RFC 2104 asks for.
    fn key_block(&self, efuse: &Efuse, change: u8) -> [u8; 64] {
        let mut block = [change; 64];
        let key = efuse.blk[4 + self.key].iter().flat_map(|word| word.to_le_bytes());
        block.iter_mut().zip(key).for_each(|(byte, key)| *byte ^= key);
        block
    }

    fn check(&mut self, efuse: &Efuse) {
        // KEY_PURPOSE_0 and 1 are at the top of one word, 2 to 5 at the bottom of the next.
        let fuses = &efuse.blk[0];
        let purpose = match self.key {
            0..=1 => fuses[2] >> (24 + 4 * self.key),
            _ => fuses[3] >> (4 * (self.key - 2)),
        } & 15;
        let fits =
            purpose == self.purpose || purpose == FOR_HARDWARE && (FOR_JTAG..=FOR_SIGNATURE).contains(&self.purpose);
        self.wrong_purpose = !fits;
        self.state = H256;
        let block = self.key_block(efuse, 0x36);
        self.block(&block);
        self.blocks = 1;
    }

    fn block(&mut self, block: &[u8; 64]) {
        sha256_block(&mut self.state, block);
        self.blocks += 1;
    }

    /// The outer hash. What is meant for other blocks of the chip does not show here.
    fn finish(&mut self, efuse: &Efuse) {
        let mut outer = self.key_block(efuse, 0x5c).to_vec();
        outer.extend(self.state.iter().flat_map(|word| word.to_be_bytes()));
        if !self.wrong_purpose && self.purpose == FOR_SOFTWARE {
            self.result = sha256(&outer);
        }
    }

    /// Pads a message of whole blocks.
    fn pad(&mut self) {
        let mut last = [0; 64];
        last[0] = 0x80;
        last[56..].copy_from_slice(&(self.blocks * 512).to_be_bytes());
        self.block(&last);
    }

    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            HMAC_QUERY_ERROR_REG => self.wrong_purpose as u32,
            RESULT..=0xdc => {
                let at = (offset - RESULT) as usize;
                u32::from_le_bytes(self.result[at..at + 4].try_into().unwrap())
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, efuse: &Efuse, offset: u32, value: u32) {
        match offset {
            HMAC_SET_START_REG => {
                *self = Hmac {
                    message: self.message,
                    ..Hmac::default()
                }
            }
            HMAC_SET_PARA_PURPOSE_REG => self.purpose = value & 15,
            HMAC_SET_PARA_KEY_REG => self.key = (value as usize & 7).min(5),
            HMAC_SET_PARA_FINISH_REG => self.check(efuse),
            MESSAGE..=0xbc => {
                let at = (offset - MESSAGE) as usize;
                self.message[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            HMAC_SET_MESSAGE_ONE_REG | HMAC_ONE_BLOCK_REG => {
                let message = self.message;
                self.block(&message);
                if self.padded || offset == HMAC_ONE_BLOCK_REG {
                    self.finish(efuse);
                }
            }
            HMAC_SET_MESSAGE_PAD_REG => self.padded = true,
            HMAC_SET_MESSAGE_END_REG => {
                self.pad();
                self.finish(efuse);
            }
            HMAC_SET_RESULT_FINISH_REG => self.result = [0; 32],
            _ => {}
        }
    }
}
