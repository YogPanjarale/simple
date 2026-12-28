use crate::dwarf;
use crate::mem::{Fault, Mem};
use std::collections::{BTreeMap, BTreeSet};

/// One image region; bytes reside at `load` and execute at `run`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub load: u32,
    pub run: u32,
    pub bytes: Vec<u8>,
    /// The UF2 family to select, or `None` for ELF, raw, and family-free blocks.
    pub family: Option<u32>,
}

/// A named address from an ELF symbol table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub address: u32,
    pub size: u32,
}

/// A source location associated with a guest address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLine {
    pub address: u32,
    pub file: String,
    pub line: u32,
    /// Marks the end of a sequence, where source lookup becomes unknown.
    pub end: bool,
}

/// A parsed firmware image and its optional debug information.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub entry: Option<u32>,
    pub segments: Vec<Segment>,
    pub symbols: Vec<Symbol>,
    pub lines: Vec<SourceLine>,
    /// UF2 family identifiers, sorted and deduplicated.
    pub families: Vec<u32>,
}

impl Image {
    /// Finds a symbol by its exact name.
    pub fn symbol(&self, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|symbol| symbol.name == name)
    }

    /// Names the symbol containing `address` and the offset within it.
    pub fn lookup(&self, address: u32) -> Option<(&str, u32)> {
        let end = self.symbols.partition_point(|symbol| symbol.address <= address);
        self.symbols[..end]
            .iter()
            .rev()
            .take(64)
            .find(|symbol| address - symbol.address < symbol.size.max(1))
            .map(|symbol| (symbol.name.as_str(), address - symbol.address))
    }

    /// Finds the source row covering a guest address, excluding sequence ends.
    pub fn line(&self, address: u32) -> Option<&SourceLine> {
        let end = self.lines.partition_point(|line| line.address <= address);
        self.lines.get(end.checked_sub(1)?).filter(|line| !line.end)
    }
}

/// Why an image could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    Truncated,
    BadMagic,
    Unsupported,
    Invalid(&'static str),
}

fn take(bytes: &[u8], offset: usize, size: usize) -> Result<&[u8], ImageError> {
    let end = offset.checked_add(size).ok_or(ImageError::Truncated)?;
    bytes.get(offset..end).ok_or(ImageError::Truncated)
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, ImageError> {
    Ok(u16::from_le_bytes(take(bytes, offset, 2)?.try_into().unwrap()))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, ImageError> {
    Ok(u32::from_le_bytes(take(bytes, offset, 4)?.try_into().unwrap()))
}

fn string_at(bytes: &[u8], offset: usize) -> Result<String, ImageError> {
    let tail = bytes.get(offset..).ok_or(ImageError::Truncated)?;
    let length = tail.iter().position(|byte| *byte == 0).ok_or(ImageError::Truncated)?;
    Ok(String::from_utf8_lossy(&tail[..length]).into_owned())
}

/// Wraps bytes as a raw image with equal load, run, and entry addresses.
pub fn raw(bytes: &[u8], address: u32) -> Image {
    Image {
        entry: Some(address),
        segments: vec![Segment {
            load: address,
            run: address,
            bytes: bytes.to_vec(),
            family: None,
        }],
        symbols: Vec::new(),
        lines: Vec::new(),
        families: Vec::new(),
    }
}

/// Writes every segment at its guest load address, including into flash.
pub fn load(mem: &mut Mem, image: &Image) -> Result<(), Fault> {
    for segment in &image.segments {
        mem.load(segment.load, &segment.bytes)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Section {
    name: u32,
    kind: u32,
    flags: u32,
    address: u32,
    offset: u32,
    size: u32,
    link: u32,
    entry_size: u32,
}

/// Finds the parts of a segment's file bytes that belong to a section without data.
/// Linker scripts such as ESP-IDF's reserve addresses this way; the zeros in the file
/// would overwrite another segment. The same addresses can belong to another segment that has data
/// there, so the place in the file has to fit as well. Thread-local sections take up no addresses.
fn empty_ranges(sections: &[Section], run: u32, file_offset: usize, file_size: usize) -> Vec<(usize, usize)> {
    const NO_DATA: u32 = 8;
    const ALLOCATED: u32 = 2;
    const THREAD_LOCAL: u32 = 0x400;
    let mut ranges: Vec<(usize, usize)> = sections
        .iter()
        .filter(|section| section.kind == NO_DATA && section.flags & (ALLOCATED | THREAD_LOCAL) == ALLOCATED)
        .filter_map(|section| {
            let from = section.address.checked_sub(run)? as usize;
            let inside = from < file_size && section.offset as usize == file_offset + from;
            inside.then(|| (from, file_size.min(from.saturating_add(section.size as usize))))
        })
        .collect();
    ranges.sort_unstable();
    ranges
}

fn push_part(segments: &mut Vec<Segment>, load: u32, run: u32, data: &[u8], from: usize, to: usize) {
    if from < to {
        let offset = from as u32;
        segments.push(Segment {
            load: load.wrapping_add(offset),
            run: run.wrapping_add(offset),
            bytes: data[from..to].to_vec(),
            family: None,
        });
    }
}

/// Decodes a little-endian 32-bit ELF image (System V ABI, ELF specification).
pub fn elf(bytes: &[u8]) -> Result<Image, ImageError> {
    if take(bytes, 0, 4)? != b"\x7fELF" {
        return Err(ImageError::BadMagic);
    }
    if take(bytes, 4, 3)? != [1, 1, 1] {
        return Err(ImageError::Unsupported);
    }
    let machine = u16_at(bytes, 18)?;
    let entry = u32_at(bytes, 24)?;
    let program_offset = u32_at(bytes, 28)? as usize;
    let section_offset = u32_at(bytes, 32)? as usize;
    let program_size = u16_at(bytes, 42)? as usize;
    let program_count = u16_at(bytes, 44)? as usize;
    let section_size = u16_at(bytes, 46)? as usize;
    let section_count = u16_at(bytes, 48)? as usize;
    let name_section = u16_at(bytes, 50)? as usize;
    if program_size < 32 || (section_count != 0 && section_size < 40) {
        return Err(ImageError::Invalid("ELF header entry size"));
    }

    let mut sections = Vec::new();
    for index in 0..section_count {
        let at = section_offset
            .checked_add(index.checked_mul(section_size).ok_or(ImageError::Truncated)?)
            .ok_or(ImageError::Truncated)?;
        sections.push(Section {
            name: u32_at(bytes, at)?,
            kind: u32_at(bytes, at + 4)?,
            flags: u32_at(bytes, at + 8)?,
            address: u32_at(bytes, at + 12)?,
            offset: u32_at(bytes, at + 16)?,
            size: u32_at(bytes, at + 20)?,
            link: u32_at(bytes, at + 24)?,
            entry_size: u32_at(bytes, at + 36)?,
        });
    }

    let mut segments = Vec::new();
    for index in 0..program_count {
        let at = program_offset
            .checked_add(index.checked_mul(program_size).ok_or(ImageError::Truncated)?)
            .ok_or(ImageError::Truncated)?;
        if u32_at(bytes, at)? != 1 {
            continue;
        }
        let file_offset = u32_at(bytes, at + 4)? as usize;
        let run = u32_at(bytes, at + 8)?;
        let load_address = u32_at(bytes, at + 12)?;
        let file_size = u32_at(bytes, at + 16)? as usize;
        let memory_size = u32_at(bytes, at + 20)? as usize;
        if file_size > memory_size {
            return Err(ImageError::Invalid("ELF segment size"));
        }
        if file_size == 0 {
            continue;
        }
        let data = take(bytes, file_offset, file_size)?;
        let mut start = 0;
        for (from, to) in empty_ranges(&sections, run, file_offset, file_size) {
            push_part(&mut segments, load_address, run, data, start, from);
            start = start.max(to);
        }
        push_part(&mut segments, load_address, run, data, start, file_size);
    }
    let section_bytes = |section: Section| take(bytes, section.offset as usize, section.size as usize);
    let names = if name_section < sections.len() {
        section_bytes(sections[name_section])?
    } else {
        &[]
    };
    let mut debug_strings = &[][..];
    let mut debug_line_strings = &[][..];
    for &section in &sections {
        if section.kind == 1 {
            match string_at(names, section.name as usize)?.as_str() {
                ".debug_str" => debug_strings = section_bytes(section)?,
                ".debug_line_str" => debug_line_strings = section_bytes(section)?,
                _ => {}
            }
        }
    }
    let mut symbols = Vec::new();
    let mut lines = Vec::new();
    for &section in &sections {
        if section.kind == 2 {
            let strings = section_bytes(
                *sections
                    .get(section.link as usize)
                    .ok_or(ImageError::Invalid("ELF string link"))?,
            )?;
            if section.entry_size < 16 {
                return Err(ImageError::Invalid("ELF symbol size"));
            }
            let table = section_bytes(section)?;
            for at in (0..table.len()).step_by(section.entry_size as usize) {
                if at + 16 > table.len() {
                    break;
                }
                let name = u32_at(table, at)? as usize;
                if name == 0 {
                    continue;
                }
                let name = string_at(strings, name)?;
                if name.starts_with('$') {
                    continue;
                }
                let mut address = u32_at(table, at + 4)?;
                if machine == 40 && table[at + 12] & 0x0f == 2 {
                    address &= !1;
                }
                symbols.push(Symbol {
                    name,
                    address,
                    size: u32_at(table, at + 8)?,
                });
            }
        } else if section.kind == 1 && string_at(names, section.name as usize)? == ".debug_line" {
            lines.extend(dwarf::parse(
                section_bytes(section)?,
                debug_strings,
                debug_line_strings,
            )?);
        }
    }
    symbols.sort_by_key(|symbol| (symbol.address, std::cmp::Reverse(symbol.size)));
    lines.sort_by_key(|line| (line.address, std::cmp::Reverse(line.end)));
    Ok(Image {
        entry: Some(entry),
        segments,
        symbols,
        lines,
        families: Vec::new(),
    })
}

/// Decodes UF2 blocks (Microsoft UF2 specification, 512-byte block layout).
pub fn uf2(bytes: &[u8]) -> Result<Image, ImageError> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(512) {
        return Err(ImageError::Invalid("UF2 block count"));
    }
    let mut groups: BTreeMap<u32, (u32, BTreeMap<u32, Option<Segment>>)> = BTreeMap::new();
    let mut families = BTreeSet::new();
    for block in bytes.as_chunks::<512>().0 {
        if u32_at(block, 0)? != 0x0a32_4655 || u32_at(block, 4)? != 0x9e5d_5157 || u32_at(block, 508)? != 0x0ab1_6f30 {
            return Err(ImageError::BadMagic);
        }
        let flags = u32_at(block, 8)?;
        let address = u32_at(block, 12)?;
        let payload_size = u32_at(block, 16)? as usize;
        let number = u32_at(block, 20)?;
        let count = u32_at(block, 24)?;
        let family = if flags & 0x2000 != 0 { u32_at(block, 28)? } else { 0 };
        if payload_size > 476 || number >= count {
            return Err(ImageError::Invalid("UF2 block header"));
        }
        let absolute = family == 0xe48b_ff57
            && count == 2
            && number == 0
            && payload_size == 256
            && flags & !0x8000 == 0x2000
            && block[32..288].iter().all(|byte| *byte == 0xef)
            && (flags & 0x8000 == 0 || u32_at(block, 288)? == 0x9957_e304);
        if absolute {
            continue;
        }
        if flags & 0x2000 != 0 {
            families.insert(family);
        }
        let (expected, blocks) = groups.entry(family).or_insert_with(|| (count, BTreeMap::new()));
        if *expected != count {
            return Err(ImageError::Invalid("UF2 family block count"));
        }
        let family = (flags & 0x2000 != 0).then_some(family);
        let segment = (flags & 1 == 0).then(|| Segment {
            load: address,
            run: address,
            bytes: block[32..32 + payload_size].to_vec(),
            family,
        });
        if blocks.insert(number, segment).is_some() {
            return Err(ImageError::Invalid("UF2 duplicate block"));
        }
    }
    let mut segments = Vec::new();
    for (expected, blocks) in groups.into_values() {
        if expected as usize != blocks.len() {
            return Err(ImageError::Invalid("UF2 missing block"));
        }
        segments.extend(blocks.into_values().flatten());
    }
    Ok(Image {
        entry: None,
        segments,
        symbols: Vec::new(),
        lines: Vec::new(),
        families: families.into_iter().collect(),
    })
}
