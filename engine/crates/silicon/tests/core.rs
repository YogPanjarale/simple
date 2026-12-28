use silicon::core::{Bus, Processor, Stop};
use silicon::mem::{BankKind, Fault, Mem};

/// One register, and one instruction that does nothing.
#[derive(Default)]
struct TinyProcessor {
    register: u32,
    pc: u32,
    cycles: u64,
}

impl Processor for TinyProcessor {
    fn cycles(&self) -> u64 {
        self.cycles
    }

    fn step(&mut self, bus: &mut impl Bus) -> Stop {
        let pc = self.pc;
        let (op, wait) = match bus.fetch(pc) {
            Ok(value) => value,
            Err(Fault::Retry) => return Stop::Waiting,
            Err(fault) => {
                return Stop::Fault {
                    pc,
                    cause: 0,
                    value: pc,
                    bus: Some(fault),
                }
            }
        };
        if op != 1 {
            return Stop::Breakpoint { pc };
        }
        self.cycles += 1 + wait as u64;
        self.pc += 2;
        Stop::Ran
    }

    fn skip_to(&mut self, cycle: u64) {
        self.cycles = self.cycles.max(cycle);
    }

    fn register(&self, number: u8) -> Option<u32> {
        (number == 0).then_some(self.register)
    }

    fn set_register(&mut self, number: u8, value: u32) -> bool {
        if number == 0 {
            self.register = value;
        }
        number == 0
    }

    fn pc(&self) -> u32 {
        self.pc
    }

    fn set_pc(&mut self, address: u32) {
        self.pc = address;
    }

    fn stop_at(&mut self, _address: Option<u32>) {}
}

#[test]
fn processor_runs_to_limit_and_reports_fault_causes() {
    let mut mem = Mem::new();
    mem.bank(BankKind::Ram, 0, 0x1000).unwrap();
    mem.poke(silicon::mem::BankId(0), 0, &[1, 0, 1, 0]).unwrap();
    let mut processor = TinyProcessor::default();
    assert_eq!(processor.run(&mut mem, 2), Stop::Ran);
    assert_eq!((processor.pc, processor.cycles), (4, 2));
    assert_eq!(processor.run(&mut mem, 3), Stop::Breakpoint { pc: 4 });
    processor.set_pc(0x1000);
    let fault = Stop::Fault {
        pc: 0x1000,
        cause: 0,
        value: 0x1000,
        bus: Some(Fault::Unmapped),
    };
    assert_eq!(processor.run(&mut mem, 4), fault);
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
    let mut processor = TinyProcessor::default();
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
