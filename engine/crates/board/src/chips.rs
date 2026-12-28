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
        "esp32c3" => Some(Box::new(esp::Esp::new(esp::Model::C3, esp::Parts::default()).ok()?)),
        _ => None,
    }
}
