//! Program files: what form they have, which chips they are for, and where they belong.
//!
//! Opening a project takes a program as it is and leaves the chip to find out. Replacing the
//! program of a board that runs asks first, so that a file that is not one leaves the old one.

use serde_json::Value;
use silicon::elf::{self, Image, Segment};

/// One program, given as one file or as the files of a build of several parts.
pub struct Program {
    pub image: Image,
    /// `elf`, `uf2`, `bin`, `hex` or `esp-parts`.
    pub format: &'static str,
    /// The files that are in the image.
    pub names: Vec<String>,
}

/// The file that ESP-IDF writes beside the parts of a build.
const PARTS: &str = "flasher_args.json";

fn base(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(four.try_into().ok()?))
}

/// Where the first byte of a plain image belongs: the RP2040 sees its flash at 0x10000000
/// (datasheet 2.2), the STM32 at 0x08000000 (RM0008 3.3); the ESP32 programs count from the
/// start of the flash chip.
pub fn flash_start(chip: &str, bytes: &[u8]) -> u32 {
    match chip {
        "pico" | "rp2040" => 0x1000_0000,
        name if name.starts_with("stm32") => 0x0800_0000,
        "samd21" => behind_boot_loader(bytes),
        _ => 0,
    }
}

/// Boards with a SAMD21 have a boot loader in the first 8 KiB, and programs begin behind it. The
/// vector table says where a program was linked for: none of its handlers is below its start.
fn behind_boot_loader(bytes: &[u8]) -> u32 {
    const BOOT_LOADER: u32 = 0x2000;
    let words = bytes.as_chunks::<4>().0.iter().take(16 + 28).skip(1);
    let handlers = words.map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]));
    let lowest = handlers.filter(|handler| *handler != 0).min();
    if lowest.is_some_and(|lowest| lowest >= BOOT_LOADER) {
        BOOT_LOADER
    } else {
        0
    }
}

/// Intel HEX: lines of `:`, length, address, kind, data and a checksum that makes the sum of
/// the bytes zero. Kinds 2 and 4 move what follows; 3 and 5 name a start and are left out.
fn hex(bytes: &[u8]) -> Result<Image, elf::ImageError> {
    use elf::ImageError::{BadMagic, Invalid, Truncated};
    let mut segments: Vec<Segment> = Vec::new();
    let mut base = 0u32;
    let text = std::str::from_utf8(bytes).map_err(|_| BadMagic)?;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let digits = line.strip_prefix(':').ok_or(BadMagic)?.as_bytes();
        let nibble = |digit: u8| (digit as char).to_digit(16).ok_or(Invalid("HEX digit"));
        let record = digits
            .chunks(2)
            .map(|two| match two {
                &[high, low] => Ok((nibble(high)? * 16 + nibble(low)?) as u8),
                _ => Err(Truncated),
            })
            .collect::<Result<Vec<u8>, _>>()?;
        if record.len() < 5 || record.len() != record[0] as usize + 5 {
            return Err(Truncated);
        }
        if record.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
            return Err(Invalid("HEX checksum"));
        }
        let data = &record[4..record.len() - 1];
        let shifted = || match data {
            &[high, low] => Ok(u16::from_be_bytes([high, low]) as u32),
            _ => Err(Invalid("HEX address")),
        };
        match record[3] {
            0 => {
                let at = base.wrapping_add(u16::from_be_bytes([record[1], record[2]]) as u32);
                match segments.last_mut() {
                    Some(last) if last.load.wrapping_add(last.bytes.len() as u32) == at => {
                        last.bytes.extend_from_slice(data);
                        continue;
                    }
                    _ => {}
                }
                segments.push(Segment {
                    load: at,
                    run: at,
                    bytes: data.to_vec(),
                    family: None,
                });
            }
            1 => {
                return Ok(Image {
                    segments,
                    ..Image::default()
                });
            }
            2 => base = shifted()? << 4,
            4 => base = shifted()? << 16,
            3 | 5 => {}
            _ => return Err(Invalid("HEX record kind")),
        }
    }
    // Without its last line the file is cut off.
    Err(Truncated)
}

/// The content decides, not the name of the file. `start`: where a plain image belongs.
pub fn image(name: &str, bytes: &[u8], start: u32) -> Result<Image, String> {
    let image = if bytes.starts_with(b"\x7fELF") {
        elf::elf(bytes)
    } else if bytes.starts_with(b"UF2\n") {
        elf::uf2(bytes)
    } else if bytes.is_empty() {
        return Err(format!("{name} is empty"));
    } else if bytes.starts_with(b":") {
        hex(bytes)
    } else {
        Ok(elf::raw(bytes, start))
    };
    image.map_err(|error| format!("{name}: {error:?}"))
}

/// Reads a program that is to replace the one of a chip of this kind, `chip` as in the part
/// rules. `files` are one program, or `flasher_args.json` of an ESP build with its parts.
pub fn read(chip: &str, files: &[(String, Vec<u8>)]) -> Result<Program, String> {
    if let Some((_, list)) = files.iter().find(|file| base(&file.0) == PARTS) {
        return parts(chip, list, files);
    }
    let [(name, bytes)] = files else {
        return Err("give one program file, or flasher_args.json with the files that it lists".into());
    };
    let name = base(name);
    let ending = name
        .rsplit_once('.')
        .map_or("", |(_, ending)| ending)
        .to_ascii_lowercase();
    if matches!(
        ending.as_str(),
        "ino" | "c" | "cpp" | "cc" | "h" | "hpp" | "s" | "py" | "rs" | "go" | "zig"
    ) {
        return Err(format!(
            "{name} is source code; compile it and give the .bin, .elf, .uf2 or .hex file"
        ));
    }
    let format = if bytes.starts_with(b"\x7fELF") {
        "elf"
    } else if bytes.starts_with(b"UF2\n") {
        "uf2"
    } else if ending == "bin" {
        "bin"
    } else if ending == "hex" && chip == "atmega328p" {
        "hex"
    } else {
        return Err(format!("{name} is no program: give a .bin, .elf, .uf2 or .hex file"));
    };
    let image = image(name, bytes, flash_start(chip, bytes))?;
    if image.segments.iter().all(|segment| segment.bytes.is_empty()) {
        return Err(format!("{name} holds nothing to load"));
    }
    match format {
        "elf" => check_elf(chip, name, bytes, &image)?,
        "uf2" => check_uf2(chip, name, &image)?,
        "hex" => {}
        _ => check_bin(chip, name, bytes)?,
    }
    Ok(Program {
        image,
        format,
        names: vec![name.into()],
    })
}

fn other(name: &str, chip: &str, what: &str) -> String {
    format!("{name} is a program for {what}, not for the {chip}")
}

fn check_elf(chip: &str, name: &str, bytes: &[u8], image: &Image) -> Result<(), String> {
    // ELF specification: e_machine at byte 18.
    let machine = bytes.get(18..20).map_or(0, |two| u16::from_le_bytes([two[0], two[1]]));
    let wanted = match chip {
        "esp32c3" | "esp32c6" => 243,
        "esp32" | "esp32s3" => 94,
        "atmega328p" => 83,
        _ => 40,
    };
    if machine != wanted {
        let what = match machine {
            40 => "an ARM controller",
            83 => "an AVR controller",
            94 => "an Xtensa controller (ESP32, ESP32-S3)",
            243 => "a RISC-V controller",
            _ => "another processor",
        };
        return Err(other(name, chip, what));
    }
    let loaded = || image.segments.iter().filter(|segment| !segment.bytes.is_empty());
    let any = |from: u32, to: u32| loaded().any(|segment| (from..to).contains(&segment.load));
    // Addresses that only one of the two chips of a family has: their technical reference
    // manuals, system and memory.
    let wrong = match chip {
        "esp32c3" if any(0x4080_0000, 0x4090_0000) => Some("an ESP32-C6"),
        "esp32c6" if any(0x3c00_0000, 0x4000_0000) || any(0x4037_0000, 0x403e_0000) => Some("an ESP32-C3"),
        "esp32" if any(0x4200_0000, 0x4400_0000) => Some("an ESP32-S3"),
        "esp32s3" if any(0x400d_0000, 0x4037_0000) => Some("an ESP32"),
        _ => None,
    };
    if let Some(what) = wrong {
        return Err(other(name, chip, what));
    }
    if wanted == 40 {
        let lowest = loaded()
            .filter(|segment| segment.load < 0x2000_0000)
            .min_by_key(|segment| segment.load);
        // A program that only runs from RAM has its table there.
        if let Some(first) = lowest {
            check_vectors(chip, name, &first.bytes, first.load)?;
        }
    }
    Ok(())
}

/// Family numbers of the UF2 format, github.com/microsoft/uf2, utils/uf2families.json.
fn check_uf2(chip: &str, name: &str, image: &Image) -> Result<(), String> {
    let wanted = match chip {
        "pico" | "rp2040" => 0xe48b_ff56,
        "samd21" => 0x68ed_2b88,
        "stm32f103" => 0x5ee2_1072,
        name if name.starts_with("stm32f4") => 0x5775_5a57,
        _ => {
            return Err(format!(
                "{name} is a UF2 file, which the {chip} does not take: give the .bin or .elf file"
            ));
        }
    };
    if !image.families.is_empty() && !image.families.contains(&wanted) {
        return Err(other(name, chip, "another controller (UF2 family)"));
    }
    Ok(())
}

/// Chip numbers in the header of an ESP image: esptool, "Firmware Image Format".
fn esp_id(chip: &str) -> Option<u16> {
    match chip {
        "esp32" => Some(0),
        "esp32c3" => Some(5),
        "esp32s3" => Some(9),
        "esp32c6" => Some(13),
        _ => None,
    }
}

fn esp_name(id: u16) -> &'static str {
    match id {
        0 => "an ESP32",
        2 => "an ESP32-S2",
        5 => "an ESP32-C3",
        9 => "an ESP32-S3",
        13 => "an ESP32-C6",
        _ => "another ESP32 chip",
    }
}

/// An ESP image that begins at `at`: its chip, and all of its segments inside the file.
fn check_esp_image(chip: &str, name: &str, bytes: &[u8], at: usize) -> Result<(), String> {
    let broken = || format!("{name} is cut off or damaged: the image at {at:#x} does not fit the file");
    let header = bytes.get(at..at + 24).ok_or_else(broken)?;
    let id = u16::from_le_bytes([header[12], header[13]]);
    if Some(id) != esp_id(chip) {
        return Err(other(name, chip, esp_name(id)));
    }
    let mut next = at + 24;
    for _ in 0..header[1] {
        let length = word(bytes, next + 4).ok_or_else(broken)? as usize;
        next = next
            .checked_add(8)
            .and_then(|next| next.checked_add(length))
            .ok_or_else(broken)?;
        if next > bytes.len() {
            return Err(broken());
        }
    }
    Ok(())
}

fn check_bin(chip: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
    if chip == "atmega328p" {
        // No header to look at: it has to fit and to begin with an instruction.
        return if bytes.len() <= 0x8000 && !bytes.starts_with(&[0xff, 0xff]) {
            Ok(())
        } else {
            Err(format!(
                "{name} is no program for the {chip}: too large or empty at the start"
            ))
        };
    }
    if esp_id(chip).is_none() {
        // The RP2040 has its second stage in front of the table: datasheet 2.8.1.3.
        let skip = if matches!(chip, "pico" | "rp2040") { 0x100 } else { 0 };
        let table = bytes.get(skip..).unwrap_or_default();
        let start = flash_start(chip, bytes) + skip as u32;
        return check_vectors(chip, name, table, start);
    }
    // The bootloader of the ESP32 is at 0x1000 in a whole flash, the others' at 0.
    let at = match bytes.first() {
        Some(0xe9) => 0,
        // Empty up to there: also the sign of an ESP32's flash given to another chip.
        _ if bytes.get(0x1000) == Some(&0xe9) && bytes[..0x1000].iter().all(|&byte| byte == 0xff) => 0x1000,
        _ => return Err(format!("{name} is no program for the {chip}: no ESP image header")),
    };
    check_esp_image(chip, name, bytes, at)?;
    // A whole flash has a partition table at 0x8000 and the program behind it.
    if bytes.get(0x8000..0x8002) == Some(&[0xaa, 0x50]) {
        let entries = bytes[0x8000..].as_chunks::<32>().0.iter().take(95);
        for entry in entries.take_while(|entry| entry[..2] == [0xaa, 0x50]) {
            let from = word(entry, 4).unwrap_or(0) as usize;
            if entry[2] == 0 && bytes.get(from) == Some(&0xe9) {
                check_esp_image(chip, name, bytes, from)?;
            }
        }
    }
    Ok(())
}

/// The first two words of an ARM program: the stack in RAM and the reset handler in flash.
fn check_vectors(chip: &str, name: &str, table: &[u8], start: u32) -> Result<(), String> {
    let (ram, flash) = match chip {
        "pico" | "rp2040" => (0x2000_0000..=0x2004_2000, 0x1000_0000..0x1100_0000),
        "samd21" => (0x2000_0000..=0x2000_8000, 0..0x4_0000),
        "stm32f103" => (0x2000_0000..=0x2000_5000, 0x0800_0000..0x0810_0000),
        _ => (0x2000_0000..=0x2002_0000, 0x0800_0000..0x0810_0000),
    };
    let ccm = 0x1000_0000..=0x1001_0000;
    let stack = word(table, 0);
    let entry = word(table, 4);
    let fits = stack
        .is_some_and(|stack| ram.contains(&stack) || matches!(chip, "stm32f405" | "stm32f407") && ccm.contains(&stack))
        && entry.is_some_and(|entry| {
            // An STM32 program may be linked for address 0, where the flash shows as well.
            flash.contains(&entry) || chip.starts_with("stm32") && entry < 0x10_0000
        })
        && entry.is_some_and(|entry| entry & 1 == 1);
    if fits {
        Ok(())
    } else {
        Err(format!(
            "{name} is no program for the {chip}: no vector table for it at {start:#010x}"
        ))
    }
}

/// An ESP build of several parts, each written where `flasher_args.json` says.
fn parts(chip: &str, list: &[u8], files: &[(String, Vec<u8>)]) -> Result<Program, String> {
    let list: Value = serde_json::from_slice(list).map_err(|error| format!("{PARTS}: {error}"))?;
    if esp_id(chip).is_none() {
        return Err(format!("{PARTS} is of an ESP build, not of a program for the {chip}"));
    }
    if let Some(made_for) = list["extra_esptool_args"]["chip"].as_str()
        && made_for != chip
    {
        return Err(format!("{PARTS} is of a build for the {made_for}, not for the {chip}"));
    }
    let flash_files = list["flash_files"]
        .as_object()
        .filter(|flash_files| !flash_files.is_empty())
        .ok_or_else(|| format!("{PARTS} lists no flash_files"))?;
    let mut segments = Vec::new();
    let mut names = Vec::new();
    for (at, file) in flash_files {
        let offset =
            u32::from_str_radix(at.trim_start_matches("0x"), 16).map_err(|_| format!("{PARTS}: {at} is no address"))?;
        let wanted = file.as_str().ok_or_else(|| format!("{PARTS}: {at} has no file name"))?;
        // By the path of the build folder, or else by the name alone.
        let under = format!("/{wanted}");
        let found = files
            .iter()
            .find(|file| file.0 == wanted || file.0.ends_with(&under))
            .or_else(|| files.iter().find(|file| base(&file.0) == base(wanted)));
        let Some((name, bytes)) = found else {
            return Err(format!("{PARTS} lists {wanted}: add that file too"));
        };
        if bytes.is_empty() {
            return Err(format!("{} is empty", base(name)));
        }
        if bytes[0] == 0xe9 {
            check_esp_image(chip, base(name), bytes, 0)?;
        }
        names.push(base(name).to_string());
        segments.push(Segment {
            load: offset,
            run: offset,
            bytes: bytes.clone(),
            family: None,
        });
    }
    segments.sort_by_key(|segment| segment.load);
    if segments
        .windows(2)
        .any(|pair| pair[0].load as usize + pair[0].bytes.len() > pair[1].load as usize)
    {
        return Err(format!("{PARTS}: two of its parts overlap"));
    }
    Ok(Program {
        image: Image {
            segments,
            ..Image::default()
        },
        format: "esp-parts",
        names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_hex_is_read_for_the_atmega328p() {
        let text = b":0400000001020304F2\r\n:020004000506EF\r\n:020000040001F9\r\n:01001000AA45\r\n:00000001FF\r\n";
        let program = read("atmega328p", &[("a.hex".into(), text.to_vec())]).unwrap();
        assert_eq!(program.format, "hex");
        let parts: Vec<_> = program
            .image
            .segments
            .iter()
            .map(|s| (s.load, s.bytes.clone()))
            .collect();
        assert_eq!(parts, [(0, vec![1, 2, 3, 4, 5, 6]), (0x1_0010, vec![0xaa])]);
        for broken in [
            &b":0400000001020304F3\n:00000001FF\n"[..],
            b":0400000001020304F2\n",
            b":04000000",
        ] {
            assert!(read("atmega328p", &[("a.hex".into(), broken.to_vec())]).is_err());
        }
        assert!(read("samd21", &[("a.hex".into(), text.to_vec())]).is_err());
    }
}
