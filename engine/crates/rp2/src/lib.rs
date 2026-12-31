//! The Raspberry Pi RP2040: two Cortex-M0+ on one bus, started by the chip's own boot ROM.
//!
//! The boot ROM is not part of this project, because its licence does not allow passing it on:
//! `scripts/rp2040-rom.sh` fetches it, and whoever builds a chip hands it over.

mod adc;
mod block;
mod clocks;
mod debug;
mod dma;
mod flash;
mod i2c;
mod i2c_slave;
mod interpolator;
mod pins;
mod pio;
mod pwm;
pub mod registers;
mod rtc;
mod sio;
mod soc;
mod spi;
mod ssi;
mod system;
mod timer;
mod uart;
mod usb;
mod usb_host;
mod waiting;
mod watchdog;

use arm::{number, Config, Cpu};

use pins::GPIOS;
use registers::{id, psm, resets, syscfg, vreg_and_chip_reset, watchdog as dog};
use silicon::chip::{BitRow, BitWires, Chip, Finding, Halt, Pad, Run, RunStop, Severity, Stamped, Supply};
use silicon::core::{Processor, Stop};
use silicon::elf::Image;
use silicon::time::{Ps, NEVER, SEC};
use soc::{Port, Soc, FLASH, RAM, RAM_SIZE, ROM_SIZE};
use system::stage;

/// Below this the power-on circuit holds the chip in reset, datasheet table 628.
const IO_SUPPLY: Supply = Supply { min: 1.62, max: 3.63 };
const REGULATOR_SUPPLY: Supply = Supply { min: 1.62, max: 3.63 };

const PAD_NAMES: [&str; GPIOS] = [
    "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9", "GPIO10", "GPIO11",
    "GPIO12", "GPIO13", "GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19", "GPIO20", "GPIO21", "GPIO22",
    "GPIO23", "GPIO24", "GPIO25", "GPIO26", "GPIO27", "GPIO28", "GPIO29",
];

/// What is soldered next to the chip.
#[derive(Clone, Copy, Debug)]
pub struct Parts {
    /// Frequency of the crystal on XIN and XOUT.
    pub crystal: Option<u32>,
    /// Size of the flash chip in bytes, a power of two up to 16 MiB; 0 for none.
    pub flash: u32,
}

impl Parts {
    /// As on the Raspberry Pi Pico.
    pub const PICO: Parts = Parts {
        crystal: Some(12_000_000),
        flash: 2 << 20,
    };
}

pub struct Rp2040 {
    soc: Soc,
    cores: [Cpu; 2],
    /// A core that can do nothing before something outside of it happens.
    waiting: [bool; 2],
    /// A core that has stopped for good, until a reset.
    locked: [bool; 2],
    off: [bool; 2],
    time: Ps,
    supplies: [f64; 2],
    powered: bool,
    held_in_reset: bool,
    /// A program linked for RAM, put there again after each power-on, and its start.
    ram_image: Vec<(u32, Vec<u8>)>,
    ram_entry: Option<u32>,
    image: Image,
    /// Cycles the cores worked since the current was last asked for, and when that was.
    busy: u64,
    asked: Ps,
    debugged: bool,
    /// The core that a debugger lets do one instruction.
    single: Option<usize>,
    halted: Option<RunStop>,
    /// By core, the loop it was last known to wait in.
    loops: [waiting::Loop; 2],
}

impl Rp2040 {
    /// `rom`: the boot ROM as an ELF file.
    pub fn new(rom: &[u8], parts: Parts) -> Result<Rp2040, String> {
        let rom = silicon::elf::elf(rom).map_err(|error| format!("the boot ROM: {error:?}"))?;
        let rom: Vec<_> = rom
            .segments
            .into_iter()
            .map(|segment| (segment.load, segment.bytes))
            .collect();
        if rom.is_empty()
            || rom
                .iter()
                .any(|(at, bytes)| *at as usize + bytes.len() > ROM_SIZE as usize)
        {
            return Err("the boot ROM is not an ELF file for addresses 0 to 0x3FFF".into());
        }
        if parts.flash != 0 && (!parts.flash.is_power_of_two() || !(1 << 16..=1 << 24).contains(&parts.flash)) {
            return Err(format!("no flash chip has {} bytes", parts.flash));
        }
        let config = Config {
            io_port: Some((0xD000_0000, 0xDFFF_FFFF)),
            ..Config::cortex_m0plus()
        };
        let mut chip = Rp2040 {
            soc: Soc::new(&rom, parts.crystal, parts.flash),
            cores: [Cpu::new(config.clone()), Cpu::new(config)],
            waiting: [false; 2],
            locked: [false; 2],
            off: [false; 2],
            time: 0,
            supplies: [3.3; 2],
            powered: true,
            held_in_reset: false,
            ram_image: Vec::new(),
            ram_entry: None,
            image: Image::default(),
            busy: 0,
            asked: 0,
            debugged: false,
            single: None,
            halted: None,
            loops: Default::default(),
        };
        chip.start_cores();
        Ok(chip)
    }

    /// One of the two processors, to look into.
    pub fn core(&mut self, core: usize) -> &mut Cpu {
        &mut self.cores[core]
    }

    /// Memory and registers as a program on core 0 would read them, side effects included.
    pub fn read(&mut self, address: u32, size: u32) -> Option<u32> {
        self.soc.load(0, address, size).ok().map(|(value, _)| value)
    }

    /// What the program has sent over its USB serial port since the last call. A computer is
    /// always on the cable; it enumerates the chip and opens the port.
    pub fn usb_serial_read(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.soc.usb.received)
    }

    /// Sends text to the program over its USB serial port, as a terminal would.
    pub fn usb_serial_write(&mut self, t: Ps, data: &[u8]) {
        if self.powered {
            self.meet(t);
            self.soc.usb_type(data);
        }
    }

    fn start_core(&mut self, core: usize) {
        self.cores[core].skip_to(self.soc.now);
        self.soc.forget_lines(core);
        let port = &mut Port {
            soc: &mut self.soc,
            core,
        };
        self.cores[core].reset(port, 0);
        (self.waiting[core], self.locked[core]) = (false, false);
    }

    fn start_cores(&mut self) {
        self.start_core(0);
        self.start_core(1);
    }

    /// Puts a program into flash and RAM. With `erase` the sectors of the flash that it touches
    /// are erased first, as a flasher does. Nothing is changed if any of it does not fit.
    fn put_program(&mut self, image: &Image, erase: bool) -> Result<(), String> {
        /// Smallest unit that the flash chip erases.
        const SECTOR: u32 = 4096;
        let (mut ram, mut flash) = (Vec::new(), Vec::new());
        let size = self.soc.flash.size;
        for segment in image.segments.iter().filter(|segment| !segment.bytes.is_empty()) {
            let end = segment.load as u64 + segment.bytes.len() as u64;
            let within = |start: u32, size: u32| segment.load >= start && end <= start as u64 + size as u64;
            if within(RAM, RAM_SIZE) {
                ram.push((segment.load, segment.bytes.clone()));
            } else if within(FLASH, size) {
                flash.push(segment);
            } else {
                return Err(format!(
                    "the program has {} bytes for {:#010x}, where this chip has neither flash nor RAM",
                    segment.bytes.len(),
                    segment.load
                ));
            }
        }
        let mut entry = None;
        if !ram.is_empty() && flash.is_empty() {
            entry = Some(image.entry.ok_or("a program for RAM needs a start address")?);
        }
        if erase {
            // All first: two segments may share a sector.
            for segment in &flash {
                let from = (segment.load - FLASH) / SECTOR * SECTOR;
                let to = (segment.load - FLASH + segment.bytes.len() as u32)
                    .next_multiple_of(SECTOR)
                    .min(size);
                self.soc.flash.erase(&mut self.soc.mem, from, to - from);
            }
        }
        for segment in flash {
            self.soc
                .flash
                .poke(&mut self.soc.mem, segment.load - FLASH, &segment.bytes);
        }
        (self.ram_image, self.ram_entry, self.image) = (ram, entry, image.clone());
        Ok(())
    }

    fn power_on(&mut self) {
        self.soc.power_on();
        for (address, bytes) in &self.ram_image {
            self.soc.mem.load(*address, bytes).expect("checked when it was loaded");
        }
        if let Some(entry) = self.ram_entry {
            // The boot ROM starts a program at the address it finds here: datasheet 2.8.1.1.
            const MAGIC: u32 = 0xB007_C0D3;
            let words = [MAGIC, entry ^ MAGIC.wrapping_neg(), RAM + RAM_SIZE, entry];
            for (word, value) in words.into_iter().enumerate() {
                self.soc.set_value(id::WATCHDOG, dog::SCRATCH4 + 4 * word as u32, value);
            }
        }
        self.off = [false; 2];
        self.start_cores();
    }

    fn watchdog_reset(&mut self) {
        self.soc.restart_watchdog();
        let stages = self.soc.value(id::PSM, psm::WDSEL);
        let blocks = self.soc.value(id::RESETS, resets::WDSEL);
        self.soc.reset_stages(stages);
        if stages >> stage::RESETS & 1 == 0 {
            self.soc.reset_blocks(blocks);
        }
        for core in 0..2 {
            if stages >> (stage::PROC + core as u32) & 1 != 0 {
                self.start_core(core);
            }
        }
    }

    /// Follows up on what a core or an event did, and gives waiting cores the chance to go on.
    fn attend(&mut self) {
        self.soc.attention = false;
        if std::mem::take(&mut self.soc.bitten) {
            self.watchdog_reset();
        }
        if self.cores.iter().any(|core| core.reset_requested) {
            // Resets the processors only.
            self.start_cores();
        }
        for core in 0..2 {
            let off = self.soc.is_off(core);
            if self.off[core] && !off {
                self.start_core(core);
            }
            self.off[core] = off;
            if std::mem::take(&mut self.cores[core].event_sent) {
                self.cores[1 - core].event = true;
            }
        }
        for core in 0..2 {
            if self.waiting[core] && !self.off[core] {
                self.cores[core].skip_to(self.soc.now);
                if self.has_news(core) || self.cores[core].cycles > self.soc.now {
                    self.step(core);
                }
            }
        }
        // After a reset, a switched off processor or a write of the enable registers.
        self.soc.gate_clocks(self.deep_sleep());
    }

    /// Something happened that can end the wait of a core.
    fn has_news(&self, core: usize) -> bool {
        let cpu = &self.cores[core];
        cpu.event || self.is_interrupted(core) || cpu.wake().is_some_and(|due| due <= cpu.cycles)
    }

    /// An interrupt line changed, or the NMI is due.
    fn is_interrupted(&self, core: usize) -> bool {
        let mask = self.soc.value(id::SYSCFG, syscfg::PROC0_NMI_MASK + 4 * core as u32);
        self.soc.has_new_lines(core) || self.soc.lines[core] & mask != 0
    }

    fn deep_sleep(&self) -> bool {
        let deep = |core: usize| self.off[core] || self.waiting[core] && self.cores[core].sleeps_deeply();
        deep(0) && deep(1)
    }

    fn step(&mut self, core: usize) {
        self.soc.now = self.soc.now.max(self.cores[core].cycles);
        let before = self.cores[core].cycles;
        let findings = self.soc.findings.len();
        let pc = self.cores[core].pc;
        // The interrupts of SYSCFG.PROCx_NMI_MASK reach the NMI as long as they are high, so it
        // comes again when its handler returns.
        if self.soc.lines[core] != 0 && self.cores[core].ipsr != number::NMI {
            let mask = self.soc.value(id::SYSCFG, syscfg::PROC0_NMI_MASK + 4 * core as u32);
            if self.soc.lines[core] & mask != 0 {
                self.cores[core].pend(number::NMI);
            }
        }
        self.soc.silent = pc < ROM_SIZE;
        let port = &mut Port {
            soc: &mut self.soc,
            core,
        };
        let stop = self.cores[core].step(port);
        self.soc.silent = false;
        self.busy += self.cores[core].cycles - before;
        for finding in self.soc.findings.iter_mut().skip(findings) {
            finding.pc = Some(pc);
        }
        let waits = stop == Stop::Waiting;
        if waits != std::mem::replace(&mut self.waiting[core], waits) {
            self.soc.gate_clocks(self.deep_sleep());
        }
        let cpu = &self.cores[core];
        self.soc.attention |= cpu.event_sent || cpu.reset_requested;
        let halt = match stop {
            Stop::Breakpoint { .. } => Some(Halt::Breakpoint),
            Stop::Fault { .. } => Some(Halt::Fault),
            _ => None,
        };
        if let Some(by) = halt.filter(|_| self.debugged) {
            let core = core as u8;
            self.halted = Some(RunStop::Halted { core, by });
            self.soc.attention = true;
        }
        match stop {
            Stop::Fault { pc, value, bus, .. } => self.report_fault(core, pc, value, bus.is_some()),
            Stop::Lockup { pc } if !self.locked[core] => {
                self.locked[core] = true;
                let place = self.place(pc);
                self.report(core, pc, Severity::Error, "lockup", |core| {
                    format!("core {core} is locked up after a fault inside its fault handler, at {place}")
                });
            }
            _ => {}
        }
    }

    fn report(
        &mut self,
        core: usize,
        pc: u32,
        severity: Severity,
        code: &'static str,
        message: impl FnOnce(usize) -> String,
    ) {
        let findings = self.soc.findings.len();
        self.soc.note(severity, code, pc, || message(core));
        for finding in self.soc.findings.iter_mut().skip(findings) {
            finding.pc = Some(pc);
        }
    }

    fn report_fault(&mut self, core: usize, pc: u32, value: u32, from_bus: bool) {
        // Where the C library stops for good: a breakpoint, which nobody is there to catch.
        if !from_bus && self.image.lookup(pc).is_some_and(|(name, _)| name == "_exit") {
            self.locked[core] = true;
            self.report(core, pc, Severity::Note, "program-ended", |core| {
                format!("core {core}: main() returned or exit() was called")
            });
            return;
        }
        let place = self.place(pc);
        self.report(core, pc, Severity::Error, "hard-fault", |core| {
            let why = if from_bus {
                format!("the access to {value:#010x} failed")
            } else {
                "the instruction cannot be executed".into()
            };
            format!("core {core} at {place}: {why}")
        });
    }

    /// An address with its function and line, if the program came with symbols.
    fn place(&self, address: u32) -> String {
        if address < ROM_SIZE {
            return format!("{address:#010x} in the boot ROM");
        }
        let mut place = match self.image.lookup(address) {
            Some((name, offset)) => format!("{name}+{offset:#x}"),
            None => format!("{address:#010x}"),
        };
        if let Some(line) = self.image.line(address) {
            place += &format!(" ({}:{})", line.file, line.line);
        }
        place
    }

    fn runs(&self, core: usize) -> bool {
        !self.waiting[core] && !self.off[core] && !self.locked[core]
    }

    /// The cycle a core is at, or the end of time if it does not run.
    fn front(&self, core: usize) -> u64 {
        if self.runs(core) {
            self.cores[core].cycles
        } else {
            u64::MAX
        }
    }

    /// The cycle in which the timer of a sleeping core ends its sleep.
    fn own_wake(&self) -> u64 {
        (0..2)
            .filter(|&core| self.waiting[core] && !self.off[core])
            .filter_map(|core| self.cores[core].wake())
            .min()
            .unwrap_or(u64::MAX)
    }

    /// Runs up to a time. The core that is behind always goes first, so both see everything in
    /// the order in which it happens, and every run is the same.
    fn advance(&mut self, until: Ps) -> RunStop {
        loop {
            if let Some(halted) = self.halted.take() {
                return halted;
            }
            if self.soc.attention {
                self.attend();
            }
            if let Some(pad) = self.soc.pins.stopped.take() {
                return RunStop::Pad(pad);
            }
            let fronts = [self.front(0), self.front(1)];
            let stands_still = self.soc.cycles.hz() == 0;
            let (first, wake) = (fronts[0].min(fronts[1]), self.own_wake());
            let next = self.soc.next.min(wake);
            if stands_still || next <= first {
                let at = if stands_still {
                    self.soc.deadline()
                } else {
                    self.soc.deadline().min(self.soc.cycles.time(wake))
                };
                if at > until || at == NEVER {
                    return self.rest(until);
                }
                if stands_still {
                    self.soc.frozen = self.soc.frozen.max(at);
                } else {
                    self.soc.now = self.soc.now.max(next);
                }
                self.soc.happen();
                continue;
            }
            let end = self.soc.cycles.next(until);
            if first >= end {
                return RunStop::Until;
            }
            let core = (fronts[1] < fronts[0]) as usize;
            if self.single == Some(core) {
                self.step(core);
                let by = Halt::Breakpoint;
                return self.halted.take().unwrap_or(RunStop::Halted { core: core as u8, by });
            }
            // Of two cores in the same cycle core 0 goes first.
            let other = fronts[1 - core].saturating_add(1 - core as u64);
            let limit = end.min(next).min(other);
            // Most runs begin where the last one ended: in the middle of a loop that waits.
            self.resume_loop(core, limit);
            let mut round = self.start_round(core);
            while self.cores[core].cycles < limit && !self.soc.attention && !self.waiting[core] && !self.locked[core] {
                let from = self.cores[core].pc;
                self.step(core);
                let to = self.cores[core].pc;
                let Some(open) = &round else { continue };
                if open.pc == to {
                    self.round_closed(core, limit, &mut round);
                } else if waiting::is_short_jump_back(from, to) && !open.is_within(from, to) {
                    round = self.start_round(core);
                }
            }
        }
    }

    /// Nothing happens in the chip before `until`.
    fn rest(&mut self, until: Ps) -> RunStop {
        if self.soc.cycles.hz() == 0 {
            self.soc.frozen = self.soc.frozen.max(until);
        } else if self.front(0).min(self.front(1)) == u64::MAX {
            self.soc.now = self.soc.now.max(self.soc.cycles.next(until));
        }
        RunStop::Until
    }

    /// A change from outside at a time.
    fn meet(&mut self, t: Ps) {
        self.time = self.time.max(t);
        if self.soc.cycles.hz() == 0 {
            self.soc.frozen = self.soc.frozen.max(t);
        } else {
            self.soc.now = self.soc.now.max(self.soc.cycles.next(t));
        }
    }

    /// Decides whether the chip runs, after a supply or the reset input changed. `before`: the
    /// supply of the pads until now.
    fn supplies_changed(&mut self, before: f64) {
        let enough = self.supplies[0] >= IO_SUPPLY.min && self.supplies[1] >= REGULATOR_SUPPLY.min;
        let powered = enough && !self.held_in_reset;
        if powered == self.powered {
            if powered {
                self.soc.supply_changed(before);
            }
            return;
        }
        self.powered = powered;
        if powered {
            self.power_on();
        } else {
            self.soc.power_on();
            self.soc.pins.all_released();
        }
    }
}

impl Chip for Rp2040 {
    fn run(&mut self, until: Ps) -> Run {
        if !self.powered || until <= self.time {
            self.time = self.time.max(until);
            return Run {
                at: self.time,
                stop: if self.powered { RunStop::Until } else { RunStop::Waiting },
            };
        }
        let stop = self.advance(until);
        self.time = match stop {
            RunStop::Pad(_) | RunStop::Halted { .. } => self.soc.time().max(self.time),
            _ => until,
        };
        Run { at: self.time, stop }
    }

    fn wake(&self) -> Ps {
        if !self.powered {
            return NEVER;
        }
        if self.soc.cycles.hz() != 0 && (self.runs(0) || self.runs(1)) {
            return self.time;
        }
        let own = self.own_wake();
        let own = if own == u64::MAX {
            NEVER
        } else {
            self.soc.cycles.time(own)
        };
        self.soc.deadline().min(own)
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.soc.pins.stop_on = pins as u64;
        self.soc.clock_outputs_due();
        true
    }

    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.soc.passing = wires.to_vec();
    }

    fn drain_bits(&mut self) -> Vec<BitRow> {
        std::mem::take(&mut self.soc.rows)
    }

    fn pad(&self, pin: u8) -> Pad {
        if (pin as usize) < GPIOS {
            self.soc.pins.pad(pin as usize)
        } else {
            Pad::default()
        }
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        if (pin as usize) < GPIOS && self.powered {
            self.meet(t);
            self.soc.set_pad_volts(pin as usize, volts);
        }
    }

    fn pad_count(&self) -> usize {
        GPIOS
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        PAD_NAMES.get(pin as usize).copied()
    }

    /// 0 is IOVDD, 1 the input of the core's regulator.
    fn supply(&self, index: u8) -> Option<Supply> {
        [IO_SUPPLY, REGULATOR_SUPPLY].get(index as usize).copied()
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        self.meet(t);
        if let Some(supply) = self.supplies.get_mut(index as usize) {
            *supply = volts;
            let before = std::mem::replace(&mut self.soc.pins.supply, self.supplies[0]);
            self.supplies_changed(before);
        }
    }

    /// A fit to the power tables of the datasheet, chapter 5: some for the bus, some for each
    /// core at work.
    fn current(&mut self, index: u8) -> f64 {
        const RESTING: f64 = 0.18e-3;
        const BUS_PER_HZ: f64 = 35e-12;
        // With the clocks that SLEEP_EN leaves out stopped.
        const SLEEPING_BUS_PER_HZ: f64 = 9e-12;
        const CORE_PER_CYCLE: f64 = 45e-12;
        if index != 1 || !self.powered {
            return 0.0;
        }
        let seconds = self.time.saturating_sub(self.asked) as f64 / SEC as f64;
        let busy = std::mem::take(&mut self.busy) as f64;
        self.asked = self.time;
        let cores = if seconds > 0.0 {
            CORE_PER_CYCLE * busy / seconds
        } else {
            0.0
        };
        let bus = if self.soc.deep_sleep {
            SLEEPING_BUS_PER_HZ
        } else {
            BUS_PER_HZ
        };
        RESTING + bus * self.soc.cycles.hz() as f64 + cores
    }

    fn power(&mut self, t: Ps, on: bool) {
        let volts = if on { 3.3 } else { 0.0 };
        self.set_supply(t, 0, volts);
        self.set_supply(t, 1, volts);
    }

    /// The RUN input.
    fn reset(&mut self, t: Ps, asserted: bool) {
        self.meet(t);
        self.held_in_reset = asserted;
        let started = !self.powered && !asserted;
        self.supplies_changed(self.soc.pins.supply);
        if started && self.powered {
            self.soc
                .set_value(id::VREG_AND_CHIP_RESET, vreg_and_chip_reset::CHIP_RESET, 1 << 16);
        }
    }

    fn serial_read(&mut self) -> Vec<u8> {
        self.usb_serial_read()
    }

    fn serial_write(&mut self, t: Ps, data: &[u8]) -> bool {
        self.usb_serial_write(t, data);
        true
    }

    fn load(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, false)?;
        if self.powered {
            self.power_on();
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        self.put_program(image, true)?;
        // What the old program left in RAM is gone, as after power-on.
        self.soc
            .mem
            .load(RAM, &vec![0; RAM_SIZE as usize])
            .expect("the RAM is there");
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        self.soc.take_events()
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        self.soc.take_findings()
    }
}
