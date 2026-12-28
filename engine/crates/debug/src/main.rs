//! Runs a program on a simulated chip and waits for GDB.
//!
//!     cargo run --release -p debug -- program.elf [--port 3333] [--rom rp2040-b2.elf]
//!     arm-none-eabi-gdb program.elf -ex "target remote :3333"

use rp2::{Parts, Rp2040};
use silicon::chip::Chip;
use std::net::TcpListener;

const ROM: &str = "crates/rp2/rom/rp2040-b2.elf";
const USAGE: &str = "gdb-server program.elf [--port 3333] [--rom rp2040-b2.elf]";

fn main() {
    if let Err(message) = run() {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let (mut program, mut port, mut rom) = (None, 3333, ROM.to_string());
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--port" => port = words.next().and_then(|port| port.parse().ok()).ok_or(USAGE)?,
            "--rom" => rom = words.next().ok_or(USAGE)?,
            _ if word.starts_with('-') || program.is_some() => return Err(USAGE.into()),
            _ => program = Some(word),
        }
    }
    let read = |path: &str| std::fs::read(path).map_err(|error| format!("{path}: {error}"));
    let program = read(&program.ok_or(USAGE)?)?;
    let image = silicon::elf::elf(&program).map_err(|error| format!("the program: {error:?}"))?;
    let rom = read(&rom).map_err(|error| format!("{error}\nscripts/rp2040-rom.sh fetches the boot ROM"))?;
    let mut chip = Rp2040::new(&rom, Parts::PICO)?;
    chip.load(&image)?;

    // Only programs on this computer can connect.
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|error| format!("port {port}: {error}"))?;
    let address = listener.local_addr().map_err(|error| error.to_string())?;
    println!("Waiting for GDB: target remote {address}");
    let mut now = 0;
    for stream in listener.incoming() {
        match stream.and_then(|stream| debug::serve(&mut chip, now, stream)) {
            Ok(time) => now = time,
            Err(error) => return Err(format!("the connection to GDB: {error}")),
        }
        println!("GDB has left; the chip stands still. Waiting for GDB again.");
    }
    Ok(())
}
