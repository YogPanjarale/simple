//! Chips, their programs and the first commands of a project.

use crate::python;
use board::Session;
use serde_json::Value;
use silicon::chip::Chip;
use silicon::elf::{self, Image};

/// The same chips as `board::chips`, but the boot ROM of the RP2040 comes from the user.
pub fn chip(name: &str, rom: &[u8]) -> Result<Option<Box<dyn Chip>>, String> {
    let parts = esp::Parts::default();
    Ok(Some(match name {
        "rp2040" | "pico" if rom.is_empty() => {
            return Err("this project needs the RP2040 boot ROM file from your computer; it is not included".into());
        }
        "rp2040" | "pico" => Box::new(
            rp2::Rp2040::new(rom, rp2::Parts::PICO)
                .map_err(|error| format!("RP2040 boot ROM: {error}"))?,
        ),
        "esp32" => Box::new(esp::Esp32::new(3, parts)?),
        "esp32s3" => Box::new(esp::Esp32S3::new(parts)?),
        "esp32c3" => Box::new(esp::Esp::new(esp::Model::C3, parts)?),
        "esp32c6" => Box::new(esp::Esp::new(esp::Model::C6, parts)?),
        "samd21" => Box::new(samd::Samd21::new()),
        "stm32f103" => Box::new(stm32::Stm32::new(&stm32::part::F103C8)),
        "stm32f411" => Box::new(stm32::Stm32::new(&stm32::part::F411CE)),
        "stm32f405" => Box::new(stm32::Stm32::new(&stm32::part::F405RG)),
        "stm32f407" => Box::new(stm32::Stm32::new(&stm32::part::F407VG)),
        _ => return Ok(None),
    }))
}

/// The settings of the project: the JSON file that names the board.
fn settings(files: &[(String, Vec<u8>)]) -> Value {
    files
        .iter()
        .filter(|file| file.0.ends_with(".json"))
        .filter_map(|file| serde_json::from_slice::<Value>(&file.1).ok())
        .find(|value| value["board"].is_string() || value["boards"].is_object())
        .unwrap_or_default()
}

/// Takes the Python files out, under their names on the chip: from the folder of `main.py`, or
/// a single file as `main.py`. Files for the computer beside a compiled program are left alone.
pub fn python(files: &mut Vec<(String, Vec<u8>)>) -> Vec<(String, Vec<u8>)> {
    let is_python = |name: &str| name.to_lowercase().ends_with(".py");
    let names: Vec<_> = files
        .iter()
        .map(|file| file.0.clone())
        .filter(|name| is_python(name))
        .collect();
    let main = names
        .iter()
        .find(|name| name.rsplit('/').next() == Some("main.py"));
    let main = main.or(match &names[..] {
        [only] => Some(only),
        _ => None,
    });
    let Some(main) = main else { return Vec::new() };
    let ends = |name: &str| {
        [".bin", ".elf", ".uf2"]
            .iter()
            .any(|end| name.to_lowercase().ends_with(end))
    };
    let mut programs = files.iter().filter(|file| ends(&file.0));
    if programs.any(|file| !python::is_micropython(&file.1)) {
        return Vec::new();
    }
    let folder = main[..main.len() - main.rsplit('/').next().unwrap_or(main).len()].to_string();
    let taken = files.extract_if(.., |file| is_python(&file.0));
    taken
        .filter_map(|(name, bytes)| {
            let inside = name.strip_prefix(&folder)?.to_string();
            Some((
                if name == *main {
                    "main.py".into()
                } else {
                    inside
                },
                bytes,
            ))
        })
        .collect()
}

/// Loads `"firmware": {"U1": "program.elf"}` and gives the commands in `"start"`. Answers the
/// chip that has MicroPython on it.
pub fn prepare(
    session: &mut Session,
    files: &[(String, Vec<u8>)],
) -> Result<Option<String>, String> {
    let settings = settings(files);
    let mut snake = None;
    for (part, name) in settings["firmware"].as_object().into_iter().flatten() {
        let name = name
            .as_str()
            .ok_or("project file: firmware needs a file name")?;
        let (_, bytes) = files
            .iter()
            .find(|file| file.0 == name || file.0.ends_with(&format!("/{name}")))
            .ok_or_else(|| format!("project firmware {name} is missing"))?;
        if python::is_micropython(bytes) {
            snake = Some(part.clone());
        }
        let image = image(name, bytes, flash_start(session, part, bytes))?;
        session
            .board
            .load(part, &image)
            .map_err(|error| format!("{name}: {error}"))?;
    }
    for command in settings["start"].as_array().into_iter().flatten() {
        session.command(command)?;
    }
    Ok(snake)
}

/// Where the first byte of a plain image belongs: the RP2040 sees its flash at 0x10000000
/// (datasheet 2.2), the STM32 at 0x08000000 (RM0008 3.3); the ESP32
/// programs count from the start of the flash chip.
fn flash_start(session: &Session, part: &str, bytes: &[u8]) -> u32 {
    let spec = session
        .board
        .design
        .part(part)
        .and_then(|index| session.board.placed[index].spec.as_ref());
    match spec.map(|spec| spec.text("chip", "")) {
        Some("pico" | "rp2040") => 0x1000_0000,
        Some(name) if name.starts_with("stm32") => 0x0800_0000,
        Some("samd21") => behind_boot_loader(bytes),
        _ => 0,
    }
}

/// Boards with a SAMD21 have a boot loader in the first 8 KiB, and programs begin behind it. The
/// vector table says where a program was linked for: none of its handlers is below its start.
fn behind_boot_loader(bytes: &[u8]) -> u32 {
    const BOOT_LOADER: u32 = 0x2000;
    let words = bytes.chunks_exact(4).take(16 + 28).skip(1);
    let handlers = words.map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]]));
    let lowest = handlers.filter(|handler| *handler != 0).min();
    if lowest.is_some_and(|lowest| lowest >= BOOT_LOADER) {
        BOOT_LOADER
    } else {
        0
    }
}

/// The content decides, not the name of the file.
fn image(name: &str, bytes: &[u8], start: u32) -> Result<Image, String> {
    let image = if bytes.starts_with(b"\x7fELF") {
        elf::elf(bytes)
    } else if bytes.starts_with(b"UF2\n") {
        elf::uf2(bytes)
    } else if bytes.is_empty() {
        return Err(format!("{name} is empty"));
    } else {
        Ok(elf::raw(bytes, start))
    };
    image.map_err(|error| format!("{name}: {error:?}"))
}
