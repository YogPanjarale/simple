//! Espressif's ESP32-C3 and ESP32-C6 with one RISC-V core, and the ESP32-S3 and the first ESP32
//! with two Xtensa cores. Each is started by its own mask ROM.

mod adc;
mod aes;
mod assist;
mod c3;
mod c6;
mod csr;
mod debug;
mod driver;
mod esp32;
mod flash;
mod gdma;
mod hmac;
mod i2c;
mod i2s;
mod image;
mod intc;
mod ledc;
mod low;
mod mcpwm;
mod misc;
mod mspi;
mod network;
pub mod packages;
mod pcnt;
mod pins;
mod power;
mod radio;
mod reg;
mod regs;
mod rmt;
mod rsa;
mod s3;
mod sha;
mod sleep;
mod soc;
mod spi;
mod sys;
mod systimer;
mod timg;
mod trace;
mod twai;
mod two_cores;
mod uart;
mod usb;

pub use esp32::Esp32;
pub use network::AccessPoint;
pub use power::Rate;
pub use radio::{Content, Frame};
pub use s3::Esp32S3;
pub use sys::Model;

use csr::Csrs;
use power::{Level, Meter, Mode};
use riscv::{Costs, Cpu, Extensions};
use silicon::chip::{
    BitRow, BitWires, Chip, Finding, Halt, I2cAnswer, I2cRow, I2cWires, Pad, Run, RunStop, Severity, Stamped, Supply,
};
use silicon::core::{Bus, Processor, Stop};
use silicon::elf::Image;
use silicon::time::{Ps, NEVER, US};
use soc::{Soc, ROM_END};
use std::collections::HashMap;
use sys::{Reset, Scope};

const RESET_VECTOR: u32 = 0x4000_0000;
/// Reason number of a power-on reset.
const POWER_ON: Reset = Reset {
    scope: Scope::Chip,
    reason: 1,
};

/// Release of the reset lines and start of the slow clock. Not published.
const START_TIME: Ps = 100 * US;

/// Espressif does not publish the costs of instructions. These are fitted: with them CoreMark
/// comes out at Espressif's figure for the C3.
const COSTS_C3: Costs = Costs {
    load: 2,
    store: 1,
    atomic: 4,
    multiply: 1,
    divide: 10,
    jump: 2,
    branch_taken: 2,
    branch_not_taken: 1,
    other: 1,
    next_register: 0,
    trap: 0,
};
/// The C6 gets about a fifth more out of a clock cycle. That the loads are what is quicker is a
/// guess: of the single changes tried, it comes closest, 3 % low.
const COSTS_C6: Costs = Costs { load: 1, ..COSTS_C3 };

/// "Recommended Operating Conditions" of both data sheets.
const SUPPLY: Supply = Supply { min: 3.0, max: 3.6 };
/// The level of the power-on reset is not published; this one lies below every setting of the
/// brownout detector.
const POWER_ON_VOLTS: f64 = 2.0;

const PAD_NAMES: [&str; 31] = [
    "GPIO0", "GPIO1", "GPIO2", "GPIO3", "GPIO4", "GPIO5", "GPIO6", "GPIO7", "GPIO8", "GPIO9", "GPIO10", "GPIO11",
    "GPIO12", "GPIO13", "GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19", "GPIO20", "GPIO21", "GPIO22",
    "GPIO23", "GPIO24", "GPIO25", "GPIO26", "GPIO27", "GPIO28", "GPIO29", "GPIO30",
];

/// What is soldered next to the chip, or is with it in the module.
#[derive(Clone, Copy, Debug)]
pub struct Parts {
    /// Size of the flash chip in bytes, a power of two up to 16 MiB; 0 for none.
    pub flash: u32,
    /// Frequency of a crystal on XTAL_32K_P and XTAL_32K_N.
    pub slow_crystal: Option<u32>,
}

impl Default for Parts {
    fn default() -> Parts {
        Parts {
            flash: 4 << 20,
            slow_crystal: None,
        }
    }
}

impl Parts {
    fn check(&self) -> Result<(), String> {
        if self.flash != 0 && (!self.flash.is_power_of_two() || !(1 << 19..=1 << 24).contains(&self.flash)) {
            return Err(format!("no flash chip for this has {} bytes", self.flash));
        }
        Ok(())
    }
}

struct Files {
    rom: &'static [u8],
    /// Functions of the ROM, by address.
    symbols: &'static str,
    /// The second-stage bootloader that goes before a program that comes without one.
    boot: &'static [u8],
}

const C3_FILES: Files = Files {
    rom: include_bytes!("rom/c3.bin"),
    symbols: include_str!("rom/c3.sym"),
    boot: include_bytes!("rom/boot-c3.bin"),
};
const C6_FILES: Files = Files {
    rom: include_bytes!("rom/c6.bin"),
    symbols: include_str!("rom/c6.sym"),
    boot: include_bytes!("rom/boot-c6.bin"),
};

pub struct Esp {
    soc: Soc,
    cpu: Cpu<Csrs>,
    files: &'static Files,
    /// Nothing can go on in the processor before an interrupt.
    waiting: bool,
    /// An interrupt is on its way to the processor.
    late: bool,
    time: Ps,
    /// Volts at each supply pin.
    supplies: Vec<f64>,
    powered: bool,
    held_in_reset: bool,
    image: Image,
    rom_symbols: Vec<(u32, &'static str)>,
    /// Cycles in which the processor worked.
    busy: u64,
    meter: Meter,
    /// Entry of ESP-IDF's panic handler, if the program has one.
    panic_handler: Option<u32>,
    /// Functions of the program's Wi-Fi driver, which the model replaces.
    hooks: HashMap<u32, driver::Hook>,
    /// A debugger is attached.
    debugged: bool,
    /// The run is to end after one instruction.
    single: bool,
    /// A halt for the debugger, not yet returned.
    halted: Option<Halt>,
}

impl Esp {
    pub fn new(model: Model, parts: Parts) -> Result<Esp, String> {
        parts.check()?;
        let (files, costs, supplies) = match model {
            Model::C3 => (&C3_FILES, COSTS_C3, 4),
            Model::C6 => (&C6_FILES, COSTS_C6, 5),
            Model::S3 => return Err("the ESP32-S3 is an `Esp32S3`".into()),
            Model::Esp32 => return Err("this chip is `Esp32`, not `Esp`".into()),
        };
        let extensions = Extensions {
            a: model == Model::C6,
            ..Extensions::default()
        };
        let mut cpu = Cpu::new(RESET_VECTOR, extensions, Csrs::new(model));
        cpu.costs = costs;
        cpu.interrupts = !1;
        cpu.always_vectored = true;
        let mut soc = Soc::new(model, files.rom, parts.flash);
        soc.s.xtal32k = parts.slow_crystal.unwrap_or(0) as u64;
        let mut chip = Esp {
            soc,
            cpu,
            files,
            waiting: false,
            late: false,
            time: 0,
            supplies: vec![3.3; supplies],
            powered: true,
            held_in_reset: false,
            image: Image::default(),
            rom_symbols: trace::rom_symbols(files.symbols),
            busy: 0,
            meter: Meter::default(),
            panic_handler: None,
            hooks: HashMap::new(),
            debugged: false,
            single: false,
            halted: None,
        };
        chip.start(POWER_ON);
        Ok(chip)
    }

    /// The processor, to look into.
    pub fn core(&mut self) -> &mut Cpu<impl riscv::ChipCsrs> {
        &mut self.cpu
    }

    /// Memory and registers as a program would read them, side effects included.
    pub fn read(&mut self, address: u32, size: u32) -> Option<u32> {
        self.soc.cycle = self.cpu.cycles;
        self.soc.read(address, size).ok().map(|(value, _)| value)
    }

    /// Writes as a program would. False if nothing is there that takes it.
    pub fn write(&mut self, address: u32, size: u32, value: u32) -> bool {
        self.soc.cycle = self.cpu.cycles;
        self.soc.write(address, size, value).is_ok()
    }

    /// How far the chip has come.
    pub fn time(&self) -> Ps {
        self.time
    }

    /// Functions and lines for reports about a program that was loaded as a raw image.
    pub fn set_symbols(&mut self, image: &Image) {
        self.panic_handler = image.symbol("esp_panic_handler").map(|symbol| symbol.address);
        self.image = image.clone();
        self.find_driver(image);
    }

    /// What the program has sent over its USB serial port since the last call. A computer is
    /// always on the cable and has the port open.
    pub fn usb_serial_read(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.soc.usb.sent)
    }

    /// Sends text to the program over its USB serial port, as a terminal would.
    pub fn usb_serial_write(&mut self, t: Ps, data: &[u8]) {
        if self.powered {
            self.meet(t);
            self.soc.usb.input(&mut self.soc.s, data);
            self.soc.check_wake(true);
        }
    }

    fn start(&mut self, reset: Reset) {
        self.soc.s.now = self.time;
        self.soc.s.reset = None;
        self.soc.s.pc = self.cpu.pc;
        self.soc.reset(reset.scope, reset.reason);
        self.retune();
        let cpu = &mut self.cpu;
        cpu.set_pc(RESET_VECTOR);
        (cpu.x, cpu.mstatus, cpu.mtvec) = ([0; 32], 0, 1);
        (cpu.mepc, cpu.mcause, cpu.mtval, cpu.mscratch) = (0, 0, 0, 0);
        // The C3 holds interrupts back in its controller only.
        cpu.mie = if self.soc.s.c6() { 0 } else { !0 };
        cpu.reservation = None;
        cpu.chip.reset();
        cpu.wake_up();
        (self.waiting, self.late) = (false, false);
        self.soc.hold = self.time + if reset.scope == Scope::Cpu { 0 } else { START_TIME };
    }

    /// Follows a change of the CPU clock.
    fn retune(&mut self) {
        self.soc.clock.retune(self.time, self.soc.s.hz.cpu);
        self.cpu.skip_to(self.soc.clock.next(self.time));
    }

    /// Carries the charge over to a new level of supply current.
    fn weigh(&mut self) {
        let level = match self.powered {
            true => self.soc.level(),
            false if self.soc.supply >= POWER_ON_VOLTS => Level::of(self.soc.s.model, Mode::Off),
            false => Level { idle: 0.0, run: 0.0 },
        };
        self.meter.change(self.time, self.busy, self.soc.s.hz.cpu, level);
    }

    /// Brings everything up to the present: events that are due, resets, clock changes.
    fn catch_up(&mut self) {
        loop {
            self.soc.s.now = self.time;
            self.soc.s.pc = self.cpu.pc;
            if let Some(reset) = self.soc.s.reset {
                self.start(reset);
                continue;
            }
            let Some((source, at)) = self.soc.s.due(self.time) else {
                break;
            };
            self.soc.s.now = at;
            self.soc.happen(source);
            if self.soc.s.stopped.is_some() {
                break;
            }
        }
        self.soc.s.end = false;
        self.retune();
        self.weigh();
    }

    fn step(&mut self) {
        let (soc, cpu) = (&mut self.soc, &mut self.cpu);
        if soc.s.irq_dirty || soc.intc.mie != cpu.mie {
            soc.intc.mie = cpu.mie;
            soc.intc.update(soc.s.irq);
            let lines = soc.intc.best().map_or(0, |line| 1 << line);
            // An interrupt needs a moment to get to the processor: after a write that raises one,
            // the next instruction still runs. The mask ROM relies on it (`uart_buff_switch`), and
            // ESP-IDF waits for it (`vPortYield`). How long exactly is not published.
            self.late = lines & !cpu.lines != 0 && !self.late && !self.waiting;
            soc.s.irq_dirty = self.late;
            cpu.lines = if self.late { cpu.lines & lines } else { lines };
            cpu.held_back = soc.intc.wakes();
        }
        if std::mem::take(&mut soc.pins.inputs_changed) {
            cpu.chip.fast_in = soc.pins.fast_inputs();
        }
        let (before, at) = (cpu.cycles, cpu.pc);
        (soc.cycle, soc.s.pc) = (before, at);
        let stop = cpu.step(soc);
        self.waiting = stop == Stop::Waiting;
        self.busy += cpu.cycles - before;
        if std::mem::take(&mut cpu.chip.fast_written) {
            soc.s.now = soc.clock.time(before);
            soc.pins.set_fast(&mut soc.s, cpu.chip.fast_out);
            soc.route();
        }
        if soc.assist.guard {
            soc.assist.check(&mut soc.s, cpu.x[2], cpu.pc);
        }
        let halt = match stop {
            Stop::Fault { pc, cause, value, .. } => {
                self.report_fault(pc, cause, value);
                Some(Halt::Fault)
            }
            Stop::Breakpoint { .. } => Some(Halt::Breakpoint),
            // The first instruction of the handler is done, which leaves its argument alone.
            Stop::Ran if Some(at) == self.panic_handler => {
                self.report_panic();
                None
            }
            _ => None,
        };
        if self.debugged {
            // A step ends after one instruction, or with the halt that instruction brought.
            self.halted = halt.or(self.single.then_some(Halt::Breakpoint));
        }
        // Functions are entered and left by jumps only.
        if !self.hooks.is_empty() && self.cpu.pc.wrapping_sub(at) > 4 {
            self.run_driver();
        }
    }

    fn report_fault(&mut self, pc: u32, cause: u32, value: u32) {
        let what = match cause {
            1 => "instruction access fault",
            2 => "illegal instruction",
            4 => "misaligned load",
            5 => "load access fault",
            6 => "misaligned store",
            7 => "store access fault",
            _ => "exception",
        };
        let place = self.place(pc);
        let mut message = match cause {
            2 => format!("{what} {value:#x} at {place}"),
            _ => format!("{what} at {place}, address {value:#010x}"),
        };
        // ESP-IDF's panic handler makes a report of its own, with the calls.
        if self.panic_handler.is_none() {
            message += &self.backtrace(pc);
        }
        self.soc.s.now = self.soc.clock.time(self.cpu.cycles);
        self.soc.s.report(Severity::Error, "cpu-exception", message);
    }

    /// An address with its function and line, if the program came with symbols.
    fn place(&self, address: u32) -> String {
        trace::place(address, RESET_VECTOR..ROM_END, &self.rom_symbols, &self.image)
    }

    /// The processor stands still: reset, wake-up or sleep of the whole chip, or `wfi`.
    fn stands_still(&self) -> bool {
        self.soc.sleeping.is_some() || self.soc.hold > self.time || self.waiting && !self.soc.s.irq_dirty
    }

    fn advance(&mut self, until: Ps) -> RunStop {
        loop {
            self.catch_up();
            if let Some(pad) = self.soc.s.stopped.take() {
                return RunStop::Pad(pad);
            }
            if std::mem::take(&mut self.soc.s.asked) {
                return RunStop::Waiting;
            }
            if self.time >= until {
                return RunStop::Until;
            }
            let next = self.soc.s.next.min(until);
            if self.stands_still() {
                let hold = self.soc.hold;
                let waits = self.soc.sleeping.is_none() && hold > self.time;
                self.time = if waits { next.min(hold) } else { next }.max(self.time);
                self.cpu.skip_to(self.soc.clock.next(self.time));
                continue;
            }
            let limit = self.soc.clock.next(next);
            while self.cpu.cycles < limit && !self.soc.s.end {
                self.step();
                if self.waiting || self.halted.is_some() {
                    break;
                }
            }
            self.time = self.soc.clock.time(self.cpu.cycles).max(self.time);
            if let Some(by) = self.halted.take() {
                return RunStop::Halted { core: 0, by };
            }
        }
    }

    /// A change from outside at a time.
    fn meet(&mut self, t: Ps) {
        self.time = self.time.max(t);
        self.soc.s.now = self.time;
        self.cpu.skip_to(self.soc.clock.next(self.time));
    }

    /// Decides whether the chip runs, after a supply or CHIP_EN changed. The lowest supply pin
    /// decides.
    fn supplies_changed(&mut self) {
        let volts = self.supplies.iter().copied().fold(f64::MAX, f64::min);
        self.weigh();
        self.soc.supply = volts;
        if self.soc.pins.supply != volts && volts > 0.0 {
            self.soc.pins.supply = volts;
            if self.powered {
                self.soc.pins.refresh(&mut self.soc.s);
            }
        }
        let powered = volts >= POWER_ON_VOLTS && !self.held_in_reset;
        if powered == self.powered {
            return if powered {
                self.soc.brownout()
            };
        }
        self.powered = powered;
        if powered {
            self.start(POWER_ON);
        } else {
            self.soc.pins.power_off(&mut self.soc.s);
        }
        self.weigh();
    }
}

impl Chip for Esp {
    fn run(&mut self, until: Ps) -> Run {
        if !self.powered || until <= self.time {
            self.time = self.time.max(until);
            let stop = if self.powered { RunStop::Until } else { RunStop::Waiting };
            return Run { at: self.time, stop };
        }
        let stop = self.advance(until);
        Run { at: self.time, stop }
    }

    fn wake(&self) -> Ps {
        if !self.powered {
            return NEVER;
        }
        if self.soc.s.end || !self.stands_still() {
            return self.time;
        }
        let next = self.soc.s.next;
        let waits = self.soc.sleeping.is_none() && self.soc.hold > self.time;
        if waits { next.min(self.soc.hold) } else { next }.max(self.time)
    }

    fn stop_on(&mut self, pins: u128) -> bool {
        self.soc.s.stop_on = pins as u64;
        true
    }

    fn pad(&self, pin: u8) -> Pad {
        self.soc.pins.pad(pin as usize)
    }

    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        if pin as usize >= self.soc.pins.count {
            return;
        }
        self.meet(t);
        // Without power as well, because the boot mode is read from the pads at the start.
        self.soc.pins.set_volts(pin as usize, volts);
        if self.powered {
            self.soc.route();
            self.soc.check_wake(false);
        }
    }

    fn pad_count(&self) -> usize {
        self.soc.pins.count
    }

    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        PAD_NAMES[..self.soc.pins.count].get(pin as usize).copied()
    }

    /// C3: VDD3P3, VDD3P3_RTC, VDD3P3_CPU, VDDA. C6: VDDA3P3, VDDPST1, VDDPST2, VDDA1, VDDA2.
    fn supply(&self, index: u8) -> Option<Supply> {
        ((index as usize) < self.supplies.len()).then_some(SUPPLY)
    }

    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        self.meet(t);
        if let Some(supply) = self.supplies.get_mut(index as usize) {
            *supply = volts;
            self.supplies_changed();
        }
    }

    /// All of it at the first supply: how it divides among the pins is not published.
    fn current(&mut self, index: u8) -> f64 {
        if index != 0 {
            return 0.0;
        }
        self.weigh();
        self.meter.read(self.time, self.busy)
    }

    fn power(&mut self, t: Ps, on: bool) {
        self.meet(t);
        self.supplies.fill(if on { 3.3 } else { 0.0 });
        self.supplies_changed();
    }

    /// CHIP_EN.
    fn reset(&mut self, t: Ps, asserted: bool) {
        self.meet(t);
        self.held_in_reset = asserted;
        self.supplies_changed();
    }

    /// Takes an ELF file, an application image, or an image of the whole flash from address 0.
    fn serial_read(&mut self) -> Vec<u8> {
        self.usb_serial_read()
    }

    fn serial_write(&mut self, t: Ps, data: &[u8]) -> bool {
        self.usb_serial_write(t, data);
        true
    }

    fn load(&mut self, image: &Image) -> Result<(), String> {
        let soc = &mut self.soc;
        image::install(image, soc.s.model, self.files.boot, &mut soc.flash, &mut soc.mem)?;
        self.set_symbols(image);
        if self.powered {
            self.start(POWER_ON);
        }
        Ok(())
    }

    fn flash(&mut self, image: &Image) -> Result<(), String> {
        let soc = &mut self.soc;
        image::update(image, soc.s.model, self.files.boot, &mut soc.flash, &mut soc.mem)?;
        self.set_symbols(image);
        Ok(())
    }

    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.soc.s.passing = wires.to_vec();
        self.soc.pins.version += 1;
    }

    fn drain_bits(&mut self) -> Vec<BitRow> {
        std::mem::take(&mut self.soc.s.rows)
    }

    fn pass_i2c(&mut self, wires: &[I2cWires]) {
        self.soc.s.passing_i2c = wires.to_vec();
    }

    fn drain_i2c(&mut self) -> Vec<I2cRow> {
        std::mem::take(&mut self.soc.s.i2c_rows)
    }

    fn answer_i2c(&mut self, wires: I2cWires, answer: Option<I2cAnswer>) {
        let soc = &mut self.soc;
        soc.i2c.answer(&mut soc.s, &mut soc.pins, wires, answer);
    }

    fn drain_events(&mut self) -> Vec<Stamped> {
        std::mem::take(&mut self.soc.s.events)
    }

    fn drain_findings(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.soc.s.findings)
    }
}
