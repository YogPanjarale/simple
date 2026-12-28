use silicon::core::{Bus, Processor, Stop};
use silicon::mem::{BankKind, Fault, Mem};

struct TinyProcessor {
    pc: u32,
    cycles: u64,
}

impl Processor for TinyProcessor {
    fn cycles(&self) -> u64 {
        self.cycles
    }

    fn step(&mut self, bus: &mut impl Bus) -> Stop {
        let (op, wait) = match bus.fetch(self.pc) {
            Ok(value) => value,
            Err(Fault::Retry) => return Stop::Waiting,
            Err(fault) => return Stop::Fault(self.pc, fault),
        };
        self.cycles += 1 + wait as u64;
        if op == 1 {
            self.pc += 2;
            Stop::Ran
        } else {
            Stop::Breakpoint
        }
    }
}

#[test]
fn processor_runs_to_limit_and_reports_fault_causes() {
    let mut mem = Mem::new();
    mem.bank(BankKind::Ram, 0, 0x1000).unwrap();
    mem.poke(silicon::mem::BankId(0), 0, &[1, 0, 1, 0]).unwrap();
    let mut processor = TinyProcessor { pc: 0, cycles: 0 };
    processor.run(&mut mem, 2);
    assert_eq!(processor.cycles, 2);
    assert_eq!(processor.pc, 4);
    assert_eq!(processor.run(&mut mem, 3), Stop::Breakpoint);
    processor.pc = 0x1000;
    assert_eq!(processor.run(&mut mem, 4), Stop::Fault(0x1000, Fault::Unmapped));
}

struct RetryBus {
    mem: Mem,
    retry: bool,
}

impl Bus for RetryBus {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        Bus::read(&mut self.mem, addr, size)
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        Bus::write(&mut self.mem, addr, size, value)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        if self.retry {
            self.retry = false;
            Err(Fault::Retry)
        } else {
            Bus::fetch(&mut self.mem, addr)
        }
    }
}

#[test]
fn retry_stops_before_the_instruction_and_runs_it_later() {
    let mut mem = Mem::new();
    mem.bank(BankKind::Ram, 0, 0x1000).unwrap();
    mem.poke(silicon::mem::BankId(0), 0, &[1, 0, 1, 0]).unwrap();
    let mut bus = RetryBus { mem, retry: true };
    let mut processor = TinyProcessor { pc: 0, cycles: 0 };
    assert_eq!(processor.run(&mut bus, 2), Stop::Waiting);
    assert_eq!((processor.pc, processor.cycles), (0, 0));
    assert_eq!(processor.run(&mut bus, 2), Stop::Ran);
    assert_eq!((processor.pc, processor.cycles), (4, 2));
}

#[test]
fn bus_reads_and_writes_little_endian_words() {
    let mut mem = Mem::new();
    mem.bank(BankKind::Ram, 0, 0x1000).unwrap();
    mem.write(0x10, 4, 0x78563412).unwrap();
    assert_eq!(Bus::read(&mut mem, 0x10, 4).unwrap(), (0x78563412, 0));
    assert_eq!(Bus::fetch(&mut mem, 0x10).unwrap(), (0x3412, 0));
}
