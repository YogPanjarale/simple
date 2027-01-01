/// Sixty-four KiB pages keep lookup storage bounded and access paths short.
pub const PAGE_SIZE: u32 = 64 * 1024;
const PAGE_COUNT: usize = 1 << 16;

/// The stable index of a guest memory bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BankId(pub usize);

/// Whether a bank accepts guest writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BankKind {
    Ram,
    Flash,
}

/// Why a guest bus access could not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Unmapped,
    ReadOnly,
    Misaligned,
    /// A peripheral is not ready; restart the instruction after outside progress.
    Retry,
}

/// Why a bank mapping or loader write was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    UnknownBank,
    Unaligned,
    OutOfBounds,
    AddressOverflow,
    Overlap,
}

struct Bank {
    kind: BankKind,
    data: Vec<u8>,
    versions: Vec<u64>,
}

#[derive(Clone, Copy)]
struct Mapping {
    bank: BankId,
    offset: u32,
}

/// Guest memory with a flat 64 KiB page table and per-page code versions.
pub struct Mem {
    banks: Vec<Bank>,
    pages: Vec<Option<Mapping>>,
}

impl Mem {
    /// Creates an empty guest address space.
    pub fn new() -> Self {
        Self {
            banks: Vec::new(),
            pages: vec![None; PAGE_COUNT],
        }
    }

    /// Adds a bank and maps all its pages at `base`.
    pub fn bank(&mut self, kind: BankKind, base: u32, size: u32) -> Result<BankId, MapError> {
        let id = BankId(self.banks.len());
        let page_count = (size as usize).div_ceil(PAGE_SIZE as usize);
        self.banks.push(Bank {
            kind,
            data: vec![0; size as usize],
            versions: vec![0; page_count],
        });
        if let Err(error) = self.map(base, id, 0) {
            self.banks.pop();
            return Err(error);
        }
        Ok(id)
    }

    /// Maps every remaining page of a bank, rejecting any partial mapping.
    pub fn map(&mut self, base: u32, bank: BankId, offset: u32) -> Result<(), MapError> {
        let data_len = self.banks.get(bank.0).ok_or(MapError::UnknownBank)?.data.len();
        if !base.is_multiple_of(PAGE_SIZE) || !offset.is_multiple_of(PAGE_SIZE) {
            return Err(MapError::Unaligned);
        }
        if offset as usize >= data_len && data_len != 0 {
            return Err(MapError::OutOfBounds);
        }
        let remaining = data_len - offset as usize;
        let page_count = remaining.div_ceil(PAGE_SIZE as usize);
        let end = base as u64 + (page_count * PAGE_SIZE as usize) as u64;
        if end > (u32::MAX as u64) + 1 {
            return Err(MapError::AddressOverflow);
        }
        let first = (base / PAGE_SIZE) as usize;
        if (first..first + page_count).any(|page| self.pages[page].is_some()) {
            return Err(MapError::Overlap);
        }
        for index in 0..page_count {
            self.pages[first + index] = Some(Mapping {
                bank,
                offset: offset + index as u32 * PAGE_SIZE,
            });
        }
        Ok(())
    }

    /// Returns the shared write version of the physical page containing `addr`.
    pub fn version(&self, addr: u32) -> u64 {
        let Some(mapping) = self.pages[(addr / PAGE_SIZE) as usize] else {
            return 0;
        };
        self.banks[mapping.bank.0].versions[(mapping.offset / PAGE_SIZE) as usize]
    }

    fn at(&self, addr: u32) -> Result<(BankId, usize), Fault> {
        let mapping = self.pages[(addr / PAGE_SIZE) as usize].ok_or(Fault::Unmapped)?;
        let index = mapping.offset as usize + (addr % PAGE_SIZE) as usize;
        if index < self.banks[mapping.bank.0].data.len() {
            Ok((mapping.bank, index))
        } else {
            Err(Fault::Unmapped)
        }
    }

    fn access_end(&self, addr: u32, size: u32) -> Result<u32, Fault> {
        if !matches!(size, 1 | 2 | 4) {
            return Err(Fault::Misaligned);
        }
        addr.checked_add(size - 1).ok_or(Fault::Unmapped)
    }

    /// Four little-endian bytes that lie in one page and one bank.
    #[inline(always)]
    pub fn word(&self, addr: u32) -> Option<u32> {
        if addr % PAGE_SIZE > PAGE_SIZE - 4 {
            return None;
        }
        let mapping = self.pages[(addr / PAGE_SIZE) as usize]?;
        let index = mapping.offset as usize + (addr % PAGE_SIZE) as usize;
        let bytes = self.banks[mapping.bank.0].data.get(index..)?;
        bytes.first_chunk().map(|&word| u32::from_le_bytes(word))
    }

    /// Reads one, two, or four little-endian bytes without alignment restrictions.
    pub fn read(&self, addr: u32, size: u32) -> Result<u32, Fault> {
        let last = self.access_end(addr, size)?;
        if last / PAGE_SIZE == addr / PAGE_SIZE {
            let (bank, index) = self.at(addr)?;
            let bytes = &self.banks[bank.0].data[index..];
            // One case for each size: a copy of variable length would cost a call.
            let value = match size {
                1 => bytes.first().map(|&byte| byte as u32),
                2 => bytes.first_chunk().map(|&half| u16::from_le_bytes(half) as u32),
                _ => bytes.first_chunk().map(|&word| u32::from_le_bytes(word)),
            };
            return value.ok_or(Fault::Unmapped);
        }
        let mut value = 0;
        for i in 0..size {
            let byte_addr = addr.checked_add(i).ok_or(Fault::Unmapped)?;
            let (bank, index) = self.at(byte_addr)?;
            value |= (self.banks[bank.0].data[index] as u32) << (8 * i);
        }
        Ok(value)
    }

    /// Writes all bytes atomically, or returns a fault without changing memory.
    pub fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<(), Fault> {
        let last = self.access_end(addr, size)?;
        for i in 0..size {
            let byte_addr = addr.checked_add(i).ok_or(Fault::Unmapped)?;
            let (bank, _) = self.at(byte_addr)?;
            if self.banks[bank.0].kind == BankKind::Flash {
                return Err(Fault::ReadOnly);
            }
        }
        let bytes = value.to_le_bytes();
        if last / PAGE_SIZE == addr / PAGE_SIZE {
            let (bank, index) = self.at(addr)?;
            let data = &mut self.banks[bank.0].data[index..];
            match size {
                1 => data[0] = bytes[0],
                2 => data[..2].copy_from_slice(&bytes[..2]),
                _ => data[..4].copy_from_slice(&bytes),
            }
        } else {
            for i in 0..size {
                let (bank, index) = self.at(addr + i)?;
                self.banks[bank.0].data[index] = bytes[i as usize];
            }
        }
        for page in (addr / PAGE_SIZE) as usize..=(last / PAGE_SIZE) as usize {
            let mapping = self.pages[page].expect("validated write page");
            let bank = &mut self.banks[mapping.bank.0];
            bank.versions[(mapping.offset / PAGE_SIZE) as usize] += 1;
        }
        Ok(())
    }

    /// Loads bytes at a guest address through any mapped bank, including flash.
    pub fn load(&mut self, addr: u32, bytes: &[u8]) -> Result<(), Fault> {
        if bytes.is_empty() {
            return Ok(());
        }
        let end = addr as u64 + bytes.len() as u64 - 1;
        if end > u32::MAX as u64 {
            return Err(Fault::Unmapped);
        }
        let last = end as u32;
        for i in 0..bytes.len() {
            self.at(addr + i as u32)?;
        }
        for (i, byte) in bytes.iter().enumerate() {
            let (bank, index) = self.at(addr + i as u32)?;
            self.banks[bank.0].data[index] = *byte;
        }
        for page in (addr / PAGE_SIZE) as usize..=(last / PAGE_SIZE) as usize {
            let mapping = self.pages[page].expect("validated load page");
            let bank = &mut self.banks[mapping.bank.0];
            bank.versions[(mapping.offset / PAGE_SIZE) as usize] += 1;
        }
        Ok(())
    }

    /// Loads bytes directly into a bank and invalidates every mapped alias.
    pub fn poke(&mut self, bank: BankId, offset: u32, bytes: &[u8]) -> Result<(), MapError> {
        let bank = self.banks.get_mut(bank.0).ok_or(MapError::UnknownBank)?;
        let start = offset as usize;
        let end = start.checked_add(bytes.len()).ok_or(MapError::OutOfBounds)?;
        let destination = bank.data.get_mut(start..end).ok_or(MapError::OutOfBounds)?;
        destination.copy_from_slice(bytes);
        if !bytes.is_empty() {
            let first_page = start / PAGE_SIZE as usize;
            let last_page = (end - 1) / PAGE_SIZE as usize;
            for version in &mut bank.versions[first_page..=last_page] {
                *version += 1;
            }
        }
        Ok(())
    }
}

impl Default for Mem {
    fn default() -> Self {
        Self::new()
    }
}
