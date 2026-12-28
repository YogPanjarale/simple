//! A chip whose processor sleeps, for tests of blocks that both chips have.

use super::code::{STOP, WFI};
use esp::{Esp, Model, Parts};
use silicon::chip::Chip;
use silicon::core::Processor;
use silicon::time::{Ps, MS};
use std::ops::{Deref, DerefMut};

pub const MODELS: [Model; 2] = [Model::C3, Model::C6];

/// First words of descriptors
pub const DMA_OWNS: u32 = 1 << 31;
pub const LAST: u32 = 1 << 30;

pub struct Bench {
    pub chip: Esp,
    pub model: Model,
    pub dma: u32,
    pub spi: u32,
    pub aes: u32,
    pub sha: u32,
    pub rsa: u32,
    pub hmac: u32,
    pub efuse: u32,
    /// RAM for data, as DMA sees it.
    pub ram: u32,
}

impl Deref for Bench {
    type Target = Esp;
    fn deref(&self) -> &Esp {
        &self.chip
    }
}

impl DerefMut for Bench {
    fn deref_mut(&mut self) -> &mut Esp {
        &mut self.chip
    }
}

impl Bench {
    /// With the clocks of DMA, SPI2 and the crypto engines on.
    pub fn new(model: Model) -> Bench {
        let mut chip = Esp::new(model, Parts::default()).unwrap();
        chip.run(MS / 5);
        let code = if model == Model::C3 {
            super::code::RAM
        } else {
            0x4080_0000
        };
        assert!(chip.write(code, 4, WFI) && chip.write(code + 4, 4, STOP));
        chip.core().set_pc(code);
        let blocks = match model {
            Model::C3 => [
                0x6003_f000,
                0x6002_4000,
                0x6003_a000,
                0x6003_b000,
                0x6003_c000,
                0x6003_e000,
                0x6000_8800,
                0x3fc9_0000,
            ],
            Model::C6 => [
                0x6008_0000,
                0x6008_1000,
                0x6008_8000,
                0x6008_9000,
                0x6008_a000,
                0x6008_d000,
                0x600b_0800,
                0x4081_0000,
            ],
            Model::S3 | Model::Esp32 => unreachable!("this bench is for the RISC-V chips"),
        };
        let [dma, spi, aes, sha, rsa, hmac, efuse, ram] = blocks;
        let mut bench = Bench {
            chip,
            model,
            dma,
            spi,
            aes,
            sha,
            rsa,
            hmac,
            efuse,
            ram,
        };
        // The watchdogs that guard the start would reset it in the middle of a long job.
        let (group, low_power) = match model {
            Model::C3 => (0x6001_f000, [0x6000_80a8, 0x6000_8090]),
            Model::C6 => (0x6000_8000, [0x600b_1c18, 0x600b_1c00]),
            Model::S3 | Model::Esp32 => unreachable!("this bench is for the RISC-V chips"),
        };
        for [key, settings] in [[group + 0x64, group + 0x48], low_power] {
            bench.put(key, 0x50d8_3aa1);
            bench.put(settings, 0);
        }
        match model {
            Model::C3 => {
                let gates = bench.get(0x600c_0010);
                bench.put(0x600c_0010, gates | 1 << 6);
                bench.put(0x600c_0014, 0x6e);
                bench.put(0x600c_001c, 0);
            }
            Model::C6 => {
                // SPI2 with its clock from the crystal, and then the registers of the others.
                for register in [0xbc, 0xc0, 0xc8, 0xcc, 0xd0, 0xe4] {
                    bench.put(0x6009_6000 + register, 1);
                }
                bench.put(0x6009_60c4, 1 << 22);
            }
            Model::S3 | Model::Esp32 => unreachable!("this bench is for the RISC-V chips"),
        }
        bench
    }

    pub fn put(&mut self, address: u32, value: u32) {
        assert!(self.chip.write(address, 4, value), "{address:#x}");
    }

    pub fn get(&mut self, address: u32) -> u32 {
        self.chip.read(address, 4).unwrap()
    }

    pub fn pass(&mut self, time: Ps) {
        let until = self.chip.time() + time;
        while self.chip.run(until).at < until {}
    }

    /// Bytes of a memory or of registers that take whole words only.
    pub fn put_bytes(&mut self, address: u32, bytes: &[u8]) {
        for (index, part) in bytes.chunks(4).enumerate() {
            let mut word = [0; 4];
            word[..part.len()].copy_from_slice(part);
            self.put(address + 4 * index as u32, u32::from_le_bytes(word));
        }
    }

    pub fn get_bytes(&mut self, address: u32, count: u32) -> Vec<u8> {
        (0..count)
            .map(|index| self.chip.read(address + index, 1).unwrap() as u8)
            .collect()
    }

    /// Writes a descriptor: size and length of a buffer, flags, buffer and next descriptor.
    pub fn descriptor(&mut self, at: u32, length: u32, flags: u32, buffer: u32, next: u32) {
        self.put(at, length | length << 12 | flags);
        self.put(at + 4, buffer);
        self.put(at + 8, next);
    }

    /// Connects transmit channel `pair` to a peripheral and starts it.
    pub fn start_tx(&mut self, pair: u32, peripheral: u32, descriptor: u32) {
        let base = self.dma + 0xc0 * pair;
        self.put(base + 0x100, peripheral);
        self.put(base + 0xe0, descriptor & 0xf_ffff | 1 << 21);
    }

    pub fn start_rx(&mut self, pair: u32, peripheral: u32, descriptor: u32) {
        let base = self.dma + 0xc0 * pair;
        self.put(base + 0xa0, peripheral);
        self.put(base + 0x80, descriptor & 0xf_ffff | 1 << 22);
    }

    /// Puts data into memory in buffers of the given lengths and starts a transmit list of them.
    pub fn send(&mut self, pair: u32, peripheral: u32, data: &[u8], lengths: &[usize]) {
        assert_eq!(lengths.iter().sum::<usize>(), data.len());
        let (list, buffers) = (self.ram + 0x100 * pair, self.ram + 0x1000 + 0x1000 * pair);
        self.put_bytes(buffers, data);
        let mut buffer = buffers;
        for (index, length) in lengths.iter().enumerate() {
            let (at, last) = (list + 12 * index as u32, index + 1 == lengths.len());
            let (next, flags) = if last {
                (0, DMA_OWNS | LAST)
            } else {
                (at + 12, DMA_OWNS)
            };
            self.descriptor(at, *length as u32, flags, buffer, next);
            buffer += *length as u32;
        }
        self.start_tx(pair, peripheral, list);
    }

    /// Starts a receive list of buffers of these sizes; gives the address of the first
    /// descriptor and the first buffer.
    pub fn receive(&mut self, pair: u32, peripheral: u32, sizes: &[u32]) -> (u32, u32) {
        let (list, buffers) = (self.ram + 0x800 + 0x100 * pair, self.ram + 0x8000 + 0x1000 * pair);
        let mut buffer = buffers;
        for (index, size) in sizes.iter().enumerate() {
            let at = list + 12 * index as u32;
            let next = if index + 1 == sizes.len() { 0 } else { at + 12 };
            self.descriptor(at, *size, DMA_OWNS, buffer, next);
            buffer += size;
        }
        self.start_rx(pair, peripheral, list);
        (list, buffers)
    }

    /// Whether an interrupt source is active, from the status registers of the matrix.
    pub fn interrupt(&mut self, source: u32) -> bool {
        let status = if self.model == Model::C3 {
            0x600c_20f8
        } else {
            0x6001_0134
        };
        self.get(status + source / 32 * 4) >> (source % 32) & 1 != 0
    }
}

pub fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text
        .bytes()
        .filter_map(|byte| (byte as char).to_digit(16))
        .map(|digit| digit as u8)
        .collect();
    digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]).collect()
}
