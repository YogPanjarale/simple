//! Turning a build result into flash contents.
//!
//! A raw image (merged binary) is used as it is. An ELF file is converted the
//! way `esptool elf2image` does and placed behind a stock second-stage
//! bootloader and partition table.

use crate::flash::Flash;
use crate::sha::sha256;
use crate::soc::FLASH_AT;
use crate::sys::Model;
use silicon::elf::Image;
use silicon::mem::Mem;

pub const APP_AT: u32 = 0x1_0000;
/// Pages of the flash window that the chips can have. The C3 has the largest only.
const PAGES: [u32; 4] = [0x1_0000, 0x8000, 0x4000, 0x2000];
/// Start of the description of an application (`ESP_APP_DESC_MAGIC_WORD`).
const DESCRIPTION: [u8; 4] = [0x32, 0x54, 0xcd, 0xab];

/// Whether these bytes are an application: the header, and the magic word of its description.
pub fn is_application(bytes: &[u8]) -> bool {
    bytes.len() > 0x24 && bytes[0] == 0xe9 && bytes[0x20..0x24] == DESCRIPTION
}

/// Puts an ELF file, an application image, or an image of the whole flash from address 0 into the
/// flash chip. `boot`: the second-stage bootloader for a program that comes without one.
pub fn install(image: &Image, model: Model, boot: &[u8], flash: &mut Flash, mem: &mut Mem) -> Result<(), String> {
    let size = flash.size;
    let too_large = |bytes: usize| format!("the program needs {bytes} bytes of flash, the chip has {size}");
    let raw = match &image.segments[..] {
        [only] if only.load < size && image.symbols.is_empty() => Some(only),
        _ => None,
    };
    let app = match raw {
        Some(raw) if raw.load != 0 || !is_application(&raw.bytes) => {
            if raw.load as usize + raw.bytes.len() > size as usize {
                return Err(too_large(raw.load as usize + raw.bytes.len()));
            }
            flash.erase_all(mem);
            mem.load(FLASH_AT + raw.load, &raw.bytes).expect("the size was checked");
            return Ok(());
        }
        Some(raw) => raw.bytes.clone(),
        None => from_elf(image, model, size >> 20)?,
    };
    if app.len() + APP_AT as usize > size as usize {
        return Err(too_large(app.len() + APP_AT as usize));
    }
    flash.erase_all(mem);
    let mut program = |at: u32, bytes: &[u8]| mem.load(FLASH_AT + at, bytes).expect("the size was checked");
    // Where the mask ROM looks for the bootloader.
    let boot_at = if model == Model::Esp32 { 0x1000 } else { 0 };
    program(boot_at, &bootloader(boot, size >> 20));
    program(0x8000, &partitions(size));
    program(APP_AT, &app);
    Ok(())
}

/// ESP application image from the loadable segments of an ELF file.
pub fn from_elf(fw: &Image, model: Model, flash_mb: u32) -> Result<Vec<u8>, String> {
    let mapped = |a: u32| match model {
        Model::C3 => (0x4200_0000..0x4300_0000).contains(&a) || (0x3c00_0000..0x3c80_0000).contains(&a),
        Model::C6 => (0x4200_0000..0x4300_0000).contains(&a),
        Model::S3 => (0x4200_0000..0x4400_0000).contains(&a) || (0x3c00_0000..0x3e00_0000).contains(&a),
        Model::Esp32 => (0x400d_0000..0x4040_0000).contains(&a) || (0x3f40_0000..0x3f80_0000).contains(&a),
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
    let (mut flash, ram): (Vec<_>, Vec<_>) = segs.into_iter().partition(|s| mapped(s.0));
    // The bootloader looks for the description at the start of the first segment.
    flash.sort_by_key(|s| !s.1.starts_with(&DESCRIPTION));
    // It follows two headers of 32 bytes together, so its address tells the size of the pages.
    let fits = |page: &u32| flash.first().is_some_and(|s| s.0 % page == 0x20);
    let page = PAGES.into_iter().find(fits).unwrap_or(PAGES[0]);
    let mut img = vec![0xe9, 0, 2, (flash_mb.trailing_zeros() as u8) << 4 | 0xf];
    img.extend(fw.entry.ok_or("the program has no start address")?.to_le_bytes());
    img.extend([0xee, 0, 0, 0]);
    img.extend(match model {
        Model::C3 => [5u8, 0],
        Model::C6 => [13, 0],
        Model::S3 => [9, 0],
        Model::Esp32 => [0, 0],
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
            let gap = (a % page + page - (img.len() as u32 + 8) % page) % page;
            if gap == 0 {
                break;
            }
            // Room for the filler's own header, or a page more.
            let room = if gap >= 8 { gap - 8 } else { gap + page - 8 };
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
