//! CoreMark checks its lists, matrices and state machine with CRCs of its own.

mod common;

use arm::{Config, Cpu};
use common::{fixture, Memory};
use silicon::core::{Bus, Processor, Stop};
use silicon::mem::Fault;

/// The board these programs are built for: a byte written to CONSOLE is printed, a word written to
/// END ends the run, CLOCK counts cycles.
struct Board {
    memory: Memory,
    console: String,
    ended: bool,
    clock: u32,
}

const CONSOLE: u32 = 0x1000_0000;
const END: u32 = CONSOLE + 4;
const CLOCK: u32 = CONSOLE + 8;

impl Bus for Board {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        if addr == CLOCK {
            Ok((self.clock, 0))
        } else {
            self.memory.read(addr, size)
        }
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        match addr {
            CONSOLE => self.console.push(value as u8 as char),
            END => self.ended = true,
            _ => return self.memory.write(addr, size, value),
        }
        Ok(0)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        self.memory.fetch(addr)
    }
}

fn coremark(config: Config, name: &str) {
    let mut board = Board {
        memory: Memory::new(),
        console: String::new(),
        ended: false,
        clock: 0,
    };
    board.memory.load_elf(&fixture(name));
    let mut cpu = Cpu::new(config);
    cpu.reset(&mut board, 0);
    let start = std::time::Instant::now();
    let mut steps = 0u64;
    while !board.ended {
        board.clock = cpu.cycles as u32;
        assert_eq!(cpu.step(&mut board), Stop::Ran);
        steps += 1;
    }
    let speed = steps as f64 / start.elapsed().as_secs_f64() / 1e6;
    println!(
        "{}\n{name}: {steps} instructions, {} cycles, {speed:.0} million instructions/s",
        board.console, cpu.cycles
    );
    // The CRCs for the seeds of a performance run, from core_main.c of CoreMark
    for line in [
        "crclist       : 0xe714",
        "crcmatrix     : 0x1fd7",
        "crcstate      : 0x8e3a",
    ] {
        assert!(board.console.contains(line), "{line} is missing");
    }
    // CoreMark also calls a run of less than 10 seconds an error.
    assert!(
        !board.console.contains("ERROR! list")
            && !board.console.contains("ERROR! matrix")
            && !board.console.contains("ERROR! state")
    );
}

#[test]
fn m0plus() {
    coremark(Config::cortex_m0plus(), "coremark-m0plus.elf");
}

#[test]
fn m3() {
    coremark(Config::cortex_m3(), "coremark-m3.elf");
}

#[test]
fn m4() {
    coremark(Config::cortex_m4f(), "coremark-m4.elf");
}
