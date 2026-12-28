//! Memory for the tests, and their programs.
#![allow(dead_code)] // Each test program uses a part of it.

use silicon::core::Bus;
use silicon::elf::{elf, Image};
use silicon::mem::Fault;

/// Blocks of plain memory. Misaligned accesses work unless `strict`.
#[derive(Default)]
pub struct Ram {
    pub blocks: Vec<(u32, Vec<u8>)>,
    pub strict: bool,
    /// Wait cycles of each fetch, read and write.
    pub waits: (u32, u32, u32),
    /// Every read and write: address, size, and the value written.
    pub log: Vec<(u32, u32, Option<u32>)>,
    pub logging: bool,
    /// Interrupt lines, and the address where any write clears them.
    pub lines: Option<u128>,
    pub clear_at: Option<u32>,
}

impl Ram {
    pub fn new(start: u32, size: usize) -> Ram {
        Ram {
            blocks: vec![(start, vec![0; size])],
            ..Ram::default()
        }
    }

    fn at(&mut self, addr: u32, size: u32) -> Result<&mut [u8], Fault> {
        if self.strict && !addr.is_multiple_of(size) {
            return Err(Fault::Misaligned);
        }
        for (start, bytes) in &mut self.blocks {
            let offset = addr.wrapping_sub(*start) as usize;
            if let Some(found) = bytes.get_mut(offset..offset + size as usize) {
                return Ok(found);
            }
        }
        Err(Fault::Unmapped)
    }

    pub fn word(&mut self, addr: u32) -> u32 {
        u32::from_le_bytes(self.at(addr, 4).unwrap().try_into().unwrap())
    }

    pub fn put(&mut self, addr: u32, bytes: &[u8]) {
        self.at(addr, 1).unwrap();
        for (i, byte) in bytes.iter().enumerate() {
            self.at(addr + i as u32, 1).unwrap()[0] = *byte;
        }
    }

    pub fn put_word(&mut self, addr: u32, word: u32) {
        self.put(addr, &word.to_le_bytes());
    }
}

impl Bus for Ram {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        if self.logging {
            self.log.push((addr, size, None));
        }
        let wait = self.waits.1;
        let value = match *self.at(addr, size)? {
            [a] => a as u32,
            [a, b] => u16::from_le_bytes([a, b]) as u32,
            [a, b, c, d] => u32::from_le_bytes([a, b, c, d]),
            _ => unreachable!("size {size}"),
        };
        Ok((value, wait))
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if self.logging {
            self.log.push((addr, size, Some(value)));
        }
        let wait = self.waits.2;
        if self.clear_at == Some(addr) {
            self.lines = Some(0);
        }
        match (self.at(addr, size)?, value.to_le_bytes()) {
            ([a], v) => *a = v[0],
            ([a, b], v) => (*a, *b) = (v[0], v[1]),
            ([a, b, c, d], v) => [*a, *b, *c, *d] = v,
            _ => unreachable!("size {size}"),
        }
        Ok(wait)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        let wait = self.waits.0;
        let half = self.at(addr, 2)?;
        Ok((u16::from_le_bytes([half[0], half[1]]), wait))
    }

    fn interrupts(&mut self) -> Option<u128> {
        self.lines.take()
    }
}

/// Reads a file from `tests/fixtures` and copies it to its load addresses.
pub fn load(name: &str, ram: &mut Ram) -> Image {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let image = elf(&bytes).unwrap_or_else(|e| panic!("{path}: {e:?}"));
    for segment in &image.segments {
        ram.put(segment.load, &segment.bytes);
    }
    image
}
