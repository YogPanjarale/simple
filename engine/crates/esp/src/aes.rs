//! The AES engine: single blocks through its registers, longer messages in the usual block modes
//! by DMA. The manuals give no cycle count; the speed meets the limits in ESP-IDF's
//! `idf_performance_target.h`.

use crate::gdma::{Gdma, Peripheral};
use crate::regs::*;
use crate::sys::{periods, Source, Sys};
use silicon::chip::Severity;
use silicon::mem::Mem;
use silicon::time::Ps;
use std::sync::OnceLock;

pub(crate) type Block = [u8; 16];

/// Twice a number of the field of FIPS 197, 4.2.
fn double(a: u8) -> u8 {
    a << 1 ^ (0x1b & (a >> 7).wrapping_neg())
}

fn multiply(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = double(a);
        b >>= 1;
    }
    product
}

struct Boxes {
    forward: [u8; 256],
    inverse: [u8; 256],
}

/// The substitution boxes, FIPS 197, 5.1.1 and 5.3.2.
fn boxes() -> &'static Boxes {
    static BOXES: OnceLock<Boxes> = OnceLock::new();
    BOXES.get_or_init(|| {
        let mut boxes = Boxes {
            forward: [0; 256],
            inverse: [0; 256],
        };
        for value in 0..=255u8 {
            // The power 254 is the multiplicative inverse.
            let x = (0..254).fold(1, |x, _| multiply(x, value));
            let y = x ^ x.rotate_left(1) ^ x.rotate_left(2) ^ x.rotate_left(3) ^ x.rotate_left(4) ^ 0x63;
            boxes.forward[value as usize] = y;
            boxes.inverse[y as usize] = value;
        }
        boxes
    })
}

/// An expanded key.
pub(crate) struct Key {
    words: Vec<[u8; 4]>,
}

impl Key {
    pub(crate) fn new(key: &[u8]) -> Key {
        let substitute = |word: [u8; 4]| word.map(|byte| boxes().forward[byte as usize]);
        let length = key.len() / 4;
        let mut words: Vec<[u8; 4]> = key.chunks(4).map(|word| word.try_into().unwrap()).collect();
        let mut round = 1;
        for index in length..4 * (length + 7) {
            let mut word = words[index - 1];
            if index % length == 0 {
                word.rotate_left(1);
                word = substitute(word);
                word[0] ^= round;
                round = double(round);
            } else if length > 6 && index % length == 4 {
                word = substitute(word);
            }
            let before = words[index - length];
            words.push(std::array::from_fn(|byte| before[byte] ^ word[byte]));
        }
        Key { words }
    }

    fn rounds(&self) -> usize {
        self.words.len() / 4 - 1
    }

    fn add(&self, round: usize, block: &mut Block) {
        for (index, byte) in block.iter_mut().enumerate() {
            *byte ^= self.words[4 * round + index / 4][index % 4];
        }
    }

    pub(crate) fn encrypt(&self, block: &mut Block) {
        self.add(0, block);
        for round in 1..=self.rounds() {
            *block = std::array::from_fn(|i| boxes().forward[block[(i + 4 * (i % 4)) % 16] as usize]);
            if round < self.rounds() {
                mix(block, [2, 3, 1, 1]);
            }
            self.add(round, block);
        }
    }

    pub(crate) fn decrypt(&self, block: &mut Block) {
        for round in (1..=self.rounds()).rev() {
            self.add(round, block);
            if round < self.rounds() {
                mix(block, [14, 11, 13, 9]);
            }
            *block = std::array::from_fn(|i| boxes().inverse[block[(i + 16 - 4 * (i % 4)) % 16] as usize]);
        }
        self.add(0, block);
    }
}

/// Multiplies the columns, FIPS 197, 5.1.3 and 5.3.3.
fn mix(block: &mut Block, factors: [u8; 4]) {
    for column in block.chunks_mut(4) {
        let old = [column[0], column[1], column[2], column[3]];
        for (row, byte) in column.iter_mut().enumerate() {
            *byte = (0..4).fold(0, |sum, k| sum ^ multiply(old[(row + k) % 4], factors[k]));
        }
    }
}

fn add(block: &mut Block, other: &Block) {
    block.iter_mut().zip(other).for_each(|(byte, other)| *byte ^= other);
}

/// Bus clocks per 16-byte block, from the 43 MB/s limit.
const CLOCKS: u64 = 28;

// Where key, text and initialization vector are
const KEY: u32 = 0;
const TEXT_IN: u32 = 0x20;
const TEXT_OUT: u32 = 0x30;
const VECTOR: u32 = 0x50;
const SIZE: u32 = 0x100;

// Block modes, `aes_types.h`
const ECB: u32 = 0;
const CBC: u32 = 1;
const OFB: u32 = 2;
const CTR: u32 = 3;
const CFB8: u32 = 4;
const CFB128: u32 = 5;

// Values of the state register
const IDLE: u32 = 0;
const BUSY: u32 = 1;
const DONE: u32 = 2;

pub struct Aes {
    irq: u8,
    r: [u32; SIZE as usize / 4],
    /// Of a job by DMA.
    state: u32,
    busy: Ps,
    /// Blocks that DMA shall bring, and what has come of them.
    wanted: usize,
    arrived: Vec<u8>,
    raw: bool,
}

impl Aes {
    pub fn new(s: &Sys) -> Aes {
        Aes {
            irq: s.each(
                c3::ETS_AES_INTR_SOURCE,
                c6::ETS_AES_INTR_SOURCE,
                s3::ETS_AES_INTR_SOURCE,
            ),
            r: [0; SIZE as usize / 4],
            state: IDLE,
            busy: 0,
            wanted: 0,
            arrived: Vec::new(),
            raw: false,
        }
    }

    pub fn reset(&mut self, s: &mut Sys) {
        *self = Aes::new(s);
        s.cancel(Source::Aes);
        s.set_irq(self.irq, false);
    }

    fn value(&self, offset: u32) -> u32 {
        self.r[offset as usize / 4]
    }

    fn bytes<const N: usize>(&self, offset: u32) -> [u8; N] {
        std::array::from_fn(|index| {
            let at = offset + index as u32;
            (self.value(at) >> (8 * (at % 4))) as u8
        })
    }

    fn set_bytes(&mut self, offset: u32, bytes: &Block) {
        for (word, bytes) in self.r[offset as usize / 4..].iter_mut().zip(bytes.chunks(4)) {
            *word = u32::from_le_bytes(bytes.try_into().unwrap());
        }
    }

    /// The key, and whether to decrypt. There are keys of 128 and of 256 bits.
    fn key(&self) -> (Key, bool) {
        let mode = self.value(AES_MODE_REG) & 7;
        let key: [u8; 32] = self.bytes(KEY);
        let length = if mode & 3 == 2 { 32 } else { 16 };
        (Key::new(&key[..length]), mode & 4 != 0)
    }

    fn by_dma(&self) -> bool {
        self.value(AES_DMA_ENABLE_REG) & 1 != 0
    }

    /// Takes what the DMA list offers, and does the job when all of it is there.
    pub fn feed(&mut self, s: &mut Sys, mem: &mut Mem, dma: &mut Gdma) {
        let missing = 16 * self.wanted - self.arrived.len();
        if missing == 0 || dma.take(s, mem, Peripheral::Aes, missing, &mut self.arrived) < missing {
            return;
        }
        let mode = self.value(AES_BLOCK_MODE_REG) & 7;
        if mode > CFB128 {
            s.find(Severity::Warning, "unmodelled-mode", AES_BLOCK_MODE_REG, || {
                format!("the AES engine has no block mode {mode}: the data stay as they are")
            });
        }
        let (key, decrypt) = self.key();
        let mut vector = self.bytes(VECTOR);
        let mut data = std::mem::take(&mut self.arrived);
        for part in data.chunks_mut(16) {
            let mut block: Block = (&*part).try_into().unwrap();
            self.chain(&key, decrypt, mode, &mut vector, &mut block);
            part.copy_from_slice(&block);
        }
        self.set_bytes(VECTOR, &vector);
        dma.give(s, mem, Peripheral::Aes, &data, true);
        // CFB8 runs the cipher for every byte.
        let runs = self.wanted as u64 * if mode == CFB8 { 16 } else { 1 };
        self.busy = s.now + periods(CLOCKS * runs, s.hz.crypto);
        self.wanted = 0;
        s.at(Source::Aes, self.busy);
    }

    /// One block in a block mode, NIST SP 800-38A.
    fn chain(&self, key: &Key, decrypt: bool, mode: u32, vector: &mut Block, block: &mut Block) {
        let input = *block;
        match mode {
            ECB if decrypt => key.decrypt(block),
            ECB => key.encrypt(block),
            CBC if decrypt => {
                key.decrypt(block);
                add(block, vector);
                *vector = input;
            }
            CBC => {
                add(block, vector);
                key.encrypt(block);
                *vector = *block;
            }
            OFB => {
                key.encrypt(vector);
                add(block, vector);
            }
            CTR => {
                let mut stream = *vector;
                key.encrypt(&mut stream);
                add(block, &stream);
                // The counter is the last 32 bits or all 128, the highest byte first.
                let first = if self.value(AES_INC_SEL_REG) & 1 != 0 { 0 } else { 12 };
                for byte in vector[first..].iter_mut().rev() {
                    *byte = byte.wrapping_add(1);
                    if *byte != 0 {
                        break;
                    }
                }
            }
            CFB8 => {
                for byte in block.iter_mut() {
                    let mut stream = *vector;
                    key.encrypt(&mut stream);
                    let before = *byte;
                    *byte ^= stream[0];
                    vector.rotate_left(1);
                    vector[15] = if decrypt { before } else { *byte };
                }
            }
            CFB128 => {
                key.encrypt(vector);
                add(block, vector);
                *vector = if decrypt { input } else { *block };
            }
            _ => {}
        }
    }

    pub fn fire(&mut self, s: &mut Sys) {
        (self.state, self.raw) = (DONE, true);
        self.irq(s);
    }

    fn irq(&self, s: &mut Sys) {
        s.set_irq(self.irq, self.raw && self.value(AES_INT_ENA_REG) & 1 != 0);
    }

    pub fn read(&self, s: &Sys, offset: u32) -> u32 {
        match offset {
            AES_STATE_REG if self.by_dma() => self.state,
            AES_STATE_REG => (s.now < self.busy) as u32,
            0..SIZE => self.value(offset),
            _ => 0,
        }
    }

    pub fn write(&mut self, s: &mut Sys, mem: &mut Mem, dma: &mut Gdma, offset: u32, value: u32) {
        match offset {
            AES_TRIGGER_REG if value & 1 == 0 => {}
            AES_TRIGGER_REG if self.by_dma() => {
                self.state = BUSY;
                self.wanted = self.value(AES_BLOCK_NUM_REG) as usize;
                self.arrived.clear();
                self.feed(s, mem, dma);
            }
            AES_TRIGGER_REG => {
                let (key, decrypt) = self.key();
                let mut block = self.bytes(TEXT_IN);
                match decrypt {
                    true => key.decrypt(&mut block),
                    false => key.encrypt(&mut block),
                }
                self.set_bytes(TEXT_OUT, &block);
                self.busy = s.now + periods(CLOCKS, s.hz.crypto);
            }
            AES_DMA_EXIT_REG => self.state = IDLE,
            AES_INT_CLEAR_REG => {
                self.raw = false;
                self.irq(s);
            }
            0..SIZE => {
                self.r[offset as usize / 4] = value;
                self.irq(s);
            }
            _ => {}
        }
    }
}
