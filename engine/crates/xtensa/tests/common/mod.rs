//! Memory for the tests.
#![allow(dead_code)] // Each test program uses a part of it.

use silicon::core::Bus;
use silicon::mem::Fault;

/// Blocks of plain memory. Misaligned accesses work unless `strict`, as in the data memories of
/// both chips.
#[derive(Default)]
pub struct Ram {
    pub blocks: Vec<(u32, Vec<u8>)>,
    pub strict: bool,
    /// Wait cycles of each fetch, read and write.
    pub waits: (u32, u32, u32),
    /// Data accesses to this address are not ready yet.
    pub busy: Option<u32>,
    /// Interrupt lines that have changed.
    pub lines: Option<u128>,
}

impl Ram {
    pub fn new(blocks: &[(u32, usize)]) -> Ram {
        Ram {
            blocks: blocks.iter().map(|&(start, size)| (start, vec![0; size])).collect(),
            ..Ram::default()
        }
    }

    fn at(&mut self, addr: u32, size: u32) -> Result<&mut [u8], Fault> {
        if self.strict && !addr.is_multiple_of(size) {
            return Err(Fault::Misaligned);
        }
        self.blocks
            .iter_mut()
            .find_map(|(start, bytes)| {
                let offset = addr.wrapping_sub(*start) as usize;
                bytes.get_mut(offset..offset.checked_add(size as usize)?)
            })
            .ok_or(Fault::Unmapped)
    }

    pub fn word(&mut self, addr: u32) -> u32 {
        Bus::read(self, addr, 4).unwrap().0
    }

    pub fn put(&mut self, addr: u32, bytes: &[u8]) {
        for (addr, byte) in (addr..).zip(bytes) {
            self.at(addr, 1).unwrap()[0] = *byte;
        }
    }

    pub fn put_word(&mut self, addr: u32, word: u32) {
        self.put(addr, &word.to_le_bytes());
    }
}

impl Bus for Ram {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        if self.busy == Some(addr) {
            return Err(Fault::Retry);
        }
        let mut word = [0; 4];
        word[..size as usize].copy_from_slice(self.at(addr, size)?);
        Ok((u32::from_le_bytes(word), self.waits.1))
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        if self.busy == Some(addr) {
            return Err(Fault::Retry);
        }
        self.at(addr, size)?
            .copy_from_slice(&value.to_le_bytes()[..size as usize]);
        Ok(self.waits.2)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        assert_eq!(addr % 2, 0, "an odd fetch");
        let half = self.at(addr, 2)?;
        Ok((u16::from_le_bytes([half[0], half[1]]), self.waits.0))
    }

    fn interrupts(&mut self) -> Option<u128> {
        self.lines.take()
    }
}
