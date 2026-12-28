//! A plain memory with an ELF file in it, and the semihosting calls the reference programs make.
#![allow(dead_code)] // every test program uses another part

use arm::{Config, Cpu};
use silicon::core::{Bus, Processor, Stop};
use silicon::elf::elf;
use silicon::mem::Fault;

pub const RAM: u32 = 0x2000_0000;
const SIZE: usize = 0x8_0000;

pub struct Memory {
    pub code: Vec<u8>,
    pub ram: Vec<u8>,
    /// Wait cycles of every access to the code memory.
    pub code_wait: u32,
    /// Every read and write as address and size.
    pub accesses: Vec<(u32, u32)>,
    pub log_accesses: bool,
    /// Interrupt lines that changed, and the address where any write clears them all.
    pub lines: Option<u128>,
    pub clear_at: Option<u32>,
    /// Accesses that are done before one is refused with `Retry`.
    pub retry_after: Option<u32>,
}

impl Memory {
    pub fn new() -> Memory {
        Memory {
            code: vec![0; SIZE],
            ram: vec![0; SIZE],
            code_wait: 0,
            accesses: Vec::new(),
            log_accesses: false,
            lines: None,
            clear_at: None,
            retry_after: None,
        }
    }

    fn retry(&mut self) -> Result<(), Fault> {
        match self.retry_after {
            Some(0) => {
                self.retry_after = None;
                Err(Fault::Retry)
            }
            Some(n) => {
                self.retry_after = Some(n - 1);
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn at(&mut self, addr: u32, size: u32) -> Result<(&mut [u8], u32), Fault> {
        assert_eq!(addr & (size - 1), 0, "the core splits unaligned accesses");
        let (memory, base, wait) = if addr < RAM {
            (&mut self.code, 0, self.code_wait)
        } else {
            (&mut self.ram, RAM, 0)
        };
        let start = (addr - base) as usize;
        memory
            .get_mut(start..start + size as usize)
            .map(|bytes| (bytes, wait))
            .ok_or(Fault::Unmapped)
    }

    pub fn word(&mut self, addr: u32) -> u32 {
        let log = std::mem::take(&mut self.log_accesses);
        let word = self.read(addr, 4).expect("mapped").0;
        self.log_accesses = log;
        word
    }

    pub fn set_word(&mut self, addr: u32, value: u32) {
        self.at(addr, 4)
            .expect("mapped")
            .0
            .copy_from_slice(&value.to_le_bytes());
    }

    pub fn set_code(&mut self, addr: u32, halves: &[u16]) {
        for (i, half) in halves.iter().enumerate() {
            self.at(addr + 2 * i as u32, 2)
                .expect("mapped")
                .0
                .copy_from_slice(&half.to_le_bytes());
        }
    }

    pub fn load_elf(&mut self, file: &[u8]) {
        for segment in elf(file).unwrap().segments {
            for (i, &byte) in segment.bytes.iter().enumerate() {
                self.at(segment.load + i as u32, 1).expect("mapped").0[0] = byte;
            }
        }
    }
}

impl Bus for Memory {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        self.retry()?;
        if self.log_accesses {
            self.accesses.push((addr, size));
        }
        let (bytes, wait) = self.at(addr, size)?;
        let value = match *bytes {
            [a] => a as u32,
            [a, b] => u16::from_le_bytes([a, b]) as u32,
            [a, b, c, d] => u32::from_le_bytes([a, b, c, d]),
            _ => unreachable!("sizes are 1, 2 and 4"),
        };
        Ok((value, wait))
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        self.retry()?;
        if self.log_accesses {
            self.accesses.push((addr, size));
        }
        if self.clear_at == Some(addr) {
            self.lines = Some(0);
        }
        let (bytes, wait) = self.at(addr, size)?;
        bytes.copy_from_slice(&value.to_le_bytes()[..size as usize]);
        Ok(wait)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        self.retry()?;
        let (bytes, wait) = self.at(addr, 2)?;
        Ok((u16::from_le_bytes([bytes[0], bytes[1]]), wait))
    }

    fn interrupts(&mut self) -> Option<u128> {
        self.lines.take()
    }
}

pub fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Runs a program to its end and returns what it wrote. `limit` is in steps.
pub fn run_program(config: Config, name: &str, limit: u64) -> (Cpu, Vec<u8>, u64) {
    let mut memory = Memory::new();
    memory.load_elf(&fixture(name));
    let mut cpu = Cpu::new(config);
    cpu.reset(&mut memory, 0);
    let mut output = Vec::new();
    for steps in 0..limit {
        match cpu.step(&mut memory) {
            Stop::Ran | Stop::Fault { .. } => {}
            Stop::Breakpoint { pc } if memory.fetch(pc).unwrap().0 == 0xBEAB => {
                if !semihosting(&mut cpu, &mut memory, &mut output) {
                    return (cpu, output, steps);
                }
                cpu.set_pc(pc + 2);
            }
            stop => panic!("{name}: {stop:x?} after {steps} steps and {} bytes", output.len()),
        }
    }
    panic!(
        "{name}: still running after {limit} steps, at {:#x}, {} bytes written",
        cpu.pc,
        output.len()
    );
}

/// Arm Semihosting 2.0, chapter 6: SYS_OPEN, SYS_WRITE, SYS_EXIT. Says whether to go on.
fn semihosting(cpu: &mut Cpu, memory: &mut Memory, output: &mut Vec<u8>) -> bool {
    let block = cpu.r[1];
    let mut result = 0;
    match cpu.r[0] {
        0x01 => result = 1,
        0x05 => {
            let (start, size) = (memory.word(block + 4), memory.word(block + 8));
            output.extend((start..start + size).map(|addr| memory.read(addr, 1).expect("mapped").0 as u8));
        }
        0x18 => {
            assert_eq!(block, 0x20026, "the program ended with an error");
            return false;
        }
        other => panic!("semihosting call {other:#x}"),
    }
    cpu.r[0] = result;
    true
}
