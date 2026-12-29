//! Chips, their programs and the first commands of a project.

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
        _ => return Ok(None),
    }))
}

/// The settings of the project: the JSON file that names the board.
fn settings(files: &[(String, Vec<u8>)]) -> Value {
    files
        .iter()
        .filter(|file| file.0.ends_with(".json"))
        .filter_map(|file| serde_json::from_slice::<Value>(&file.1).ok())
        .find(|value| value["board"].is_string())
        .unwrap_or_default()
}

/// Loads `"firmware": {"U1": "program.elf"}` and gives the commands in `"start"`.
pub fn prepare(session: &mut Session, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let settings = settings(files);
    for (part, name) in settings["firmware"].as_object().into_iter().flatten() {
        let name = name
            .as_str()
            .ok_or("project file: firmware needs a file name")?;
        let (_, bytes) = files
            .iter()
            .find(|file| file.0 == name || file.0.ends_with(&format!("/{name}")))
            .ok_or_else(|| format!("project firmware {name} is missing"))?;
        let image = image(name, bytes, flash_start(session, part))?;
        session
            .board
            .load(part, &image)
            .map_err(|error| format!("{name}: {error}"))?;
    }
    for command in settings["start"].as_array().into_iter().flatten() {
        session.command(command)?;
    }
    Ok(())
}

/// Where the first byte of a plain image belongs: the RP2040 sees its flash at 0x10000000
/// (datasheet 2.2), the ESP32 programs count from the start of the flash chip.
fn flash_start(session: &Session, part: &str) -> u32 {
    let spec = session
        .board
        .design
        .part(part)
        .and_then(|index| session.board.placed[index].spec.as_ref());
    match spec.map(|spec| spec.text("chip", "")) {
        Some("pico" | "rp2040") => 0x1000_0000,
        _ => 0,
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
