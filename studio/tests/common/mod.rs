//! The projects as the page would hand them over.

use std::path::PathBuf;
use studio::Project;

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

// Not every test file opens one of these.
#[allow(dead_code)]
pub fn project(id: &str) -> Project {
    let directory = root().join("projects").join(id);
    let firmware = match id {
        "esp-serial" => "hello-c3.bin",
        "esp32-serial" => "hello-esp32.bin",
        "s3-serial" => "hello-s3.bin",
        "led-button" => "hello_gpio_irq.elf",
        "display" => "handheld.elf",
        _ => panic!("unknown test project"),
    };
    let files = ["board.txt", "project.json", firmware]
        .into_iter()
        .map(|name| {
            let path = directory.join(name);
            (
                format!("projects/{id}/{name}"),
                std::fs::read(path).unwrap(),
            )
        })
        .collect();
    let rom = (!id.ends_with("-serial"))
        .then(|| std::fs::read(root().join("../engine/crates/rp2/rom/rp2040-b2.elf")).unwrap());
    Project {
        id: id.into(),
        files,
        rom,
    }
}
