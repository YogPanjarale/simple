//! CoreMark checks its lists, matrices and state machine with CRCs of its own. It is compiled
//! with register windows, so that their overflow and underflow handlers run all the time.

mod common;

use common::Ram;
use silicon::core::{Bus, Processor, Stop};
use silicon::elf::elf;
use silicon::mem::Fault;
use xtensa::{Config, Cpu};

const CONSOLE: u32 = 0x1000_0000;
const END: u32 = CONSOLE + 4;
const CLOCK: u32 = CONSOLE + 8;

/// The board these programs are built for: a byte written to CONSOLE is printed, a word written
/// to END ends the run, CLOCK counts cycles.
struct Board {
    ram: Ram,
    console: String,
    ended: bool,
    clock: u32,
}

impl Bus for Board {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        match addr {
            CLOCK => Ok((self.clock, 0)),
            _ => self.ram.read(addr, size),
        }
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        match addr {
            CONSOLE => self.console.push(value as u8 as char),
            END => self.ended = true,
            _ => return self.ram.write(addr, size, value),
        }
        Ok(0)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        self.ram.fetch(addr)
    }
}

/// `cycles` and `instructions` are exactly those of the older engine: a guard against changing them
/// without knowing. They say nothing about the chip.
fn coremark(config: Config, name: &str, cycles: u64, instructions: u64) {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let image = elf(&std::fs::read(path).unwrap()).unwrap();
    let mut board = Board {
        ram: Ram::new(&[(0, 0x1_0000), (0x2000_0000, 0x4_0000)]),
        console: String::new(),
        ended: false,
        clock: 0,
    };
    for segment in &image.segments {
        board.ram.put(segment.load, &segment.bytes);
    }
    let mut cpu = Cpu::new(config, 0);
    cpu.reset(image.entry.unwrap());
    let start = std::time::Instant::now();
    while !board.ended {
        board.clock = cpu.cycles as u32;
        assert_eq!(cpu.step(&mut board), Stop::Ran, "after {}", board.console);
    }
    let speed = cpu.instructions as f64 / start.elapsed().as_secs_f64() / 1e6;
    println!(
        "{}\n{name}: {} instructions, {} cycles, {speed:.0} million instructions/s",
        board.console, cpu.instructions, cpu.cycles
    );
    // The CRCs for the seeds of a performance run, from core_main.c of CoreMark
    for line in [
        "seedcrc          : 0xe9f5",
        "crclist       : 0xe714",
        "crcmatrix     : 0x1fd7",
        "crcstate      : 0x8e3a",
    ] {
        assert!(board.console.contains(line), "{line} is missing");
    }
    assert!(!board.console.contains("ERROR! "), "{}", board.console);
    assert_eq!((cpu.cycles, cpu.instructions), (cycles, instructions));
}

#[test]
fn esp32() {
    coremark(Config::ESP32, "coremark-esp32.elf", 186_739_742, 112_642_091);
}

#[test]
fn esp32s3() {
    coremark(Config::ESP32S3, "coremark-esp32s3.elf", 165_620_772, 112_642_091);
}
