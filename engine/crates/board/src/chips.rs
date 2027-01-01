//! Microcontroller models available to board designs.

use silicon::chip::Chip;

/// Constructs a chip by the name used in the part rules. The RP2040 boot ROM
/// remains in its own crate and is read only when that chip is requested.
pub fn registry(name: &str) -> Option<Box<dyn Chip>> {
    match name {
        "rp2040" | "pico" => {
            let rom = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../rp2/rom/rp2040-b2.elf")).ok()?;
            Some(Box::new(rp2::Rp2040::new(&rom, rp2::Parts::PICO).ok()?))
        }
        "esp32" => Some(Box::new(esp::Esp32::new(3, esp::Parts::default()).ok()?)),
        "esp32s3" => Some(Box::new(esp::Esp32S3::new(esp::Parts::default()).ok()?)),
        "esp32c3" => Some(Box::new(esp::Esp::new(esp::Model::C3, esp::Parts::default()).ok()?)),
        "esp32c6" => Some(Box::new(esp::Esp::new(esp::Model::C6, esp::Parts::default()).ok()?)),
        "atmega328p" => Some(Box::new(avr::Atmega328p::new())),
        "samd21" => Some(Box::new(samd::Samd21::new())),
        "stm32f103" => Some(Box::new(stm32::Stm32::new(&stm32::part::F103C8))),
        "stm32f411" => Some(Box::new(stm32::Stm32::new(&stm32::part::F411CE))),
        "stm32f405" => Some(Box::new(stm32::Stm32::new(&stm32::part::F405RG))),
        "stm32f407" => Some(Box::new(stm32::Stm32::new(&stm32::part::F407VG))),
        _ => None,
    }
}
