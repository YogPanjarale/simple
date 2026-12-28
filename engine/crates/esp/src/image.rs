//! Turning a build result into flash contents.
//!
//! A raw image (merged binary) is used as it is. An ELF file is converted the
//! way `esptool elf2image` does and placed behind a stock second-stage
//! bootloader and partition table.

use crate::sha::sha256;
use crate::sys::Model;
use silicon::elf::Image;

pub const APP_AT: u32 = 0x1_0000;
const PAGE: u32 = 0x1_0000;

/// Whether these bytes are an application: the header, and the magic word of its description.
pub fn is_application(bytes: &[u8]) -> bool {
    bytes.len() > 0x24 && bytes[0] == 0xe9 && bytes[0x20..0x24] == [0x32, 0x54, 0xcd, 0xab]
}

/// ESP application image from the loadable segments of an ELF file.
pub fn from_elf(fw: &Image, model: Model, flash_mb: u32) -> Result<Vec<u8>, String> {
    let mapped = |a: u32| match model {
        Model::C3 => (0x4200_0000..0x4300_0000).contains(&a) || (0x3c00_0000..0x3c80_0000).contains(&a),
        Model::C6 => (0x4200_0000..0x4300_0000).contains(&a),
    };
    let mut segs: Vec<(u32, Vec<u8>)> = vec![];
    let mut all: Vec<_> = fw.segments.iter().filter(|s| !s.bytes.is_empty()).collect();
    all.sort_by_key(|s| s.load);
    for s in all {
        let mut d = s.bytes.clone();
        d.resize(d.len().next_multiple_of(4), 0);
        match segs.last_mut() {
            Some((a, v)) if *a + v.len() as u32 == s.load && !mapped(s.load) => v.extend(d),
            _ => segs.push((s.load, d)),
        }
    }
    let (flash, ram): (Vec<_>, Vec<_>) = segs.into_iter().partition(|s| mapped(s.0));
    let mut img = vec![0xe9, 0, 2, (flash_mb.trailing_zeros() as u8) << 4 | 0xf];
    img.extend(fw.entry.ok_or("the program has no start address")?.to_le_bytes());
    img.extend([0xee, 0, 0, 0]);
    img.extend(match model {
        Model::C3 => [5u8, 0],
        Model::C6 => [13, 0],
    });
    img.extend([0, 0, 0, 0x63, 0, 0, 0, 0, 0, 1]);
    let (mut count, mut sum) = (0u8, 0xefu8);
    let mut add = |img: &mut Vec<u8>, a: u32, d: &[u8]| {
        img.extend(a.to_le_bytes());
        img.extend((d.len() as u32).to_le_bytes());
        img.extend(d);
        sum = d.iter().fold(sum, |x, b| x ^ b);
        count += 1;
    };
    // A mapped segment has to sit at the same offset inside a page as its
    // address. RAM segments, split if needed, fill the gaps.
    let mut ram: std::collections::VecDeque<_> = ram.into();
    for (a, d) in flash {
        loop {
            let gap = (a % PAGE + PAGE - (img.len() as u32 + 8) % PAGE) % PAGE;
            if gap == 0 {
                break;
            }
            // Room for the filler's own header, or a page more.
            let room = if gap >= 8 { gap - 8 } else { gap + PAGE - 8 };
            match ram.pop_front() {
                Some((ra, mut rd)) => {
                    let rest = rd.split_off((room as usize).min(rd.len()));
                    if room == 0 {
                        ram.push_front((ra, rest));
                        add(&mut img, 0, &[]);
                    } else {
                        add(&mut img, ra, &rd);
                        if !rest.is_empty() {
                            ram.push_front((ra + room, rest));
                        }
                    }
                }
                None => add(&mut img, 0, &vec![0; room as usize]),
            }
        }
        add(&mut img, a, &d);
    }
    for (a, d) in ram {
        add(&mut img, a, &d);
    }
    if count > 16 {
        return Err(format!(
            "the program needs {count} image segments, the bootloader takes 16"
        ));
    }
    img[1] = count;
    img.resize((img.len() + 1).next_multiple_of(16) - 1, 0);
    img.push(sum);
    let hash = sha256(&img);
    img.extend(hash);
    Ok(img)
}

/// The stock bootloader, told how large the flash is, as `esptool` does while
/// it writes.
pub fn bootloader(stock: &[u8], flash_mb: u32) -> Vec<u8> {
    let mut b = stock[..stock.len() - 32].to_vec();
    b[3] = b[3] & 15 | (flash_mb.trailing_zeros() as u8) << 4;
    let hash = sha256(&b);
    b.extend(hash);
    b
}

/// Default "single factory app" table of ESP-IDF, with the factory partition
/// grown to the end of the flash so any program fits.
pub fn partitions(flash_len: u32) -> Vec<u8> {
    let mut t = vec![];
    for (kind, sub, at, len, name) in [
        (1u8, 2u8, 0x9000u32, 0x6000u32, "nvs"),
        (1, 1, 0xf000, 0x1000, "phy_init"),
        (0, 0, APP_AT, flash_len - APP_AT, "factory"),
    ] {
        t.extend([0xaa, 0x50, kind, sub]);
        t.extend(at.to_le_bytes());
        t.extend(len.to_le_bytes());
        let mut n = [0u8; 20];
        n[..name.len()].copy_from_slice(name.as_bytes());
        t.extend(n);
    }
    t.resize(0xc00, 0xff);
    t
}
